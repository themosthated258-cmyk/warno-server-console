//! HTTP/HTTPS 服务端（全部 `/api/*` 路由、SSE 跳过压缩、gzip/brotli、内置 Vue 3 静态文件、`/images/` 安全直出）。

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::State as AxumState;
use axum::http::{HeaderMap, HeaderValue, Method, Request, Response, StatusCode, header};
use axum::routing::any;
use flate2::Compression;
use flate2::write::GzEncoder;
use http_body_util::{BodyExt, LengthLimitError, Limited};
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use hyper_util::server::conn::auto::Builder as HyperBuilder;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex as StdMutex, RwLock};
use std::time::{Duration, Instant, UNIX_EPOCH};
use tokio::net::TcpListener;
use tokio::sync::{Notify, mpsc, watch};
use tokio_rustls::TlsAcceptor;
use tokio_stream::wrappers::ReceiverStream;
use tower::ServiceExt;
use warno_core::crypto::{
    cert_der_sha256_fingerprint, generate_self_signed_cert, pem_cert_to_der,
    redact_rcon_password_command,
};
use warno_core::deck::{DeckCard, DeckEngine, category_label, coalition_label};
use warno_core::sync_util::{
    DEFAULT_BLOCKING_EXEC_TIMEOUT, lock_unpoisoned, read_unpoisoned, run_blocking_bounded,
};

use crate::agent_client::AgentError;
use crate::app_update::{
    APP_UPDATE_POLL_INTERVAL_SECS, AppUpdateManager, format_display_version, is_loopback_agent_url,
    local_force_upgrade_capable, local_upgrade_capable, read_local_upgrade_log,
};
use crate::avatars::SteamAvatarService;
use crate::data_sync::DataSyncManager;
use crate::db::{
    AuthDB, AuthUser, CreateUserInput, LoginRateLimiter, UpdateUserInput, now_epoch,
    permission_labels_json, role_defaults_json, role_labels_json,
};
use crate::observability::{LatencyRing, next_request_id};
use crate::ops::{BanSyncRequest, OpsBridge};
use crate::registry_sync::{RegistrySyncManager, spawn_registry_sync_loop};
use crate::stats_db::StatsDB;
use crate::store::{Store, load_config_sites, spawn_site_pollers};
use crate::traffic::TrafficMeter;

include!(concat!(env!("OUT_DIR"), "/embedded_static.rs"));

pub const WEB_VERSION: &str = match option_env!("WARNO_RELEASE_VERSION") {
    Some(v) => v,
    None => "0.8.0-beta.1",
};
pub static WEB_INSTANCE_ID: LazyLock<String> = LazyLock::new(|| {
    use rand::RngCore;
    let mut buf = [0u8; 8];
    rand::rngs::OsRng.fill_bytes(&mut buf);
    hex::encode(buf)
});
pub static WEB_STARTED_AT: LazyLock<i64> = LazyLock::new(warno_core::time_util::utc_now_timestamp);
pub const DEFAULT_DATA_FEED_URL: &str =
    "https://themosthated258-cmyk.github.io/warno-data/manifest.json";
pub const PROTOCOL_VERSION: u32 = 1;
pub const COOKIE_NAME: &str = "warno_sid";
pub const HEARTBEAT_S: u64 = 15;
pub const HTTP_IDLE_TIMEOUT_S: u64 = 60;
pub const TLS_HANDSHAKE_TIMEOUT_S: u64 = 10;
pub const MAX_BODY_BYTES: usize = 256 * 1024;
pub const MAX_SYNC_BODY_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_SSE_TOTAL: usize = 128;
pub const MAX_SSE_PER_USER: usize = 8;
pub const GRACEFUL_SHUTDOWN_TIMEOUT_S: u64 = 10;
/// 普通接口请求体整体读取超时（秒），防止公网慢速 POST 长期占用连接任务。
pub const BODY_READ_TIMEOUT_S: u64 = 15;
/// 16MB 上传接口（`/api/admin/data-sync`，含 action=upload）请求体整体读取超时（秒）。
pub const UPLOAD_BODY_READ_TIMEOUT_S: u64 = 60;

#[derive(Debug, Clone)]
pub struct WebConfig {
    pub config_path: PathBuf,
    pub bind: String,
    pub port: u16,
    pub interval: f64,
    pub demo: bool,
    pub db_path: Option<PathBuf>,
    pub secure_cookie: bool,
    pub trust_proxy: String,
    pub image_base_url: String,
    pub data_root: PathBuf,
    pub static_dir: Option<PathBuf>,
    pub images_dir: Option<PathBuf>,
    pub data_feed_url: String,
    pub app_release_url: Option<String>,
    pub cert: Option<PathBuf>,
    pub key: Option<PathBuf>,
    pub auto_cert: Option<PathBuf>,
}

#[derive(Clone)]
pub struct WebCtx {
    pub store: Arc<Store>,
    pub db: Option<Arc<AuthDB>>,
    pub stats: Option<Arc<StatsDB>>,
    pub avatars: SteamAvatarService,
    pub ops: OpsBridge,
    pub sync: DataSyncManager,
    pub deck_engine: Arc<RwLock<DeckEngine>>,
    pub traffic: Arc<TrafficMeter>,
    pub metrics: Arc<LatencyRing>,
    pub registry: RegistrySyncManager,
    pub login_limiter: Arc<LoginRateLimiter>,
    pub cp_limiter: Arc<LoginRateLimiter>,
    pub sse_counts: Arc<StdMutex<(usize, HashMap<String, usize>)>>,
    pub secure_cookie: bool,
    pub trust_proxy: String,
    pub image_base_url: String,
    pub data_root: PathBuf,
    pub static_dir: Option<PathBuf>,
    pub images_dir: PathBuf,
    pub ui_build_id: String,
    pub app_update: AppUpdateManager,
    /// 优雅退出信号：收到停止信号后置 true，SSE 长连接据此主动结束。
    pub shutdown: watch::Receiver<bool>,
    /// 普通接口请求体整体读取超时。
    pub body_read_timeout: Duration,
    /// 16MB 上传接口请求体整体读取超时。
    pub upload_body_read_timeout: Duration,
}

struct SseGuard {
    counts: Arc<StdMutex<(usize, HashMap<String, usize>)>>,
    user_key: String,
}

impl Drop for SseGuard {
    fn drop(&mut self) {
        let mut g = lock_unpoisoned(&self.counts);
        g.0 = g.0.saturating_sub(1);
        if let Some(c) = g.1.get_mut(&self.user_key) {
            *c = c.saturating_sub(1);
            if *c == 0 {
                g.1.remove(&self.user_key);
            }
        }
    }
}

fn try_acquire_sse(
    counts: &Arc<StdMutex<(usize, HashMap<String, usize>)>>,
    user_key: &str,
) -> Option<SseGuard> {
    let mut g = lock_unpoisoned(counts);
    let cur_user = g.1.get(user_key).copied().unwrap_or(0);
    if g.0 >= MAX_SSE_TOTAL || cur_user >= MAX_SSE_PER_USER {
        return None;
    }
    g.0 += 1;
    *g.1.entry(user_key.to_string()).or_insert(0) += 1;
    Some(SseGuard {
        counts: counts.clone(),
        user_key: user_key.to_string(),
    })
}

fn mime_for_path(path: &str) -> &'static str {
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "application/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "webp" => "image/webp",
        "jpg" | "jpeg" => "image/jpeg",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        _ => "application/octet-stream",
    }
}

fn is_compressible_mime(mime: &str) -> bool {
    mime.starts_with("application/json")
        || mime.starts_with("text/html")
        || mime.starts_with("application/javascript")
        || mime.starts_with("text/css")
        || mime.starts_with("image/svg+xml")
}

fn maybe_compress(headers: &HeaderMap, mime: &str, raw: &[u8]) -> (Vec<u8>, Option<&'static str>) {
    if raw.len() < 512 || !is_compressible_mime(mime) {
        return (raw.to_vec(), None);
    }
    let ae = headers
        .get(header::ACCEPT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    if ae.contains("br") {
        let mut out = Vec::new();
        let params = brotli::enc::BrotliEncoderParams {
            quality: 4,
            ..Default::default()
        };
        if brotli::BrotliCompress(&mut std::io::Cursor::new(raw), &mut out, &params).is_ok()
            && out.len() < raw.len()
        {
            return (out, Some("br"));
        }
    }
    if ae.contains("gzip") {
        let mut enc = GzEncoder::new(Vec::new(), Compression::fast());
        if enc.write_all(raw).is_ok()
            && let Ok(out) = enc.finish()
            && out.len() < raw.len()
        {
            return (out, Some("gzip"));
        }
    }
    (raw.to_vec(), None)
}

fn resp_bytes(
    status: u16,
    mime: &str,
    raw: &[u8],
    req_headers: &HeaderMap,
    cache_control: &str,
    extra: &[(&str, &str)],
) -> (Response<Body>, u64) {
    let (body, enc) = maybe_compress(req_headers, mime, raw);
    let len = body.len() as u64;
    let mut resp = Response::new(Body::from(body));
    *resp.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let h = resp.headers_mut();
    if let Ok(v) = HeaderValue::from_str(mime) {
        h.insert(header::CONTENT_TYPE, v);
    }
    h.insert(header::CONTENT_LENGTH, HeaderValue::from(len));
    if let Ok(v) = HeaderValue::from_str(cache_control) {
        h.insert(header::CACHE_CONTROL, v);
    }
    h.insert(
        header::HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
    if let Some(e) = enc {
        h.insert(header::CONTENT_ENCODING, HeaderValue::from_static(e));
        h.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    }
    for (k, v) in extra {
        if let (Ok(hn), Ok(hv)) = (
            header::HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(v),
        ) {
            h.insert(hn, hv);
        }
    }
    (resp, len)
}

fn json_resp(
    ctx: &WebCtx,
    req_headers: &HeaderMap,
    user: Option<&AuthUser>,
    status: u16,
    body: Value,
    extra: &[(&str, &str)],
) -> Response<Body> {
    let raw = serde_json::to_vec(&body).unwrap_or_else(|_| b"{}".to_vec());
    let (mut resp, sent) = resp_bytes(
        status,
        "application/json; charset=utf-8",
        &raw,
        req_headers,
        "no-store",
        extra,
    );
    if let Ok(v) = HeaderValue::from_str(&ctx.ui_build_id) {
        resp.headers_mut()
            .insert(header::HeaderName::from_static("x-warno-build"), v);
    }
    resp.headers_mut()
        .insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    ctx.traffic
        .record("api", sent, user.map(|u| u.username.as_str()), true);
    resp
}

fn parse_query_map(query: Option<&str>) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let Some(q) = query else { return map };
    for pair in q.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        map.insert(percent_decode(k), percent_decode(v));
    }
    map
}

fn percent_decode(s: &str) -> String {
    let bytes = s.replace('+', " ").into_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn extract_cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    for val in headers.get_all(header::COOKIE) {
        if let Ok(s) = val.to_str() {
            for part in s.split(';') {
                if let Some((k, v)) = part.trim().split_once('=')
                    && k.trim() == name
                {
                    return Some(v.trim().to_string());
                }
            }
        }
    }
    None
}

fn client_ip(ctx: &WebCtx, headers: &HeaderMap, peer: SocketAddr) -> String {
    let is_loopback = peer.ip().is_loopback();
    if is_loopback {
        let hdr_name = match ctx.trust_proxy.as_str() {
            "cloudflare" => Some("cf-connecting-ip"),
            "nginx" => Some("x-real-ip"),
            _ => None,
        };
        if let Some(hn) = hdr_name
            && let Some(raw) = headers.get(hn).and_then(|v| v.to_str().ok())
        {
            let trimmed = raw.trim();
            if trimmed.parse::<IpAddr>().is_ok() {
                return trimmed.to_string();
            }
        }
    }
    peer.ip().to_string()
}

fn auth_check(
    ctx: &WebCtx,
    headers: &HeaderMap,
    perm: &str,
    room: Option<&str>,
    touch: bool,
) -> Result<(Option<AuthUser>, String), (u16, Value)> {
    let Some(ref db) = ctx.db else {
        // 无 DB：本机只读模式
        if perm == "view" {
            return Ok((None, String::new()));
        }
        return Err((
            403,
            json!({ "ok": false, "error": "本机只读模式不允许写操作" }),
        ));
    };
    let raw_tok = extract_cookie(headers, COOKIE_NAME).unwrap_or_default();
    let Some(user) = db.verify_session(&raw_tok, touch) else {
        return Err((401, json!({ "ok": false, "error": "请先登录" })));
    };
    if !perm.is_empty() && !user.can(perm, room) {
        return Err((
            403,
            json!({ "ok": false, "error": "权限不足或无该房间访问权限" }),
        ));
    }
    Ok((Some(user), raw_tok))
}

fn agent_err_resp(
    ctx: &WebCtx,
    headers: &HeaderMap,
    user: Option<&AuthUser>,
    err: AgentError,
) -> Response<Body> {
    // 下游节点 5xx 统一映射为 502 Bad Gateway：保留节点返回的错误详情，便于与主控自身 500 区分。
    let upstream_5xx = matches!(err.status, Some(s) if (500..600).contains(&s));
    let status = if upstream_5xx {
        502
    } else {
        err.status.unwrap_or(502)
    };
    let body = err
        .data
        .unwrap_or_else(|| json!({ "ok": false, "error": err.message }));
    json_resp(ctx, headers, user, status, body, &[])
}

/// 归一化 `/api/rooms/<seg0>/<seg1>/<action>` 形式的多节点房间路径。
fn normalize_room_segs(ctx: &WebCtx, segs: &[String]) -> Option<(String, Vec<String>)> {
    if segs.len() < 2 {
        return None;
    }
    if segs.len() >= 3 && segs[1] != "deck" && ctx.store.has_site(&segs[0]) {
        let room_id = format!("{}/{}", segs[0], segs[1]);
        return Some((room_id, segs[2..].to_vec()));
    }
    Some((segs[0].clone(), segs[1..].to_vec()))
}

fn load_maps_list(data_root: &Path) -> Vec<Value> {
    for rel in [
        "data/maps_pool.json",
        "meta/maps_pool.json",
        "meta/maps.json",
    ] {
        let p = data_root.join(rel);
        if let Ok(raw) = fs::read_to_string(&p)
            && let Ok(val) = serde_json::from_str::<Value>(&raw)
        {
            if let Some(arr) = val.as_array() {
                return arr.clone();
            }
            if let Some(arr) = val.get("maps").and_then(Value::as_array) {
                return arr.clone();
            }
        }
    }
    Vec::new()
}

fn maps_zh_dict(list: &[Value]) -> Map<String, Value> {
    let mut out = Map::new();
    for item in list {
        if let Some(code) = item.get("code").and_then(Value::as_str) {
            let zh = item
                .get("zh")
                .or_else(|| item.get("name"))
                .and_then(Value::as_str)
                .unwrap_or(code);
            out.insert(code.to_string(), Value::String(zh.to_string()));
        }
    }
    out
}

pub fn build_router(ctx: WebCtx) -> Router {
    Router::new()
        .route("/", any(dispatch))
        .route("/{*path}", any(dispatch))
        .with_state(ctx)
}

async fn dispatch(AxumState(ctx): AxumState<WebCtx>, req: Request<Body>) -> Response<Body> {
    let req_id = next_request_id(&WEB_INSTANCE_ID);
    let method_str = req.method().as_str().to_string();
    let raw_path = req.uri().path().to_string();
    let started = Instant::now();
    let mut resp = dispatch_inner(&ctx, req).await;
    if let Ok(hv) = HeaderValue::from_str(&req_id) {
        resp.headers_mut()
            .insert(header::HeaderName::from_static("x-request-id"), hv);
    }
    let clean_path = raw_path.trim_end_matches('/');
    if (raw_path.starts_with("/api/") || raw_path == "/api") && clean_path != "/api/events" {
        let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
        ctx.metrics.record(
            &method_str,
            clean_path,
            resp.status().as_u16(),
            elapsed_ms,
            &req_id,
        );
    }
    resp
}

async fn dispatch_inner(ctx: &WebCtx, req: Request<Body>) -> Response<Body> {
    let peer = req
        .extensions()
        .get::<SocketAddr>()
        .copied()
        .unwrap_or_else(|| SocketAddr::from(([127, 0, 0, 1], 0)));
    let method = req.method().clone();
    let raw_path = req.uri().path().to_string();
    let query = parse_query_map(req.uri().query());
    let headers = req.headers().clone();
    let ip = client_ip(ctx, &headers, peer);

    // 静态与图片路由
    if !raw_path.starts_with("/api/") && raw_path != "/api" {
        if method != Method::GET && method != Method::HEAD {
            return json_resp(
                ctx,
                &headers,
                None,
                405,
                json!({ "ok": false, "error": "不支持的方法" }),
                &[],
            );
        }
        if let Some(rel) = raw_path.strip_prefix("/images/") {
            return serve_disk_file(ctx, &ctx.images_dir, rel, true, &headers).await;
        }
        let rel = raw_path.trim_start_matches('/');
        let target = if rel.is_empty() { "index.html" } else { rel };
        if let Some(ref ext_dir) = ctx.static_dir {
            return serve_disk_file(ctx, ext_dir, target, false, &headers).await;
        }
        return serve_embedded_static(ctx, target, &headers);
    }

    let path = raw_path.trim_end_matches('/');

    // 公开/特殊 GET 路由
    if method == Method::GET {
        match path {
            "/api/health" => {
                return json_resp(
                    ctx,
                    &headers,
                    None,
                    200,
                    json!({
                        "ok": true,
                        "version": WEB_VERSION,
                        "ui_build_id": ctx.ui_build_id,
                        "instance_id": WEB_INSTANCE_ID.as_str(),
                        "started_at": *WEB_STARTED_AT,
                    }),
                    &[],
                );
            }
            "/api/auth/me" => {
                let Some(ref db) = ctx.db else {
                    return json_resp(
                        ctx,
                        &headers,
                        None,
                        200,
                        json!({ "ok": true, "auth_enabled": false, "user": null }),
                        &[],
                    );
                };
                let raw_tok = extract_cookie(&headers, COOKIE_NAME).unwrap_or_default();
                let user = db.verify_session(&raw_tok, true);
                return json_resp(
                    ctx,
                    &headers,
                    user.as_ref(),
                    200,
                    json!({
                        "ok": true,
                        "auth_enabled": true,
                        "user": user,
                        "role_labels": role_labels_json(),
                        "permission_labels": permission_labels_json(),
                        "role_defaults": role_defaults_json(),
                    }),
                    &[],
                );
            }
            "/api/events" => {
                return handle_sse(ctx, &headers, &query);
            }
            _ => {}
        }
        return handle_api_get(ctx, path, &headers, &query).await;
    }

    // 读取 JSON 请求体（data-sync 允许 16MB，其它 256KB）
    let is_sync_path = path == "/api/admin/data-sync";
    let max_bytes = if is_sync_path {
        MAX_SYNC_BODY_BYTES
    } else {
        MAX_BODY_BYTES
    };
    // 整体读超时：普通接口 15s，16MB 上传（data-sync 的 upload action 走该路由）60s；
    // 防止公网慢速 POST 只发半个 body 长期占坑。
    let body_read_timeout = if is_sync_path {
        ctx.upload_body_read_timeout
    } else {
        ctx.body_read_timeout
    };
    if let Some(cl_val) = headers.get(header::CONTENT_LENGTH)
        && let Ok(cl_str) = cl_val.to_str()
        && let Ok(cl) = cl_str.trim().parse::<i64>()
        && (cl < 0 || (cl as usize) > max_bytes)
    {
        // 先有限排空请求体（≤1MB、≤500ms），避免带着未读数据关闭连接触发 RST，导致客户端收不到 413。
        drain_before_413(req.into_body()).await;
        return json_resp(
            ctx,
            &headers,
            None,
            413,
            json!({ "ok": false, "error": "请求体超过大小上限" }),
            &[],
        );
    }
    // 流式限量读取：即使不带 Content-Length（chunked）也会在超过 max_bytes 的瞬间中止，不会无限缓冲。
    // 外层再包整体读超时：超时返回 408，丢弃读流（连接随后由 hyper 关闭）。
    let body_bytes: Bytes = match tokio::time::timeout(
        body_read_timeout,
        Limited::new(req.into_body(), max_bytes).collect(),
    )
    .await
    {
        Err(_) => {
            return json_resp(
                ctx,
                &headers,
                None,
                408,
                json!({ "ok": false, "error": "请求体读取超时" }),
                &[],
            );
        }
        Ok(Ok(c)) => c.to_bytes(),
        Ok(Err(e)) if e.is::<LengthLimitError>() => {
            return json_resp(
                ctx,
                &headers,
                None,
                413,
                json!({ "ok": false, "error": "请求体超过大小上限" }),
                &[],
            );
        }
        Ok(Err(_)) => {
            return json_resp(
                ctx,
                &headers,
                None,
                400,
                json!({ "ok": false, "error": "读取请求体失败" }),
                &[],
            );
        }
    };
    if body_bytes.len() > max_bytes {
        return json_resp(
            ctx,
            &headers,
            None,
            413,
            json!({ "ok": false, "error": "请求体超过大小上限" }),
            &[],
        );
    }
    let body: Value = if body_bytes.is_empty() {
        json!({})
    } else {
        match serde_json::from_slice::<Value>(&body_bytes) {
            Ok(v) if v.is_object() => v,
            _ => {
                return json_resp(
                    ctx,
                    &headers,
                    None,
                    400,
                    json!({ "ok": false, "error": "请求体必须是合法 JSON 对象" }),
                    &[],
                );
            }
        }
    };

    match method {
        Method::POST => handle_api_post(ctx, path, &headers, &body, &ip).await,
        Method::PATCH => handle_api_patch(ctx, path, &headers, &body, &ip),
        Method::DELETE => handle_api_delete(ctx, path, &headers, &ip),
        _ => json_resp(
            ctx,
            &headers,
            None,
            405,
            json!({ "ok": false, "error": "不支持的 HTTP 方法" }),
            &[],
        ),
    }
}

fn serve_embedded_static(ctx: &WebCtx, rel: &str, headers: &HeaderMap) -> Response<Body> {
    let clean = percent_decode(rel).replace('\\', "/");
    if clean.contains("..") || clean.starts_with('/') {
        return plain_404();
    }
    let Some(bytes) = embedded_static_file(&clean) else {
        return plain_404();
    };
    let (resp, sent) = build_embedded_static_response(&clean, bytes, headers);
    if resp.status() != StatusCode::NOT_MODIFIED {
        ctx.traffic.record("static", sent, None, true);
    }
    resp
}

fn build_embedded_static_response(
    clean: &str,
    bytes: &[u8],
    headers: &HeaderMap,
) -> (Response<Body>, u64) {
    let lower = clean.to_ascii_lowercase();
    let is_html = lower.ends_with(".html");
    let mime = mime_for_path(clean);
    let is_immutable = !is_html
        && (clean.starts_with("assets/")
            || matches!(
                Path::new(clean)
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase()
                    .as_str(),
                "webp" | "png" | "svg" | "ico" | "jpg" | "jpeg"
            ));
    let etag = embedded_etag(bytes);
    let cache = if is_html {
        "no-store, no-cache, must-revalidate"
    } else if is_immutable {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    if !is_html && if_none_match_hit(headers, &etag) {
        return (not_modified(&etag, cache, false), 0);
    }
    let mut extra = vec![("ETag", etag.as_str())];
    if mime.starts_with("image/") {
        extra.push(("Access-Control-Allow-Origin", "*"));
        extra.push(("Timing-Allow-Origin", "*"));
    }
    if is_html {
        extra.push(("Pragma", "no-cache"));
        extra.push(("Expires", "0"));
    }
    let (resp, sent) = resp_bytes(200, mime, bytes, headers, cache, &extra);
    (resp, sent)
}

async fn serve_disk_file(
    ctx: &WebCtx,
    root: &Path,
    rel: &str,
    force_img: bool,
    headers: &HeaderMap,
) -> Response<Body> {
    let decoded = percent_decode(rel).replace('\\', "/");
    let trimmed = decoded.trim_start_matches('/');
    if trimmed.is_empty() || trimmed.contains("..") || trimmed.contains('\0') {
        return plain_404();
    }
    let root_owned = root.to_path_buf();
    let trimmed_owned = trimmed.to_string();
    let Ok(Some((canon_file, len, mtime_ns))) = run_blocking_bounded(
        "检查静态文件路径与元数据",
        DEFAULT_BLOCKING_EXEC_TIMEOUT,
        move || {
            let Ok(canon_root) = root_owned.canonicalize() else {
                return None;
            };
            let full = root_owned.join(&trimmed_owned);
            let Ok(canon_file) = full.canonicalize() else {
                return None;
            };
            if !canon_file.starts_with(&canon_root) || !canon_file.is_file() {
                return None;
            }
            let Ok(meta) = fs::metadata(&canon_file) else {
                return None;
            };
            let mtime_ns = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            Some((canon_file, meta.len(), mtime_ns))
        },
    )
    .await
    else {
        return plain_404();
    };
    let etag = format!("\"{:x}-{:x}\"", len, mtime_ns);
    let ext = canon_file
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let is_img = force_img || matches!(ext.as_str(), "webp" | "png" | "svg" | "jpg" | "jpeg");
    let lower_trimmed = trimmed.to_ascii_lowercase();
    let is_html = lower_trimmed.ends_with(".html") || ext == "html";
    let is_immutable = !is_html && (is_img || ext == "ico" || trimmed.starts_with("assets/"));
    let cache = if is_html {
        "no-store, no-cache, must-revalidate"
    } else if is_immutable {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    if !is_html && if_none_match_hit(headers, &etag) {
        return not_modified(&etag, cache, is_img);
    }
    let Ok(bytes) = tokio::fs::read(&canon_file).await else {
        return plain_404();
    };
    let mime = mime_for_path(trimmed);
    let mut extra = vec![("ETag", etag.as_str())];
    if is_img {
        extra.push(("Access-Control-Allow-Origin", "*"));
        extra.push(("Timing-Allow-Origin", "*"));
    }
    if is_html {
        extra.push(("Pragma", "no-cache"));
        extra.push(("Expires", "0"));
    }
    let (resp, sent) = resp_bytes(200, mime, &bytes, headers, cache, &extra);
    ctx.traffic.record(
        if force_img { "images" } else { "static" },
        sent,
        None,
        true,
    );
    resp
}

fn if_none_match_hit(headers: &HeaderMap, etag: &str) -> bool {
    let Some(inm) = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    inm.split(',').any(|t| {
        let s = t.trim().trim_start_matches("W/");
        s == etag || s == "*"
    })
}

fn not_modified(etag: &str, cache: &str, is_img: bool) -> Response<Body> {
    let mut resp = Response::new(Body::empty());
    *resp.status_mut() = StatusCode::NOT_MODIFIED;
    let h = resp.headers_mut();
    h.insert(header::CONTENT_LENGTH, HeaderValue::from_static("0"));
    if let Ok(v) = HeaderValue::from_str(etag) {
        h.insert(header::ETAG, v);
    }
    if let Ok(v) = HeaderValue::from_str(cache) {
        h.insert(header::CACHE_CONTROL, v);
    }
    h.insert(
        header::HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
    if is_img {
        h.insert(
            header::ACCESS_CONTROL_ALLOW_ORIGIN,
            HeaderValue::from_static("*"),
        );
    }
    resp
}

fn plain_404() -> Response<Body> {
    let mut resp = Response::new(Body::from("not found"));
    *resp.status_mut() = StatusCode::NOT_FOUND;
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    resp.headers_mut()
        .insert(header::CONTENT_LENGTH, HeaderValue::from_static("9"));
    resp
}

/// SSE `/api/events`：绝不开启 gzip/brotli 压缩，支持 `Last-Event-ID` 优先、15s ping 与即时踢线 `auth_revoked`。
fn handle_sse(
    ctx: &WebCtx,
    headers: &HeaderMap,
    query: &HashMap<String, String>,
) -> Response<Body> {
    let (user_opt, raw_tok) = match auth_check(ctx, headers, "view", None, false) {
        Ok(v) => v,
        Err((s, b)) => return json_resp(ctx, headers, None, s, b, &[]),
    };
    let user_key = user_opt
        .as_ref()
        .map(|u| u.username.clone())
        .unwrap_or_else(|| "anonymous".to_string());
    let Some(guard) = try_acquire_sse(&ctx.sse_counts, &user_key) else {
        return json_resp(
            ctx,
            headers,
            user_opt.as_ref(),
            429,
            json!({ "ok": false, "error": "实时连接数已达上限" }),
            &[],
        );
    };

    // Last-Event-ID 严格覆盖 ?since=
    let start_cursor: u64 = headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
        .or_else(|| {
            query
                .get("since")
                .and_then(|s| s.trim().parse::<u64>().ok())
        })
        .unwrap_or(0);

    let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(64);
    let ctx_c = ctx.clone();

    tokio::spawn(async move {
        let _guard = guard;
        let mut sd = ctx_c.shutdown.clone();
        let mut cursor = start_cursor;
        let init = Bytes::from_static(b": connected\n\n");
        ctx_c
            .traffic
            .record("sse", init.len() as u64, Some(&user_key), true);
        if tx.send(Ok(init)).await.is_err() {
            return;
        }

        loop {
            // 服务端优雅退出：主动结束 SSE 流，避免长连接拖住进程退出
            if *sd.borrow() {
                return;
            }
            // 每轮检查会话是否被吊销/禁用（touch=false 零写放大）
            let (allowed_opt, can_rcon, is_authed) = if let Some(ref db) = ctx_c.db {
                match db.verify_session(&raw_tok, false) {
                    Some(fresh) if fresh.can("view", None) => {
                        let allowed = if fresh.role == "superadmin" {
                            None
                        } else {
                            Some(fresh.allowed_rooms.clone())
                        };
                        (allowed, fresh.can("rcon", None), true)
                    }
                    _ => {
                        let bye = Bytes::from_static(
                            b"event: auth_revoked\ndata: {\"kind\":\"auth_revoked\"}\n\n",
                        );
                        let _ = tx.send(Ok(bye)).await;
                        return;
                    }
                }
            } else {
                (None, false, false)
            };

            let (evs, complete, locked_seq) =
                ctx_c
                    .store
                    .events_since(cursor, allowed_opt.as_deref(), can_rcon);
            if !complete {
                let snap = ctx_c.store.snapshot_for(allowed_opt.as_deref());
                let seq = snap
                    .get("seq")
                    .and_then(Value::as_u64)
                    .unwrap_or(locked_seq);
                let mut payload = json!({
                    "kind": "snapshot",
                    "seq": seq,
                    "snapshot": snap,
                });
                if is_authed {
                    payload["room_passwords"] =
                        Value::Object(ctx_c.store.room_passwords_for(allowed_opt.as_deref()));
                }
                let frame = format!("id: {seq}\nevent: snapshot\ndata: {payload}\n\n");
                let b = Bytes::from(frame);
                ctx_c
                    .traffic
                    .record("sse", b.len() as u64, Some(&user_key), false);
                if tx.send(Ok(b)).await.is_err() {
                    return;
                }
                cursor = seq;
                continue;
            }
            if !evs.is_empty() {
                for ev in evs {
                    let seq = ev.get("seq").and_then(Value::as_u64).unwrap_or(locked_seq);
                    let kind = ev.get("kind").and_then(Value::as_str).unwrap_or("message");
                    let data = serde_json::to_string(&ev).unwrap_or_else(|_| "{}".into());
                    let frame = format!("id: {seq}\nevent: {kind}\ndata: {data}\n\n");
                    let b = Bytes::from(frame);
                    ctx_c
                        .traffic
                        .record("sse", b.len() as u64, Some(&user_key), false);
                    if tx.send(Ok(b)).await.is_err() {
                        return;
                    }
                    cursor = cursor.max(seq);
                }
                if locked_seq > cursor {
                    cursor = locked_seq;
                }
                continue;
            }
            if locked_seq > cursor {
                cursor = locked_seq;
            }

            let notified = ctx_c.store.notify.notified();
            tokio::select! {
                _ = notified => {}
                _ = tokio::time::sleep(Duration::from_secs(HEARTBEAT_S)) => {
                    let ping = format!(
                        "event: ping\ndata: {{\"kind\":\"ping\",\"t\":{}}}\n\n",
                        now_epoch() as i64
                    );
                    let b = Bytes::from(ping);
                    ctx_c.traffic.record("sse", b.len() as u64, Some(&user_key), false);
                    if tx.send(Ok(b)).await.is_err() {
                        return;
                    }
                }
                _ = wait_shutdown_flag(&mut sd) => {
                    return;
                }
            }
        }
    });

    let body = Body::from_stream(ReceiverStream::new(rx));
    let mut resp = Response::new(body);
    *resp.status_mut() = StatusCode::OK;
    let h = resp.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream; charset=utf-8"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(header::CONNECTION, HeaderValue::from_static("close"));
    h.insert(
        header::HeaderName::from_static("x-accel-buffering"),
        HeaderValue::from_static("no"),
    );
    resp
}

async fn handle_api_get(
    ctx: &WebCtx,
    path: &str,
    headers: &HeaderMap,
    query: &HashMap<String, String>,
) -> Response<Body> {
    // 1) 通用 view 接口
    match path {
        "/api/hello" => {
            let (user, _) = match auth_check(ctx, headers, "view", None, true) {
                Ok(v) => v,
                Err((s, b)) => return json_resp(ctx, headers, None, s, b, &[]),
            };
            let allowed = user
                .as_ref()
                .filter(|u| u.role != "superadmin")
                .map(|u| u.allowed_rooms.as_slice());
            let snap = ctx.store.snapshot_for(allowed);
            let seq = snap.get("seq").and_then(Value::as_u64).unwrap_or(0);
            let maps = maps_zh_dict(&load_maps_list(&ctx.data_root));
            let room_pws = if user.is_some() {
                ctx.store.room_passwords_for(allowed)
            } else {
                Map::new()
            };
            return json_resp(
                ctx,
                headers,
                user.as_ref(),
                200,
                json!({
                    "ok": true,
                    "protocol": PROTOCOL_VERSION,
                    "version": WEB_VERSION,
                    "seq": seq,
                    "snapshot": snap,
                    "maps": maps,
                    "room_passwords": room_pws,
                    "image_base_url": ctx.image_base_url,
                    "user": user,
                    "ui_build_id": ctx.ui_build_id,
                }),
                &[],
            );
        }
        "/api/poll" => {
            let (user, _) = match auth_check(ctx, headers, "view", None, true) {
                Ok(v) => v,
                Err((s, b)) => return json_resp(ctx, headers, None, s, b, &[]),
            };
            let allowed = user
                .as_ref()
                .filter(|u| u.role != "superadmin")
                .map(|u| u.allowed_rooms.as_slice());
            let can_rcon = user.as_ref().is_some_and(|u| u.can("rcon", None));
            let since = query
                .get("since")
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);
            let (evs, complete, locked_seq) = ctx.store.events_since(since, allowed, can_rcon);
            if complete {
                return json_resp(
                    ctx,
                    headers,
                    user.as_ref(),
                    200,
                    json!({
                        "ok": true,
                        "events": evs,
                        "last_seq": locked_seq,
                        "ui_build_id": ctx.ui_build_id,
                    }),
                    &[],
                );
            }
            let snap = ctx.store.snapshot_for(allowed);
            let seq = snap
                .get("seq")
                .and_then(Value::as_u64)
                .unwrap_or(locked_seq);
            let mut body = json!({
                "ok": true,
                "snapshot": snap,
                "last_seq": seq,
                "ui_build_id": ctx.ui_build_id,
            });
            if user.is_some() {
                body["room_passwords"] = Value::Object(ctx.store.room_passwords_for(allowed));
            }
            return json_resp(ctx, headers, user.as_ref(), 200, body, &[]);
        }
        "/api/meta/maps" => {
            let (user, _) = match auth_check(ctx, headers, "view", None, true) {
                Ok(v) => v,
                Err((s, b)) => return json_resp(ctx, headers, None, s, b, &[]),
            };
            return json_resp(
                ctx,
                headers,
                user.as_ref(),
                200,
                json!({ "ok": true, "maps": load_maps_list(&ctx.data_root) }),
                &[],
            );
        }
        "/api/meta/units" => {
            let (user, _) = match auth_check(ctx, headers, "view", None, true) {
                Ok(v) => v,
                Err((s, b)) => return json_resp(ctx, headers, None, s, b, &[]),
            };
            let units: Vec<Value> = {
                let eng = read_unpoisoned(&ctx.deck_engine);
                let mut ids: Vec<u32> = eng.unit_names.keys().copied().collect();
                ids.sort_unstable();
                ids.into_iter()
                    .map(|id| {
                        let name = eng.unit_names.get(&id).cloned().unwrap_or_default();
                        let up = eng.unit_prices.get(&id);
                        let cat = up.map(|u| u.cat.as_str()).unwrap_or("");
                        let price = up.and_then(|u| u.price).unwrap_or(0);
                        json!({
                            "id": id,
                            "name": name,
                            "cat": cat,
                            "cat_label": category_label(cat),
                            "price": price,
                        })
                    })
                    .collect()
            };
            return json_resp(
                ctx,
                headers,
                user.as_ref(),
                200,
                json!({ "ok": true, "units": units }),
                &[],
            );
        }
        "/api/deck/divisions" => {
            let (user, _) = match auth_check(ctx, headers, "view", None, true) {
                Ok(v) => v,
                Err((s, b)) => return json_resp(ctx, headers, None, s, b, &[]),
            };
            let divs: Vec<Value> = {
                let eng = read_unpoisoned(&ctx.deck_engine);
                let mut ids: Vec<u32> = eng.div_meta.keys().copied().collect();
                ids.sort_unstable();
                ids.into_iter()
                    .filter_map(|id| {
                        let m = eng.div_meta.get(&id)?;
                        if !m.playable {
                            return None;
                        }
                        let dp = eng.div_packs.get(&id);
                        Some(json!({
                            "id": id,
                            "name": dp.and_then(|p| p.name.as_deref()).unwrap_or(""),
                            "zh": dp.and_then(|p| p.zh.as_deref()).unwrap_or(""),
                            "country": dp.and_then(|p| p.country.as_deref()).unwrap_or(""),
                            "coal": m.coal,
                            "coal_label": coalition_label(m.coal),
                            "max_ap": dp.and_then(|p| p.max).unwrap_or(50),
                        }))
                    })
                    .collect()
            };
            return json_resp(
                ctx,
                headers,
                user.as_ref(),
                200,
                json!({ "ok": true, "divisions": divs }),
                &[],
            );
        }
        _ => {}
    }

    if let Some(id_str) = path.strip_prefix("/api/deck/divisions/") {
        let (user, _) = match auth_check(ctx, headers, "view", None, true) {
            Ok(v) => v,
            Err((s, b)) => return json_resp(ctx, headers, None, s, b, &[]),
        };
        let Ok(div_id) = id_str.parse::<u32>() else {
            return json_resp(
                ctx,
                headers,
                user.as_ref(),
                400,
                json!({ "ok": false, "error": "师 ID 必须是数字" }),
                &[],
            );
        };
        let detail = {
            let eng = read_unpoisoned(&ctx.deck_engine);
            eng.division_catalog(div_id)
                .and_then(|cat| serde_json::to_value(cat).ok())
        };
        return match detail {
            Some(d) => json_resp(
                ctx,
                headers,
                user.as_ref(),
                200,
                json!({ "ok": true, "division": d }),
                &[],
            ),
            None => json_resp(
                ctx,
                headers,
                user.as_ref(),
                404,
                json!({ "ok": false, "error": format!("未找到师 {div_id}") }),
                &[],
            ),
        };
    }

    // 1.5) 历史统计、玩家双身份证档案与节点遥测接口
    if path == "/api/stats/registry/lookup" {
        let (user, _) = match auth_check(ctx, headers, "view", None, true) {
            Ok(v) => v,
            Err((s, b)) => return json_resp(ctx, headers, None, s, b, &[]),
        };
        let eid = query.get("eugnet_id").map(String::as_str);
        let s64 = query.get("steam64").map(String::as_str);
        let res = ctx.registry.lookup(eid, s64).await;
        let status = if res.get("ok").and_then(Value::as_bool) == Some(false) {
            400
        } else {
            200
        };
        return json_resp(ctx, headers, user.as_ref(), status, res, &[]);
    }
    if let Some(rest) = path.strip_prefix("/api/stats/players/")
        && let Some(eid) = rest.strip_suffix("/decks")
    {
        let (user, _) = match auth_check(ctx, headers, "view", None, true) {
            Ok(v) => v,
            Err((s, b)) => return json_resp(ctx, headers, None, s, b, &[]),
        };
        let Some(ref stats) = ctx.stats else {
            return json_resp(
                ctx,
                headers,
                user.as_ref(),
                503,
                json!({ "ok": false, "error": "统计库未启用" }),
                &[],
            );
        };
        let lim = query
            .get("limit")
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(30)
            .clamp(1, 100);
        let st_c = stats.clone();
        let eid_s = eid.to_string();
        let list_res = run_blocking_bounded(
            "查询玩家历史卡组",
            DEFAULT_BLOCKING_EXEC_TIMEOUT,
            move || st_c.list_player_decks(&eid_s, lim),
        )
        .await
        .and_then(|r| r);
        return match list_res {
            Ok(items) => json_resp(
                ctx,
                headers,
                user.as_ref(),
                200,
                json!({ "ok": true, "eugnet_id": eid, "items": items }),
                &[],
            ),
            Err(e) => json_resp(
                ctx,
                headers,
                user.as_ref(),
                500,
                json!({ "ok": false, "error": e }),
                &[],
            ),
        };
    }

    match path {
        "/api/avatars" => {
            let (user, _) = match auth_check(ctx, headers, "view", None, true) {
                Ok(v) => v,
                Err((s, b)) => return json_resp(ctx, headers, None, s, b, &[]),
            };
            let raw_ids = query.get("ids").map(String::as_str).unwrap_or("");
            let ids: Vec<String> = raw_ids
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            let (map, pending) = ctx.avatars.lookup_batch(&ids);
            return json_resp(
                ctx,
                headers,
                user.as_ref(),
                200,
                json!({ "ok": true, "avatars": map, "pending": pending }),
                &[],
            );
        }
        "/api/stats/players" => {
            let (user, _) = match auth_check(ctx, headers, "view", None, true) {
                Ok(v) => v,
                Err((s, b)) => return json_resp(ctx, headers, None, s, b, &[]),
            };
            let Some(ref stats) = ctx.stats else {
                return json_resp(
                    ctx,
                    headers,
                    user.as_ref(),
                    503,
                    json!({ "ok": false, "error": "统计库未启用" }),
                    &[],
                );
            };
            let q = query.get("q").map(String::as_str).unwrap_or("");
            let div_filter = query
                .get("division")
                .and_then(|s| s.trim().parse::<u32>().ok());
            let lim = query
                .get("limit")
                .and_then(|s| s.parse::<i64>().ok())
                .unwrap_or(50);
            let off = query
                .get("offset")
                .and_then(|s| s.parse::<i64>().ok())
                .unwrap_or(0);
            let include_ip = ctx.db.is_none()
                || user
                    .as_ref()
                    .is_some_and(|u| matches!(u.role.as_str(), "admin" | "superadmin"));
            let ban_only = query
                .get("ban_only")
                .is_some_and(|s| matches!(s.trim(), "1" | "true" | "yes"));
            return match stats.search_players(q, div_filter, lim, off, include_ip, ban_only) {
                Ok(v) => {
                    if let Some(items) = v.get("items").and_then(Value::as_array) {
                        for item in items {
                            let s64 = item.get("steam64").and_then(Value::as_str).unwrap_or("");
                            let av = item.get("avatar_url").and_then(Value::as_str).unwrap_or("");
                            if !s64.is_empty() && av.is_empty() {
                                ctx.avatars.enqueue(s64);
                            }
                        }
                    }
                    json_resp(ctx, headers, user.as_ref(), 200, v, &[])
                }
                Err(e) => json_resp(
                    ctx,
                    headers,
                    user.as_ref(),
                    500,
                    json!({ "ok": false, "error": e }),
                    &[],
                ),
            };
        }
        "/api/stats/matches" => {
            let (user, _) = match auth_check(ctx, headers, "view", None, true) {
                Ok(v) => v,
                Err((s, b)) => return json_resp(ctx, headers, None, s, b, &[]),
            };
            let Some(ref stats) = ctx.stats else {
                return json_resp(
                    ctx,
                    headers,
                    user.as_ref(),
                    503,
                    json!({ "ok": false, "error": "统计库未启用" }),
                    &[],
                );
            };
            let room = query.get("room").map(String::as_str).unwrap_or("");
            let lim = query
                .get("limit")
                .and_then(|s| s.parse::<i64>().ok())
                .unwrap_or(50);
            return match stats.recent_matches(room, lim) {
                Ok(items) => json_resp(
                    ctx,
                    headers,
                    user.as_ref(),
                    200,
                    json!({ "ok": true, "items": items }),
                    &[],
                ),
                Err(e) => json_resp(
                    ctx,
                    headers,
                    user.as_ref(),
                    500,
                    json!({ "ok": false, "error": e }),
                    &[],
                ),
            };
        }
        "/api/stats/overview" => {
            let (user, _) = match auth_check(ctx, headers, "view", None, true) {
                Ok(v) => v,
                Err((s, b)) => return json_resp(ctx, headers, None, s, b, &[]),
            };
            let Some(ref stats) = ctx.stats else {
                return json_resp(
                    ctx,
                    headers,
                    user.as_ref(),
                    503,
                    json!({ "ok": false, "error": "统计库未启用" }),
                    &[],
                );
            };
            let days = query
                .get("days")
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(7);
            return match stats.overview(days) {
                Ok(v) => json_resp(ctx, headers, user.as_ref(), 200, v, &[]),
                Err(e) => json_resp(
                    ctx,
                    headers,
                    user.as_ref(),
                    500,
                    json!({ "ok": false, "error": e }),
                    &[],
                ),
            };
        }
        "/api/telemetry" => {
            let (user, _) = match auth_check(ctx, headers, "view", None, true) {
                Ok(v) => v,
                Err((s, b)) => return json_resp(ctx, headers, None, s, b, &[]),
            };
            let is_admin = ctx.db.is_none()
                || user
                    .as_ref()
                    .is_some_and(|u| matches!(u.role.as_str(), "admin" | "superadmin"));
            if !is_admin {
                return json_resp(
                    ctx,
                    headers,
                    user.as_ref(),
                    403,
                    json!({ "ok": false, "error": "宿主机与容器硬件遥测仅管理员可见" }),
                    &[],
                );
            }
            let live = query
                .get("live")
                .is_some_and(|s| matches!(s.trim(), "1" | "true" | "yes"));
            let mut body = if live {
                ctx.store.refresh_all_telemetry().await
            } else {
                ctx.store.sites_telemetry_json()
            };
            if let Some(obj) = body.as_object_mut() {
                obj.insert("observability".to_string(), ctx.metrics.snapshot());
            }
            return json_resp(ctx, headers, user.as_ref(), 200, body, &[]);
        }
        "/api/whats-new" => {
            let (user, _) = match auth_check(ctx, headers, "view", None, true) {
                Ok(v) => v,
                Err((s, b)) => return json_resp(ctx, headers, None, s, b, &[]),
            };
            let installed = ctx.app_update.installed_release_snapshot();
            let release_name = installed
                .as_ref()
                .map(|n| n.release_name.clone())
                .unwrap_or_default();
            let release_notes = installed
                .as_ref()
                .map(|n| n.release_notes.clone())
                .unwrap_or_default();
            let release_url = installed
                .as_ref()
                .map(|n| n.release_url.clone())
                .unwrap_or_default();
            let published_at = installed
                .as_ref()
                .map(|n| n.published_at.clone())
                .unwrap_or_default();
            let changelog = ctx.sync.latest_changelog_snapshot();
            return json_resp(
                ctx,
                headers,
                user.as_ref(),
                200,
                json!({
                    "ok": true,
                    "app_version": WEB_VERSION,
                    "app_display_version": format_display_version(WEB_VERSION),
                    "ui_build_id": ctx.ui_build_id,
                    "release_name": release_name,
                    "release_notes": release_notes,
                    "release_url": release_url,
                    "published_at": published_at,
                    "data_version": changelog.get("data_version").cloned().unwrap_or(Value::Null),
                    "data_headline": changelog.get("headline").cloned().unwrap_or(Value::Null),
                    "data_changelog_markdown": changelog.get("markdown").cloned().unwrap_or(Value::Null),
                    "data_changelog_generated_at": changelog.get("generated_at").cloned().unwrap_or(Value::Null),
                }),
                &[],
            );
        }
        _ => {}
    }

    if let Some(steam64) = path.strip_prefix("/api/avatar/") {
        let (user, _) = match auth_check(ctx, headers, "view", None, true) {
            Ok(v) => v,
            Err((s, b)) => return json_resp(ctx, headers, None, s, b, &[]),
        };
        return match ctx.avatars.fetch_avatar_image_bytes(steam64).await {
            Ok((bytes, ct)) => {
                let ukey = user.as_ref().map(|u| u.username.as_str());
                ctx.traffic.record("images", bytes.len() as u64, ukey, true);
                let mut resp = Response::new(Body::from(bytes));
                *resp.status_mut() = StatusCode::OK;
                let h = resp.headers_mut();
                h.insert(header::CONTENT_TYPE, HeaderValue::from_static(ct));
                h.insert(
                    header::CACHE_CONTROL,
                    HeaderValue::from_static("public, max-age=604800, immutable"),
                );
                resp
            }
            Err(_) => {
                let mut resp = Response::new(Body::empty());
                *resp.status_mut() = StatusCode::NOT_FOUND;
                resp
            }
        };
    }

    // 2) superadmin 管理接口
    if path.starts_with("/api/admin/") {
        let (user, _) = match auth_check(ctx, headers, "view", None, true) {
            Ok(v) => v,
            Err((s, b)) => return json_resp(ctx, headers, None, s, b, &[]),
        };
        if user.as_ref().is_none_or(|u| u.role != "superadmin") {
            return json_resp(
                ctx,
                headers,
                user.as_ref(),
                403,
                json!({ "ok": false, "error": "仅超级管理员可访问" }),
                &[],
            );
        }
        let Some(ref db) = ctx.db else {
            return json_resp(
                ctx,
                headers,
                user.as_ref(),
                503,
                json!({ "ok": false, "error": "未启用数据库" }),
                &[],
            );
        };
        match path {
            "/api/admin/users" => {
                let users = db.list_users().unwrap_or_default();
                return json_resp(
                    ctx,
                    headers,
                    user.as_ref(),
                    200,
                    json!({ "ok": true, "users": users }),
                    &[],
                );
            }
            "/api/admin/audit" => {
                let lim = query
                    .get("limit")
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(100);
                let off = query
                    .get("offset")
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0);
                let items = db
                    .query_audit(
                        query.get("username").map(String::as_str).unwrap_or(""),
                        query.get("action").map(String::as_str).unwrap_or(""),
                        query.get("room").map(String::as_str).unwrap_or(""),
                        lim,
                        off,
                    )
                    .unwrap_or_default();
                return json_resp(
                    ctx,
                    headers,
                    user.as_ref(),
                    200,
                    json!({ "ok": true, "items": items }),
                    &[],
                );
            }
            "/api/admin/rcon-history" => {
                let lim = query
                    .get("limit")
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(100);
                let off = query
                    .get("offset")
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0);
                let items = db
                    .query_rcon_history(
                        query.get("username").map(String::as_str).unwrap_or(""),
                        query.get("room").map(String::as_str).unwrap_or(""),
                        query.get("source").map(String::as_str).unwrap_or(""),
                        lim,
                        off,
                    )
                    .unwrap_or_default();
                return json_resp(
                    ctx,
                    headers,
                    user.as_ref(),
                    200,
                    json!({ "ok": true, "items": items }),
                    &[],
                );
            }
            "/api/admin/traffic" => {
                return json_resp(
                    ctx,
                    headers,
                    user.as_ref(),
                    200,
                    json!({
                        "ok": true,
                        "traffic": ctx.traffic.snapshot(),
                        "observability": ctx.metrics.snapshot(),
                    }),
                    &[],
                );
            }
            "/api/admin/observability" => {
                return json_resp(
                    ctx,
                    headers,
                    user.as_ref(),
                    200,
                    json!({
                        "ok": true,
                        "observability": ctx.metrics.snapshot(),
                        "registry": ctx.registry.status_snapshot(),
                    }),
                    &[],
                );
            }
            "/api/admin/registry" => {
                return json_resp(
                    ctx,
                    headers,
                    user.as_ref(),
                    200,
                    json!({
                        "ok": true,
                        "registry": ctx.registry.status_snapshot(),
                    }),
                    &[],
                );
            }
            "/api/admin/snapshots" => {
                let lim = query
                    .get("limit")
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(50);
                let items = db
                    .list_snapshots(
                        query.get("scope").map(String::as_str).unwrap_or(""),
                        query.get("room").map(String::as_str).unwrap_or(""),
                        lim,
                    )
                    .unwrap_or_default();
                return json_resp(
                    ctx,
                    headers,
                    user.as_ref(),
                    200,
                    json!({ "ok": true, "items": items }),
                    &[],
                );
            }
            "/api/admin/data-manifest" => {
                let mp = ctx.data_root.join("meta").join("data_manifest.json");
                let manifest: Value = fs::read_to_string(&mp)
                    .ok()
                    .and_then(|s| serde_json::from_str(&s).ok())
                    .unwrap_or_else(|| json!({}));
                return json_resp(
                    ctx,
                    headers,
                    user.as_ref(),
                    200,
                    json!({
                        "ok": true,
                        "data_version": ctx.store.data_version(),
                        "manifest": manifest,
                    }),
                    &[],
                );
            }
            "/api/admin/data-sync/check" => {
                let feed_url = query.get("feed_url").map(String::as_str);
                return match ctx.sync.check_feed(feed_url).await {
                    Ok(v) => json_resp(ctx, headers, user.as_ref(), 200, v, &[]),
                    Err(e) => json_resp(
                        ctx,
                        headers,
                        user.as_ref(),
                        400,
                        json!({ "ok": false, "error": e }),
                        &[],
                    ),
                };
            }
            "/api/admin/data-sync/status" => {
                return json_resp(
                    ctx,
                    headers,
                    user.as_ref(),
                    200,
                    ctx.sync.pull_status(),
                    &[],
                );
            }
            "/api/admin/data-sync/update-notice" => {
                if query.get("refresh").map(String::as_str) == Some("1") {
                    let feed_url = query.get("feed_url").map(String::as_str);
                    let _ = ctx.sync.refresh_update_notice(feed_url).await;
                }
                return json_resp(
                    ctx,
                    headers,
                    user.as_ref(),
                    200,
                    ctx.sync.update_notice_snapshot(),
                    &[],
                );
            }
            "/api/admin/app-update/notice" => {
                let notice = if query.get("refresh").map(String::as_str) == Some("1") {
                    Some(ctx.app_update.refresh_notice().await)
                } else {
                    ctx.app_update.notice_snapshot()
                };
                return json_resp(
                    ctx,
                    headers,
                    user.as_ref(),
                    200,
                    json!({
                        "ok": true,
                        "current_version": WEB_VERSION,
                        "app_display_version": format_display_version(WEB_VERSION),
                        "ui_build_id": ctx.ui_build_id,
                        "poll_interval_secs": APP_UPDATE_POLL_INTERVAL_SECS,
                        "notice": notice,
                        "self_upgrade_capable": local_upgrade_capable(),
                        "self_force_upgrade_capable": local_force_upgrade_capable(),
                    }),
                    &[],
                );
            }
            "/api/admin/app-update/nodes" => {
                let sites = ctx.store.sites_list.clone();
                let site_healthes = futures_util::future::join_all(sites.iter().map(|site| {
                    let client = site.client.clone();
                    async move { client.health().await }
                }))
                .await;
                let mut loopback_agent_upgrade_capable = false;
                let mut loopback_agent_force_upgrade_capable = false;
                for (site, health) in sites.iter().zip(site_healthes.iter()) {
                    if is_loopback_agent_url(&site.client.base_url)
                        && let Ok(h) = health
                    {
                        if h.get("upgrade_capable").and_then(Value::as_bool) == Some(true) {
                            loopback_agent_upgrade_capable = true;
                        }
                        if h.get("force_upgrade_capable").and_then(Value::as_bool) == Some(true) {
                            loopback_agent_force_upgrade_capable = true;
                        }
                    }
                }
                let site_entries: Vec<Value> = sites
                    .iter()
                    .zip(site_healthes)
                    .map(|(site, health)| {
                        let site_id = site.site_id.clone();
                        let loopback = is_loopback_agent_url(&site.client.base_url);
                        match health {
                            Ok(h) => {
                                let current_version = h
                                    .get("agent")
                                    .and_then(Value::as_str)
                                    .unwrap_or("");
                                json!({
                                    "id": site_id,
                                    "name": site_id.clone(),
                                    "is_self": false,
                                    "shares_host_with_web": loopback,
                                    "online": true,
                                    "current_version": current_version,
                                    "display_version": format_display_version(current_version),
                                    "instance_id": h.get("instance_id").cloned().unwrap_or(Value::Null),
                                    "started_at": h.get("started_at").cloned().unwrap_or(Value::Null),
                                    "upgrade_capable": if loopback {
                                        local_upgrade_capable()
                                    } else {
                                        h.get("upgrade_capable").and_then(Value::as_bool).unwrap_or(false)
                                    },
                                    "force_upgrade_capable": if loopback {
                                        local_force_upgrade_capable()
                                    } else {
                                        h.get("force_upgrade_capable").and_then(Value::as_bool).unwrap_or(false)
                                    },
                                    "error": Value::Null,
                                })
                            }
                            Err(e) => json!({
                                "id": site_id,
                                "name": site_id.clone(),
                                "is_self": false,
                                "shares_host_with_web": loopback,
                                "online": false,
                                "current_version": "",
                                "display_version": "",
                                "instance_id": Value::Null,
                                "started_at": Value::Null,
                                "upgrade_capable": if loopback { local_upgrade_capable() } else { false },
                                "force_upgrade_capable": if loopback { local_force_upgrade_capable() } else { false },
                                "error": e.to_string(),
                            }),
                        }
                    })
                    .collect();
                let mut nodes = vec![json!({
                    "id": "__self__",
                    "name": "本机主控面板",
                    "is_self": true,
                    "shares_host_with_web": true,
                    "online": true,
                    "current_version": WEB_VERSION,
                    "display_version": format_display_version(WEB_VERSION),
                    "instance_id": WEB_INSTANCE_ID.as_str(),
                    "started_at": *WEB_STARTED_AT,
                    "upgrade_capable": local_upgrade_capable() || loopback_agent_upgrade_capable,
                    "force_upgrade_capable": local_force_upgrade_capable() || loopback_agent_force_upgrade_capable,
                    "error": Value::Null,
                })];
                nodes.extend(site_entries);
                let notice = ctx.app_update.notice_snapshot();
                let latest_version = notice
                    .as_ref()
                    .map(|n| n.latest_version.clone())
                    .filter(|v| !v.is_empty())
                    .unwrap_or_else(|| WEB_VERSION.to_string());
                let has_update = notice.as_ref().is_some_and(|n| n.has_update);
                let app_display_version = format_display_version(WEB_VERSION);
                let latest_display_version = format_display_version(&latest_version);
                let release_name = notice
                    .as_ref()
                    .map(|n| n.release_name.clone())
                    .unwrap_or_default();
                let release_notes = notice
                    .as_ref()
                    .map(|n| n.release_notes.clone())
                    .unwrap_or_default();
                let release_url = notice
                    .as_ref()
                    .map(|n| n.release_url.clone())
                    .unwrap_or_default();
                let published_at = notice
                    .as_ref()
                    .map(|n| n.published_at.clone())
                    .unwrap_or_default();
                return json_resp(
                    ctx,
                    headers,
                    user.as_ref(),
                    200,
                    json!({
                        "ok": true,
                        "current_version": WEB_VERSION,
                        "app_display_version": app_display_version,
                        "latest_version": latest_version,
                        "latest_display_version": latest_display_version,
                        "release_name": release_name,
                        "release_notes": release_notes,
                        "release_url": release_url,
                        "published_at": published_at,
                        "has_update": has_update,
                        "nodes": nodes,
                    }),
                    &[],
                );
            }
            "/api/admin/app-update/logs" => {
                let node = query
                    .get("node")
                    .map(String::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("__self__")
                    .to_string();
                let lines = query
                    .get("lines")
                    .and_then(|s| s.trim().parse::<usize>().ok())
                    .unwrap_or(80)
                    .clamp(20, 200);
                if node == "__self__" {
                    let mut v = run_blocking_bounded(
                        "读取本机升级日志",
                        DEFAULT_BLOCKING_EXEC_TIMEOUT,
                        move || read_local_upgrade_log(lines),
                    )
                    .await
                    .unwrap_or_else(|e| json!({ "ok": false, "error": e }));
                    v["node"] = json!(node);
                    return json_resp(ctx, headers, user.as_ref(), 200, v, &[]);
                }
                let site = ctx
                    .store
                    .sites_list
                    .iter()
                    .find(|s| s.site_id == node)
                    .cloned();
                let Some(site) = site else {
                    return json_resp(
                        ctx,
                        headers,
                        user.as_ref(),
                        400,
                        json!({ "ok": false, "node": node, "error": "未知节点" }),
                        &[],
                    );
                };
                if is_loopback_agent_url(&site.client.base_url) {
                    let mut v = run_blocking_bounded(
                        "读取本机升级日志",
                        DEFAULT_BLOCKING_EXEC_TIMEOUT,
                        move || read_local_upgrade_log(lines),
                    )
                    .await
                    .unwrap_or_else(|e| json!({ "ok": false, "error": e }));
                    v["node"] = json!(node);
                    return json_resp(ctx, headers, user.as_ref(), 200, v, &[]);
                }
                return match site.client.get_upgrade_log(lines).await {
                    Ok(mut v) => {
                        if let Some(obj) = v.as_object_mut() {
                            obj.insert("node".to_string(), json!(node));
                        }
                        json_resp(ctx, headers, user.as_ref(), 200, v, &[])
                    }
                    Err(e) => json_resp(
                        ctx,
                        headers,
                        user.as_ref(),
                        400,
                        json!({ "ok": false, "node": node, "error": e.to_string() }),
                        &[],
                    ),
                };
            }
            _ => {}
        }
    }

    // 3) 房间 GET 接口
    if let Some(rest) = path.strip_prefix("/api/rooms/") {
        let segs: Vec<String> = rest.split('/').map(percent_decode).collect();
        let Some((room, tail)) = normalize_room_segs(ctx, &segs) else {
            return json_resp(
                ctx,
                headers,
                None,
                404,
                json!({ "ok": false, "error": "未知房间接口" }),
                &[],
            );
        };
        if tail.is_empty() {
            return json_resp(
                ctx,
                headers,
                None,
                404,
                json!({ "ok": false, "error": "未知房间接口" }),
                &[],
            );
        }
        match tail[0].as_str() {
            "backups" => {
                let kind = query
                    .get("kind")
                    .map(String::as_str)
                    .filter(|s| !s.is_empty());
                let req_perm = match kind {
                    Some("bans") => "ban",
                    Some("maps") => "room_ops",
                    Some("variables") | Some("admins") | Some("all") | None => "config_edit",
                    Some(_) => {
                        return json_resp(
                            ctx,
                            headers,
                            None,
                            400,
                            json!({ "ok": false, "error": "不支持的备份类型 kind" }),
                            &[],
                        );
                    }
                };
                let (user, _) = match auth_check(ctx, headers, req_perm, Some(&room), true) {
                    Ok(v) => v,
                    Err((s, b)) => return json_resp(ctx, headers, None, s, b, &[]),
                };
                return match ctx.ops.list_backups(&room, kind).await {
                    Ok(v) => json_resp(ctx, headers, user.as_ref(), 200, v, &[]),
                    Err(e) => agent_err_resp(ctx, headers, user.as_ref(), e),
                };
            }
            "pins" => {
                let (user, _) = match auth_check(ctx, headers, "deck_edit", Some(&room), true) {
                    Ok(v) => v,
                    Err((s, b)) => return json_resp(ctx, headers, None, s, b, &[]),
                };
                return match ctx.ops.get_deck_pins(&room).await {
                    Ok(v) => json_resp(ctx, headers, user.as_ref(), 200, v, &[]),
                    Err(e) => agent_err_resp(ctx, headers, user.as_ref(), e),
                };
            }
            "rcon-history" => {
                let (user, _) = match auth_check(ctx, headers, "rcon", Some(&room), true) {
                    Ok(v) => v,
                    Err((s, b)) => return json_resp(ctx, headers, None, s, b, &[]),
                };
                let lim = query
                    .get("limit")
                    .and_then(|s| s.parse::<i64>().ok())
                    .unwrap_or(80)
                    .clamp(1, 200);
                let items = ctx
                    .db
                    .as_ref()
                    .and_then(|db| db.query_rcon_history("", &room, "", lim, 0).ok())
                    .unwrap_or_default();
                return json_resp(
                    ctx,
                    headers,
                    user.as_ref(),
                    200,
                    json!({ "ok": true, "room": room, "items": items }),
                    &[],
                );
            }
            "bans" => {
                let (user, _) = match auth_check(ctx, headers, "ban", Some(&room), true) {
                    Ok(v) => v,
                    Err((s, b)) => return json_resp(ctx, headers, None, s, b, &[]),
                };
                return match ctx.ops.get_bans(&room).await {
                    Ok(mut v) => {
                        // 用 warno_stats.db 补全被封玩家的 steam_id / 名字 / Steam 头像 URL
                        if let Some(ref st_db) = ctx.stats {
                            let ban_pairs: Vec<(String, String)> = v
                                .get("bans")
                                .and_then(Value::as_object)
                                .map(|m| {
                                    m.iter()
                                        .map(|(k, val)| {
                                            (k.clone(), val.as_str().unwrap_or("").to_string())
                                        })
                                        .collect()
                                })
                                .unwrap_or_default();
                            if !ban_pairs.is_empty() {
                                for (eid, exp_str) in &ban_pairs {
                                    match parse_ban_expiry_opt(exp_str) {
                                        ParsedBanExpiry::Permanent => {
                                            let _ = st_db.upsert_active_ban_from_ini(
                                                eid,
                                                None,
                                                "来自服务器封禁列表",
                                            );
                                        }
                                        ParsedBanExpiry::Until(ts) => {
                                            let _ = st_db.upsert_active_ban_from_ini(
                                                eid,
                                                Some(ts),
                                                "来自服务器封禁列表",
                                            );
                                        }
                                        ParsedBanExpiry::InvalidOrExpired => {}
                                    }
                                }
                                let eids: Vec<String> =
                                    ban_pairs.iter().map(|(k, _)| k.clone()).collect();
                                let exp_map: HashMap<String, String> =
                                    ban_pairs.into_iter().collect();
                                let profiles = st_db.lookup_profiles_by_eugnet(&eids);
                                if let Some(dmap) = v
                                    .as_object_mut()
                                    .map(|obj| {
                                        obj.entry("details".to_string())
                                            .or_insert_with(|| Value::Object(Map::new()))
                                    })
                                    .and_then(Value::as_object_mut)
                                {
                                    for (eid, prof) in profiles {
                                        let p_s64 = prof
                                            .get("steam_id")
                                            .and_then(Value::as_str)
                                            .unwrap_or("");
                                        let p_name = prof
                                            .get("last_name")
                                            .and_then(Value::as_str)
                                            .unwrap_or("");
                                        let p_av = prof
                                            .get("avatar_url")
                                            .and_then(Value::as_str)
                                            .unwrap_or("");
                                        if !p_s64.is_empty() && p_av.is_empty() {
                                            ctx.avatars.enqueue(p_s64);
                                        }
                                        let exp_str =
                                            exp_map.get(&eid).cloned().unwrap_or_default();
                                        let entry = dmap.entry(eid.clone()).or_insert_with(|| {
                                            json!({
                                                "expires_at": exp_str,
                                                "original_name": "",
                                                "last_name": "",
                                                "steam_id": "",
                                                "reason": "",
                                                "banned_by": "",
                                                "banned_at": 0,
                                            })
                                        });
                                        if let Some(em) = entry.as_object_mut() {
                                            if em
                                                .get("steam_id")
                                                .and_then(Value::as_str)
                                                .unwrap_or("")
                                                .is_empty()
                                                && !p_s64.is_empty()
                                            {
                                                em.insert("steam_id".to_string(), json!(p_s64));
                                            }
                                            if em
                                                .get("last_name")
                                                .and_then(Value::as_str)
                                                .unwrap_or("")
                                                .is_empty()
                                                && !p_name.is_empty()
                                            {
                                                em.insert("last_name".to_string(), json!(p_name));
                                            }
                                            if !p_av.is_empty() {
                                                em.insert("avatar_url".to_string(), json!(p_av));
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        json_resp(ctx, headers, user.as_ref(), 200, v, &[])
                    }
                    Err(e) => agent_err_resp(ctx, headers, user.as_ref(), e),
                };
            }
            "bans-diff" => {
                // 只读差异对比：有 AuthDB 时要求 ban 权限并按房间范围过滤；无 AuthDB 只读模式（auth=false）按 view 放行
                let required_perm = if ctx.db.is_some() { "ban" } else { "view" };
                let (user, _) = match auth_check(ctx, headers, required_perm, Some(&room), true) {
                    Ok(v) => v,
                    Err((s, b)) => return json_resp(ctx, headers, None, s, b, &[]),
                };
                let mut allowed: Vec<String> = match user.as_ref() {
                    Some(u) => ctx
                        .store
                        .all_canonical_rooms()
                        .into_iter()
                        .filter(|r| u.can("ban", Some(r)))
                        .collect(),
                    None => ctx.store.all_canonical_rooms(),
                };
                if allowed.is_empty() {
                    allowed.push(room.clone());
                }
                return match ctx.ops.bans_diff(&room, &allowed).await {
                    Ok(v) => json_resp(ctx, headers, user.as_ref(), 200, v, &[]),
                    Err(e) => agent_err_resp(ctx, headers, user.as_ref(), e),
                };
            }
            "guard" => {
                let (user, _) = match auth_check(ctx, headers, "view", Some(&room), true) {
                    Ok(v) => v,
                    Err((s, b)) => return json_resp(ctx, headers, None, s, b, &[]),
                };
                return match ctx.ops.get_guard(&room).await {
                    Ok(v) => json_resp(ctx, headers, user.as_ref(), 200, v, &[]),
                    Err(e) => agent_err_resp(ctx, headers, user.as_ref(), e),
                };
            }
            "rotation" => {
                let (user, _) = match auth_check(ctx, headers, "view", Some(&room), true) {
                    Ok(v) => v,
                    Err((s, b)) => return json_resp(ctx, headers, None, s, b, &[]),
                };
                return match ctx.ops.get_rotation(&room).await {
                    Ok(v) => json_resp(ctx, headers, user.as_ref(), 200, v, &[]),
                    Err(e) => agent_err_resp(ctx, headers, user.as_ref(), e),
                };
            }
            "variables" => {
                let auth_edit = auth_check(ctx, headers, "config_edit", Some(&room), true);
                let (user, can_edit) = match auth_edit {
                    Ok((u, _)) => (u, true),
                    Err((403, _)) => {
                        match auth_check(ctx, headers, "room_ops", Some(&room), true) {
                            Ok((u, _)) => (u, false),
                            Err((s, b)) => return json_resp(ctx, headers, None, s, b, &[]),
                        }
                    }
                    Err((s, b)) => return json_resp(ctx, headers, None, s, b, &[]),
                };
                return match ctx.ops.get_variables(&room, can_edit).await {
                    Ok(v) => {
                        let st = if v.get("ok").and_then(Value::as_bool).unwrap_or(true) {
                            200
                        } else {
                            400
                        };
                        json_resp(ctx, headers, user.as_ref(), st, v, &[])
                    }
                    Err(e) => agent_err_resp(ctx, headers, user.as_ref(), e),
                };
            }
            "deck" if tail.len() >= 2 => {
                let (user, _) = match auth_check(ctx, headers, "view", Some(&room), true) {
                    Ok(v) => v,
                    Err((s, b)) => return json_resp(ctx, headers, None, s, b, &[]),
                };
                return match ctx.ops.get_player_deck(&room, &tail[1]).await {
                    Ok(v) => json_resp(ctx, headers, user.as_ref(), 200, v, &[]),
                    Err(e) => agent_err_resp(ctx, headers, user.as_ref(), e),
                };
            }
            _ => {}
        }
    }

    json_resp(
        ctx,
        headers,
        None,
        404,
        json!({ "ok": false, "error": "未知接口" }),
        &[],
    )
}

fn cookie_header_value(ctx: &WebCtx, token: &str, max_age: i64) -> String {
    let sec = if ctx.secure_cookie { "; Secure" } else { "" };
    format!("{COOKIE_NAME}={token}; Path=/; HttpOnly; SameSite=Lax{sec}; Max-Age={max_age}")
}

fn parse_string_vec(v: Option<&Value>) -> Vec<String> {
    match v {
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(|x| match x {
                Value::String(s) => Some(s.clone()),
                Value::Number(n) => Some(n.to_string()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn json_to_string(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => {
            if *b {
                "1".to_string()
            } else {
                "0".to_string()
            }
        }
        _ => String::new(),
    }
}

fn json_to_i64(v: Option<&Value>) -> Option<i64> {
    match v {
        Some(Value::Number(n)) => n.as_i64(),
        Some(Value::String(s)) => s.trim().parse::<i64>().ok(),
        Some(Value::Bool(b)) => Some(i64::from(*b)),
        _ => None,
    }
}

fn json_to_f64(v: Option<&Value>) -> Option<f64> {
    match v {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

async fn handle_api_post(
    ctx: &WebCtx,
    path: &str,
    headers: &HeaderMap,
    body: &Value,
    ip: &str,
) -> Response<Body> {
    match path {
        "/api/auth/login" => {
            let Some(ref db) = ctx.db else {
                return json_resp(
                    ctx,
                    headers,
                    None,
                    400,
                    json!({ "ok": false, "error": "当前未启用账号系统" }),
                    &[],
                );
            };
            let username = body
                .get("username")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let password = body.get("password").and_then(Value::as_str).unwrap_or("");
            if let Some(wait_s) = ctx.login_limiter.check_blocked(ip, username) {
                let ra = wait_s.to_string();
                return json_resp(
                    ctx,
                    headers,
                    None,
                    429,
                    json!({ "ok": false, "error": format!("尝试过于频繁，请 {wait_s} 秒后再试") }),
                    &[("Retry-After", &ra)],
                );
            }
            match db.authenticate(username, password) {
                Ok(user) => {
                    ctx.login_limiter.record_ok(ip, username);
                    let ua = headers
                        .get(header::USER_AGENT)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    let Ok((raw_tok, _)) = db.create_session(&user.username, ip, ua) else {
                        return json_resp(
                            ctx,
                            headers,
                            None,
                            500,
                            json!({ "ok": false, "error": "创建会话失败" }),
                            &[],
                        );
                    };
                    let ck = cookie_header_value(ctx, &raw_tok, db.session_ttl_s as i64);
                    db.log_audit(
                        &user.username,
                        &user.role,
                        ip,
                        "login",
                        "",
                        "",
                        &json!({}),
                        true,
                        "ok",
                    );
                    return json_resp(
                        ctx,
                        headers,
                        Some(&user),
                        200,
                        json!({ "ok": true, "user": user }),
                        &[("Set-Cookie", &ck)],
                    );
                }
                Err("disabled") => {
                    return json_resp(
                        ctx,
                        headers,
                        None,
                        403,
                        json!({ "ok": false, "error": "账号已被禁用" }),
                        &[],
                    );
                }
                Err(_) => {
                    ctx.login_limiter.record_fail(ip, username);
                    return json_resp(
                        ctx,
                        headers,
                        None,
                        401,
                        json!({ "ok": false, "error": "用户名或密码错误" }),
                        &[],
                    );
                }
            }
        }
        "/api/auth/logout" => {
            if let Some(ref db) = ctx.db
                && let Some(tok) = extract_cookie(headers, COOKIE_NAME)
            {
                db.revoke_session(&tok);
            }
            let ck = cookie_header_value(ctx, "", 0);
            return json_resp(
                ctx,
                headers,
                None,
                200,
                json!({ "ok": true }),
                &[("Set-Cookie", &ck)],
            );
        }
        "/api/auth/change-password" => {
            let (Some(user), raw_tok) = (match auth_check(ctx, headers, "", None, true) {
                Ok((u, t)) => (u, t),
                Err((s, b)) => return json_resp(ctx, headers, None, s, b, &[]),
            }) else {
                return json_resp(
                    ctx,
                    headers,
                    None,
                    401,
                    json!({ "ok": false, "error": "请先登录" }),
                    &[],
                );
            };
            let Some(db) = ctx.db.as_ref() else {
                return json_resp(
                    ctx,
                    headers,
                    Some(&user),
                    503,
                    json!({ "ok": false, "error": "认证数据库未启用" }),
                    &[],
                );
            };
            if let Some(wait_s) = ctx.cp_limiter.check_blocked(ip, &user.username) {
                let ra = wait_s.to_string();
                return json_resp(
                    ctx,
                    headers,
                    Some(&user),
                    429,
                    json!({ "ok": false, "error": format!("尝试过于频繁，请 {wait_s} 秒后再试") }),
                    &[("Retry-After", &ra)],
                );
            }
            let old_pw = body
                .get("old_password")
                .and_then(Value::as_str)
                .unwrap_or("");
            let new_pw = body
                .get("new_password")
                .and_then(Value::as_str)
                .unwrap_or("");
            match db.change_own_password(&user.username, old_pw, new_pw, &raw_tok) {
                Ok(revoked) => {
                    ctx.cp_limiter.record_ok(ip, &user.username);
                    db.log_audit(
                        &user.username,
                        &user.role,
                        ip,
                        "change_password",
                        "",
                        &user.username,
                        &json!({ "revoked_other_sessions": revoked }),
                        true,
                        "ok",
                    );
                    return json_resp(
                        ctx,
                        headers,
                        Some(&user),
                        200,
                        json!({ "ok": true, "revoked_other_sessions": revoked }),
                        &[],
                    );
                }
                Err(msg) => {
                    // 契约要求：旧密码错误返回 400 而非 401（避免误踢登录）
                    ctx.cp_limiter.record_fail(ip, &user.username);
                    return json_resp(
                        ctx,
                        headers,
                        Some(&user),
                        400,
                        json!({ "ok": false, "error": msg }),
                        &[],
                    );
                }
            }
        }
        "/api/deck/decode" => {
            let (user, _) = match auth_check(ctx, headers, "view", None, true) {
                Ok(v) => v,
                Err((s, b)) => return json_resp(ctx, headers, None, s, b, &[]),
            };
            let code = body.get("code").and_then(Value::as_str).unwrap_or("");
            let banned_ids: HashSet<u32> = body
                .get("banned_ids")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_u64().map(|n| n as u32))
                        .collect()
                })
                .unwrap_or_default();
            let res = {
                let eng = read_unpoisoned(&ctx.deck_engine);
                eng.decode_deck(code, &banned_ids)
            };
            return match res {
                Ok(dec) => json_resp(
                    ctx,
                    headers,
                    user.as_ref(),
                    200,
                    serde_json::to_value(dec).unwrap_or_else(|_| json!({ "ok": true })),
                    &[],
                ),
                Err(e) => json_resp(
                    ctx,
                    headers,
                    user.as_ref(),
                    400,
                    json!({ "ok": false, "error": e.to_string() }),
                    &[],
                ),
            };
        }
        "/api/deck/validate" => {
            let (user, _) = match auth_check(ctx, headers, "deck_edit", None, true) {
                Ok(v) => v,
                Err((s, b)) => return json_resp(ctx, headers, None, s, b, &[]),
            };
            let division = body.get("division").and_then(Value::as_u64).unwrap_or(0) as u32;
            let version = body.get("version").and_then(Value::as_u64).unwrap_or(3) as u32;
            let modded = body.get("modded").and_then(Value::as_u64).unwrap_or(0) as u32;
            let tail = body.get("tail").and_then(Value::as_str).unwrap_or("000010");
            let cards: Vec<DeckCard> = body
                .get("cards")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();
            let res = {
                let eng = read_unpoisoned(&ctx.deck_engine);
                eng.validate_and_encode(division, &cards, version, modded, tail)
            };
            let status = if res.ok { 200 } else { 400 };
            return json_resp(
                ctx,
                headers,
                user.as_ref(),
                status,
                serde_json::to_value(res).unwrap_or_else(|_| json!({ "ok": false })),
                &[],
            );
        }
        _ => {}
    }

    // superadmin POST 接口
    if path.starts_with("/api/admin/") {
        let (user, _) = match auth_check(ctx, headers, "view", None, true) {
            Ok(v) => v,
            Err((s, b)) => return json_resp(ctx, headers, None, s, b, &[]),
        };
        if user.as_ref().is_none_or(|u| u.role != "superadmin") {
            return json_resp(
                ctx,
                headers,
                user.as_ref(),
                403,
                json!({ "ok": false, "error": "仅超级管理员可操作" }),
                &[],
            );
        }
        let Some(ref db) = ctx.db else {
            return json_resp(
                ctx,
                headers,
                user.as_ref(),
                503,
                json!({ "ok": false, "error": "未启用数据库" }),
                &[],
            );
        };
        let actor = user.as_ref().map(|u| u.username.as_str()).unwrap_or("");
        match path {
            "/api/admin/users" => {
                if let Ok(snap) = db.export_users_snapshot() {
                    let _ = db.save_snapshot("users", "", "新增用户前自动备份", actor, true, &snap);
                }
                let inp = CreateUserInput {
                    username: body
                        .get("username")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    password: body
                        .get("password")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    role: body
                        .get("role")
                        .and_then(Value::as_str)
                        .unwrap_or("viewer")
                        .to_string(),
                    display_name: body
                        .get("display_name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    permissions: body
                        .get("permissions")
                        .map(|_| parse_string_vec(body.get("permissions"))),
                    allowed_rooms: body
                        .get("allowed_rooms")
                        .map(|_| parse_string_vec(body.get("allowed_rooms"))),
                    enabled: body.get("enabled").and_then(Value::as_bool).unwrap_or(true),
                    created_by: actor.to_string(),
                };
                return match db.create_user(inp) {
                    Ok(created) => {
                        db.log_audit(
                            actor,
                            "superadmin",
                            ip,
                            "user_create",
                            "",
                            &created.username,
                            &json!({ "role": created.role }),
                            true,
                            "ok",
                        );
                        json_resp(
                            ctx,
                            headers,
                            user.as_ref(),
                            201,
                            json!({ "ok": true, "user": created }),
                            &[],
                        )
                    }
                    Err(e) => json_resp(
                        ctx,
                        headers,
                        user.as_ref(),
                        400,
                        json!({ "ok": false, "error": e }),
                        &[],
                    ),
                };
            }
            "/api/admin/snapshots" => {
                let scope = body.get("scope").and_then(Value::as_str).unwrap_or("");
                let room = body.get("room").and_then(Value::as_str).unwrap_or("");
                let label = body
                    .get("label")
                    .and_then(Value::as_str)
                    .unwrap_or("手动快照");
                let payload = match scope {
                    "users" => match db.export_users_snapshot() {
                        Ok(v) => v,
                        Err(e) => {
                            return json_resp(
                                ctx,
                                headers,
                                user.as_ref(),
                                500,
                                json!({ "ok": false, "error": e }),
                                &[],
                            );
                        }
                    },
                    "guard" => {
                        if room.is_empty() {
                            return json_resp(
                                ctx,
                                headers,
                                user.as_ref(),
                                400,
                                json!({ "ok": false, "error": "缺少 room" }),
                                &[],
                            );
                        }
                        match ctx.ops.get_guard(room).await {
                            Ok(v) => v.get("guard").cloned().unwrap_or_else(|| json!({})),
                            Err(e) => return agent_err_resp(ctx, headers, user.as_ref(), e),
                        }
                    }
                    "rotation" => {
                        if room.is_empty() {
                            return json_resp(
                                ctx,
                                headers,
                                user.as_ref(),
                                400,
                                json!({ "ok": false, "error": "缺少 room" }),
                                &[],
                            );
                        }
                        match ctx.ops.get_rotation(room).await {
                            Ok(v) => json!({ "maps": v.get("maps").cloned().unwrap_or(json!([])) }),
                            Err(e) => return agent_err_resp(ctx, headers, user.as_ref(), e),
                        }
                    }
                    "variables" => {
                        if room.is_empty() {
                            return json_resp(
                                ctx,
                                headers,
                                user.as_ref(),
                                400,
                                json!({ "ok": false, "error": "缺少 room" }),
                                &[],
                            );
                        }
                        match ctx.ops.get_variables(room, true).await {
                            Ok(v) => {
                                json!({ "entries": v.get("entries").cloned().unwrap_or(json!([])) })
                            }
                            Err(e) => return agent_err_resp(ctx, headers, user.as_ref(), e),
                        }
                    }
                    "bans" => {
                        if room.is_empty() {
                            return json_resp(
                                ctx,
                                headers,
                                user.as_ref(),
                                400,
                                json!({ "ok": false, "error": "缺少 room" }),
                                &[],
                            );
                        }
                        match ctx.ops.get_bans(room).await {
                            Ok(v) => {
                                json!({ "bans": v.get("bans").cloned().unwrap_or(json!({})) })
                            }
                            Err(e) => return agent_err_resp(ctx, headers, user.as_ref(), e),
                        }
                    }
                    _ => {
                        return json_resp(
                            ctx,
                            headers,
                            user.as_ref(),
                            400,
                            json!({ "ok": false, "error": "未知快照 scope" }),
                            &[],
                        );
                    }
                };
                return match db.save_snapshot(scope, room, label, actor, false, &payload) {
                    Ok(snap) => json_resp(
                        ctx,
                        headers,
                        user.as_ref(),
                        201,
                        json!({ "ok": true, "snapshot": snap }),
                        &[],
                    ),
                    Err(e) => json_resp(
                        ctx,
                        headers,
                        user.as_ref(),
                        400,
                        json!({ "ok": false, "error": e }),
                        &[],
                    ),
                };
            }
            "/api/admin/app-update/apply" => {
                if user.as_ref().is_none_or(|u| u.role != "superadmin") {
                    return json_resp(
                        ctx,
                        headers,
                        user.as_ref(),
                        403,
                        json!({ "ok": false, "error": "仅超级管理员可访问" }),
                        &[],
                    );
                }
                let force = body.get("force").and_then(Value::as_bool).unwrap_or(false);
                struct NodeInfo {
                    site_id: String,
                    shares_host: bool,
                    online: bool,
                    upgrade_capable: bool,
                    force_upgrade_capable: bool,
                }
                let sites = ctx.store.sites_list.clone();
                let healths = futures_util::future::join_all(sites.iter().map(|site| {
                    let client = site.client.clone();
                    async move { client.health().await.ok() }
                }))
                .await;
                let infos: Vec<NodeInfo> = sites
                    .iter()
                    .zip(healths)
                    .map(|(site, health)| {
                        let loopback = is_loopback_agent_url(&site.client.base_url);
                        let (online, upgrade_capable, force_upgrade_capable) = match health {
                            Some(h) => (
                                true,
                                h.get("upgrade_capable")
                                    .and_then(Value::as_bool)
                                    .unwrap_or(false),
                                h.get("force_upgrade_capable")
                                    .and_then(Value::as_bool)
                                    .unwrap_or(false),
                            ),
                            None => (false, false, false),
                        };
                        NodeInfo {
                            site_id: site.site_id.clone(),
                            shares_host: loopback,
                            online,
                            upgrade_capable,
                            force_upgrade_capable,
                        }
                    })
                    .collect();
                let explicit: Vec<String> = body
                    .get("targets")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(|s| s.trim().to_string()))
                            .filter(|s| !s.is_empty())
                            .collect()
                    })
                    .unwrap_or_default();
                let mut need_self = false;
                let mut selected: Vec<usize> = Vec::new();
                let mut results: Vec<Value> = Vec::new();
                if explicit.is_empty() {
                    let local_self_capable = if force {
                        local_force_upgrade_capable()
                    } else {
                        local_upgrade_capable()
                    };
                    let loopback_self_capable = infos.iter().any(|info| {
                        info.shares_host
                            && info.online
                            && (if force {
                                info.force_upgrade_capable
                            } else {
                                info.upgrade_capable
                            })
                    });
                    if local_self_capable || loopback_self_capable {
                        need_self = true;
                    }
                    for (idx, info) in infos.iter().enumerate() {
                        let capable = if force {
                            info.force_upgrade_capable
                        } else {
                            info.upgrade_capable
                        };
                        if info.online && capable {
                            if info.shares_host {
                                need_self = true;
                            } else {
                                selected.push(idx);
                            }
                        }
                    }
                } else {
                    for target in &explicit {
                        if target == "__self__" {
                            need_self = true;
                            continue;
                        }
                        if let Some((idx, info)) =
                            infos.iter().enumerate().find(|(_, i)| i.site_id == *target)
                        {
                            if info.shares_host {
                                need_self = true;
                            } else if !info.online {
                                results.push(json!({
                                    "id": info.site_id,
                                    "name": info.site_id,
                                    "is_self": false,
                                    "ok": false,
                                    "triggered": false,
                                    "message": "节点离线，无法触发升级",
                                }));
                            } else if !(if force {
                                info.force_upgrade_capable
                            } else {
                                info.upgrade_capable
                            }) {
                                results.push(json!({
                                    "id": info.site_id,
                                    "name": info.site_id,
                                    "is_self": false,
                                    "ok": false,
                                    "triggered": false,
                                    "message": if force {
                                        "节点未激活强制重装服务"
                                    } else {
                                        "节点未激活一键升级服务"
                                    },
                                }));
                            } else {
                                selected.push(idx);
                            }
                        } else {
                            results.push(json!({
                                "id": target,
                                "name": target,
                                "is_self": false,
                                "ok": false,
                                "triggered": false,
                                "message": "未知节点",
                            }));
                        }
                    }
                }
                if need_self && ctx.sync.is_pull_running() {
                    return json_resp(
                        ctx,
                        headers,
                        user.as_ref(),
                        409,
                        json!({
                            "ok": false,
                            "error": "游戏数据正在热更新，请等待几秒完成后再升级主控机"
                        }),
                        &[],
                    );
                }
                let remote_results =
                    futures_util::future::join_all(selected.into_iter().map(|idx| {
                        let site = sites[idx].clone();
                        async move {
                            let id = site.site_id.clone();
                            match site.client.trigger_upgrade(force).await {
                                Ok(v) => {
                                    let ok = v.get("ok").and_then(Value::as_bool).unwrap_or(true);
                                    let triggered =
                                        v.get("triggered").and_then(Value::as_bool).unwrap_or(ok);
                                    let message = v
                                        .get("message")
                                        .and_then(Value::as_str)
                                        .unwrap_or(if triggered {
                                            "已触发升级"
                                        } else {
                                            "升级任务未触发"
                                        })
                                        .to_string();
                                    json!({
                                        "id": id,
                                        "name": id,
                                        "is_self": false,
                                        "ok": ok,
                                        "triggered": triggered,
                                        "message": message,
                                    })
                                }
                                Err(e) => json!({
                                    "id": id,
                                    "name": id,
                                    "is_self": false,
                                    "ok": false,
                                    "triggered": false,
                                    "message": e.to_string(),
                                }),
                            }
                        }
                    }))
                    .await;
                results.extend(remote_results);
                let mut self_triggered = false;
                if need_self {
                    let local_capable = if force {
                        local_force_upgrade_capable()
                    } else {
                        local_upgrade_capable()
                    };
                    if local_capable {
                        match ctx.app_update.trigger_local_upgrade(force).await {
                            Ok(()) => {
                                self_triggered = true;
                                results.push(json!({
                                    "id": "__self__",
                                    "name": "本机主控面板",
                                    "is_self": true,
                                    "ok": true,
                                    "triggered": true,
                                    "message": if force {
                                        "已触发本机强制重装任务"
                                    } else {
                                        "已触发本机安全升级任务"
                                    },
                                }));
                            }
                            Err(e) => {
                                results.push(json!({
                                    "id": "__self__",
                                    "name": "本机主控面板",
                                    "is_self": true,
                                    "ok": false,
                                    "triggered": false,
                                    "message": e,
                                }));
                            }
                        }
                    } else if let Some((idx, _)) = infos.iter().enumerate().find(|(_, info)| {
                        info.shares_host
                            && info.online
                            && (if force {
                                info.force_upgrade_capable
                            } else {
                                info.upgrade_capable
                            })
                    }) {
                        match sites[idx].client.trigger_upgrade(force).await {
                            Ok(v) => {
                                let ok = v.get("ok").and_then(Value::as_bool).unwrap_or(true);
                                let triggered =
                                    v.get("triggered").and_then(Value::as_bool).unwrap_or(ok);
                                let message = v
                                    .get("message")
                                    .and_then(Value::as_str)
                                    .unwrap_or(if triggered {
                                        "已触发本机升级"
                                    } else {
                                        "本机升级任务未触发"
                                    })
                                    .to_string();
                                if triggered {
                                    self_triggered = true;
                                }
                                results.push(json!({
                                    "id": "__self__",
                                    "name": "本机主控面板",
                                    "is_self": true,
                                    "ok": ok,
                                    "triggered": triggered,
                                    "message": message,
                                }));
                            }
                            Err(e) => {
                                results.push(json!({
                                    "id": "__self__",
                                    "name": "本机主控面板",
                                    "is_self": true,
                                    "ok": false,
                                    "triggered": false,
                                    "message": e.to_string(),
                                }));
                            }
                        }
                    } else {
                        results.push(json!({
                            "id": "__self__",
                            "name": "本机主控面板",
                            "is_self": true,
                            "ok": false,
                            "triggered": false,
                            "message": if force {
                                "本机强制重装能力未就绪：请先启用 .path 触发器或本机回环 Agent"
                            } else {
                                "本机一键升级能力未就绪：请先启用 .path 触发器或本机回环 Agent"
                            },
                        }));
                    }
                }
                let any_triggered = self_triggered
                    || results
                        .iter()
                        .any(|r| r.get("triggered").and_then(Value::as_bool).unwrap_or(false));
                let error_msg = if results.is_empty() {
                    "没有在线且支持一键升级的节点".to_string()
                } else if !any_triggered {
                    "升级任务未触发，请查看各节点返回信息".to_string()
                } else {
                    String::new()
                };
                db.log_audit(
                    actor,
                    "superadmin",
                    ip,
                    "app_upgrade_trigger",
                    "",
                    "app_update",
                    &json!({
                        "targets": explicit,
                        "force": force,
                        "self_triggered": self_triggered,
                        "any_triggered": any_triggered,
                        "results": results,
                    }),
                    any_triggered,
                    if any_triggered { "ok" } else { "error" },
                );
                let status = if any_triggered { 202 } else { 400 };
                return json_resp(
                    ctx,
                    headers,
                    user.as_ref(),
                    status,
                    json!({
                        "ok": any_triggered,
                        "force": force,
                        "self_triggered": self_triggered,
                        "results": results,
                        "error": if error_msg.is_empty() { Value::Null } else { Value::String(error_msg) },
                    }),
                    &[],
                );
            }
            "/api/admin/data-sync" => {
                let action = body.get("action").and_then(Value::as_str).unwrap_or("");
                let res = match action {
                    "begin" => ctx.sync.begin(),
                    "upload" => {
                        let tx_id = body.get("tx_id").and_then(Value::as_str).unwrap_or("");
                        let files = body
                            .get("files")
                            .and_then(Value::as_array)
                            .map(Vec::as_slice)
                            .unwrap_or(&[]);
                        ctx.sync.upload(tx_id, files)
                    }
                    "commit" => {
                        let tx_id = body.get("tx_id").and_then(Value::as_str).unwrap_or("");
                        let dv = body.get("data_version").and_then(Value::as_str);
                        let full = body.get("full").and_then(Value::as_bool).unwrap_or(false);
                        let manifest = body.get("manifest");
                        ctx.sync.commit(tx_id, dv, full, manifest).await
                    }
                    "pull" => {
                        let url_opt = body.get("feed_url").and_then(Value::as_str);
                        ctx.sync.pull_from_feed(url_opt).await
                    }
                    "pull_async" => {
                        let url_opt = body.get("feed_url").and_then(Value::as_str);
                        Ok(ctx.sync.start_pull_async(url_opt))
                    }
                    _ => Err(
                        "未知 data-sync action（仅支持 begin/upload/commit/pull/pull_async）"
                            .into(),
                    ),
                };
                return match res {
                    Ok(v) => json_resp(ctx, headers, user.as_ref(), 200, v, &[]),
                    Err(e) => json_resp(
                        ctx,
                        headers,
                        user.as_ref(),
                        400,
                        json!({ "ok": false, "error": e }),
                        &[],
                    ),
                };
            }
            "/api/admin/data-feed" => {
                let url_opt = body.get("feed_url").and_then(Value::as_str);
                return match ctx.sync.pull_from_feed(url_opt).await {
                    Ok(v) => json_resp(ctx, headers, user.as_ref(), 200, v, &[]),
                    Err(e) => json_resp(
                        ctx,
                        headers,
                        user.as_ref(),
                        400,
                        json!({ "ok": false, "error": e }),
                        &[],
                    ),
                };
            }
            "/api/admin/registry" => {
                let enabled = body.get("enabled").and_then(Value::as_bool);
                let site_alias = body
                    .get("site_alias")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                return match ctx
                    .registry
                    .update_config(enabled, site_alias.clone())
                    .await
                {
                    Ok(snap) => {
                        let actor = user.as_ref().map(|u| u.username.as_str()).unwrap_or("");
                        let role = user.as_ref().map(|u| u.role.as_str()).unwrap_or("");
                        db.log_audit(
                            actor,
                            role,
                            ip,
                            "registry_config",
                            "",
                            "",
                            &json!({ "enabled": enabled, "site_alias": site_alias }),
                            true,
                            "ok",
                        );
                        json_resp(
                            ctx,
                            headers,
                            user.as_ref(),
                            200,
                            json!({ "ok": true, "registry": snap }),
                            &[],
                        )
                    }
                    Err(e) => json_resp(
                        ctx,
                        headers,
                        user.as_ref(),
                        500,
                        json!({ "ok": false, "error": e }),
                        &[],
                    ),
                };
            }
            _ => {}
        }

        if let Some(rest) = path.strip_prefix("/api/admin/snapshots/")
            && let Some(id_str) = rest.strip_suffix("/rollback")
        {
            let Ok(snap_id) = id_str.parse::<i64>() else {
                return json_resp(
                    ctx,
                    headers,
                    user.as_ref(),
                    400,
                    json!({ "ok": false, "error": "快照 ID 必须是数字" }),
                    &[],
                );
            };
            let Some((scope, room, payload)) = db.get_snapshot(snap_id).ok().flatten() else {
                return json_resp(
                    ctx,
                    headers,
                    user.as_ref(),
                    404,
                    json!({ "ok": false, "error": "快照不存在" }),
                    &[],
                );
            };
            let detail = match scope.as_str() {
                "users" => {
                    if let Ok(cur) = db.export_users_snapshot() {
                        let _ = db.save_snapshot(
                            "users",
                            "",
                            &format!("回滚 #{snap_id} 前自动备份"),
                            actor,
                            true,
                            &cur,
                        );
                    }
                    match db.apply_users_snapshot(&payload, actor) {
                        Ok(v) => Ok(v),
                        Err(e) => Err(AgentError::http(400, None, e)),
                    }
                }
                "guard" => {
                    let enabled = payload
                        .get("enabled")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let banned = payload
                        .get("banned")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    ctx.ops
                        .update_guard_and_rescan(&room, enabled, &banned, user.as_ref(), ip)
                        .await
                }
                "rotation" => {
                    let maps = parse_string_vec(payload.get("maps"));
                    if maps.is_empty() {
                        Err(AgentError::http(400, None, "轮换快照地图池为空，拒绝回滚"))
                    } else {
                        ctx.ops.set_rotation(&room, &maps, None, true, actor).await
                    }
                }
                "variables" => {
                    let entries = payload.get("entries").cloned().unwrap_or_else(|| json!([]));
                    let is_empty = entries.as_array().is_none_or(Vec::is_empty);
                    if is_empty {
                        Err(AgentError::http(
                            400,
                            None,
                            "永久配置快照内容为空，拒绝回滚",
                        ))
                    } else {
                        // 仅写回 variables.ini，绝不自动下发 RCON，避免影响正在进行中的房间
                        ctx.ops
                            .set_variables(&room, &entries, None, false, user.as_ref(), ip)
                            .await
                    }
                }
                "bans" => {
                    let snap_bans = payload
                        .get("bans")
                        .and_then(Value::as_object)
                        .cloned()
                        .unwrap_or_default();
                    match ctx.ops.get_bans(&room).await {
                        Ok(cur) => {
                            let cur_bans = cur
                                .get("bans")
                                .and_then(Value::as_object)
                                .cloned()
                                .unwrap_or_default();
                            let remove_ids: Vec<String> = cur_bans
                                .keys()
                                .filter(|k| !snap_bans.contains_key(*k))
                                .cloned()
                                .collect();
                            let mut add_map = indexmap::IndexMap::new();
                            for (k, v) in &snap_bans {
                                let ts = v
                                    .as_i64()
                                    .or_else(|| {
                                        v.as_str().and_then(|s| s.trim().parse::<i64>().ok())
                                    })
                                    .or_else(|| {
                                        v.as_str()
                                            .and_then(|s| s.trim().parse::<f64>().ok())
                                            .map(|f| f as i64)
                                    });
                                if let Some(ts) = ts
                                    && ts > 0
                                {
                                    add_map.insert(k.clone(), ts);
                                }
                            }
                            let req = BanSyncRequest {
                                rooms: vec![room.clone()],
                                add_ids: Vec::new(),
                                remove_ids,
                                exclude_ids: Vec::new(),
                                add_map,
                                hours: 0.0,
                                merge_all: false,
                                dry_run: false,
                                reason: "从快照回滚封禁名单".to_string(),
                            };
                            ctx.ops.ban_sync(&room, &req, user.as_ref(), ip).await
                        }
                        Err(e) => Err(e),
                    }
                }
                _ => Err(AgentError::http(400, None, "不支持回滚该 scope")),
            };
            db.log_audit(
                actor,
                "superadmin",
                ip,
                "snapshot_rollback",
                &room,
                &format!("#{snap_id}"),
                &json!({ "snapshot_id": snap_id, "scope": scope }),
                detail.is_ok(),
                if detail.is_ok() { "ok" } else { "error" },
            );
            return match detail {
                Ok(r) => json_resp(
                    ctx,
                    headers,
                    user.as_ref(),
                    200,
                    json!({
                        "ok": true,
                        "rolled_back": snap_id,
                        "scope": scope,
                        "room": room,
                        "result": r,
                    }),
                    &[],
                ),
                Err(e) => agent_err_resp(ctx, headers, user.as_ref(), e),
            };
        }
    }

    // 房间 POST 操作接口
    if let Some(rest) = path.strip_prefix("/api/rooms/") {
        let segs: Vec<String> = rest.split('/').map(percent_decode).collect();
        let Some((room, tail)) = normalize_room_segs(ctx, &segs) else {
            return json_resp(
                ctx,
                headers,
                None,
                404,
                json!({ "ok": false, "error": "未知房间接口" }),
                &[],
            );
        };
        if tail.is_empty() {
            return json_resp(
                ctx,
                headers,
                None,
                404,
                json!({ "ok": false, "error": "未知房间接口" }),
                &[],
            );
        }
        let action = tail[0].as_str();
        if action == "backups" {
            let sub = tail.get(1).map(String::as_str).unwrap_or("");
            if sub != "restore" && sub != "delete" {
                return json_resp(
                    ctx,
                    headers,
                    None,
                    404,
                    json!({ "ok": false, "error": "未知备份操作" }),
                    &[],
                );
            }
            let mut files: Vec<String> = Vec::new();
            if sub == "restore" {
                let f = body.get("file").and_then(Value::as_str).unwrap_or("");
                if !f.is_empty() {
                    files.push(f.to_string());
                }
            } else {
                files = parse_string_vec(body.get("files"));
                if files.is_empty() {
                    let f = json_to_string(body.get("file"));
                    if !f.is_empty() {
                        files.push(f);
                    }
                }
            }
            let mut perms: HashSet<&str> = HashSet::new();
            for f in &files {
                let p = if f.starts_with("banned_clients.ini.bak-") {
                    "ban"
                } else if f.starts_with("maps.") {
                    "room_ops"
                } else {
                    "config_edit"
                };
                perms.insert(p);
            }
            let req_perm = if perms.len() == 1 {
                perms.iter().next().copied().unwrap_or("config_edit")
            } else {
                "config_edit"
            };
            let (user, _) = match auth_check(ctx, headers, req_perm, Some(&room), true) {
                Ok(v) => v,
                Err((s, b)) => return json_resp(ctx, headers, None, s, b, &[]),
            };
            let actor = user.as_ref().map(|u| u.username.as_str()).unwrap_or("");
            let role = user.as_ref().map(|u| u.role.as_str()).unwrap_or("");
            let (r, audit_action, target) = if sub == "restore" {
                let file = files.first().map(String::as_str).unwrap_or("");
                (
                    ctx.ops.restore_backup(&room, file, actor).await,
                    "backup_restore",
                    file.to_string(),
                )
            } else {
                (
                    ctx.ops.delete_backups(&room, &files, actor).await,
                    "backup_delete",
                    files.join(","),
                )
            };
            if let Some(ref db) = ctx.db {
                let detail = if sub == "restore" {
                    json!({ "file": target })
                } else {
                    json!({ "files": files })
                };
                db.log_audit(
                    actor,
                    role,
                    ip,
                    audit_action,
                    &room,
                    &target,
                    &detail,
                    r.is_ok(),
                    if r.is_ok() { "ok" } else { "error" },
                );
            }
            return match r {
                Ok(v) => json_resp(ctx, headers, user.as_ref(), 200, v, &[]),
                Err(e) => agent_err_resp(ctx, headers, user.as_ref(), e),
            };
        }
        let req_perm = match action {
            "kick" | "switch-side" | "rename" => "moderate",
            "ban" | "unban" | "ban-sync" => "ban",
            "map" | "rotation" | "setting" | "restart" => "room_ops",
            "variables" => "config_edit",
            "guard" => "guard",
            "deck-push" | "deck-pin" | "deck-unpin" => "deck_edit",
            "rcon" => "rcon",
            _ => {
                return json_resp(
                    ctx,
                    headers,
                    None,
                    404,
                    json!({ "ok": false, "error": "未知房间操作" }),
                    &[],
                );
            }
        };
        let deck_pid = json_to_string(body.get("player_id"));
        let deck_pid = deck_pid.trim();
        let alliance_only_op = matches!(action, "deck-pin" | "deck-unpin")
            && body.get("mode").and_then(Value::as_str).map(str::trim) == Some("alliance_only")
            && !(action == "deck-unpin" && deck_pid == "*");
        let (user, _) = if alliance_only_op {
            let (u, tok) = match auth_check(ctx, headers, "", Some(&room), true) {
                Ok(v) => v,
                Err((s, b)) => return json_resp(ctx, headers, None, s, b, &[]),
            };
            let allowed = u
                .as_ref()
                .is_some_and(|x| x.can("moderate", Some(&room)) || x.can("deck_edit", Some(&room)));
            if !allowed {
                return json_resp(
                    ctx,
                    headers,
                    None,
                    403,
                    json!({ "ok": false, "error": "权限不足或无该房间访问权限" }),
                    &[],
                );
            }
            (u, tok)
        } else {
            match auth_check(ctx, headers, req_perm, Some(&room), true) {
                Ok(v) => v,
                Err((s, b)) => return json_resp(ctx, headers, None, s, b, &[]),
            }
        };
        let actor = user.as_ref().map(|u| u.username.as_str()).unwrap_or("");
        let role = user.as_ref().map(|u| u.role.as_str()).unwrap_or("");

        let res = match action {
            "kick" => {
                let pid = json_to_string(body.get("player_id"));
                ctx.ops.kick(&room, &pid, user.as_ref(), ip).await
            }
            "switch-side" => {
                let pid = json_to_string(body.get("player_id"));
                let alliance = json_to_i64(body.get("alliance")).unwrap_or(-1);
                ctx.ops
                    .switch_side(&room, &pid, alliance, user.as_ref(), ip)
                    .await
            }
            "rename" => {
                let pid = json_to_string(body.get("player_id"));
                let name = json_to_string(body.get("name"));
                ctx.ops.rename(&room, &pid, &name, user.as_ref(), ip).await
            }
            "ban" => {
                let mut pids = parse_string_vec(body.get("player_ids"));
                if pids.is_empty() {
                    let p = json_to_string(body.get("player_id"));
                    if !p.is_empty() {
                        pids.push(p);
                    }
                }
                let hours = json_to_f64(body.get("hours")).unwrap_or(24.0);
                let rooms = parse_string_vec(body.get("rooms"));
                let merge_all = body
                    .get("merge_all")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let reason = body.get("reason").and_then(Value::as_str).unwrap_or("");
                let scope = body.get("scope").and_then(Value::as_str).unwrap_or("room");
                let mut perm_err: Option<AgentError> = None;
                if let Some(ref u) = user {
                    for r_raw in &rooms {
                        match ctx.ops.resolve(r_raw) {
                            Ok((canon, _, _)) => {
                                if !u.can("ban", Some(&canon)) {
                                    perm_err = Some(AgentError::http(
                                        403,
                                        None,
                                        format!("无权对房间 {canon} 执行封禁操作"),
                                    ));
                                    break;
                                }
                            }
                            Err(e) => {
                                perm_err = Some(e);
                                break;
                            }
                        }
                    }
                }
                let r = if let Some(e) = perm_err {
                    Err(e)
                } else {
                    ctx.ops
                        .ban(
                            &room,
                            &pids,
                            hours,
                            &rooms,
                            merge_all,
                            reason,
                            scope,
                            user.as_ref(),
                            ip,
                        )
                        .await
                };
                if let Some(ref db) = ctx.db {
                    db.log_audit(
                        actor,
                        role,
                        ip,
                        "ban",
                        &room,
                        &pids.join(","),
                        &json!({
                            "player_ids": &pids,
                            "hours": hours,
                            "rooms": &rooms,
                            "merge_all": merge_all,
                            "reason": reason,
                            "scope": scope,
                        }),
                        r.is_ok(),
                        if r.is_ok() { "ok" } else { "error" },
                    );
                }
                r
            }
            "unban" => {
                let mut pids = parse_string_vec(body.get("player_ids"));
                if pids.is_empty() {
                    let p = json_to_string(body.get("player_id"));
                    if !p.is_empty() {
                        pids.push(p);
                    }
                }
                let rooms = parse_string_vec(body.get("rooms"));
                let merge_all = body
                    .get("merge_all")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let mut perm_err: Option<AgentError> = None;
                if let Some(ref u) = user {
                    for r_raw in &rooms {
                        match ctx.ops.resolve(r_raw) {
                            Ok((canon, _, _)) => {
                                if !u.can("ban", Some(&canon)) {
                                    perm_err = Some(AgentError::http(
                                        403,
                                        None,
                                        format!("无权对房间 {canon} 执行解封操作"),
                                    ));
                                    break;
                                }
                            }
                            Err(e) => {
                                perm_err = Some(e);
                                break;
                            }
                        }
                    }
                }
                let r = if let Some(e) = perm_err {
                    Err(e)
                } else {
                    ctx.ops
                        .unban(&room, &pids, &rooms, merge_all, user.as_ref(), ip)
                        .await
                };
                if let Some(ref db) = ctx.db {
                    db.log_audit(
                        actor,
                        role,
                        ip,
                        "unban",
                        &room,
                        &pids.join(","),
                        &json!({
                            "player_ids": &pids,
                            "rooms": &rooms,
                            "merge_all": merge_all,
                        }),
                        r.is_ok(),
                        if r.is_ok() { "ok" } else { "error" },
                    );
                }
                r
            }
            "ban-sync" => {
                let mut rooms = parse_string_vec(body.get("rooms"));
                let add_ids = parse_string_vec(body.get("add_ids"));
                let remove_ids = parse_string_vec(body.get("remove_ids"));
                let exclude_ids = parse_string_vec(body.get("exclude_ids"));
                let hours = json_to_f64(body.get("hours")).unwrap_or(24.0);
                let merge_all = body
                    .get("merge_all")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let dry_run = body
                    .get("dry_run")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let reason = body.get("reason").and_then(Value::as_str).unwrap_or("");
                let mut perm_err: Option<AgentError> = None;
                if let Some(ref u) = user {
                    if rooms.is_empty() && merge_all {
                        rooms = ctx
                            .store
                            .all_canonical_rooms()
                            .into_iter()
                            .filter(|r_id| u.can("ban", Some(r_id)))
                            .collect();
                    } else {
                        for r_raw in &rooms {
                            match ctx.ops.resolve(r_raw) {
                                Ok((canon, _, _)) => {
                                    if !u.can("ban", Some(&canon)) {
                                        perm_err = Some(AgentError::http(
                                            403,
                                            None,
                                            format!("无权对房间 {canon} 执行封禁同步"),
                                        ));
                                        break;
                                    }
                                }
                                Err(e) => {
                                    perm_err = Some(e);
                                    break;
                                }
                            }
                        }
                    }
                }
                let req = BanSyncRequest {
                    rooms,
                    add_ids,
                    remove_ids,
                    exclude_ids,
                    add_map: indexmap::IndexMap::new(),
                    hours,
                    merge_all,
                    dry_run,
                    reason: reason.to_string(),
                };
                let r = if let Some(e) = perm_err {
                    Err(e)
                } else {
                    ctx.ops.ban_sync(&room, &req, user.as_ref(), ip).await
                };
                if !dry_run && let Some(ref db) = ctx.db {
                    let sync_ok = r.as_ref().is_ok_and(|v| {
                        v.get("persist")
                            .and_then(|p| p.get("ok"))
                            .and_then(Value::as_bool)
                            .unwrap_or(true)
                    });
                    let audit_status = if r.is_err() {
                        "error"
                    } else if sync_ok {
                        "ok"
                    } else {
                        "partial_error"
                    };
                    db.log_audit(
                        actor,
                        role,
                        ip,
                        "ban_sync",
                        &room,
                        &format!("add={} remove={}", req.add_ids.len(), req.remove_ids.len()),
                        &json!({
                            "rooms": &req.rooms,
                            "add_ids": &req.add_ids,
                            "remove_ids": &req.remove_ids,
                            "exclude_ids": &req.exclude_ids,
                            "hours": req.hours,
                            "merge_all": req.merge_all,
                            "reason": req.reason,
                        }),
                        sync_ok,
                        audit_status,
                    );
                }
                r
            }
            "map" => {
                let m = body.get("map").and_then(Value::as_str).unwrap_or("");
                ctx.ops.set_map(&room, m, user.as_ref(), ip).await
            }
            "rotation" => {
                let maps = parse_string_vec(body.get("maps"));
                let expect = body
                    .get("expect")
                    .map(|_| parse_string_vec(body.get("expect")));
                let confirm_drop = body
                    .get("confirm_drop")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let r = ctx
                    .ops
                    .set_rotation(&room, &maps, expect.as_deref(), confirm_drop, actor)
                    .await;
                if let Some(ref db) = ctx.db {
                    db.log_audit(
                        actor,
                        role,
                        ip,
                        "room_rotation",
                        &room,
                        "",
                        &json!({
                            "count": maps.len(),
                            "confirm_drop": confirm_drop,
                        }),
                        r.is_ok(),
                        if r.is_ok() { "ok" } else { "error" },
                    );
                }
                r
            }
            "variables" => {
                let entries = body.get("entries").cloned().unwrap_or_else(|| json!([]));
                let exp_sha = body.get("expected_sha256").and_then(Value::as_str);
                let also_rcon = body
                    .get("also_apply_rcon")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let r = ctx
                    .ops
                    .set_variables(&room, &entries, exp_sha, also_rcon, user.as_ref(), ip)
                    .await;
                if let Some(ref db) = ctx.db {
                    let count = entries.as_array().map_or(0, Vec::len);
                    let server_name = entries.as_array().and_then(|arr| {
                        arr.iter().find_map(|e| {
                            let k = e.get("key").and_then(Value::as_str)?;
                            if k.eq_ignore_ascii_case("ServerName") {
                                e.get("value").and_then(Value::as_str).map(String::from)
                            } else {
                                None
                            }
                        })
                    });
                    db.log_audit(
                        actor,
                        role,
                        ip,
                        "room_variables",
                        &room,
                        "",
                        &json!({
                            "count": count,
                            "also_apply_rcon": also_rcon,
                            "server_name": server_name,
                        }),
                        r.is_ok(),
                        if r.is_ok() { "ok" } else { "error" },
                    );
                }
                r
            }
            "setting" => {
                let key = json_to_string(body.get("key"));
                let val = json_to_string(body.get("value"));
                let r = ctx.ops.setting(&room, &key, &val, user.as_ref(), ip).await;
                if r.is_ok() && key.eq_ignore_ascii_case("password") {
                    ctx.store.set_room_password(&room, &val, ctx.db.as_deref());
                }
                if let Some(ref db) = ctx.db {
                    let masked_val = if key.eq_ignore_ascii_case("password") {
                        if val.is_empty() {
                            "<cleared>"
                        } else {
                            "<redacted>"
                        }
                    } else {
                        val.as_str()
                    };
                    db.log_audit(
                        actor,
                        role,
                        ip,
                        "room_setting",
                        &room,
                        &key,
                        &json!({ "key": key, "value": masked_val }),
                        r.is_ok(),
                        if r.is_ok() { "ok" } else { "error" },
                    );
                }
                r
            }
            "restart" => {
                let r = ctx.ops.restart(&room).await;
                if let Some(ref db) = ctx.db {
                    db.log_audit(
                        actor,
                        role,
                        ip,
                        "room_restart",
                        &room,
                        "",
                        &json!({}),
                        r.is_ok(),
                        if r.is_ok() { "ok" } else { "error" },
                    );
                }
                r
            }
            "guard" => {
                let enabled = body
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let banned = body
                    .get("banned")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let r = ctx
                    .ops
                    .update_guard_and_rescan(&room, enabled, &banned, user.as_ref(), ip)
                    .await;
                if let Some(ref db) = ctx.db {
                    db.log_audit(
                        actor,
                        role,
                        ip,
                        "room_guard",
                        &room,
                        "",
                        &json!({
                            "enabled": enabled,
                            "banned_count": banned.len(),
                        }),
                        r.is_ok(),
                        if r.is_ok() { "ok" } else { "error" },
                    );
                }
                r
            }
            "deck-push" => {
                let pid = json_to_string(body.get("player_id"));
                let code = body.get("deck_code").and_then(Value::as_str).unwrap_or("");
                ctx.ops
                    .deck_push(&room, &pid, code, user.as_ref(), ip)
                    .await
            }
            "deck-pin" => {
                let pid = json_to_string(body.get("player_id"));
                let code = body.get("deck_code").and_then(Value::as_str).unwrap_or("");
                let mode = body
                    .get("mode")
                    .and_then(Value::as_str)
                    .unwrap_or("any_division");
                let lock_alliance = body.get("lock_alliance").and_then(Value::as_i64);
                let player_name = body.get("player_name").and_then(Value::as_str);
                let scope = body.get("scope").and_then(Value::as_str);
                let persistent = body
                    .get("persistent")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let expires_at = body.get("expires_at").and_then(Value::as_f64);
                ctx.ops
                    .set_deck_pin(
                        &room,
                        &pid,
                        code,
                        mode,
                        lock_alliance,
                        player_name,
                        scope,
                        persistent,
                        expires_at,
                        user.as_ref(),
                        ip,
                    )
                    .await
            }
            "deck-unpin" => {
                let pid = json_to_string(body.get("player_id"));
                let division_id = body
                    .get("division_id")
                    .and_then(Value::as_u64)
                    .and_then(|v| u32::try_from(v).ok());
                let mode = body.get("mode").and_then(Value::as_str);
                ctx.ops
                    .remove_deck_pin(&room, &pid, division_id, mode, user.as_ref(), ip)
                    .await
            }
            "rcon" => {
                let cmd = body.get("command").and_then(Value::as_str).unwrap_or("");
                let r = ctx.ops.rcon(&room, cmd, "console", user.as_ref(), ip).await;
                if let Some(ref db) = ctx.db {
                    db.log_audit(
                        actor,
                        role,
                        ip,
                        "rcon",
                        &room,
                        "",
                        &json!({ "command": redact_rcon_password_command(cmd) }),
                        r.is_ok(),
                        if r.is_ok() { "ok" } else { "error" },
                    );
                }
                // 同步明文 setsvar Password
                if r.is_ok()
                    && let Some(rest) = cmd.trim().strip_prefix("setsvar")
                {
                    let mut parts = rest.trim().splitn(2, ' ');
                    let k = parts.next().unwrap_or("");
                    if k.eq_ignore_ascii_case("password") {
                        let raw_v = parts.next().unwrap_or("").trim();
                        let clean_v = raw_v
                            .strip_prefix('[')
                            .and_then(|s| s.strip_suffix(']'))
                            .unwrap_or(raw_v);
                        ctx.store
                            .set_room_password(&room, clean_v, ctx.db.as_deref());
                    }
                }
                r
            }
            _ => unreachable!(),
        };
        return match res {
            Ok(v) => json_resp(ctx, headers, user.as_ref(), 200, v, &[]),
            Err(e) => agent_err_resp(ctx, headers, user.as_ref(), e),
        };
    }

    json_resp(
        ctx,
        headers,
        None,
        404,
        json!({ "ok": false, "error": "未知接口" }),
        &[],
    )
}

fn handle_api_patch(
    ctx: &WebCtx,
    path: &str,
    headers: &HeaderMap,
    body: &Value,
    ip: &str,
) -> Response<Body> {
    let Some(target) = path.strip_prefix("/api/admin/users/") else {
        return json_resp(
            ctx,
            headers,
            None,
            404,
            json!({ "ok": false, "error": "未知接口" }),
            &[],
        );
    };
    let target = percent_decode(target);
    let (user, _) = match auth_check(ctx, headers, "view", None, true) {
        Ok(v) => v,
        Err((s, b)) => return json_resp(ctx, headers, None, s, b, &[]),
    };
    if user.as_ref().is_none_or(|u| u.role != "superadmin") {
        return json_resp(
            ctx,
            headers,
            user.as_ref(),
            403,
            json!({ "ok": false, "error": "仅超级管理员可操作" }),
            &[],
        );
    }
    let Some(ref db) = ctx.db else {
        return json_resp(
            ctx,
            headers,
            user.as_ref(),
            503,
            json!({ "ok": false, "error": "未启用数据库" }),
            &[],
        );
    };
    let actor = user.as_ref().map(|u| u.username.as_str()).unwrap_or("");
    if let Ok(snap) = db.export_users_snapshot() {
        let _ = db.save_snapshot("users", "", "修改用户前自动备份", actor, true, &snap);
    }
    let inp = UpdateUserInput {
        display_name: body
            .get("display_name")
            .and_then(Value::as_str)
            .map(String::from),
        role: body.get("role").and_then(Value::as_str).map(String::from),
        permissions: body
            .get("permissions")
            .map(|_| parse_string_vec(body.get("permissions"))),
        allowed_rooms: body
            .get("allowed_rooms")
            .map(|_| parse_string_vec(body.get("allowed_rooms"))),
        enabled: body.get("enabled").and_then(Value::as_bool),
        password: body
            .get("password")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(String::from),
    };
    match db.update_user(&target, inp) {
        Ok(updated) => {
            db.log_audit(
                actor,
                "superadmin",
                ip,
                "user_update",
                "",
                &target,
                &json!({}),
                true,
                "ok",
            );
            json_resp(
                ctx,
                headers,
                user.as_ref(),
                200,
                json!({ "ok": true, "user": updated }),
                &[],
            )
        }
        Err(e) => {
            let st = if e.contains("不存在") { 404 } else { 400 };
            json_resp(
                ctx,
                headers,
                user.as_ref(),
                st,
                json!({ "ok": false, "error": e }),
                &[],
            )
        }
    }
}

fn handle_api_delete(ctx: &WebCtx, path: &str, headers: &HeaderMap, ip: &str) -> Response<Body> {
    if let Some(rest) = path.strip_prefix("/api/admin/snapshots/") {
        let raw_id = percent_decode(rest);
        let (user, _) = match auth_check(ctx, headers, "view", None, true) {
            Ok(v) => v,
            Err((s, b)) => return json_resp(ctx, headers, None, s, b, &[]),
        };
        if user.as_ref().is_none_or(|u| u.role != "superadmin") {
            return json_resp(
                ctx,
                headers,
                user.as_ref(),
                403,
                json!({ "ok": false, "error": "仅超级管理员可操作" }),
                &[],
            );
        }
        let Some(ref db) = ctx.db else {
            return json_resp(
                ctx,
                headers,
                user.as_ref(),
                503,
                json!({ "ok": false, "error": "未启用数据库" }),
                &[],
            );
        };
        let Ok(id) = raw_id.parse::<i64>() else {
            return json_resp(
                ctx,
                headers,
                user.as_ref(),
                400,
                json!({ "ok": false, "error": "快照 ID 必须是数字" }),
                &[],
            );
        };
        let actor = user.as_ref().map(|u| u.username.as_str()).unwrap_or("");
        return match db.delete_snapshot(id) {
            Ok(true) => {
                db.log_audit(
                    actor,
                    "superadmin",
                    ip,
                    "snapshot_delete",
                    "",
                    &format!("#{id}"),
                    &json!({ "snapshot_id": id }),
                    true,
                    "ok",
                );
                json_resp(
                    ctx,
                    headers,
                    user.as_ref(),
                    200,
                    json!({ "ok": true, "deleted": id }),
                    &[],
                )
            }
            Ok(false) => json_resp(
                ctx,
                headers,
                user.as_ref(),
                404,
                json!({ "ok": false, "error": "快照不存在" }),
                &[],
            ),
            Err(e) => json_resp(
                ctx,
                headers,
                user.as_ref(),
                500,
                json!({ "ok": false, "error": e }),
                &[],
            ),
        };
    }
    let Some(target) = path.strip_prefix("/api/admin/users/") else {
        return json_resp(
            ctx,
            headers,
            None,
            404,
            json!({ "ok": false, "error": "未知接口" }),
            &[],
        );
    };
    let target = percent_decode(target);
    let (user, _) = match auth_check(ctx, headers, "view", None, true) {
        Ok(v) => v,
        Err((s, b)) => return json_resp(ctx, headers, None, s, b, &[]),
    };
    if user.as_ref().is_none_or(|u| u.role != "superadmin") {
        return json_resp(
            ctx,
            headers,
            user.as_ref(),
            403,
            json!({ "ok": false, "error": "仅超级管理员可操作" }),
            &[],
        );
    }
    let Some(ref db) = ctx.db else {
        return json_resp(
            ctx,
            headers,
            user.as_ref(),
            503,
            json!({ "ok": false, "error": "未启用数据库" }),
            &[],
        );
    };
    let actor = user.as_ref().map(|u| u.username.as_str()).unwrap_or("");
    if let Ok(snap) = db.export_users_snapshot() {
        let _ = db.save_snapshot("users", "", "删除用户前自动备份", actor, true, &snap);
    }
    match db.delete_user(&target) {
        Ok(()) => {
            db.log_audit(
                actor,
                "superadmin",
                ip,
                "user_delete",
                "",
                &target,
                &json!({}),
                true,
                "ok",
            );
            json_resp(
                ctx,
                headers,
                user.as_ref(),
                200,
                json!({ "ok": true, "deleted": target }),
                &[],
            )
        }
        Err(e) => {
            let st = if e.contains("不存在") { 404 } else { 400 };
            json_resp(
                ctx,
                headers,
                user.as_ref(),
                st,
                json!({ "ok": false, "error": e }),
                &[],
            )
        }
    }
}

#[allow(deprecated)]
fn load_optional_tls(
    cert: Option<&Path>,
    key: Option<&Path>,
    auto_cert: Option<&Path>,
) -> Result<Option<(Arc<rustls::ServerConfig>, String)>, String> {
    let (cert_path, key_path) = match (cert, key, auto_cert) {
        (Some(c), Some(k), _) => (c.to_path_buf(), k.to_path_buf()),
        (_, _, Some(dir)) => {
            fs::create_dir_all(dir).map_err(|e| format!("创建证书目录失败: {e}"))?;
            let cp = dir.join("cert.pem");
            let kp = dir.join("key.pem");
            if !cp.is_file() || !kp.is_file() {
                let bundle =
                    generate_self_signed_cert(&["127.0.0.1".to_string(), "localhost".to_string()])
                        .map_err(|e| e.to_string())?;
                fs::write(&cp, &bundle.cert_pem).map_err(|e| e.to_string())?;
                fs::write(&kp, &bundle.key_pem).map_err(|e| e.to_string())?;
                println!("[web] 已自动生成自签 HTTPS 证书: {}", dir.display());
            }
            (cp, kp)
        }
        _ => return Ok(None),
    };
    let cert_pem = fs::read_to_string(&cert_path).map_err(|e| e.to_string())?;
    let der = pem_cert_to_der(&cert_pem).map_err(|e| e.to_string())?;
    let fp = cert_der_sha256_fingerprint(&der);

    use rustls::pki_types::pem::PemObject;
    let certs = rustls::pki_types::CertificateDer::pem_slice_iter(cert_pem.as_bytes())
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    let key_bytes = fs::read(&key_path).map_err(|e| e.to_string())?;
    let priv_key =
        rustls::pki_types::PrivateKeyDer::from_pem_slice(&key_bytes).map_err(|e| e.to_string())?;

    let cfg = rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(certs, priv_key)
        .map_err(|e| e.to_string())?;
    Ok(Some((Arc::new(cfg), fp)))
}

#[allow(deprecated)]
fn seed_demo_stats(stats: &StatsDB) {
    use crate::stats_db::{MatchRecordInput, PlayerSighting};
    let now = now_epoch();
    let samples = [
        (
            "881042",
            "76561198011223344",
            "OldZhang_ARM",
            "198.51.100.14",
            Some(11),
            "3rd Armored Division",
            now - 25.0 * 86400.0,
        ),
        (
            "881042",
            "76561198011223344",
            "铁甲洪流·老张",
            "198.51.100.14",
            Some(11),
            "3rd Armored Division",
            now - 120.0,
        ),
        (
            "881099",
            "76561198111223301",
            "TankRush_CN",
            "203.0.113.28",
            Some(404),
            "79-ya Gv. Tankovaya",
            now - 40.0 * 86400.0,
        ),
        (
            "881099",
            "76561198111223301",
            "近卫第79师政委",
            "203.0.113.28",
            Some(404),
            "79-ya Gv. Tankovaya",
            now - 240.0,
        ),
        (
            "882018",
            "76561198122334402",
            "VDV_35",
            "198.51.100.47",
            Some(405),
            "35-ya OGDsB",
            now - 15.0 * 86400.0,
        ),
        (
            "882018",
            "76561198122334402",
            "空突旅老兵",
            "198.51.100.47",
            Some(405),
            "35-ya OGDsB",
            now - 90.0,
        ),
        (
            "889104",
            "76561198990011223",
            "ArtyTroll_99",
            "203.0.113.91",
            Some(95),
            "39-ya Gv. Motostrelkovaya",
            now - 7200.0,
        ),
    ];
    for (eid, s64, name, ip, div_id, div_name, seen) in samples {
        let _ = stats.record_player_sighting(&PlayerSighting {
            eugnet_id: eid,
            steam64: s64,
            name,
            ip,
            division_id: div_id,
            division_name: div_name,
            seen_at: seen,
        });
    }
    let _ = stats.record_ban(
        "889104",
        now - 3600.0,
        Some(now + 20.0 * 3600.0),
        "开局恶意炮击队友基地",
    );
    let _ = stats.record_match(&MatchRecordInput {
        room_id: "VPS1-DEMO/warno-10v10-1".to_string(),
        map: "_3x2_Airport_CONQ_10vs10".to_string(),
        started_at: now - 3800.0,
        ended_at: now - 1200.0,
        peak_players: 20,
        divisions: vec![11, 404, 422, 405],
        db_timeout: true,
    });
    let _ = stats.record_match(&MatchRecordInput {
        room_id: "VPS1-DEMO/warno-4v4-1".to_string(),
        map: "_2x2_Urban_Frontlines_CONQ_4vs4".to_string(),
        started_at: now - 7600.0,
        ended_at: now - 5400.0,
        peak_players: 8,
        divisions: vec![11, 404],
        db_timeout: false,
    });
    for i in 0..14 {
        let ts = now - ((13 - i) as f64) * 12.0 * 3600.0;
        let _ = stats.record_occupancy(ts, 12 + (i % 5) * 6, 2, 4);
    }
}

pub async fn run_web(cfg: WebConfig) -> i32 {
    run_web_with_shutdown(cfg, wait_shutdown()).await
}

/// 与 `run_web` 相同，但由调用方注入停止信号 future（供故障注入 / 优雅退出集成测试使用）。
pub async fn run_web_with_shutdown<F>(cfg: WebConfig, shutdown: F) -> i32
where
    F: std::future::Future<Output = ()>,
{
    run_web_with_shutdown_and_body_timeouts(
        cfg,
        shutdown,
        Duration::from_secs(BODY_READ_TIMEOUT_S),
        Duration::from_secs(UPLOAD_BODY_READ_TIMEOUT_S),
    )
    .await
}

/// 与 `run_web_with_shutdown` 相同，但允许注入请求体整体读超时（供 408 慢速请求回归测试缩短等待；
/// 生产入口 `run_web` / `run_web_with_shutdown` 固定使用 `BODY_READ_TIMEOUT_S` 与 `UPLOAD_BODY_READ_TIMEOUT_S`）。
pub async fn run_web_with_shutdown_and_body_timeouts<F>(
    cfg: WebConfig,
    shutdown: F,
    body_read_timeout: Duration,
    upload_body_read_timeout: Duration,
) -> i32
where
    F: std::future::Future<Output = ()>,
{
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();

    let sites = if cfg.demo {
        Vec::new()
    } else if cfg.config_path.is_file() {
        match load_config_sites(&cfg.config_path) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("[web] 加载 config.json 失败: {e}");
                return 2;
            }
        }
    } else {
        eprintln!(
            "[web] 启动失败：未找到配置文件 {}（非 --demo 模式拒绝以空节点启动；如需空节点演示请显式加 --demo）",
            cfg.config_path.display()
        );
        return 2;
    };

    let data_ver = fs::read_to_string(cfg.data_root.join("meta").join("data_manifest.json"))
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| {
            v.get("data_version")
                .and_then(Value::as_str)
                .map(String::from)
        })
        .unwrap_or_else(|| "local".to_string());

    let db: Option<Arc<AuthDB>> = if let Some(ref p) = cfg.db_path {
        match AuthDB::open(p) {
            Ok(d) => Some(Arc::new(d)),
            Err(e) => {
                eprintln!("[web] 打开数据库失败 ({}): {e}", p.display());
                return 2;
            }
        }
    } else {
        None
    };

    let store = Arc::new(Store::new(sites, data_ver));
    if let Some(ref d) = db {
        store.load_persisted_passwords(d);
    }
    if cfg.demo {
        store.load_demo_data();
    }

    let deck_engine = Arc::new(RwLock::new(DeckEngine::load_from_dir(
        &cfg.data_root.join("meta"),
    )));
    let stats_path = cfg
        .db_path
        .as_ref()
        .and_then(|p| p.parent().map(|dir| dir.join("warno_stats.db")))
        .unwrap_or_else(|| cfg.data_root.join("data").join("warno_stats.db"));
    let stats: Option<Arc<StatsDB>> = if cfg.demo {
        match StatsDB::open_in_memory() {
            Ok(s) => {
                seed_demo_stats(&s);
                Some(Arc::new(s))
            }
            Err(_) => None,
        }
    } else {
        match StatsDB::open(&stats_path) {
            Ok(s) => Some(Arc::new(s)),
            Err(e) => {
                eprintln!("[web] 警告：打开统计库失败 ({}): {e}", stats_path.display());
                None
            }
        }
    };

    // 启动时自动把老 warno_web.db 里的历史玩家档案与封禁记录迁入 warno_stats.db（只补空不覆盖）
    if !cfg.demo
        && let (Some(auth_db), Some(st_db)) = (&db, &stats)
    {
        let profiles = auth_db.export_all_player_profiles();
        let bans = auth_db.export_all_ban_records();
        if !profiles.is_empty() || !bans.is_empty() {
            match st_db.import_legacy_data(&profiles, &bans) {
                Ok((pn, bn)) => {
                    println!("[web] 已同步历史玩家档案 {pn} 条、历史封禁记录 {bn} 条到统计库");
                }
                Err(e) => {
                    eprintln!("[web] 警告：迁移历史档案失败: {e}");
                }
            }
        }
    }

    let ops = OpsBridge::new(
        store.clone(),
        db.clone(),
        stats.clone(),
        deck_engine.clone(),
    );
    let images_dir = cfg
        .images_dir
        .clone()
        .unwrap_or_else(|| cfg.data_root.join("web").join("images"));
    let sync = DataSyncManager::new(
        cfg.data_root.clone(),
        images_dir.clone(),
        cfg.data_feed_url.clone(),
        store.clone(),
        deck_engine.clone(),
        ops.clone(),
    );

    let avatar_cache_dir = if cfg.demo {
        None
    } else {
        Some(
            stats_path
                .parent()
                .map(|dir| dir.join("avatar_cache"))
                .unwrap_or_else(|| cfg.data_root.join("data").join("avatar_cache")),
        )
    };
    let steam_api_key = std::env::var("STEAM_API_KEY")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let avatars = SteamAvatarService::new(stats.clone(), avatar_cache_dir, steam_api_key, cfg.demo);

    let ui_build_id = compute_ui_build_id(cfg.static_dir.as_deref());
    let app_update = AppUpdateManager::new(
        WEB_VERSION,
        cfg.data_root.clone(),
        cfg.app_release_url.clone(),
    );
    if !cfg.demo {
        sync.spawn_update_poller();
        app_update.spawn_poller();
        spawn_site_pollers(
            store.clone(),
            cfg.interval,
            deck_engine.clone(),
            db.clone(),
            stats.clone(),
        );
        if let Some(ref st_db) = stats {
            spawn_room_bans_sync(store.clone(), st_db.clone());
        }
    }

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let metrics = Arc::new(LatencyRing::new());
    let registry = RegistrySyncManager::new(&cfg.data_root, cfg.demo);
    if let Some(ref st_db) = stats {
        spawn_registry_sync_loop(registry.clone(), st_db.clone(), shutdown_rx.clone());
    }
    let obs_path = cfg.data_root.join("data").join("observability.json");
    spawn_observability_writer(
        metrics.clone(),
        registry.clone(),
        obs_path,
        shutdown_rx.clone(),
    );
    let ctx = WebCtx {
        store,
        db,
        stats,
        avatars,
        ops,
        sync,
        deck_engine,
        traffic: Arc::new(TrafficMeter::default()),
        metrics,
        registry,
        login_limiter: Arc::new(LoginRateLimiter::default()),
        cp_limiter: Arc::new(LoginRateLimiter::default()),
        sse_counts: Arc::new(StdMutex::new((0, HashMap::new()))),
        secure_cookie: cfg.secure_cookie,
        trust_proxy: cfg.trust_proxy,
        image_base_url: cfg.image_base_url,
        data_root: cfg.data_root,
        static_dir: cfg.static_dir,
        images_dir,
        ui_build_id,
        app_update,
        shutdown: shutdown_rx.clone(),
        body_read_timeout,
        upload_body_read_timeout,
    };

    let tls = match load_optional_tls(
        cfg.cert.as_deref(),
        cfg.key.as_deref(),
        cfg.auto_cert.as_deref(),
    ) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("[web] TLS 初始化失败: {e}");
            return 2;
        }
    };

    let addr = format!("{}:{}", cfg.bind, cfg.port);
    let listener = match TcpListener::bind(&addr).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("[web] 端口绑定失败 ({addr}): {e}");
            return 2;
        }
    };
    let acceptor = tls.map(|(c, fp)| {
        println!("[web] HTTPS 证书指纹: {fp}");
        TlsAcceptor::from(c)
    });
    let scheme = if acceptor.is_some() { "https" } else { "http" };
    println!(
        "[web] {scheme}://{addr}/ 已启动 (version {WEB_VERSION}, auth={}, demo={})",
        ctx.db.is_some(),
        cfg.demo
    );

    let shutdown_db = ctx.db.clone();
    let shutdown_stats = ctx.stats.clone();
    let router = build_router(ctx);
    let active_conns = Arc::new(AtomicUsize::new(0));
    let drain_notify = Arc::new(Notify::new());
    let mut shutdown = std::pin::pin!(shutdown);
    loop {
        tokio::select! {
            _ = &mut shutdown => {
                println!("[web] 收到停止信号：停止接收新连接，等待在途请求与 SSE 连接退出…");
                break;
            }
            accepted = listener.accept() => {
                let Ok((tcp, peer)) = accepted else { continue };
                let _ = tcp.set_nodelay(true);
                let svc = router.clone();
                let acc = acceptor.clone();
                let conn_guard = ConnGuard::new(active_conns.clone(), drain_notify.clone());
                let mut conn_sd = shutdown_rx.clone();
                tokio::spawn(async move {
                    let _conn_guard = conn_guard;
                    let hyper_svc = hyper::service::service_fn(move |mut req: Request<hyper::body::Incoming>| {
                        let router = svc.clone();
                        req.extensions_mut().insert(peer);
                        async move {
                            let req = req.map(Body::new);
                            Ok::<_, std::convert::Infallible>(router.oneshot(req).await.unwrap_or_else(|_| {
                                let mut r = Response::new(Body::from("{\"ok\":false,\"error\":\"internal\"}"));
                                *r.status_mut() = StatusCode::INTERNAL_SERVER_ERROR;
                                r
                            }))
                        }
                    });
                    if let Some(tls_acc) = acc {
                        let handshake = tokio::select! {
                            r = tokio::time::timeout(
                                Duration::from_secs(TLS_HANDSHAKE_TIMEOUT_S),
                                tls_acc.accept(tcp),
                            ) => r,
                            _ = wait_shutdown_flag(&mut conn_sd) => return,
                        };
                        let Ok(Ok(tls_stream)) = handshake else { return };
                        let mut builder = HyperBuilder::new(TokioExecutor::new());
                        builder
                            .http1()
                            .timer(TokioTimer::new())
                            .header_read_timeout(Duration::from_secs(HTTP_IDLE_TIMEOUT_S));
                        let conn = builder.serve_connection(TokioIo::new(tls_stream), hyper_svc);
                        tokio::pin!(conn);
                        tokio::select! {
                            _ = conn.as_mut() => {}
                            _ = wait_shutdown_flag(&mut conn_sd) => {
                                // 不再接受该连接上的新请求：已开始的请求写完响应后连接正常关闭
                                conn.as_mut().graceful_shutdown();
                                // 与 Agent 一致：限时排空该连接上的在途请求，超时直接放弃，避免单个慢连接拖死整体退出。
                                let _ = tokio::time::timeout(
                                    Duration::from_secs(GRACEFUL_SHUTDOWN_TIMEOUT_S),
                                    conn.as_mut(),
                                )
                                .await;
                            }
                        }
                    } else {
                        let mut builder = HyperBuilder::new(TokioExecutor::new());
                        builder
                            .http1()
                            .timer(TokioTimer::new())
                            .header_read_timeout(Duration::from_secs(HTTP_IDLE_TIMEOUT_S));
                        let conn = builder.serve_connection(TokioIo::new(tcp), hyper_svc);
                        tokio::pin!(conn);
                        tokio::select! {
                            _ = conn.as_mut() => {}
                            _ = wait_shutdown_flag(&mut conn_sd) => {
                                conn.as_mut().graceful_shutdown();
                                let _ = tokio::time::timeout(
                                    Duration::from_secs(GRACEFUL_SHUTDOWN_TIMEOUT_S),
                                    conn.as_mut(),
                                )
                                .await;
                            }
                        }
                    }
                });
            }
        }
    }
    // 1) 通知 SSE 长连接与在途 keep-alive 连接退出；2) 已跳出 accept 循环，不再接收新连接
    let _ = shutdown_tx.send(true);
    drop(listener);
    // 3) 限时排空在途连接：已开始的请求写完响应才退出；超时则告警并强制返回
    let drain = async {
        loop {
            let notified = drain_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if active_conns.load(Ordering::SeqCst) == 0 {
                break;
            }
            notified.await;
        }
    };
    match tokio::time::timeout(Duration::from_secs(GRACEFUL_SHUTDOWN_TIMEOUT_S), drain).await {
        Ok(()) => println!("[web] 在途连接已全部排空，安全退出。"),
        Err(_) => eprintln!(
            "[web] 等待在途连接超时（{}s），仍有 {} 个连接未结束，强制退出。",
            GRACEFUL_SHUTDOWN_TIMEOUT_S,
            active_conns.load(Ordering::SeqCst)
        ),
    }
    if let Some(auth_db) = shutdown_db {
        match run_blocking_bounded(
            "退出前 TRUNCATE WAL(warno_web.db)",
            DEFAULT_BLOCKING_EXEC_TIMEOUT,
            move || auth_db.checkpoint_truncate(),
        )
        .await
        {
            Ok(Ok(_)) => println!("[web] 已对 warno_web.db 执行 WAL TRUNCATE checkpoint。"),
            Ok(Err(e)) => eprintln!("[web] 警告：退出前 TRUNCATE WAL(warno_web.db) 失败: {e}"),
            Err(e) => eprintln!("[web] 警告：退出前 TRUNCATE WAL(warno_web.db) 未执行: {e}"),
        }
    }
    if let Some(st_db) = shutdown_stats {
        match run_blocking_bounded(
            "退出前 TRUNCATE WAL(warno_stats.db)",
            DEFAULT_BLOCKING_EXEC_TIMEOUT,
            move || st_db.checkpoint_truncate(),
        )
        .await
        {
            Ok(Ok(_)) => println!("[web] 已对 warno_stats.db 执行 WAL TRUNCATE checkpoint。"),
            Ok(Err(e)) => eprintln!("[web] 警告：退出前 TRUNCATE WAL(warno_stats.db) 失败: {e}"),
            Err(e) => eprintln!("[web] 警告：退出前 TRUNCATE WAL(warno_stats.db) 未执行: {e}"),
        }
    }
    0
}

async fn wait_shutdown() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut sigterm) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = sigterm.recv() => {}
                }
            }
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

/// 拒绝超大请求体前有限排空（最多 1MB、最多 500ms），让 413 响应能干净送达而不是被 RST 吞掉。
/// 丢弃量与时延均有硬上限，不会为攻击者无限缓冲或无限等待。
async fn drain_before_413(body: Body) {
    let _ = tokio::time::timeout(
        Duration::from_millis(500),
        Limited::new(body, 1024 * 1024).collect(),
    )
    .await;
}

/// 等待 watch 停止标志变为 true（发送端被丢弃也视为停止）。
/// 返回类型固定为 `()`，避免 `watch::Ref`（内含非 Send 的读锁守卫）跨 await 存活导致 spawned 任务不 Send。
async fn wait_shutdown_flag(sd: &mut watch::Receiver<bool>) {
    loop {
        if *sd.borrow() {
            return;
        }
        if sd.changed().await.is_err() {
            return;
        }
    }
}

/// 在途连接计数守卫：连接任务结束时递减，并在归零时唤醒优雅退出等待者。
struct ConnGuard {
    active: Arc<AtomicUsize>,
    notify: Arc<Notify>,
}

impl ConnGuard {
    fn new(active: Arc<AtomicUsize>, notify: Arc<Notify>) -> Self {
        active.fetch_add(1, Ordering::SeqCst);
        Self { active, notify }
    }
}

impl Drop for ConnGuard {
    fn drop(&mut self) {
        if self.active.fetch_sub(1, Ordering::SeqCst) == 1 {
            self.notify.notify_waiters();
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum ParsedBanExpiry {
    Permanent,
    Until(f64),
    InvalidOrExpired,
}

fn parse_ban_expiry_opt(raw: &str) -> ParsedBanExpiry {
    let Ok(ts) = raw.trim().parse::<i64>() else {
        return ParsedBanExpiry::InvalidOrExpired;
    };
    if ts >= 2_147_483_647 {
        ParsedBanExpiry::Permanent
    } else if ts > 0 {
        ParsedBanExpiry::Until(ts as f64)
    } else {
        ParsedBanExpiry::InvalidOrExpired
    }
}

/// 定期将固定窗口延迟与错误率指标原子写入 `data/observability.json`（`0600` 权限），供本机只读探针零密码读取。
fn spawn_observability_writer(
    metrics: Arc<LatencyRing>,
    registry: RegistrySyncManager,
    path: PathBuf,
    mut shutdown: watch::Receiver<bool>,
) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(15));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = tick.tick() => {
                    let mut snap = metrics.snapshot();
                    if let Value::Object(ref mut m) = snap {
                        m.insert("registry".to_string(), registry.status_snapshot());
                    }
                    let p = path.clone();
                    let _ = run_blocking_bounded("写入可观测性快照", DEFAULT_BLOCKING_EXEC_TIMEOUT, move || {
                        if let Some(parent) = p.parent() {
                            let _ = fs::create_dir_all(parent);
                        }
                        if let Ok(text) = serde_json::to_string_pretty(&snap) {
                            let tmp = p.with_extension("json.tmp");
                            if fs::write(&tmp, text).is_ok() {
                                #[cfg(unix)]
                                {
                                    use std::os::unix::fs::PermissionsExt;
                                    let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
                                }
                                let _ = fs::rename(&tmp, &p);
                            }
                        }
                    }).await;
                }
                _ = wait_shutdown_flag(&mut shutdown) => break,
            }
        }
    });
}

/// 定期把各节点所有房间 `banned_clients.ini` 的有效封禁自动同步进 `warno_stats.db`（即使从未进房也完整可见）。
fn spawn_room_bans_sync(store: Arc<Store>, stats: Arc<StatsDB>) {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(5)).await;
        loop {
            let snap = store.snapshot_for(None);
            let mut targets: Vec<(String, String)> = Vec::new();
            if let Some(sites_obj) = snap.get("sites").and_then(Value::as_object) {
                for (site_id, rooms_val) in sites_obj {
                    if let Some(arr) = rooms_val.as_array() {
                        for r in arr {
                            if let Some(cname) = r.get("container").and_then(Value::as_str) {
                                targets.push((site_id.clone(), cname.to_string()));
                            }
                        }
                    }
                }
            }
            for (site_id, bare) in targets {
                let Some(site_cfg) = store.sites_list.iter().find(|s| s.site_id == site_id) else {
                    continue;
                };
                if let Ok(v) = site_cfg.client.get_bans(&bare).await
                    && let Some(bans_obj) = v.get("bans").and_then(Value::as_object)
                {
                    let reason = format!("房间封禁名单 ({site_id}/{bare})");
                    for (eid, exp_val) in bans_obj {
                        let exp_str = exp_val
                            .as_str()
                            .map(String::from)
                            .or_else(|| exp_val.as_i64().map(|n| n.to_string()))
                            .unwrap_or_default();
                        match parse_ban_expiry_opt(&exp_str) {
                            ParsedBanExpiry::Permanent => {
                                let _ = stats.upsert_active_ban_from_ini(eid, None, &reason);
                            }
                            ParsedBanExpiry::Until(ts) => {
                                let _ = stats.upsert_active_ban_from_ini(eid, Some(ts), &reason);
                            }
                            ParsedBanExpiry::InvalidOrExpired => {}
                        }
                    }
                }
            }
            tokio::time::sleep(Duration::from_secs(300)).await;
        }
    });
}

fn embedded_etag(bytes: &[u8]) -> String {
    let hex = DataSyncManager::sha256_hex(bytes);
    format!("\"{}-emb\"", &hex[..16])
}

fn compute_ui_build_id(static_dir: Option<&Path>) -> String {
    let bytes = static_dir
        .and_then(|dir| fs::read(dir.join("index.html")).ok())
        .or_else(|| embedded_static_file("index.html").map(|b| b.to_vec()));
    match bytes {
        Some(bytes) => {
            let hex = DataSyncManager::sha256_hex(&bytes);
            if hex.len() >= 12 {
                hex[..12].to_string()
            } else {
                WEB_VERSION.to_string()
            }
        }
        None => WEB_VERSION.to_string(),
    }
}

#[cfg(test)]
mod etag_tests {
    use super::{
        ParsedBanExpiry, build_embedded_static_response, embedded_etag, embedded_static_file,
        json_to_f64, json_to_i64, json_to_string, parse_ban_expiry_opt,
    };
    use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
    use serde_json::json;

    #[test]
    fn identical_length_index_html_produces_distinct_etags() {
        let old_html = b"<script src=\"/assets/index-11111111.js\"></script>";
        let new_html = b"<script src=\"/assets/index-22222222.js\"></script>";
        assert_eq!(old_html.len(), new_html.len());
        assert_ne!(embedded_etag(old_html), embedded_etag(new_html));
        assert_eq!(embedded_etag(new_html), embedded_etag(new_html));
    }

    #[test]
    fn json_coercion_handles_numbers_strings_and_bools() {
        assert_eq!(json_to_string(Some(&json!(1))), "1");
        assert_eq!(json_to_string(Some(&json!(2500))), "2500");
        assert_eq!(json_to_string(Some(&json!("Hanover"))), "Hanover");
        assert_eq!(json_to_string(Some(&json!(true))), "1");
        assert_eq!(json_to_string(Some(&json!(false))), "0");
        assert_eq!(json_to_string(Some(&json!(""))), "");
        assert_eq!(json_to_string(None), "");
        assert_eq!(json_to_i64(Some(&json!(1))), Some(1));
        assert_eq!(json_to_i64(Some(&json!("0"))), Some(0));
        assert_eq!(json_to_f64(Some(&json!("24.5"))), Some(24.5));
    }

    #[test]
    fn ban_expiry_parser_is_strictly_tri_state() {
        assert_eq!(parse_ban_expiry_opt("0"), ParsedBanExpiry::InvalidOrExpired);
        assert_eq!(
            parse_ban_expiry_opt("-1"),
            ParsedBanExpiry::InvalidOrExpired
        );
        assert_eq!(
            parse_ban_expiry_opt("abc"),
            ParsedBanExpiry::InvalidOrExpired
        );
        assert_eq!(parse_ban_expiry_opt(""), ParsedBanExpiry::InvalidOrExpired);
        assert_eq!(
            parse_ban_expiry_opt("2147483647"),
            ParsedBanExpiry::Permanent
        );
        assert_eq!(
            parse_ban_expiry_opt("2147483648"),
            ParsedBanExpiry::Permanent
        );
        assert_eq!(
            parse_ban_expiry_opt("1700000000"),
            ParsedBanExpiry::Until(1_700_000_000.0)
        );
        assert_eq!(
            parse_ban_expiry_opt(" 2147483646 "),
            ParsedBanExpiry::Until(2_147_483_646.0)
        );
    }

    #[test]
    fn index_html_is_never_cached_and_assets_stay_immutable() {
        let html = embedded_static_file("index.html").expect("embedded index.html");
        let mut headers = HeaderMap::new();
        headers.insert(header::IF_NONE_MATCH, HeaderValue::from_static("*"));
        let (resp, _) = build_embedded_static_response("index.html", html, &headers);
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers()
                .get(header::CACHE_CONTROL)
                .unwrap()
                .to_str()
                .unwrap(),
            "no-store, no-cache, must-revalidate"
        );
        assert_eq!(
            resp.headers()
                .get(header::PRAGMA)
                .unwrap()
                .to_str()
                .unwrap(),
            "no-cache"
        );
        assert_eq!(
            resp.headers().get("expires").unwrap().to_str().unwrap(),
            "0"
        );
        let etag = resp
            .headers()
            .get(header::ETAG)
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        let mut conditional = HeaderMap::new();
        conditional.insert(header::IF_NONE_MATCH, HeaderValue::from_str(&etag).unwrap());
        let (resp2, _) = build_embedded_static_response("index.html", html, &conditional);
        assert_eq!(resp2.status(), StatusCode::OK);

        let asset_bytes = b"console.log('asset');";
        let (asset, _) =
            build_embedded_static_response("assets/app-abc123.js", asset_bytes, &HeaderMap::new());
        assert_eq!(asset.status(), StatusCode::OK);
        assert_eq!(
            asset
                .headers()
                .get(header::CACHE_CONTROL)
                .unwrap()
                .to_str()
                .unwrap(),
            "public, max-age=31536000, immutable"
        );
        let asset_etag = asset
            .headers()
            .get(header::ETAG)
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        let mut asset_cond = HeaderMap::new();
        asset_cond.insert(
            header::IF_NONE_MATCH,
            HeaderValue::from_str(&asset_etag).unwrap(),
        );
        let (asset_304, _) =
            build_embedded_static_response("assets/app-abc123.js", asset_bytes, &asset_cond);
        assert_eq!(asset_304.status(), StatusCode::NOT_MODIFIED);
    }

    #[tokio::test]
    async fn hyper_http1_header_read_timeout_works_with_tokio_timer() {
        use axum::body::Body;
        use axum::http::{Response, StatusCode};
        use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
        use hyper_util::server::conn::auto::Builder as HyperBuilder;
        use std::time::Duration;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::{TcpListener, TcpStream};

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let svc = hyper::service::service_fn(|_req| async {
                let mut r = Response::new(Body::from("ok"));
                *r.status_mut() = StatusCode::OK;
                Ok::<_, std::convert::Infallible>(r)
            });
            let mut builder = HyperBuilder::new(TokioExecutor::new());
            builder
                .http1()
                .timer(TokioTimer::new())
                .header_read_timeout(Duration::from_secs(5));
            let _ = builder.serve_connection(TokioIo::new(tcp), svc).await;
        });

        let mut cli = TcpStream::connect(addr).await.unwrap();
        cli.write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let mut buf = Vec::new();
        cli.read_to_end(&mut buf).await.unwrap();
        let resp = String::from_utf8_lossy(&buf);
        assert!(
            resp.starts_with("HTTP/1.1 200 OK"),
            "unexpected resp: {resp}"
        );
        assert!(resp.ends_with("ok"));
        let _ = srv.await;
    }
}
