//! 节点运维操作：元表热更新、审计日志、卡组保安/空房重启配置、封禁/地图/永久参数/管理员原子落盘。

use indexmap::IndexMap;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex, RwLock as StdRwLock};
use std::time::{SystemTime, UNIX_EPOCH};
use warno_core::deck::{DivisionMeta, validate_banned};
use warno_core::ini::{
    MapFileFormat, VALID_ID_RE, backup_with_meta, clamp_ban_ts, clean_ban_entries, clean_map_codes,
    parse_ban_file, parse_maps_text, parse_variables_entries, render_admins_file, render_ban_file,
    render_maps_text, sha256_hex, validate_variable_entries, write_text_atomic,
};
use warno_core::models::{BannedUnit, GuardEntry};
use warno_core::sync_util::{lock_unpoisoned, read_unpoisoned, write_unpoisoned};

use crate::state::{RoomState, SharedStates, now_epoch_f64, utc_now_iso};

pub const DEFAULT_AUDIT_PATH: &str = "/var/log/warno-agent-audit.log";
pub const EMPTY_RESTART_IDLE_S: f64 = 300.0;
pub const EMPTY_RESTART_MIN_UPTIME_S: f64 = 60.0;

// ============================================================
//  元表热更新仓库（divisions_meta.json + unit_names.json）
// ============================================================

#[derive(Debug, Clone, Default)]
struct MetaSnapshot {
    pub div_meta: HashMap<u32, DivisionMeta>,
    pub unit_names: HashMap<u32, String>,
    pub div_mtime: Option<SystemTime>,
    pub names_mtime: Option<SystemTime>,
    pub loaded: bool,
}

#[derive(Debug, Clone)]
pub struct MetaStore {
    meta_dir: PathBuf,
    inner: Arc<StdRwLock<MetaSnapshot>>,
}

impl MetaStore {
    pub fn load(meta_dir: PathBuf) -> Self {
        let store = Self {
            meta_dir,
            inner: Arc::new(StdRwLock::new(MetaSnapshot::default())),
        };
        store.reload_if_changed(true);
        store
    }

    fn read_u32_map<T: for<'de> Deserialize<'de>>(
        path: &Path,
    ) -> Result<(HashMap<u32, T>, Option<SystemTime>), String> {
        let mtime = fs::metadata(path).ok().and_then(|m| m.modified().ok());
        let text =
            fs::read_to_string(path).map_err(|e| format!("读取 {} 失败: {e}", path.display()))?;
        let raw: HashMap<String, T> = serde_json::from_str(&text)
            .map_err(|e| format!("解析 {} 失败: {e}", path.display()))?;
        let map = raw
            .into_iter()
            .filter_map(|(k, v)| k.parse::<u32>().ok().map(|id| (id, v)))
            .collect();
        Ok((map, mtime))
    }

    pub fn reload_if_changed(&self, force: bool) -> bool {
        let div_path = self.meta_dir.join("divisions_meta.json");
        let names_path = self.meta_dir.join("unit_names.json");
        let cur_div_mtime = fs::metadata(&div_path).ok().and_then(|m| m.modified().ok());
        let cur_names_mtime = fs::metadata(&names_path)
            .ok()
            .and_then(|m| m.modified().ok());

        if !force {
            let guard = read_unpoisoned(&self.inner);
            if guard.loaded
                && guard.div_mtime == cur_div_mtime
                && guard.names_mtime == cur_names_mtime
            {
                return false;
            }
        }

        let div_res = Self::read_u32_map::<DivisionMeta>(&div_path);
        let names_res = Self::read_u32_map::<String>(&names_path);
        let mut guard = write_unpoisoned(&self.inner);
        match div_res {
            Ok((m, mt)) => {
                guard.div_meta = m;
                guard.div_mtime = mt;
            }
            Err(e) => {
                eprintln!("[agent] 警告: {e}，DIV_META 置空（fail-closed）");
                guard.div_meta.clear();
                guard.div_mtime = cur_div_mtime;
            }
        }
        match names_res {
            Ok((m, mt)) => {
                guard.unit_names = m;
                guard.names_mtime = mt;
            }
            Err(e) => {
                eprintln!("[agent] 警告: {e}，UNIT_NAMES 置空（fail-closed）");
                guard.unit_names.clear();
                guard.names_mtime = cur_names_mtime;
            }
        }
        guard.loaded = true;
        true
    }

    pub fn meta_ok(&self) -> bool {
        let g = read_unpoisoned(&self.inner);
        !g.div_meta.is_empty() && !g.unit_names.is_empty()
    }

    pub fn snapshot_maps(&self) -> (HashMap<u32, DivisionMeta>, HashMap<u32, String>) {
        let g = read_unpoisoned(&self.inner);
        (g.div_meta.clone(), g.unit_names.clone())
    }

    pub fn unit_names_snapshot(&self) -> HashMap<u32, String> {
        let g = read_unpoisoned(&self.inner);
        g.unit_names.clone()
    }

    /// 原子更新元表（供 `POST /meta` 使用，配合 phase 3/4 云端热更新一条龙）。
    pub fn apply_meta_update(
        &self,
        divisions_meta: Option<&Value>,
        unit_names: Option<&Value>,
    ) -> Result<Value, String> {
        if divisions_meta.is_none() && unit_names.is_none() {
            return Err("divisions_meta 或 unit_names 至少提供一项".to_string());
        }
        fs::create_dir_all(&self.meta_dir).map_err(|e| format!("创建元表目录失败: {e}"))?;
        let mut updated = Vec::new();
        if let Some(dm) = divisions_meta {
            let parsed: HashMap<String, DivisionMeta> = serde_json::from_value(dm.clone())
                .map_err(|e| format!("divisions_meta 格式错误: {e}"))?;
            if parsed.is_empty() {
                return Err("divisions_meta 不能为空".to_string());
            }
            let path = self.meta_dir.join("divisions_meta.json");
            let text = serde_json::to_string_pretty(dm).map_err(|e| e.to_string())?;
            write_text_atomic(&path, &text).map_err(|e| e.to_string())?;
            updated.push("divisions_meta.json");
        }
        if let Some(un) = unit_names {
            let parsed: HashMap<String, String> = serde_json::from_value(un.clone())
                .map_err(|e| format!("unit_names 格式错误: {e}"))?;
            if parsed.is_empty() {
                return Err("unit_names 不能为空".to_string());
            }
            let path = self.meta_dir.join("unit_names.json");
            let text = serde_json::to_string_pretty(un).map_err(|e| e.to_string())?;
            write_text_atomic(&path, &text).map_err(|e| e.to_string())?;
            updated.push("unit_names.json");
        }
        self.reload_if_changed(true);
        let (dm, un) = self.snapshot_maps();
        Ok(json!({
            "ok": true,
            "updated": updated,
            "divisions_count": dm.len(),
            "units_count": un.len(),
        }))
    }
}

// ============================================================
//  审计日志
// ============================================================

#[derive(Debug, Clone)]
pub struct AuditLogger {
    path: PathBuf,
    lock: Arc<StdMutex<()>>,
}

impl AuditLogger {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            lock: Arc::new(StdMutex::new(())),
        }
    }

    pub fn from_env() -> Self {
        let p = std::env::var("WARNO_AGENT_AUDIT")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_AUDIT_PATH.to_string());
        Self::new(PathBuf::from(p))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn record(&self, action: &str, detail: Value) {
        let mut obj = serde_json::Map::new();
        obj.insert("at".into(), json!(utc_now_iso()));
        obj.insert("action".into(), json!(action));
        if let Value::Object(map) = detail {
            for (k, v) in map {
                obj.insert(k, v);
            }
        }
        let line = Value::Object(obj).to_string();
        println!("[audit] {line}");
        let _guard = lock_unpoisoned(&self.lock);
        if let Ok(mut f) = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
        {
            use std::io::Write;
            let _ = writeln!(f, "{line}");
        }
    }

    pub fn tail(&self, lines: usize) -> Vec<String> {
        let limit = lines.clamp(1, 2000);
        let Ok(content) = fs::read_to_string(&self.path) else {
            return Vec::new();
        };
        let all: Vec<String> = content.lines().map(ToString::to_string).collect();
        let skip = all.len().saturating_sub(limit);
        all.into_iter().skip(skip).collect()
    }
}

// ============================================================
//  deck_guard.json / empty_restart.json
// ============================================================

pub fn load_guard_cfg(path: &Path) -> IndexMap<String, Value> {
    let Ok(text) = fs::read_to_string(path) else {
        return IndexMap::new();
    };
    serde_json::from_str::<IndexMap<String, Value>>(&text).unwrap_or_default()
}

pub fn save_guard_cfg(path: &Path, cfg: &IndexMap<String, Value>) -> Result<(), String> {
    let text = serde_json::to_string_pretty(cfg).map_err(|e| e.to_string())?;
    write_text_atomic(path, &format!("{text}\n")).map_err(|e| e.to_string())
}

pub fn validate_guard_entry(
    entry: &Value,
    unit_names: &HashMap<u32, String>,
) -> Result<GuardEntry, String> {
    let Some(obj) = entry.as_object() else {
        return Err("enabled 必须是布尔".to_string());
    };
    let Some(enabled) = obj.get("enabled").and_then(Value::as_bool) else {
        return Err("enabled 必须是布尔".to_string());
    };
    let Some(raw_banned) = obj.get("banned").and_then(Value::as_array) else {
        return Err("banned 必须是数组".to_string());
    };
    let mut banned = Vec::with_capacity(raw_banned.len());
    for item in raw_banned {
        let Some(bobj) = item.as_object() else {
            return Err("banned 条目格式错误".to_string());
        };
        let Some(id) = bobj.get("id").and_then(Value::as_i64) else {
            return Err("banned 条目 id 必须是整数".to_string());
        };
        let Some(name) = bobj.get("name").and_then(Value::as_str) else {
            return Err("banned 条目 name 必须是字符串".to_string());
        };
        banned.push(BannedUnit {
            id,
            name: name.to_string(),
        });
    }
    if enabled && banned.is_empty() {
        return Err("黑名单为空时不能启用卡组保安".to_string());
    }
    if !banned.is_empty() {
        validate_banned(&banned, Some(unit_names)).map_err(|e| e.to_string())?;
    }
    Ok(GuardEntry { enabled, banned })
}

pub async fn apply_guard_cfg(cfg_path: &Path, states: &SharedStates, meta: &MetaStore) {
    let cfg = load_guard_cfg(cfg_path);
    let meta_ok = meta.meta_ok();
    let unit_names = meta.unit_names_snapshot();
    if !meta_ok {
        eprintln!("[agent] 警告: 元表或单位名缺失，卡组保安全部强制关闭(enabled=False)");
    }
    let rooms: Vec<(String, _)> = {
        let g = states.read().await;
        g.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
    };
    for (name, st_arc) in rooms {
        let mut st = st_arc.lock().await;
        if let Some(raw_entry) = cfg.get(&name)
            && let Ok(parsed) = validate_guard_entry(raw_entry, &unit_names)
        {
            st.guard = parsed;
        }
        if !meta_ok {
            st.guard.enabled = false;
        }
    }
}

pub fn load_empty_restart_cfg(path: &Path) -> bool {
    let Ok(text) = fs::read_to_string(path) else {
        return true;
    };
    serde_json::from_str::<Value>(&text)
        .ok()
        .and_then(|v| v.get("enabled").and_then(Value::as_bool))
        .unwrap_or(true)
}

pub fn save_empty_restart_cfg(path: &Path, enabled: bool) -> Result<(), String> {
    let text = json!({ "enabled": enabled }).to_string();
    write_text_atomic(path, &format!("{text}\n")).map_err(|e| e.to_string())
}

// ============================================================
//  settings 目录内的文件读写（variables / maps / bans / admins）
// ============================================================

pub fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn resolve_maps_file(settings_dir: &Path) -> (PathBuf, &'static str, MapFileFormat) {
    let txt = settings_dir.join("maps.txt");
    if txt.exists() {
        return (txt, "maps.txt", MapFileFormat::Bare);
    }
    let ini = settings_dir.join("maps.ini");
    if ini.exists() {
        return (ini, "maps.ini", MapFileFormat::Kv);
    }
    (txt, "maps.txt", MapFileFormat::Bare)
}

pub fn read_variables_from_dir(settings_dir: &Path) -> IndexMap<String, String> {
    let path = settings_dir.join("variables.ini");
    let Ok(raw) = fs::read_to_string(path) else {
        return IndexMap::new();
    };
    let (entries, _) = parse_variables_entries(&raw);
    entries.into_iter().map(|e| (e.key, e.value)).collect()
}

pub fn apply_settings_ini_to_state(st: &mut RoomState, settings_dir: &Path, only_missing: bool) {
    let ini = read_variables_from_dir(settings_dir);
    if ini.is_empty() {
        return;
    }
    st.ini_settings = ini.clone();
    for (k, v) in ini {
        if k == "Password" {
            let plain = crate::parser::normalize_password_plain(&v, false);
            if !only_missing
                || (!st.server.settings.contains_key("Password")
                    && st.server.password_plain.is_empty())
            {
                st.server.settings.insert(
                    "Password".to_string(),
                    if plain.is_empty() {
                        String::new()
                    } else {
                        "已设置".to_string()
                    },
                );
                st.server.password_set = !plain.is_empty();
                st.server.password_plain = plain;
            }
            continue;
        }
        if let Some(cur) = st.server.settings.get(&k)
            && !v.is_empty()
            && (cur.contains('[') || cur.contains(']'))
            && cur != &v
            && cur.replace(['[', ']'], "") == v
        {
            st.server.settings.insert(k, v);
            continue;
        }
        if only_missing && st.server.settings.contains_key(&k) {
            continue;
        }
        st.server.settings.insert(k, v);
    }
}

pub fn read_maps_from_dir(
    settings_dir: &Path,
) -> Result<(Vec<String>, &'static str, MapFileFormat), String> {
    let (path, fname, _default_fmt) = resolve_maps_file(settings_dir);
    if !path.exists() {
        return Err(format!("{fname} 不存在"));
    }
    let text = fs::read_to_string(&path).map_err(|e| e.to_string())?;
    let (codes, detected) = parse_maps_text(&text);
    Ok((codes, fname, detected))
}

pub fn apply_maps_ini_to_state(
    st: &mut RoomState,
    settings_dir: &Path,
    only_missing: bool,
) -> bool {
    match read_maps_from_dir(settings_dir) {
        Ok((codes, fname, _fmt)) => {
            if only_missing && !st.server.rotation.is_empty() {
                st.server.rotation_source = fname.to_string();
                st.server.maps_file = fname.to_string();
                return true;
            }
            let changed = st.server.rotation != codes;
            st.server.rotation = codes;
            st.server.rotation_source = fname.to_string();
            st.server.maps_file = fname.to_string();
            st.server.maps_ini_ok = true;
            st.server.maps_ini_error.clear();
            let now = now_epoch_f64();
            st.server.maps_ini_at = Some(now);
            if changed {
                st.server.rotation_at = Some(now);
            }
            true
        }
        Err(err) => {
            st.server.maps_ini_ok = false;
            st.server.maps_ini_error = err;
            false
        }
    }
}

pub fn op_get_variables_dir(settings_dir: Option<&Path>) -> Result<Value, String> {
    let Some(dir) = settings_dir else {
        return Ok(json!({
            "ok": true, "exists": false, "entries": [], "sha256": "",
            "writable": false, "path": "", "mtime": null, "warnings": []
        }));
    };
    let path = dir.join("variables.ini");
    let writable = dir.is_dir()
        && fs::metadata(dir)
            .map(|m| !m.permissions().readonly())
            .unwrap_or(false);
    let raw = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(json!({
                "ok": true, "exists": false, "entries": [], "sha256": "",
                "writable": writable, "path": path.to_string_lossy(), "mtime": null, "warnings": []
            }));
        }
        Err(e) => return Err(format!("读取 variables.ini 失败: {e}")),
    };
    let text = String::from_utf8_lossy(&raw);
    let (entries, warnings) = parse_variables_entries(&text);
    let entries_json: Vec<Value> = entries
        .into_iter()
        .map(|e| json!({ "key": e.key, "value": e.value, "quoted": e.quoted }))
        .collect();
    let mtime = fs::metadata(&path)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs_f64());
    Ok(json!({
        "ok": true,
        "exists": true,
        "entries": entries_json,
        "sha256": sha256_hex(&raw),
        "writable": writable,
        "path": path.to_string_lossy(),
        "mtime": mtime,
        "warnings": warnings,
    }))
}

pub fn op_set_variables_dir(
    room: &str,
    settings_dir: &Path,
    raw_entries: &[(String, String)],
    expected_sha256: Option<&str>,
    actor: &str,
) -> (u16, Value) {
    let validated = match validate_variable_entries(raw_entries) {
        Ok(v) => v,
        Err(e) => return (400, json!({ "ok": false, "error": e.to_string() })),
    };

    let path = settings_dir.join("variables.ini");
    let (exists, cur_sha) = match fs::read(&path) {
        Ok(bytes) => (true, sha256_hex(&bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (false, String::new()),
        Err(e) => {
            return (
                400,
                json!({ "ok": false, "error": format!("读取 variables.ini 失败: {e}") }),
            );
        }
    };
    let exp = expected_sha256.unwrap_or("").trim();
    if !exp.is_empty() && exp != cur_sha {
        return (
            409,
            json!({
                "ok": false,
                "code": "conflict",
                "error": "variables.ini 已被其他操作修改，请刷新后重试",
                "current_sha256": cur_sha,
            }),
        );
    }

    let backup = if exists {
        match backup_with_meta(&path, 20, actor, "修改永久配置") {
            Ok(name) => name,
            Err(e) => {
                return (
                    400,
                    json!({ "ok": false, "error": format!("备份 variables.ini 失败: {e}") }),
                );
            }
        }
    } else {
        String::new()
    };

    if let Err(e) = write_text_atomic(&path, &validated.rendered) {
        return (
            400,
            json!({ "ok": false, "error": format!("写入 variables.ini 失败: {e}") }),
        );
    }

    let new_sha = sha256_hex(validated.rendered.as_bytes());
    (
        200,
        json!({
            "ok": true,
            "action": "variables",
            "source": "agent",
            "room": room,
            "path": path.to_string_lossy(),
            "sha256": new_sha,
            "count": validated.entries.len(),
            "auto_quoted_keys": validated.auto_quoted_keys,
            "unknown_keys": validated.unknown_keys,
            "warnings": validated.warnings,
            "backup": backup,
            "note": "改完要重启房间才生效",
        }),
    )
}

pub fn op_maps_dir(
    settings_dir: &Path,
    codes: &[String],
    expect: Option<&[String]>,
    confirm_drop: bool,
    actor: &str,
) -> (u16, Value) {
    let (path, fname, _default_fmt) = resolve_maps_file(settings_dir);
    let new_codes = match clean_map_codes(codes) {
        Ok(c) => c,
        Err(e) => return (400, json!({ "ok": false, "error": e.to_string() })),
    };

    let exists = path.exists();
    let mut current = Vec::new();
    let mut write_fmt = if fname == "maps.ini" {
        MapFileFormat::Kv
    } else {
        MapFileFormat::Bare
    };
    if exists {
        let text = match fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) => {
                return (
                    400,
                    json!({
                        "ok": false,
                        "code": "read_failed",
                        "maps_file": fname,
                        "error": format!("现有 {fname} 读取失败，为避免覆盖已拒绝写入：{e}"),
                    }),
                );
            }
        };
        let (parsed_codes, detected) = parse_maps_text(&text);
        current = parsed_codes;
        write_fmt = if fname == "maps.ini" || detected == MapFileFormat::Kv {
            MapFileFormat::Kv
        } else {
            MapFileFormat::Bare
        };
    }

    if let Some(exp) = expect
        && exp != current.as_slice()
    {
        return (
            409,
            json!({
                "ok": false,
                "code": "conflict",
                "maps_file": fname,
                "error": "服务器上的轮换池已经变了，请刷新后再保存",
                "current": current,
            }),
        );
    }

    let dropped: Vec<String> = current
        .iter()
        .filter(|c| !new_codes.contains(c))
        .cloned()
        .collect();
    if !dropped.is_empty() && !confirm_drop && expect.is_some() {
        let sample = dropped
            .iter()
            .take(3)
            .cloned()
            .collect::<Vec<_>>()
            .join("、");
        return (
            409,
            json!({
                "ok": false,
                "code": "would_drop",
                "maps_file": fname,
                "error": format!("新列表会移除现有 {} 张地图（{sample}），确认要覆盖请再次提交", dropped.len()),
                "current": current,
                "dropped": dropped,
            }),
        );
    }

    let text = render_maps_text(&new_codes, write_fmt);
    let backup = if exists {
        match backup_with_meta(&path, 20, actor, "修改地图池") {
            Ok(name) => name,
            Err(e) => {
                return (
                    400,
                    json!({ "ok": false, "maps_file": fname, "error": format!("备份 {fname} 失败: {e}") }),
                );
            }
        }
    } else {
        String::new()
    };
    if let Err(e) = write_text_atomic(&path, &text) {
        return (
            400,
            json!({ "ok": false, "maps_file": fname, "error": e.to_string() }),
        );
    }
    (
        200,
        json!({
            "ok": true,
            "error": "",
            "count": new_codes.len(),
            "maps": new_codes,
            "previous": current,
            "dropped": dropped,
            "maps_file": fname,
            "created": !exists,
            "backup": backup,
        }),
    )
}

pub fn op_bans_dir(settings_dir: &Path) -> Value {
    let path = settings_dir.join("banned_clients.ini");
    let text = match fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return json!({ "ok": true, "bans": {}, "path": path.to_string_lossy() });
        }
        Err(e) => return json!({ "ok": false, "error": e.to_string() }),
    };
    let (bans, _) = parse_ban_file(&text);
    json!({ "ok": true, "bans": bans, "path": path.to_string_lossy() })
}

pub fn op_ban_dir(
    settings_dir: &Path,
    ids: &[String],
    hours: f64,
    now_epoch: i64,
    actor: &str,
) -> Result<i64, String> {
    let end = clamp_ban_ts(now_epoch + (hours * 3600.0).round_ties_even() as i64);
    let path = settings_dir.join("banned_clients.ini");
    let text = match fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("读取失败: {e}")),
    };
    let (raw_bans, _) = parse_ban_file(&text);
    let mut bans = clean_ban_entries(&raw_bans, now_epoch).bans;
    for id in ids {
        bans.insert(id.clone(), end.to_string());
    }
    backup_with_meta(&path, 20, actor, "封禁写入")
        .map_err(|e| format!("备份 banned_clients.ini 失败: {e}"))?;
    write_text_atomic(&path, &render_ban_file(&bans)).map_err(|e| format!("写入失败: {e}"))?;
    Ok(end)
}

pub fn op_unban_dir(settings_dir: &Path, ids: &[String], actor: &str) -> Result<usize, String> {
    let path = settings_dir.join("banned_clients.ini");
    let text = match fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err("没有封禁文件".to_string());
        }
        Err(e) => return Err(format!("读取失败: {e}")),
    };
    let (mut bans, _) = parse_ban_file(&text);
    let mut hit = 0usize;
    for id in ids {
        if bans.shift_remove(id).is_some() {
            hit += 1;
        }
    }
    if hit == 0 {
        return Err("名单里没有这几个 ID".to_string());
    }
    backup_with_meta(&path, 20, actor, "解封写入")
        .map_err(|e| format!("备份 banned_clients.ini 失败: {e}"))?;
    write_text_atomic(&path, &render_ban_file(&bans)).map_err(|e| format!("写入失败: {e}"))?;
    Ok(hit)
}

#[allow(clippy::too_many_arguments)]
pub fn op_ban_sync_dirs(
    room_dirs: &IndexMap<String, Option<PathBuf>>,
    add_ids: &[String],
    remove_ids: &[String],
    hours: f64,
    merge_all: bool,
    add_map: &IndexMap<String, i64>,
    now_epoch: i64,
    actor: &str,
) -> (Value, Vec<String>) {
    let end = if add_ids.is_empty() {
        0
    } else {
        clamp_ban_ts(now_epoch + (hours * 3600.0).round_ties_even() as i64)
    };
    let rem_set: HashSet<&str> = remove_ids.iter().map(String::as_str).collect();
    let mut extra_map = IndexMap::new();
    for (k, &v) in add_map {
        let sk = k.trim();
        if sk.is_empty() || !sk.bytes().all(|b| b.is_ascii_digit()) || rem_set.contains(sk) {
            continue;
        }
        let ts = clamp_ban_ts(v);
        if ts > now_epoch {
            extra_map.insert(sk.to_string(), ts);
        }
    }

    let mut expired_pruned = 0usize;
    let mut clamped_overflow = 0usize;
    let mut comments_stripped = 0usize;
    let mut per_room: IndexMap<String, IndexMap<String, String>> = IndexMap::new();
    let mut results: IndexMap<String, String> = IndexMap::new();

    for (room, dir_opt) in room_dirs {
        let Some(dir) = dir_opt else {
            results.insert(room.clone(), "找不到 settings 目录".to_string());
            continue;
        };
        let path = dir.join("banned_clients.ini");
        let text = match fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => {
                results.insert(room.clone(), format!("读取失败: {e}"));
                continue;
            }
        };
        let (raw, comments) = parse_ban_file(&text);
        comments_stripped += comments.len();
        let cleaned = clean_ban_entries(&raw, now_epoch);
        expired_pruned += cleaned.expired_pruned;
        clamped_overflow += cleaned.clamped_overflow;
        per_room.insert(room.clone(), cleaned.bans);
    }

    let mut dirty_rooms = Vec::new();
    let total_bans: usize;

    if merge_all {
        let mut merged: IndexMap<String, String> = IndexMap::new();
        for bans in per_room.values() {
            for (pid, ts_s) in bans {
                let ts = ts_s.parse::<i64>().unwrap_or(0);
                let prev = merged
                    .get(pid)
                    .and_then(|s| s.parse::<i64>().ok())
                    .unwrap_or(0);
                if ts > prev {
                    merged.insert(pid.clone(), ts.to_string());
                }
            }
        }
        for pid in add_ids {
            let prev = merged
                .get(pid)
                .and_then(|s| s.parse::<i64>().ok())
                .unwrap_or(0);
            if end > prev {
                merged.insert(pid.clone(), end.to_string());
            }
        }
        for (pid, &ts) in &extra_map {
            let prev = merged
                .get(pid)
                .and_then(|s| s.parse::<i64>().ok())
                .unwrap_or(0);
            if ts > prev {
                merged.insert(pid.clone(), ts.to_string());
            }
        }
        for pid in remove_ids {
            merged.shift_remove(pid);
        }
        total_bans = merged.len();
        let payload = render_ban_file(&merged);
        for room in per_room.keys() {
            let Some(dir) = room_dirs.get(room).and_then(|o| o.as_ref()) else {
                results.insert(room.clone(), "未找到房间配置目录".to_string());
                continue;
            };
            let path = dir.join("banned_clients.ini");
            if let Err(e) = backup_with_meta(&path, 20, actor, "全服封禁同步") {
                results.insert(room.clone(), format!("备份 banned_clients.ini 失败: {e}"));
                continue;
            }
            match write_text_atomic(&path, &payload) {
                Ok(()) => {
                    results.insert(room.clone(), "ok".to_string());
                    dirty_rooms.push(room.clone());
                }
                Err(e) => {
                    results.insert(room.clone(), format!("写入失败: {e}"));
                }
            }
        }
    } else {
        let mut seen = HashSet::new();
        for (room, mut cur) in per_room {
            for pid in add_ids {
                let prev = cur
                    .get(pid)
                    .and_then(|s| s.parse::<i64>().ok())
                    .unwrap_or(0);
                if end > prev {
                    cur.insert(pid.clone(), end.to_string());
                }
            }
            for (pid, &ts) in &extra_map {
                let prev = cur
                    .get(pid)
                    .and_then(|s| s.parse::<i64>().ok())
                    .unwrap_or(0);
                if ts > prev {
                    cur.insert(pid.clone(), ts.to_string());
                }
            }
            for pid in remove_ids {
                cur.shift_remove(pid);
            }
            seen.extend(cur.keys().cloned());
            let Some(dir) = room_dirs.get(&room).and_then(|o| o.as_ref()) else {
                results.insert(room, "未找到房间配置目录".to_string());
                continue;
            };
            let path = dir.join("banned_clients.ini");
            if let Err(e) = backup_with_meta(&path, 20, actor, "全服封禁同步") {
                results.insert(room, format!("备份 banned_clients.ini 失败: {e}"));
                continue;
            }
            match write_text_atomic(&path, &render_ban_file(&cur)) {
                Ok(()) => {
                    results.insert(room.clone(), "ok".to_string());
                    dirty_rooms.push(room);
                }
                Err(e) => {
                    results.insert(room, format!("写入失败: {e}"));
                }
            }
        }
        total_bans = seen.len();
    }

    let ok = !results.is_empty() && results.values().all(|v| v == "ok");
    (
        json!({
            "ok": ok,
            "action": "ban_sync",
            "total_bans": total_bans,
            "expired_pruned": expired_pruned,
            "clamped_overflow": clamped_overflow,
            "comments_stripped": comments_stripped,
            "end_timestamp": end,
            "merge_all": merge_all,
            "add_map_applied": !extra_map.is_empty(),
            "results": results,
        }),
        dirty_rooms,
    )
}

pub fn op_admins_dir(
    settings_dir: &Path,
    entries: &IndexMap<String, String>,
    actor: &str,
) -> Value {
    let text = match render_admins_file(entries) {
        Ok(t) => t,
        Err(e) => return json!({ "ok": false, "error": e.to_string() }),
    };
    let path = settings_dir.join("admins.ini");
    let backup = match backup_with_meta(&path, 20, actor, "修改管理员") {
        Ok(b) => b,
        Err(e) => {
            return json!({ "ok": false, "error": format!("备份 admins.ini 失败: {e}"), "count": 0 });
        }
    };
    match write_text_atomic(&path, &text) {
        Ok(()) => json!({ "ok": true, "error": "", "count": entries.len(), "backup": backup }),
        Err(e) => json!({ "ok": false, "error": e.to_string(), "count": 0 }),
    }
}

pub fn validate_ids(ids: &[String]) -> Result<Vec<String>, String> {
    if ids.is_empty() {
        return Err("ids 必须是非空数组".to_string());
    }
    let out: Vec<String> = ids.iter().map(|s| s.trim().to_string()).collect();
    if let Some(bad) = out.iter().find(|i| !VALID_ID_RE.is_match(i)) {
        return Err(format!("玩家 ID 不合法: {bad}"));
    }
    Ok(out)
}

/// BUG-025：仅当 `EMPTY_RESTART_ENABLED`、`st.dirty`、`rcon_online == Some([])`、
/// 连续空房 >= 300s 且容器 uptime >= 60s 时才触发自动重启。
pub fn should_empty_restart(
    st: &mut RoomState,
    empty_restart_enabled: bool,
    now: f64,
    container_uptime_s: Option<f64>,
) -> bool {
    if !empty_restart_enabled || !st.dirty {
        st.empty_since = None;
        return false;
    }
    let Some(ref online) = st.rcon_online else {
        st.empty_since = None;
        return false;
    };
    if !online.is_empty() {
        st.empty_since = None;
        return false;
    }
    let since = *st.empty_since.get_or_insert(now);
    if now - since < EMPTY_RESTART_IDLE_S {
        return false;
    }
    if let Some(up) = container_uptime_s
        && up < EMPTY_RESTART_MIN_UPTIME_S
    {
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_and_variables_and_bans_ops() {
        let dir = tempfile::tempdir().unwrap();
        let (code, body) = op_set_variables_dir(
            "r1",
            dir.path(),
            &[
                ("ServerName".into(), "A = B".into()),
                ("LoadingTimeMax".into(), "120".into()),
            ],
            None,
            "tester",
        );
        assert_eq!(code, 200);
        let sha = body["sha256"].as_str().unwrap().to_string();

        // 乐观锁冲突 409
        let (code409, b409) = op_set_variables_dir(
            "r1",
            dir.path(),
            &[("LoadingTimeMax".into(), "90".into())],
            Some("deadbeef"),
            "tester",
        );
        assert_eq!(code409, 409);
        assert_eq!(b409["code"], "conflict");

        // 正确 sha256 通过
        let (code2, _) = op_set_variables_dir(
            "r1",
            dir.path(),
            &[("LoadingTimeMax".into(), "90".into())],
            Some(&sha),
            "tester",
        );
        assert_eq!(code2, 200);

        // maps.txt 创建 + 冲突 409 + would_drop 409 + 确认覆盖 200
        let (mc1, _) = op_maps_dir(
            dir.path(),
            &["_Map_One".into(), "_Map_Two".into()],
            None,
            false,
            "tester",
        );
        assert_eq!(mc1, 200);
        let (mc_conflict, b_cf) = op_maps_dir(
            dir.path(),
            &["_Map_One".into()],
            Some(&["_Wrong".into()]),
            false,
            "tester",
        );
        assert_eq!(mc_conflict, 409);
        assert_eq!(b_cf["code"], "conflict");
        let (mc_drop, b_dp) = op_maps_dir(
            dir.path(),
            &["_Map_One".into()],
            Some(&["_Map_One".into(), "_Map_Two".into()]),
            false,
            "tester",
        );
        assert_eq!(mc_drop, 409);
        assert_eq!(b_dp["code"], "would_drop");
        let (mc_ok, _) = op_maps_dir(
            dir.path(),
            &["_Map_One".into()],
            Some(&["_Map_One".into(), "_Map_Two".into()]),
            true,
            "tester",
        );
        assert_eq!(mc_ok, 200);

        // ban / unban
        op_ban_dir(
            dir.path(),
            &["12345".into()],
            999999.0,
            1_760_000_000,
            "tester",
        )
        .unwrap();
        let bans_val = op_bans_dir(dir.path());
        assert_eq!(bans_val["bans"]["12345"], "2147483647");
        assert_eq!(
            op_unban_dir(dir.path(), &["12345".into()], "tester").unwrap(),
            1
        );
    }

    #[test]
    fn empty_restart_respects_bug025() {
        let mut st = RoomState::new("r1");
        st.dirty = true;
        st.rcon_online = None;
        assert!(!should_empty_restart(&mut st, true, 1000.0, Some(600.0)));
        st.rcon_online = Some(vec![]);
        assert!(!should_empty_restart(&mut st, true, 1000.0, Some(600.0)));
        assert!(!should_empty_restart(&mut st, true, 1299.0, Some(600.0)));
        assert!(should_empty_restart(&mut st, true, 1301.0, Some(600.0)));
        assert!(!should_empty_restart(&mut st, false, 1500.0, Some(600.0)));
    }
}
