//! 控制台程序新版自动巡检（GitHub Releases）与升级命令提示。

use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::client::conn::http1;
use hyper::{Method, Request};
use hyper_util::rt::TokioIo;
use rustls::ClientConfig;
use rustls::pki_types::ServerName;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::cmp::Ordering;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex as StdMutex};
use std::time::{Duration, Instant};
use tokio::net::TcpStream;
use tokio::sync::Mutex as TokioMutex;
use tokio_rustls::TlsConnector;
use url::Url;
use warno_core::sync_util::{DEFAULT_BLOCKING_EXEC_TIMEOUT, run_blocking_bounded};

pub const DEFAULT_APP_RELEASE_URL: &str =
    "https://api.github.com/repos/themosthated258-cmyk/warno-server-console/releases/latest";
pub const DEFAULT_UPGRADE_COMMAND: &str = "curl -fsSL https://raw.githubusercontent.com/themosthated258-cmyk/warno-server-console/main/install.sh | sudo bash -s -- upgrade";
pub const APP_UPDATE_POLL_INTERVAL_SECS: u64 = 86_400;
pub const UPGRADE_COOLDOWN_SECS: u64 = 60;
pub const DEFAULT_UPGRADE_TRIGGER_DIR: &str = "/var/lib/warno-upgrade";
pub const UPGRADE_TRIGGER_FILE: &str = "trigger";
pub const UPGRADE_FORCE_TRIGGER_FILE: &str = "trigger-force";

fn normalize_version(raw: &str) -> String {
    raw.trim().trim_start_matches(['v', 'V']).to_string()
}

pub(crate) fn next_poll_delay_secs(
    has_error: bool,
    failed_retries: u32,
    missing_installed_notes: bool,
    missing_notes_retries: u32,
) -> (u64, u32, u32) {
    if has_error && failed_retries < 2 {
        let backoff = if failed_retries == 0 { 15 } else { 60 };
        return (backoff, failed_retries + 1, missing_notes_retries);
    }
    if !has_error && missing_installed_notes && missing_notes_retries < 3 {
        let delay = match missing_notes_retries {
            0 => 300,
            1 => 900,
            _ => 1800,
        };
        return (delay, 0, missing_notes_retries + 1);
    }
    (
        APP_UPDATE_POLL_INTERVAL_SECS,
        0,
        if missing_installed_notes {
            missing_notes_retries
        } else {
            0
        },
    )
}

fn trigger_cmd_configured() -> bool {
    std::env::var("WARNO_UPGRADE_TRIGGER_CMD")
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false)
}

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

fn resolve_systemctl_bin() -> &'static str {
    ["/usr/bin/systemctl", "/bin/systemctl"]
        .into_iter()
        .find(|p| Path::new(p).is_file())
        .unwrap_or("systemctl")
}

pub fn resolve_upgrade_trigger_dir() -> PathBuf {
    std::env::var("WARNO_UPGRADE_TRIGGER_DIR")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(DEFAULT_UPGRADE_TRIGGER_DIR))
}

pub fn is_trigger_dir_writable(dir: &Path) -> bool {
    if !dir.is_dir() {
        return false;
    }
    let probe = dir.join(format!(".cap_probe.{}", std::process::id()));
    match std::fs::write(&probe, b"") {
        Ok(()) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => {
            let _ = std::fs::remove_file(&probe);
            false
        }
    }
}

pub fn is_systemd_unit_active(unit: &str) -> bool {
    let systemctl = resolve_systemctl_bin();
    std::process::Command::new(systemctl)
        .args(["is-active", "--quiet", unit])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn local_upgrade_capable_inner(force: bool) -> bool {
    if trigger_cmd_configured() {
        return true;
    }
    let trigger_dir_env = std::env::var("WARNO_UPGRADE_TRIGGER_DIR")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    if trigger_dir_env.is_some() {
        return is_trigger_dir_writable(&resolve_upgrade_trigger_dir());
    }
    let (service_file, path_unit) = if force {
        (
            "/etc/systemd/system/warno-upgrade-force.service",
            "warno-upgrade-force.path",
        )
    } else {
        (
            "/etc/systemd/system/warno-upgrade.service",
            "warno-upgrade.path",
        )
    };
    let path_file = format!("/etc/systemd/system/{path_unit}");
    Path::new("/usr/local/sbin/warno-install.sh").is_file()
        && Path::new(service_file).is_file()
        && Path::new(&path_file).is_file()
        && is_systemd_unit_active(path_unit)
        && is_trigger_dir_writable(&resolve_upgrade_trigger_dir())
}

pub fn local_upgrade_capable() -> bool {
    local_upgrade_capable_inner(false)
}

pub fn local_force_upgrade_capable() -> bool {
    local_upgrade_capable_inner(true)
}

const UPGRADE_LOG_TAIL_BYTES: u64 = 128 * 1024;

pub fn read_local_upgrade_log(max_lines: usize) -> Value {
    let path = std::env::var("WARNO_UPGRADE_LOG_FILE")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/var/log/warno-upgrade.log".to_string());
    read_local_upgrade_log_from_path(Path::new(&path), max_lines)
}

pub fn read_local_upgrade_log_from_path(p: &Path, max_lines: usize) -> Value {
    let max_lines = max_lines.clamp(20, 200);
    if !p.is_file() {
        return serde_json::json!({
            "ok": true,
            "exists": false,
            "updated_at": Value::Null,
            "byte_len": 0,
            "lines": [],
            "text": "尚无升级日志记录"
        });
    }
    let byte_len = std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
    let updated_at = std::fs::metadata(p)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(warno_core::time_util::utc_from_system_time_rfc3339);
    let mut bytes = Vec::new();
    if let Ok(mut f) = File::open(p) {
        let start = byte_len.saturating_sub(UPGRADE_LOG_TAIL_BYTES);
        if f.seek(SeekFrom::Start(start)).is_ok() {
            let _ = f.read_to_end(&mut bytes);
        }
    }
    let content = String::from_utf8_lossy(&bytes);
    let all_lines: Vec<String> = content.lines().map(ToString::to_string).collect();
    let skip = all_lines.len().saturating_sub(max_lines);
    let lines: Vec<String> = all_lines.into_iter().skip(skip).collect();
    let text = lines.join("\n");
    serde_json::json!({
        "ok": true,
        "exists": true,
        "updated_at": updated_at,
        "byte_len": byte_len,
        "lines": lines,
        "text": text,
    })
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

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct InstalledReleaseNotes {
    pub version: String,
    pub release_name: String,
    pub release_notes: String,
    pub release_url: String,
    pub published_at: String,
    pub fetched_at: String,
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

#[derive(Debug, Clone, PartialEq, Eq)]
enum PreIdent {
    Numeric(u64),
    Alpha(String),
}

impl Ord for PreIdent {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Numeric(a), Self::Numeric(b)) => a.cmp(b),
            (Self::Alpha(a), Self::Alpha(b)) => a.cmp(b),
            (Self::Numeric(_), Self::Alpha(_)) => Ordering::Less,
            (Self::Alpha(_), Self::Numeric(_)) => Ordering::Greater,
        }
    }
}

impl PartialOrd for PreIdent {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SemVer {
    major: u64,
    minor: u64,
    patch: u64,
    pre: Option<Vec<PreIdent>>,
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (&self.pre, &other.pre) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => a.cmp(b),
            })
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn parse_semver(raw: &str) -> Option<SemVer> {
    let trimmed = raw.trim();
    let without_prefix = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    let without_build = without_prefix.split('+').next().unwrap_or("");
    let (core, pre_raw) = match without_build.split_once('-') {
        Some((core, pre)) => (core.trim(), Some(pre.trim())),
        None => (without_build.trim(), None),
    };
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
    let pre = match pre_raw {
        None => None,
        Some(raw_pre) => {
            if raw_pre.is_empty() {
                return None;
            }
            let mut idents = Vec::new();
            for part in raw_pre.split('.') {
                if part.is_empty() || !part.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
                    return None;
                }
                if part.chars().all(|c| c.is_ascii_digit()) {
                    idents.push(PreIdent::Numeric(part.parse::<u64>().ok()?));
                } else {
                    idents.push(PreIdent::Alpha(part.to_ascii_lowercase()));
                }
            }
            Some(idents)
        }
    };
    Some(SemVer {
        major,
        minor,
        patch,
        pre,
    })
}

pub fn is_newer_semver(current: &str, latest: &str) -> bool {
    let (Some(cur), Some(lat)) = (parse_semver(current), parse_semver(latest)) else {
        return false;
    };
    lat > cur
}

pub fn format_display_version(raw: &str) -> String {
    let trimmed = raw.trim();
    let clean = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed)
        .trim();
    if let Some((core, pre)) = clean.split_once('-')
        && pre.to_ascii_lowercase().starts_with("beta")
        && let Some(ver) = parse_semver(core)
    {
        let core_parts = core.split('.').count();
        if (2..=3).contains(&core_parts) {
            return if ver.patch == 0 {
                format!("{}.{} Beta", ver.major, ver.minor)
            } else {
                format!("{}.{}.{} Beta", ver.major, ver.minor, ver.patch)
            };
        }
    }
    clean.to_string()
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
        checked_at: warno_core::time_util::utc_now_rfc3339(),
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
    data_root: PathBuf,
    trigger_dir_override: Option<PathBuf>,
    notice: Arc<StdMutex<Option<AppUpdateNotice>>>,
    installed_release: Arc<StdMutex<Option<InstalledReleaseNotes>>>,
    refresh_lock: Arc<TokioMutex<()>>,
    last_upgrade_trigger: Arc<StdMutex<Option<Instant>>>,
}

impl AppUpdateManager {
    pub fn new(current_version: &str, data_root: PathBuf, release_url: Option<String>) -> Self {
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
        let installed_release =
            std::fs::read_to_string(data_root.join("data").join("app_release_cache.json"))
                .ok()
                .and_then(|raw| serde_json::from_str::<InstalledReleaseNotes>(&raw).ok())
                .filter(|notes| {
                    normalize_version(&notes.version) == normalize_version(current_version)
                });
        Self {
            current_version: current_version.to_string(),
            release_url,
            data_root,
            trigger_dir_override: None,
            notice: Arc::new(StdMutex::new(None)),
            installed_release: Arc::new(StdMutex::new(installed_release)),
            refresh_lock: Arc::new(TokioMutex::new(())),
            last_upgrade_trigger: Arc::new(StdMutex::new(None)),
        }
    }

    #[cfg(test)]
    fn with_trigger_dir(mut self, dir: PathBuf) -> Self {
        self.trigger_dir_override = Some(dir);
        self
    }

    fn release_cache_path(&self) -> PathBuf {
        self.data_root.join("data").join("app_release_cache.json")
    }

    fn persist_installed_release(&self, notes: &InstalledReleaseNotes) {
        let path = self.release_cache_path();
        let Some(parent) = path.parent() else {
            return;
        };
        if std::fs::create_dir_all(parent).is_err() {
            return;
        }
        let Ok(bytes) = serde_json::to_vec_pretty(notes) else {
            return;
        };
        use rand::RngCore;
        let mut rnd = [0u8; 6];
        rand::rngs::OsRng.fill_bytes(&mut rnd);
        let tmp = parent.join(format!(
            "app_release_cache.tmp.{}.{}",
            std::process::id(),
            hex::encode(rnd)
        ));
        if std::fs::write(&tmp, &bytes).is_err() {
            let _ = std::fs::remove_file(&tmp);
            return;
        }
        if std::fs::rename(&tmp, &path).is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
    }

    pub fn installed_release_snapshot(&self) -> Option<InstalledReleaseNotes> {
        let guard = self.installed_release.lock().ok()?;
        guard
            .clone()
            .filter(|n| normalize_version(&n.version) == normalize_version(&self.current_version))
    }

    pub async fn trigger_local_upgrade(&self, force: bool) -> Result<(), String> {
        let dir_override = self.trigger_dir_override.clone();
        let capable = run_blocking_bounded(
            "检查本机升级触发器",
            DEFAULT_BLOCKING_EXEC_TIMEOUT,
            move || {
                if let Some(ref dir) = dir_override {
                    is_trigger_dir_writable(dir)
                } else if force {
                    local_force_upgrade_capable()
                } else {
                    local_upgrade_capable()
                }
            },
        )
        .await?;
        if !capable {
            return Err(
                "本机尚未激活新版一键升级触发器，请先在服务器终端执行一次: curl -fsSL https://raw.githubusercontent.com/themosthated258-cmyk/warno-server-console/main/install.sh | sudo bash -s -- upgrade --force".to_string(),
            );
        }
        let prev_trigger = {
            let mut guard = self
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
            let prev = *guard;
            *guard = Some(Instant::now());
            prev
        };
        if self.trigger_dir_override.is_none() && trigger_cmd_configured() {
            return Ok(());
        }
        let trigger_dir = self
            .trigger_dir_override
            .clone()
            .unwrap_or_else(resolve_upgrade_trigger_dir);
        let marker = trigger_dir.join(if force {
            UPGRADE_FORCE_TRIGGER_FILE
        } else {
            UPGRADE_TRIGGER_FILE
        });
        if let Err(e) = tokio::fs::write(&marker, b"").await {
            if let Ok(mut guard) = self.last_upgrade_trigger.lock() {
                *guard = prev_trigger;
            }
            return Err(format!("写入升级触发标记失败 ({}): {e}", marker.display()));
        }
        Ok(())
    }

    pub fn notice_snapshot(&self) -> Option<AppUpdateNotice> {
        self.notice.lock().ok().and_then(|g| g.clone())
    }

    async fn sync_installed_release_after_success(&self, notice: &AppUpdateNotice) {
        let now = warno_core::time_util::utc_now_rfc3339();
        if normalize_version(&notice.latest_version) == normalize_version(&self.current_version) {
            let notes = InstalledReleaseNotes {
                version: self.current_version.clone(),
                release_name: notice.release_name.clone(),
                release_notes: notice.release_notes.clone(),
                release_url: notice.release_url.clone(),
                published_at: notice.published_at.clone(),
                fetched_at: now,
            };
            if let Ok(mut guard) = self.installed_release.lock() {
                *guard = Some(notes.clone());
            }
            let mgr = self.clone();
            let notes_c = notes;
            let _ = run_blocking_bounded(
                "写入版本更新日志缓存",
                DEFAULT_BLOCKING_EXEC_TIMEOUT,
                move || mgr.persist_installed_release(&notes_c),
            )
            .await;
            return;
        }
        let missing = self
            .installed_release
            .lock()
            .map(|g| {
                g.as_ref().is_none_or(|n| {
                    n.release_notes.is_empty()
                        && n.release_name.is_empty()
                        && n.release_url.is_empty()
                })
            })
            .unwrap_or(true);
        if !missing || self.release_url != DEFAULT_APP_RELEASE_URL {
            return;
        }
        let clean_version = normalize_version(&self.current_version);
        let tag_url = format!(
            "https://api.github.com/repos/themosthated258-cmyk/warno-server-console/releases/tags/v{clean_version}"
        );
        let user_agent = format!("warno-web/{}", self.current_version);
        let Ok(raw) = fetch_release_json(&tag_url, &user_agent).await else {
            return;
        };
        let Ok(tag_notice) = parse_github_release_json(&self.current_version, &raw) else {
            return;
        };
        if tag_notice.release_notes.is_empty()
            && tag_notice.release_name.is_empty()
            && tag_notice.release_url.is_empty()
        {
            return;
        }
        let notes = InstalledReleaseNotes {
            version: self.current_version.clone(),
            release_name: tag_notice.release_name,
            release_notes: tag_notice.release_notes,
            release_url: tag_notice.release_url,
            published_at: tag_notice.published_at,
            fetched_at: now,
        };
        if let Ok(mut guard) = self.installed_release.lock() {
            *guard = Some(notes.clone());
        }
        let mgr = self.clone();
        let notes_c = notes;
        let _ = run_blocking_bounded(
            "写入版本更新日志缓存",
            DEFAULT_BLOCKING_EXEC_TIMEOUT,
            move || mgr.persist_installed_release(&notes_c),
        )
        .await;
    }

    pub async fn refresh_notice(&self) -> AppUpdateNotice {
        let _guard = self.refresh_lock.lock().await;
        let user_agent = format!("warno-web/{}", self.current_version);
        let result = fetch_release_json(&self.release_url, &user_agent)
            .await
            .and_then(|raw| parse_github_release_json(&self.current_version, &raw));
        let notice = match result {
            Ok(notice) => {
                self.sync_installed_release_after_success(&notice).await;
                notice
            }
            Err(err) => AppUpdateNotice {
                current_version: self.current_version.clone(),
                latest_version: String::new(),
                has_update: false,
                release_url: self.release_url.clone(),
                release_name: String::new(),
                release_notes: String::new(),
                published_at: String::new(),
                checked_at: warno_core::time_util::utc_now_rfc3339(),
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
            tokio::time::sleep(Duration::from_secs(2)).await;
            let mut failed_retries = 0u32;
            let mut missing_notes_retries = 0u32;
            loop {
                let notice = mgr.refresh_notice().await;
                let missing_installed_notes = mgr.installed_release_snapshot().is_none();
                let (delay, next_failed, next_missing) = next_poll_delay_secs(
                    notice.error.is_some(),
                    failed_retries,
                    missing_installed_notes,
                    missing_notes_retries,
                );
                failed_retries = next_failed;
                missing_notes_retries = next_missing;
                tokio::time::sleep(Duration::from_secs(delay)).await;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{
        APP_UPDATE_POLL_INTERVAL_SECS, AppUpdateManager, DEFAULT_UPGRADE_COMMAND,
        InstalledReleaseNotes, format_display_version, is_loopback_agent_url, is_newer_semver,
        is_trigger_dir_writable, next_poll_delay_secs, parse_github_release_json,
        read_local_upgrade_log_from_path,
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
    fn semver_compare_supports_prerelease_beta_ordering() {
        assert!(is_newer_semver("0.8.0-beta.1", "0.8.0-beta.2"));
        assert!(is_newer_semver("0.8.0-beta.2", "0.8.0-beta.10"));
        assert!(is_newer_semver("0.8.0-beta.10", "0.8.0"));
        assert!(is_newer_semver("0.8.0", "0.8.1-beta.1"));
        assert!(is_newer_semver("0.8.0-beta.2", "v0.8.0-beta.10"));
        assert!(!is_newer_semver("v0.8-beta.1", "0.8.0-beta.1"));
        assert!(!is_newer_semver("0.8.0-beta.1", "v0.8-beta.1"));
        assert!(!is_newer_semver("0.8.0", "0.8.0-beta.2"));
    }

    #[test]
    fn display_version_formats_beta_releases() {
        assert_eq!(format_display_version("v0.8.0-beta.1"), "0.8 Beta");
        assert_eq!(format_display_version("0.8.0-beta.2"), "0.8 Beta");
        assert_eq!(format_display_version("v0.8-beta.1"), "0.8 Beta");
        assert_eq!(format_display_version(" V0.8.0-BETA.3 "), "0.8 Beta");
        assert_eq!(format_display_version("1.2.0-beta.1"), "1.2 Beta");
        assert_eq!(format_display_version("v1.2.3-beta.1"), "1.2.3 Beta");
        assert_eq!(format_display_version("v1.0.0"), "1.0.0");
        assert_eq!(format_display_version(" 1.0.0 "), "1.0.0");
    }

    #[test]
    fn read_local_upgrade_log_handles_missing_and_existing_files() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing-upgrade.log");
        let existing = dir.path().join("warno-upgrade.log");

        let v_missing = read_local_upgrade_log_from_path(&missing, 80);
        assert_eq!(v_missing["ok"], true);
        assert_eq!(v_missing["exists"], false);
        assert_eq!(v_missing["byte_len"], 0);
        assert_eq!(v_missing["lines"], json!([]));
        assert_eq!(v_missing["text"], "尚无升级日志记录");

        let mut content = String::new();
        for i in 1..=120 {
            content.push_str(&format!("line-{i}\n"));
        }
        std::fs::write(&existing, &content).unwrap();
        let v_existing = read_local_upgrade_log_from_path(&existing, 20);
        assert_eq!(v_existing["ok"], true);
        assert_eq!(v_existing["exists"], true);
        assert_eq!(v_existing["byte_len"], content.len() as u64);
        assert!(v_existing["updated_at"].as_str().is_some());
        let lines = v_existing["lines"].as_array().unwrap();
        assert_eq!(lines.len(), 20);
        assert_eq!(lines[0], "line-101");
        assert_eq!(lines[19], "line-120");
        assert_eq!(
            v_existing["text"],
            lines
                .iter()
                .map(|x| x.as_str().unwrap())
                .collect::<Vec<_>>()
                .join("\n")
        );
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

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn trigger_local_upgrade_writes_marker_and_enforces_cooldown_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let trigger_dir = dir.path().join("trigger");
        std::fs::create_dir_all(&trigger_dir).unwrap();
        assert!(is_trigger_dir_writable(&trigger_dir));

        let mgr = AppUpdateManager::new(
            "0.8.0-beta.1",
            dir.path().join("root"),
            Some("https://example.invalid/releases.json".to_string()),
        )
        .with_trigger_dir(trigger_dir.clone());
        let m1 = mgr.clone();
        let m2 = mgr.clone();
        let t1 = tokio::spawn(async move { m1.trigger_local_upgrade(false).await });
        let t2 = tokio::spawn(async move { m2.trigger_local_upgrade(false).await });
        let r1 = t1.await.unwrap();
        let r2 = t2.await.unwrap();
        assert_eq!(
            usize::from(r1.is_ok()) + usize::from(r2.is_ok()),
            1,
            "并发触发必须恰好一个成功：{r1:?} / {r2:?}"
        );
        let marker = trigger_dir.join("trigger");
        assert!(marker.is_file());
        assert_eq!(std::fs::metadata(&marker).unwrap().len(), 0);

        let force_mgr = AppUpdateManager::new(
            "0.8.0-beta.1",
            dir.path().join("root-force"),
            Some("https://example.invalid/releases.json".to_string()),
        )
        .with_trigger_dir(trigger_dir.clone());
        force_mgr.trigger_local_upgrade(true).await.unwrap();
        let force_marker = trigger_dir.join("trigger-force");
        assert!(force_marker.is_file());
        assert_eq!(std::fs::metadata(&force_marker).unwrap().len(), 0);
    }

    #[test]
    fn release_cache_matches_current_version_exactly_without_crosstalk() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("data");
        std::fs::create_dir_all(&data_dir).unwrap();
        let cache_path = data_dir.join("app_release_cache.json");
        let cache_json = |version: &str| {
            json!({
                "version": version,
                "release_name": format!("Release {version}"),
                "release_notes": format!("Notes {version}"),
                "release_url": format!("https://example.invalid/{version}"),
                "published_at": "2026-01-01T00:00:00Z",
                "fetched_at": "2026-01-02T00:00:00Z"
            })
            .to_string()
        };
        std::fs::write(&cache_path, cache_json("v0.8.0-beta.1")).unwrap();

        let url = Some("https://example.invalid/releases.json".to_string());
        let mgr = AppUpdateManager::new("0.8.0-beta.1", dir.path().to_path_buf(), url.clone());
        let snap = mgr.installed_release_snapshot().unwrap();
        assert_eq!(snap.version, "v0.8.0-beta.1");
        assert_eq!(snap.release_name, "Release v0.8.0-beta.1");
        assert_eq!(snap.release_notes, "Notes v0.8.0-beta.1");

        let mgr_prefixed =
            AppUpdateManager::new("v0.8.0-beta.1", dir.path().to_path_buf(), url.clone());
        assert!(mgr_prefixed.installed_release_snapshot().is_some());

        let mgr_other =
            AppUpdateManager::new("0.8.0-beta.2", dir.path().to_path_buf(), url.clone());
        assert!(mgr_other.installed_release_snapshot().is_none());

        std::fs::write(&cache_path, cache_json("v0.8.0-beta.2")).unwrap();
        let mgr_after_future_write =
            AppUpdateManager::new("0.8.0-beta.1", dir.path().to_path_buf(), url);
        assert!(
            mgr_after_future_write
                .installed_release_snapshot()
                .is_none()
        );

        let notes = InstalledReleaseNotes {
            version: "0.8.0-beta.1".to_string(),
            release_name: "Persisted".to_string(),
            release_notes: "Persisted notes".to_string(),
            release_url: "https://example.invalid/persisted".to_string(),
            published_at: "2026-01-03T00:00:00Z".to_string(),
            fetched_at: "2026-01-03T00:00:00Z".to_string(),
        };
        mgr.persist_installed_release(&notes);
        let expected = AppUpdateManager::new("0.8.0-beta.1", dir.path().to_path_buf(), None);
        assert_eq!(
            expected.installed_release_snapshot().unwrap().release_name,
            "Persisted"
        );
    }

    #[test]
    fn poll_delay_retries_errors_and_missing_notes_then_falls_back_to_daily() {
        // 请求失败：15s / 60s 两次退避，第三次回落到每日轮询
        assert_eq!(next_poll_delay_secs(true, 0, false, 0), (15, 1, 0));
        assert_eq!(next_poll_delay_secs(true, 1, true, 2), (60, 2, 2));
        assert_eq!(
            next_poll_delay_secs(true, 2, false, 0),
            (APP_UPDATE_POLL_INTERVAL_SECS, 0, 0)
        );

        // 请求成功但缺失当前版本日志：5/15/30 分钟短重试
        assert_eq!(next_poll_delay_secs(false, 0, true, 0), (300, 0, 1));
        assert_eq!(next_poll_delay_secs(false, 0, true, 1), (900, 0, 2));
        assert_eq!(next_poll_delay_secs(false, 0, true, 2), (1800, 0, 3));
        assert_eq!(
            next_poll_delay_secs(false, 0, true, 3),
            (APP_UPDATE_POLL_INTERVAL_SECS, 0, 3)
        );

        // 日志已就绪：清除 missing 重试计数并回到每日轮询
        assert_eq!(
            next_poll_delay_secs(false, 0, false, 2),
            (APP_UPDATE_POLL_INTERVAL_SECS, 0, 0)
        );
        // 有错误但已超过重试上限时，回落到每日轮询并清除 failed 计数
        assert_eq!(
            next_poll_delay_secs(true, 2, true, 1),
            (APP_UPDATE_POLL_INTERVAL_SECS, 0, 1)
        );
    }
}
