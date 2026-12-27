//! 控制台程序新版自动巡检（GitHub Releases）与升级命令提示。

use chrono::Utc;
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::client::conn::http1;
use hyper::{Method, Request};
use hyper_util::rt::TokioIo;
use rustls::ClientConfig;
use rustls::pki_types::ServerName;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::{Arc, LazyLock, Mutex as StdMutex};
use std::time::{Duration, Instant};
use tokio::net::TcpStream;
use tokio::sync::Mutex as TokioMutex;
use tokio_rustls::TlsConnector;
use url::Url;

pub const DEFAULT_APP_RELEASE_URL: &str =
    "https://api.github.com/repos/themosthated258-cmyk/warno-server-console/releases/latest";
pub const DEFAULT_UPGRADE_COMMAND: &str = "curl -fsSL https://raw.githubusercontent.com/themosthated258-cmyk/warno-server-console/main/install.sh | sudo bash -s -- upgrade";
pub const APP_UPDATE_POLL_INTERVAL_SECS: u64 = 86_400;
pub const UPGRADE_COOLDOWN_SECS: u64 = 60;

pub fn is_loopback_agent_url(raw: &str) -> bool {
    let Ok(url) = Url::parse(raw.trim()) else {
        return false;
    };
    let Some(host) = url.host_str() else {
        return false;
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

pub fn local_upgrade_capable() -> bool {
    if std::env::var("WARNO_UPGRADE_TRIGGER_CMD")
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false)
    {
        return true;
    }
    [
        "/etc/systemd/system/warno-upgrade.service",
        "/usr/local/sbin/warno-install.sh",
        "/etc/sudoers.d/warno-web-upgrade",
    ]
    .iter()
    .all(|p| std::path::Path::new(p).is_file())
}

const APP_UPDATE_REQUEST_TIMEOUT_SECS: u64 = 15;
const APP_UPDATE_MAX_BYTES: usize = 1024 * 1024;
const APP_UPDATE_MAX_REDIRECTS: usize = 6;
const APP_RELEASE_NOTES_MAX_BYTES: usize = 4096;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppUpdateNotice {
    pub current_version: String,
    pub latest_version: String,
    pub has_update: bool,
    pub release_url: String,
    pub release_name: String,
    pub release_notes: String,
    pub published_at: String,
    pub checked_at: String,
    pub upgrade_command: String,
    pub error: Option<String>,
}

fn truncate_utf8(mut text: String, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    text
}

fn parse_semver(raw: &str) -> Option<(u64, u64, u64)> {
    let trimmed = raw.trim();
    let without_prefix = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    let core = without_prefix.split(['-', '+']).next().unwrap_or("").trim();
    if core.is_empty() {
        return None;
    }
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = match parts.next() {
        Some(s) => s.parse::<u64>().ok()?,
        None => 0,
    };
    let patch = match parts.next() {
        Some(s) => s.parse::<u64>().ok()?,
        None => 0,
    };
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

pub fn is_newer_semver(current: &str, latest: &str) -> bool {
    let (Some(cur), Some(lat)) = (parse_semver(current), parse_semver(latest)) else {
        return false;
    };
    lat > cur
}

pub fn parse_github_release_json(
    current_version: &str,
    raw: &[u8],
) -> Result<AppUpdateNotice, String> {
    let value: Value =
        serde_json::from_slice(raw).map_err(|e| format!("解析 GitHub 发布信息失败: {e}"))?;
    let tag_name = value
        .get("tag_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    if tag_name.is_empty() {
        return Err("GitHub 发布信息缺少版本号".to_string());
    }
    let release_url = value
        .get("html_url")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let release_name = value
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let release_notes = truncate_utf8(
        value
            .get("body")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        APP_RELEASE_NOTES_MAX_BYTES,
    );
    let published_at = value
        .get("published_at")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    Ok(AppUpdateNotice {
        current_version: current_version.to_string(),
        latest_version: tag_name.clone(),
        has_update: is_newer_semver(current_version, &tag_name),
        release_url,
        release_name,
        release_notes,
        published_at,
        checked_at: Utc::now().to_rfc3339(),
        upgrade_command: DEFAULT_UPGRADE_COMMAND.to_string(),
        error: None,
    })
}

static APP_TLS_CONNECTOR: LazyLock<TlsConnector> = LazyLock::new(|| {
    let root_store =
        rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    #[allow(deprecated)]
    let tls_cfg = ClientConfig::builder()
        .with_root_certificates(root_store)
        .with_no_client_auth();
    TlsConnector::from(Arc::new(tls_cfg))
});

async fn connect_sender(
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
        let tls_stream = tokio::time::timeout(timeout, APP_TLS_CONNECTOR.connect(sname, tcp))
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

async fn get_once(
    url: &Url,
    user_agent: &str,
    accept: &str,
    timeout: Duration,
    max_bytes: usize,
) -> Result<(u16, Option<String>, Vec<u8>), String> {
    let host = url
        .host_str()
        .ok_or_else(|| "发布地址缺少主机名".to_string())?
        .to_string();
    let port = url
        .port_or_known_default()
        .ok_or_else(|| "发布地址缺少端口".to_string())?;
    let is_https = match url.scheme() {
        "https" => true,
        "http" => false,
        s => return Err(format!("不支持的协议: {s}")),
    };
    let host_hdr = match url.port() {
        Some(p) => format!("{host}:{p}"),
        None => host.clone(),
    };
    let mut path_q = url.path().to_string();
    if path_q.is_empty() {
        path_q.push('/');
    }
    if let Some(q) = url.query() {
        path_q.push('?');
        path_q.push_str(q);
    }

    let mut sender = connect_sender(is_https, &host, port, timeout).await?;
    tokio::time::timeout(timeout, sender.ready())
        .await
        .map_err(|_| "等待连接就绪超时".to_string())?
        .map_err(|e| format!("连接不可用: {e}"))?;
    let req = Request::builder()
        .method(Method::GET)
        .uri(path_q)
        .header("Host", host_hdr)
        .header("User-Agent", user_agent)
        .header("Accept", accept)
        .header("Connection", "close")
        .body(Full::new(Bytes::new()))
        .map_err(|e| e.to_string())?;
    let resp = tokio::time::timeout(timeout, sender.send_request(req))
        .await
        .map_err(|_| "请求超时".to_string())?
        .map_err(|e| e.to_string())?;
    let status = resp.status().as_u16();
    let location = resp
        .headers()
        .get("location")
        .and_then(|v| v.to_str().ok())
        .map(String::from);
    if matches!(status, 301 | 302 | 303 | 307 | 308) {
        return Ok((status, location, Vec::new()));
    }
    if !(200..300).contains(&status) {
        return Err(format!("GitHub 返回异常状态码 HTTP {status}"));
    }
    let collected = tokio::time::timeout(timeout, resp.into_body().collect())
        .await
        .map_err(|_| "读取响应超时".to_string())?
        .map_err(|e| format!("读取响应失败: {e}"))?;
    let bytes = collected.to_bytes();
    if bytes.len() > max_bytes {
        return Err("GitHub 响应体超过大小上限".to_string());
    }
    Ok((status, location, bytes.to_vec()))
}

async fn fetch_release_json(release_url: &str, user_agent: &str) -> Result<Vec<u8>, String> {
    let timeout = Duration::from_secs(APP_UPDATE_REQUEST_TIMEOUT_SECS);
    let mut current = Url::parse(release_url).map_err(|e| format!("发布地址无效: {e}"))?;
    for _ in 0..=APP_UPDATE_MAX_REDIRECTS {
        let (status, location, body) = get_once(
            &current,
            user_agent,
            "application/vnd.github+json",
            timeout,
            APP_UPDATE_MAX_BYTES,
        )
        .await?;
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            let loc = location.ok_or_else(|| "重定向缺少 Location".to_string())?;
            current = current
                .join(&loc)
                .map_err(|e| format!("重定向地址无效: {e}"))?;
            continue;
        }
        return Ok(body);
    }
    Err("重定向次数过多".to_string())
}

#[derive(Clone)]
pub struct AppUpdateManager {
    current_version: String,
    release_url: String,
    notice: Arc<StdMutex<Option<AppUpdateNotice>>>,
    refresh_lock: Arc<TokioMutex<()>>,
    last_upgrade_trigger: Arc<StdMutex<Option<Instant>>>,
}

impl AppUpdateManager {
    pub fn new(current_version: &str, release_url: Option<String>) -> Self {
        let env_url = std::env::var("WARNO_APP_RELEASE_URL")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let arg_url = release_url
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let release_url = env_url
            .or(arg_url)
            .unwrap_or_else(|| DEFAULT_APP_RELEASE_URL.to_string());
        Self {
            current_version: current_version.to_string(),
            release_url,
            notice: Arc::new(StdMutex::new(None)),
            refresh_lock: Arc::new(TokioMutex::new(())),
            last_upgrade_trigger: Arc::new(StdMutex::new(None)),
        }
    }

    pub async fn trigger_local_upgrade(&self) -> Result<(), String> {
        if !local_upgrade_capable() {
            return Err(
                "本机尚未激活一键升级能力，请先在服务器终端执行一次升级脚本以安装升级服务（sudo bash /usr/local/sbin/warno-install.sh upgrade）".to_string(),
            );
        }
        {
            let guard = self
                .last_upgrade_trigger
                .lock()
                .map_err(|_| "升级触发器状态锁异常".to_string())?;
            if let Some(last) = *guard
                && last.elapsed().as_secs() < UPGRADE_COOLDOWN_SECS
            {
                return Err(format!(
                    "本机升级任务刚触发不久，请等待 {} 秒后再试",
                    UPGRADE_COOLDOWN_SECS
                ));
            }
        }
        if std::env::var("WARNO_UPGRADE_TRIGGER_CMD")
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false)
        {
            if let Ok(mut guard) = self.last_upgrade_trigger.lock() {
                *guard = Some(Instant::now());
            }
            return Ok(());
        }
        let systemctl = ["/usr/bin/systemctl", "/bin/systemctl"]
            .into_iter()
            .find(|p| std::path::Path::new(p).is_file())
            .unwrap_or("systemctl");
        let output = tokio::process::Command::new("sudo")
            .args([
                "-n",
                systemctl,
                "start",
                "--no-block",
                "warno-upgrade.service",
            ])
            .output()
            .await
            .map_err(|e| format!("执行 sudo 拉起升级服务失败: {e}"))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let stdout = String::from_utf8_lossy(&output.stdout);
            let detail = if !stderr.trim().is_empty() {
                stderr.trim().to_string()
            } else {
                stdout.trim().to_string()
            };
            return Err(format!(
                "无法拉起本机升级服务（退出码 {:?}）：{}。请确认 sudoers 规则 /etc/sudoers.d/warno-web-upgrade 已生效，或在服务器终端手动执行 sudo bash /usr/local/sbin/warno-install.sh upgrade",
                output.status.code(),
                if detail.is_empty() {
                    "无输出"
                } else {
                    &detail
                }
            ));
        }
        if let Ok(mut guard) = self.last_upgrade_trigger.lock() {
            *guard = Some(Instant::now());
        }
        Ok(())
    }

    pub fn notice_snapshot(&self) -> Option<AppUpdateNotice> {
        self.notice.lock().ok().and_then(|g| g.clone())
    }

    pub async fn refresh_notice(&self) -> AppUpdateNotice {
        let _guard = self.refresh_lock.lock().await;
        let user_agent = format!("warno-web/{}", self.current_version);
        let result = fetch_release_json(&self.release_url, &user_agent)
            .await
            .and_then(|raw| parse_github_release_json(&self.current_version, &raw));
        let notice = match result {
            Ok(notice) => notice,
            Err(err) => AppUpdateNotice {
                current_version: self.current_version.clone(),
                latest_version: String::new(),
                has_update: false,
                release_url: self.release_url.clone(),
                release_name: String::new(),
                release_notes: String::new(),
                published_at: String::new(),
                checked_at: Utc::now().to_rfc3339(),
                upgrade_command: DEFAULT_UPGRADE_COMMAND.to_string(),
                error: Some(err),
            },
        };
        if let Ok(mut guard) = self.notice.lock() {
            *guard = Some(notice.clone());
        }
        notice
    }

    pub fn spawn_poller(&self) {
        let mgr = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(45)).await;
            let _ = mgr.refresh_notice().await;
            loop {
                tokio::time::sleep(Duration::from_secs(APP_UPDATE_POLL_INTERVAL_SECS)).await;
                let _ = mgr.refresh_notice().await;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{
        DEFAULT_UPGRADE_COMMAND, is_loopback_agent_url, is_newer_semver, parse_github_release_json,
    };
    use serde_json::json;

    #[test]
    fn loopback_agent_url_detection() {
        assert!(is_loopback_agent_url("https://127.0.0.1:27960"));
        assert!(is_loopback_agent_url("http://localhost:27960"));
        assert!(is_loopback_agent_url("https://[::1]:27960"));
        assert!(!is_loopback_agent_url("https://203.0.113.10:27960"));
    }

    #[test]
    fn semver_compare_handles_prefixes_and_patch_bumps() {
        assert!(is_newer_semver("1.2.3", "v1.2.4"));
        assert!(is_newer_semver("v1.2.3", "1.2.10"));
        assert!(is_newer_semver("V1.2.3", "v1.3.0"));
        assert!(is_newer_semver("1.2.3", "2.0"));
        assert!(!is_newer_semver("v1.2.3", "1.2.3"));
        assert!(!is_newer_semver("1.2.3", "1.2.3-beta.1"));
        assert!(!is_newer_semver("1.2.3", "1.2.3+build"));
        assert!(!is_newer_semver("v1.2.3", "1.2"));
        assert!(!is_newer_semver("not-a-version", "2.0.0"));
        assert!(!is_newer_semver("1.2.3", "bad"));
    }

    #[test]
    fn parse_github_release_json_detects_newer_and_truncates_utf8_safely() {
        let long_notes = "中".repeat(2000);
        let raw = json!({
            "tag_name": "v2.3.0",
            "html_url": "https://example.invalid/releases/v2.3.0",
            "name": "v2.3.0",
            "body": long_notes,
            "published_at": "2026-01-01T00:00:00Z"
        })
        .to_string();
        let notice = parse_github_release_json("2.2.0", raw.as_bytes()).unwrap();
        assert!(notice.has_update);
        assert_eq!(notice.current_version, "2.2.0");
        assert_eq!(notice.latest_version, "v2.3.0");
        assert_eq!(notice.release_name, "v2.3.0");
        assert_eq!(
            notice.release_url,
            "https://example.invalid/releases/v2.3.0"
        );
        assert_eq!(notice.published_at, "2026-01-01T00:00:00Z");
        assert_eq!(notice.upgrade_command, DEFAULT_UPGRADE_COMMAND);
        assert!(notice.error.is_none());
        assert!(!notice.checked_at.is_empty());
        assert!(notice.release_notes.len() <= 4096);
        assert!(!notice.release_notes.is_empty());
        assert!(notice.release_notes.chars().all(|c| c == '中'));
        assert!(std::str::from_utf8(notice.release_notes.as_bytes()).is_ok());
    }

    #[test]
    fn parse_github_release_json_same_or_older_version_has_no_update() {
        for tag in ["v2.2.0", "v2.1.9", "2.2.0"] {
            let raw = json!({
                "tag_name": tag,
                "html_url": "https://example.invalid/releases",
                "name": "release",
                "body": "notes",
                "published_at": "2026-01-01T00:00:00Z"
            })
            .to_string();
            let notice = parse_github_release_json("2.2.0", raw.as_bytes()).unwrap();
            assert!(!notice.has_update, "tag {tag} should not be newer");
            assert_eq!(notice.latest_version, tag);
        }
        assert!(parse_github_release_json("2.2.0", b"not-json").is_err());
        assert!(parse_github_release_json("2.2.0", b"{}").is_err());
    }
}
