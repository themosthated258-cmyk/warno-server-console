//! HTTP/HTTPS 服务端（26 路由、每连接独立 10s TLS 握手防半开扫描、鉴权、内存与自检守护）。

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::State as AxumState;
use axum::http::{HeaderMap, HeaderValue, Method, Request, Response, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::any;
use http_body_util::{BodyExt, LengthLimitError, Limited};
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::conn::auto::Builder as HyperBuilder;
use indexmap::IndexMap;
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex as StdMutex};
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;
use tokio::net::TcpListener;
use tokio::sync::{Mutex, Notify, watch};
use tokio_rustls::TlsAcceptor;
use tower::ServiceExt;
use warno_core::crypto::{
    cert_der_sha256_fingerprint, generate_self_signed_cert, pem_cert_to_der, redact_detail,
};
use warno_core::deck::{guard_filter, parse_deck};
use warno_core::eugen::{MAX_RCON_LEN, READONLY_RCON_HEADS};
use warno_core::ini::{VALID_ROOM_RE, delete_backup, list_backups_with_diff, restore_backup};
use warno_core::rcon::RconClient;
use warno_core::sync_util::{
    DEFAULT_BLOCKING_EXEC_TIMEOUT, HEAVY_BLOCKING_EXEC_TIMEOUT, lock_unpoisoned,
    run_blocking_bounded,
};

use crate::docker::{DockerClient, read_json_log_backfill, read_log_tail_incremental};
use crate::ops::{
    AuditLogger, MetaStore, apply_guard_cfg, apply_maps_ini_to_state, apply_settings_ini_to_state,
    load_empty_restart_cfg, load_guard_cfg, now_unix_secs, op_admins_dir, op_ban_dir,
    op_ban_sync_dirs, op_bans_dir, op_get_variables_dir, op_maps_dir, op_set_variables_dir,
    op_unban_dir, save_empty_restart_cfg, save_guard_cfg, should_empty_restart,
    validate_guard_entry, validate_ids,
};
use crate::parser::{AlliancePushJob, GuardPushJob, parse_line};
use crate::state::{
    AGENT_BUILD, AGENT_VERSION, DeckPin, PinMode, RoomState, SharedStates, now_epoch_f64,
    now_epoch_rounded,
};
use crate::telemetry::{TelemetrySnapshot, snapshot_to_json, spawn_telemetry_loop};

pub const HTTP_IDLE_TIMEOUT_S: u64 = 90;
pub const TLS_HANDSHAKE_TIMEOUT_S: u64 = 10;
pub const MAX_POST_BODY_BYTES: usize = 2 * 1024 * 1024;
pub const GRACEFUL_SHUTDOWN_TIMEOUT_S: u64 = 10;
/// POST 请求体整体读取超时（秒），防止慢速请求体长期占用连接任务。
pub const BODY_READ_TIMEOUT_S: u64 = 15;
pub const CONTAINER_CHECK_INTERVAL_S: u64 = 120;
pub const RCON_POLL_INTERVAL_S: u64 = 60;
pub const RCON_ACTIVE_INTERVAL_S: u64 = 15;
pub const RCON_ROSTER_DEBOUNCE_S: u64 = 2;
pub const MAX_LONG_POLL_WAIT_S: u64 = 15;
pub const MEM_GC_LIMIT_MB: f64 = 120.0;

pub static AGENT_INSTANCE_ID: LazyLock<String> = LazyLock::new(|| {
    use rand::RngCore;
    let mut buf = [0u8; 8];
    rand::rngs::OsRng.fill_bytes(&mut buf);
    hex::encode(buf)
});
pub static AGENT_STARTED_AT: LazyLock<i64> =
    LazyLock::new(warno_core::time_util::utc_now_timestamp);

#[derive(Clone)]
pub struct AppCtx {
    pub states: SharedStates,
    pub token: String,
    pub allow_write: bool,
    pub docker: DockerClient,
    pub meta: MetaStore,
    pub audit: AuditLogger,
    pub guard_cfg_path: PathBuf,
    pub empty_restart_path: PathBuf,
    pub empty_restart_enabled: Arc<StdMutex<bool>>,
    pub selfprobe_ok: Arc<StdMutex<bool>>,
    pub selfprobe_fails: Arc<StdMutex<u64>>,
    pub telemetry: Arc<StdMutex<TelemetrySnapshot>>,
    pub rev_tx: Arc<watch::Sender<u64>>,
    pub log_wakes: Arc<StdMutex<HashMap<String, Arc<tokio::sync::Notify>>>>,
    pub last_upgrade_trigger: Arc<StdMutex<Option<Instant>>>,
    pub upgrade_log_path: Option<PathBuf>,
    pub inotify_active: Arc<AtomicUsize>,
    /// POST 请求体整体读取超时（默认 `BODY_READ_TIMEOUT_S`；回归测试可注入更短值）。
    pub body_read_timeout: Duration,
}

impl AppCtx {
    pub fn new(
        states: SharedStates,
        token: String,
        allow_write: bool,
        meta_dir: PathBuf,
        audit: AuditLogger,
    ) -> Self {
        let guard_cfg_path = meta_dir.join("deck_guard.json");
        let empty_restart_path = meta_dir.join("empty_restart.json");
        let empty_enabled = load_empty_restart_cfg(&empty_restart_path);
        let (rev_tx, _rev_rx) = watch::channel(1u64);
        Self {
            states,
            token,
            allow_write,
            docker: DockerClient::new(),
            meta: MetaStore::load(meta_dir),
            audit,
            guard_cfg_path,
            empty_restart_path,
            empty_restart_enabled: Arc::new(StdMutex::new(empty_enabled)),
            selfprobe_ok: Arc::new(StdMutex::new(true)),
            selfprobe_fails: Arc::new(StdMutex::new(0)),
            telemetry: Arc::new(StdMutex::new(TelemetrySnapshot::default())),
            rev_tx: Arc::new(rev_tx),
            log_wakes: Arc::new(StdMutex::new(HashMap::new())),
            last_upgrade_trigger: Arc::new(StdMutex::new(None)),
            upgrade_log_path: None,
            inotify_active: Arc::new(AtomicUsize::new(0)),
            body_read_timeout: Duration::from_secs(BODY_READ_TIMEOUT_S),
        }
    }

    pub fn room_log_wake(&self, room: &str) -> Arc<tokio::sync::Notify> {
        let mut g = lock_unpoisoned(&self.log_wakes);
        g.entry(room.to_string())
            .or_insert_with(|| Arc::new(tokio::sync::Notify::new()))
            .clone()
    }

    pub fn wake_room_log(&self, room: &str) {
        if let Some(n) = lock_unpoisoned(&self.log_wakes).get(room).cloned() {
            n.notify_one();
        }
    }

    pub fn current_rev(&self) -> u64 {
        *self.rev_tx.borrow()
    }

    pub fn bump_rev(&self) -> u64 {
        let mut next = 0u64;
        self.rev_tx.send_modify(|v| {
            *v = v.saturating_add(1);
            next = *v;
        });
        next
    }

    fn auth_ok(&self, headers: &HeaderMap) -> bool {
        if self.token.is_empty() {
            return true;
        }
        let Some(provided) = headers.get("x-agent-token").and_then(|v| v.to_str().ok()) else {
            return false;
        };
        let a = provided.as_bytes();
        let b = self.token.as_bytes();
        if a.len() != b.len() {
            return false;
        }
        bool::from(a.ct_eq(b))
    }
}

fn json_resp(status: u16, body: Value) -> Response<Body> {
    let bytes = serde_json::to_vec(&body).unwrap_or_else(|_| b"{}".to_vec());
    let mut resp = Response::new(Body::from(bytes));
    *resp.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let h = resp.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(
        header::SERVER,
        HeaderValue::from_str(&format!("WarnoAgent/{AGENT_VERSION}"))
            .unwrap_or_else(|_| HeaderValue::from_static("WarnoAgent")),
    );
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

fn is_truthy_full(v: Option<&String>) -> bool {
    match v.map(|s| s.trim().to_ascii_lowercase()) {
        None => false,
        Some(s) => !matches!(s.as_str(), "" | "0" | "false" | "no"),
    }
}

fn read_vm_rss_mb() -> f64 {
    #[cfg(target_os = "linux")]
    {
        if let Ok(text) = fs::read_to_string("/proc/self/status") {
            for line in text.lines() {
                if let Some(rest) = line.strip_prefix("VmRSS:")
                    && let Some(kb_str) = rest.split_whitespace().next()
                    && let Ok(kb) = kb_str.parse::<f64>()
                {
                    return (kb / 1024.0 * 10.0).round() / 10.0;
                }
            }
        }
        -1.0
    }
    #[cfg(not(target_os = "linux"))]
    {
        -1.0
    }
}

pub fn agent_upgrade_capable() -> bool {
    if std::env::var("WARNO_UPGRADE_TRIGGER_CMD")
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false)
    {
        return true;
    }
    Path::new("/etc/systemd/system/warno-upgrade.service").is_file()
        && Path::new("/usr/local/sbin/warno-install.sh").is_file()
}

pub fn agent_force_upgrade_capable() -> bool {
    if std::env::var("WARNO_UPGRADE_TRIGGER_CMD")
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false)
    {
        return true;
    }
    Path::new("/etc/systemd/system/warno-upgrade-force.service").is_file()
        && Path::new("/usr/local/sbin/warno-install.sh").is_file()
}

const UPGRADE_LOG_TAIL_BYTES: u64 = 128 * 1024;

fn read_upgrade_log(override_path: Option<&Path>, max_lines: usize) -> Value {
    let max_lines = max_lines.clamp(20, 200);
    let owned_path = match override_path {
        Some(p) => p.to_path_buf(),
        None => PathBuf::from(
            std::env::var("WARNO_UPGRADE_LOG_FILE")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "/var/log/warno-upgrade.log".to_string()),
        ),
    };
    let p = owned_path.as_path();
    if !p.is_file() {
        return json!({
            "ok": true,
            "exists": false,
            "updated_at": Value::Null,
            "byte_len": 0,
            "lines": [],
            "text": "尚无升级日志记录"
        });
    }
    let byte_len = fs::metadata(p).map(|m| m.len()).unwrap_or(0);
    let updated_at = fs::metadata(p)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(warno_core::time_util::utc_from_system_time_rfc3339);
    let mut bytes = Vec::new();
    if let Ok(mut f) = fs::File::open(p) {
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
    json!({
        "ok": true,
        "exists": true,
        "updated_at": updated_at,
        "byte_len": byte_len,
        "lines": lines,
        "text": text,
    })
}

async fn spawn_agent_upgrade_unit(force: bool) -> Result<(), String> {
    let cmd_override = std::env::var("WARNO_UPGRADE_TRIGGER_CMD")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let output = if let Some(cmd) = cmd_override {
        tokio::time::timeout(
            Duration::from_secs(10),
            tokio::process::Command::new("sh")
                .args(["-c", &cmd])
                .output(),
        )
        .await
        .map_err(|_| "执行升级触发命令超时（>10秒）".to_string())?
        .map_err(|e| format!("执行升级触发命令失败: {e}"))?
    } else {
        let unit = if force {
            "warno-upgrade-force.service"
        } else {
            "warno-upgrade.service"
        };
        tokio::time::timeout(
            Duration::from_secs(10),
            tokio::process::Command::new("systemctl")
                .args(["start", "--no-block", unit])
                .output(),
        )
        .await
        .map_err(|_| "执行 systemctl 超时（>10秒）".to_string())?
        .map_err(|e| format!("执行 systemctl 失败: {e}"))?
    };
    if output.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let detail = if !stderr.trim().is_empty() {
            stderr.trim().to_string()
        } else {
            stdout.trim().to_string()
        };
        Err(format!(
            "拉起升级服务失败（退出码 {:?}）：{}",
            output.status.code(),
            if detail.is_empty() {
                "无输出"
            } else {
                &detail
            }
        ))
    }
}

pub fn build_router(ctx: AppCtx) -> Router {
    Router::new()
        .route("/", any(dispatch))
        .route("/{*path}", any(dispatch))
        .with_state(ctx)
}

async fn dispatch(AxumState(ctx): AxumState<AppCtx>, req: Request<Body>) -> Response<Body> {
    let method = req.method().clone();
    let raw_path = req.uri().path().to_string();
    let path = {
        let trimmed = raw_path.trim_end_matches('/');
        if trimmed.is_empty() { "/" } else { trimmed }
    };
    let query = parse_query_map(req.uri().query());
    let headers = req.headers().clone();

    if method == Method::GET {
        // 仅 /health 免鉴权
        if path == "/health" {
            return handle_health(&ctx).await;
        }
        if !ctx.auth_ok(&headers) {
            return json_resp(401, json!({ "ok": false, "error": "token 无效" }));
        }
        return handle_get(&ctx, path, &query, &headers).await;
    }

    if method == Method::POST {
        // 先安全排空少量请求体，避免提前返回 401/403 时在 Windows keep-alive 下触发 RST (10053)
        let drain_small_body = |cl: Option<&HeaderValue>| -> bool {
            match cl
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.trim().parse::<usize>().ok())
            {
                Some(n) => n <= 64 * 1024,
                None => false,
            }
        };
        if !ctx.auth_ok(&headers) {
            if drain_small_body(headers.get(header::CONTENT_LENGTH)) {
                drain_before_413(req.into_body()).await;
            }
            return json_resp(401, json!({ "ok": false, "error": "token 无效" }));
        }
        if !ctx.allow_write {
            if drain_small_body(headers.get(header::CONTENT_LENGTH)) {
                drain_before_413(req.into_body()).await;
            }
            return json_resp(
                403,
                json!({
                    "ok": false,
                    "error": "写操作没开。需要采集器以 --allow-write 启动"
                }),
            );
        }
        // Content-Length 预检
        if let Some(cl_val) = headers.get(header::CONTENT_LENGTH)
            && let Ok(cl_str) = cl_val.to_str()
            && let Ok(cl) = cl_str.trim().parse::<i64>()
            && (cl < 0 || (cl as usize) > MAX_POST_BODY_BYTES)
        {
            // 先有限排空请求体（≤1MB、≤500ms），避免带着未读数据关闭连接触发 RST（Windows 10053），导致客户端收不到 413。
            drain_before_413(req.into_body()).await;
            return json_resp(413, json!({ "ok": false, "error": "请求体超过 2MB 上限" }));
        }
        // 流式限量读取：不带 Content-Length 的 chunked 请求体超限时立即中止并回 413，不会无限缓冲。
        // 外层再包整体读超时：慢速 POST 在超时窗口内回 408 JSON，不长期占坑。
        let body_bytes: Bytes = match tokio::time::timeout(
            ctx.body_read_timeout,
            Limited::new(req.into_body(), MAX_POST_BODY_BYTES).collect(),
        )
        .await
        {
            Err(_) => {
                return json_resp(408, json!({ "ok": false, "error": "请求体读取超时" }));
            }
            Ok(Ok(collected)) => collected.to_bytes(),
            Ok(Err(e)) if e.is::<LengthLimitError>() => {
                return json_resp(413, json!({ "ok": false, "error": "请求体超过 2MB 上限" }));
            }
            Ok(Err(_)) => {
                return json_resp(400, json!({ "ok": false, "error": "读取请求体失败" }));
            }
        };
        if body_bytes.len() > MAX_POST_BODY_BYTES {
            return json_resp(413, json!({ "ok": false, "error": "请求体超过 2MB 上限" }));
        }
        let body: Value = if body_bytes.is_empty() {
            json!({})
        } else {
            match serde_json::from_slice::<Value>(&body_bytes) {
                Ok(v) if v.is_object() => v,
                _ => {
                    return json_resp(
                        400,
                        json!({ "ok": false, "error": "请求体必须是合法 JSON 对象" }),
                    );
                }
            }
        };
        let resp = handle_post(&ctx, path, &body).await;
        if resp.status().is_success() {
            ctx.bump_rev();
        }
        return resp;
    }

    json_resp(405, json!({ "ok": false, "error": "不支持的 HTTP 方法" }))
}

async fn handle_health(ctx: &AppCtx) -> Response<Body> {
    let rooms: Vec<(String, Arc<Mutex<RoomState>>)> = {
        let g = ctx.states.read().await;
        g.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
    };
    let mut containers = serde_json::Map::new();
    let mut total_mismatches = 0u64;
    let mut active_pins = 0usize;
    let mut pin_pushes = 0u64;
    let mut pin_retry_fails = 0u64;
    for (name, st_arc) in rooms {
        let st = st_arc.lock().await;
        total_mismatches += st.roster_mismatches;
        active_pins += st.deck_pins.len();
        pin_pushes += st.guard_stats.pin_push;
        pin_retry_fails += st.guard_stats.pin_retry_fail;
        let uptime_s = (now_epoch_f64() - st.started_at).max(0.0).round() as u64;
        containers.insert(
            name,
            json!({
                "lines": st.line_count,
                "log_ok": st.log_ok,
                "uptime_s": uptime_s,
                "active_pins": st.deck_pins.len(),
            }),
        );
    }
    let docker_ver = ctx.docker.version().await;
    let sp_ok = *lock_unpoisoned(&ctx.selfprobe_ok);
    let sp_fails = *lock_unpoisoned(&ctx.selfprobe_fails);
    let alerts_count = ctx.telemetry.lock().map(|t| t.alerts.len()).unwrap_or(0);
    let inotify_active =
        cfg!(target_os = "linux") && ctx.inotify_active.load(Ordering::Relaxed) > 0;
    let log_watch_mode = if inotify_active { "inotify" } else { "poll" };
    json_resp(
        200,
        json!({
            "ok": true,
            "agent": AGENT_VERSION,
            "build": AGENT_BUILD,
            "docker": docker_ver,
            "rss_mb": read_vm_rss_mb(),
            "selfprobe_ok": sp_ok,
            "selfprobe_fails": sp_fails,
            "roster_mismatches": total_mismatches,
            "telemetry_alerts": alerts_count,
            "log_watch_mode": log_watch_mode,
            "inotify_active": inotify_active,
            "active_pins": active_pins,
            "pin_pushes": pin_pushes,
            "pin_retry_fails": pin_retry_fails,
            "upgrade_capable": agent_upgrade_capable(),
            "force_upgrade_capable": agent_force_upgrade_capable(),
            "instance_id": AGENT_INSTANCE_ID.as_str(),
            "started_at": *AGENT_STARTED_AT,
            "containers": containers,
        }),
    )
}

async fn first_or_selected_room(
    ctx: &AppCtx,
    requested: Option<&String>,
) -> Result<(String, Arc<Mutex<RoomState>>), Response<Body>> {
    let g = ctx.states.read().await;
    if let Some(name) = requested.filter(|s| !s.is_empty()) {
        if let Some(st) = g.get(name) {
            return Ok((name.clone(), st.clone()));
        }
        return Err(json_resp(
            404,
            json!({ "ok": false, "error": format!("未知容器 {name}") }),
        ));
    }
    if let Some((name, st)) = g.first() {
        return Ok((name.clone(), st.clone()));
    }
    Err(json_resp(
        404,
        json!({ "ok": false, "error": "没有托管容器" }),
    ))
}

fn parse_if_none_match_rev(headers: &HeaderMap, query: &HashMap<String, String>) -> Option<u64> {
    if let Some(q) = query
        .get("since_rev")
        .and_then(|s| s.trim().parse::<u64>().ok())
    {
        return Some(q);
    }
    let raw = headers.get(header::IF_NONE_MATCH)?.to_str().ok()?.trim();
    let stripped = raw.trim_start_matches("W/").trim_matches('"').trim();
    stripped.parse::<u64>().ok()
}

async fn handle_get(
    ctx: &AppCtx,
    path: &str,
    query: &HashMap<String, String>,
    headers: &HeaderMap,
) -> Response<Body> {
    match path {
        "/servers" => {
            let names: Vec<String> = ctx.states.read().await.keys().cloned().collect();
            json_resp(200, json!({ "ok": true, "containers": names }))
        }
        "/telemetry" => {
            let snap = ctx.telemetry.lock().map(|t| t.clone()).unwrap_or_default();
            json_resp(200, snapshot_to_json(&snap))
        }
        "/state" => {
            let full = is_truthy_full(query.get("full"));
            if let Some(name) = query.get("container").filter(|s| !s.is_empty()) {
                let st_opt = ctx.states.read().await.get(name).cloned();
                let Some(st_arc) = st_opt else {
                    return json_resp(
                        404,
                        json!({ "ok": false, "error": format!("未知容器 {name}") }),
                    );
                };
                let st = st_arc.lock().await;
                return json_resp(200, st.snapshot(full));
            }
            let rooms: Vec<(String, Arc<Mutex<RoomState>>)> = {
                let g = ctx.states.read().await;
                g.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
            };
            let mut containers = serde_json::Map::new();
            for (name, st_arc) in rooms {
                let st = st_arc.lock().await;
                containers.insert(name, st.summary());
            }
            json_resp(
                200,
                json!({
                    "ok": true,
                    "agent_version": AGENT_VERSION,
                    "build": AGENT_BUILD,
                    "containers": containers,
                }),
            )
        }
        "/states" => {
            let full = is_truthy_full(query.get("full"));
            let client_rev = parse_if_none_match_rev(headers, query);
            let wait_s = query
                .get("wait")
                .and_then(|s| s.trim().parse::<u64>().ok())
                .unwrap_or(0)
                .min(MAX_LONG_POLL_WAIT_S);

            let mut cur_rev = ctx.current_rev();
            if let Some(c_rev) = client_rev
                && c_rev == cur_rev
            {
                if wait_s > 0 {
                    let mut rx = ctx.rev_tx.subscribe();
                    // 标记当前值为已读，等待后续 bump_rev 瞬时唤醒
                    let _ = rx.borrow_and_update();
                    if *rx.borrow() == c_rev {
                        let _ =
                            tokio::time::timeout(Duration::from_secs(wait_s), rx.changed()).await;
                    }
                    cur_rev = *rx.borrow();
                }
                if cur_rev == c_rev {
                    let etag = format!("\"{cur_rev}\"");
                    return Response::builder()
                        .status(StatusCode::NOT_MODIFIED)
                        .header(header::ETAG, etag)
                        .header("X-Agent-Rev", cur_rev.to_string())
                        .header(header::CACHE_CONTROL, "no-store")
                        .body(Body::empty())
                        .unwrap_or_else(|_| StatusCode::NOT_MODIFIED.into_response());
                }
            }

            let rooms: Vec<(String, Arc<Mutex<RoomState>>)> = {
                let g = ctx.states.read().await;
                g.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
            };
            let mut containers = serde_json::Map::new();
            let mut guard_cfg = serde_json::Map::new();
            for (name, st_arc) in rooms {
                let st = st_arc.lock().await;
                containers.insert(name.clone(), st.snapshot(full));
                guard_cfg.insert(
                    name,
                    json!({ "enabled": st.guard.enabled, "banned": st.guard.banned }),
                );
            }
            let mut resp = json_resp(
                200,
                json!({
                    "ok": true,
                    "rev": cur_rev,
                    "agent_version": AGENT_VERSION,
                    "build": AGENT_BUILD,
                    "containers": containers,
                    "deckguard": { "ok": true, "config": guard_cfg },
                }),
            );
            if let Ok(hv) = HeaderValue::from_str(&format!("\"{cur_rev}\"")) {
                resp.headers_mut().insert(header::ETAG, hv);
            }
            if let Ok(hv) = HeaderValue::from_str(&cur_rev.to_string()) {
                resp.headers_mut().insert("X-Agent-Rev", hv);
            }
            resp
        }
        "/events" => {
            let since = query
                .get("since")
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);
            let filter_room = query.get("container").filter(|s| !s.is_empty());
            let rooms: Vec<(String, Arc<Mutex<RoomState>>)> = {
                let g = ctx.states.read().await;
                g.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
            };
            let mut events = Vec::new();
            let mut last_seq = 0u64;
            for (name, st_arc) in rooms {
                if let Some(target) = filter_room
                    && &name != target
                {
                    continue;
                }
                let st = st_arc.lock().await;
                last_seq = last_seq.max(st.event_seq);
                events.extend(st.events_since(since));
            }
            events.sort_by(|a, b| {
                let ta = a.get("at").and_then(Value::as_f64).unwrap_or(0.0);
                let tb = b.get("at").and_then(Value::as_f64).unwrap_or(0.0);
                ta.partial_cmp(&tb).unwrap_or(std::cmp::Ordering::Equal)
            });
            json_resp(
                200,
                json!({ "ok": true, "events": events, "last_seq": last_seq }),
            )
        }
        "/log" => {
            let limit = query
                .get("lines")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(200)
                .clamp(1, 2000);
            let (name, st_arc) = match first_or_selected_room(ctx, query.get("container")).await {
                Ok(v) => v,
                Err(r) => return r,
            };
            let st = st_arc.lock().await;
            let skip = st.raw_lines.len().saturating_sub(limit);
            let lines: Vec<_> = st.raw_lines.iter().skip(skip).cloned().collect();
            json_resp(
                200,
                json!({
                    "ok": true,
                    "container": name,
                    "count": lines.len(),
                    "lines": lines,
                }),
            )
        }
        "/debug" => {
            let (name, st_arc) = match first_or_selected_room(ctx, query.get("container")).await {
                Ok(v) => v,
                Err(r) => return r,
            };
            let docker_ver = ctx.docker.version().await;
            let st = st_arc.lock().await;
            let skip = st.raw_lines.len().saturating_sub(25);
            let tail: Vec<_> = st.raw_lines.iter().skip(skip).cloned().collect();
            json_resp(
                200,
                json!({
                    "ok": true,
                    "container": name,
                    "agent": AGENT_VERSION,
                    "build": AGENT_BUILD,
                    "docker": docker_ver,
                    "log_ok": st.log_ok,
                    "lines_parsed": st.line_count,
                    "backfill": json!({}),
                    "tail": tail,
                }),
            )
        }
        "/maps" => {
            let (name, st_arc) = match first_or_selected_room(ctx, query.get("container")).await {
                Ok(v) => v,
                Err(r) => return r,
            };
            let sdir = ctx.docker.settings_dir(&name).await;
            let mut st = st_arc.lock().await;
            let (source, err) = if let Some(ref d) = sdir {
                if apply_maps_ini_to_state(&mut st, d, false) {
                    (st.server.maps_file.clone(), String::new())
                } else {
                    ("log".to_string(), st.server.maps_ini_error.clone())
                }
            } else {
                ("log".to_string(), "找不到 settings 目录".to_string())
            };
            json_resp(
                200,
                json!({
                    "ok": true,
                    "container": name,
                    "agent": AGENT_VERSION,
                    "maps": st.server.rotation,
                    "source": source,
                    "maps_file": st.server.maps_file,
                    "maps_ini_ok": st.server.maps_ini_ok,
                    "error": err,
                }),
            )
        }
        "/variables" => {
            let (name, _) = match first_or_selected_room(ctx, query.get("container")).await {
                Ok(v) => v,
                Err(r) => return r,
            };
            let sdir = ctx.docker.settings_dir(&name).await;
            let var_res = run_blocking_bounded(
                "读取房间永久参数",
                DEFAULT_BLOCKING_EXEC_TIMEOUT,
                move || op_get_variables_dir(sdir.as_deref()),
            )
            .await
            .and_then(|r| r);
            match var_res {
                Ok(mut val) => {
                    val["container"] = json!(name);
                    val["agent"] = json!(AGENT_VERSION);
                    json_resp(200, val)
                }
                Err(e) => json_resp(500, json!({ "ok": false, "error": e, "container": name })),
            }
        }
        "/deckguard" => {
            let rooms: Vec<(String, Arc<Mutex<RoomState>>)> = {
                let g = ctx.states.read().await;
                g.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
            };
            let mut cfg = serde_json::Map::new();
            for (name, st_arc) in rooms {
                let st = st_arc.lock().await;
                cfg.insert(
                    name,
                    json!({ "enabled": st.guard.enabled, "banned": st.guard.banned }),
                );
            }
            json_resp(200, json!({ "ok": true, "config": cfg }))
        }
        "/deckpins" => {
            if let Some(name) = query.get("container").filter(|s| !s.is_empty()) {
                let Some(st_arc) = ctx.states.read().await.get(name.as_str()).cloned() else {
                    return json_resp(
                        404,
                        json!({ "ok": false, "error": format!("未知容器 {name}") }),
                    );
                };
                let pins = { st_arc.lock().await.deck_pins.clone() };
                return json_resp(200, json!({ "ok": true, "container": name, "pins": pins }));
            }
            let rooms: Vec<(String, Arc<Mutex<RoomState>>)> = {
                let g = ctx.states.read().await;
                g.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
            };
            let mut all = serde_json::Map::new();
            for (name, st_arc) in rooms {
                let pins = { st_arc.lock().await.deck_pins.clone() };
                all.insert(name, json!(pins));
            }
            json_resp(200, json!({ "ok": true, "pins": all }))
        }
        "/emptyrestart" => {
            let enabled = *lock_unpoisoned(&ctx.empty_restart_enabled);
            json_resp(
                200,
                json!({
                    "ok": true,
                    "enabled": enabled,
                    "path": ctx.empty_restart_path.to_string_lossy(),
                }),
            )
        }
        "/backups" => {
            let Some(name) = query.get("container").filter(|s| !s.is_empty()) else {
                return json_resp(400, json!({ "ok": false, "error": "缺少 container 参数" }));
            };
            if !VALID_ROOM_RE.is_match(name) || !ctx.states.read().await.contains_key(name.as_str())
            {
                return json_resp(
                    404,
                    json!({ "ok": false, "error": format!("未知容器 {name}") }),
                );
            }
            let Some(dir) = ctx.docker.settings_dir(name).await else {
                return json_resp(400, json!({ "ok": false, "error": "找不到 settings 目录" }));
            };
            let kind = query.get("kind").map(String::from);
            let dir_c = dir.clone();
            let bak_res = run_blocking_bounded(
                "读取配置备份列表",
                DEFAULT_BLOCKING_EXEC_TIMEOUT,
                move || list_backups_with_diff(&dir_c, kind.as_deref()).map_err(|e| e.to_string()),
            )
            .await
            .and_then(|r| r);
            match bak_res {
                Ok(mut val) => {
                    val["container"] = json!(name);
                    json_resp(200, val)
                }
                Err(e) => json_resp(500, json!({ "ok": false, "error": e, "container": name })),
            }
        }
        "/upgrade-log" => {
            let lines = query
                .get("lines")
                .and_then(|s| s.trim().parse::<usize>().ok())
                .unwrap_or(80)
                .clamp(20, 200);
            let log_override = ctx.upgrade_log_path.clone();
            let val = run_blocking_bounded(
                "读取节点升级日志",
                DEFAULT_BLOCKING_EXEC_TIMEOUT,
                move || read_upgrade_log(log_override.as_deref(), lines),
            )
            .await
            .unwrap_or_else(|e| json!({ "ok": false, "error": e }));
            json_resp(200, val)
        }
        "/" | "/index.html" => json_resp(
            200,
            json!({
                "ok": true,
                "agent": AGENT_VERSION,
                "note": "WARNO Rust agent is running; use warno-web UI to view rooms."
            }),
        ),
        "/api" => json_resp(
            200,
            json!({
                "ok": true,
                "agent": AGENT_VERSION,
                "build": AGENT_BUILD,
                "endpoints": [
                    "GET /health", "GET /servers", "GET /state", "GET /states",
                    "GET /events", "GET /log", "GET /debug", "GET /maps",
                    "GET /variables", "GET /deckguard", "GET /deckpins", "GET /emptyrestart",
                    "GET /backups", "GET /upgrade-log",
                    "POST /ban", "POST /unban", "POST /ban-sync", "POST /admins",
                    "POST /maps", "POST /vars (410)", "POST /variables", "POST /rcon",
                    "POST /bans", "POST /restart", "POST /audit", "POST /deckguard",
                    "POST /deckpin", "POST /emptyrestart", "POST /meta", "POST /backups/restore",
                    "POST /backups/delete", "POST /upgrade"
                ]
            }),
        ),
        _ => json_resp(404, json!({ "ok": false, "error": "未知接口" })),
    }
}

async fn check_rooms(ctx: &AppCtx, raw: Option<&Value>) -> Result<Vec<String>, String> {
    let Some(arr) = raw.and_then(Value::as_array) else {
        return Err("rooms 必须是非空数组".to_string());
    };
    if arr.is_empty() {
        return Err("rooms 必须是非空数组".to_string());
    }
    let g = ctx.states.read().await;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(name) = item.as_str() else {
            return Err("房间名必须是字符串".to_string());
        };
        if !VALID_ROOM_RE.is_match(name) {
            return Err(format!("房间名不合法: {name}"));
        }
        if !g.contains_key(name) {
            return Err(format!("未知房间: {name}"));
        }
        out.push(name.to_string());
    }
    Ok(out)
}

fn parse_string_array(val: Option<&Value>) -> Vec<String> {
    val.and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(ToString::to_string))
                .collect()
        })
        .unwrap_or_default()
}

async fn handle_post(ctx: &AppCtx, path: &str, body: &Value) -> Response<Body> {
    let who = "token";
    let actor = body
        .get("actor")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("system");
    match path {
        "/upgrade" => {
            let force = body.get("force").and_then(Value::as_bool).unwrap_or(false);
            let capable = if force {
                agent_force_upgrade_capable()
            } else {
                agent_upgrade_capable()
            };
            if !capable {
                return json_resp(
                    400,
                    json!({
                        "ok": false,
                        "error": if force {
                            "本节点尚未激活强制重装服务，请先在终端执行一次: sudo bash /usr/local/sbin/warno-install.sh upgrade"
                        } else {
                            "本节点尚未激活一键升级服务，请先在终端执行一次: sudo bash /usr/local/sbin/warno-install.sh upgrade"
                        }
                    }),
                );
            }
            let prev_trigger = {
                let mut guard = lock_unpoisoned(&ctx.last_upgrade_trigger);
                if let Some(last) = *guard
                    && last.elapsed().as_secs() < 60
                {
                    return json_resp(
                        409,
                        json!({
                            "ok": false,
                            "error": "本节点升级任务刚触发不久，请等待 60 秒后再试"
                        }),
                    );
                }
                let prev = *guard;
                *guard = Some(Instant::now());
                prev
            };
            ctx.audit.record(
                "upgrade",
                json!({
                    "from_version": AGENT_VERSION,
                    "force": force,
                    "mode": if force { "force_reinstall" } else { "upgrade" }
                }),
            );
            match spawn_agent_upgrade_unit(force).await {
                Ok(()) => json_resp(
                    202,
                    json!({
                        "ok": true,
                        "triggered": true,
                        "force": force,
                        "current_version": AGENT_VERSION,
                        "message": if force {
                            "已拉起独立强制重装服务，将重新拉取当前版本，约 10 秒内完成（绝不重启游戏容器）"
                        } else {
                            "已拉起独立升级服务，约 10 秒内完成（绝不重启游戏容器）"
                        }
                    }),
                ),
                Err(e) => {
                    if let Ok(mut guard) = ctx.last_upgrade_trigger.lock() {
                        *guard = prev_trigger;
                    }
                    json_resp(500, json!({ "ok": false, "error": e }))
                }
            }
        }
        // BUG-022：永久禁用 /vars
        "/vars" => json_resp(
            410,
            json!({
                "ok": false,
                "error": "安全红线(BUG-022)：已禁用写入 variables.ini，请改用 RCON setsvar"
            }),
        ),
        "/ban" => {
            let rooms = match check_rooms(ctx, body.get("rooms")).await {
                Ok(r) => r,
                Err(e) => return json_resp(400, json!({ "ok": false, "error": e })),
            };
            let ids_raw = parse_string_array(body.get("ids"));
            let ids = match validate_ids(&ids_raw) {
                Ok(i) => i,
                Err(e) => return json_resp(400, json!({ "ok": false, "error": e })),
            };
            let hours = body.get("hours").and_then(Value::as_f64).unwrap_or(-1.0);
            if !hours.is_finite() || hours <= 0.0 || hours > 1_000_000.0 {
                return json_resp(
                    400,
                    json!({ "ok": false, "error": "hours 必须在 (0, 1000000] 内" }),
                );
            }
            let now = now_unix_secs();
            let mut results = IndexMap::new();
            let mut end_ts = 0i64;
            for room in &rooms {
                let Some(dir) = ctx.docker.settings_dir(room).await else {
                    results.insert(room.clone(), "找不到 settings 目录".to_string());
                    continue;
                };
                match op_ban_dir(&dir, &ids, hours, now, actor) {
                    Ok(ts) => {
                        end_ts = ts;
                        results.insert(room.clone(), "ok".to_string());
                        if let Some(st_arc) = ctx.states.read().await.get(room).cloned() {
                            st_arc.lock().await.dirty = true;
                        }
                    }
                    Err(e) => {
                        results.insert(room.clone(), e);
                    }
                }
            }
            ctx.audit.record(
                "ban",
                json!({ "from": who, "rooms": rooms, "ids": ids, "hours": hours, "results": results }),
            );
            json_resp(
                200,
                json!({ "ok": true, "action": "ban", "end_timestamp": end_ts, "results": results }),
            )
        }
        "/unban" => {
            let rooms = match check_rooms(ctx, body.get("rooms")).await {
                Ok(r) => r,
                Err(e) => return json_resp(400, json!({ "ok": false, "error": e })),
            };
            let ids_raw = parse_string_array(body.get("ids"));
            let ids = match validate_ids(&ids_raw) {
                Ok(i) => i,
                Err(e) => return json_resp(400, json!({ "ok": false, "error": e })),
            };
            let mut results = IndexMap::new();
            for room in &rooms {
                let Some(dir) = ctx.docker.settings_dir(room).await else {
                    results.insert(room.clone(), "找不到 settings 目录".to_string());
                    continue;
                };
                let dir_c = dir.clone();
                let ids_c = ids.clone();
                let actor_c = actor.to_string();
                let unban_res = run_blocking_bounded(
                    "执行单房解封写入",
                    DEFAULT_BLOCKING_EXEC_TIMEOUT,
                    move || op_unban_dir(&dir_c, &ids_c, &actor_c),
                )
                .await
                .and_then(|r| r);
                match unban_res {
                    Ok(n) => {
                        results.insert(room.clone(), format!("ok（删了 {n} 条）"));
                        if let Some(st_arc) = ctx.states.read().await.get(room).cloned() {
                            st_arc.lock().await.dirty = true;
                        }
                    }
                    Err(e) => {
                        results.insert(room.clone(), e);
                    }
                }
            }
            ctx.audit.record(
                "unban",
                json!({ "from": who, "rooms": rooms, "ids": ids, "results": results }),
            );
            json_resp(
                200,
                json!({ "ok": true, "action": "unban", "results": results }),
            )
        }
        "/ban-sync" => {
            let rooms = match check_rooms(ctx, body.get("rooms")).await {
                Ok(r) => r,
                Err(e) => return json_resp(400, json!({ "ok": false, "error": e })),
            };
            let add_ids = parse_string_array(body.get("add_ids"));
            let remove_ids = parse_string_array(body.get("remove_ids"));
            let hours = body.get("hours").and_then(Value::as_f64).unwrap_or(24.0);
            let merge_all = body
                .get("merge_all")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let mut add_map = IndexMap::new();
            if let Some(obj) = body.get("add_map").and_then(Value::as_object) {
                for (k, v) in obj {
                    if let Some(ts) = v.as_i64() {
                        add_map.insert(k.clone(), ts);
                    }
                }
            }
            let mut room_dirs = IndexMap::new();
            for room in &rooms {
                room_dirs.insert(room.clone(), ctx.docker.settings_dir(room).await);
            }
            let add_ids_c = add_ids.clone();
            let remove_ids_c = remove_ids.clone();
            let add_map_c = add_map.clone();
            let actor_c = actor.to_string();
            let now_ts = now_unix_secs();
            let (res, dirty_rooms) = run_blocking_bounded(
                "跨房封禁同步落盘",
                HEAVY_BLOCKING_EXEC_TIMEOUT,
                move || {
                    op_ban_sync_dirs(
                        &room_dirs,
                        &add_ids_c,
                        &remove_ids_c,
                        hours,
                        merge_all,
                        &add_map_c,
                        now_ts,
                        &actor_c,
                    )
                },
            )
            .await
            .unwrap_or_else(|e| (json!({ "ok": false, "error": e }), Vec::new()));
            for room in dirty_rooms {
                if let Some(st_arc) = ctx.states.read().await.get(&room).cloned() {
                    st_arc.lock().await.dirty = true;
                }
            }
            ctx.audit.record(
                "ban_sync",
                json!({ "from": who, "rooms": rooms, "add_ids": add_ids, "remove_ids": remove_ids, "hours": hours, "merge_all": merge_all, "res": res }),
            );
            json_resp(200, res)
        }
        "/admins" => {
            let room = body.get("room").and_then(Value::as_str).unwrap_or("");
            if !ctx.states.read().await.contains_key(room) {
                return json_resp(400, json!({ "ok": false, "error": "room 未知" }));
            }
            let Some(entries_obj) = body.get("entries").and_then(Value::as_object) else {
                return json_resp(400, json!({ "ok": false, "error": "entries 必须是对象" }));
            };
            let mut entries = IndexMap::new();
            for (k, v) in entries_obj {
                entries.insert(k.clone(), v.as_str().unwrap_or("").to_string());
            }
            let Some(dir) = ctx.docker.settings_dir(room).await else {
                return json_resp(
                    400,
                    json!({ "ok": false, "action": "admins", "result": { "ok": false, "error": "找不到 settings 目录" } }),
                );
            };
            let dir_c = dir.clone();
            let entries_c = entries.clone();
            let actor_c = actor.to_string();
            let res = run_blocking_bounded(
                "写入管理员列表",
                DEFAULT_BLOCKING_EXEC_TIMEOUT,
                move || op_admins_dir(&dir_c, &entries_c, &actor_c),
            )
            .await
            .unwrap_or_else(|e| json!({ "ok": false, "error": e }));
            let ok = res.get("ok").and_then(Value::as_bool).unwrap_or(false);
            ctx.audit.record(
                "admins",
                json!({ "from": who, "room": room, "entries": entries, "result": res }),
            );
            json_resp(
                if ok { 200 } else { 400 },
                json!({ "ok": ok, "action": "admins", "result": res, "note": "改完要重启房间才生效" }),
            )
        }
        "/maps" => {
            let room = body.get("room").and_then(Value::as_str).unwrap_or("");
            if !ctx.states.read().await.contains_key(room) {
                return json_resp(400, json!({ "ok": false, "error": "room 未知" }));
            }
            let Some(dir) = ctx.docker.settings_dir(room).await else {
                return json_resp(400, json!({ "ok": false, "error": "找不到 settings 目录" }));
            };
            let maps = parse_string_array(body.get("maps"));
            let expect = body.get("expect").map(|v| parse_string_array(Some(v)));
            let confirm_drop = body
                .get("confirm_drop")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let dir_c = dir.clone();
            let maps_c = maps.clone();
            let expect_c = expect.clone();
            let actor_c = actor.to_string();
            let (status, res) = run_blocking_bounded(
                "写入地图池配置",
                DEFAULT_BLOCKING_EXEC_TIMEOUT,
                move || op_maps_dir(&dir_c, &maps_c, expect_c.as_deref(), confirm_drop, &actor_c),
            )
            .await
            .unwrap_or_else(|e| (503, json!({ "ok": false, "error": e })));
            let ok = res.get("ok").and_then(Value::as_bool).unwrap_or(false);
            if ok && let Some(st_arc) = ctx.states.read().await.get(room).cloned() {
                let mut st = st_arc.lock().await;
                apply_maps_ini_to_state(&mut st, &dir, false);
            }
            ctx.audit.record(
                "maps",
                json!({ "from": who, "room": room, "maps": maps, "expect": expect, "confirm_drop": confirm_drop, "result": res }),
            );
            json_resp(
                status,
                json!({ "ok": ok, "action": "maps", "result": res, "note": "改完要重启房间才生效" }),
            )
        }
        "/variables" => {
            let room = body
                .get("room")
                .or_else(|| body.get("container"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if !ctx.states.read().await.contains_key(room) {
                return json_resp(400, json!({ "ok": false, "error": "room 未知" }));
            }
            let Some(dir) = ctx.docker.settings_dir(room).await else {
                return json_resp(400, json!({ "ok": false, "error": "找不到 settings 目录" }));
            };
            let Some(raw_arr) = body.get("entries").and_then(Value::as_array) else {
                return json_resp(
                    400,
                    json!({ "ok": false, "error": "entries 必须是非空数组" }),
                );
            };
            let mut entries = Vec::with_capacity(raw_arr.len());
            for (idx, item) in raw_arr.iter().enumerate() {
                let Some(obj) = item.as_object() else {
                    return json_resp(
                        400,
                        json!({ "ok": false, "error": format!("entries[{idx}] 必须是含 key 和 value 的对象") }),
                    );
                };
                let Some(k) = obj.get("key").and_then(Value::as_str) else {
                    return json_resp(
                        400,
                        json!({ "ok": false, "error": format!("entries[{idx}] 必须是含 key 和 value 的对象") }),
                    );
                };
                let v = match obj.get("value") {
                    None | Some(Value::Null) => String::new(),
                    Some(Value::String(s)) => s.clone(),
                    Some(other) => other.to_string(),
                };
                entries.push((k.to_string(), v));
            }
            let exp_sha_owned = body
                .get("expected_sha256")
                .and_then(Value::as_str)
                .map(String::from);
            let room_c = room.to_string();
            let dir_c = dir.clone();
            let entries_c = entries.clone();
            let actor_c = actor.to_string();
            let (status, res) = run_blocking_bounded(
                "写入房间永久参数",
                DEFAULT_BLOCKING_EXEC_TIMEOUT,
                move || {
                    op_set_variables_dir(
                        &room_c,
                        &dir_c,
                        &entries_c,
                        exp_sha_owned.as_deref(),
                        &actor_c,
                    )
                },
            )
            .await
            .unwrap_or_else(|e| (503, json!({ "ok": false, "error": e })));
            if status == 200 {
                if let Some(st_arc) = ctx.states.read().await.get(room).cloned() {
                    let mut st = st_arc.lock().await;
                    apply_settings_ini_to_state(&mut st, &dir, true);
                }
                let masked: IndexMap<String, String> = entries
                    .iter()
                    .map(|(k, v)| {
                        (
                            k.clone(),
                            if k.eq_ignore_ascii_case("password") {
                                "<redacted>".to_string()
                            } else {
                                v.clone()
                            },
                        )
                    })
                    .collect();
                ctx.audit.record(
                    "variables",
                    redact_detail(&json!({ "from": who, "room": room, "entries": masked })),
                );
            }
            json_resp(status, res)
        }
        "/rcon" => {
            let room = body.get("container").and_then(Value::as_str).unwrap_or("");
            let Some(st_arc) = ctx.states.read().await.get(room).cloned() else {
                return json_resp(400, json!({ "ok": false, "error": "container 未知" }));
            };
            let cmd = body
                .get("command")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if cmd.is_empty() {
                return json_resp(400, json!({ "ok": false, "error": "command 不能为空" }));
            }
            if cmd.contains('\n') || cmd.contains('\r') || cmd.contains('\0') {
                return json_resp(
                    400,
                    json!({ "ok": false, "error": "命令不能有换行或空字符" }),
                );
            }
            let head = cmd.split(' ').next().unwrap_or("").to_ascii_lowercase();
            let max_len = if head == "setpvar" { MAX_RCON_LEN } else { 400 };
            if cmd.chars().count() > max_len {
                return json_resp(
                    400,
                    json!({ "ok": false, "error": format!("命令太长（上限 {max_len} 字符）") }),
                );
            }
            if !READONLY_RCON_HEADS.contains(&head.as_str()) && !ctx.allow_write {
                return json_resp(403, json!({ "ok": false, "error": "需要 --allow-write" }));
            }
            // 优先复用该房间常驻 RCON 长连接（零重复握手 + 零重复 docker inspect）
            let cached_link = { st_arc.lock().await.rcon_link.clone() };
            let (client, port_hint) = if let Some(link) = cached_link {
                (link, 0u16)
            } else {
                let Some(ep) = ctx.docker.rcon_endpoint(room).await else {
                    return json_resp(
                        400,
                        json!({ "ok": false, "error": "读不到这个容器的 RCON 端口或口令" }),
                    );
                };
                let p = ep.port;
                let c = Arc::new(RconClient::new(
                    ep.host,
                    ep.port,
                    ep.password,
                    Duration::from_secs(2),
                    true,
                ));
                st_arc.lock().await.rcon_link = Some(c.clone());
                (c, p)
            };
            match client.command(cmd).await {
                Ok(reply) => {
                    // 写命令执行成功后立刻唤醒该房间日志读取，不等 600ms 休眠
                    if !READONLY_RCON_HEADS.contains(&head.as_str()) {
                        ctx.wake_room_log(room);
                    }
                    let preview: String = cmd.chars().take(200).collect();
                    ctx.audit.record(
                        "rcon",
                        json!({ "from": who, "room": room, "command": warno_core::crypto::redact_rcon_password_command(&preview) }),
                    );
                    json_resp(
                        200,
                        json!({ "ok": true, "action": "rcon", "container": room, "command": cmd, "reply": reply }),
                    )
                }
                Err(_) => {
                    // 失败时丢弃缓存连接，避免端口/口令变化后卡死旧连接
                    st_arc.lock().await.rcon_link = None;
                    let port_str = if port_hint > 0 {
                        format!("端口 {port_hint} ")
                    } else {
                        String::new()
                    };
                    json_resp(
                        502,
                        json!({ "ok": false, "error": format!("RCON 没响应（{port_str}不通或口令不对）") }),
                    )
                }
            }
        }
        "/bans" => {
            let room = body.get("room").and_then(Value::as_str).unwrap_or("");
            if !ctx.states.read().await.contains_key(room) {
                return json_resp(400, json!({ "ok": false, "error": "room 未知" }));
            }
            let Some(dir) = ctx.docker.settings_dir(room).await else {
                return json_resp(400, json!({ "ok": false, "error": "找不到 settings 目录" }));
            };
            let dir_c = dir.clone();
            let res = run_blocking_bounded(
                "读取房间封禁列表",
                DEFAULT_BLOCKING_EXEC_TIMEOUT,
                move || op_bans_dir(&dir_c),
            )
            .await
            .unwrap_or_else(|e| json!({ "ok": false, "error": e }));
            let ok = res.get("ok").and_then(Value::as_bool).unwrap_or(false);
            json_resp(if ok { 200 } else { 400 }, res)
        }
        "/restart" => {
            let rooms = match check_rooms(ctx, body.get("rooms")).await {
                Ok(r) => r,
                Err(e) => return json_resp(400, json!({ "ok": false, "error": e })),
            };
            let mut results = IndexMap::new();
            for room in &rooms {
                match ctx.docker.restart_container(room).await {
                    Ok(()) => {
                        results.insert(room.clone(), "ok".to_string());
                        if let Some(st_arc) = ctx.states.read().await.get(room).cloned() {
                            let sdir = ctx.docker.settings_dir(room).await;
                            let mut st = st_arc.lock().await;
                            st.server.settings.clear();
                            st.server.password_set = false;
                            st.server.password_plain.clear();
                            st.rcon_link = None;
                            st.dirty = false;
                            st.empty_since = None;
                            if let Some(ref d) = sdir {
                                apply_settings_ini_to_state(&mut st, d, false);
                                apply_maps_ini_to_state(&mut st, d, false);
                            }
                        }
                    }
                    Err(e) => {
                        results.insert(room.clone(), e);
                    }
                }
            }
            ctx.audit.record(
                "restart",
                json!({ "from": who, "rooms": rooms, "results": results }),
            );
            json_resp(
                200,
                json!({ "ok": true, "action": "restart", "results": results }),
            )
        }
        "/audit" => {
            let n = body.get("lines").and_then(Value::as_u64).unwrap_or(100) as usize;
            let lines = ctx.audit.tail(n);
            json_resp(
                200,
                json!({
                    "ok": true,
                    "audit_path": ctx.audit.path().to_string_lossy(),
                    "lines": lines,
                }),
            )
        }
        "/deckguard" => {
            let room = body.get("container").and_then(Value::as_str).unwrap_or("");
            if !ctx.states.read().await.contains_key(room) {
                return json_resp(
                    400,
                    json!({ "ok": false, "error": format!("未知房间: {room}") }),
                );
            }
            let entry_val = json!({
                "enabled": body.get("enabled").cloned().unwrap_or(Value::Null),
                "banned": body.get("banned").cloned().unwrap_or(Value::Null),
            });
            let unit_names = ctx.meta.unit_names_snapshot();
            let parsed = match validate_guard_entry(&entry_val, &unit_names) {
                Ok(p) => p,
                Err(e) => return json_resp(400, json!({ "ok": false, "error": e })),
            };
            let mut cfg = load_guard_cfg(&ctx.guard_cfg_path);
            cfg.insert(room.to_string(), entry_val);
            if let Err(e) = save_guard_cfg(&ctx.guard_cfg_path, &cfg) {
                return json_resp(
                    500,
                    json!({ "ok": false, "error": format!("保存 deck_guard.json 失败: {e}") }),
                );
            }
            if let Some(st_arc) = ctx.states.read().await.get(room).cloned() {
                st_arc.lock().await.guard = parsed.clone();
            }
            ctx.audit.record(
                "deckguard",
                json!({ "from": who, "room": room, "enabled": parsed.enabled, "banned": parsed.banned }),
            );
            json_resp(
                200,
                json!({ "ok": true, "action": "deckguard", "container": room }),
            )
        }
        "/deckpin" => {
            let room = body.get("container").and_then(Value::as_str).unwrap_or("");
            let Some(st_arc) = ctx.states.read().await.get(room).cloned() else {
                return json_resp(
                    400,
                    json!({ "ok": false, "error": format!("未知房间: {room}") }),
                );
            };
            let action = body
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("set")
                .trim()
                .to_ascii_lowercase();
            let actor = body
                .get("actor")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(who)
                .to_string();
            if matches!(action.as_str(), "remove" | "delete" | "clear") {
                let player_id = body
                    .get("player_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or(if action == "clear" { "*" } else { "" });
                if player_id.is_empty() {
                    return json_resp(400, json!({ "ok": false, "error": "缺少 player_id" }));
                }
                let division_id = body
                    .get("division_id")
                    .and_then(Value::as_u64)
                    .and_then(|v| u32::try_from(v).ok());
                let mode_filter = match body
                    .get("mode")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    None => None,
                    Some("any_division") => Some(PinMode::AnyDivision),
                    Some("by_division") => Some(PinMode::ByDivision),
                    Some("alliance_only") => Some(PinMode::AllianceOnly),
                    Some(other) => {
                        return json_resp(
                            400,
                            json!({ "ok": false, "error": format!("mode 仅支持 any_division/by_division/alliance_only，收到: {other}") }),
                        );
                    }
                };
                let (removed, pins) = {
                    let mut st = st_arc.lock().await;
                    let n = st.remove_deck_pins(player_id, division_id, mode_filter);
                    if n > 0 {
                        st.emit(
                            "deck_pin_removed",
                            format!("管理员解除 {n} 条强制卡组锁"),
                            vec![
                                ("player_id", json!(player_id)),
                                ("removed", json!(n)),
                                ("actor", json!(actor)),
                            ],
                        );
                    }
                    (n, st.deck_pins.clone())
                };
                ctx.bump_rev();
                ctx.audit.record(
                    "deckpin_remove",
                    json!({ "from": who, "actor": actor, "room": room, "player_id": player_id, "division_id": division_id, "mode": mode_filter, "removed": removed }),
                );
                return json_resp(
                    200,
                    json!({
                        "ok": true,
                        "action": "deckpin",
                        "container": room,
                        "removed": removed,
                        "pins": pins,
                    }),
                );
            }
            if action != "set" {
                return json_resp(
                    400,
                    json!({ "ok": false, "error": format!("未知 action: {action}") }),
                );
            }
            let player_id = body
                .get("player_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if player_id.is_empty() || !player_id.bytes().all(|b| b.is_ascii_digit()) {
                return json_resp(
                    400,
                    json!({ "ok": false, "error": "player_id 必须为纯数字 EugNetId" }),
                );
            }
            let deck_code = body
                .get("deck_code")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            let mode = match body
                .get("mode")
                .and_then(Value::as_str)
                .unwrap_or("any_division")
                .trim()
            {
                "any_division" => PinMode::AnyDivision,
                "by_division" => PinMode::ByDivision,
                "alliance_only" => PinMode::AllianceOnly,
                other => {
                    return json_resp(
                        400,
                        json!({ "ok": false, "error": format!("mode 仅支持 any_division/by_division/alliance_only，收到: {other}") }),
                    );
                }
            };
            let lock_alliance = match body.get("lock_alliance") {
                None | Some(Value::Null) => None,
                Some(v) => match v.as_i64() {
                    Some(0) => Some(0),
                    Some(1) => Some(1),
                    _ => {
                        return json_resp(
                            400,
                            json!({ "ok": false, "error": "lock_alliance 仅支持 null / 0(北约) / 1(华约)" }),
                        );
                    }
                },
            };
            let (target_division, target_coalition, division_name) = if mode
                == PinMode::AllianceOnly
            {
                let Some(alliance) = lock_alliance else {
                    return json_resp(
                        400,
                        json!({ "ok": false, "error": "alliance_only 模式必须指定 lock_alliance 为 0(北约) 或 1(华约)" }),
                    );
                };
                if deck_code.len() > MAX_RCON_LEN || deck_code.contains(['\r', '\n', '\0']) {
                    return json_resp(400, json!({ "ok": false, "error": "deck_code 无效或过长" }));
                }
                let name = if alliance == 0 {
                    "仅锁北约"
                } else {
                    "仅锁华约"
                };
                (0u32, lock_alliance, name.to_string())
            } else {
                if deck_code.is_empty() || deck_code.len() > MAX_RCON_LEN {
                    return json_resp(400, json!({ "ok": false, "error": "deck_code 无效或过长" }));
                }
                let parsed = match parse_deck(deck_code) {
                    Ok(p) => p,
                    Err(e) => {
                        return json_resp(
                            400,
                            json!({ "ok": false, "error": format!("卡组码无法解码: {e}") }),
                        );
                    }
                };
                let (div_meta, _) = ctx.meta.snapshot_maps();
                let target_coalition = div_meta.get(&parsed.division).and_then(|m| m.coal);
                if let (Some(la), Some(tc)) = (lock_alliance, target_coalition)
                    && la != tc
                {
                    return json_resp(
                        400,
                        json!({ "ok": false, "error": "锁阵营方向与目标卡组所属阵营不一致" }),
                    );
                }
                let division_name = body
                    .get("division_name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("师 #{}", parsed.division));
                (parsed.division, target_coalition, division_name)
            };
            let scope = body
                .get("scope")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("room")
                .to_string();
            let persistent = body
                .get("persistent")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let expires_at = body.get("expires_at").and_then(Value::as_f64);

            // 写入锁状态并决定是否需要在大厅内立即执行首推
            let (pin_saved, immediate_alliance, immediate_deck, conflict_alliance, cached_link) = {
                let mut st = st_arc.lock().await;
                let player_name = body
                    .get("player_name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .or_else(|| {
                        st.players
                            .get(player_id)
                            .map(|p| p.name.clone())
                            .filter(|n| !n.is_empty())
                    })
                    .unwrap_or_else(|| player_id.to_string());
                let (player_online, _player_div, player_coal) = st
                    .players
                    .get(player_id)
                    .map(|p| (p.online, p.division, p.coalition))
                    .unwrap_or((false, None, None));
                let in_lobby = st.is_lobby_phase();
                let mut conflict = false;
                let mut imm_alliance = None;
                let mut imm_deck = None;
                if in_lobby && player_online {
                    if let Some(target_all) = lock_alliance
                        && player_coal != Some(target_all)
                    {
                        imm_alliance = Some(target_all);
                    }
                    let effective_coal = lock_alliance.or(player_coal);
                    if matches!(mode, PinMode::AnyDivision | PinMode::ByDivision) {
                        if let (Some(tc), Some(ec)) = (target_coalition, effective_coal)
                            && tc != ec
                        {
                            conflict = true;
                        } else {
                            imm_deck = Some(deck_code.to_string());
                        }
                    }
                }
                let pin = DeckPin {
                    player_id: player_id.to_string(),
                    player_name,
                    mode,
                    target_division,
                    target_coalition,
                    deck_code: deck_code.to_string(),
                    division_name,
                    lock_alliance,
                    scope,
                    persistent,
                    expires_at,
                    created_at: now_epoch_rounded(),
                    created_by: actor.clone(),
                    conflict_alliance: conflict,
                    enforce_count: 0,
                };
                st.upsert_deck_pin(pin.clone());
                let pin_set_text = if mode == PinMode::AllianceOnly {
                    let coalition_name = match lock_alliance {
                        Some(0) => "北约",
                        Some(1) => "华约",
                        _ => "未知阵营",
                    };
                    format!(
                        "管理员锁定玩家 {} 阵营（{}）",
                        pin.player_name, coalition_name
                    )
                } else {
                    let mode_name = match mode {
                        PinMode::AnyDivision => "全锁定",
                        PinMode::ByDivision => "按师锁定",
                        PinMode::AllianceOnly => "阵营",
                    };
                    format!("管理员锁定玩家 {} 卡组（{}）", pin.player_name, mode_name)
                };
                st.emit(
                    "deck_pin_set",
                    pin_set_text,
                    vec![
                        ("player_id", json!(player_id)),
                        ("mode", json!(mode)),
                        ("division", json!(target_division)),
                        ("lock_alliance", json!(lock_alliance)),
                        ("actor", json!(actor)),
                    ],
                );
                (pin, imm_alliance, imm_deck, conflict, st.rcon_link.clone())
            };

            let mut pushed = false;
            let mut push_error: Option<String> = None;
            if immediate_alliance.is_some() || immediate_deck.is_some() {
                let link_opt = if let Some(l) = cached_link {
                    Some(l)
                } else if let Some(ep) = ctx.docker.rcon_endpoint(room).await {
                    let c = Arc::new(RconClient::new(
                        ep.host,
                        ep.port,
                        ep.password,
                        Duration::from_secs(2),
                        true,
                    ));
                    st_arc.lock().await.rcon_link = Some(c.clone());
                    Some(c)
                } else {
                    None
                };
                if let Some(link) = link_opt {
                    if let Some(target_all) = immediate_alliance {
                        let cmd = format!("setpvar {player_id} PlayerAlliance {target_all}");
                        if send_rcon_with_retry(&link, &cmd).await.is_ok() {
                            st_arc
                                .lock()
                                .await
                                .last_alliance_pushed
                                .insert(player_id.to_string(), target_all);
                        }
                    }
                    if let Some(code_to_push) = immediate_deck {
                        let cmd = format!("setpvar {player_id} PlayerDeckContent {code_to_push}");
                        match send_rcon_with_retry(&link, &cmd).await {
                            Ok(_) => {
                                pushed = true;
                                let mut st = st_arc.lock().await;
                                st.last_pushed
                                    .insert(player_id.to_string(), code_to_push.clone());
                            }
                            Err(e) => {
                                push_error = Some(e);
                                let mut st = st_arc.lock().await;
                                st.guard_stats.pin_retry_fail =
                                    st.guard_stats.pin_retry_fail.saturating_add(1);
                            }
                        }
                    }
                    ctx.wake_room_log(room);
                }
            }
            ctx.bump_rev();
            let pins = { st_arc.lock().await.deck_pins.clone() };
            ctx.audit.record(
                "deckpin_set",
                json!({
                    "from": who,
                    "actor": actor,
                    "room": room,
                    "player_id": player_id,
                    "mode": mode,
                    "division": target_division,
                    "lock_alliance": lock_alliance,
                    "pushed": pushed,
                    "conflict_alliance": conflict_alliance,
                    "push_error": push_error,
                }),
            );
            json_resp(
                200,
                json!({
                    "ok": true,
                    "action": "deckpin",
                    "container": room,
                    "pin": pin_saved,
                    "pushed": pushed,
                    "conflict_alliance": conflict_alliance,
                    "push_error": push_error,
                    "pins": pins,
                }),
            )
        }
        "/emptyrestart" => {
            let Some(enabled) = body.get("enabled").and_then(Value::as_bool) else {
                return json_resp(400, json!({ "ok": false, "error": "enabled 必须是布尔" }));
            };
            if let Err(e) = save_empty_restart_cfg(&ctx.empty_restart_path, enabled) {
                return json_resp(
                    500,
                    json!({ "ok": false, "error": format!("保存 empty_restart.json 失败: {e}") }),
                );
            }
            *lock_unpoisoned(&ctx.empty_restart_enabled) = enabled;
            ctx.audit
                .record("emptyrestart", json!({ "from": who, "enabled": enabled }));
            json_resp(
                200,
                json!({ "ok": true, "action": "emptyrestart", "enabled": enabled }),
            )
        }
        // 新增：元表热更新接口（供阶段 3/4 云端数据站一条龙自动分发）
        "/meta" => {
            let dm = body.get("divisions_meta");
            let un = body.get("unit_names");
            match ctx.meta.apply_meta_update(dm, un) {
                Ok(mut res) => {
                    apply_guard_cfg(&ctx.guard_cfg_path, &ctx.states, &ctx.meta).await;
                    ctx.audit.record("meta_update", res.clone());
                    res["action"] = json!("meta");
                    json_resp(200, res)
                }
                Err(e) => json_resp(400, json!({ "ok": false, "error": e })),
            }
        }
        "/backups/restore" => {
            let room = body.get("room").and_then(Value::as_str).unwrap_or("");
            if !VALID_ROOM_RE.is_match(room) || !ctx.states.read().await.contains_key(room) {
                return json_resp(400, json!({ "ok": false, "error": "room 未知" }));
            }
            let Some(file) = body
                .get("file")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                return json_resp(400, json!({ "ok": false, "error": "file 必填" }));
            };
            let Some(dir) = ctx.docker.settings_dir(room).await else {
                return json_resp(400, json!({ "ok": false, "error": "找不到 settings 目录" }));
            };
            let dir_c = dir.clone();
            let file_c = file.to_string();
            let actor_c = actor.to_string();
            let restore_res = run_blocking_bounded(
                "恢复历史配置备份",
                DEFAULT_BLOCKING_EXEC_TIMEOUT,
                move || restore_backup(&dir_c, &file_c, &actor_c).map_err(|e| e.to_string()),
            )
            .await
            .and_then(|r| r);
            match restore_res {
                Ok(res) => {
                    if let Some(st_arc) = ctx.states.read().await.get(room).cloned() {
                        st_arc.lock().await.dirty = true;
                    }
                    ctx.audit.record(
                        "backup_restore",
                        json!({ "from": who, "actor": actor, "room": room, "file": file, "result": res }),
                    );
                    json_resp(200, res)
                }
                Err(err) => {
                    ctx.audit.record(
                        "backup_restore",
                        json!({ "from": who, "actor": actor, "room": room, "file": file, "ok": false, "error": err }),
                    );
                    json_resp(400, json!({ "ok": false, "error": err }))
                }
            }
        }
        "/backups/delete" => {
            let room = body.get("room").and_then(Value::as_str).unwrap_or("");
            if !VALID_ROOM_RE.is_match(room) || !ctx.states.read().await.contains_key(room) {
                return json_resp(400, json!({ "ok": false, "error": "room 未知" }));
            }
            let mut targets: Vec<String> = Vec::new();
            if let Some(f) = body
                .get("file")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                targets.push(f.to_string());
            }
            for f in parse_string_array(body.get("files")) {
                let f = f.trim();
                if !f.is_empty() {
                    targets.push(f.to_string());
                }
            }
            if targets.is_empty() {
                return json_resp(400, json!({ "ok": false, "error": "file 或 files 必填" }));
            }
            let Some(dir) = ctx.docker.settings_dir(room).await else {
                return json_resp(400, json!({ "ok": false, "error": "找不到 settings 目录" }));
            };
            let dir_c = dir.clone();
            let (deleted, errors) = run_blocking_bounded(
                "删除历史配置备份",
                DEFAULT_BLOCKING_EXEC_TIMEOUT,
                move || {
                    let mut deleted: Vec<String> = Vec::new();
                    let mut errors: Vec<Value> = Vec::new();
                    for f in targets {
                        match delete_backup(&dir_c, &f) {
                            Ok(true) => deleted.push(f),
                            Ok(false) => {
                                errors.push(json!({ "file": f, "error": "备份不存在" }));
                            }
                            Err(e) => {
                                errors.push(json!({ "file": f, "error": e.to_string() }));
                            }
                        }
                    }
                    (deleted, errors)
                },
            )
            .await
            .unwrap_or_else(|e| (Vec::new(), vec![json!({ "file": "*", "error": e })]));
            ctx.audit.record(
                "backup_delete",
                json!({ "from": who, "actor": actor, "room": room, "deleted": deleted, "errors": errors }),
            );
            json_resp(
                200,
                json!({ "ok": true, "deleted": deleted, "errors": errors }),
            )
        }
        _ => json_resp(
            404,
            json!({
                "ok": false,
                "error": "未知写接口。支持 /ban /unban /ban-sync /admins /maps /vars /variables /rcon /bans /restart /audit /deckguard /deckpin /emptyrestart /meta /backups/restore /backups/delete"
            }),
        ),
    }
}

// ============================================================
//  TLS 证书加载与 --auto-cert 自动生证
// ============================================================

pub fn load_or_generate_tls(
    cert_path: Option<&Path>,
    key_path: Option<&Path>,
    auto_cert_dir: Option<&Path>,
) -> Result<Option<(Arc<rustls::ServerConfig>, String)>, String> {
    let (cp, kp) = if let (Some(c), Some(k)) = (cert_path, key_path) {
        (c.to_path_buf(), k.to_path_buf())
    } else if let Some(dir) = auto_cert_dir {
        fs::create_dir_all(dir).map_err(|e| format!("创建证书目录失败: {e}"))?;
        let c = dir.join("cert.pem");
        let k = dir.join("key.pem");
        if !c.exists() || !k.exists() {
            let bundle =
                generate_self_signed_cert(&["127.0.0.1".to_string(), "localhost".to_string()])
                    .map_err(|e| e.to_string())?;
            fs::write(&c, &bundle.cert_pem).map_err(|e| format!("写入 cert.pem 失败: {e}"))?;
            fs::write(&k, &bundle.key_pem).map_err(|e| format!("写入 key.pem 失败: {e}"))?;
        }
        (c, k)
    } else {
        return Ok(None);
    };

    let cert_pem = fs::read_to_string(&cp).map_err(|e| format!("读取证书失败: {e}"))?;
    let der = pem_cert_to_der(&cert_pem).map_err(|e| e.to_string())?;
    let fp = cert_der_sha256_fingerprint(&der);

    use rustls::pki_types::pem::PemObject;
    let certs = rustls::pki_types::CertificateDer::pem_slice_iter(cert_pem.as_bytes())
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("解析证书链失败: {e}"))?;

    let key_bytes = fs::read(&kp).map_err(|e| format!("打开私钥失败: {e}"))?;
    let key = rustls::pki_types::PrivateKeyDer::from_pem_slice(&key_bytes)
        .map_err(|e| format!("解析私钥失败: {e}"))?;

    #[allow(deprecated)]
    let mut config = rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|e| format!("构建 TLS 配置失败: {e}"))?;
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Some((Arc::new(config), fp)))
}

// ============================================================
//  容器日志追踪、RCON 轮询与后台守护协程
// ============================================================

/// 强制卡组/禁限回推 RCON 重试（最多 3 次，间隔 100ms），避免单次偶发抖动丢推。
async fn send_rcon_with_retry(link: &Arc<RconClient>, cmd: &str) -> Result<String, String> {
    let mut last_err = String::new();
    for attempt in 0..3 {
        match link.command(cmd).await {
            Ok(resp) => return Ok(resp),
            Err(e) => {
                last_err = e.to_string();
                if attempt < 2 {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
        }
    }
    Err(last_err)
}

/// 目录监听任务存活计数守卫：任务创建时 +1，任务自然结束或被 abort 时 Drop 自动 -1。
#[cfg(any(target_os = "linux", test))]
struct InotifyWatcherGuard {
    active: Arc<AtomicUsize>,
}

#[cfg(any(target_os = "linux", test))]
impl InotifyWatcherGuard {
    fn new(active: Arc<AtomicUsize>) -> Self {
        active.fetch_add(1, Ordering::Relaxed);
        Self { active }
    }
}

#[cfg(any(target_os = "linux", test))]
impl Drop for InotifyWatcherGuard {
    fn drop(&mut self) {
        self.active.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Linux 下使用内核 `inotify` 监听容器日志所在目录（防 logrotate/truncate 换 inode 失效），
/// 一旦写入立即毫秒级唤醒日志读取循环；失败时静默降级为 100-250ms 兜底轮询。
#[cfg(target_os = "linux")]
fn spawn_dir_inotify_watcher(
    log_path: &Path,
    wake: Arc<Notify>,
    active_flag: Arc<AtomicUsize>,
) -> Option<tokio::task::JoinHandle<()>> {
    use futures_util::StreamExt;
    use inotify::{Inotify, WatchMask};

    let parent_dir = log_path.parent()?.to_path_buf();
    let target_name = log_path.file_name().map(|n| n.to_os_string());
    let inotify = Inotify::init().ok()?;
    let mask = WatchMask::MODIFY | WatchMask::CREATE | WatchMask::MOVED_TO | WatchMask::CLOSE_WRITE;
    if inotify.watches().add(&parent_dir, mask).is_err() {
        return None;
    }
    let buf = [0u8; 4096];
    let Ok(mut stream) = inotify.into_event_stream(buf) else {
        return None;
    };
    let guard = InotifyWatcherGuard::new(active_flag);
    Some(tokio::spawn(async move {
        let _guard = guard;
        while let Some(ev_res) = stream.next().await {
            match ev_res {
                Ok(ev) => {
                    let matches = match (&target_name, ev.name) {
                        (Some(expected), Some(actual)) => actual == expected.as_os_str(),
                        _ => true,
                    };
                    if matches {
                        wake.notify_one();
                    }
                }
                Err(_) => break,
            }
        }
    }))
}

#[cfg(not(target_os = "linux"))]
fn spawn_dir_inotify_watcher(
    _log_path: &Path,
    _wake: Arc<Notify>,
    _active_flag: Arc<AtomicUsize>,
) -> Option<tokio::task::JoinHandle<()>> {
    None
}

pub fn spawn_room_worker(ctx: AppCtx, room: String, tail: usize) {
    tokio::spawn(async move {
        let st_arc = {
            let g = ctx.states.read().await;
            g.get(&room).cloned()
        };
        let Some(st_arc) = st_arc else { return };

        let sdir = ctx.docker.settings_dir(&room).await;
        if let Some(ref d) = sdir {
            let mut st = st_arc.lock().await;
            apply_settings_ini_to_state(&mut st, d, false);
            apply_maps_ini_to_state(&mut st, d, false);
        }

        // 启动回扫
        let log_info = ctx.docker.log_info(&room).await;
        let mut log_path: Option<PathBuf> = None;
        let mut offset = 0u64;
        let mut last_id: Option<u64> = None;

        if let Some((lp, started_at, running)) = log_info {
            log_path = lp.clone();
            offset = apply_initial_log_backfill(
                &ctx,
                &room,
                &st_arc,
                sdir.as_deref(),
                lp.as_deref(),
                started_at.as_deref(),
                running,
                tail,
            )
            .await;
        }

        // 启动自适应 RCON 轮询协程（大厅活跃 15s / 空房与战斗稳态 60s + 进出房 2s 防抖唤醒）
        let roster_notify = Arc::new(tokio::sync::Notify::new());
        let ctx_r = ctx.clone();
        let room_r = room.clone();
        let st_r = st_arc.clone();
        let notify_r = roster_notify.clone();
        tokio::spawn(async move {
            let mut seeded = false;
            loop {
                if let Some(ep) = ctx_r.docker.rcon_endpoint(&room_r).await {
                    let link = {
                        let mut st = st_r.lock().await;
                        match st.rcon_link.clone() {
                            Some(existing) => existing,
                            None => {
                                let c = Arc::new(RconClient::new(
                                    ep.host.clone(),
                                    ep.port,
                                    ep.password.clone(),
                                    Duration::from_secs(2),
                                    true,
                                ));
                                st.rcon_link = Some(c.clone());
                                c
                            }
                        }
                    };
                    if let Ok(players) = link.online_players().await {
                        let mut st = st_r.lock().await;
                        if !seeded {
                            st.seed_roster(&players);
                            seeded = true;
                        } else {
                            let healed = st.reconcile_roster(&players);
                            if !healed.is_empty() {
                                ctx_r.audit.record(
                                    "roster_reconcile",
                                    json!({ "room": room_r, "healed": healed }),
                                );
                                ctx_r.bump_rev();
                            }
                        }
                    }
                }
                let need_restart = {
                    let enabled = *lock_unpoisoned(&ctx_r.empty_restart_enabled);
                    let mut st = st_r.lock().await;
                    let up = now_epoch_f64() - st.started_at;
                    should_empty_restart(&mut st, enabled, now_epoch_f64(), Some(up))
                };
                if need_restart {
                    ctx_r.audit.record(
                        "empty_restart",
                        json!({ "room": room_r, "reason": "dirty and empty >= 300s" }),
                    );
                    if ctx_r.docker.restart_container(&room_r).await.is_ok() {
                        let mut st = st_r.lock().await;
                        st.dirty = false;
                        st.empty_since = None;
                        ctx_r.bump_rev();
                    }
                }
                let next_wait_s = {
                    let st = st_r.lock().await;
                    let now = now_epoch_f64();
                    let in_lobby =
                        st.server.game_state == Some(0) || st.server.game_phase == "lobby";
                    let recently_active = now - st.last_roster_activity_at < 90.0;
                    if in_lobby && recently_active {
                        RCON_ACTIVE_INTERVAL_S
                    } else {
                        RCON_POLL_INTERVAL_S
                    }
                };
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(next_wait_s)) => {}
                    _ = notify_r.notified() => {
                        tokio::time::sleep(Duration::from_secs(RCON_ROSTER_DEBOUNCE_S)).await;
                    }
                }
            }
        });

        // 自适应日志增量追踪循环（Linux 下优先 inotify 目录监听毫秒级唤醒 + 250ms 兜底心跳）
        let log_wake = ctx.room_log_wake(&room);
        let mut inotify_watched_path: Option<PathBuf> = None;
        let mut inotify_handle: Option<tokio::task::JoinHandle<()>> = None;
        let mut pid_push_hist: HashMap<String, VecDeque<Instant>> = HashMap::new();
        let mut last_activity = Instant::now();
        let mut last_container_check = Instant::now();
        loop {
            if log_path != inotify_watched_path {
                if let Some(h) = inotify_handle.take() {
                    h.abort();
                }
                inotify_watched_path = log_path.clone();
                if let Some(ref lp) = log_path {
                    inotify_handle =
                        spawn_dir_inotify_watcher(lp, log_wake.clone(), ctx.inotify_active.clone());
                }
            }
            let mut got_new = false;
            let tail_batch = if let Some(ref p) = log_path {
                let p_c = p.clone();
                let mut off_c = offset;
                let mut id_c = last_id;
                match run_blocking_bounded(
                    "增量读取容器日志",
                    DEFAULT_BLOCKING_EXEC_TIMEOUT,
                    move || {
                        let res = read_log_tail_incremental(&p_c, &mut off_c, &mut id_c);
                        (res, off_c, id_c)
                    },
                )
                .await
                {
                    Ok((res, new_off, new_id)) => {
                        offset = new_off;
                        last_id = new_id;
                        res
                    }
                    Err(_) => None,
                }
            } else {
                None
            };
            if let Some((lines, _rotated)) = tail_batch
                && !lines.is_empty()
            {
                got_new = true;
                // 同批次按 pid 合并去重：玩家高频刷切卡组时，只对每人保留最后一条目标任务
                let mut guard_jobs: IndexMap<String, GuardPushJob> = IndexMap::new();
                let mut alliance_jobs: IndexMap<String, AlliancePushJob> = IndexMap::new();
                let mut roster_changed = false;
                let mut has_material_event = false;
                {
                    let mut st = st_arc.lock().await;
                    st.log_ok = true;
                    for (line, ts) in lines {
                        let out = parse_line(
                            &mut st,
                            &line,
                            ts.as_deref(),
                            &ctx.meta,
                            &ctx.audit,
                            sdir.as_deref(),
                        );
                        if out.kind.is_some() {
                            has_material_event = true;
                        }
                        if matches!(out.kind, Some("player_join" | "player_leave")) {
                            roster_changed = true;
                        }
                        if let Some(ajob) = out.alliance_push {
                            alliance_jobs.insert(ajob.pid.clone(), ajob);
                        }
                        if let Some(job) = out.guard_push {
                            guard_jobs.insert(job.pid.clone(), job);
                        }
                    }
                }
                if roster_changed {
                    roster_notify.notify_one();
                }
                if has_material_event || !guard_jobs.is_empty() || !alliance_jobs.is_empty() {
                    ctx.bump_rev();
                }
                // 先执行锁阵营回推（若有，带单人温和防刷限流防自激循环）
                for (_, ajob) in alliance_jobs {
                    let now_inst = Instant::now();
                    let hist = pid_push_hist.entry(ajob.pid.clone()).or_default();
                    while hist
                        .front()
                        .is_some_and(|t| now_inst.duration_since(*t) > Duration::from_secs(1))
                    {
                        hist.pop_front();
                    }
                    if hist.len() >= 5 {
                        tokio::time::sleep(Duration::from_millis(150)).await;
                    }
                    hist.push_back(Instant::now());

                    let cmd = format!(
                        "setpvar {} PlayerAlliance {}",
                        ajob.pid, ajob.target_alliance
                    );
                    match send_rcon_with_retry(&ajob.rcon_link, &cmd).await {
                        Ok(resp) => {
                            {
                                let mut st = st_arc.lock().await;
                                st.last_alliance_pushed
                                    .insert(ajob.pid.clone(), ajob.target_alliance);
                                st.guard_stats.pin_push = st.guard_stats.pin_push.saturating_add(1);
                            }
                            ctx.audit.record(
                                "pin_alliance_push",
                                json!({ "room": ajob.room, "player": ajob.pid, "alliance": ajob.target_alliance, "resp": resp }),
                            );
                        }
                        Err(e) => {
                            {
                                let mut st = st_arc.lock().await;
                                st.guard_stats.pin_retry_fail =
                                    st.guard_stats.pin_retry_fail.saturating_add(1);
                            }
                            ctx.audit.record(
                                "pin_alliance_push_failed",
                                json!({ "room": ajob.room, "player": ajob.pid, "error": e }),
                            );
                        }
                    }
                }
                // 锁外异步执行强制卡组/禁限 RCON 回推（带单人温和防刷限流 + 3 次重试）
                for (_, job) in guard_jobs {
                    let now_inst = Instant::now();
                    let hist = pid_push_hist.entry(job.pid.clone()).or_default();
                    while hist
                        .front()
                        .is_some_and(|t| now_inst.duration_since(*t) > Duration::from_secs(1))
                    {
                        hist.pop_front();
                    }
                    if hist.len() >= 5 {
                        tokio::time::sleep(Duration::from_millis(120)).await;
                    }
                    hist.push_back(Instant::now());

                    let cmd = format!("setpvar {} PlayerDeckContent {}", job.pid, job.new_code);
                    match send_rcon_with_retry(&job.rcon_link, &cmd).await {
                        Ok(resp) => {
                            {
                                let mut st = st_arc.lock().await;
                                st.last_pushed.insert(job.pid.clone(), job.new_code);
                            }
                            if job.is_pin {
                                ctx.audit.record(
                                    "pin_push",
                                    json!({ "room": job.room, "player": job.pid, "resp": resp }),
                                );
                            } else {
                                let banned_ids = job
                                    .banned
                                    .iter()
                                    .filter_map(|b| u32::try_from(b.id).ok())
                                    .collect();
                                let names = ctx.meta.unit_names_snapshot();
                                let removed =
                                    guard_filter(&job.orig_code, &banned_ids, Some(&names)).removed;
                                ctx.audit.record(
                                    "guard_push",
                                    json!({ "room": job.room, "player": job.pid, "removed": removed, "resp": resp }),
                                );
                            }
                        }
                        Err(e) => {
                            if job.is_pin {
                                let mut st = st_arc.lock().await;
                                st.guard_stats.pin_retry_fail =
                                    st.guard_stats.pin_retry_fail.saturating_add(1);
                            }
                            ctx.audit.record(
                                if job.is_pin {
                                    "pin_push_failed"
                                } else {
                                    "guard_push_failed"
                                },
                                json!({ "room": job.room, "player": job.pid, "error": e }),
                            );
                        }
                    }
                }
            }
            if got_new {
                last_activity = Instant::now();
            }
            if last_container_check.elapsed() >= Duration::from_secs(CONTAINER_CHECK_INTERVAL_S) {
                last_container_check = Instant::now();
                let _ = ctx.meta.reload_if_changed(false);
                if let Some((lp, _sa, running)) = ctx.docker.log_info(&room).await {
                    log_path = lp;
                    let mut st = st_arc.lock().await;
                    if !running {
                        st.mark_container_down();
                        ctx.bump_rev();
                    } else {
                        st.server.container_running = true;
                        if let Some(ref d) = sdir {
                            apply_settings_ini_to_state(&mut st, d, true);
                            apply_maps_ini_to_state(&mut st, d, false);
                        }
                    }
                }
            }
            let idle = last_activity.elapsed();
            let sleep_ms = if idle > Duration::from_secs(30) {
                250
            } else if idle > Duration::from_secs(5) {
                180
            } else {
                100
            };
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(sleep_ms)) => {}
                _ = log_wake.notified() => {
                    // 给容器短暂批量落盘窗口（10ms）后立即读日志，并重置为高频窗口
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    last_activity = Instant::now();
                }
            }
        }
    });
}

pub fn spawn_supervise_task(ctx: AppCtx, image_filter: String, tail: usize) {
    tokio::spawn(async move {
        loop {
            let found = ctx.docker.discover_containers(&image_filter).await;
            let mut to_spawn = Vec::new();
            {
                let mut g = ctx.states.write().await;
                for name in &found {
                    if !g.contains_key(name) {
                        g.insert(name.clone(), Arc::new(Mutex::new(RoomState::new(name))));
                        to_spawn.push(name.clone());
                    }
                }
                for (name, st_arc) in g.iter() {
                    let present = found.iter().any(|f| f == name);
                    if let Ok(mut st) = st_arc.try_lock() {
                        st.server.container_present = present;
                    }
                }
            }
            if !to_spawn.is_empty() {
                apply_guard_cfg(&ctx.guard_cfg_path, &ctx.states, &ctx.meta).await;
                for name in to_spawn {
                    spawn_room_worker(ctx.clone(), name, tail);
                }
            }
            tokio::time::sleep(Duration::from_secs(15)).await;
        }
    });
}

pub fn spawn_mem_monitor(ctx: AppCtx) {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(60)).await;
            let rss = read_vm_rss_mb();
            if rss > MEM_GC_LIMIT_MB {
                let rooms: Vec<Arc<Mutex<RoomState>>> =
                    { ctx.states.read().await.values().cloned().collect() };
                for st_arc in rooms {
                    st_arc.lock().await.prune_offline_players(100);
                }
            }
        }
    });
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

/// 拒绝超大请求体前有限排空（最多 1MB、最多 500ms），让 413 响应能干净送达而不是被 RST（Windows 10053）吞掉。
/// 丢弃量与时延均有硬上限，不会为攻击者无限缓冲或无限等待。
async fn drain_before_413(body: Body) {
    let _ = tokio::time::timeout(
        Duration::from_millis(500),
        Limited::new(body, 1024 * 1024).collect(),
    )
    .await;
}

/// 等待 watch 停止标志变为 true
/// 在途连接计数守卫：连接任务结束时递减，归零时唤醒优雅退出等待者。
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

/// 监听主循环（每连接独立 task + 10s TLS 握手超时 + 优雅退出）。
pub async fn run_http_server(
    ctx: AppCtx,
    bind: &str,
    port: u16,
    tls: Option<(Arc<rustls::ServerConfig>, String)>,
) -> Result<(), i32> {
    run_http_server_with_shutdown(ctx, bind, port, tls, wait_shutdown_signal()).await
}

/// 与 `run_http_server` 相同，但由调用方注入停止信号 future（供故障注入 / 优雅退出集成测试使用）。
pub async fn run_http_server_with_shutdown<F>(
    ctx: AppCtx,
    bind: &str,
    port: u16,
    tls: Option<(Arc<rustls::ServerConfig>, String)>,
    shutdown: F,
) -> Result<(), i32>
where
    F: std::future::Future<Output = ()>,
{
    let addr: SocketAddr = format!("{bind}:{port}").parse().unwrap_or_else(|_| {
        eprintln!("[agent] 无效监听地址: {bind}:{port}");
        std::process::exit(2);
    });
    let listener = match TcpListener::bind(addr).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("[agent] ✗ 端口 {port} 起不来：{e}");
            return Err(2);
        }
    };

    let acceptor = tls.as_ref().map(|(cfg, fp)| {
        println!("\n  ┌─ 证书指纹（客户端要填这个）─────────────────");
        println!("  │ {fp}");
        println!("  └────────────────────────────────────────────\n");
        TlsAcceptor::from(cfg.clone())
    });

    let scheme = if acceptor.is_some() { "https" } else { "http" };
    println!(
        "[agent] {scheme}://{bind}:{port}/ 已启动 (version {AGENT_VERSION}, write={}, token={})",
        ctx.allow_write,
        if ctx.token.is_empty() {
            "未启用"
        } else {
            "已启用"
        }
    );

    let router = build_router(ctx.clone());
    spawn_telemetry_loop(
        ctx.docker.clone(),
        ctx.states.clone(),
        ctx.telemetry.clone(),
    );
    spawn_mem_monitor(ctx);

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let active_conns = Arc::new(AtomicUsize::new(0));
    let drain_notify = Arc::new(Notify::new());
    let mut shutdown = std::pin::pin!(shutdown);
    loop {
        tokio::select! {
            _ = &mut shutdown => {
                println!("[agent] 收到停止信号：停止接收新连接，等待在途请求结束…");
                break;
            }
            accepted = listener.accept() => {
                let Ok((tcp, _peer)) = accepted else { continue };
                let _ = tcp.set_nodelay(true);
                let svc = router.clone();
                let acc = acceptor.clone();
                let conn_guard = ConnGuard::new(active_conns.clone(), drain_notify.clone());
                let mut conn_sd = shutdown_rx.clone();
                tokio::spawn(async move {
                    let _conn_guard = conn_guard;
                    let hyper_svc = hyper::service::service_fn(move |req: Request<hyper::body::Incoming>| {
                        let router = svc.clone();
                        async move {
                            let req = req.map(Body::new);
                            Ok::<_, std::convert::Infallible>(router.oneshot(req).await.unwrap_or_else(|_| json_resp(500, json!({"ok": false, "error": "internal"}))))
                        }
                    });
                    if let Some(tls_acc) = acc {
                        // TLS 握手在每连接独立任务内进行并严格限时 10s（防半开扫描卡死 accept）
                        let handshake = tokio::select! {
                            r = tokio::time::timeout(
                                Duration::from_secs(TLS_HANDSHAKE_TIMEOUT_S),
                                tls_acc.accept(tcp),
                            ) => r,
                            _ = wait_shutdown_flag(&mut conn_sd) => return,
                        };
                        let Ok(Ok(tls_stream)) = handshake else { return };
                        let builder = HyperBuilder::new(TokioExecutor::new());
                        let conn = builder.serve_connection(TokioIo::new(tls_stream), hyper_svc);
                        tokio::pin!(conn);
                        tokio::select! {
                            _ = tokio::time::timeout(Duration::from_secs(HTTP_IDLE_TIMEOUT_S), conn.as_mut()) => {}
                            _ = wait_shutdown_flag(&mut conn_sd) => {
                                // 不再接受该连接上的新请求：已开始的请求写完响应后连接正常关闭
                                conn.as_mut().graceful_shutdown();
                                let _ = tokio::time::timeout(Duration::from_secs(GRACEFUL_SHUTDOWN_TIMEOUT_S), conn.as_mut()).await;
                            }
                        }
                    } else {
                        let builder = HyperBuilder::new(TokioExecutor::new());
                        let conn = builder.serve_connection(TokioIo::new(tcp), hyper_svc);
                        tokio::pin!(conn);
                        tokio::select! {
                            _ = tokio::time::timeout(Duration::from_secs(HTTP_IDLE_TIMEOUT_S), conn.as_mut()) => {}
                            _ = wait_shutdown_flag(&mut conn_sd) => {
                                conn.as_mut().graceful_shutdown();
                                let _ = tokio::time::timeout(Duration::from_secs(GRACEFUL_SHUTDOWN_TIMEOUT_S), conn.as_mut()).await;
                            }
                        }
                    }
                });
            }
        }
    }
    // 通知所有在途 keep-alive 连接退出；已跳出 accept 循环不再接收新连接
    let _ = shutdown_tx.send(true);
    drop(listener);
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
        Ok(()) => println!("[agent] 在途连接已全部排空，安全退出。"),
        Err(_) => eprintln!(
            "[agent] 等待在途连接超时（{}s），仍有 {} 个连接未结束，强制退出。",
            GRACEFUL_SHUTDOWN_TIMEOUT_S,
            active_conns.load(Ordering::SeqCst)
        ),
    }
    Ok(())
}

async fn wait_shutdown_signal() {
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

#[allow(clippy::too_many_arguments)]
async fn apply_initial_log_backfill(
    ctx: &AppCtx,
    room: &str,
    st_arc: &Arc<Mutex<RoomState>>,
    sdir: Option<&Path>,
    log_path: Option<&Path>,
    started_at: Option<&str>,
    running: bool,
    tail: usize,
) -> u64 {
    let backfill = if let Some(p) = log_path
        && p.is_file()
    {
        let p_clone = p.to_path_buf();
        let sa_clone = started_at.map(ToString::to_string);
        run_blocking_bounded(
            "回扫容器历史日志",
            HEAVY_BLOCKING_EXEC_TIMEOUT,
            move || {
                let lines = read_json_log_backfill(&p_clone, sa_clone.as_deref(), tail);
                let off = fs::metadata(&p_clone).map(|m| m.len()).unwrap_or(0);
                (lines, off)
            },
        )
        .await
        .ok()
    } else {
        None
    };

    if let Some((Some(lines), file_off)) = backfill {
        let mut st = st_arc.lock().await;
        st.server.container_running = running;
        st.suppress_events = true;
        st.historical = true;
        st.log_ok = true;
        for (line, ts) in lines {
            let _ = parse_line(&mut st, &line, ts.as_deref(), &ctx.meta, &ctx.audit, sdir);
        }
        st.suppress_events = false;
        st.historical = false;
        file_off
    } else {
        let lines = ctx.docker.docker_logs_tail(room, tail).await;
        let mut st = st_arc.lock().await;
        st.server.container_running = running;
        st.suppress_events = true;
        st.historical = true;
        st.log_ok = !lines.is_empty();
        for line in lines {
            let _ = parse_line(&mut st, &line, None, &ctx.meta, &ctx.audit, sdir);
        }
        st.suppress_events = false;
        st.historical = false;
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::Request as HttpRequest;

    fn test_ctx(allow_write: bool, token: &str) -> (AppCtx, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let meta_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../meta");
        // 复制两份 meta 到临时目录避免污染仓库
        for fname in ["divisions_meta.json", "unit_names.json"] {
            let _ = fs::copy(meta_dir.join(fname), dir.path().join(fname));
        }
        let states = crate::state::new_shared_states();
        let audit = AuditLogger::new(dir.path().join("audit.log"));
        let ctx = AppCtx::new(
            states,
            token.to_string(),
            allow_write,
            dir.path().to_path_buf(),
            audit,
        );
        (ctx, dir)
    }

    async fn call(router: &Router, req: HttpRequest<Body>) -> (u16, Value) {
        let resp = router.clone().oneshot(req).await.unwrap();
        let status = resp.status().as_u16();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let val = serde_json::from_slice(&bytes).unwrap();
        (status, val)
    }

    #[tokio::test]
    async fn auth_readonly_and_bug022_vars_gone() {
        let (ctx, _dir) = test_ctx(false, "tok123");
        ctx.states
            .write()
            .await
            .insert("r1".into(), Arc::new(Mutex::new(RoomState::new("r1"))));
        let router = build_router(ctx);

        // /health 免鉴权
        let (s, v) = call(
            &router,
            HttpRequest::get("/health").body(Body::empty()).unwrap(),
        )
        .await;
        assert_eq!(s, 200);
        assert_eq!(v["ok"], true);

        // 无 token 或 ?token= 一律 401
        let (s, _) = call(
            &router,
            HttpRequest::get("/servers?token=tok123")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(s, 401);

        // 正确 X-Agent-Token 放行 GET
        let (s, v) = call(
            &router,
            HttpRequest::get("/servers")
                .header("X-Agent-Token", "tok123")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(s, 200);
        assert_eq!(v["containers"], json!(["r1"]));

        // 只读模式下 POST 返回 403
        let (s, _) = call(
            &router,
            HttpRequest::post("/vars")
                .header("X-Agent-Token", "tok123")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await;
        assert_eq!(s, 403);

        // 写模式下 POST /vars 必须返回 410 Gone (BUG-022)
        let (wctx, _wdir) = test_ctx(true, "tok123");
        wctx.states
            .write()
            .await
            .insert("r1".into(), Arc::new(Mutex::new(RoomState::new("r1"))));
        let wrouter = build_router(wctx);
        let (s, _) = call(
            &wrouter,
            HttpRequest::post("/vars")
                .header("X-Agent-Token", "tok123")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await;
        assert_eq!(s, 410);

        // POST /emptyrestart 正常落盘
        let (s, v) = call(
            &wrouter,
            HttpRequest::post("/emptyrestart")
                .header("X-Agent-Token", "tok123")
                .body(Body::from(r#"{"enabled":false}"#))
                .unwrap(),
        )
        .await;
        assert_eq!(s, 200);
        assert_eq!(v["enabled"], false);
    }

    #[tokio::test]
    async fn auto_cert_generates_valid_tls_and_fingerprint() {
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
        let dir = tempfile::tempdir().unwrap();
        let res = load_or_generate_tls(None, None, Some(dir.path()))
            .unwrap()
            .unwrap();
        assert_eq!(res.1.split(':').count(), 32);
        assert!(dir.path().join("cert.pem").is_file());
        assert!(dir.path().join("key.pem").is_file());
    }

    #[tokio::test]
    async fn backfill_from_real_json_log_file_does_not_deadlock() {
        let (ctx, dir) = test_ctx(false, "tok123");
        let log_file = dir.path().join("container-json.log");
        let sample = concat!(
            "{\"log\":\"Variable Map set to \\\"_2x3_TwoWays_CONQ\\\"\\n\",\"stream\":\"stdout\",\"time\":\"2026-12-25T08:00:01.000000000Z\"}\n",
            "{\"log\":\"Entering in matchmaking state\\n\",\"stream\":\"stdout\",\"time\":\"2026-12-25T08:00:02.000000000Z\"}\n"
        );
        fs::write(&log_file, sample).unwrap();
        let expected_len = sample.len() as u64;

        let st_arc = Arc::new(Mutex::new(RoomState::new("warno-server1")));
        let offset = tokio::time::timeout(
            Duration::from_secs(3),
            apply_initial_log_backfill(
                &ctx,
                "warno-server1",
                &st_arc,
                None,
                Some(&log_file),
                Some("2026-12-25T07:59:59Z"),
                true,
                100,
            ),
        )
        .await
        .expect("json.log backfill must not self-deadlock on RoomState mutex");

        assert_eq!(offset, expected_len);
        let st = st_arc.lock().await;
        assert!(st.log_ok);
        assert!(st.server.container_running);
        assert!(!st.suppress_events);
        assert!(!st.historical);
        assert_eq!(st.server.map, "_2x3_TwoWays_CONQ");
    }

    #[tokio::test]
    async fn states_etag_304_and_long_poll_instant_wakeup() {
        let (ctx, _dir) = test_ctx(false, "tok123");
        ctx.states
            .write()
            .await
            .insert("r1".into(), Arc::new(Mutex::new(RoomState::new("r1"))));
        let router = build_router(ctx.clone());

        // 1) 首次获取 /states 拿到 ETag 与 rev
        let resp1 = router
            .clone()
            .oneshot(
                HttpRequest::get("/states")
                    .header("X-Agent-Token", "tok123")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp1.status(), StatusCode::OK);
        let etag = resp1
            .headers()
            .get(header::ETAG)
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        let rev1: u64 = resp1
            .headers()
            .get("X-Agent-Rev")
            .unwrap()
            .to_str()
            .unwrap()
            .parse()
            .unwrap();

        // 2) 带相同 If-None-Match 且 wait=0 立即回 304 Not Modified
        let resp2 = router
            .clone()
            .oneshot(
                HttpRequest::get("/states")
                    .header("X-Agent-Token", "tok123")
                    .header(header::IF_NONE_MATCH, &etag)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp2.status(), StatusCode::NOT_MODIFIED);

        // 3) 长轮询 wait=5 期间后台 bump_rev，必须在 500ms 内瞬时唤醒返回完整 200
        let ctx_bg = ctx.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            ctx_bg.bump_rev();
        });
        let t0 = Instant::now();
        let resp3 = router
            .clone()
            .oneshot(
                HttpRequest::get(format!("/states?since_rev={rev1}&wait=5"))
                    .header("X-Agent-Token", "tok123")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp3.status(), StatusCode::OK);
        assert!(t0.elapsed() < Duration::from_secs(1));
        let rev3: u64 = resp3
            .headers()
            .get("X-Agent-Rev")
            .unwrap()
            .to_str()
            .unwrap()
            .parse()
            .unwrap();
        assert!(rev3 > rev1);
    }

    #[tokio::test]
    async fn health_exposes_upgrade_capable_and_upgrade_requires_auth() {
        let (ctx, _dir) = test_ctx(true, "tok123");
        let router = build_router(ctx);

        let (s, v) = call(
            &router,
            HttpRequest::get("/health").body(Body::empty()).unwrap(),
        )
        .await;
        assert_eq!(s, 200);
        assert!(v.get("upgrade_capable").is_some_and(Value::is_boolean));
        assert!(
            v.get("instance_id")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty())
        );
        assert!(
            v.get("started_at")
                .and_then(Value::as_i64)
                .is_some_and(|t| t > 0)
        );
        assert!(
            v.get("force_upgrade_capable")
                .is_some_and(Value::is_boolean)
        );

        let (s, _) = call(
            &router,
            HttpRequest::post("/upgrade")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await;
        assert_eq!(s, 401);
    }

    #[tokio::test]
    async fn upgrade_log_requires_auth_and_reads_temp_log_file() {
        let (mut ctx, dir) = test_ctx(false, "tok123");
        let log_path = dir.path().join("warno-upgrade.log");
        let content = (1..=100)
            .map(|i| format!("upgrade-line-{i}"))
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(&log_path, &content).unwrap();
        ctx.upgrade_log_path = Some(log_path);
        let router = build_router(ctx);

        let (s, _) = call(
            &router,
            HttpRequest::get("/upgrade-log")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(s, 401);

        let (s, v) = call(
            &router,
            HttpRequest::get("/upgrade-log?lines=20")
                .header("X-Agent-Token", "tok123")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(s, 200);
        assert_eq!(v["ok"], true);
        assert_eq!(v["exists"], true);
        assert_eq!(v["lines"].as_array().unwrap().len(), 20);
        assert_eq!(v["byte_len"], content.len() as u64);
        assert_eq!(v["lines"][0], "upgrade-line-81");
        assert_eq!(v["lines"][19], "upgrade-line-100");
    }

    #[tokio::test]
    async fn deckpin_set_alliance_only_event_text_uses_alliance_label() {
        let (ctx, _dir) = test_ctx(true, "tok123");
        let st_arc = Arc::new(Mutex::new(RoomState::new("r1")));
        ctx.states.write().await.insert("r1".into(), st_arc.clone());
        let router = build_router(ctx);
        let (s, v) = call(
            &router,
            HttpRequest::post("/deckpin")
                .header("X-Agent-Token", "tok123")
                .body(Body::from(
                    r#"{"container":"r1","action":"set","player_id":"1001","mode":"alliance_only","lock_alliance":1,"actor":"admin"}"#,
                ))
                .unwrap(),
        )
        .await;
        assert_eq!(s, 200, "unexpected response: {v}");
        let st = st_arc.lock().await;
        let event = st.events.iter().rev().find(|e| e["kind"] == "deck_pin_set");
        assert!(event.is_some(), "应产生 deck_pin_set 事件");
        if let Some(event) = event {
            assert_eq!(event["text"], "管理员锁定玩家 1001 阵营（华约）");
        }
    }

    #[test]
    fn inotify_watcher_guard_tracks_active_count_on_drop() {
        let active = Arc::new(AtomicUsize::new(0));
        {
            let _guard = InotifyWatcherGuard::new(active.clone());
            assert_eq!(active.load(Ordering::Relaxed), 1);
        }
        assert_eq!(active.load(Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn health_exposes_inotify_active_as_bool() {
        let (ctx, _dir) = test_ctx(false, "tok123");
        let router = build_router(ctx);
        let (s, v) = call(
            &router,
            HttpRequest::get("/health").body(Body::empty()).unwrap(),
        )
        .await;
        assert_eq!(s, 200);
        assert!(v.get("inotify_active").is_some_and(Value::is_boolean));
    }
}
