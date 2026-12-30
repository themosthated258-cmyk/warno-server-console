//! 纯 Rust 节点通信客户端（`tokio-rustls (ring)` + SHA-256 证书指纹强制固定 + 云端 CA 下载）。

use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::client::conn::http1;
use hyper::{Method, Request};
use hyper_util::rt::TokioIo;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, SignatureScheme};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex as StdMutex};
use std::time::{Duration, Instant};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use url::Url;
use warno_core::crypto::{cert_der_sha256_fingerprint, normalize_fingerprint, verify_fingerprint};
use warno_core::sync_util::lock_unpoisoned;

pub const DEFAULT_AGENT_TIMEOUT_S: u64 = 6;
pub const MAX_FEED_DOWNLOAD_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_REDIRECTS: usize = 6;
const POOL_MAX_IDLE: usize = 4;
const POOL_IDLE_TTL_S: u64 = 45;

struct PooledSender {
    sender: http1::SendRequest<Full<Bytes>>,
    used_at: Instant,
}

#[derive(Debug, Clone)]
pub enum StatesPollResult {
    Modified { data: Value, rev: Option<u64> },
    NotModified { rev: u64 },
}

#[derive(Debug, Clone)]
pub struct AgentError {
    pub status: Option<u16>,
    pub data: Option<Value>,
    pub message: String,
}

impl std::fmt::Display for AgentError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for AgentError {}

impl AgentError {
    pub fn transport(msg: impl Into<String>) -> Self {
        Self {
            status: None,
            data: None,
            message: msg.into(),
        }
    }

    pub fn http(status: u16, data: Option<Value>, msg: impl Into<String>) -> Self {
        Self {
            status: Some(status),
            data,
            message: msg.into(),
        }
    }
}

/// 严格按 DER SHA-256 指纹固定证书的校验器：空指纹或不一致一律拒连。
#[derive(Debug)]
struct PinnedFingerprintVerifier {
    expected_hex: String,
}

impl ServerCertVerifier for PinnedFingerprintVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let actual = cert_der_sha256_fingerprint(end_entity.as_ref());
        if verify_fingerprint(&self.expected_hex, &actual) {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::General(format!(
                "证书指纹不匹配（节点实际: {actual}）"
            )))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        #[allow(deprecated)]
        let provider = rustls::crypto::ring::default_provider();
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        #[allow(deprecated)]
        let provider = rustls::crypto::ring::default_provider();
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        #[allow(deprecated)]
        let provider = rustls::crypto::ring::default_provider();
        provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

impl std::fmt::Debug for AgentClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentClient")
            .field("base_url", &self.base_url)
            .field("is_https", &self.is_https)
            .finish()
    }
}

#[derive(Clone)]
pub struct AgentClient {
    pub base_url: String,
    pub host: String,
    pub port: u16,
    pub is_https: bool,
    pub token: String,
    pub fingerprint: String,
    pub timeout: Duration,
    tls_connector: Option<TlsConnector>,
    pool: Arc<StdMutex<Vec<PooledSender>>>,
}

impl AgentClient {
    pub fn new(
        base_url: &str,
        token: &str,
        fingerprint: &str,
        timeout_s: u64,
    ) -> Result<Self, String> {
        let parsed =
            Url::parse(base_url.trim()).map_err(|e| format!("非法 agent_url ({base_url}): {e}"))?;
        let is_https = match parsed.scheme() {
            "https" => true,
            "http" => false,
            other => return Err(format!("不支持的协议: {other}")),
        };
        let host = parsed
            .host_str()
            .ok_or_else(|| format!("agent_url 缺少主机名: {base_url}"))?
            .to_string();
        let port = parsed
            .port_or_known_default()
            .ok_or_else(|| format!("agent_url 缺少端口: {base_url}"))?;
        let norm_fp = normalize_fingerprint(fingerprint);

        let tls_connector = if is_https {
            if norm_fp.is_empty() {
                // 不在构造时 panic，而是在连接时明确拒绝，避免单个坏节点拖垮启动
                None
            } else {
                #[allow(deprecated)]
                let cfg = ClientConfig::builder()
                    .dangerous()
                    .with_custom_certificate_verifier(Arc::new(PinnedFingerprintVerifier {
                        expected_hex: norm_fp.clone(),
                    }))
                    .with_no_client_auth();
                Some(TlsConnector::from(Arc::new(cfg)))
            }
        } else {
            None
        };

        Ok(Self {
            base_url: base_url.trim().trim_end_matches('/').to_string(),
            host,
            port,
            is_https,
            token: token.to_string(),
            fingerprint: norm_fp,
            timeout: Duration::from_secs(timeout_s.max(1)),
            tls_connector,
            pool: Arc::new(StdMutex::new(Vec::new())),
        })
    }

    fn pop_pooled_sender(&self) -> Option<http1::SendRequest<Full<Bytes>>> {
        let mut guard = lock_unpoisoned(&self.pool);
        let now = Instant::now();
        let ttl = Duration::from_secs(POOL_IDLE_TTL_S);
        while let Some(item) = guard.pop() {
            if now.duration_since(item.used_at) < ttl && !item.sender.is_closed() {
                return Some(item.sender);
            }
        }
        None
    }

    fn return_pooled_sender(&self, sender: http1::SendRequest<Full<Bytes>>) {
        if sender.is_closed() {
            return;
        }
        let mut guard = lock_unpoisoned(&self.pool);
        let now = Instant::now();
        let ttl = Duration::from_secs(POOL_IDLE_TTL_S);
        guard.retain(|item| now.duration_since(item.used_at) < ttl && !item.sender.is_closed());
        if guard.len() < POOL_MAX_IDLE {
            guard.push(PooledSender {
                sender,
                used_at: now,
            });
        }
    }

    async fn connect_http1(&self) -> Result<http1::SendRequest<Full<Bytes>>, AgentError> {
        let addr = format!("{}:{}", self.host, self.port);
        let tcp = tokio::time::timeout(self.timeout, TcpStream::connect(&addr))
            .await
            .map_err(|_| AgentError::transport(format!("连接节点超时: {addr}")))?
            .map_err(|e| AgentError::transport(format!("连接节点失败 ({addr}): {e}")))?;
        let _ = tcp.set_nodelay(true);

        if self.is_https {
            let connector = self.tls_connector.as_ref().ok_or_else(|| {
                AgentError::transport("HTTPS 节点未配置 agent_fingerprint，拒绝连接")
            })?;
            let clean_host = self.host.trim_start_matches('[').trim_end_matches(']');
            let sname = ServerName::try_from(clean_host.to_string())
                .map_err(|_| AgentError::transport(format!("无效的 TLS 主机名: {clean_host}")))?;
            let tls_stream = tokio::time::timeout(self.timeout, connector.connect(sname, tcp))
                .await
                .map_err(|_| AgentError::transport("TLS 握手超时"))?
                .map_err(|e| AgentError::transport(format!("TLS 校验失败: {e}")))?;
            let io = TokioIo::new(tls_stream);
            let (sender, conn) = http1::handshake(io)
                .await
                .map_err(|e| AgentError::transport(format!("HTTP 握手失败: {e}")))?;
            tokio::spawn(async move {
                let _ = conn.await;
            });
            Ok(sender)
        } else {
            let io = TokioIo::new(tcp);
            let (sender, conn) = http1::handshake(io)
                .await
                .map_err(|e| AgentError::transport(format!("HTTP 握手失败: {e}")))?;
            tokio::spawn(async move {
                let _ = conn.await;
            });
            Ok(sender)
        }
    }

    pub async fn get_json(&self, path_and_query: &str) -> Result<Value, AgentError> {
        self.request_json(Method::GET, path_and_query, None).await
    }

    pub async fn post_json(&self, path_and_query: &str, body: &Value) -> Result<Value, AgentError> {
        self.request_json(Method::POST, path_and_query, Some(body))
            .await
    }

    pub async fn request_json(
        &self,
        method: Method,
        path_and_query: &str,
        body: Option<&Value>,
    ) -> Result<Value, AgentError> {
        let mut last_err = AgentError::transport("请求未执行");
        for attempt in 0..2 {
            match self
                .request_once(method.clone(), path_and_query, body)
                .await
            {
                Ok(v) => return Ok(v),
                Err(e) if e.status.is_some() => return Err(e),
                Err(e) => {
                    last_err = e;
                    if attempt == 0 {
                        continue;
                    }
                }
            }
        }
        Err(last_err)
    }

    async fn request_raw_once(
        &self,
        method: Method,
        path_and_query: &str,
        body: Option<&Value>,
        if_none_match: Option<&str>,
        timeout_override: Option<Duration>,
    ) -> Result<(u16, Option<u64>, Bytes), AgentError> {
        let req_timeout = timeout_override.unwrap_or(self.timeout);
        let payload_bytes = if let Some(b) = body {
            serde_json::to_vec(b).map_err(|e| AgentError::transport(e.to_string()))?
        } else {
            Vec::new()
        };

        let host_header = if self.port == 80 || self.port == 443 {
            self.host.clone()
        } else {
            format!("{}:{}", self.host, self.port)
        };
        let uri = if path_and_query.starts_with('/') {
            path_and_query.to_string()
        } else {
            format!("/{path_and_query}")
        };

        let build_req = || -> Result<Request<Full<Bytes>>, AgentError> {
            let mut req_builder = Request::builder()
                .method(method.clone())
                .uri(&uri)
                .header("Host", &host_header)
                .header("Connection", "keep-alive");
            if !self.token.is_empty() {
                req_builder = req_builder.header("X-Agent-Token", &self.token);
            }
            if let Some(etag) = if_none_match {
                req_builder = req_builder.header("If-None-Match", etag);
            }
            if body.is_some() {
                req_builder = req_builder
                    .header("Content-Type", "application/json; charset=utf-8")
                    .header("Content-Length", payload_bytes.len().to_string());
            }
            req_builder
                .body(Full::new(Bytes::from(payload_bytes.clone())))
                .map_err(|e| AgentError::transport(e.to_string()))
        };

        // 优先复用空闲 Keep-Alive 连接（省掉跨节点每次 TCP + TLS 握手）；
        // 若空闲连接已被服务端回收，透明新建 1 条连接重试。
        let (mut sender, from_pool) = match self.pop_pooled_sender() {
            Some(s) => (s, true),
            None => (self.connect_http1().await?, false),
        };

        let resp = if from_pool {
            let ready_ok = tokio::time::timeout(Duration::from_millis(200), sender.ready())
                .await
                .ok()
                .and_then(Result::ok)
                .is_some();
            if ready_ok {
                let req = build_req()?;
                match tokio::time::timeout(req_timeout, sender.send_request(req)).await {
                    Ok(Ok(r)) => r,
                    Ok(Err(_)) => {
                        sender = self.connect_http1().await?;
                        let req2 = build_req()?;
                        tokio::time::timeout(req_timeout, sender.send_request(req2))
                            .await
                            .map_err(|_| AgentError::transport("等待节点响应超时"))?
                            .map_err(|e| AgentError::transport(format!("发送请求失败: {e}")))?
                    }
                    Err(_) => return Err(AgentError::transport("等待节点响应超时")),
                }
            } else {
                sender = self.connect_http1().await?;
                let req2 = build_req()?;
                tokio::time::timeout(req_timeout, sender.send_request(req2))
                    .await
                    .map_err(|_| AgentError::transport("等待节点响应超时"))?
                    .map_err(|e| AgentError::transport(format!("发送请求失败: {e}")))?
            }
        } else {
            let req = build_req()?;
            tokio::time::timeout(req_timeout, sender.send_request(req))
                .await
                .map_err(|_| AgentError::transport("等待节点响应超时"))?
                .map_err(|e| AgentError::transport(format!("发送请求失败: {e}")))?
        };

        let status = resp.status().as_u16();
        let server_wants_close = resp
            .headers()
            .get("connection")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|s| s.to_ascii_lowercase().contains("close"));
        let rev_hdr = resp
            .headers()
            .get("X-Agent-Rev")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.trim().parse::<u64>().ok())
            .or_else(|| {
                resp.headers()
                    .get("ETag")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| {
                        s.trim()
                            .trim_start_matches("W/")
                            .trim_matches('"')
                            .parse::<u64>()
                            .ok()
                    })
            });
        let collected = tokio::time::timeout(self.timeout, resp.into_body().collect())
            .await
            .map_err(|_| AgentError::transport("读取节点响应体超时"))?
            .map_err(|e| AgentError::transport(format!("读取响应体失败: {e}")))?;
        let raw_bytes = collected.to_bytes();

        if !server_wants_close {
            self.return_pooled_sender(sender);
        }
        Ok((status, rev_hdr, raw_bytes))
    }

    async fn request_once(
        &self,
        method: Method,
        path_and_query: &str,
        body: Option<&Value>,
    ) -> Result<Value, AgentError> {
        let (status, _rev, raw_bytes) = self
            .request_raw_once(method, path_and_query, body, None, None)
            .await?;

        let parsed: Option<Value> = serde_json::from_slice(&raw_bytes).ok();
        if status >= 400 {
            let msg = parsed
                .as_ref()
                .and_then(|v| v.get("error").and_then(Value::as_str))
                .map(String::from)
                .unwrap_or_else(|| format!("节点返回 HTTP {status}"));
            return Err(AgentError::http(status, parsed, msg));
        }
        parsed.ok_or_else(|| AgentError::transport("节点返回非合法 JSON"))
    }

    /// 长轮询 + ETag `304` 完整快照拉取（对老 Python 节点自动无感退回普通 200）。
    pub async fn poll_states(
        &self,
        full: bool,
        since_rev: Option<u64>,
        wait_s: u64,
    ) -> Result<StatesPollResult, AgentError> {
        let mut qs = format!("/states?full={}", u8::from(full));
        let mut etag_buf = None;
        let mut timeout_override = None;
        if let Some(rev) = since_rev {
            qs.push_str(&format!("&since_rev={rev}"));
            if wait_s > 0 {
                qs.push_str(&format!("&wait={wait_s}"));
                timeout_override = Some(self.timeout + Duration::from_secs(wait_s + 2));
            }
            etag_buf = Some(format!("\"{rev}\""));
        }
        let (status, rev_hdr, raw_bytes) = self
            .request_raw_once(
                Method::GET,
                &qs,
                None,
                etag_buf.as_deref(),
                timeout_override,
            )
            .await?;
        if status == 304 {
            return Ok(StatesPollResult::NotModified {
                rev: rev_hdr.or(since_rev).unwrap_or(0),
            });
        }
        let parsed: Option<Value> = serde_json::from_slice(&raw_bytes).ok();
        if status >= 400 {
            let msg = parsed
                .as_ref()
                .and_then(|v| v.get("error").and_then(Value::as_str))
                .map(String::from)
                .unwrap_or_else(|| format!("节点返回 HTTP {status}"));
            return Err(AgentError::http(status, parsed, msg));
        }
        let data = parsed.ok_or_else(|| AgentError::transport("节点返回非合法 JSON"))?;
        let rev = rev_hdr.or_else(|| data.get("rev").and_then(Value::as_u64));
        Ok(StatesPollResult::Modified { data, rev })
    }

    pub async fn telemetry(&self) -> Result<Value, AgentError> {
        self.get_json("/telemetry").await
    }

    pub async fn health(&self) -> Result<Value, AgentError> {
        self.get_json("/health").await
    }

    pub async fn servers(&self) -> Result<Value, AgentError> {
        self.get_json("/servers").await
    }

    pub async fn states(&self, full: bool) -> Result<Value, AgentError> {
        if full {
            self.get_json("/states?full=1").await
        } else {
            self.get_json("/states").await
        }
    }

    pub async fn state(&self, container: &str, full: bool) -> Result<Value, AgentError> {
        let enc = percent_encode_component(container);
        if full {
            self.get_json(&format!("/state?container={enc}&full=1"))
                .await
        } else {
            self.get_json(&format!("/state?container={enc}")).await
        }
    }

    pub async fn deckguard(&self) -> Result<Value, AgentError> {
        self.get_json("/deckguard").await
    }

    pub async fn set_deckguard(
        &self,
        container: &str,
        enabled: bool,
        banned: &[Value],
    ) -> Result<Value, AgentError> {
        self.post_json(
            "/deckguard",
            &json!({
                "container": container,
                "enabled": enabled,
                "banned": banned,
            }),
        )
        .await
    }

    pub async fn deckpins(&self, container: Option<&str>) -> Result<Value, AgentError> {
        if let Some(c) = container {
            let enc = percent_encode_component(c);
            self.get_json(&format!("/deckpins?container={enc}")).await
        } else {
            self.get_json("/deckpins").await
        }
    }

    pub async fn deckpin(&self, body: &Value) -> Result<Value, AgentError> {
        self.post_json("/deckpin", body).await
    }

    pub async fn get_maps(&self, container: &str) -> Result<Value, AgentError> {
        let enc = percent_encode_component(container);
        self.get_json(&format!("/maps?container={enc}")).await
    }

    pub async fn set_maps(
        &self,
        room: &str,
        maps: &[String],
        expect: Option<&[String]>,
        confirm_drop: bool,
        actor: &str,
    ) -> Result<Value, AgentError> {
        let mut body = json!({
            "room": room,
            "maps": maps,
            "confirm_drop": confirm_drop,
            "actor": actor,
        });
        if let Some(ex) = expect {
            body["expect"] = json!(ex);
        }
        self.post_json("/maps", &body).await
    }

    pub async fn get_variables(&self, container: &str) -> Result<Value, AgentError> {
        let enc = percent_encode_component(container);
        self.get_json(&format!("/variables?container={enc}")).await
    }

    pub async fn set_variables(
        &self,
        room: &str,
        entries: &Value,
        expected_sha256: Option<&str>,
        actor: &str,
    ) -> Result<Value, AgentError> {
        let mut body = json!({
            "room": room,
            "entries": entries,
            "actor": actor,
        });
        if let Some(sha) = expected_sha256 {
            body["expected_sha256"] = json!(sha);
        }
        self.post_json("/variables", &body).await
    }

    pub async fn get_bans(&self, room: &str) -> Result<Value, AgentError> {
        self.post_json("/bans", &json!({ "room": room })).await
    }

    pub async fn ban(
        &self,
        rooms: &[String],
        ids: &[String],
        hours: f64,
        actor: &str,
    ) -> Result<Value, AgentError> {
        self.post_json(
            "/ban",
            &json!({ "rooms": rooms, "ids": ids, "hours": hours, "actor": actor }),
        )
        .await
    }

    pub async fn unban(
        &self,
        rooms: &[String],
        ids: &[String],
        actor: &str,
    ) -> Result<Value, AgentError> {
        self.post_json(
            "/unban",
            &json!({ "rooms": rooms, "ids": ids, "actor": actor }),
        )
        .await
    }

    pub async fn ban_sync(&self, payload: &Value) -> Result<Value, AgentError> {
        self.post_json("/ban-sync", payload).await
    }

    pub async fn list_backups(
        &self,
        container: &str,
        kind: Option<&str>,
    ) -> Result<Value, AgentError> {
        let enc = percent_encode_component(container);
        let mut path = format!("/backups?container={enc}");
        if let Some(k) = kind.filter(|s| !s.is_empty()) {
            path.push_str(&format!("&kind={}", percent_encode_component(k)));
        }
        self.get_json(&path).await
    }

    pub async fn restore_backup(
        &self,
        room: &str,
        file: &str,
        actor: &str,
    ) -> Result<Value, AgentError> {
        self.post_json(
            "/backups/restore",
            &json!({ "room": room, "file": file, "actor": actor }),
        )
        .await
    }

    pub async fn delete_backups(
        &self,
        room: &str,
        files: &[String],
        actor: &str,
    ) -> Result<Value, AgentError> {
        self.post_json(
            "/backups/delete",
            &json!({ "room": room, "files": files, "actor": actor }),
        )
        .await
    }

    pub async fn restart(&self, rooms: &[String]) -> Result<Value, AgentError> {
        self.post_json("/restart", &json!({ "rooms": rooms })).await
    }

    pub async fn trigger_upgrade(&self, force: bool) -> Result<Value, AgentError> {
        self.post_json("/upgrade", &json!({ "force": force })).await
    }

    pub async fn get_upgrade_log(&self, lines: usize) -> Result<Value, AgentError> {
        self.get_json(&format!("/upgrade-log?lines={lines}")).await
    }

    pub async fn rcon(&self, container: &str, command: &str) -> Result<Value, AgentError> {
        self.post_json(
            "/rcon",
            &json!({ "container": container, "command": command }),
        )
        .await
    }

    /// 向节点热推最新 `divisions_meta.json` / `unit_names.json`（免重启生效）。
    pub async fn push_meta(
        &self,
        divisions_meta: Option<&Value>,
        unit_names: Option<&Value>,
    ) -> Result<Value, AgentError> {
        let mut body = serde_json::Map::new();
        if let Some(d) = divisions_meta {
            body.insert("divisions_meta".to_string(), d.clone());
        }
        if let Some(u) = unit_names {
            body.insert("unit_names".to_string(), u.clone());
        }
        self.post_json("/meta", &Value::Object(body)).await
    }
}

pub fn percent_encode_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

static PUBLIC_TLS_CONNECTOR: LazyLock<TlsConnector> = LazyLock::new(|| {
    let root_store =
        rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    #[allow(deprecated)]
    let tls_cfg = ClientConfig::builder()
        .with_root_certificates(root_store)
        .with_no_client_auth();
    TlsConnector::from(Arc::new(tls_cfg))
});

static PUBLIC_HTTP_POOL: LazyLock<StdMutex<HashMap<String, Vec<PooledSender>>>> =
    LazyLock::new(|| StdMutex::new(HashMap::new()));

const PUBLIC_POOL_MAX_PER_HOST: usize = 16;

fn take_public_sender(pool_key: &str) -> Option<http1::SendRequest<Full<Bytes>>> {
    let mut guard = PUBLIC_HTTP_POOL.lock().ok()?;
    let list = guard.get_mut(pool_key)?;
    while let Some(item) = list.pop() {
        if item.used_at.elapsed().as_secs() < POOL_IDLE_TTL_S && !item.sender.is_closed() {
            return Some(item.sender);
        }
    }
    None
}

fn return_public_sender(pool_key: &str, sender: http1::SendRequest<Full<Bytes>>) {
    if sender.is_closed() {
        return;
    }
    if let Ok(mut guard) = PUBLIC_HTTP_POOL.lock() {
        let list = guard.entry(pool_key.to_string()).or_default();
        if list.len() < PUBLIC_POOL_MAX_PER_HOST {
            list.push(PooledSender {
                sender,
                used_at: Instant::now(),
            });
        }
    }
}

async fn connect_public_sender(
    is_https: bool,
    host: &str,
    port: u16,
    timeout: Duration,
) -> Result<http1::SendRequest<Full<Bytes>>, String> {
    let addr = format!("{host}:{port}");
    let tcp = tokio::time::timeout(timeout, TcpStream::connect(&addr))
        .await
        .map_err(|_| format!("连接超时: {addr}"))?
        .map_err(|e| format!("连接失败 ({addr}): {e}"))?;
    let _ = tcp.set_nodelay(true);

    if is_https {
        let sname = ServerName::try_from(host.to_string())
            .map_err(|_| format!("非法 TLS 主机名: {host}"))?;
        let tls_stream = tokio::time::timeout(timeout, PUBLIC_TLS_CONNECTOR.connect(sname, tcp))
            .await
            .map_err(|_| "TLS 握手超时".to_string())?
            .map_err(|e| format!("TLS 连接失败: {e}"))?;
        let (sender, conn) = http1::handshake(TokioIo::new(tls_stream))
            .await
            .map_err(|e| e.to_string())?;
        tokio::spawn(async move {
            let _ = conn.await;
        });
        Ok(sender)
    } else {
        let (sender, conn) = http1::handshake(TokioIo::new(tcp))
            .await
            .map_err(|e| e.to_string())?;
        tokio::spawn(async move {
            let _ = conn.await;
        });
        Ok(sender)
    }
}

async fn send_public_get_once(
    sender: &mut http1::SendRequest<Full<Bytes>>,
    host_hdr: &str,
    path_q: &str,
    timeout: Duration,
    max_bytes: usize,
) -> Result<(u16, Option<String>, Bytes, bool), String> {
    tokio::time::timeout(timeout, sender.ready())
        .await
        .map_err(|_| "等待连接就绪超时".to_string())?
        .map_err(|e| format!("连接不可用: {e}"))?;

    let req = Request::builder()
        .method(Method::GET)
        .uri(path_q)
        .header("Host", host_hdr)
        .header("User-Agent", "warno-web-rust/0.3.5")
        .header("Connection", "keep-alive")
        .body(Full::new(Bytes::new()))
        .map_err(|e| e.to_string())?;

    let resp = tokio::time::timeout(timeout, sender.send_request(req))
        .await
        .map_err(|_| "请求超时".to_string())?
        .map_err(|e| e.to_string())?;
    let st = resp.status().as_u16();
    let loc = resp
        .headers()
        .get("location")
        .and_then(|v| v.to_str().ok())
        .map(String::from);
    let wants_close = resp
        .headers()
        .get("connection")
        .and_then(|v| v.to_str().ok())
        .map(|v| v.to_ascii_lowercase().contains("close"))
        .unwrap_or(false);

    if matches!(st, 301 | 302 | 303 | 307 | 308) {
        // 消费掉短重定向响应体以便连接可安全复用
        let _ = tokio::time::timeout(Duration::from_secs(3), resp.into_body().collect()).await;
        return Ok((st, loc, Bytes::new(), !wants_close));
    }
    let cl = resp
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<usize>().ok());
    if let Some(len) = cl
        && len > max_bytes
    {
        return Err(format!("下载文件超过上限（{len} > {max_bytes}）"));
    }
    let body = tokio::time::timeout(timeout, resp.into_body().collect())
        .await
        .map_err(|_| "读取响应体超时".to_string())?
        .map_err(|e| e.to_string())?
        .to_bytes();
    Ok((st, loc, body, !wants_close))
}

/// 使用纯 Rust Mozilla 根证书 (`webpki-roots`) 的标准 HTTPS GET 下载（支持 Keep-Alive 连接池复用与 301/302/307/308 重定向）。
pub async fn fetch_url_bytes(
    url_str: &str,
    timeout_s: u64,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    let mut current = url_str.trim().to_string();
    let timeout = Duration::from_secs(timeout_s.max(2));

    for _ in 0..MAX_REDIRECTS {
        let parsed = Url::parse(&current).map_err(|e| format!("非法 URL ({current}): {e}"))?;
        let is_https = match parsed.scheme() {
            "https" => true,
            "http" => false,
            other => return Err(format!("不支持的协议: {other}")),
        };
        let host = parsed
            .host_str()
            .ok_or_else(|| format!("URL 缺少主机名: {current}"))?
            .to_string();
        let port = parsed
            .port_or_known_default()
            .ok_or_else(|| format!("URL 缺少端口: {current}"))?;
        let path_q = match parsed.query() {
            Some(q) => format!("{}?{q}", parsed.path()),
            None => parsed.path().to_string(),
        };
        let host_hdr = if port == 80 || port == 443 {
            host.clone()
        } else {
            format!("{host}:{port}")
        };
        let pool_key = format!("{}://{}:{}", parsed.scheme(), host, port);

        // 先尝试复用空闲 Keep-Alive 连接；若复用连接遇断连则透明新建一次重试
        let (status, loc, bytes) = if let Some(mut pooled) = take_public_sender(&pool_key) {
            match send_public_get_once(&mut pooled, &host_hdr, &path_q, timeout, max_bytes).await {
                Ok((st, loc, body, reusable)) => {
                    if reusable {
                        return_public_sender(&pool_key, pooled);
                    }
                    (st, loc, body)
                }
                Err(_) => {
                    let mut fresh = connect_public_sender(is_https, &host, port, timeout).await?;
                    let (st, loc, body, reusable) =
                        send_public_get_once(&mut fresh, &host_hdr, &path_q, timeout, max_bytes)
                            .await?;
                    if reusable {
                        return_public_sender(&pool_key, fresh);
                    }
                    (st, loc, body)
                }
            }
        } else {
            let mut fresh = connect_public_sender(is_https, &host, port, timeout).await?;
            let (st, loc, body, reusable) =
                send_public_get_once(&mut fresh, &host_hdr, &path_q, timeout, max_bytes).await?;
            if reusable {
                return_public_sender(&pool_key, fresh);
            }
            (st, loc, body)
        };

        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            let next = loc.ok_or_else(|| "重定向缺少 Location".to_string())?;
            current = parsed
                .join(&next)
                .map_err(|e| format!("非法重定向 URL: {e}"))?
                .to_string();
            continue;
        }
        if status >= 400 {
            return Err(format!("下载失败 HTTP {status}: {current}"));
        }
        if bytes.len() > max_bytes {
            return Err(format!("下载内容超过上限（{} > {max_bytes}）", bytes.len()));
        }
        return Ok(bytes.to_vec());
    }
    Err("重定向次数过多".to_string())
}

/// 使用纯 Rust `webpki-roots` TLS 的轻量公网 JSON 请求（带严格硬超时与响应上限，用于公益社区速查库等外调）。
pub async fn public_json_request(
    method: Method,
    url_str: &str,
    extra_headers: &[(&str, &str)],
    body: Option<&Value>,
    timeout: Duration,
    max_bytes: usize,
) -> Result<(u16, Value), String> {
    let parsed = Url::parse(url_str.trim()).map_err(|e| format!("非法 URL: {e}"))?;
    let is_https = match parsed.scheme() {
        "https" => true,
        "http" => false,
        other => return Err(format!("不支持的协议: {other}")),
    };
    let host = parsed
        .host_str()
        .ok_or_else(|| "URL 缺少主机名".to_string())?
        .to_string();
    let port = parsed
        .port_or_known_default()
        .ok_or_else(|| "URL 缺少端口".to_string())?;
    let path_q = match parsed.query() {
        Some(q) => format!("{}?{q}", parsed.path()),
        None => parsed.path().to_string(),
    };
    let host_hdr = if port == 80 || port == 443 {
        host.clone()
    } else {
        format!("{host}:{port}")
    };

    let body_bytes = match body {
        Some(v) => Bytes::from(serde_json::to_vec(v).map_err(|e| e.to_string())?),
        None => Bytes::new(),
    };

    let deadline = Instant::now() + timeout;
    let remaining = || deadline.saturating_duration_since(Instant::now());

    let mut sender = connect_public_sender(
        is_https,
        &host,
        port,
        remaining().max(Duration::from_millis(50)),
    )
    .await?;
    tokio::time::timeout(remaining(), sender.ready())
        .await
        .map_err(|_| "连接就绪超时".to_string())?
        .map_err(|e| format!("连接不可用: {e}"))?;

    let mut builder = Request::builder()
        .method(method)
        .uri(&path_q)
        .header("Host", &host_hdr)
        .header("User-Agent", "warno-web-rust/0.8.1")
        .header("Accept", "application/json")
        .header("Connection", "close");
    if body.is_some() {
        builder = builder.header("Content-Type", "application/json");
    }
    for (k, v) in extra_headers {
        builder = builder.header(*k, *v);
    }
    let req = builder
        .body(Full::new(body_bytes))
        .map_err(|e| e.to_string())?;

    let resp = tokio::time::timeout(remaining(), sender.send_request(req))
        .await
        .map_err(|_| "请求响应超时".to_string())?
        .map_err(|e| e.to_string())?;
    let status = resp.status().as_u16();
    let cl = resp
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<usize>().ok());
    if let Some(len) = cl
        && len > max_bytes
    {
        return Err(format!("响应体超过上限（{len} > {max_bytes}）"));
    }
    let raw = tokio::time::timeout(remaining(), resp.into_body().collect())
        .await
        .map_err(|_| "读取响应体超时".to_string())?
        .map_err(|e| e.to_string())?
        .to_bytes();
    if raw.len() > max_bytes {
        return Err(format!("响应体超过上限（{} > {max_bytes}）", raw.len()));
    }
    let val = if raw.is_empty() {
        json!({})
    } else {
        serde_json::from_slice(&raw)
            .unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&raw).to_string() }))
    };
    Ok((status, val))
}
