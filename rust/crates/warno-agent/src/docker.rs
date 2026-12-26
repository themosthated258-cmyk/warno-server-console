//! Docker 交互层：Linux 优先直连 `/var/run/docker.sock` 并缓存容器 inspect，保留 `docker` CLI 兜底。

use indexmap::IndexMap;
use regex::Regex;
use serde_json::Value;
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex as StdMutex};
use std::time::{Duration, Instant, UNIX_EPOCH};
use tokio::process::Command;

use crate::state::iso_to_epoch;

pub const CONTROL_PLANE_PREFIXES: &[&str] =
    &["warno-web", "warno-agent", "warno-watchdog", "cloudflared"];

pub const SETTINGS_MARKER_FILES: &[&str] = &[
    "variables.ini",
    "maps.txt",
    "maps.ini",
    "banned_clients.ini",
    "admins.ini",
];

pub const INSPECT_CACHE_TTL: Duration = Duration::from_secs(60);

pub type LogLineBatch = Vec<(String, Option<String>)>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RconEndpoint {
    pub host: String,
    pub port: u16,
    pub password: String,
}

#[derive(Debug, Clone, Default)]
pub struct ContainerTelemetryMeta {
    pub id: String,
    pub restart_count: u64,
    pub oom_killed: bool,
    pub ports: Vec<u16>,
}

#[derive(Clone)]
struct CachedInspect {
    value: Arc<Value>,
    telemetry: ContainerTelemetryMeta,
    cached_at: Instant,
}

fn extract_telemetry_meta(info: &Value) -> ContainerTelemetryMeta {
    ContainerTelemetryMeta {
        id: info
            .get("Id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        restart_count: info
            .get("RestartCount")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        oom_killed: info
            .get("State")
            .and_then(|s| s.get("OOMKilled"))
            .and_then(Value::as_bool)
            .unwrap_or(false),
        ports: exposed_host_ports(info),
    }
}

#[derive(Clone, Default)]
pub struct DockerClient {
    cache: Arc<StdMutex<HashMap<String, CachedInspect>>>,
}

impl DockerClient {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn invalidate(&self, container: &str) {
        let mut g = self.cache.lock().expect("docker cache lock");
        g.remove(container);
    }

    #[cfg(unix)]
    async fn unix_get_json(path: &str, timeout_dur: Duration) -> Option<Value> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::UnixStream;
        if !Path::new("/var/run/docker.sock").exists() {
            return None;
        }
        let req = format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
        let fut = async {
            let mut stream = UnixStream::connect("/var/run/docker.sock").await.ok()?;
            stream.write_all(req.as_bytes()).await.ok()?;
            let mut raw = Vec::new();
            stream.read_to_end(&mut raw).await.ok()?;
            parse_http_json_body(&raw)
        };
        tokio::time::timeout(timeout_dur, fut).await.ok().flatten()
    }

    #[cfg(unix)]
    async fn unix_get_raw_body(path: &str, timeout_dur: Duration) -> Option<Vec<u8>> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::UnixStream;
        if !Path::new("/var/run/docker.sock").exists() {
            return None;
        }
        let req = format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
        let fut = async {
            let mut stream = UnixStream::connect("/var/run/docker.sock").await.ok()?;
            stream.write_all(req.as_bytes()).await.ok()?;
            let mut raw = Vec::new();
            stream.read_to_end(&mut raw).await.ok()?;
            parse_http_raw_body(&raw)
        };
        tokio::time::timeout(timeout_dur, fut).await.ok().flatten()
    }

    #[cfg(unix)]
    async fn unix_post_status(path: &str, timeout_dur: Duration) -> Option<u16> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::UnixStream;
        if !Path::new("/var/run/docker.sock").exists() {
            return None;
        }
        let req = format!(
            "POST {path} HTTP/1.1\r\nHost: localhost\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        let fut = async {
            let mut stream = UnixStream::connect("/var/run/docker.sock").await.ok()?;
            stream.write_all(req.as_bytes()).await.ok()?;
            let mut buf = [0u8; 256];
            let n = stream.read(&mut buf).await.ok()?;
            let head = String::from_utf8_lossy(&buf[..n]);
            let line = head.lines().next()?;
            line.split_whitespace().nth(1)?.parse::<u16>().ok()
        };
        tokio::time::timeout(timeout_dur, fut).await.ok().flatten()
    }

    pub async fn version(&self) -> Option<String> {
        #[cfg(unix)]
        if let Some(v) = Self::unix_get_json("/version", Duration::from_secs(5)).await
            && let Some(ver) = v.get("Version").and_then(Value::as_str)
        {
            return Some(ver.to_string());
        }
        let out = tokio::time::timeout(
            Duration::from_secs(10),
            Command::new("docker")
                .args(["version", "--format", "{{.Server.Version}}"])
                .output(),
        )
        .await
        .ok()?
        .ok()?;
        if !out.status.success() {
            return None;
        }
        let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
        (!s.is_empty()).then_some(s)
    }

    pub async fn discover_containers(&self, image_filter: &str) -> Vec<String> {
        let needle = image_filter.trim().to_ascii_lowercase();
        #[cfg(unix)]
        if let Some(Value::Array(list)) =
            Self::unix_get_json("/containers/json", Duration::from_secs(10)).await
        {
            let mut out = Vec::new();
            for item in list {
                let image = item.get("Image").and_then(Value::as_str).unwrap_or("");
                let names = item
                    .get("Names")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let name = names
                    .first()
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim_start_matches('/');
                if name.is_empty() || is_control_plane_container(name) {
                    continue;
                }
                if needle.is_empty()
                    || image.to_ascii_lowercase().contains(&needle)
                    || name.to_ascii_lowercase().contains(&needle)
                {
                    out.push(name.to_string());
                }
            }
            out.sort();
            return out;
        }

        let Ok(Ok(out)) = tokio::time::timeout(
            Duration::from_secs(20),
            Command::new("docker")
                .args(["ps", "--format", "{{.Names}}\t{{.Image}}"])
                .output(),
        )
        .await
        else {
            return Vec::new();
        };
        if !out.status.success() {
            return Vec::new();
        }
        let stdout = String::from_utf8_lossy(&out.stdout);
        let mut names = Vec::new();
        for line in stdout.lines() {
            let Some((name, image)) = line.split_once('\t') else {
                continue;
            };
            let name = name.trim();
            let image = image.trim();
            if name.is_empty() || is_control_plane_container(name) {
                continue;
            }
            if needle.is_empty()
                || image.to_ascii_lowercase().contains(&needle)
                || name.to_ascii_lowercase().contains(&needle)
            {
                names.push(name.to_string());
            }
        }
        names.sort();
        names
    }

    async fn inspect_cached(&self, container: &str, use_cache: bool) -> Option<Arc<Value>> {
        if use_cache {
            let g = self.cache.lock().expect("docker cache lock");
            if let Some(entry) = g.get(container)
                && entry.cached_at.elapsed() < INSPECT_CACHE_TTL
            {
                return Some(entry.value.clone());
            }
        }

        #[cfg(unix)]
        if let Some(val) = Self::unix_get_json(
            &format!("/containers/{container}/json"),
            Duration::from_secs(10),
        )
        .await
            && val.is_object()
        {
            let telemetry = extract_telemetry_meta(&val);
            let arc = Arc::new(val);
            self.cache.lock().expect("docker cache lock").insert(
                container.to_string(),
                CachedInspect {
                    value: arc.clone(),
                    telemetry,
                    cached_at: Instant::now(),
                },
            );
            return Some(arc);
        }

        let out = tokio::time::timeout(
            Duration::from_secs(20),
            Command::new("docker").args(["inspect", container]).output(),
        )
        .await
        .ok()?
        .ok()?;
        if !out.status.success() {
            return None;
        }
        let parsed: Value = serde_json::from_slice(&out.stdout).ok()?;
        let val = match parsed {
            Value::Array(mut arr) if !arr.is_empty() => arr.remove(0),
            Value::Object(_) => parsed,
            _ => return None,
        };
        let telemetry = extract_telemetry_meta(&val);
        let arc = Arc::new(val);
        self.cache.lock().expect("docker cache lock").insert(
            container.to_string(),
            CachedInspect {
                value: arc.clone(),
                telemetry,
                cached_at: Instant::now(),
            },
        );
        Some(arc)
    }

    pub async fn inspect_raw(&self, container: &str, use_cache: bool) -> Option<Value> {
        self.inspect_cached(container, use_cache)
            .await
            .map(|v| (*v).clone())
    }

    /// 供每 5 秒高频遥测循环直接读取轻量元数据，避免整棵克隆 Docker inspect JSON 树。
    pub async fn telemetry_meta(&self, container: &str) -> Option<ContainerTelemetryMeta> {
        {
            let g = self.cache.lock().expect("docker cache lock");
            if let Some(entry) = g.get(container)
                && entry.cached_at.elapsed() < INSPECT_CACHE_TTL
            {
                return Some(entry.telemetry.clone());
            }
        }
        let info = self.inspect_cached(container, false).await?;
        Some(extract_telemetry_meta(&info))
    }

    pub async fn settings_dir(&self, container: &str) -> Option<PathBuf> {
        let info = self.inspect_cached(container, true).await?;
        let mounts = info.get("Mounts")?;
        select_settings_dir_from_mounts(mounts)
    }

    pub async fn rcon_endpoint(&self, container: &str) -> Option<RconEndpoint> {
        let info = self.inspect_cached(container, true).await?;
        parse_rcon_from_inspect(&info)
    }

    pub async fn restart_container(&self, container: &str) -> Result<(), String> {
        self.invalidate(container);
        #[cfg(unix)]
        if let Some(status) = Self::unix_post_status(
            &format!("/containers/{container}/restart?t=10"),
            Duration::from_secs(180),
        )
        .await
        {
            if (200..300).contains(&status) {
                return Ok(());
            }
            return Err(format!("docker restart HTTP {status}"));
        }
        let out = tokio::time::timeout(
            Duration::from_secs(180),
            Command::new("docker").args(["restart", container]).output(),
        )
        .await
        .map_err(|_| "docker restart 超时".to_string())?
        .map_err(|e| format!("执行 docker restart 失败: {e}"))?;
        if out.status.success() {
            Ok(())
        } else {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            Err(if err.is_empty() {
                "docker restart 失败".to_string()
            } else {
                err
            })
        }
    }

    pub async fn log_info(
        &self,
        container: &str,
    ) -> Option<(Option<PathBuf>, Option<String>, bool)> {
        let info = self.inspect_cached(container, false).await?;
        let log_path = info
            .get("LogPath")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let started_at = info
            .get("State")
            .and_then(|s| s.get("StartedAt"))
            .and_then(Value::as_str)
            .map(ToString::to_string);
        let running = info
            .get("State")
            .and_then(|s| s.get("Running"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        Some((log_path, started_at, running))
    }

    pub async fn docker_logs_tail(&self, container: &str, tail: usize) -> Vec<String> {
        let Ok(Ok(out)) = tokio::time::timeout(
            Duration::from_secs(30),
            Command::new("docker")
                .args(["logs", "--tail", &tail.to_string(), container])
                .output(),
        )
        .await
        else {
            return Vec::new();
        };
        let mut lines = Vec::new();
        for buf in [&out.stdout, &out.stderr] {
            for line in String::from_utf8_lossy(buf).lines() {
                lines.push(line.to_string());
            }
        }
        lines
    }

    /// 零子进程优先获取容器最后一条日志的 Unix 时间戳（秒）：
    /// 1) Linux 优先通过已缓存的 `docker.sock` inspect 拿到 `LogPath`，直读 `json.log` 末尾 64KB；
    /// 2) 若缓存路径失效，自动失效缓存重查一次；
    /// 3) 无法直读文件时，Unix 走 `docker.sock` `/logs?tail=1&timestamps=1`，最后才回退 `docker` CLI。
    pub async fn container_log_last_epoch(&self, container: &str) -> Option<f64> {
        for use_cache in [true, false] {
            if !use_cache {
                self.invalidate(container);
            }
            if let Some(info) = self.inspect_cached(container, use_cache).await
                && let Some(lp) = info
                    .get("LogPath")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
            {
                let p = PathBuf::from(lp);
                if p.is_file() {
                    let res = tokio::task::spawn_blocking(move || read_json_log_last_timestamp(&p))
                        .await
                        .ok()
                        .flatten();
                    if res.is_some() {
                        return res;
                    }
                }
            }
        }

        #[cfg(unix)]
        if let Some(body) = Self::unix_get_raw_body(
            &format!("/containers/{container}/logs?stdout=1&stderr=1&tail=1&timestamps=1"),
            Duration::from_secs(5),
        )
        .await
            && let Some(ep) = extract_timestamp_from_docker_log_stream(&body)
        {
            return Some(ep);
        }

        let out = tokio::time::timeout(
            Duration::from_secs(10),
            Command::new("docker")
                .args(["logs", "--tail", "1", "--timestamps", container])
                .output(),
        )
        .await
        .ok()?
        .ok()?;
        for buf in [&out.stdout, &out.stderr] {
            let text = String::from_utf8_lossy(buf);
            for line in text.lines().rev() {
                if let Some(ts) = line.split_whitespace().next()
                    && let Some(ep) = iso_to_epoch(Some(ts))
                {
                    return Some(ep);
                }
            }
        }
        None
    }
}

#[cfg(unix)]
fn parse_http_raw_body(raw: &[u8]) -> Option<Vec<u8>> {
    let sep = raw.windows(4).position(|w| w == b"\r\n\r\n")?;
    let headers = String::from_utf8_lossy(&raw[..sep]);
    let status = headers
        .lines()
        .next()?
        .split_whitespace()
        .nth(1)?
        .parse::<u16>()
        .ok()?;
    if !(200..300).contains(&status) {
        return None;
    }
    let body = &raw[sep + 4..];
    if headers
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked")
    {
        return decode_chunked(body);
    }
    Some(body.to_vec())
}

#[cfg(unix)]
fn extract_timestamp_from_docker_log_stream(raw: &[u8]) -> Option<f64> {
    // 兼容 Docker multiplexed stream（8 字节帧头）与 tty 纯文本流
    let mut frames_text = String::new();
    let mut idx = 0usize;
    let mut parsed_multiplex = false;
    while idx + 8 <= raw.len() {
        let stream_type = raw[idx];
        if matches!(stream_type, 1..=3)
            && raw[idx + 1] == 0
            && raw[idx + 2] == 0
            && raw[idx + 3] == 0
        {
            let size = u32::from_be_bytes([raw[idx + 4], raw[idx + 5], raw[idx + 6], raw[idx + 7]])
                as usize;
            let start = idx + 8;
            let end = start.saturating_add(size).min(raw.len());
            frames_text.push_str(&String::from_utf8_lossy(&raw[start..end]));
            parsed_multiplex = true;
            idx = end;
        } else {
            break;
        }
    }
    let text = if parsed_multiplex {
        frames_text
    } else {
        String::from_utf8_lossy(raw).into_owned()
    };
    for line in text.lines().rev() {
        if let Some(ts) = line.split_whitespace().next()
            && let Some(ep) = iso_to_epoch(Some(ts))
        {
            return Some(ep);
        }
    }
    None
}

#[cfg(unix)]
fn parse_http_json_body(raw: &[u8]) -> Option<Value> {
    let sep = raw.windows(4).position(|w| w == b"\r\n\r\n")?;
    let headers = String::from_utf8_lossy(&raw[..sep]);
    let status = headers
        .lines()
        .next()?
        .split_whitespace()
        .nth(1)?
        .parse::<u16>()
        .ok()?;
    if !(200..300).contains(&status) {
        return None;
    }
    let body = &raw[sep + 4..];
    if headers
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked")
    {
        let decoded = decode_chunked(body)?;
        return serde_json::from_slice(&decoded).ok();
    }
    serde_json::from_slice(body).ok()
}

#[cfg(unix)]
fn decode_chunked(mut data: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    while !data.is_empty() {
        let pos = data.windows(2).position(|w| w == b"\r\n")?;
        let size_str = std::str::from_utf8(&data[..pos]).ok()?.trim();
        let size_hex = size_str.split(';').next()?.trim();
        let size = usize::from_str_radix(size_hex, 16).ok()?;
        data = &data[pos + 2..];
        if size == 0 {
            break;
        }
        if data.len() < size + 2 {
            return None;
        }
        out.extend_from_slice(&data[..size]);
        data = &data[size + 2..];
    }
    Some(out)
}

pub fn is_control_plane_container(name: &str) -> bool {
    let low = name.trim().to_ascii_lowercase();
    CONTROL_PLANE_PREFIXES.iter().any(|p| {
        low == *p || low.starts_with(&format!("{p}-")) || low.starts_with(&format!("{p}_"))
    })
}

pub fn select_settings_dir_from_mounts(mounts: &Value) -> Option<PathBuf> {
    let list = mounts.as_array()?;
    // 1) 精确命中 /server/settings
    for m in list {
        let dest = m
            .get("Destination")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim_end_matches('/');
        let src = m.get("Source").and_then(Value::as_str).unwrap_or("");
        if dest == "/server/settings" && !src.is_empty() {
            return Some(PathBuf::from(src));
        }
    }
    // 2) 任意以 /settings 结尾
    for m in list {
        let dest = m
            .get("Destination")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim_end_matches('/')
            .to_ascii_lowercase();
        let src = m.get("Source").and_then(Value::as_str).unwrap_or("");
        if dest.ends_with("/settings") && !src.is_empty() {
            return Some(PathBuf::from(src));
        }
    }
    // 3) 按标记文件探测
    for m in list {
        let src = m.get("Source").and_then(Value::as_str).unwrap_or("");
        if src.is_empty() {
            continue;
        }
        let p = Path::new(src);
        if !p.is_dir() {
            continue;
        }
        if SETTINGS_MARKER_FILES.iter().any(|f| p.join(f).is_file()) {
            return Some(p.to_path_buf());
        }
        let sub = p.join("settings");
        if sub.is_dir() && SETTINGS_MARKER_FILES.iter().any(|f| sub.join(f).is_file()) {
            return Some(sub);
        }
    }
    None
}

static SHELL_TOKEN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#""([^"]*)"|'([^']*)'|(\S+)"#).expect("valid token regex"));

fn split_shell_tokens(cmd: &str) -> Vec<String> {
    SHELL_TOKEN_RE
        .captures_iter(cmd)
        .filter_map(|c| {
            c.get(1)
                .or(c.get(2))
                .or(c.get(3))
                .map(|m| m.as_str().to_string())
        })
        .collect()
}

fn extract_rcon_from_tokens(tokens: &[String]) -> (Option<u16>, Option<String>) {
    let mut port: Option<u16> = None;
    let mut pass: Option<String> = None;
    let mut i = 0;
    while i < tokens.len() {
        let tok = tokens[i].trim();
        let low = tok.to_ascii_lowercase();
        if (low == "sh" || low == "/bin/sh" || low == "bash" || low == "/bin/bash")
            && i + 2 < tokens.len()
            && tokens[i + 1] == "-c"
        {
            let nested = split_shell_tokens(&tokens[i + 2]);
            let (np, nw) = extract_rcon_from_tokens(&nested);
            if np.is_some() {
                port = np;
            }
            if nw.is_some() {
                pass = nw;
            }
            i += 3;
            continue;
        }
        if let Some((raw_k, raw_v)) = tok.split_once('=') {
            let k = raw_k.trim_start_matches('-').to_ascii_lowercase();
            let v = raw_v.trim().trim_matches('"').trim_matches('\'');
            if matches!(k.as_str(), "rcon_port" | "rcon-port" | "rconport")
                && let Ok(p) = v.parse::<u16>()
            {
                port = Some(p);
            } else if matches!(
                k.as_str(),
                "rcon_password" | "rcon-password" | "rcon_pass" | "rcon-pass"
            ) && !v.is_empty()
            {
                pass = Some(v.to_string());
            }
        } else {
            let k = low.trim_start_matches('-');
            if matches!(k, "rcon_port" | "rcon-port" | "rconport")
                && let Some(next) = tokens.get(i + 1)
                && let Ok(p) = next.trim().parse::<u16>()
            {
                port = Some(p);
                i += 2;
                continue;
            }
            if matches!(
                k,
                "rcon_password" | "rcon-password" | "rcon_pass" | "rcon-pass"
            ) && let Some(next) = tokens.get(i + 1)
                && !next.is_empty()
            {
                pass = Some(next.clone());
                i += 2;
                continue;
            }
        }
        i += 1;
    }
    (port, pass)
}

fn extract_rcon_from_env(env_list: &[String]) -> (Option<u16>, Option<String>) {
    let mut port: Option<u16> = None;
    let mut pass: Option<String> = None;
    for entry in env_list {
        let Some((k, v)) = entry.split_once('=') else {
            continue;
        };
        let key = k.trim().to_ascii_uppercase();
        let val = v.trim();
        if matches!(key.as_str(), "RCON_PORT" | "WARNO_RCON_PORT")
            && let Ok(p) = val.parse::<u16>()
        {
            port = Some(p);
        } else if matches!(
            key.as_str(),
            "RCON_PASSWORD" | "WARNO_RCON_PASSWORD" | "RCON_PASS" | "WARNO_RCON_PASS"
        ) && !val.is_empty()
        {
            pass = Some(val.to_string());
        } else if matches!(
            key.as_str(),
            "GAME_PARAMS" | "SERVER_ARGS" | "EXTRA_ARGS" | "WARNO_ARGS" | "START_ARGS" | "CMD_ARGS"
        ) || val.to_ascii_lowercase().contains("rcon_port")
            || val.to_ascii_lowercase().contains("rcon_password")
        {
            let (np, nw) = extract_rcon_from_tokens(&split_shell_tokens(val));
            if np.is_some() {
                port = np;
            }
            if nw.is_some() {
                pass = nw;
            }
        }
    }
    (port, pass)
}

fn resolve_rcon_endpoint(info: &Value, container_port: u16) -> (String, u16) {
    let net_mode = info
        .get("HostConfig")
        .and_then(|h| h.get("NetworkMode"))
        .and_then(Value::as_str)
        .unwrap_or("bridge")
        .trim()
        .to_ascii_lowercase();
    if net_mode == "host" {
        return ("127.0.0.1".to_string(), container_port);
    }

    let net_settings = info.get("NetworkSettings");
    if let Some(ports) = net_settings
        .and_then(|n| n.get("Ports"))
        .and_then(Value::as_object)
    {
        let key = format!("{container_port}/tcp");
        if let Some(bindings) = ports
            .get(&key)
            .or_else(|| ports.get(&container_port.to_string()))
            .and_then(Value::as_array)
            && let Some(first) = bindings.first()
        {
            let hip = first
                .get("HostIp")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let hport = first
                .get("HostPort")
                .and_then(Value::as_str)
                .and_then(|s| s.parse::<u16>().ok())
                .unwrap_or(container_port);
            let host = if hip.is_empty() || hip == "0.0.0.0" || hip == "::" || hip == "[::]" {
                "127.0.0.1".to_string()
            } else {
                hip.to_string()
            };
            return (host, hport);
        }
    }

    if let Some(ip) = net_settings
        .and_then(|n| n.get("IPAddress"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        return (ip.to_string(), container_port);
    }
    if let Some(nets) = net_settings
        .and_then(|n| n.get("Networks"))
        .and_then(Value::as_object)
    {
        for net in nets.values() {
            if let Some(ip) = net
                .get("IPAddress")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                return (ip.to_string(), container_port);
            }
        }
    }
    ("127.0.0.1".to_string(), container_port)
}

pub fn parse_rcon_from_inspect(info: &Value) -> Option<RconEndpoint> {
    let mut port: Option<u16> = None;
    let mut pass: Option<String> = None;
    let cfg = info.get("Config");

    if let Some(env_arr) = cfg.and_then(|c| c.get("Env")).and_then(Value::as_array) {
        let env_list: Vec<String> = env_arr
            .iter()
            .filter_map(Value::as_str)
            .map(ToString::to_string)
            .collect();
        let (ep, ew) = extract_rcon_from_env(&env_list);
        if ep.is_some() {
            port = ep;
        }
        if ew.is_some() {
            pass = ew;
        }
    }

    for field in [
        cfg.and_then(|c| c.get("Entrypoint")),
        info.get("Args"),
        cfg.and_then(|c| c.get("Cmd")),
    ] {
        if let Some(arr) = field.and_then(Value::as_array) {
            let tokens: Vec<String> = arr
                .iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect();
            let (tp, tw) = extract_rcon_from_tokens(&tokens);
            if tp.is_some() {
                port = tp;
            }
            if tw.is_some() {
                pass = tw;
            }
        }
    }

    let cport = port?;
    let password = pass?;
    let (host, hport) = resolve_rcon_endpoint(info, cport);
    Some(RconEndpoint {
        host,
        port: hport,
        password,
    })
}

/// 解析 Docker json-file 日志单行：`{"log": "...", "time": "..."}`。
pub fn decode_docker_log_line(raw: &str) -> (String, Option<String>) {
    if let Ok(v) = serde_json::from_str::<Value>(raw)
        && let Some(log) = v.get("log").and_then(Value::as_str)
    {
        let ts = v
            .get("time")
            .and_then(Value::as_str)
            .map(ToString::to_string);
        return (log.trim_end_matches(['\r', '\n']).to_string(), ts);
    }
    (raw.trim_end_matches(['\r', '\n']).to_string(), None)
}

/// 零子进程读取 Docker `json.log` 末尾最后一条日志的时间戳（Unix 秒），
/// 最多仅读取末尾 64KB；若末尾不含可解析时间戳，则兜底返回文件 `mtime`。
pub fn read_json_log_last_timestamp(path: &Path) -> Option<f64> {
    let meta = fs::metadata(path).ok()?;
    let len = meta.len();
    if len > 0
        && let Ok(mut f) = File::open(path)
    {
        let start = len.saturating_sub(65536);
        if f.seek(SeekFrom::Start(start)).is_ok() {
            let mut raw = Vec::new();
            if f.read_to_end(&mut raw).is_ok() {
                let text = String::from_utf8_lossy(&raw);
                for line in text.lines().rev() {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let (_, ts) = decode_docker_log_line(trimmed);
                    if let Some(ep) = iso_to_epoch(ts.as_deref()) {
                        return Some(ep);
                    }
                    if let Some(first_tok) = trimmed.split_whitespace().next()
                        && let Some(ep) = iso_to_epoch(Some(first_tok))
                    {
                        return Some(ep);
                    }
                }
            }
        }
    }
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs_f64())
}

/// 读取 Docker json-file 的尾部 `tail` 行（大文件二分定位 `StartedAt - 5s` 或尾部倒扫）。
pub fn read_json_log_backfill(
    path: &Path,
    started_at: Option<&str>,
    tail: usize,
) -> Option<Vec<(String, Option<String>)>> {
    let meta = fs::metadata(path).ok()?;
    let size = meta.len();
    let mut f = File::open(path).ok()?;

    let mut start_off = 0u64;
    if let Some(sa) = started_at
        && let Some(target_ep) = iso_to_epoch(Some(sa)).map(|t| t - 5.0)
        && size > 512 * 1024
    {
        let mut lo = 0u64;
        let mut hi = size;
        while hi - lo > 64 * 1024 {
            let mid = lo + (hi - lo) / 2;
            if f.seek(SeekFrom::Start(mid)).is_err() {
                break;
            }
            let mut rdr = BufReader::new(&mut f);
            let mut sink = String::new();
            let _ = rdr.read_line(&mut sink);
            let mut line = String::new();
            if rdr.read_line(&mut line).ok().unwrap_or(0) == 0 {
                hi = mid;
                continue;
            }
            let (_, ts) = decode_docker_log_line(&line);
            if iso_to_epoch(ts.as_deref()).unwrap_or(0.0) < target_ep {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        start_off = lo;
    } else if size > 4 * 1024 * 1024 {
        start_off = size.saturating_sub(4 * 1024 * 1024);
    }

    f.seek(SeekFrom::Start(start_off)).ok()?;
    let mut buf = String::new();
    f.read_to_string(&mut buf).ok()?;
    let mut lines: Vec<(String, Option<String>)> = buf
        .lines()
        .skip(usize::from(start_off > 0))
        .map(decode_docker_log_line)
        .collect();
    if lines.len() > tail {
        let drop_n = lines.len() - tail;
        lines.drain(0..drop_n);
    }
    Some(lines)
}

pub fn read_log_tail_incremental(
    path: &Path,
    offset: &mut u64,
    last_id: &mut Option<u64>,
) -> Option<(LogLineBatch, bool)> {
    let meta = fs::metadata(path).ok()?;
    let cur_len = meta.len();
    #[cfg(unix)]
    let cur_id = {
        use std::os::unix::fs::MetadataExt;
        Some(meta.ino())
    };
    #[cfg(not(unix))]
    let cur_id = Some(meta.len());

    let rotated = {
        let shrunk = last_id.is_some() && cur_len < *offset;
        #[cfg(unix)]
        {
            shrunk || (last_id.is_some() && *last_id != cur_id)
        }
        #[cfg(not(unix))]
        {
            shrunk
        }
    };
    if rotated {
        *offset = 0;
        *last_id = cur_id;
        return Some((Vec::new(), true));
    }
    *last_id = cur_id;
    if cur_len == *offset {
        return Some((Vec::new(), false));
    }
    let mut f = File::open(path).ok()?;
    f.seek(SeekFrom::Start(*offset)).ok()?;
    let mut chunk = String::new();
    let n = f.read_to_string(&mut chunk).ok()?;
    if n == 0 {
        return Some((Vec::new(), false));
    }
    // 仅消费完整的行，避免半行截断
    let Some(last_nl) = chunk.rfind('\n') else {
        return Some((Vec::new(), false));
    };
    let consumed = &chunk[..=last_nl];
    *offset += consumed.len() as u64;
    let lines = consumed.lines().map(decode_docker_log_line).collect();
    Some((lines, false))
}

/// 仅供 `probe` / `watchdog` 复用：读取指定容器当前已记录的端口列表。
pub fn exposed_host_ports(info: &Value) -> Vec<u16> {
    let mut out = Vec::new();
    if let Some(ports) = info
        .get("NetworkSettings")
        .and_then(|n| n.get("Ports"))
        .and_then(Value::as_object)
    {
        for bindings in ports.values().filter_map(Value::as_array) {
            for b in bindings {
                if let Some(hp) = b
                    .get("HostPort")
                    .and_then(Value::as_str)
                    .and_then(|s| s.parse::<u16>().ok())
                    && !out.contains(&hp)
                {
                    out.push(hp);
                }
            }
        }
    }
    out.sort_unstable();
    out
}

#[allow(dead_code)]
pub fn mounts_to_index_map(_: &IndexMap<String, String>) {}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn excludes_control_plane_containers() {
        assert!(is_control_plane_container("warno-web"));
        assert!(is_control_plane_container("warno-agent-vps1"));
        assert!(is_control_plane_container("warno-watchdog"));
        assert!(is_control_plane_container("cloudflared"));
        assert!(!is_control_plane_container("warno-server1"));
    }

    #[test]
    fn parses_rcon_from_cmd_env_and_bridge() {
        let info = json!({
            "Config": {
                "Env": ["RCON_PORT=27725", "RCON_PASSWORD=envpass"],
                "Cmd": ["sh", "-c", "./warno -rcon_port=27726 --rcon_password \"cmd=pass\""]
            },
            "HostConfig": { "NetworkMode": "bridge" },
            "NetworkSettings": {
                "Ports": {
                    "27726/tcp": [{ "HostIp": "0.0.0.0", "HostPort": "27726" }]
                }
            }
        });
        let ep = parse_rcon_from_inspect(&info).unwrap();
        assert_eq!(ep.host, "127.0.0.1");
        assert_eq!(ep.port, 27726);
        assert_eq!(ep.password, "cmd=pass");
    }

    #[test]
    fn selects_settings_dir_from_mounts() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("variables.ini"), "ServerName = Test\n").unwrap();
        let mounts = json!([
            { "Destination": "/other", "Source": dir.path().to_string_lossy() }
        ]);
        assert_eq!(
            select_settings_dir_from_mounts(&mounts),
            Some(dir.path().to_path_buf())
        );
    }

    #[test]
    fn reads_last_timestamp_from_json_log_and_falls_back_to_mtime() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("room-json.log");
        let content = concat!(
            "{\"log\":\"older\\n\",\"stream\":\"stdout\",\"time\":\"2026-12-25T08:00:00Z\"}\n",
            "{\"log\":\"newer\\n\",\"stream\":\"stdout\",\"time\":\"2026-12-25T09:30:15Z\"}\n",
            "\n"
        );
        fs::write(&p, content).unwrap();
        let ep = read_json_log_last_timestamp(&p).unwrap();
        let expected = iso_to_epoch(Some("2026-12-25T09:30:15Z")).unwrap();
        assert!((ep - expected).abs() < 0.01);

        // 大于 64KB 的日志文件，仍只扫尾部并拿到最后一条时间戳
        let big = dir.path().join("big-json.log");
        let mut big_buf = String::with_capacity(80 * 1024);
        for _ in 0..900 {
            big_buf.push_str(
                "{\"log\":\"padding line padding line padding line padding line\\n\",\"stream\":\"stdout\",\"time\":\"2026-12-25T07:00:00Z\"}\n",
            );
        }
        big_buf.push_str(
            "{\"log\":\"tail\\n\",\"stream\":\"stdout\",\"time\":\"2026-12-25T10:00:00Z\"}\n",
        );
        fs::write(&big, big_buf).unwrap();
        let big_ep = read_json_log_last_timestamp(&big).unwrap();
        let big_expected = iso_to_epoch(Some("2026-12-25T10:00:00Z")).unwrap();
        assert!((big_ep - big_expected).abs() < 0.01);

        // 纯文本无时间戳兜底文件 mtime
        let plain = dir.path().join("plain.log");
        fs::write(&plain, "no timestamp here\n").unwrap();
        let now = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs_f64();
        let fallback_ep = read_json_log_last_timestamp(&plain).unwrap();
        assert!((now - fallback_ep).abs() < 15.0);
    }
}
