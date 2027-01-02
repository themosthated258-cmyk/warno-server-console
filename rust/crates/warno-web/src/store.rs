//! 房间状态聚合、400 条环形事件队列、多节点独立轮询与密码跨通道同步（对齐 `web/warno_web.py`）。

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::{Arc, RwLock};
use std::time::Duration;
use tokio::sync::Notify;
use warno_core::deck::DeckEngine;
use warno_core::sync_util::{
    DEFAULT_BLOCKING_EXEC_TIMEOUT, read_unpoisoned, run_blocking_bounded, write_unpoisoned,
};

use crate::agent_client::{AgentClient, DEFAULT_AGENT_TIMEOUT_S, StatesPollResult};
use crate::db::{AuthDB, now_epoch, room_in_scope};
use crate::stats_db::{DEFAULT_RETENTION_DAYS, MatchRecordInput, PlayerSighting, StatsDB};

pub const RING_SIZE: usize = 400;
pub const MIN_AGENT_VERSION: &str = "0.1.0";
pub const REC_AGENT_VERSION: &str = "0.2.4";

#[derive(Debug, Clone)]
pub struct SiteConfig {
    pub site_id: String,
    pub group_name: String,
    pub client: AgentClient,
}

pub fn load_config_sites(config_path: &Path) -> Result<Vec<SiteConfig>, String> {
    let raw = std::fs::read_to_string(config_path)
        .map_err(|e| format!("读取配置文件失败 ({}): {e}", config_path.display()))?;
    let val: Value =
        serde_json::from_str(&raw).map_err(|e| format!("解析配置文件 JSON 失败: {e}"))?;
    let groups = val
        .get("groups")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let mut sites = Vec::new();
    let mut name_counts: HashMap<String, usize> = HashMap::new();

    for group in groups {
        let gname = group
            .get("name")
            .or_else(|| group.get("id"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let servers = group
            .get("servers")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for srv in servers {
            let url = srv
                .get("agent_url")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if url.is_empty() {
                continue;
            }
            let token = srv.get("agent_token").and_then(Value::as_str).unwrap_or("");
            let fp = srv
                .get("agent_fingerprint")
                .and_then(Value::as_str)
                .unwrap_or("");
            let base_name = srv
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(|s| s.trim().to_string())
                .or_else(|| {
                    srv.get("id").and_then(|v| {
                        v.as_str()
                            .map(|s| s.trim().to_string())
                            .or_else(|| v.as_i64().map(|n| n.to_string()))
                    })
                })
                .unwrap_or_else(|| url.to_string());

            let cnt = name_counts.entry(base_name.clone()).or_insert(0);
            *cnt += 1;
            let site_id = if *cnt == 1 {
                base_name
            } else {
                format!("{base_name}#{cnt}")
            };

            let client = AgentClient::new(url, token, fp, DEFAULT_AGENT_TIMEOUT_S)?;
            sites.push(SiteConfig {
                site_id,
                group_name: gname.clone(),
                client,
            });
        }
    }
    Ok(sites)
}

fn parse_ver_tuple(v: &str) -> (u32, u32, u32) {
    let mut parts = v
        .trim()
        .trim_start_matches('v')
        .split('.')
        .map(|p| p.parse::<u32>().unwrap_or(0));
    (
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
    )
}

pub fn agent_version_warning(ver: &str) -> String {
    if ver.trim().is_empty() {
        return String::new();
    }
    let cur = parse_ver_tuple(ver);
    if cur < parse_ver_tuple(MIN_AGENT_VERSION) {
        format!("过旧（当前 {ver}，最低需要 {MIN_AGENT_VERSION}）")
    } else if cur < parse_ver_tuple(REC_AGENT_VERSION) {
        format!("推荐升级（当前 {ver}，推荐 {REC_AGENT_VERSION}+）")
    } else {
        String::new()
    }
}

/// 剥离敏感字段（`ip`/`deck`/`steam64`/`password_plain`），保留 `password_set` 与脱敏 `settings.Password`。
pub fn project_room(room: &Value) -> Value {
    let mut out = match room {
        Value::Object(m) => m.clone(),
        other => return other.clone(),
    };
    let pw_plain = out
        .get("password_plain")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let mut pw_set = out
        .get("password_set")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || !pw_plain.is_empty();
    out.remove("password_plain");

    if let Some(Value::Object(srv)) = out.get_mut("server") {
        let spw = srv
            .get("password_plain")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if !spw.is_empty() || srv.get("password_set").and_then(Value::as_bool) == Some(true) {
            pw_set = true;
        }
        srv.remove("password_plain");
        srv.insert("password_set".to_string(), Value::Bool(pw_set));
        if let Some(Value::Object(settings)) = srv.get_mut("settings") {
            let has_val = settings
                .get("Password")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty())
                || pw_set;
            if settings.contains_key("Password") || pw_set {
                settings.insert(
                    "Password".to_string(),
                    Value::String(if has_val { "已设置" } else { "" }.to_string()),
                );
            }
        }
    }
    if let Some(Value::Object(settings)) = out.get_mut("settings") {
        let has_val = settings
            .get("Password")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty())
            || pw_set;
        if settings.contains_key("Password") || pw_set {
            settings.insert(
                "Password".to_string(),
                Value::String(if has_val { "已设置" } else { "" }.to_string()),
            );
        }
    }
    out.insert("password_set".to_string(), Value::Bool(pw_set));

    for list_key in ["online_players", "players", "recent_players"] {
        if let Some(Value::Array(arr)) = out.get_mut(list_key) {
            for p in arr.iter_mut() {
                if let Value::Object(pm) = p {
                    if !pm.contains_key("steam_id")
                        && let Some(s64) = pm.get("steam64").and_then(Value::as_str)
                        && !s64.is_empty()
                    {
                        pm.insert("steam_id".to_string(), Value::String(s64.to_string()));
                    }
                    if let Some(dk) = pm.get("deck").and_then(Value::as_str) {
                        let trimmed = dk.trim();
                        if !trimmed.is_empty() {
                            let digest = Sha256::digest(trimmed.as_bytes());
                            pm.insert(
                                "deck_sig".to_string(),
                                Value::String(hex::encode(&digest[..6])),
                            );
                        }
                    }
                    pm.remove("ip");
                    pm.remove("deck");
                    pm.remove("steam64");
                }
            }
        }
    }
    Value::Object(out)
}

/// 忽略每秒/每轮心跳跳动的非业务字段（`uptime_s`/`rcon_at`/`lines_parsed`/`last_event_at` 等），
/// 防止未发生实质变化的空房反复推入环形事件队列导致白占内存与无用 SSE 推送。
fn rooms_materially_equal(a: &Value, b: &Value) -> bool {
    const VOLATILE_TOP: &[&str] = &[
        "uptime_s",
        "rcon_at",
        "lines_parsed",
        "agent_version",
        "build",
        "last_event_at",
    ];
    const VOLATILE_SERVER: &[&str] = &["uptime_s", "last_event_at", "maps_ini_at", "rotation_at"];

    let (Some(ma), Some(mb)) = (a.as_object(), b.as_object()) else {
        return a == b;
    };
    let eq_obj_ignoring =
        |oa: &Map<String, Value>, ob: &Map<String, Value>, skip: &[&str]| -> bool {
            for (k, va) in oa {
                if skip.contains(&k.as_str()) {
                    continue;
                }
                match ob.get(k) {
                    Some(vb) if va == vb => {}
                    _ => return false,
                }
            }
            for k in ob.keys() {
                if !skip.contains(&k.as_str()) && !oa.contains_key(k) {
                    return false;
                }
            }
            true
        };

    for (k, va) in ma {
        if VOLATILE_TOP.contains(&k.as_str()) {
            continue;
        }
        let Some(vb) = mb.get(k) else {
            return false;
        };
        if k == "server" {
            if let (Some(sa), Some(sb)) = (va.as_object(), vb.as_object()) {
                if !eq_obj_ignoring(sa, sb, VOLATILE_SERVER) {
                    return false;
                }
            } else if va != vb {
                return false;
            }
        } else if va != vb {
            return false;
        }
    }
    for k in mb.keys() {
        if !VOLATILE_TOP.contains(&k.as_str()) && !ma.contains_key(k) {
            return false;
        }
    }
    true
}

fn json_i64(v: Option<&Value>, fallback: i64) -> i64 {
    match v {
        Some(Value::Number(n)) => n.as_i64().unwrap_or(fallback),
        Some(Value::String(s)) => s.trim().parse::<i64>().unwrap_or(fallback),
        _ => fallback,
    }
}

/// 把 `project_room` 后的采集器房间快照投影成浏览器前端使用的扁平 `Room` 对象（对齐 Python `public_room`）。
pub fn public_room_json(site_id: &str, cname: &str, raw: &Value) -> Value {
    let server = raw.get("server").and_then(Value::as_object);
    let settings_obj = server
        .and_then(|s| s.get("settings"))
        .and_then(Value::as_object)
        .or_else(|| raw.get("settings").and_then(Value::as_object));

    let pw_set = raw
        .get("password_set")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || server
            .and_then(|s| s.get("password_set"))
            .and_then(Value::as_bool)
            .unwrap_or(false);

    let mut safe_settings = Map::new();
    if let Some(st) = settings_obj {
        for (k, v) in st {
            let kl = k.trim().to_ascii_lowercase();
            if kl == "password" || kl == "password_plain" {
                continue;
            }
            safe_settings.insert(k.clone(), v.clone());
        }
    }
    safe_settings.insert(
        "Password".to_string(),
        Value::String(if pw_set { "已设置" } else { "" }.to_string()),
    );

    let src_players = raw
        .get("online_players")
        .and_then(Value::as_array)
        .or_else(|| raw.get("players").and_then(Value::as_array));
    let mut players = Vec::new();
    if let Some(arr) = src_players {
        for p in arr {
            let Some(pm) = p.as_object() else { continue };
            let id = pm
                .get("id")
                .map(|v| match v {
                    Value::String(s) => s.clone(),
                    Value::Number(n) => n.to_string(),
                    _ => String::new(),
                })
                .unwrap_or_default();
            let name = pm
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let orig = pm
                .get("original_name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let steam = pm
                .get("steam_id")
                .or_else(|| pm.get("steam64"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            players.push(json!({
                "id": id,
                "name": name,
                "original_name": orig,
                "steam_id": steam,
                "level": pm.get("level").cloned().unwrap_or(Value::Null),
                "elo": pm.get("elo").cloned().unwrap_or(Value::Null),
                "division": pm.get("division").cloned().unwrap_or(Value::Null),
                "coalition": pm.get("coalition").cloned().unwrap_or(Value::Null),
                "ready": pm.get("ready").and_then(Value::as_bool).unwrap_or(false),
                "hits": pm.get("hits").cloned().unwrap_or(Value::Null),
                "deck_sig": pm.get("deck_sig").cloned().unwrap_or(Value::Null),
            }));
        }
    }

    let mut rotation = Vec::new();
    if let Some(arr) = server
        .and_then(|s| s.get("rotation"))
        .and_then(Value::as_array)
        .or_else(|| raw.get("rotation").and_then(Value::as_array))
    {
        for item in arr {
            if let Some(code) = item.as_str()
                && !code.is_empty()
                && !rotation.iter().any(|x| x == code)
            {
                rotation.push(code.to_string());
            }
        }
    }

    let room_name = safe_settings
        .get("ServerName")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let map_code = server
        .and_then(|s| s.get("map"))
        .and_then(Value::as_str)
        .or_else(|| raw.get("map").and_then(Value::as_str))
        .unwrap_or("")
        .to_string();
    let phase = server
        .and_then(|s| s.get("game_phase_label"))
        .and_then(Value::as_str)
        .or_else(|| raw.get("phase").and_then(Value::as_str))
        .unwrap_or("")
        .to_string();
    let phase_key = server
        .and_then(|s| s.get("game_phase"))
        .cloned()
        .or_else(|| raw.get("phase_key").cloned())
        .unwrap_or(Value::Null);
    let players_max = json_i64(safe_settings.get("NbMaxPlayer"), 0);
    let boot_count = json_i64(server.and_then(|s| s.get("boot_count")), 0);
    let launching = server
        .and_then(|s| s.get("launching"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let launch_cancel_count = json_i64(server.and_then(|s| s.get("launch_cancel_count")), 0);
    let db_timeout_count = json_i64(server.and_then(|s| s.get("db_timeout_count")), 0);
    let last_db_timeout_at = server
        .and_then(|s| s.get("last_db_timeout_at"))
        .cloned()
        .unwrap_or(Value::Null);
    let banlist_reloaded_at = server
        .and_then(|s| s.get("banlist_reloaded_at"))
        .cloned()
        .unwrap_or(Value::Null);
    let observers_count = json_i64(raw.get("observers_count"), 0);
    let recent_conn_anomalies = json_i64(raw.get("recent_conn_anomalies"), 0);
    // 强制锁卡组摘要（不含原始 deck_code，保证与玩家卡组隐私口径一致，仅用于大厅徽章与总表实时刷新）
    let mut deck_pins = Vec::new();
    if let Some(arr) = raw.get("deck_pins").and_then(Value::as_array) {
        for item in arr {
            let Some(pm) = item.as_object() else { continue };
            deck_pins.push(json!({
                "player_id": pm.get("player_id").cloned().unwrap_or(Value::Null),
                "player_name": pm.get("player_name").cloned().unwrap_or(Value::Null),
                "mode": pm.get("mode").cloned().unwrap_or(Value::Null),
                "target_division": pm.get("target_division").cloned().unwrap_or(Value::Null),
                "target_coalition": pm.get("target_coalition").cloned().unwrap_or(Value::Null),
                "division_name": pm.get("division_name").cloned().unwrap_or(Value::Null),
                "lock_alliance": pm.get("lock_alliance").cloned().unwrap_or(Value::Null),
                "scope": pm.get("scope").cloned().unwrap_or_else(|| json!("room")),
                "persistent": pm.get("persistent").and_then(Value::as_bool).unwrap_or(false),
                "expires_at": pm.get("expires_at").cloned().unwrap_or(Value::Null),
                "created_at": pm.get("created_at").cloned().unwrap_or(Value::Null),
                "created_by": pm.get("created_by").cloned().unwrap_or(Value::Null),
                "conflict_alliance": pm.get("conflict_alliance").and_then(Value::as_bool).unwrap_or(false),
                "enforce_count": pm.get("enforce_count").cloned().unwrap_or_else(|| json!(0)),
            }));
        }
    }

    json!({
        "id": format!("{site_id}/{cname}"),
        "site": site_id,
        "container": cname,
        "name": room_name,
        "map": map_code,
        "phase": phase,
        "phase_key": phase_key,
        "running": raw.get("container_running").and_then(Value::as_bool).unwrap_or(false),
        "log_ok": raw.get("log_ok").and_then(Value::as_bool).unwrap_or(false),
        "players_max": players_max,
        "players_online": players.len(),
        "source": raw.get("online_source").and_then(Value::as_str).unwrap_or(""),
        "checked_at": raw.get("rcon_at").cloned().unwrap_or(Value::Null),
        "updated_at": now_epoch(),
        "players": players,
        "deck_pins": deck_pins,
        "settings": Value::Object(safe_settings),
        "password_set": pw_set,
        "boot_count": boot_count,
        "rotation": rotation,
        "rotation_source": server.and_then(|s| s.get("rotation_source")).and_then(Value::as_str).unwrap_or(""),
        "rotation_at": server.and_then(|s| s.get("rotation_at")).cloned().unwrap_or(Value::Null),
        "maps_ini_ok": server.and_then(|s| s.get("maps_ini_ok")).and_then(Value::as_bool).unwrap_or(true),
        "maps_ini_error": server.and_then(|s| s.get("maps_ini_error")).and_then(Value::as_str).unwrap_or(""),
        "maps_file": server.and_then(|s| s.get("maps_file")).and_then(Value::as_str).unwrap_or(""),
        "observers_count": observers_count,
        "launching": launching,
        "launch_cancel_count": launch_cancel_count,
        "db_timeout_count": db_timeout_count,
        "last_db_timeout_at": last_db_timeout_at,
        "banlist_reloaded_at": banlist_reloaded_at,
        "recent_conn_anomalies": recent_conn_anomalies,
    })
}

#[derive(Clone, Default)]
pub struct SiteSnapshot {
    pub site_id: String,
    pub ok: bool,
    pub error: String,
    pub agent_version: String,
    pub version_warning: String,
    pub last_ok_at: Option<f64>,
    pub rooms: HashMap<String, Value>,
    pub deckguard_config: HashMap<String, Value>,
    pub boot_counts: HashMap<String, u64>,
    pub telemetry: Option<Value>,
}

struct StoreInner {
    seq: u64,
    events: VecDeque<Value>,
    sites: HashMap<String, SiteSnapshot>,
    room_passwords: HashMap<String, String>,
    /// 手动清空房密后的短暂竞态保护窗（防止 Agent 尚未读到清空日志前把旧密写回）
    pw_clear_guard: HashMap<String, f64>,
    data_version: String,
    updated_at: f64,
    expected_sites: HashSet<String>,
    migrated_bare_kv: bool,
    /// canonical `site/container` -> (site_id, bare_container, client)
    room_clients: HashMap<String, (String, String, AgentClient)>,
    /// bare_container -> (site_id, client) — 仅当全局唯一时填入
    bare_clients: HashMap<String, (String, AgentClient)>,
    bare_conflict: HashSet<String>,
}

pub struct Store {
    inner: RwLock<StoreInner>,
    pub notify: Arc<Notify>,
    pub site_pokes: HashMap<String, Arc<Notify>>,
    pub sites_list: Vec<SiteConfig>,
}

impl Store {
    pub fn new(sites: Vec<SiteConfig>, data_version: String) -> Self {
        let expected_sites: HashSet<String> = sites.iter().map(|s| s.site_id.clone()).collect();
        let mut site_pokes = HashMap::new();
        let mut sites_map = HashMap::new();
        for s in &sites {
            site_pokes.insert(s.site_id.clone(), Arc::new(Notify::new()));
            sites_map.insert(
                s.site_id.clone(),
                SiteSnapshot {
                    site_id: s.site_id.clone(),
                    ok: false,
                    error: "等待首次拉取".to_string(),
                    ..Default::default()
                },
            );
        }
        Self {
            inner: RwLock::new(StoreInner {
                seq: 0,
                events: VecDeque::with_capacity(RING_SIZE),
                sites: sites_map,
                room_passwords: HashMap::new(),
                pw_clear_guard: HashMap::new(),
                data_version,
                updated_at: now_epoch(),
                expected_sites,
                migrated_bare_kv: false,
                room_clients: HashMap::new(),
                bare_clients: HashMap::new(),
                bare_conflict: HashSet::new(),
            }),
            notify: Arc::new(Notify::new()),
            site_pokes,
            sites_list: sites,
        }
    }

    pub fn load_persisted_passwords(&self, db: &AuthDB) {
        let saved = db.get_room_kv_all("Password");
        let mut g = write_unpoisoned(&self.inner);
        for (k, v) in saved {
            if !v.is_empty() {
                g.room_passwords.insert(k, v);
            }
        }
    }

    pub fn current_seq(&self) -> u64 {
        read_unpoisoned(&self.inner).seq
    }

    pub fn data_version(&self) -> String {
        read_unpoisoned(&self.inner).data_version.clone()
    }

    pub fn set_data_version(&self, ver: String) {
        {
            let mut g = write_unpoisoned(&self.inner);
            g.data_version = ver.clone();
            g.updated_at = now_epoch();
        }
        self.push_event(json!({
            "kind": "data_version",
            "data_version": ver,
        }));
    }

    pub fn site_ids(&self) -> Vec<String> {
        self.sites_list.iter().map(|s| s.site_id.clone()).collect()
    }

    pub fn has_site(&self, seg: &str) -> bool {
        read_unpoisoned(&self.inner).sites.contains_key(seg)
    }

    pub fn poke_room(&self, room: &str) {
        if let Some((site, _)) = room.split_once('/')
            && let Some(n) = self.site_pokes.get(site)
        {
            n.notify_one();
            return;
        }
        if let Some((site, _)) = read_unpoisoned(&self.inner).bare_clients.get(room)
            && let Some(n) = self.site_pokes.get(site)
        {
            n.notify_one();
        }
    }

    pub fn resolve_room_client(&self, room: &str) -> Option<(String, String, AgentClient)> {
        let g = read_unpoisoned(&self.inner);
        if let Some((site, bare, cli)) = g.room_clients.get(room) {
            return Some((format!("{site}/{bare}"), bare.clone(), cli.clone()));
        }
        if room.contains('/') {
            return None;
        }
        if g.bare_conflict.contains(room) {
            return None;
        }
        g.bare_clients
            .get(room)
            .map(|(site, cli)| (format!("{site}/{room}"), room.to_string(), cli.clone()))
    }

    pub fn all_canonical_rooms(&self) -> Vec<String> {
        let g = read_unpoisoned(&self.inner);
        let mut out: Vec<String> = g.room_clients.keys().cloned().collect();
        out.sort();
        out
    }

    pub fn set_room_password(&self, room: &str, pw: &str, db: Option<&AuthDB>) {
        let canonical = self
            .resolve_room_client(room)
            .map(|(c, _, _)| c)
            .unwrap_or_else(|| room.to_string());
        let mut changed = false;
        {
            let mut g = write_unpoisoned(&self.inner);
            let prev = g
                .room_passwords
                .get(&canonical)
                .cloned()
                .unwrap_or_default();
            if prev != pw {
                changed = true;
                if pw.is_empty() {
                    g.room_passwords.remove(&canonical);
                    g.room_passwords.remove(room);
                } else {
                    g.room_passwords.insert(canonical.clone(), pw.to_string());
                }
            }
            if pw.is_empty() {
                g.pw_clear_guard
                    .insert(canonical.clone(), now_epoch() + 5.0);
            } else {
                g.pw_clear_guard.remove(&canonical);
            }
        }
        if let Some(d) = db {
            if pw.is_empty() {
                d.delete_room_kv(&canonical, "Password");
                if canonical != room {
                    d.delete_room_kv(room, "Password");
                }
            } else {
                d.set_room_kv(&canonical, "Password", pw);
            }
        }
        if changed {
            let (site, bare) = canonical
                .split_once('/')
                .map(|(s, b)| (s.to_string(), b.to_string()))
                .unwrap_or_else(|| (String::new(), canonical.clone()));
            self.push_event(json!({
                "kind": "room_password",
                "site": site,
                "room": bare,
                "room_id": canonical,
                "password": pw,
            }));
        }
    }

    pub fn room_passwords_for(&self, allowed_rooms: Option<&[String]>) -> Map<String, Value> {
        let g = read_unpoisoned(&self.inner);
        let mut out = Map::new();
        for (k, v) in &g.room_passwords {
            if let Some(allowed) = allowed_rooms
                && !room_in_scope(k, allowed)
            {
                continue;
            }
            out.insert(k.clone(), Value::String(v.clone()));
        }
        out
    }

    pub fn push_event(&self, mut ev: Value) -> u64 {
        let seq = {
            let mut g = write_unpoisoned(&self.inner);
            g.seq += 1;
            let seq = g.seq;
            if let Value::Object(ref mut m) = ev {
                m.insert("seq".to_string(), json!(seq));
                m.entry("at".to_string())
                    .or_insert_with(|| json!(now_epoch()));
            }
            if g.events.len() >= RING_SIZE {
                g.events.pop_front();
            }
            g.events.push_back(ev);
            g.updated_at = now_epoch();
            seq
        };
        self.notify.notify_waiters();
        seq
    }

    pub fn apply_site_failure(&self, site_id: &str, err: String) {
        let status_changed = {
            let mut g = write_unpoisoned(&self.inner);
            let entry = g.sites.entry(site_id.to_string()).or_default();
            entry.site_id = site_id.to_string();
            let was_ok = entry.ok;
            entry.ok = false;
            entry.error = err.clone();
            g.updated_at = now_epoch();
            was_ok
        };
        if status_changed {
            self.push_event(json!({
                "kind": "site_status",
                "site": site_id,
                "ok": false,
                "error": err,
            }));
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn apply_site_success(
        &self,
        site_id: &str,
        client: &AgentClient,
        agent_version: String,
        new_rooms: HashMap<String, Value>,
        guard_cfg: HashMap<String, Value>,
        deck_engine: Option<&DeckEngine>,
        db: Option<&AuthDB>,
    ) {
        let mut events_to_emit = Vec::new();
        let mut pw_updates: Vec<(String, String)> = Vec::new();
        let now = now_epoch();

        {
            let mut g = write_unpoisoned(&self.inner);
            let prev_ok = g.sites.get(site_id).is_some_and(|s| s.ok);
            let prev_rooms = g
                .sites
                .get(site_id)
                .map(|s| s.rooms.clone())
                .unwrap_or_default();
            let prev_boots = g
                .sites
                .get(site_id)
                .map(|s| s.boot_counts.clone())
                .unwrap_or_default();

            let mut enriched_rooms = HashMap::new();
            let mut new_boots = HashMap::new();
            for (cname, mut rdata) in new_rooms {
                let canon_id = format!("{site_id}/{cname}");
                // 卡组字段回填（不重过滤 agent 已给出的 online_players）
                let banned_ids: HashSet<u32> = guard_cfg
                    .get(&cname)
                    .filter(|c| c.get("enabled").and_then(Value::as_bool) == Some(true))
                    .and_then(|c| c.get("banned").and_then(Value::as_array))
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|x| x.get("id").and_then(Value::as_u64).map(|n| n as u32))
                            .collect()
                    })
                    .unwrap_or_default();

                if let Some(eng) = deck_engine
                    && let Some(Value::Array(players)) = rdata.get_mut("online_players")
                {
                    for p in players.iter_mut() {
                        if let Value::Object(pm) = p {
                            let code = pm
                                .get("deck")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string();
                            let need_div = pm.get("division").is_none_or(Value::is_null);
                            let need_coal = pm.get("coalition").is_none_or(Value::is_null);
                            if !code.is_empty()
                                && (!banned_ids.is_empty() || need_div || need_coal)
                                && let Ok(dec) = eng.decode_deck(&code, &banned_ids)
                            {
                                if need_div {
                                    pm.insert("division".to_string(), json!(dec.division));
                                }
                                if need_coal && dec.modded == 0 && matches!(dec.coal, Some(0 | 1)) {
                                    pm.insert("coalition".to_string(), json!(dec.coal));
                                }
                                if !banned_ids.is_empty() {
                                    pm.insert("hits".to_string(), json!(dec.hits));
                                }
                            }
                        }
                    }
                }

                // 跨通道密码同步（只认 password_plain，boot_count 变化时覆盖或清空）
                let boot_cnt = rdata
                    .get("server")
                    .and_then(|s| s.get("boot_count"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                new_boots.insert(cname.clone(), boot_cnt);
                let pw_plain = rdata
                    .get("server")
                    .and_then(|s| s.get("password_plain"))
                    .and_then(Value::as_str)
                    .or_else(|| rdata.get("password_plain").and_then(Value::as_str))
                    .unwrap_or("")
                    .to_string();
                let pw_set = rdata
                    .get("server")
                    .and_then(|s| s.get("password_set"))
                    .and_then(Value::as_bool)
                    .or_else(|| rdata.get("password_set").and_then(Value::as_bool))
                    .unwrap_or(!pw_plain.is_empty());
                let prev_boot = prev_boots.get(&cname).copied().unwrap_or(boot_cnt);
                if !pw_plain.is_empty() {
                    let guarded = g
                        .pw_clear_guard
                        .get(&canon_id)
                        .is_some_and(|&until| now < until);
                    if !guarded {
                        g.pw_clear_guard.remove(&canon_id);
                        let prev_pw = g.room_passwords.get(&canon_id).cloned().unwrap_or_default();
                        if prev_pw != pw_plain {
                            g.room_passwords.insert(canon_id.clone(), pw_plain.clone());
                            pw_updates.push((canon_id.clone(), pw_plain.clone()));
                            events_to_emit.push(json!({
                                "kind": "room_password",
                                "site": site_id,
                                "room": cname,
                                "room_id": canon_id,
                                "password": pw_plain,
                            }));
                        }
                    }
                } else if !pw_set || boot_cnt > prev_boot {
                    g.pw_clear_guard.remove(&canon_id);
                    if g.room_passwords.remove(&canon_id).is_some() {
                        pw_updates.push((canon_id.clone(), String::new()));
                        events_to_emit.push(json!({
                            "kind": "room_password",
                            "site": site_id,
                            "room": cname,
                            "room_id": canon_id,
                            "password": "",
                        }));
                    }
                }

                let projected = project_room(&rdata);
                let prev_proj = prev_rooms.get(&cname);
                if prev_proj.is_none_or(|p| !rooms_materially_equal(p, &projected)) {
                    let pub_room = public_room_json(site_id, &cname, &projected);
                    events_to_emit.push(json!({
                        "kind": "room_upsert",
                        "site": site_id,
                        "room": cname,
                        "room_id": canon_id,
                        "room_data": pub_room,
                    }));
                }
                enriched_rooms.insert(cname, projected);
            }

            // 删除已消失的房间
            for old_name in prev_rooms.keys() {
                if !enriched_rooms.contains_key(old_name) {
                    events_to_emit.push(json!({
                        "kind": "room_remove",
                        "site": site_id,
                        "room": old_name,
                        "room_id": format!("{site_id}/{old_name}"),
                    }));
                }
            }

            let ver_warn = agent_version_warning(&agent_version);
            if !prev_ok {
                events_to_emit.push(json!({
                    "kind": "site_status",
                    "site": site_id,
                    "status": {
                        "ok": true,
                        "error": "",
                        "rooms": enriched_rooms.len(),
                        "latency_ms": Value::Null,
                        "at": now,
                        "last_ok_at": now,
                        "agent_version": agent_version,
                        "version_warning": ver_warn,
                    },
                }));
            }

            let entry = g.sites.entry(site_id.to_string()).or_default();
            entry.site_id = site_id.to_string();
            entry.ok = true;
            entry.error.clear();
            entry.version_warning = ver_warn;
            entry.agent_version = agent_version;
            entry.last_ok_at = Some(now);
            entry.rooms = enriched_rooms;
            entry.deckguard_config = guard_cfg;
            entry.boot_counts = new_boots;
            g.updated_at = now;

            // 重建 room_clients / bare_clients 路由表（冲突名进 bare_conflict）
            g.room_clients.retain(|_, (s, _, _)| s != site_id);
            let room_keys: Vec<String> = g.sites[site_id].rooms.keys().cloned().collect();
            for cname in room_keys {
                g.room_clients.insert(
                    format!("{site_id}/{cname}"),
                    (site_id.to_string(), cname, client.clone()),
                );
            }
            let mut bare_seen: HashMap<String, Vec<(String, AgentClient)>> = HashMap::new();
            for (s, b, c) in g.room_clients.values() {
                bare_seen
                    .entry(b.clone())
                    .or_default()
                    .push((s.clone(), c.clone()));
            }
            g.bare_clients.clear();
            g.bare_conflict.clear();
            for (b, list) in bare_seen {
                if list.len() == 1 {
                    if let Some((s, c)) = list.into_iter().next() {
                        g.bare_clients.insert(b, (s, c));
                    }
                } else {
                    g.bare_conflict.insert(b);
                }
            }

            // BUG-039: 所有 expected_sites 均报告过一次后，安全迁移无歧义的旧裸 room_kv 密码
            if !g.migrated_bare_kv
                && g.expected_sites
                    .iter()
                    .all(|sid| g.sites.get(sid).is_some_and(|s| s.last_ok_at.is_some()))
            {
                g.migrated_bare_kv = true;
                let bare_keys: Vec<String> = g
                    .room_passwords
                    .keys()
                    .filter(|k| !k.contains('/'))
                    .cloned()
                    .collect();
                for bk in bare_keys {
                    if let Some((sid, _)) = g.bare_clients.get(&bk).cloned()
                        && let Some(val) = g.room_passwords.remove(&bk)
                    {
                        let canon = format!("{sid}/{bk}");
                        g.room_passwords.entry(canon.clone()).or_insert_with(|| {
                            pw_updates.push((canon.clone(), val.clone()));
                            val
                        });
                    }
                }
            }
        }

        if let Some(d) = db {
            for (canon, pw) in pw_updates {
                if pw.is_empty() {
                    d.delete_room_kv(&canon, "Password");
                } else {
                    d.set_room_kv(&canon, "Password", &pw);
                }
            }
        }

        for ev in events_to_emit {
            self.push_event(ev);
        }
    }

    pub fn snapshot_for(&self, allowed_rooms: Option<&[String]>) -> Value {
        let g = read_unpoisoned(&self.inner);
        let mut sites_out = Map::new();
        let mut status_out = Map::new();
        for (sid, s) in &g.sites {
            let mut room_names: Vec<&String> = s.rooms.keys().collect();
            room_names.sort();
            let mut rooms_arr = Vec::new();
            for cname in room_names {
                let canon_id = format!("{sid}/{cname}");
                if let Some(allowed) = allowed_rooms
                    && !room_in_scope(&canon_id, allowed)
                {
                    continue;
                }
                if let Some(rdata) = s.rooms.get(cname) {
                    rooms_arr.push(public_room_json(sid, cname, rdata));
                }
            }
            sites_out.insert(sid.clone(), Value::Array(rooms_arr));
            status_out.insert(
                sid.clone(),
                json!({
                    "ok": s.ok,
                    "error": s.error,
                    "rooms": s.rooms.len(),
                    "latency_ms": Value::Null,
                    "at": g.updated_at,
                    "last_ok_at": s.last_ok_at,
                    "agent_version": s.agent_version,
                    "version_warning": s.version_warning,
                }),
            );
        }
        json!({
            "seq": g.seq,
            "sites": Value::Object(sites_out),
            "status": Value::Object(status_out),
            "updated_at": g.updated_at,
            "data_version": g.data_version,
        })
    }

    /// 原子读取 `(events, complete, locked_seq)`；`since > cur_seq` 或环形缓冲区已淘汰则返回 `complete=false`。
    pub fn events_since(
        &self,
        since: u64,
        allowed_rooms: Option<&[String]>,
        can_rcon: bool,
    ) -> (Vec<Value>, bool, u64) {
        let g = read_unpoisoned(&self.inner);
        let locked_seq = g.seq;
        if since > locked_seq {
            return (Vec::new(), false, locked_seq);
        }
        if let Some(oldest) = g
            .events
            .front()
            .and_then(|e| e.get("seq"))
            .and_then(Value::as_u64)
            && since < oldest.saturating_sub(1)
        {
            return (Vec::new(), false, locked_seq);
        }
        let mut out = Vec::new();
        for ev in &g.events {
            let eseq = ev.get("seq").and_then(Value::as_u64).unwrap_or(0);
            if eseq <= since {
                continue;
            }
            let kind = ev.get("kind").and_then(Value::as_str).unwrap_or("");
            if kind == "rcon_log" && !can_rcon {
                continue;
            }
            if let Some(allowed) = allowed_rooms
                && let Some(rid) = ev.get("room_id").and_then(Value::as_str)
                && !rid.is_empty()
                && !room_in_scope(rid, allowed)
            {
                continue;
            }
            out.push(ev.clone());
        }
        (out, true, locked_seq)
    }

    pub fn room_guard_entry(&self, canon_room: &str) -> Option<Value> {
        let (site, bare) = canon_room.split_once('/')?;
        let g = read_unpoisoned(&self.inner);
        g.sites.get(site)?.deckguard_config.get(bare).cloned()
    }

    pub fn apply_site_telemetry(&self, site_id: &str, telemetry: Value) {
        let mut g = write_unpoisoned(&self.inner);
        if let Some(site) = g.sites.get_mut(site_id) {
            site.telemetry = Some(telemetry);
        }
    }

    /// 并发实时直拉所有在线节点的 `/telemetry`，供前端手动刷新或实时查看使用。
    pub async fn refresh_all_telemetry(&self) -> Value {
        let mut handles = Vec::with_capacity(self.sites_list.len());
        for site in self.sites_list.clone() {
            handles.push(tokio::spawn(async move {
                let res =
                    tokio::time::timeout(Duration::from_secs(3), site.client.telemetry()).await;
                (site.site_id, res)
            }));
        }
        for h in handles {
            if let Ok((sid, Ok(Ok(tel)))) = h.await
                && tel.get("ok").and_then(Value::as_bool) == Some(true)
            {
                self.apply_site_telemetry(&sid, tel);
            }
        }
        self.sites_telemetry_json()
    }

    pub fn sites_telemetry_json(&self) -> Value {
        let g = read_unpoisoned(&self.inner);
        let mut sites = Map::new();
        for (sid, s) in &g.sites {
            sites.insert(
                sid.clone(),
                json!({
                    "ok": s.ok,
                    "agent_version": s.agent_version,
                    "last_ok_at": s.last_ok_at,
                    "telemetry": s.telemetry,
                }),
            );
        }
        json!({ "ok": true, "sites": sites })
    }

    pub fn occupancy_counts(&self) -> (i64, i64, i64) {
        let g = read_unpoisoned(&self.inner);
        let mut online = 0i64;
        let mut active_rooms = 0i64;
        let mut total_rooms = 0i64;
        for site in g.sites.values() {
            if !site.ok {
                continue;
            }
            for room in site.rooms.values() {
                total_rooms += 1;
                let cnt = room
                    .get("online_count")
                    .and_then(Value::as_i64)
                    .unwrap_or(0);
                online += cnt;
                if cnt > 0 {
                    active_rooms += 1;
                }
            }
        }
        (online, active_rooms, total_rooms)
    }

    pub fn load_demo_data(&self) {
        let now = now_epoch();
        let mut vps1_rooms = HashMap::new();
        vps1_rooms.insert(
            "warno-10v10-1".to_string(),
            json!({
                "container": "warno-10v10-1",
                "agent_version": "0.3.5",
                "log_ok": true,
                "container_running": true,
                "online_source": "rcon",
                "rcon_at": now,
                "observers_count": 3,
                "recent_conn_anomalies": 0,
                "server": {
                    "map": "_3x2_Airport_CONQ_10vs10",
                    "game_state": 0,
                    "game_phase": "lobby",
                    "game_phase_label": "等待大厅",
                    "launching": true,
                    "launch_cancel_count": 0,
                    "db_timeout_count": 2,
                    "last_db_timeout_at": now - 90.0,
                    "players_count": 6,
                    "settings": {
                        "ServerName": "【演示】10v10 机场征服 · 禁洗地",
                        "NbMaxPlayer": "20",
                        "InitMoney": "1500",
                        "IncomeRate": "2",
                        "CombatRule": "2",
                        "WarmupCountdown": "15",
                        "LoadingTimeMax": "120",
                        "DeploiementTimeMax": "90",
                        "TimeLimit": "3600",
                        "ScoreLimit": "2500",
                        "MapRotationType": "1"
                    },
                    "rotation": [
                        "_3x2_Airport_CONQ_10vs10",
                        "_4x2_Two_Lakes_CONQ_10vs10",
                        "_3x2_Urban_Frontlines_CONQ_10vs10"
                    ],
                    "rotation_source": "demo",
                    "maps_file": "maps.txt",
                    "maps_ini_ok": true,
                    "password_set": false,
                    "boot_count": 4
                },
                "online_players": [
                    { "id": "881042", "name": "铁甲洪流·老张", "original_name": "OldZhang_ARM", "steam64": "76561198011223344", "level": 34, "elo": 1500, "division": 11, "coalition": 0, "ready": true, "online": true, "hits": 1 },
                    { "id": "881045", "name": "FuldaGap_Ace", "original_name": "NorthGuard", "steam64": "76561198022334455", "level": 29, "elo": 1500, "division": 422, "coalition": 0, "ready": true, "online": true, "hits": 0 },
                    { "id": "881049", "name": "莱茵防空塔", "original_name": "莱茵防空塔", "steam64": "76561198033445566", "level": 22, "elo": 1500, "division": 91, "coalition": 0, "ready": false, "online": true, "hits": 0 },
                    { "id": "881099", "name": "近卫第79师政委", "original_name": "TankRush_CN", "steam64": "76561198111223301", "level": 36, "elo": 1500, "division": 404, "coalition": 1, "ready": true, "online": true, "hits": 1 },
                    { "id": "882018", "name": "空突旅老兵", "original_name": "VDV_35", "steam64": "76561198122334402", "level": 28, "elo": 1500, "division": 405, "coalition": 1, "ready": true, "online": true, "hits": 0 },
                    { "id": "882024", "name": "T80BV_Rush", "original_name": "T80BV_Rush", "steam64": "76561198144556604", "level": 18, "elo": 1500, "division": 95, "coalition": 1, "ready": true, "online": true, "hits": 0 }
                ],
                "online_count": 6
            }),
        );
        vps1_rooms.insert(
            "warno-4v4-1".to_string(),
            json!({
                "container": "warno-4v4-1",
                "agent_version": "0.3.5",
                "log_ok": true,
                "container_running": true,
                "online_source": "rcon",
                "rcon_at": now,
                "observers_count": 2,
                "server": {
                    "map": "_2x2_Urban_Frontlines_CONQ_4vs4",
                    "game_state": 2,
                    "game_phase": "playing",
                    "game_phase_label": "战斗中",
                    "launching": false,
                    "db_timeout_count": 0,
                    "players_count": 2,
                    "settings": {
                        "ServerName": "【演示】4v4 城市前线",
                        "NbMaxPlayer": "8",
                        "InitMoney": "1000",
                        "IncomeRate": "3",
                        "CombatRule": "2",
                        "WarmupCountdown": "15"
                    },
                    "rotation": ["_2x2_Urban_Frontlines_CONQ_4vs4"],
                    "rotation_source": "demo",
                    "maps_file": "maps.txt",
                    "maps_ini_ok": true,
                    "password_set": true,
                    "boot_count": 2
                },
                "online_players": [
                    { "id": "884001", "name": "Pro_F15_Cap", "original_name": "AirDominance", "steam64": "76561198300112201", "level": 41, "elo": 1500, "division": 11, "coalition": 0, "ready": true, "online": true, "hits": 0 },
                    { "id": "884005", "name": "Guards_T80U", "original_name": "SovietArmor", "steam64": "76561198300112205", "level": 39, "elo": 1500, "division": 404, "coalition": 1, "ready": true, "online": true, "hits": 0 }
                ],
                "online_count": 2
            }),
        );
        let Ok(dummy_client) = AgentClient::new("http://127.0.0.1:27960", "", "", 2) else {
            return;
        };
        self.apply_site_success(
            "VPS1-DEMO",
            &dummy_client,
            "0.3.5".to_string(),
            vps1_rooms,
            HashMap::new(),
            None,
            None,
        );
        self.apply_site_telemetry(
            "VPS1-DEMO",
            json!({
                "ok": true,
                "collected_at": now,
                "host": {
                    "cpu_pct": 18.4,
                    "mem_used_mb": 2140.0,
                    "mem_total_mb": 11671.0,
                    "mem_pct": 18.3,
                    "load1": 0.42,
                    "load5": 0.38,
                    "load15": 0.31,
                    "uptime_s": 864200,
                    "disks": [{ "mount": "/", "free_gb": 72.4, "total_gb": 95.8, "used_pct": 24.4 }]
                },
                "containers": {
                    "warno-10v10-1": { "running": true, "mem_mb": 1480.0, "restarts": 0, "oom": false, "ext_conns": 9, "observers": 3, "db_timeout_count": 2 },
                    "warno-4v4-1": { "running": true, "mem_mb": 980.0, "restarts": 0, "oom": false, "ext_conns": 4, "observers": 2, "db_timeout_count": 0 }
                },
                "alerts": [
                    { "level": "warn", "room": "warno-10v10-1", "code": "eugen_db_timeout", "message": "战绩库写入超时 ×2（不影响对局）" }
                ]
            }),
        );
    }
}

struct ActiveMatchTracker {
    map: String,
    started_at: f64,
    peak_players: i64,
    divisions: HashSet<u32>,
    db_timeout_base: u64,
    db_timeout_hit: bool,
}

fn ingest_rooms_into_stats(
    site_id: &str,
    rooms: &HashMap<String, Value>,
    eng: &DeckEngine,
    stats: &StatsDB,
    player_cache: &mut HashMap<String, (String, String, Option<u32>, f64)>,
    deck_cache: &mut HashMap<String, (String, f64)>,
    match_trackers: &mut HashMap<String, ActiveMatchTracker>,
) {
    let now = now_epoch();
    for (cname, rdata) in rooms {
        let room_id = format!("{site_id}/{cname}");

        // 1) 节流沉淀玩家身份证档案（名字/steam64/师团变更，或距上次落盘 >= 120s 才写盘）
        if let Some(Value::Array(players)) = rdata.get("online_players") {
            for p in players {
                let eid = p.get("id").and_then(Value::as_str).unwrap_or("").trim();
                if eid.is_empty() {
                    continue;
                }
                let name = p.get("name").and_then(Value::as_str).unwrap_or("").trim();
                let steam64 = p
                    .get("steam64")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                let ip = p.get("ip").and_then(Value::as_str).unwrap_or("").trim();
                let div_id = p.get("division").and_then(Value::as_u64).map(|n| n as u32);
                let div_name = div_id
                    .and_then(|d| {
                        eng.div_packs
                            .get(&d)
                            .and_then(|dp| dp.zh.as_deref().or(dp.name.as_deref()))
                    })
                    .unwrap_or("");

                let should_write = match player_cache.get(eid) {
                    None => true,
                    Some((old_name, old_s64, old_div, last_w)) => {
                        (!name.is_empty() && old_name != name)
                            || (!steam64.is_empty() && old_s64 != steam64)
                            || (div_id.is_some() && *old_div != div_id)
                            || (now - *last_w >= 120.0)
                    }
                };
                if should_write {
                    let _ = stats.record_player_sighting(&PlayerSighting {
                        eugnet_id: eid,
                        steam64,
                        name,
                        ip,
                        division_id: div_id,
                        division_name: div_name,
                        seen_at: now,
                    });
                    let prev = player_cache.get(eid).cloned().unwrap_or_default();
                    player_cache.insert(
                        eid.to_string(),
                        (
                            if name.is_empty() {
                                prev.0
                            } else {
                                name.to_string()
                            },
                            if steam64.is_empty() {
                                prev.1
                            } else {
                                steam64.to_string()
                            },
                            div_id.or(prev.2),
                            now,
                        ),
                    );
                }

                // 1b) 沉淀 90 天去重历史卡组（仅存原始卡组字符串，卡组变动或距上次 >= 300s 才写盘）
                let deck_code = p.get("deck").and_then(Value::as_str).unwrap_or("").trim();
                if !deck_code.is_empty() {
                    let should_write_deck = match deck_cache.get(eid) {
                        None => true,
                        Some((old_code, last_w)) => {
                            old_code != deck_code || (now - *last_w >= 300.0)
                        }
                    };
                    if should_write_deck {
                        let _ = stats
                            .record_player_deck(eid, deck_code, div_id, div_name, &room_id, now);
                        deck_cache.insert(eid.to_string(), (deck_code.to_string(), now));
                    }
                }
            }
        }

        // 2) 对局流水追踪（进入部署/战斗状态开始，切回大厅/结算且 >= 60s 写 1 行）
        let srv = rdata.get("server");
        let gs = srv
            .and_then(|s| s.get("game_state"))
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let map = srv
            .and_then(|s| s.get("map"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let online_cnt = rdata
            .get("online_count")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let db_to_cnt = srv
            .and_then(|s| s.get("db_timeout_count"))
            .and_then(Value::as_u64)
            .unwrap_or(0);

        if matches!(gs, 52 | 53) {
            let tr = match_trackers
                .entry(room_id.clone())
                .or_insert_with(|| ActiveMatchTracker {
                    map: map.clone(),
                    started_at: now,
                    peak_players: online_cnt,
                    divisions: HashSet::new(),
                    db_timeout_base: db_to_cnt,
                    db_timeout_hit: false,
                });
            if !map.is_empty() {
                tr.map = map;
            }
            if online_cnt > tr.peak_players {
                tr.peak_players = online_cnt;
            }
            if db_to_cnt > tr.db_timeout_base {
                tr.db_timeout_hit = true;
            }
            if let Some(Value::Array(players)) = rdata.get("online_players") {
                for p in players {
                    if let Some(d) = p.get("division").and_then(Value::as_u64) {
                        tr.divisions.insert(d as u32);
                    }
                }
            }
        } else if matches!(gs, 0 | 101)
            && let Some(tr) = match_trackers.remove(&room_id)
            && now - tr.started_at >= 60.0
        {
            let mut divs: Vec<u32> = tr.divisions.into_iter().collect();
            divs.sort_unstable();
            let _ = stats.record_match(&MatchRecordInput {
                room_id,
                map: tr.map,
                started_at: tr.started_at,
                ended_at: now,
                peak_players: tr.peak_players,
                divisions: divs,
                db_timeout: tr.db_timeout_hit || db_to_cnt > tr.db_timeout_base,
            });
        }
    }

    // 防止节流缓存无限增长：先淘汰超 1 小时陈旧项，若仍超硬上限 2000 则按最旧时间硬淘汰至 2000
    if player_cache.len() > 2000 {
        player_cache.retain(|_, (_, _, _, ts)| now - *ts < 3600.0);
        if player_cache.len() > 2000 {
            let excess = player_cache.len() - 2000;
            let mut oldest: Vec<(String, f64)> = player_cache
                .iter()
                .map(|(k, (_, _, _, ts))| (k.clone(), *ts))
                .collect();
            oldest.sort_by(|a, b| a.1.total_cmp(&b.1));
            for (k, _) in oldest.into_iter().take(excess) {
                player_cache.remove(&k);
            }
        }
    }
    if deck_cache.len() > 2000 {
        deck_cache.retain(|_, (_, ts)| now - *ts < 3600.0);
        if deck_cache.len() > 2000 {
            let excess = deck_cache.len() - 2000;
            let mut oldest: Vec<(String, f64)> = deck_cache
                .iter()
                .map(|(k, (_, ts))| (k.clone(), *ts))
                .collect();
            oldest.sort_by(|a, b| a.1.total_cmp(&b.1));
            for (k, _) in oldest.into_iter().take(excess) {
                deck_cache.remove(&k);
            }
        }
    }
}

/// 为每台 VPS 节点启动完全独立的轮询任务（一台卡顿/掉线绝不影响其他节点）。
/// 对支持 `rev` 的新 Rust Agent 自动走“长轮询唤醒 + ETag 304 + 完整快照”，对老 Python 节点无缝退回定时轮询。
pub fn spawn_site_pollers(
    store: Arc<Store>,
    interval_s: f64,
    deck_engine: Arc<RwLock<DeckEngine>>,
    db: Option<Arc<AuthDB>>,
    stats: Option<Arc<StatsDB>>,
) {
    let poll_dur = Duration::from_secs_f64(interval_s.clamp(0.2, 30.0));
    for site in store.sites_list.clone() {
        let store_c = store.clone();
        let eng_c = deck_engine.clone();
        let db_c = db.clone();
        let stats_c = stats.clone();
        let poke = store
            .site_pokes
            .get(&site.site_id)
            .cloned()
            .unwrap_or_else(|| Arc::new(Notify::new()));
        tokio::spawn(async move {
            let mut last_rev: Option<u64> = None;
            let mut last_telemetry_at = std::time::Instant::now() - Duration::from_secs(60);
            let mut player_cache: HashMap<String, (String, String, Option<u32>, f64)> =
                HashMap::new();
            let mut deck_cache: HashMap<String, (String, f64)> = HashMap::new();
            let mut match_trackers: HashMap<String, ActiveMatchTracker> = HashMap::new();
            loop {
                let wait_s = if last_rev.is_some() { 5 } else { 0 };
                let poll_fut = fetch_site_once(&site.client, last_rev, wait_s);
                let has_long_poll = last_rev.is_some();
                let result = tokio::select! {
                    r = poll_fut => Some(r),
                    _ = async {
                        poke.notified().await;
                        // 新 Rust Agent 写操作后会自己 bump_rev 瞬时唤醒长轮询；
                        // 留 150ms 优先让长轮询拿到最新帧，避免抢在日志落盘前白拉旧快照。
                        if has_long_poll {
                            tokio::time::sleep(Duration::from_millis(150)).await;
                        }
                    } => {
                        last_rev = None;
                        None
                    }
                };
                if let Some(res) = result {
                    match res {
                        Ok(SitePollOutcome::NotModified(rev)) => {
                            last_rev = Some(rev);
                        }
                        Ok(SitePollOutcome::Updated {
                            ver,
                            rooms,
                            guard_cfg,
                            rev,
                        }) => {
                            last_rev = rev;
                            let eng_guard = read_unpoisoned(&eng_c);
                            if let Some(ref st_db) = stats_c {
                                ingest_rooms_into_stats(
                                    &site.site_id,
                                    &rooms,
                                    &eng_guard,
                                    st_db,
                                    &mut player_cache,
                                    &mut deck_cache,
                                    &mut match_trackers,
                                );
                            }
                            store_c.apply_site_success(
                                &site.site_id,
                                &site.client,
                                ver,
                                rooms,
                                guard_cfg,
                                Some(&eng_guard),
                                db_c.as_deref(),
                            );
                        }
                        Err(e) => {
                            last_rev = None;
                            store_c.apply_site_failure(&site.site_id, e);
                        }
                    }

                    // 每 5 秒顺带拉一次零子进程节点遥测（老节点返回 404 时静默忽略）
                    if last_telemetry_at.elapsed() >= Duration::from_secs(5) {
                        last_telemetry_at = std::time::Instant::now();
                        if let Ok(tel) = site.client.telemetry().await
                            && tel.get("ok").and_then(Value::as_bool) == Some(true)
                        {
                            store_c.apply_site_telemetry(&site.site_id, tel);
                        }
                    }

                    // 新节点支持长轮询时无需再 sleep poll_dur；老节点或出错时走原退避周期
                    if last_rev.is_none() {
                        tokio::select! {
                            _ = tokio::time::sleep(poll_dur) => {}
                            _ = poke.notified() => {}
                        }
                    }
                }
            }
        });
    }

    // 后台每 5 分钟采样一次全服上座率、对两个 SQLite 库执行 PASSIVE WAL checkpoint，
    // 并每天滚动清理超过 90 天的旧统计
    if db.is_some() || stats.is_some() {
        let store_occ = store;
        let db_bg = db;
        let stats_bg = stats;
        tokio::spawn(async move {
            let mut last_prune = std::time::Instant::now();
            loop {
                tokio::time::sleep(Duration::from_secs(300)).await;
                let (online, active_rooms, total_rooms) = store_occ.occupancy_counts();
                if let Some(ref st_db) = stats_bg {
                    let st_c = st_db.clone();
                    let should_prune = last_prune.elapsed() >= Duration::from_secs(86400);
                    if should_prune {
                        last_prune = std::time::Instant::now();
                    }
                    let ts = now_epoch();
                    match run_blocking_bounded(
                        "定期上座率采样与过期统计清理",
                        DEFAULT_BLOCKING_EXEC_TIMEOUT,
                        move || -> Result<(), String> {
                            st_c.record_occupancy(ts, online, active_rooms, total_rooms)?;
                            if should_prune {
                                st_c.prune_older_than_days(DEFAULT_RETENTION_DAYS)?;
                            }
                            Ok(())
                        },
                    )
                    .await
                    {
                        Ok(Ok(())) => {}
                        Ok(Err(e)) => {
                            eprintln!("[web] 警告：定期上座率采样/清理失败: {e}")
                        }
                        Err(e) => {
                            eprintln!("[web] 警告：定期上座率采样/清理超时或队列已满: {e}")
                        }
                    }
                }
                if let Some(ref auth_db) = db_bg {
                    let db_c = auth_db.clone();
                    match run_blocking_bounded(
                        "定期 WAL checkpoint(warno_web.db)",
                        DEFAULT_BLOCKING_EXEC_TIMEOUT,
                        move || db_c.checkpoint_passive(),
                    )
                    .await
                    {
                        Ok(Ok(_)) => {}
                        Ok(Err(e)) => {
                            eprintln!("[web] 警告：定期 WAL checkpoint(warno_web.db) 失败: {e}")
                        }
                        Err(e) => {
                            eprintln!(
                                "[web] 警告：定期 WAL checkpoint(warno_web.db) 超时或队列已满: {e}"
                            )
                        }
                    }
                }
                if let Some(ref st_db) = stats_bg {
                    let st_c = st_db.clone();
                    match run_blocking_bounded(
                        "定期 WAL checkpoint(warno_stats.db)",
                        DEFAULT_BLOCKING_EXEC_TIMEOUT,
                        move || st_c.checkpoint_passive(),
                    )
                    .await
                    {
                        Ok(Ok(_)) => {}
                        Ok(Err(e)) => {
                            eprintln!("[web] 警告：定期 WAL checkpoint(warno_stats.db) 失败: {e}")
                        }
                        Err(e) => {
                            eprintln!(
                                "[web] 警告：定期 WAL checkpoint(warno_stats.db) 超时或队列已满: {e}"
                            )
                        }
                    }
                }
            }
        });
    }
}

enum SitePollOutcome {
    NotModified(u64),
    Updated {
        ver: String,
        rooms: HashMap<String, Value>,
        guard_cfg: HashMap<String, Value>,
        rev: Option<u64>,
    },
}

async fn fetch_site_once(
    client: &AgentClient,
    since_rev: Option<u64>,
    wait_s: u64,
) -> Result<SitePollOutcome, String> {
    // 优先走批量 /states（支持长轮询唤醒 + ETag 304 + 完整快照）
    match client.poll_states(false, since_rev, wait_s).await {
        Ok(StatesPollResult::NotModified { rev }) => {
            return Ok(SitePollOutcome::NotModified(rev));
        }
        Ok(StatesPollResult::Modified { data: val, rev })
            if val.get("ok").and_then(Value::as_bool) == Some(true) =>
        {
            if let Some(Value::Object(containers)) = val.get("containers") {
                let ver = val
                    .get("agent_version")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let mut rooms = HashMap::new();
                for (k, v) in containers {
                    rooms.insert(k.clone(), v.clone());
                }
                let mut guard_cfg = HashMap::new();
                if let Some(Value::Object(cfg)) = val.get("deckguard").and_then(|d| d.get("config"))
                {
                    for (k, v) in cfg {
                        guard_cfg.insert(k.clone(), v.clone());
                    }
                }
                return Ok(SitePollOutcome::Updated {
                    ver,
                    rooms,
                    guard_cfg,
                    rev,
                });
            }
        }
        _ => {}
    }

    // 兼容老节点：回退 /servers + /deckguard + 逐容器 /state
    let srvs = client
        .servers()
        .await
        .map_err(|e| format!("拉取 /servers 失败: {e}"))?;
    let names: Vec<String> = srvs
        .get("containers")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();

    let mut guard_cfg = HashMap::new();
    if let Ok(dg) = client.deckguard().await
        && let Some(Value::Object(cfg)) = dg.get("config")
    {
        for (k, v) in cfg {
            guard_cfg.insert(k.clone(), v.clone());
        }
    }

    let mut ver = String::new();
    let mut rooms = HashMap::new();
    for name in names {
        if let Ok(st) = client.state(&name, false).await {
            if ver.is_empty() {
                ver = st
                    .get("agent_version")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
            }
            rooms.insert(name, st);
        }
    }
    Ok(SitePollOutcome::Updated {
        ver,
        rooms,
        guard_cfg,
        rev: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_room_strips_secrets_and_pii() {
        let raw = json!({
            "container": "r1",
            "password_plain": "supersecret",
            "server": {
                "password_plain": "supersecret",
                "settings": { "Password": "supersecret", "ServerName": "Room1" }
            },
            "online_players": [
                { "id": "1", "name": "Alice", "ip": "1.2.3.4", "deck": "Fh...", "steam64": "76561198" }
            ]
        });
        let p = project_room(&raw);
        assert!(p.get("password_plain").is_none());
        assert!(p["server"].get("password_plain").is_none());
        assert_eq!(p["password_set"], true);
        assert_eq!(p["server"]["settings"]["Password"], "已设置");
        assert!(p["online_players"][0].get("ip").is_none());
        assert!(p["online_players"][0].get("deck").is_none());
        assert!(p["online_players"][0].get("steam64").is_none());
    }

    #[test]
    fn events_since_triggers_snapshot_on_future_cursor() {
        let store = Store::new(Vec::new(), "r1".into());
        store.push_event(json!({ "kind": "join", "room_id": "S1/r1" }));
        let (evs, complete, seq) = store.events_since(999, None, true);
        assert!(!complete);
        assert!(evs.is_empty());
        assert_eq!(seq, 1);
    }

    #[test]
    fn password_clear_survives_stale_poll_and_syncs_unset() {
        let cli = AgentClient::new("http://127.0.0.1:27960", "", "", 2).unwrap();
        let store = Store::new(
            vec![SiteConfig {
                site_id: "VPS1".into(),
                group_name: "G".into(),
                client: cli.clone(),
            }],
            "r1".into(),
        );
        let mut r_with_pw = HashMap::new();
        r_with_pw.insert(
            "warno-server1".into(),
            json!({ "server": { "boot_count": 1, "password_set": true, "password_plain": "333" } }),
        );
        store.apply_site_success(
            "VPS1",
            &cli,
            "0.2.7".into(),
            r_with_pw.clone(),
            HashMap::new(),
            None,
            None,
        );
        assert_eq!(
            store.room_passwords_for(None).get("VPS1/warno-server1"),
            Some(&json!("333"))
        );
        let (canon, bare, _) = store.resolve_room_client("VPS1/warno-server1").unwrap();
        assert_eq!(canon, "VPS1/warno-server1");
        assert_eq!(bare, "warno-server1");

        // 手动清除密码后，紧接着到达的旧快照不得把 "333" 写回
        store.set_room_password("VPS1/warno-server1", "", None);
        assert!(
            store
                .room_passwords_for(None)
                .get("VPS1/warno-server1")
                .is_none()
        );
        store.apply_site_success(
            "VPS1",
            &cli,
            "0.2.7".into(),
            r_with_pw,
            HashMap::new(),
            None,
            None,
        );
        assert!(
            store
                .room_passwords_for(None)
                .get("VPS1/warno-server1")
                .is_none()
        );

        // 若外部渠道直接清密（boot_count 未变但 password_set=false），也应同步清空
        store.set_room_password("VPS1/warno-server1", "444", None);
        let mut r_cleared = HashMap::new();
        r_cleared.insert(
            "warno-server1".into(),
            json!({ "server": { "boot_count": 1, "password_set": false, "password_plain": "" } }),
        );
        store.apply_site_success(
            "VPS1",
            &cli,
            "0.2.7".into(),
            r_cleared,
            HashMap::new(),
            None,
            None,
        );
        assert!(
            store
                .room_passwords_for(None)
                .get("VPS1/warno-server1")
                .is_none()
        );
    }

    #[test]
    fn volatile_uptime_and_rcon_at_do_not_emit_spurious_room_upsert() {
        let cli = AgentClient::new("https://127.0.0.1:27960", "tok", "", 3).unwrap();
        let store = Store::new(
            vec![SiteConfig {
                site_id: "VPS1".into(),
                group_name: "G".into(),
                client: cli.clone(),
            }],
            "v1".into(),
        );
        let mk_room = |uptime: u64, rcon_at: f64, lines: u64, last_ev: f64, map: &str| {
            let mut m = HashMap::new();
            m.insert(
                "warno-server1".into(),
                json!({
                    "uptime_s": uptime,
                    "rcon_at": rcon_at,
                    "lines_parsed": lines,
                    "last_event_at": last_ev,
                    "server": {
                        "map": map,
                        "boot_count": 1,
                        "last_event_at": last_ev,
                        "maps_ini_at": last_ev,
                        "rotation_at": last_ev,
                    },
                    "online_players": []
                }),
            );
            m
        };

        store.apply_site_success(
            "VPS1",
            &cli,
            "0.2.7".into(),
            mk_room(100, 1000.0, 50, 1000.5, "MapA"),
            HashMap::new(),
            None,
            None,
        );
        let seq_after_init = store.current_seq();

        // 仅心跳计时字段（含 server.last_event_at / maps_ini_at / rotation_at）变动，不应触发新的 room_upsert
        store.apply_site_success(
            "VPS1",
            &cli,
            "0.2.7".into(),
            mk_room(105, 1060.0, 55, 1060.8, "MapA"),
            HashMap::new(),
            None,
            None,
        );
        assert_eq!(store.current_seq(), seq_after_init);

        // 地图发生实质变化时，应立即推送 room_upsert
        store.apply_site_success(
            "VPS1",
            &cli,
            "0.2.7".into(),
            mk_room(110, 1065.0, 56, 1065.9, "MapB"),
            HashMap::new(),
            None,
            None,
        );
        assert_eq!(store.current_seq(), seq_after_init + 1);
    }
}
