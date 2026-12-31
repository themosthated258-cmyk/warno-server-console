//! 公益社区玩家速查库（Cloudflare Workers + D1）异步客户端与去重同步模块。
//!
//! 隐私与工程红线：
//! 1. 仅上传 5 项公开字段（`eugnet_id` / `steam64` / `name` / `site_alias` / `last_seen_at`），
//!    绝不上传玩家 IP、卡组码或服主私有房间名。
//! 2. 每台分发版首次启用时向 `/v1/register` 领取独立随机 `node_id` + `node_token`（`0600` 存盘），
//!    客户端零硬编码共享密钥。
//! 3. 24 小时本地变更去重（有界 10,000 条），同一玩家 24h 内无改名/无新 Steam64 不重复写入 D1。
//! 4. 严格 3 秒硬超时 + 3 次连续失败熔断退避 5 分钟，关闭开关时 0 外网请求，绝不拖慢主面板。

use hyper::http::Method;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};
use tokio::sync::watch;
use warno_core::sync_util::{DEFAULT_BLOCKING_EXEC_TIMEOUT, lock_unpoisoned, run_blocking_bounded};

use crate::agent_client::public_json_request;
use crate::db::now_epoch;
use crate::server::WEB_VERSION;
use crate::stats_db::StatsDB;

/// 默认公益速查库端点（Cloudflare Workers 免费 `*.workers.dev`，不绑定个人主域名）。
pub const DEFAULT_REGISTRY_URL: &str = "https://warno-player-registry.6hx91g0uv.workers.dev";
/// 外调硬超时（3 秒）。
pub const REGISTRY_HTTP_TIMEOUT: Duration = Duration::from_secs(3);
/// 24 小时变更去重窗口（秒）。
pub const DEDUP_WINDOW_SECS: i64 = 86_400;
/// 本地去重表最大容量（有界内存）。
pub const MAX_DEDUP_ENTRIES: usize = 10_000;
/// 每次同步批量上限（与 Worker 端 `MAX_BATCH_ITEMS` 一致）。
pub const SYNC_BATCH_SIZE: usize = 50;
/// 单响应体大小上限（256 KB）。
pub const MAX_REGISTRY_RESP_BYTES: usize = 256 * 1024;
/// 连续失败达到此阈值后熔断冷却（秒）。
const CIRCUIT_OPEN_FAILS: u32 = 3;
const CIRCUIT_COOLDOWN_SECS: u64 = 300;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegistryConfig {
    pub enabled: bool,
    pub site_alias: String,
    #[serde(default)]
    pub endpoint_url: Option<String>,
}

impl Default for RegistryConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            site_alias: String::new(),
            endpoint_url: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct NodeCredentials {
    node_id: String,
    node_token: String,
    endpoint_url: String,
}

#[derive(Debug, Clone, Default)]
struct SyncRuntime {
    degraded: bool,
    last_error: String,
    last_sync_at: Option<f64>,
    last_sync_count: usize,
    total_synced: u64,
    consecutive_fails: u32,
    circuit_until: Option<Instant>,
    lookup_consecutive_fails: u32,
    lookup_circuit_until: Option<Instant>,
}

#[derive(Debug, Clone)]
pub struct RegistryPlayerRow {
    pub eugnet_id: String,
    pub steam64: String,
    pub name: String,
    pub last_seen_at: i64,
}

type DedupMap = HashMap<String, (String, String, i64)>;

#[derive(Clone)]
pub struct RegistrySyncManager {
    config_path: PathBuf,
    creds_path: PathBuf,
    env_url_override: Option<String>,
    config: Arc<StdMutex<RegistryConfig>>,
    creds: Arc<StdMutex<Option<NodeCredentials>>>,
    dedup: Arc<StdMutex<DedupMap>>,
    runtime: Arc<StdMutex<SyncRuntime>>,
    config_lock: Arc<tokio::sync::Mutex<()>>,
    register_lock: Arc<tokio::sync::Mutex<()>>,
    http_timeout: Duration,
}

fn write_json_atomic_0600(path: &Path, text: &str) -> Result<(), String> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建目录失败: {e}"))?;
    }
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("json.{}.{seq}.tmp", std::process::id()));
    fs::write(&tmp, text).map_err(|e| format!("写入临时文件失败: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
    }
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("原子落盘失败: {e}"));
    }
    Ok(())
}

fn sanitize_alias(raw: &str) -> String {
    raw.chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .chars()
        .take(48)
        .collect()
}

fn is_valid_lookup_id(raw: &str) -> bool {
    !raw.is_empty() && raw.len() <= 32 && raw.bytes().all(|b| b.is_ascii_digit())
}

fn default_anonymous_alias(node_id: &str) -> String {
    let suffix: String = node_id.trim_start_matches("nd_").chars().take(4).collect();
    if suffix.is_empty() {
        "服主#0000".to_string()
    } else {
        format!("服主#{suffix}")
    }
}

impl RegistrySyncManager {
    pub fn new(data_root: &Path, demo_mode: bool) -> Self {
        let data_dir = data_root.join("data");
        let config_path = data_dir.join("registry_config.json");
        let creds_path = data_dir.join("registry_node.json");

        let env_url_override = std::env::var("WARNO_REGISTRY_URL")
            .ok()
            .map(|s| s.trim().trim_end_matches('/').to_string())
            .filter(|s| !s.is_empty());

        let env_disabled = std::env::var("WARNO_REGISTRY_ENABLED")
            .ok()
            .map(|s| {
                matches!(
                    s.trim().to_ascii_lowercase().as_str(),
                    "0" | "false" | "off"
                )
            })
            .unwrap_or(false);

        let mut cfg = fs::read_to_string(&config_path)
            .ok()
            .and_then(|s| serde_json::from_str::<RegistryConfig>(&s).ok())
            .unwrap_or_else(|| RegistryConfig {
                // 演示模式或显式环境变量关闭时默认不联网，正式版默认开启且前端可一键关闭
                enabled: !demo_mode && !env_disabled,
                site_alias: String::new(),
                endpoint_url: None,
            });
        if demo_mode || env_disabled {
            cfg.enabled = false;
        }

        let creds = fs::read_to_string(&creds_path)
            .ok()
            .and_then(|s| serde_json::from_str::<NodeCredentials>(&s).ok())
            .filter(|c| !c.node_id.is_empty() && !c.node_token.is_empty());

        Self {
            config_path,
            creds_path,
            env_url_override,
            config: Arc::new(StdMutex::new(cfg)),
            creds: Arc::new(StdMutex::new(creds)),
            dedup: Arc::new(StdMutex::new(HashMap::new())),
            runtime: Arc::new(StdMutex::new(SyncRuntime::default())),
            config_lock: Arc::new(tokio::sync::Mutex::new(())),
            register_lock: Arc::new(tokio::sync::Mutex::new(())),
            http_timeout: REGISTRY_HTTP_TIMEOUT,
        }
    }

    #[cfg(test)]
    pub fn with_endpoint_and_timeout(
        data_root: &Path,
        endpoint_url: &str,
        enabled: bool,
        timeout: Duration,
    ) -> Self {
        let mut mgr = Self::new(data_root, false);
        mgr.env_url_override = Some(endpoint_url.trim_end_matches('/').to_string());
        mgr.http_timeout = timeout;
        lock_unpoisoned(&mgr.config).enabled = enabled;
        mgr
    }

    pub fn effective_endpoint(&self) -> String {
        if let Some(ref u) = self.env_url_override {
            return u.clone();
        }
        let cfg = lock_unpoisoned(&self.config);
        cfg.endpoint_url
            .as_deref()
            .map(|s| s.trim().trim_end_matches('/').to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| DEFAULT_REGISTRY_URL.to_string())
    }

    pub fn is_enabled(&self) -> bool {
        lock_unpoisoned(&self.config).enabled
    }

    pub fn status_snapshot(&self) -> Value {
        let cfg = lock_unpoisoned(&self.config).clone();
        let creds = lock_unpoisoned(&self.creds).clone();
        let rt = lock_unpoisoned(&self.runtime).clone();
        let node_id = creds
            .as_ref()
            .map(|c| c.node_id.clone())
            .unwrap_or_default();
        let effective_alias = if cfg.site_alias.is_empty() {
            default_anonymous_alias(&node_id)
        } else {
            cfg.site_alias.clone()
        };
        json!({
            "enabled": cfg.enabled,
            "site_alias": cfg.site_alias,
            "effective_alias": effective_alias,
            "endpoint_url": self.effective_endpoint(),
            "registered": !node_id.is_empty(),
            "node_id": node_id,
            "degraded": rt.degraded,
            "last_error": rt.last_error,
            "last_sync_at": rt.last_sync_at,
            "last_sync_count": rt.last_sync_count,
            "total_synced": rt.total_synced,
            "consecutive_fails": rt.consecutive_fails,
            "privacy_fields": ["eugnet_id", "steam64", "name", "site_alias", "last_seen_at"],
            "excluded_fields": ["ip", "deck_code", "room_name"],
        })
    }

    pub async fn update_config(
        &self,
        enabled: Option<bool>,
        site_alias: Option<String>,
    ) -> Result<Value, String> {
        let _cfg_guard = self.config_lock.lock().await;
        let updated = {
            let mut cfg = lock_unpoisoned(&self.config).clone();
            if let Some(en) = enabled {
                cfg.enabled = en;
            }
            if let Some(alias) = site_alias {
                cfg.site_alias = sanitize_alias(&alias);
            }
            cfg
        };
        let text = serde_json::to_string_pretty(&updated).map_err(|e| e.to_string())?;
        let p = self.config_path.clone();
        run_blocking_bounded(
            "保存公益社区速查库配置",
            DEFAULT_BLOCKING_EXEC_TIMEOUT,
            move || write_json_atomic_0600(&p, &text),
        )
        .await??;
        *lock_unpoisoned(&self.config) = updated.clone();
        if !updated.enabled {
            let mut rt = lock_unpoisoned(&self.runtime);
            rt.degraded = false;
            rt.last_error.clear();
            rt.consecutive_fails = 0;
            rt.circuit_until = None;
            rt.lookup_consecutive_fails = 0;
            rt.lookup_circuit_until = None;
        }
        Ok(self.status_snapshot())
    }

    fn is_lookup_circuit_open(&self) -> bool {
        let rt = lock_unpoisoned(&self.runtime);
        let now = Instant::now();
        rt.lookup_circuit_until.is_some_and(|u| now < u)
    }

    fn record_lookup_success(&self) {
        let mut rt = lock_unpoisoned(&self.runtime);
        rt.lookup_consecutive_fails = 0;
        rt.lookup_circuit_until = None;
    }

    fn record_lookup_failure(&self) {
        let mut rt = lock_unpoisoned(&self.runtime);
        rt.lookup_consecutive_fails = rt.lookup_consecutive_fails.saturating_add(1);
        if rt.lookup_consecutive_fails >= CIRCUIT_OPEN_FAILS {
            rt.lookup_circuit_until = Some(Instant::now() + Duration::from_secs(60));
        }
    }

    fn record_success(&self, count: usize) {
        let mut rt = lock_unpoisoned(&self.runtime);
        rt.degraded = false;
        rt.last_error.clear();
        rt.consecutive_fails = 0;
        rt.circuit_until = None;
        if count > 0 {
            rt.last_sync_at = Some(now_epoch());
            rt.last_sync_count = count;
            rt.total_synced = rt.total_synced.saturating_add(count as u64);
        }
    }

    fn record_failure(&self, err: &str) {
        let mut rt = lock_unpoisoned(&self.runtime);
        rt.degraded = true;
        rt.last_error = err.chars().take(160).collect();
        rt.consecutive_fails = rt.consecutive_fails.saturating_add(1);
        if rt.consecutive_fails >= CIRCUIT_OPEN_FAILS {
            rt.circuit_until = Some(Instant::now() + Duration::from_secs(CIRCUIT_COOLDOWN_SECS));
        }
    }

    fn is_circuit_open(&self) -> bool {
        let rt = lock_unpoisoned(&self.runtime);
        rt.circuit_until.is_some_and(|until| Instant::now() < until)
    }

    fn cached_credentials_for(&self, endpoint: &str) -> Option<NodeCredentials> {
        let c = lock_unpoisoned(&self.creds).clone()?;
        if c.endpoint_url == endpoint && !c.node_id.is_empty() && !c.node_token.is_empty() {
            Some(c)
        } else {
            None
        }
    }

    async fn ensure_credentials(&self) -> Result<NodeCredentials, String> {
        let endpoint = self.effective_endpoint();
        if let Some(c) = self.cached_credentials_for(&endpoint) {
            return Ok(c);
        }
        let _register_guard = self.register_lock.lock().await;
        let endpoint = self.effective_endpoint();
        if let Some(c) = self.cached_credentials_for(&endpoint) {
            return Ok(c);
        }
        let alias = lock_unpoisoned(&self.config).site_alias.clone();
        let client_hdr = format!("warno-web/{WEB_VERSION}");
        let url = format!("{endpoint}/v1/register");
        let (status, val) = public_json_request(
            Method::POST,
            &url,
            &[("X-Warno-Client", &client_hdr)],
            Some(&json!({ "site_alias": alias })),
            self.http_timeout,
            MAX_REGISTRY_RESP_BYTES,
        )
        .await?;
        if status >= 400 || val.get("ok").and_then(Value::as_bool) != Some(true) {
            let msg = val
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("节点注册失败");
            return Err(format!("HTTP {status}: {msg}"));
        }
        let node_id = val
            .get("node_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let node_token = val
            .get("node_token")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if node_id.is_empty() || node_token.is_empty() {
            return Err("注册响应缺少凭据字段".to_string());
        }
        let creds = NodeCredentials {
            node_id,
            node_token,
            endpoint_url: endpoint,
        };
        *lock_unpoisoned(&self.creds) = Some(creds.clone());
        let text = serde_json::to_string_pretty(&creds).map_err(|e| e.to_string())?;
        let p = self.creds_path.clone();
        match run_blocking_bounded(
            "保存公益速查库节点凭据",
            DEFAULT_BLOCKING_EXEC_TIMEOUT,
            move || write_json_atomic_0600(&p, &text),
        )
        .await
        {
            Ok(Ok(())) => {}
            Ok(Err(e)) | Err(e) => {
                eprintln!("[registry] 保存节点凭据失败: {e}");
            }
        }
        Ok(creds)
    }

    /// 按 24 小时变更去重筛出真正需要同步的公开玩家行（绝不含 IP 或卡组码）。
    pub fn filter_changed_rows(
        &self,
        rows: &[RegistryPlayerRow],
        now_sec: i64,
    ) -> Vec<RegistryPlayerRow> {
        let dedup = lock_unpoisoned(&self.dedup);
        let mut out = Vec::new();
        for r in rows {
            if r.eugnet_id.is_empty() || !r.eugnet_id.bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
            let unchanged = dedup.get(&r.eugnet_id).is_some_and(|(s64, name, ts)| {
                s64 == &r.steam64
                    && name == &r.name
                    && now_sec.saturating_sub(*ts) < DEDUP_WINDOW_SECS
            });
            if !unchanged {
                out.push(r.clone());
            }
        }
        out
    }

    fn mark_synced(&self, rows: &[RegistryPlayerRow], now_sec: i64) {
        let mut dedup = lock_unpoisoned(&self.dedup);
        for r in rows {
            dedup.insert(
                r.eugnet_id.clone(),
                (r.steam64.clone(), r.name.clone(), now_sec),
            );
        }
        if dedup.len() > MAX_DEDUP_ENTRIES {
            let excess = dedup.len().saturating_sub(MAX_DEDUP_ENTRIES);
            let mut oldest: Vec<(String, i64)> = dedup
                .iter()
                .map(|(k, (_, _, ts))| (k.clone(), *ts))
                .collect();
            oldest.sort_by_key(|(_, ts)| *ts);
            for (k, _) in oldest.into_iter().take(excess) {
                dedup.remove(&k);
            }
        }
    }

    /// 执行一轮增量同步；关闭时 0 外网请求，失败时静默降级不抛 panic。
    pub async fn sync_rows(&self, rows: &[RegistryPlayerRow]) -> Result<usize, String> {
        if !self.is_enabled() {
            return Ok(0);
        }
        if self.is_circuit_open() {
            return Err("公益速查库熔断冷却中".to_string());
        }
        let now_sec = now_epoch().round() as i64;
        let pending = self.filter_changed_rows(rows, now_sec);
        if pending.is_empty() {
            return Ok(0);
        }
        let creds = match self.ensure_credentials().await {
            Ok(c) => c,
            Err(e) => {
                self.record_failure(&e);
                return Err(e);
            }
        };
        let endpoint = self.effective_endpoint();
        let site_alias = {
            let a = lock_unpoisoned(&self.config).site_alias.clone();
            if a.is_empty() {
                default_anonymous_alias(&creds.node_id)
            } else {
                a
            }
        };
        let auth_hdr = format!("Bearer {}", creds.node_token);
        let client_hdr = format!("warno-web/{WEB_VERSION}");
        let url = format!("{endpoint}/v1/sync");
        let mut total_ok = 0usize;

        for chunk in pending.chunks(SYNC_BATCH_SIZE) {
            // 严格只序列化 4+1 项公开字段，绝不包含 IP 或卡组
            let items: Vec<Value> = chunk
                .iter()
                .map(|r| {
                    json!({
                        "eugnet_id": r.eugnet_id,
                        "steam64": r.steam64,
                        "name": r.name,
                        "last_seen_at": r.last_seen_at,
                    })
                })
                .collect();
            let payload = json!({
                "site_alias": site_alias,
                "items": items,
            });
            match public_json_request(
                Method::POST,
                &url,
                &[
                    ("Authorization", &auth_hdr),
                    ("X-Warno-Client", &client_hdr),
                ],
                Some(&payload),
                self.http_timeout,
                MAX_REGISTRY_RESP_BYTES,
            )
            .await
            {
                Ok((st, val))
                    if st < 400 && val.get("ok").and_then(Value::as_bool) == Some(true) =>
                {
                    self.mark_synced(chunk, now_sec);
                    total_ok += chunk.len();
                }
                Ok((st, val)) => {
                    let msg = val
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("同步请求被拒绝");
                    let err = format!("HTTP {st}: {msg}");
                    self.record_failure(&err);
                    return Err(err);
                }
                Err(e) => {
                    self.record_failure(&e);
                    return Err(e);
                }
            }
        }
        self.record_success(total_ok);
        Ok(total_ok)
    }

    /// 跨服公益速查（按 EugNetId 或 Steam64）：关闭时不发请求，超时/5xx 静默降级返回 `degraded: true`。
    pub async fn lookup(&self, eugnet_id: Option<&str>, steam64: Option<&str>) -> Value {
        if !self.is_enabled() {
            return json!({
                "ok": true,
                "enabled": false,
                "disabled": true,
                "found": false,
                "server_count": 0,
                "steam64_candidates": [],
                "eugnet_candidates": [],
                "aliases": [],
                "sightings": [],
            });
        }
        let eid = match eugnet_id {
            Some(raw) => {
                if !is_valid_lookup_id(raw) {
                    return json!({
                        "ok": false,
                        "error": "eugnet_id 格式非法：仅允许 1-32 位纯 ASCII 数字",
                    });
                }
                Some(raw)
            }
            None => None,
        };
        let s64 = match steam64 {
            Some(raw) => {
                if !is_valid_lookup_id(raw) {
                    return json!({
                        "ok": false,
                        "error": "steam64 格式非法：仅允许 1-32 位纯 ASCII 数字",
                    });
                }
                Some(raw)
            }
            None => None,
        };
        if eid.is_none() && s64.is_none() {
            return json!({
                "ok": false,
                "error": "请提供 eugnet_id 或 steam64",
            });
        }
        if self.is_lookup_circuit_open() {
            return json!({
                "ok": true,
                "enabled": true,
                "degraded": true,
                "error": "公益速查库处于熔断冷却期，已自动降级",
                "found": false,
                "server_count": 0,
                "steam64_candidates": [],
                "eugnet_candidates": [],
                "aliases": [],
                "sightings": [],
            });
        }
        let creds = match self.ensure_credentials().await {
            Ok(c) => c,
            Err(e) => {
                self.record_lookup_failure();
                return json!({
                    "ok": true,
                    "enabled": true,
                    "degraded": true,
                    "error": format!("公益速查库暂不可达，已自动降级：{e}"),
                    "found": false,
                    "server_count": 0,
                    "steam64_candidates": [],
                    "eugnet_candidates": [],
                    "aliases": [],
                    "sightings": [],
                });
            }
        };
        let endpoint = self.effective_endpoint();
        let query = if let Some(e) = eid {
            format!("eugnet_id={e}")
        } else if let Some(s) = s64 {
            format!("steam64={s}")
        } else {
            String::new()
        };
        let url = format!("{endpoint}/v1/lookup?{query}");
        let auth_hdr = format!("Bearer {}", creds.node_token);
        let client_hdr = format!("warno-web/{WEB_VERSION}");
        match public_json_request(
            Method::GET,
            &url,
            &[
                ("Authorization", &auth_hdr),
                ("X-Warno-Client", &client_hdr),
            ],
            None,
            self.http_timeout,
            MAX_REGISTRY_RESP_BYTES,
        )
        .await
        {
            Ok((st, mut val))
                if st < 400 && val.get("ok").and_then(Value::as_bool) == Some(true) =>
            {
                self.record_lookup_success();
                if let Value::Object(ref mut m) = val {
                    m.insert("enabled".to_string(), Value::Bool(true));
                    m.insert("degraded".to_string(), Value::Bool(false));
                }
                val
            }
            Ok((st, val)) => {
                self.record_lookup_failure();
                let msg = val
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("查询失败");
                let err = format!("HTTP {st}: {msg}");
                json!({
                    "ok": true,
                    "enabled": true,
                    "degraded": true,
                    "error": format!("公益速查库暂时异常，已自动降级：{err}"),
                    "found": false,
                    "server_count": 0,
                    "steam64_candidates": [],
                    "eugnet_candidates": [],
                    "aliases": [],
                    "sightings": [],
                })
            }
            Err(e) => {
                self.record_lookup_failure();
                json!({
                    "ok": true,
                    "enabled": true,
                    "degraded": true,
                    "error": format!("公益速查库请求超时或不可达，已自动降级：{e}"),
                    "found": false,
                    "server_count": 0,
                    "steam64_candidates": [],
                    "eugnet_candidates": [],
                    "aliases": [],
                    "sightings": [],
                })
            }
        }
    }
}

/// 后台定期同步任务（每 120s 增量扫描最近活跃玩家，经 24h 去重后仅上传变化记录；优雅退出响应 shutdown）。
pub fn spawn_registry_sync_loop(
    mgr: RegistrySyncManager,
    stats: Arc<StatsDB>,
    mut shutdown: watch::Receiver<bool>,
) {
    tokio::spawn(async move {
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(30)) => {}
            _ = wait_sd(&mut shutdown) => return,
        }
        let mut tick = tokio::time::interval(Duration::from_secs(120));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = tick.tick() => {
                    if !mgr.is_enabled() {
                        continue;
                    }
                    let st_clone = stats.clone();
                    if let Ok(Ok(rows)) = run_blocking_bounded(
                        "读取近期玩家供公益速查库增量同步",
                        DEFAULT_BLOCKING_EXEC_TIMEOUT,
                        move || st_clone.recent_players_for_registry(200),
                    )
                    .await
                        && let Err(e) = mgr.sync_rows(&rows).await
                    {
                        eprintln!("[registry] 后台增量同步降级跳过: {e}");
                    }
                }
                _ = wait_sd(&mut shutdown) => break,
            }
        }
    });
}

async fn wait_sd(rx: &mut watch::Receiver<bool>) {
    loop {
        if *rx.borrow() {
            return;
        }
        if rx.changed().await.is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::{get, post};
    use axum::{Json, Router};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn disabled_registry_makes_zero_outbound_requests() {
        let dir = tempfile::tempdir().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_c = hits.clone();
        let app = Router::new().fallback(move || {
            let h = hits_c.clone();
            async move {
                h.fetch_add(1, Ordering::SeqCst);
                Json(json!({ "ok": true }))
            }
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let mgr = RegistrySyncManager::with_endpoint_and_timeout(
            dir.path(),
            &format!("http://{addr}"),
            false,
            Duration::from_secs(2),
        );
        let synced = mgr
            .sync_rows(&[RegistryPlayerRow {
                eugnet_id: "1001".to_string(),
                steam64: "76561198000000001".to_string(),
                name: "Alpha".to_string(),
                last_seen_at: 1_700_000_000,
            }])
            .await
            .unwrap();
        assert_eq!(synced, 0);
        let res = mgr.lookup(Some("1001"), None).await;
        assert_eq!(res.get("disabled").and_then(Value::as_bool), Some(true));
        assert_eq!(
            hits.load(Ordering::SeqCst),
            0,
            "关闭后绝不能发出任何外网请求"
        );
    }

    #[tokio::test]
    async fn lookup_rejects_malformed_ids_without_outbound_requests() {
        let dir = tempfile::tempdir().unwrap();
        let mgr = RegistrySyncManager::with_endpoint_and_timeout(
            dir.path(),
            "http://127.0.0.1:9",
            true,
            Duration::from_millis(100),
        );
        let bad_ids = [
            "",
            "12 34",
            " 123",
            "123 ",
            "123&steam64=1",
            "abc",
            "123456789012345678901234567890123",
        ];
        for bad in bad_ids {
            let res = mgr.lookup(Some(bad), None).await;
            assert_eq!(res.get("ok").and_then(Value::as_bool), Some(false));
            assert!(
                res.get("error")
                    .and_then(Value::as_str)
                    .is_some_and(|e| e.contains("格式非法"))
            );
            let res_s64 = mgr.lookup(None, Some(bad)).await;
            assert_eq!(res_s64.get("ok").and_then(Value::as_bool), Some(false));
            assert!(
                res_s64
                    .get("error")
                    .and_then(Value::as_str)
                    .is_some_and(|e| e.contains("格式非法"))
            );
        }
        let no_id = mgr.lookup(None, None).await;
        assert_eq!(no_id.get("ok").and_then(Value::as_bool), Some(false));
    }

    #[tokio::test]
    async fn dedup_24h_and_privacy_fields_and_degrade_on_500_or_timeout() {
        let dir = tempfile::tempdir().unwrap();
        let sync_calls = Arc::new(AtomicUsize::new(0));
        let fail_mode = Arc::new(AtomicUsize::new(0)); // 0=ok, 1=500, 2=slow
        let sync_calls_c = sync_calls.clone();
        let fail_c = fail_mode.clone();

        let app = Router::new()
            .route(
                "/v1/register",
                post(|| async {
                    Json(json!({
                        "ok": true,
                        "node_id": "nd_deadbeef12345678",
                        "node_token": "wt_0123456789abcdef0123456789abcdef0123456789abcdef",
                        "site_alias": "服主#dead"
                    }))
                }),
            )
            .route(
                "/v1/sync",
                post(move |Json(body): Json<Value>| {
                    let sc = sync_calls_c.clone();
                    async move {
                        sc.fetch_add(1, Ordering::SeqCst);
                        // 断言不含任何 IP 或卡组字段
                        let items = body.get("items").and_then(Value::as_array).unwrap();
                        for it in items {
                            let obj = it.as_object().unwrap();
                            assert!(!obj.contains_key("ip"));
                            assert!(!obj.contains_key("last_ip"));
                            assert!(!obj.contains_key("deck"));
                            assert!(!obj.contains_key("deck_code"));
                        }
                        Json(json!({ "ok": true, "accepted": items.len(), "skipped": 0 }))
                    }
                }),
            )
            .route(
                "/v1/lookup",
                get(move || {
                    let fm = fail_c.clone();
                    async move {
                        match fm.load(Ordering::SeqCst) {
                            1 => (
                                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                                Json(json!({ "ok": false, "error": "db down" })),
                            ),
                            2 => {
                                tokio::time::sleep(Duration::from_secs(2)).await;
                                (axum::http::StatusCode::OK, Json(json!({ "ok": true })))
                            }
                            _ => (
                                axum::http::StatusCode::OK,
                                Json(json!({
                                    "ok": true,
                                    "found": true,
                                    "server_count": 2,
                                    "steam64_candidates": [{ "steam64": "76561198000000001", "servers_count": 2, "last_seen_at": 1_700_000_000 }],
                                    "eugnet_candidates": [],
                                    "aliases": ["Alpha"],
                                    "sightings": []
                                })),
                            ),
                        }
                    }
                }),
            );

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let mgr = RegistrySyncManager::with_endpoint_and_timeout(
            dir.path(),
            &format!("http://{addr}"),
            true,
            Duration::from_millis(400),
        );
        let row = RegistryPlayerRow {
            eugnet_id: "1001".to_string(),
            steam64: "76561198000000001".to_string(),
            name: "Alpha".to_string(),
            last_seen_at: 1_700_000_000,
        };
        assert_eq!(mgr.sync_rows(std::slice::from_ref(&row)).await.unwrap(), 1);
        assert_eq!(sync_calls.load(Ordering::SeqCst), 1);

        // 24 小时内相同内容不重复同步
        assert_eq!(mgr.sync_rows(std::slice::from_ref(&row)).await.unwrap(), 0);
        assert_eq!(sync_calls.load(Ordering::SeqCst), 1);

        // 改名后立即增量同步
        let mut renamed = row.clone();
        renamed.name = "Beta".to_string();
        assert_eq!(mgr.sync_rows(&[renamed]).await.unwrap(), 1);
        assert_eq!(sync_calls.load(Ordering::SeqCst), 2);

        // 正常查询
        let ok_res = mgr.lookup(Some("1001"), None).await;
        assert_eq!(ok_res.get("found").and_then(Value::as_bool), Some(true));
        assert_eq!(ok_res.get("degraded").and_then(Value::as_bool), Some(false));

        // 500 故障静默降级
        fail_mode.store(1, Ordering::SeqCst);
        let err_res = mgr.lookup(Some("1001"), None).await;
        assert_eq!(err_res.get("degraded").and_then(Value::as_bool), Some(true));

        // 超时静默降级
        fail_mode.store(2, Ordering::SeqCst);
        let to_res = mgr.lookup(Some("1001"), None).await;
        assert_eq!(to_res.get("degraded").and_then(Value::as_bool), Some(true));
    }
}
