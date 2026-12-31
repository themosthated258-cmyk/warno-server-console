//! 业务操作桥（对齐 `web/ops_bridge.py` + `web/rcon_policy.py`）。
//! 所有发往节点的请求一律剥离 `<site>/` 前缀，只发裸容器名。

use futures_util::future::join_all;
use indexmap::IndexMap;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, RwLock};
use warno_core::deck::{DeckEngine, GuardDecision, guard_decision, guard_filter};
use warno_core::eugen::{
    KNOWN_SERVER_VARS, MAX_RCON_LEN, SAFE_RCON_VARIABLE_KEYS, build_ban_cmd, build_kick_cmd,
    build_rename_cmd, build_setsvar_cmd, build_switch_side_cmd, build_unban_cmd,
    check_eugen_hard_limit, check_variable_conflicts, is_known_server_var, validate_rcon_command,
};
use warno_core::ini::{VALID_ID_RE, clamp_ban_ts, clean_ban_entries};
use warno_core::sync_util::read_unpoisoned;

use crate::agent_client::{AgentClient, AgentError};
use crate::db::{AuthDB, AuthUser, now_epoch};
use crate::stats_db::StatsDB;
use crate::store::Store;

#[derive(Debug, Clone)]
pub struct BanSyncRequest {
    pub rooms: Vec<String>,
    pub add_ids: Vec<String>,
    pub remove_ids: Vec<String>,
    pub exclude_ids: Vec<String>,
    pub add_map: IndexMap<String, i64>,
    pub hours: f64,
    pub merge_all: bool,
    pub dry_run: bool,
    pub reason: String,
}

impl Default for BanSyncRequest {
    fn default() -> Self {
        Self {
            rooms: Vec::new(),
            add_ids: Vec::new(),
            remove_ids: Vec::new(),
            exclude_ids: Vec::new(),
            add_map: IndexMap::new(),
            hours: 24.0,
            merge_all: false,
            dry_run: false,
            reason: String::new(),
        }
    }
}

fn build_merged_union(
    maps: &[IndexMap<String, i64>],
    add_ids: &[String],
    add_expires_at: i64,
    add_map: &IndexMap<String, i64>,
    remove_ids: &[String],
) -> IndexMap<String, i64> {
    let mut merged: IndexMap<String, i64> = IndexMap::new();
    for map in maps {
        for (id, ts) in map {
            let entry = merged.entry(id.clone()).or_insert(*ts);
            if *ts > *entry {
                *entry = *ts;
            }
        }
    }
    for id in add_ids {
        merged.insert(id.clone(), add_expires_at);
    }
    for (id, ts) in add_map {
        if *ts > 0 {
            merged.insert(id.clone(), clamp_ban_ts(*ts));
        }
    }
    for id in remove_ids {
        merged.shift_remove(id);
    }
    merged
}

#[allow(clippy::too_many_arguments)]
fn build_room_target(
    current: &IndexMap<String, i64>,
    merge_base: Option<&IndexMap<String, i64>>,
    add_ids: &[String],
    add_expires_at: i64,
    add_map: &IndexMap<String, i64>,
    remove_ids: &[String],
    exclude_ids: &[String],
) -> IndexMap<String, i64> {
    let mut target = match merge_base {
        Some(base) => base.clone(),
        None => current.clone(),
    };
    if merge_base.is_some() {
        for id in exclude_ids {
            if !current.contains_key(id) {
                target.shift_remove(id);
            }
        }
    }
    for id in add_ids {
        target.insert(id.clone(), add_expires_at);
    }
    for (id, ts) in add_map {
        if *ts > 0 {
            target.insert(id.clone(), clamp_ban_ts(*ts));
        }
    }
    for id in remove_ids {
        target.shift_remove(id);
    }
    target
}

/// 将封禁到期时间戳换算为 RCON `ban` 命令所需小时数：
/// 永久封禁（>= 2147483647）按 1_000_000 小时下发，其余至少按 1 小时并向上取整。
fn ban_cmd_hours(ts: i64, now_i: i64) -> f64 {
    if ts >= 2_147_483_647 {
        1_000_000.0
    } else {
        (((ts - now_i).max(3600) + 3599) / 3600) as f64
    }
}

/// 两个房间封禁表是否拥有相同的玩家 ID 集合（忽略到期时间戳秒级差异）。
fn bans_same_id_set(a: &IndexMap<String, i64>, b: &IndexMap<String, i64>) -> bool {
    a.len() == b.len() && a.keys().all(|k| b.contains_key(k))
}

/// 以 `reference` 为基准，返回 `own` 相对基准缺失的 ID 和多出的 ID（均已排序）。
fn bans_id_diff(
    own: &IndexMap<String, i64>,
    reference: &IndexMap<String, i64>,
) -> (Vec<String>, Vec<String>) {
    let mut missing: Vec<String> = reference
        .keys()
        .filter(|k| !own.contains_key(k.as_str()))
        .cloned()
        .collect();
    missing.sort();
    let mut extra: Vec<String> = own
        .keys()
        .filter(|k| !reference.contains_key(k.as_str()))
        .cloned()
        .collect();
    extra.sort();
    (missing, extra)
}

#[derive(Debug, Default)]
struct RoomDiff {
    add_map: IndexMap<String, i64>,
    remove_ids: Vec<String>,
    will_add_ids: Vec<String>,
    will_remove_ids: Vec<String>,
    ts_changed: usize,
}

fn diff_room(current: &IndexMap<String, i64>, target: &IndexMap<String, i64>) -> RoomDiff {
    let mut diff = RoomDiff::default();
    for (id, ts) in target {
        match current.get(id) {
            None => {
                diff.will_add_ids.push(id.clone());
                diff.add_map.insert(id.clone(), *ts);
            }
            Some(cur_ts) if cur_ts != ts => {
                diff.ts_changed += 1;
                diff.add_map.insert(id.clone(), *ts);
            }
            _ => {}
        }
    }
    for id in current.keys() {
        if !target.contains_key(id) {
            diff.will_remove_ids.push(id.clone());
            diff.remove_ids.push(id.clone());
        }
    }
    diff
}

#[derive(Clone)]
pub struct OpsBridge {
    pub store: Arc<Store>,
    pub db: Option<Arc<AuthDB>>,
    pub stats: Option<Arc<StatsDB>>,
    pub deck_engine: Arc<RwLock<DeckEngine>>,
}

impl OpsBridge {
    pub fn new(
        store: Arc<Store>,
        db: Option<Arc<AuthDB>>,
        stats: Option<Arc<StatsDB>>,
        deck_engine: Arc<RwLock<DeckEngine>>,
    ) -> Self {
        Self {
            store,
            db,
            stats,
            deck_engine,
        }
    }

    pub fn resolve(&self, room: &str) -> Result<(String, String, AgentClient), AgentError> {
        self.store
            .resolve_room_client(room)
            .ok_or_else(|| AgentError::http(404, None, format!("未知或重名房间: {room}")))
    }

    #[allow(clippy::too_many_arguments)]
    fn log_rcon_and_event(
        &self,
        user: Option<&AuthUser>,
        ip: &str,
        canon_room: &str,
        source: &str,
        cmd: &str,
        reply: &str,
        ok: bool,
    ) {
        let uname = user.map(|u| u.username.as_str()).unwrap_or("system");
        let role = user.map(|u| u.role.as_str()).unwrap_or("");
        if let Some(ref db) = self.db {
            db.log_rcon(uname, role, ip, canon_room, source, cmd, reply, ok);
        }
        let (site, bare) = canon_room
            .split_once('/')
            .map(|(s, b)| (s.to_string(), b.to_string()))
            .unwrap_or_else(|| (String::new(), canon_room.to_string()));
        self.store.push_event(json!({
            "kind": "rcon_log",
            "site": site,
            "room": bare,
            "room_id": canon_room,
            "source": source,
            "command": cmd,
            "reply": reply,
            "ok": ok,
            "username": uname,
        }));
    }

    #[allow(clippy::too_many_arguments)]
    async fn exec_rcon_inner(
        &self,
        client: &AgentClient,
        canon_room: &str,
        bare: &str,
        cmd: &str,
        source: &str,
        user: Option<&AuthUser>,
        ip: &str,
    ) -> Result<Value, AgentError> {
        if let Err(e) = validate_rcon_command(cmd, source == "deck_edit" || source == "guard") {
            return Err(AgentError::http(400, None, e.to_string()));
        }
        match client.rcon(bare, cmd).await {
            Ok(v) => {
                let ok = v.get("ok").and_then(Value::as_bool).unwrap_or(true);
                let reply = v
                    .get("reply")
                    .or_else(|| v.get("error"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                self.log_rcon_and_event(user, ip, canon_room, source, cmd, &reply, ok);
                Ok(v)
            }
            Err(e) => {
                self.log_rcon_and_event(user, ip, canon_room, source, cmd, &e.message, false);
                Err(e)
            }
        }
    }

    pub async fn rcon(
        &self,
        room: &str,
        cmd: &str,
        source: &str,
        user: Option<&AuthUser>,
        ip: &str,
    ) -> Result<Value, AgentError> {
        let (canon, bare, cli) = self.resolve(room)?;
        let res = self
            .exec_rcon_inner(&cli, &canon, &bare, cmd, source, user, ip)
            .await?;
        self.store.poke_room(&canon);
        Ok(res)
    }

    pub async fn kick(
        &self,
        room: &str,
        pid: &str,
        user: Option<&AuthUser>,
        ip: &str,
    ) -> Result<Value, AgentError> {
        let cmd = build_kick_cmd(pid).map_err(|e| AgentError::http(400, None, e.to_string()))?;
        self.rcon(room, &cmd, "action", user, ip).await
    }

    pub async fn switch_side(
        &self,
        room: &str,
        pid: &str,
        alliance: i64,
        user: Option<&AuthUser>,
        ip: &str,
    ) -> Result<Value, AgentError> {
        let alliance_i32 = i32::try_from(alliance)
            .map_err(|_| AgentError::http(400, None, "阵营值只能是 0 或 1"))?;
        let cmd = build_switch_side_cmd(pid, alliance_i32)
            .map_err(|e| AgentError::http(400, None, e.to_string()))?;
        let (canon, bare, cli) = self.resolve(room)?;
        let pid_t = pid.trim();
        // 直接向 agent 核对实时锁状态（避免轮询缓存 1~2 秒滞后导致跳边被旧锁弹回），失败再回退缓存快照
        let live_pin = cli.deckpins(Some(&bare)).await.ok().and_then(|v| {
            v.get("pins").and_then(Value::as_array).and_then(|pins| {
                pins.iter()
                    .find(|p| {
                        p.get("player_id").and_then(Value::as_str) == Some(pid_t)
                            && (p.get("mode").and_then(Value::as_str) == Some("alliance_only")
                                || p.get("lock_alliance").and_then(Value::as_i64).is_some())
                    })
                    .cloned()
            })
        });
        let active_pin = live_pin.or_else(|| {
            let snapshot = self.store.snapshot_for(Some(std::slice::from_ref(&canon)));
            canon.split_once('/').and_then(|(site, _)| {
                let rooms = snapshot.get("sites")?.get(site)?.as_array()?;
                let room_obj = rooms
                    .iter()
                    .find(|r| r.get("id").and_then(Value::as_str) == Some(canon.as_str()))?;
                let pins = room_obj.get("deck_pins")?.as_array()?;
                pins.iter()
                    .find(|p| {
                        p.get("player_id").and_then(Value::as_str) == Some(pid_t)
                            && (p.get("mode").and_then(Value::as_str) == Some("alliance_only")
                                || p.get("lock_alliance").and_then(Value::as_i64).is_some())
                    })
                    .cloned()
            })
        });
        if let Some(pin) = active_pin {
            let actor = user.map(|u| u.username.as_str()).unwrap_or("");
            let payload = json!({
                "action": "set",
                "container": bare,
                "player_id": pid_t,
                "player_name": pin.get("player_name").and_then(Value::as_str).unwrap_or(""),
                "deck_code": "",
                "division_name": "",
                "mode": "alliance_only",
                "lock_alliance": alliance,
                "scope": pin.get("scope").and_then(Value::as_str).unwrap_or("room"),
                "persistent": pin.get("persistent").and_then(Value::as_bool).unwrap_or(false),
                "expires_at": pin.get("expires_at").cloned().unwrap_or(Value::Null),
                "actor": actor,
            });
            cli.deckpin(&payload).await?;
            self.store.poke_room(&canon);
        }
        self.rcon(room, &cmd, "action", user, ip).await
    }

    pub async fn rename(
        &self,
        room: &str,
        pid: &str,
        name: &str,
        user: Option<&AuthUser>,
        ip: &str,
    ) -> Result<Value, AgentError> {
        let cmd =
            build_rename_cmd(pid, name).map_err(|e| AgentError::http(400, None, e.to_string()))?;
        self.rcon(room, &cmd, "action", user, ip).await
    }

    pub async fn set_map(
        &self,
        room: &str,
        map_code: &str,
        user: Option<&AuthUser>,
        ip: &str,
    ) -> Result<Value, AgentError> {
        let cmd = build_setsvar_cmd("Map", Some(map_code))
            .map_err(|e| AgentError::http(400, None, e.to_string()))?;
        self.rcon(room, &cmd, "action", user, ip).await
    }

    pub async fn deck_push(
        &self,
        room: &str,
        pid: &str,
        deck_code: &str,
        user: Option<&AuthUser>,
        ip: &str,
    ) -> Result<Value, AgentError> {
        let pid_t = pid.trim();
        let code_t = deck_code.trim();
        if !VALID_ID_RE.is_match(pid_t) {
            return Err(AgentError::http(400, None, "玩家 ID 不合法"));
        }
        if code_t.is_empty() || code_t.contains(['\r', '\n', '\0']) || code_t.len() > MAX_RCON_LEN {
            return Err(AgentError::http(400, None, "卡组码不合法或过长"));
        }
        let cmd = format!("setpvar {pid_t} PlayerDeckContent {code_t}");
        let mut res = self.rcon(room, &cmd, "deck_edit", user, ip).await?;

        // 推送后短轮询核对游戏房是否已回显目标卡组码（最多 ~1s，给明确生效回执）
        let mut verified = false;
        let mut actual_code = String::new();
        if let Ok((_canon, bare, cli)) = self.resolve(room) {
            for _ in 0..4 {
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                if let Ok(st) = cli.state(&bare, false).await
                    && let Some(arr) = st.get("online_players").and_then(Value::as_array)
                    && let Some(p) = arr
                        .iter()
                        .find(|x| x.get("id").and_then(Value::as_str) == Some(pid_t))
                {
                    actual_code = p
                        .get("deck")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    if actual_code == code_t {
                        verified = true;
                        break;
                    }
                }
            }
        }
        if let Value::Object(ref mut m) = res {
            m.insert("verified".to_string(), Value::Bool(verified));
            m.insert("actual_code".to_string(), Value::String(actual_code));
        }
        Ok(res)
    }

    pub async fn get_deck_pins(&self, room: &str) -> Result<Value, AgentError> {
        let (canon, bare, cli) = self.resolve(room)?;
        let mut res = cli.deckpins(Some(&bare)).await?;
        if let Value::Object(ref mut m) = res {
            m.insert("room".to_string(), Value::String(canon));
        }
        Ok(res)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn set_deck_pin(
        &self,
        room: &str,
        pid: &str,
        deck_code: &str,
        mode: &str,
        lock_alliance: Option<i64>,
        player_name: Option<&str>,
        scope: Option<&str>,
        persistent: bool,
        expires_at: Option<f64>,
        user: Option<&AuthUser>,
        ip: &str,
    ) -> Result<Value, AgentError> {
        let pid_t = pid.trim();
        let code_t = deck_code.trim();
        if !VALID_ID_RE.is_match(pid_t) {
            return Err(AgentError::http(400, None, "玩家 ID 不合法"));
        }
        let mode_t = match mode.trim() {
            "" | "any_division" => "any_division",
            "by_division" => "by_division",
            "alliance_only" => "alliance_only",
            _ => return Err(AgentError::http(400, None, "锁定模式无效")),
        };
        if let Some(a) = lock_alliance
            && a != 0
            && a != 1
        {
            return Err(AgentError::http(
                400,
                None,
                "锁阵营参数仅支持 0(北约) / 1(华约)",
            ));
        }
        if mode_t == "alliance_only" {
            if lock_alliance.is_none() {
                return Err(AgentError::http(
                    400,
                    None,
                    "独立锁阵营必须指定 lock_alliance 为 0(北约) 或 1(华约)",
                ));
            }
            if code_t.contains(['\r', '\n', '\0']) || code_t.len() > MAX_RCON_LEN {
                return Err(AgentError::http(400, None, "卡组码不合法或过长"));
            }
        } else if code_t.is_empty()
            || code_t.contains(['\r', '\n', '\0'])
            || code_t.len() > MAX_RCON_LEN
        {
            return Err(AgentError::http(400, None, "卡组码不合法或过长"));
        }
        let division_name = if mode_t == "alliance_only" {
            None
        } else {
            let eng = read_unpoisoned(&self.deck_engine);
            eng.decode_deck(code_t, &HashSet::new())
                .ok()
                .map(|d| d.div_name)
                .filter(|s| !s.is_empty())
        };
        let (canon, bare, cli) = self.resolve(room)?;
        let actor = user.map(|u| u.username.as_str()).unwrap_or("");
        let role = user.map(|u| u.role.as_str()).unwrap_or("");
        let payload = json!({
            "action": "set",
            "container": bare,
            "player_id": pid_t,
            "player_name": player_name.unwrap_or(""),
            "deck_code": code_t,
            "division_name": division_name.unwrap_or_default(),
            "mode": mode_t,
            "lock_alliance": lock_alliance,
            "scope": scope.unwrap_or("room"),
            "persistent": persistent,
            "expires_at": expires_at,
            "actor": actor,
        });
        let mut res = cli.deckpin(&payload).await?;
        self.store.poke_room(&canon);
        if let Some(ref db) = self.db {
            db.log_audit(
                actor,
                role,
                ip,
                "deck_pin_set",
                &canon,
                pid_t,
                &json!({
                    "mode": mode_t,
                    "lock_alliance": lock_alliance,
                    "pushed": res.get("pushed").and_then(Value::as_bool).unwrap_or(false),
                    "conflict_alliance": res.get("conflict_alliance").and_then(Value::as_bool).unwrap_or(false),
                }),
                true,
                "ok",
            );
        }
        if let Value::Object(ref mut m) = res {
            m.insert("room".to_string(), Value::String(canon));
        }
        Ok(res)
    }

    pub async fn remove_deck_pin(
        &self,
        room: &str,
        pid: &str,
        division_id: Option<u32>,
        mode: Option<&str>,
        user: Option<&AuthUser>,
        ip: &str,
    ) -> Result<Value, AgentError> {
        let pid_t = pid.trim();
        if pid_t != "*" && !VALID_ID_RE.is_match(pid_t) {
            return Err(AgentError::http(400, None, "玩家 ID 不合法"));
        }
        let mode_filter = match mode.map(str::trim).filter(|s| !s.is_empty()) {
            None => None,
            Some("any_division") => Some("any_division"),
            Some("by_division") => Some("by_division"),
            Some("alliance_only") => Some("alliance_only"),
            Some(_) => return Err(AgentError::http(400, None, "解锁模式无效")),
        };
        let (canon, bare, cli) = self.resolve(room)?;
        let actor = user.map(|u| u.username.as_str()).unwrap_or("");
        let role = user.map(|u| u.role.as_str()).unwrap_or("");
        let payload = json!({
            "action": "remove",
            "container": bare,
            "player_id": pid_t,
            "division_id": division_id,
            "mode": mode_filter,
            "actor": actor,
        });
        let mut res = cli.deckpin(&payload).await?;
        self.store.poke_room(&canon);
        if let Some(ref db) = self.db {
            db.log_audit(
                actor,
                role,
                ip,
                "deck_pin_remove",
                &canon,
                pid_t,
                &json!({
                    "division_id": division_id,
                    "mode": mode_filter,
                    "removed": res.get("removed").and_then(Value::as_u64).unwrap_or(0),
                }),
                true,
                "ok",
            );
        }
        if let Value::Object(ref mut m) = res {
            m.insert("room".to_string(), Value::String(canon));
        }
        Ok(res)
    }

    pub async fn setting(
        &self,
        room: &str,
        key: &str,
        value: &str,
        user: Option<&AuthUser>,
        ip: &str,
    ) -> Result<Value, AgentError> {
        // BUG-022：仅发 RCON setsvar，绝不写 variables.ini
        let cmd = build_setsvar_cmd(key, Some(value))
            .map_err(|e| AgentError::http(400, None, e.to_string()))?;
        let mut res = self.rcon(room, &cmd, "setting", user, ip).await?;
        if let Value::Object(ref mut m) = res {
            m.insert("persisted".to_string(), Value::Bool(false));
        }
        Ok(res)
    }

    pub async fn restart(&self, room: &str) -> Result<Value, AgentError> {
        let (canon, bare, cli) = self.resolve(room)?;
        let res = cli.restart(std::slice::from_ref(&bare)).await?;
        self.store.set_room_password(&canon, "", self.db.as_deref());
        self.store.poke_room(&canon);
        Ok(res)
    }

    fn online_players_for(&self, canon: &str) -> i64 {
        let snap = self.store.snapshot_for(None);
        let Some(sites) = snap.get("sites").and_then(Value::as_object) else {
            return 0;
        };
        for rooms in sites.values() {
            let Some(arr) = rooms.as_array() else {
                continue;
            };
            for room in arr {
                if room.get("id").and_then(Value::as_str) != Some(canon) {
                    continue;
                }
                if let Some(n) = room.get("players_online").and_then(Value::as_i64) {
                    return n;
                }
                if let Some(n) = room.get("online_players").and_then(Value::as_i64) {
                    return n;
                }
                if let Some(players) = room.get("players").and_then(Value::as_array) {
                    return players.len() as i64;
                }
            }
        }
        0
    }

    /// 封禁前先拍在线玩家快照（保留原名/SteamID），并钳制 int32 到期时间戳（BUG-015）。
    /// 并发对每个目标房下发 RCON，同时按节点写盘；任一房失败不阻断其它房。
    #[allow(clippy::too_many_arguments)]
    pub async fn ban(
        &self,
        room: &str,
        pids: &[String],
        hours: f64,
        target_rooms: &[String],
        merge_all: bool,
        reason: &str,
        scope: &str,
        user: Option<&AuthUser>,
        ip: &str,
    ) -> Result<Value, AgentError> {
        let (canon, bare, cli) = self.resolve(room)?;
        for pid in pids {
            if !VALID_ID_RE.is_match(pid.trim()) {
                return Err(AgentError::http(400, None, format!("非法玩家 ID: {pid}")));
            }
        }
        // 在踢出/封禁前抓取玩家快照
        let mut snaps: HashMap<String, (String, String)> = HashMap::new();
        if let Ok(st) = cli.state(&bare, true).await {
            for key in ["online_players", "players"] {
                if let Some(arr) = st.get(key).and_then(Value::as_array) {
                    for p in arr {
                        if let Some(id) = p.get("id").and_then(Value::as_str) {
                            let name = p
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string();
                            let steam = p
                                .get("steam64")
                                .or_else(|| p.get("steam_id"))
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string();
                            snaps.entry(id.to_string()).or_insert((name, steam));
                        }
                    }
                }
            }
        }
        let now = now_epoch();
        let expires_at = if hours <= 0.0 {
            2147483647
        } else {
            clamp_ban_ts((now + hours * 3600.0) as i64)
        };
        let rooms_to_hit = if target_rooms.is_empty() {
            vec![canon.clone()]
        } else {
            target_rooms.to_vec()
        };
        let mut targets: Vec<(String, String, AgentClient)> = Vec::new();
        let mut seen = HashSet::new();
        for r in &rooms_to_hit {
            let (c, b, rcli) = self.resolve(r)?;
            if seen.insert(c.clone()) {
                targets.push((c, b, rcli));
            }
        }
        if let Some(ref db) = self.db {
            let actor = user.map(|u| u.username.as_str()).unwrap_or("");
            for (c, _, _) in &targets {
                for pid in pids {
                    let (name, steam) = snaps.get(pid).cloned().unwrap_or_default();
                    if !name.is_empty() || !steam.is_empty() {
                        db.upsert_player_profile(pid, &name, &steam);
                    }
                    db.upsert_ban_record(
                        pid,
                        &name,
                        &name,
                        &steam,
                        reason,
                        actor,
                        expires_at,
                        if merge_all { "all" } else { scope },
                        std::slice::from_ref(c),
                    );
                }
            }
        }
        // 并发给每个目标房下发 RCON 实时封禁
        let ban_hours = if hours <= 0.0 { 1_000_000.0 } else { hours };
        let now_i = now as i64;
        let rcon_outcomes: Vec<bool> = join_all(targets.iter().map(|(c, b, rcli)| async move {
            let mut room_ok = true;
            for pid in pids {
                match build_ban_cmd(pid, ban_hours, now_i) {
                    Ok(cmd) => {
                        match self
                            .exec_rcon_inner(rcli, c, b, &cmd, "ban", user, ip)
                            .await
                        {
                            Ok(v) => {
                                if !v.get("ok").and_then(Value::as_bool).unwrap_or(true) {
                                    room_ok = false;
                                }
                            }
                            Err(_) => room_ok = false,
                        }
                    }
                    Err(_) => room_ok = false,
                }
            }
            room_ok
        }))
        .await;
        // 按节点写盘
        let mut grouped: HashMap<String, (AgentClient, Vec<usize>)> = HashMap::new();
        for (idx, (_c, b, rcli)) in targets.iter().enumerate() {
            let entry = grouped
                .entry(rcli.base_url.clone())
                .or_insert_with(|| (rcli.clone(), Vec::new()));
            if !entry.1.iter().any(|i| targets[*i].1 == *b) {
                entry.1.push(idx);
            }
        }
        let mut file_outcomes: Vec<(bool, String)> =
            vec![(false, "未写盘".to_string()); targets.len()];
        let mut results = Vec::new();
        let ban_actor = user.map(|u| u.username.as_str()).unwrap_or("system");
        for (_base, (rcli, idxs)) in grouped {
            let rlist: Vec<String> = idxs.iter().map(|i| targets[*i].1.clone()).collect();
            match rcli.ban(&rlist, pids, hours, ban_actor).await {
                Ok(v) => {
                    for idx in &idxs {
                        let b = &targets[*idx].1;
                        let status = v
                            .get("results")
                            .and_then(|r| r.get(b))
                            .and_then(Value::as_str)
                            .unwrap_or("ok")
                            .to_string();
                        let ok = status.starts_with("ok");
                        file_outcomes[*idx] = (ok, status);
                    }
                    results.push(v);
                }
                Err(e) => {
                    for idx in &idxs {
                        file_outcomes[*idx] = (false, e.message.clone());
                    }
                    results.push(json!({ "ok": false, "error": e.message }));
                }
            }
        }
        let mut per_room = Vec::with_capacity(targets.len());
        let mut rcon_ok_count = 0usize;
        let mut file_ok_count = 0usize;
        for (idx, (c, _, _)) in targets.iter().enumerate() {
            let rcon_ok = rcon_outcomes[idx];
            if rcon_ok {
                rcon_ok_count += 1;
            }
            let (file_ok, file_note) = file_outcomes[idx].clone();
            if file_ok {
                file_ok_count += 1;
            }
            per_room.push(json!({
                "room": c,
                "rcon_ok": rcon_ok,
                "rcon_note": if rcon_ok { "即时生效" } else { "RCON 跳过（已写盘，重启或空房重载后生效）" },
                "file_ok": file_ok,
                "file_note": file_note,
            }));
        }
        if let Some(ref st) = self.stats {
            let ban_until = if hours <= 0.0 || expires_at >= 2_147_483_647 {
                None
            } else {
                Some(expires_at as f64)
            };
            for pid in pids {
                let _ = st.record_ban(pid, now, ban_until, reason);
            }
        }
        self.store.poke_room(&canon);
        let rooms_count = targets.len();
        Ok(json!({
            "ok": true,
            "expires_at": expires_at,
            "rooms_count": rooms_count,
            "rcon_ok_count": rcon_ok_count,
            "file_ok_count": file_ok_count,
            "summary": format!(
                "共 {} 房：RCON 即时生效 {} 房，写盘成功 {} 房",
                rooms_count, rcon_ok_count, file_ok_count
            ),
            "per_room": per_room,
            "results": results,
        }))
    }

    pub async fn unban(
        &self,
        room: &str,
        pids: &[String],
        target_rooms: &[String],
        merge_all: bool,
        user: Option<&AuthUser>,
        ip: &str,
    ) -> Result<Value, AgentError> {
        let (canon, _bare, _cli) = self.resolve(room)?;
        let rooms_to_hit = if target_rooms.is_empty() {
            vec![canon.clone()]
        } else {
            target_rooms.to_vec()
        };
        let mut targets: Vec<(String, String, AgentClient)> = Vec::new();
        let mut seen = HashSet::new();
        for r in &rooms_to_hit {
            let (c, b, rcli) = self.resolve(r)?;
            if seen.insert(c.clone()) {
                targets.push((c, b, rcli));
            }
        }
        // 并发给每个目标房下发 RCON 解封
        let rcon_outcomes: Vec<bool> = join_all(targets.iter().map(|(c, b, rcli)| async move {
            let mut room_ok = true;
            for pid in pids {
                match build_unban_cmd(pid) {
                    Ok(cmd) => {
                        match self
                            .exec_rcon_inner(rcli, c, b, &cmd, "unban", user, ip)
                            .await
                        {
                            Ok(v) => {
                                if !v.get("ok").and_then(Value::as_bool).unwrap_or(true) {
                                    room_ok = false;
                                }
                            }
                            Err(_) => room_ok = false,
                        }
                    }
                    Err(_) => room_ok = false,
                }
            }
            room_ok
        }))
        .await;
        // 按节点写盘
        let mut grouped: HashMap<String, (AgentClient, Vec<usize>)> = HashMap::new();
        for (idx, (_c, b, rcli)) in targets.iter().enumerate() {
            let entry = grouped
                .entry(rcli.base_url.clone())
                .or_insert_with(|| (rcli.clone(), Vec::new()));
            if !entry.1.iter().any(|i| targets[*i].1 == *b) {
                entry.1.push(idx);
            }
        }
        let mut file_outcomes: Vec<(bool, String)> =
            vec![(false, "未写盘".to_string()); targets.len()];
        let mut results = Vec::new();
        let unban_actor = user.map(|u| u.username.as_str()).unwrap_or("system");
        for (_base, (rcli, idxs)) in grouped {
            let rlist: Vec<String> = idxs.iter().map(|i| targets[*i].1.clone()).collect();
            match rcli.unban(&rlist, pids, unban_actor).await {
                Ok(v) => {
                    for idx in &idxs {
                        let b = &targets[*idx].1;
                        let status = v
                            .get("results")
                            .and_then(|r| r.get(b))
                            .and_then(Value::as_str)
                            .unwrap_or("ok")
                            .to_string();
                        let ok = status.starts_with("ok");
                        file_outcomes[*idx] = (ok, status);
                    }
                    results.push(v);
                }
                Err(e) => {
                    for idx in &idxs {
                        file_outcomes[*idx] = (false, e.message.clone());
                    }
                    results.push(json!({ "ok": false, "error": e.message }));
                }
            }
        }
        let mut per_room = Vec::with_capacity(targets.len());
        let mut rcon_ok_count = 0usize;
        let mut file_ok_count = 0usize;
        for (idx, (c, _, _)) in targets.iter().enumerate() {
            let rcon_ok = rcon_outcomes[idx];
            if rcon_ok {
                rcon_ok_count += 1;
            }
            let (file_ok, file_note) = file_outcomes[idx].clone();
            if file_ok {
                file_ok_count += 1;
            }
            per_room.push(json!({
                "room": c,
                "rcon_ok": rcon_ok,
                "rcon_note": if rcon_ok { "即时生效" } else { "RCON 跳过（已写盘，重启或空房重载后生效）" },
                "file_ok": file_ok,
                "file_note": file_note,
            }));
        }
        if let Some(ref db) = self.db {
            let canon_rooms: Vec<String> = targets.iter().map(|(c, _, _)| c.clone()).collect();
            if merge_all {
                db.remove_ban_records(pids, None);
            } else {
                db.remove_ban_records(pids, Some(&canon_rooms));
            }
        }
        if let Some(ref st) = self.stats {
            for pid in pids {
                let _ = st.clear_ban(pid);
            }
        }
        self.store.poke_room(&canon);
        let rooms_count = targets.len();
        Ok(json!({
            "ok": true,
            "rooms_count": rooms_count,
            "rcon_ok_count": rcon_ok_count,
            "file_ok_count": file_ok_count,
            "summary": format!(
                "共 {} 房：RCON 即时生效 {} 房，写盘成功 {} 房",
                rooms_count, rcon_ok_count, file_ok_count
            ),
            "per_room": per_room,
            "results": results,
        }))
    }

    pub async fn get_bans(&self, room: &str) -> Result<Value, AgentError> {
        let (_canon, bare, cli) = self.resolve(room)?;
        let mut res = cli.get_bans(&bare).await?;
        let pids: Vec<String> = res
            .get("bans")
            .and_then(Value::as_object)
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default();
        if !pids.is_empty()
            && let Some(ref db) = self.db
        {
            let b_recs = db.get_ban_records(&pids);
            let profs = db.get_player_profiles(&pids);
            let mut details = Map::new();
            for pid in &pids {
                let rec = b_recs.get(pid);
                let prof = profs.get(pid);
                details.insert(
                    pid.clone(),
                    json!({
                        "expires_at": rec.and_then(|v| v.get("expires_at")).cloned().unwrap_or(json!(0)),
                        "original_name": rec.and_then(|v| v.get("original_name")).or_else(|| prof.and_then(|p| p.get("original_name"))).cloned().unwrap_or(json!("")),
                        "last_name": rec.and_then(|v| v.get("last_name")).or_else(|| prof.and_then(|p| p.get("last_name"))).cloned().unwrap_or(json!("")),
                        "steam_id": rec.and_then(|v| v.get("steam_id")).or_else(|| prof.and_then(|p| p.get("steam_id"))).cloned().unwrap_or(json!("")),
                        "reason": rec.and_then(|v| v.get("reason")).cloned().unwrap_or(json!("")),
                        "banned_by": rec.and_then(|v| v.get("banned_by")).cloned().unwrap_or(json!("")),
                        "banned_at": rec.and_then(|v| v.get("banned_at")).cloned().unwrap_or(json!(null)),
                        "scope": rec.and_then(|v| v.get("scope")).cloned().unwrap_or(json!("room")),
                    }),
                );
            }
            if let Value::Object(ref mut m) = res {
                m.insert("details".to_string(), Value::Object(details));
            }
        }
        Ok(res)
    }

    pub async fn ban_sync(
        &self,
        room: &str,
        req: &BanSyncRequest,
        user: Option<&AuthUser>,
        ip: &str,
    ) -> Result<Value, AgentError> {
        let (canon, _bare, _cli) = self.resolve(room)?;
        let all_rooms = self.store.all_canonical_rooms();
        let rooms_to_hit = if req.rooms.is_empty() {
            if req.merge_all {
                all_rooms
            } else {
                vec![canon.clone()]
            }
        } else {
            req.rooms.clone()
        };
        let mut targets: Vec<(String, String, AgentClient)> = Vec::new();
        let mut seen = HashSet::new();
        for r in &rooms_to_hit {
            let (c, b, rcli) = self.resolve(r)?;
            if seen.insert(c.clone()) {
                targets.push((c, b, rcli));
            }
        }
        if targets.is_empty() {
            return Ok(json!({
                "ok": true,
                "dry_run": req.dry_run,
                "persist": {
                    "ok": true,
                    "total_bans": 0,
                    "rooms_count": 0,
                    "updated_rooms": 0,
                    "skipped_rooms": 0,
                    "expired_pruned": 0,
                    "clamped_overflow": 0,
                    "comments_stripped": 0,
                    "partial_ids": [],
                    "per_room": [],
                    "results": [],
                }
            }));
        }
        let now = now_epoch();
        let now_i = now as i64;
        let fetched = join_all(targets.iter().map(|t| t.2.get_bans(&t.1))).await;
        let mut current_maps: Vec<IndexMap<String, i64>> = Vec::with_capacity(targets.len());
        let mut room_cleanup: Vec<(usize, usize)> = Vec::with_capacity(targets.len());
        let mut expired_pruned = 0usize;
        let mut clamped_overflow = 0usize;
        for res in fetched {
            let v = res?;
            let mut raw: IndexMap<String, String> = IndexMap::new();
            if let Some(obj) = v.get("bans").and_then(Value::as_object) {
                for (k, val) in obj {
                    let s = match val {
                        Value::String(s) => s.clone(),
                        Value::Number(n) => n.to_string(),
                        _ => continue,
                    };
                    raw.insert(k.clone(), s);
                }
            }
            let cleaned = clean_ban_entries(&raw, now_i);
            expired_pruned += cleaned.expired_pruned;
            clamped_overflow += cleaned.clamped_overflow;
            room_cleanup.push((cleaned.expired_pruned, cleaned.clamped_overflow));
            let mut map = IndexMap::new();
            for (k, ts_s) in &cleaned.bans {
                if let Ok(ts) = ts_s.parse::<i64>() {
                    map.insert(k.clone(), ts);
                }
            }
            current_maps.push(map);
        }
        let add_expires_at = if req.hours <= 0.0 {
            2147483647
        } else {
            clamp_ban_ts(now_i + (req.hours * 3600.0) as i64)
        };
        let mut add_map_clean: IndexMap<String, i64> = IndexMap::new();
        for (k, ts) in &req.add_map {
            if *ts > 0 {
                add_map_clean.insert(k.clone(), clamp_ban_ts(*ts));
            }
        }
        let merged_union = if req.merge_all {
            Some(build_merged_union(
                &current_maps,
                &req.add_ids,
                add_expires_at,
                &add_map_clean,
                &req.remove_ids,
            ))
        } else {
            None
        };
        // partial_ids：在至少 1 个房存在、且在至少 1 个房缺失的 ID
        let partial_raw: Vec<(String, i64, Vec<String>, Vec<String>)> = if req.merge_all {
            let mut union_cur: IndexMap<String, i64> = IndexMap::new();
            for map in &current_maps {
                for (id, ts) in map {
                    let entry = union_cur.entry(id.clone()).or_insert(*ts);
                    if *ts > *entry {
                        *entry = *ts;
                    }
                }
            }
            let mut out = Vec::new();
            for (id, ts) in &union_cur {
                let present_rooms: Vec<String> = targets
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| current_maps[*i].contains_key(id))
                    .map(|(_, t)| t.0.clone())
                    .collect();
                if present_rooms.is_empty() || present_rooms.len() == targets.len() {
                    continue;
                }
                let missing_rooms: Vec<String> = targets
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| !current_maps[*i].contains_key(id))
                    .map(|(_, t)| t.0.clone())
                    .collect();
                out.push((id.clone(), *ts, present_rooms, missing_rooms));
            }
            out
        } else {
            Vec::new()
        };
        let mut target_maps: Vec<IndexMap<String, i64>> = Vec::with_capacity(targets.len());
        let mut plans: Vec<RoomDiff> = Vec::with_capacity(targets.len());
        for cur_map in &current_maps {
            let target = build_room_target(
                cur_map,
                merged_union.as_ref(),
                &req.add_ids,
                add_expires_at,
                &add_map_clean,
                &req.remove_ids,
                &req.exclude_ids,
            );
            let diff = diff_room(cur_map, &target);
            target_maps.push(target);
            plans.push(diff);
        }
        let mut needed_ids: HashSet<String> = HashSet::new();
        for plan in &plans {
            for id in plan.add_map.keys() {
                needed_ids.insert(id.clone());
            }
            for id in &plan.will_remove_ids {
                needed_ids.insert(id.clone());
            }
        }
        for (id, _, _, _) in &partial_raw {
            needed_ids.insert(id.clone());
        }
        let needed_vec: Vec<String> = needed_ids.into_iter().collect();
        let profiles = self
            .db
            .as_ref()
            .map(|db| db.get_player_profiles(&needed_vec))
            .unwrap_or_default();
        let name_of = |id: &str| -> String {
            profiles
                .get(id)
                .and_then(|p| {
                    let last = p.get("last_name").and_then(Value::as_str).unwrap_or("");
                    let orig = p.get("original_name").and_then(Value::as_str).unwrap_or("");
                    if !last.is_empty() {
                        Some(last.to_string())
                    } else if !orig.is_empty() {
                        Some(orig.to_string())
                    } else {
                        None
                    }
                })
                .unwrap_or_default()
        };
        let partial_ids_json: Vec<Value> = partial_raw
            .iter()
            .map(|(id, ts, present_rooms, missing_rooms)| {
                json!({
                    "id": id,
                    "name": name_of(id),
                    "expires_at": ts,
                    "present_rooms": present_rooms,
                    "missing_rooms": missing_rooms,
                })
            })
            .collect();
        let mut all_target_ids = HashSet::new();
        for map in &target_maps {
            for id in map.keys() {
                all_target_ids.insert(id.clone());
            }
        }
        let total_bans = all_target_ids.len();
        let mut per_room = Vec::with_capacity(targets.len());
        let mut updated_rooms = 0usize;
        let mut skipped_rooms = 0usize;
        if req.dry_run {
            for i in 0..targets.len() {
                let plan = &plans[i];
                let cleanup_changed = room_cleanup[i].0 > 0 || room_cleanup[i].1 > 0;
                let changed =
                    !plan.add_map.is_empty() || !plan.remove_ids.is_empty() || cleanup_changed;
                if !changed {
                    skipped_rooms += 1;
                }
                let will_add: Vec<Value> = plan
                    .will_add_ids
                    .iter()
                    .map(|id| {
                        json!({
                            "id": id,
                            "name": name_of(id),
                            "ts": target_maps[i].get(id).copied().unwrap_or(0),
                        })
                    })
                    .collect();
                let will_remove: Vec<Value> = plan
                    .will_remove_ids
                    .iter()
                    .map(|id| json!({ "id": id, "name": name_of(id) }))
                    .collect();
                per_room.push(json!({
                    "room": targets[i].0,
                    "online_players": self.online_players_for(&targets[i].0),
                    "changed": changed,
                    "will_add": will_add,
                    "will_remove": will_remove,
                    "ts_changed": plan.ts_changed,
                    "expired_pruned": room_cleanup[i].0,
                    "clamped_overflow": room_cleanup[i].1,
                    "current_count": current_maps[i].len(),
                    "target_count": target_maps[i].len(),
                    "updated": false,
                    "status": if changed { "预演（未写盘）" } else { "无变化" },
                }));
            }
            return Ok(json!({
                "ok": true,
                "dry_run": true,
                "persist": {
                    "ok": true,
                    "total_bans": total_bans,
                    "rooms_count": targets.len(),
                    "updated_rooms": 0,
                    "skipped_rooms": skipped_rooms,
                    "expired_pruned": expired_pruned,
                    "clamped_overflow": clamped_overflow,
                    "comments_stripped": 0,
                    "partial_ids": partial_ids_json,
                    "per_room": per_room,
                }
            }));
        }
        let actor = user.map(|u| u.username.as_str()).unwrap_or("system");
        struct ExecOutcome {
            changed: bool,
            updated: bool,
            status: String,
            rcon_ok: bool,
            rcon_note: String,
            comments_stripped: usize,
            result: Option<Value>,
        }
        // 多个房间并发执行：每个房间先下发 RCON 使内存即时生效，再原子写盘；
        // 单房 RCON/写盘失败不阻断其它房。
        let outcomes: Vec<ExecOutcome> = join_all((0..targets.len()).map(|i| {
            let plan = &plans[i];
            let target = &targets[i];
            let cleanup = room_cleanup[i];
            async move {
                let cleanup_changed = cleanup.0 > 0 || cleanup.1 > 0;
                let changed =
                    !plan.add_map.is_empty() || !plan.remove_ids.is_empty() || cleanup_changed;
                if !changed {
                    return ExecOutcome {
                        changed: false,
                        updated: false,
                        status: "无变化（已跳过）".to_string(),
                        rcon_ok: true,
                        rcon_note: "无 RCON 变更".to_string(),
                        comments_stripped: 0,
                        result: None,
                    };
                }
                let mut rcon_total = 0usize;
                let mut rcon_ok_cmds = 0usize;
                for (id, ts) in &plan.add_map {
                    rcon_total += 1;
                    let hours = ban_cmd_hours(*ts, now_i);
                    if let Ok(cmd) = build_ban_cmd(id, hours, now_i)
                        && let Ok(v) = self
                            .exec_rcon_inner(
                                &target.2, &target.0, &target.1, &cmd, "ban_sync", user, ip,
                            )
                            .await
                        && v.get("ok").and_then(Value::as_bool).unwrap_or(true)
                    {
                        rcon_ok_cmds += 1;
                    }
                }
                for id in &plan.remove_ids {
                    rcon_total += 1;
                    if let Ok(cmd) = build_unban_cmd(id)
                        && let Ok(v) = self
                            .exec_rcon_inner(
                                &target.2, &target.0, &target.1, &cmd, "ban_sync", user, ip,
                            )
                            .await
                        && v.get("ok").and_then(Value::as_bool).unwrap_or(true)
                    {
                        rcon_ok_cmds += 1;
                    }
                }
                let rcon_ok = rcon_total == 0 || rcon_ok_cmds == rcon_total;
                let rcon_note = if rcon_total == 0 {
                    "无 RCON 变更".to_string()
                } else if rcon_ok {
                    "RCON 即时生效".to_string()
                } else {
                    format!(
                        "RCON 部分跳过（成功 {}/{}，已写盘）",
                        rcon_ok_cmds, rcon_total
                    )
                };
                let mut add_map_obj = Map::new();
                for (id, ts) in &plan.add_map {
                    add_map_obj.insert(id.clone(), json!(ts));
                }
                let payload = json!({
                    "rooms": [&target.1],
                    "add_ids": [],
                    "remove_ids": &plan.remove_ids,
                    "add_map": Value::Object(add_map_obj),
                    "hours": req.hours,
                    "merge_all": false,
                    "actor": actor,
                });
                let mut updated = false;
                let mut comments_stripped = 0usize;
                let result;
                let status: String;
                match target.2.ban_sync(&payload).await {
                    Ok(v) => {
                        let ok = v.get("ok").and_then(Value::as_bool).unwrap_or(true);
                        if let Some(n) = v.get("comments_stripped").and_then(Value::as_u64) {
                            comments_stripped = n as usize;
                        }
                        if ok {
                            updated = true;
                            status = if rcon_total > 0 && rcon_ok {
                                "已同步（RCON + 写盘）".to_string()
                            } else if rcon_total == 0 {
                                "已写盘".to_string()
                            } else {
                                "已写盘（RCON 部分跳过）".to_string()
                            };
                        } else {
                            status = v
                                .get("error")
                                .and_then(Value::as_str)
                                .unwrap_or("写盘失败")
                                .to_string();
                        }
                        result = Some(v);
                    }
                    Err(e) => {
                        status = e.message.clone();
                        result = Some(json!({ "ok": false, "error": e.message }));
                    }
                }
                ExecOutcome {
                    changed,
                    updated,
                    status,
                    rcon_ok,
                    rcon_note,
                    comments_stripped,
                    result,
                }
            }
        }))
        .await;
        let mut all_ok = true;
        let mut comments_stripped = 0usize;
        let mut results = Vec::new();
        let mut rcon_ok_rooms = 0usize;
        for (i, outcome) in outcomes.iter().enumerate() {
            let plan = &plans[i];
            if !outcome.changed {
                skipped_rooms += 1;
            } else if outcome.updated {
                updated_rooms += 1;
                self.store.poke_room(&targets[i].0);
            } else {
                all_ok = false;
            }
            comments_stripped += outcome.comments_stripped;
            if outcome.changed && outcome.rcon_ok {
                rcon_ok_rooms += 1;
            }
            if let Some(ref v) = outcome.result {
                results.push(v.clone());
            }
            let will_add: Vec<Value> = plan
                .will_add_ids
                .iter()
                .map(|id| {
                    json!({
                        "id": id,
                        "name": name_of(id),
                        "ts": target_maps[i].get(id).copied().unwrap_or(0),
                    })
                })
                .collect();
            let will_remove: Vec<Value> = plan
                .will_remove_ids
                .iter()
                .map(|id| json!({ "id": id, "name": name_of(id) }))
                .collect();
            per_room.push(json!({
                "room": targets[i].0,
                "online_players": self.online_players_for(&targets[i].0),
                "changed": outcome.changed,
                "will_add": will_add,
                "will_remove": will_remove,
                "ts_changed": plan.ts_changed,
                "expired_pruned": room_cleanup[i].0,
                "clamped_overflow": room_cleanup[i].1,
                "current_count": current_maps[i].len(),
                "target_count": target_maps[i].len(),
                "updated": outcome.updated,
                "status": outcome.status,
                "rcon_ok": outcome.rcon_ok,
                "rcon_note": outcome.rcon_note,
                "file_ok": outcome.updated,
            }));
        }
        let updated_canon_rooms: Vec<String> = targets
            .iter()
            .enumerate()
            .filter(|(i, _)| outcomes[*i].updated)
            .map(|(_, (c, _, _))| c.clone())
            .collect();
        let ok_canon_rooms: Vec<String> = targets
            .iter()
            .enumerate()
            .filter(|(i, _)| !outcomes[*i].changed || outcomes[*i].updated)
            .map(|(_, (c, _, _))| c.clone())
            .collect();
        let total_known_rooms = self.store.all_canonical_rooms().len();
        let full_global_remove = all_ok && req.merge_all && targets.len() >= total_known_rooms;
        if let Some(ref db) = self.db {
            let db_actor = user.map(|u| u.username.as_str()).unwrap_or("");
            if req.merge_all {
                // 把通过 merge_all 补齐或续期的 ID 并入本地封禁账本，保留原有玩家信息。
                let mut synced_by_pid: IndexMap<String, (Vec<String>, i64)> = IndexMap::new();
                for i in 0..targets.len() {
                    if !outcomes[i].updated {
                        continue;
                    }
                    for (pid, &ts) in &plans[i].add_map {
                        let entry = synced_by_pid
                            .entry(pid.clone())
                            .or_insert_with(|| (Vec::new(), ts));
                        if ts > entry.1 {
                            entry.1 = ts;
                        }
                        if !entry.0.contains(&targets[i].0) {
                            entry.0.push(targets[i].0.clone());
                        }
                    }
                }
                if !synced_by_pid.is_empty() {
                    let pids: Vec<String> = synced_by_pid.keys().cloned().collect();
                    let existing = db.get_ban_records(&pids);
                    for (pid, (new_rooms, expires_at)) in &synced_by_pid {
                        let rec = existing.get(pid);
                        let original_name = rec
                            .and_then(|v| v.get("original_name"))
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        let last_name = rec
                            .and_then(|v| v.get("last_name"))
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        let steam_id = rec
                            .and_then(|v| v.get("steam_id"))
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        let reason = rec
                            .and_then(|v| v.get("reason"))
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .unwrap_or(if req.reason.is_empty() {
                                ""
                            } else {
                                req.reason.as_str()
                            });
                        let banned_by = rec
                            .and_then(|v| v.get("banned_by"))
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .unwrap_or(db_actor);
                        db.upsert_ban_record(
                            pid,
                            original_name,
                            last_name,
                            steam_id,
                            reason,
                            banned_by,
                            *expires_at,
                            "all",
                            new_rooms,
                        );
                    }
                }
            }
            if !req.add_ids.is_empty() && !ok_canon_rooms.is_empty() {
                for pid in &req.add_ids {
                    db.upsert_ban_record(
                        pid,
                        "",
                        "",
                        "",
                        &req.reason,
                        db_actor,
                        add_expires_at,
                        if req.merge_all { "all" } else { "global" },
                        &ok_canon_rooms,
                    );
                }
            }
            if !req.remove_ids.is_empty() {
                if full_global_remove {
                    db.remove_ban_records(&req.remove_ids, None);
                } else if !updated_canon_rooms.is_empty() {
                    db.remove_ban_records(&req.remove_ids, Some(&updated_canon_rooms));
                }
            }
        }
        if let Some(ref st) = self.stats {
            let ban_until = if req.hours <= 0.0 {
                None
            } else {
                Some(add_expires_at as f64)
            };
            if !ok_canon_rooms.is_empty() {
                for pid in &req.add_ids {
                    let _ = st.record_ban(pid, now, ban_until, &req.reason);
                }
            }
            if full_global_remove || (!req.merge_all && all_ok && !updated_canon_rooms.is_empty()) {
                for pid in &req.remove_ids {
                    let _ = st.clear_ban(pid);
                }
            }
        }
        self.store.poke_room(&canon);
        Ok(json!({
            "ok": true,
            "dry_run": false,
            "persist": {
                "ok": all_ok,
                "total_bans": total_bans,
                "rooms_count": targets.len(),
                "updated_rooms": updated_rooms,
                "skipped_rooms": skipped_rooms,
                "expired_pruned": expired_pruned,
                "clamped_overflow": clamped_overflow,
                "comments_stripped": comments_stripped,
                "rcon_ok_rooms": rcon_ok_rooms,
                "partial_ids": partial_ids_json,
                "per_room": per_room,
                "results": results,
            }
        }))
    }

    pub async fn bans_diff(
        &self,
        room: &str,
        allowed_rooms: &[String],
    ) -> Result<Value, AgentError> {
        let (canon, _bare, _cli) = self.resolve(room)?;
        let all_rooms = self.store.all_canonical_rooms();
        let requested: Vec<String> =
            if allowed_rooms.is_empty() || allowed_rooms.iter().any(|r| r == "*") {
                all_rooms.clone()
            } else {
                allowed_rooms.to_vec()
            };
        let mut targets: Vec<(String, String, AgentClient)> = Vec::new();
        let mut seen = HashSet::new();
        for r in &requested {
            if let Ok((c, b, cli)) = self.resolve(r)
                && seen.insert(c.clone())
            {
                targets.push((c, b, cli));
            }
        }
        if !seen.contains(&canon) {
            let (c, b, cli) = self.resolve(&canon)?;
            seen.insert(c.clone());
            targets.push((c, b, cli));
        }
        let now_i = now_epoch() as i64;
        let fetched = join_all(targets.iter().map(|t| t.2.get_bans(&t.1))).await;
        let mut maps: Vec<(String, IndexMap<String, i64>)> = Vec::new();
        let mut failed_rooms = 0usize;
        for (i, res) in fetched.into_iter().enumerate() {
            let Ok(v) = res else {
                failed_rooms += 1;
                continue;
            };
            let mut raw: IndexMap<String, String> = IndexMap::new();
            if let Some(obj) = v.get("bans").and_then(Value::as_object) {
                for (k, val) in obj {
                    let s = match val {
                        Value::String(s) => s.clone(),
                        Value::Number(n) => n.to_string(),
                        _ => continue,
                    };
                    raw.insert(k.clone(), s);
                }
            }
            let cleaned = clean_ban_entries(&raw, now_i);
            let mut map = IndexMap::new();
            for (k, ts_s) in &cleaned.bans {
                if let Ok(ts) = ts_s.parse::<i64>() {
                    map.insert(k.clone(), ts);
                }
            }
            maps.push((targets[i].0.clone(), map));
        }
        let Some(own_map) = maps
            .iter()
            .find(|(c, _)| c == &canon)
            .map(|(_, m)| m.clone())
        else {
            return Err(AgentError::http(502, None, "无法读取当前房间封禁名单"));
        };
        let synced_rooms = maps
            .iter()
            .filter(|(_, m)| bans_same_id_set(m, &own_map))
            .count();
        let room_count = maps.len();
        let total_rooms = targets.len();
        let mut union_map: IndexMap<String, i64> = IndexMap::new();
        for (_, m) in &maps {
            for (id, ts) in m {
                let entry = union_map.entry(id.clone()).or_insert(*ts);
                if *ts > *entry {
                    *entry = *ts;
                }
            }
        }
        let union_count = union_map.len();
        let mut others_union: IndexMap<String, i64> = IndexMap::new();
        for (c, m) in &maps {
            if c == &canon {
                continue;
            }
            for (id, ts) in m {
                let entry = others_union.entry(id.clone()).or_insert(*ts);
                if *ts > *entry {
                    *entry = *ts;
                }
            }
        }
        let (missing_ids, _) = bans_id_diff(&own_map, &union_map);
        let (_, extra_ids) = bans_id_diff(&own_map, &others_union);
        let diff_rooms = room_count.saturating_sub(synced_rooms);
        Ok(json!({
            "ok": true,
            "room": canon,
            "room_count": room_count,
            "total_rooms": total_rooms,
            "failed_rooms": failed_rooms,
            "synced_rooms": synced_rooms,
            "diff_rooms": diff_rooms,
            "union_count": union_count,
            "missing_in_this_room": missing_ids.len(),
            "extra_in_this_room": extra_ids.len(),
            "missing_ids": missing_ids,
            "extra_ids": extra_ids,
        }))
    }

    pub async fn get_guard(&self, room: &str) -> Result<Value, AgentError> {
        let (_canon, bare, cli) = self.resolve(room)?;
        let dg = cli.deckguard().await?;
        let entry = dg
            .get("config")
            .and_then(|c| c.get(&bare))
            .cloned()
            .unwrap_or_else(|| json!({ "enabled": false, "banned": [] }));
        let enabled = entry
            .get("enabled")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let banned = entry
            .get("banned")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        Ok(json!({
            "ok": true,
            "container": bare,
            "enabled": enabled,
            "banned": banned,
            "guard": entry,
        }))
    }

    pub async fn update_guard_and_rescan(
        &self,
        room: &str,
        enabled: bool,
        banned: &[Value],
        user: Option<&AuthUser>,
        ip: &str,
    ) -> Result<Value, AgentError> {
        let (canon, bare, cli) = self.resolve(room)?;
        // 校验 id/name 是否与 unit_names 匹配
        let banned_ids: HashSet<u32> = {
            let eng = read_unpoisoned(&self.deck_engine);
            let mut ids = HashSet::new();
            for item in banned {
                let id = item
                    .get("id")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| AgentError::http(400, None, "黑名单条目缺少 id"))?
                    as u32;
                let name = item
                    .get("name")
                    .and_then(Value::as_str)
                    .ok_or_else(|| AgentError::http(400, None, "黑名单条目缺少 name"))?;
                if eng.unit_names.get(&id).map(String::as_str) != Some(name) {
                    return Err(AgentError::http(
                        400,
                        None,
                        format!("黑名单 id 与 name 不匹配: {id}"),
                    ));
                }
                if !ids.insert(id) {
                    return Err(AgentError::http(400, None, format!("重复黑名单 id: {id}")));
                }
            }
            ids
        };

        let old_guard = self
            .get_guard(&canon)
            .await
            .ok()
            .and_then(|v| v.get("guard").cloned());
        let res = cli.set_deckguard(&bare, enabled, banned).await?;

        if let Some(ref db) = self.db
            && let Some(prev) = old_guard
        {
            let actor = user.map(|u| u.username.as_str()).unwrap_or("");
            let _ = db.save_snapshot("guard", &canon, "修改保安前自动备份", actor, true, &prev);
        }

        // 立即复扫在线玩家（跳过不可玩师/Mod 码/复杂尾/空卡组）
        let mut pushed_list: Vec<Value> = Vec::new();
        if enabled
            && !banned_ids.is_empty()
            && let Ok(st) = cli.state(&bare, false).await
            && let Some(players) = st.get("online_players").and_then(Value::as_array)
        {
            let actions: Vec<(String, String, String)> = {
                let eng = read_unpoisoned(&self.deck_engine);
                let mut out = Vec::new();
                for p in players {
                    let Some(pid) = p.get("id").and_then(Value::as_str) else {
                        continue;
                    };
                    let Some(code) = p.get("deck").and_then(Value::as_str) else {
                        continue;
                    };
                    if code.is_empty() {
                        continue;
                    }
                    let pname = p.get("name").and_then(Value::as_str).unwrap_or("");
                    let gf = guard_filter(code, &banned_ids, Some(&eng.unit_names));
                    if gf.ok
                        && gf.modded == 0
                        && gf.removed_count > 0
                        && guard_decision(&gf, &eng.div_meta) == GuardDecision::Push
                        && let Some(nc) = gf.new_code
                    {
                        out.push((pid.to_string(), pname.to_string(), nc));
                    }
                }
                out
            };
            for (pid, pname, nc) in actions {
                let cmd = format!("setpvar {pid} PlayerDeckContent {nc}");
                if self
                    .exec_rcon_inner(&cli, &canon, &bare, &cmd, "guard", user, ip)
                    .await
                    .is_ok()
                {
                    pushed_list.push(json!({ "id": pid, "name": pname }));
                }
            }
        }

        self.store.push_event(json!({
            "kind": "guard_update",
            "room_id": canon,
            "room": bare,
            "enabled": enabled,
            "banned": banned,
        }));
        self.store.poke_room(&canon);
        let mut out = res;
        if let Value::Object(ref mut m) = out {
            m.insert("enabled".to_string(), Value::Bool(enabled));
            m.insert("banned".to_string(), json!(banned));
            m.insert(
                "guard".to_string(),
                json!({ "enabled": enabled, "banned": banned }),
            );
            m.insert("rescanned_pushed".to_string(), json!(pushed_list.len()));
            m.insert(
                "rescan".to_string(),
                json!({ "pushed": pushed_list, "count": pushed_list.len() }),
            );
        }
        Ok(out)
    }

    pub async fn get_rotation(&self, room: &str) -> Result<Value, AgentError> {
        let (_canon, bare, cli) = self.resolve(room)?;
        match cli.get_maps(&bare).await {
            Ok(v) => Ok(v),
            Err(e) if e.status == Some(404) => {
                let st = cli.state(&bare, false).await?;
                let maps = st
                    .get("server")
                    .and_then(|s| s.get("rotation"))
                    .cloned()
                    .unwrap_or_else(|| json!([]));
                Ok(json!({ "ok": true, "container": bare, "maps": maps, "source": "log" }))
            }
            Err(e) => Err(e),
        }
    }

    pub async fn set_rotation(
        &self,
        room: &str,
        maps: &[String],
        expect: Option<&[String]>,
        confirm_drop: bool,
        actor: &str,
    ) -> Result<Value, AgentError> {
        let (canon, bare, cli) = self.resolve(room)?;
        let prev_maps = self
            .get_rotation(&canon)
            .await
            .ok()
            .and_then(|v| v.get("maps").cloned());
        let mut res = match cli.set_maps(&bare, maps, expect, confirm_drop, actor).await {
            Ok(v) => v,
            Err(mut e) => {
                // 把 Agent 嵌套在 result 里的 409 conflict / would_drop 字段展平到顶层，方便前端识别
                if let Some(Value::Object(ref mut data_map)) = e.data
                    && let Some(Value::Object(inner)) = data_map.get("result").cloned()
                {
                    for (k, v) in inner {
                        data_map.entry(k).or_insert(v);
                    }
                    if let Some(msg) = data_map.get("error").and_then(Value::as_str)
                        && !msg.is_empty()
                    {
                        e.message = msg.to_string();
                    }
                }
                return Err(e);
            }
        };
        if let Value::Object(ref mut m) = res
            && let Some(Value::Object(inner)) = m.get("result").cloned()
        {
            for (k, v) in inner {
                m.entry(k).or_insert(v);
            }
        }
        if let Some(ref db) = self.db
            && let Some(prev) = prev_maps
        {
            let _ = db.save_snapshot(
                "rotation",
                &canon,
                "修改轮换前自动备份",
                actor,
                true,
                &json!({ "maps": prev }),
            );
        }
        self.store.poke_room(&canon);
        Ok(res)
    }

    pub async fn list_backups(&self, room: &str, kind: Option<&str>) -> Result<Value, AgentError> {
        let (canon, bare, cli) = self.resolve(room)?;
        let mut res = cli.list_backups(&bare, kind).await?;
        if let Value::Object(ref mut m) = res {
            m.insert("room".to_string(), json!(canon));
        }
        let rollback_keys = [
            "to_rollback_add",
            "to_rollback_remove",
            "to_rollback_change",
        ];
        let mut ids: Vec<String> = Vec::new();
        if let Some(items) = res.get("items").and_then(Value::as_array) {
            for item in items {
                if item.get("kind").and_then(Value::as_str) != Some("bans") {
                    continue;
                }
                let Some(diff) = item.get("diff").and_then(Value::as_object) else {
                    continue;
                };
                for key in rollback_keys {
                    if let Some(arr) = diff.get(key).and_then(Value::as_array) {
                        for entry in arr {
                            let Some(id) = entry.get("id").and_then(|v| {
                                v.as_str()
                                    .map(String::from)
                                    .or_else(|| v.as_i64().map(|n| n.to_string()))
                            }) else {
                                continue;
                            };
                            if !ids.contains(&id) {
                                ids.push(id);
                            }
                        }
                    }
                }
            }
        }
        if !ids.is_empty()
            && let Some(ref db) = self.db
        {
            let profs = db.get_player_profiles(&ids);
            if let Some(items) = res.get_mut("items").and_then(Value::as_array_mut) {
                for item in items {
                    if item.get("kind").and_then(Value::as_str) != Some("bans") {
                        continue;
                    }
                    let Some(diff) = item.get_mut("diff").and_then(Value::as_object_mut) else {
                        continue;
                    };
                    for key in rollback_keys {
                        if let Some(arr) = diff.get_mut(key).and_then(Value::as_array_mut) {
                            for entry in arr {
                                let Some(id) = entry.get("id").and_then(|v| {
                                    v.as_str()
                                        .map(String::from)
                                        .or_else(|| v.as_i64().map(|n| n.to_string()))
                                }) else {
                                    continue;
                                };
                                let Some(prof) = profs.get(&id) else {
                                    continue;
                                };
                                let last =
                                    prof.get("last_name").and_then(Value::as_str).unwrap_or("");
                                let orig = prof
                                    .get("original_name")
                                    .and_then(Value::as_str)
                                    .unwrap_or("");
                                let name = if !last.is_empty() { last } else { orig };
                                if !name.is_empty()
                                    && let Some(obj) = entry.as_object_mut()
                                {
                                    obj.insert("name".to_string(), json!(name));
                                }
                            }
                        }
                    }
                }
            }
        }
        Ok(res)
    }

    pub async fn restore_backup(
        &self,
        room: &str,
        file: &str,
        actor: &str,
    ) -> Result<Value, AgentError> {
        let (canon, bare, cli) = self.resolve(room)?;
        let res = cli.restore_backup(&bare, file, actor).await?;
        self.store.poke_room(&canon);
        Ok(res)
    }

    pub async fn delete_backups(
        &self,
        room: &str,
        files: &[String],
        actor: &str,
    ) -> Result<Value, AgentError> {
        let (_canon, bare, cli) = self.resolve(room)?;
        cli.delete_backups(&bare, files, actor).await
    }

    pub async fn get_variables(&self, room: &str, can_edit: bool) -> Result<Value, AgentError> {
        let (_canon, bare, cli) = self.resolve(room)?;
        let mut res = cli.get_variables(&bare).await?;
        if let Value::Object(ref mut m) = res {
            m.insert("can_edit".to_string(), Value::Bool(can_edit));
            m.insert("known_vars".to_string(), json!(KNOWN_SERVER_VARS));
            if !can_edit {
                m.insert("masked".to_string(), Value::Bool(true));
                if let Some(Value::Array(entries)) = m.get_mut("entries") {
                    for item in entries.iter_mut() {
                        if let Value::Object(em) = item
                            && em
                                .get("key")
                                .and_then(Value::as_str)
                                .is_some_and(|k| k.eq_ignore_ascii_case("password"))
                        {
                            em.insert("value".to_string(), Value::String(String::new()));
                        }
                    }
                }
            }
        }
        Ok(res)
    }

    pub async fn set_variables(
        &self,
        room: &str,
        entries_val: &Value,
        expected_sha256: Option<&str>,
        also_apply_rcon: bool,
        user: Option<&AuthUser>,
        ip: &str,
    ) -> Result<Value, AgentError> {
        let (canon, bare, cli) = self.resolve(room)?;
        let pairs: Vec<(String, String)> = match entries_val {
            Value::Array(arr) => {
                let mut out = Vec::with_capacity(arr.len());
                for item in arr {
                    let k = item
                        .get("key")
                        .and_then(Value::as_str)
                        .ok_or_else(|| AgentError::http(400, None, "entries 每项必须含 key"))?;
                    let v = item
                        .get("value")
                        .and_then(|x| x.as_str().map(String::from).or_else(|| Some(x.to_string())))
                        .unwrap_or_default();
                    out.push((k.to_string(), v));
                }
                out
            }
            _ => {
                return Err(AgentError::http(400, None, "entries 必须是数组"));
            }
        };
        let mut clean = Vec::with_capacity(pairs.len());
        let mut seen = HashSet::new();
        let mut kv_map = IndexMap::new();
        for (k, v) in pairs {
            let kt = k.trim().to_string();
            let vt = v.trim().to_string();
            if kt.is_empty()
                || (!is_known_server_var(&kt)
                    && !kt.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
            {
                return Err(AgentError::http(400, None, format!("非法变量名: {kt}")));
            }
            if kt.contains(['\r', '\n', '\0']) || vt.contains(['\r', '\n', '\0']) {
                return Err(AgentError::http(
                    400,
                    None,
                    format!("变量 {kt} 含非法控制字符"),
                ));
            }
            if !seen.insert(kt.clone()) {
                return Err(AgentError::http(400, None, format!("变量重复: {kt}")));
            }
            if let Some(msg) = check_eugen_hard_limit(&kt, &vt) {
                return Err(AgentError::http(400, None, msg));
            }
            kv_map.insert(kt.clone(), vt.clone());
            clean.push((kt, vt));
        }
        let warnings = check_variable_conflicts(&kv_map);

        let old_res = cli.get_variables(&bare).await.ok();
        let old_map: HashMap<String, String> = old_res
            .as_ref()
            .and_then(|v| v.get("entries").and_then(Value::as_array))
            .map(|arr| {
                arr.iter()
                    .filter_map(|e| {
                        Some((
                            e.get("key")?.as_str()?.to_string(),
                            e.get("value")?.as_str().unwrap_or("").to_string(),
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default();

        let clean_json: Value = clean
            .iter()
            .map(|(k, v)| json!({ "key": k, "value": v }))
            .collect::<Vec<_>>()
            .into();
        let mut res = cli
            .set_variables(
                &bare,
                &clean_json,
                expected_sha256,
                user.map(|u| u.username.as_str()).unwrap_or("system"),
            )
            .await?;

        // 仅在保存成功后自动快照（409 冲突绝不留垃圾快照）
        if let Some(ref db) = self.db
            && let Some(prev) = old_res
            && let Some(prev_entries) = prev.get("entries")
        {
            let actor = user.map(|u| u.username.as_str()).unwrap_or("");
            let _ = db.save_snapshot(
                "variables",
                &canon,
                "保存 variables.ini 前自动备份",
                actor,
                true,
                &json!({ "entries": prev_entries }),
            );
        }

        let mut rcon_applied = 0usize;
        let mut rcon_applied_keys = Vec::new();
        let mut pw_to_sync: Option<String> = None;
        if also_apply_rcon {
            for (k, v) in &clean {
                if !SAFE_RCON_VARIABLE_KEYS.contains(&k.as_str()) {
                    continue;
                }
                let prev_v = old_map.get(k).map(String::as_str).unwrap_or("");
                if prev_v == v {
                    if k.eq_ignore_ascii_case("password") {
                        pw_to_sync = Some(v.clone());
                    }
                    continue;
                }
                if let Ok(cmd) = build_setsvar_cmd(k, Some(v))
                    && self
                        .exec_rcon_inner(&cli, &canon, &bare, &cmd, "variables", user, ip)
                        .await
                        .is_ok()
                {
                    rcon_applied += 1;
                    rcon_applied_keys.push(k.clone());
                    if k.eq_ignore_ascii_case("password") {
                        pw_to_sync = Some(v.clone());
                    }
                }
            }
        }
        if let Some(ref pw) = pw_to_sync {
            self.store.set_room_password(&canon, pw, self.db.as_deref());
        }
        self.store.poke_room(&canon);

        if let Value::Object(ref mut m) = res {
            m.insert("warnings".to_string(), json!(warnings));
            m.insert("rcon_applied".to_string(), json!(rcon_applied));
            m.insert("rcon_applied_keys".to_string(), json!(rcon_applied_keys));
            if let Some(pw) = pw_to_sync {
                m.insert("room_password".to_string(), json!(pw));
            }
        }
        Ok(res)
    }

    /// BUG-036：先查 `online_players`，未命中则退回 `full=1` 的 `recent_players` / `players`。
    pub async fn get_player_deck(&self, room: &str, pid: &str) -> Result<Value, AgentError> {
        struct FoundPlayerDeck {
            code: String,
            name: String,
            division: Option<i64>,
            coalition: Option<i64>,
            is_online: bool,
        }
        let (canon, bare, cli) = self.resolve(room)?;
        let st = cli.state(&bare, false).await?;
        let find_in = |val: &Value, key: &str, online_flag: bool| -> Option<FoundPlayerDeck> {
            val.get(key).and_then(Value::as_array).and_then(|arr| {
                arr.iter().find_map(|p| {
                    let id = p.get("id").and_then(Value::as_str)?;
                    if id == pid {
                        Some(FoundPlayerDeck {
                            code: p
                                .get("deck")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string(),
                            name: p
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string(),
                            division: p.get("division").and_then(Value::as_i64),
                            coalition: p.get("coalition").and_then(Value::as_i64),
                            is_online: online_flag,
                        })
                    } else {
                        None
                    }
                })
            })
        };
        let found = if let Some(f) = find_in(&st, "online_players", true) {
            f
        } else {
            let full_st = cli.state(&bare, true).await.unwrap_or_else(|_| json!({}));
            find_in(&full_st, "recent_players", false)
                .or_else(|| find_in(&full_st, "players", false))
                .ok_or_else(|| AgentError::http(404, None, format!("未找到玩家 {pid}")))?
        };
        let FoundPlayerDeck {
            code,
            name,
            division,
            coalition,
            is_online,
        } = found;
        let guard_entry = self
            .store
            .room_guard_entry(&canon)
            .unwrap_or_else(|| json!({ "enabled": false, "banned": [] }));
        let banned_ids: HashSet<u32> = guard_entry
            .get("banned")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|x| x.get("id").and_then(Value::as_u64).map(|n| n as u32))
                    .collect()
            })
            .unwrap_or_default();
        let eng = read_unpoisoned(&self.deck_engine);
        let (dec, catalog) = if code.is_empty() {
            (
                json!({ "ok": false, "error": "该玩家暂无卡组数据" }),
                Value::Null,
            )
        } else {
            match eng.decode_deck(&code, &banned_ids) {
                Ok(d) => {
                    let cat = eng
                        .division_catalog(d.division)
                        .and_then(|c| serde_json::to_value(c).ok())
                        .unwrap_or(Value::Null);
                    (serde_json::to_value(d).unwrap_or_else(|_| json!({})), cat)
                }
                Err(e) => (json!({ "ok": false, "error": e.to_string() }), Value::Null),
            }
        };
        Ok(json!({
            "ok": true,
            "room": canon,
            "player_id": pid,
            "name": name,
            "online": is_online,
            "division": division,
            "coalition": coalition,
            "deck_code": code,
            "code": code,
            "deck": dec,
            "catalog": catalog,
            "guard": guard_entry,
        }))
    }

    /// 把最新 `divisions_meta.json` & `unit_names.json` 热推给所有在线节点（单节点失败不拖垮其它）。
    pub async fn broadcast_meta_to_all_nodes(
        &self,
        divisions_meta: Option<&Value>,
        unit_names: Option<&Value>,
    ) -> Value {
        let mut results = Map::new();
        let mut ok_count = 0usize;
        let mut fail_count = 0usize;
        for site in &self.store.sites_list {
            match site.client.push_meta(divisions_meta, unit_names).await {
                Ok(_) => {
                    ok_count += 1;
                    results.insert(site.site_id.clone(), json!({ "ok": true }));
                }
                Err(e) => {
                    fail_count += 1;
                    results.insert(
                        site.site_id.clone(),
                        json!({ "ok": false, "error": e.message }),
                    );
                }
            }
        }
        json!({
            "ok_count": ok_count,
            "fail_count": fail_count,
            "sites": results,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(pairs: &[(&str, i64)]) -> IndexMap<String, i64> {
        pairs.iter().map(|(k, v)| (k.to_string(), *v)).collect()
    }

    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn cross_room_union_takes_max_timestamp_and_merges_adds() {
        let room_a = map(&[("1001", 100)]);
        let room_b = map(&[("1001", 200), ("1002", 300)]);
        let add_ids = ids(&["1003"]);
        let add_map = map(&[("1004", 400)]);
        let union = build_merged_union(
            &[room_a.clone(), room_b.clone()],
            &add_ids,
            500,
            &add_map,
            &[],
        );
        assert_eq!(union.get("1001"), Some(&200));
        assert_eq!(union.get("1002"), Some(&300));
        assert_eq!(union.get("1003"), Some(&500));
        assert_eq!(union.get("1004"), Some(&400));

        let target_a = build_room_target(&room_a, Some(&union), &add_ids, 500, &add_map, &[], &[]);
        let diff_a = diff_room(&room_a, &target_a);
        assert_eq!(diff_a.ts_changed, 1);
        assert_eq!(diff_a.will_add_ids, ids(&["1002", "1003", "1004"]));
        assert!(diff_a.remove_ids.is_empty());
        assert_eq!(diff_a.add_map.get("1001"), Some(&200));

        // 完全一致且无清理时无变化
        let diff_same = diff_room(&target_a, &target_a);
        assert!(diff_same.add_map.is_empty());
        assert!(diff_same.remove_ids.is_empty());
        assert_eq!(diff_same.ts_changed, 0);
    }

    #[test]
    fn exclude_ids_does_not_resurrect_unbanned_id_but_keeps_existing() {
        let room_a = map(&[("1001", 100)]);
        let room_b = map(&[]);
        let exclude = ids(&["1001"]);
        let union = build_merged_union(&[room_a.clone(), room_b.clone()], &[], 0, &map(&[]), &[]);
        assert_eq!(union.get("1001"), Some(&100));

        let target_a = build_room_target(&room_a, Some(&union), &[], 0, &map(&[]), &[], &exclude);
        let target_b = build_room_target(&room_b, Some(&union), &[], 0, &map(&[]), &[], &exclude);
        assert_eq!(target_a.get("1001"), Some(&100));
        assert!(!target_b.contains_key("1001"));
        let diff_b = diff_room(&room_b, &target_b);
        assert!(diff_b.add_map.is_empty());
        assert!(diff_b.remove_ids.is_empty());
        assert_eq!(diff_b.ts_changed, 0);
    }

    #[test]
    fn unchanged_room_is_skipped_while_changed_room_is_written() {
        let room_a = map(&[("1001", 100)]);
        let room_b = map(&[("1001", 100)]);
        let union = build_merged_union(
            &[room_a.clone(), room_b.clone()],
            &ids(&["1002"]),
            500,
            &map(&[]),
            &[],
        );
        let target_a = build_room_target(
            &room_a,
            Some(&union),
            &ids(&["1002"]),
            500,
            &map(&[]),
            &[],
            &[],
        );
        let target_b = build_room_target(
            &room_b,
            Some(&union),
            &ids(&["1002"]),
            500,
            &map(&[]),
            &[],
            &[],
        );
        let diff_a = diff_room(&room_a, &target_a);
        let diff_b = diff_room(&room_b, &target_b);
        // 两个房都缺 1002，都会写盘
        assert_eq!(diff_a.will_add_ids, ids(&["1002"]));
        assert_eq!(diff_b.will_add_ids, ids(&["1002"]));

        // 仅在 B 房有 1002，按全服解封移除 1002 -> A 房无变化应跳过，B 房有移除应写盘
        let room_a2 = map(&[("1001", 100)]);
        let room_b2 = map(&[("1001", 100), ("1002", 500)]);
        let union2 = build_merged_union(
            &[room_a2.clone(), room_b2.clone()],
            &[],
            0,
            &map(&[]),
            &ids(&["1002"]),
        );
        let target_a2 = build_room_target(
            &room_a2,
            Some(&union2),
            &[],
            0,
            &map(&[]),
            &ids(&["1002"]),
            &[],
        );
        let target_b2 = build_room_target(
            &room_b2,
            Some(&union2),
            &[],
            0,
            &map(&[]),
            &ids(&["1002"]),
            &[],
        );
        let diff_a2 = diff_room(&room_a2, &target_a2);
        let diff_b2 = diff_room(&room_b2, &target_b2);
        assert!(diff_a2.add_map.is_empty());
        assert!(diff_a2.remove_ids.is_empty());
        assert!(diff_b2.add_map.is_empty());
        assert_eq!(diff_b2.remove_ids, ids(&["1002"]));
    }

    #[test]
    fn ban_id_set_comparison_ignores_timestamp_skew_and_reports_missing() {
        let room_a = map(&[("1001", 1000), ("1002", 2000)]);
        let room_b = map(&[("1001", 1060), ("1002", 1940)]);
        assert!(bans_same_id_set(&room_a, &room_b));

        let room_c = map(&[("1001", 1000)]);
        assert!(!bans_same_id_set(&room_c, &room_a));
        let (missing, extra) = bans_id_diff(&room_c, &room_a);
        assert_eq!(missing, ids(&["1002"]));
        assert_eq!(missing.len(), 1);
        assert!(extra.is_empty());
    }

    #[test]
    fn ban_cmd_hours_handles_permanent_ceil_and_minimum() {
        let now_i = 1000;
        assert_eq!(ban_cmd_hours(2_147_483_647, now_i), 1_000_000.0);
        assert_eq!(ban_cmd_hours(now_i + 5000, now_i), 2.0);
        assert_eq!(ban_cmd_hours(now_i + 60, now_i), 1.0);
        assert_eq!(ban_cmd_hours(now_i - 3600, now_i), 1.0);
    }
}
