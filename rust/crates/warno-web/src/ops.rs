//! 业务操作桥（对齐 `web/ops_bridge.py` + `web/rcon_policy.py`）。
//! 所有发往节点的请求一律剥离 `<site>/` 前缀，只发裸容器名。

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
use warno_core::ini::{VALID_ID_RE, clamp_ban_ts};

use crate::agent_client::{AgentClient, AgentError};
use crate::db::{AuthDB, AuthUser, now_epoch};
use crate::stats_db::StatsDB;
use crate::store::Store;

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
        self.rcon(room, &cmd, "deck_edit", user, ip).await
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

    /// 封禁前先拍在线玩家快照（保留原名/SteamID），并钳制 int32 到期时间戳（BUG-015）。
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
        let mut grouped: HashMap<String, (AgentClient, Vec<String>)> = HashMap::new();
        let rooms_to_hit = if target_rooms.is_empty() {
            vec![canon.clone()]
        } else {
            target_rooms.to_vec()
        };
        for r in &rooms_to_hit {
            let (c, b, rcli) = self.resolve(r)?;
            let entry = grouped
                .entry(rcli.base_url.clone())
                .or_insert_with(|| (rcli.clone(), Vec::new()));
            if !entry.1.contains(&b) {
                entry.1.push(b);
            }
            if let Some(ref db) = self.db {
                let actor = user.map(|u| u.username.as_str()).unwrap_or("");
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
                        std::slice::from_ref(&c),
                    );
                }
            }
        }
        // RCON 实时封禁当前房间
        let ban_hours = if hours <= 0.0 { 1_000_000.0 } else { hours };
        for pid in pids {
            if let Ok(cmd) = build_ban_cmd(pid, ban_hours, now as i64) {
                let _ = self
                    .exec_rcon_inner(&cli, &canon, &bare, &cmd, "ban", user, ip)
                    .await;
            }
        }
        let mut results = Vec::new();
        for (rcli, rlist) in grouped.values() {
            let res = rcli.ban(rlist, pids, hours).await?;
            results.push(res);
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
        Ok(json!({ "ok": true, "expires_at": expires_at, "results": results }))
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
        let (canon, bare, cli) = self.resolve(room)?;
        let rooms_to_hit = if target_rooms.is_empty() {
            vec![canon.clone()]
        } else {
            target_rooms.to_vec()
        };
        let mut grouped: HashMap<String, (AgentClient, Vec<String>)> = HashMap::new();
        for r in &rooms_to_hit {
            let (_c, b, rcli) = self.resolve(r)?;
            let entry = grouped
                .entry(rcli.base_url.clone())
                .or_insert_with(|| (rcli.clone(), Vec::new()));
            if !entry.1.contains(&b) {
                entry.1.push(b);
            }
        }
        for pid in pids {
            if let Ok(cmd) = build_unban_cmd(pid) {
                let _ = self
                    .exec_rcon_inner(&cli, &canon, &bare, &cmd, "unban", user, ip)
                    .await;
            }
        }
        let mut results = Vec::new();
        for (rcli, rlist) in grouped.values() {
            results.push(rcli.unban(rlist, pids).await?);
        }
        if let Some(ref db) = self.db {
            if merge_all {
                db.remove_ban_records(pids, None);
            } else {
                db.remove_ban_records(pids, Some(&rooms_to_hit));
            }
        }
        if let Some(ref st) = self.stats {
            for pid in pids {
                let _ = st.clear_ban(pid);
            }
        }
        self.store.poke_room(&canon);
        Ok(json!({ "ok": true, "results": results }))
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

    #[allow(clippy::too_many_arguments)]
    pub async fn ban_sync(
        &self,
        room: &str,
        target_rooms: &[String],
        add_ids: &[String],
        remove_ids: &[String],
        hours: f64,
        merge_all: bool,
        reason: &str,
        user: Option<&AuthUser>,
    ) -> Result<Value, AgentError> {
        let (canon, _bare, _cli) = self.resolve(room)?;
        let rooms_to_hit = if target_rooms.is_empty() {
            if merge_all {
                self.store.all_canonical_rooms()
            } else {
                vec![canon.clone()]
            }
        } else {
            target_rooms.to_vec()
        };
        let mut grouped: HashMap<String, (AgentClient, Vec<String>)> = HashMap::new();
        for r in &rooms_to_hit {
            let (_c, b, rcli) = self.resolve(r)?;
            let entry = grouped
                .entry(rcli.base_url.clone())
                .or_insert_with(|| (rcli.clone(), Vec::new()));
            if !entry.1.contains(&b) {
                entry.1.push(b);
            }
        }
        let now = now_epoch();
        let expires_at = if hours <= 0.0 {
            2147483647
        } else {
            clamp_ban_ts((now + hours * 3600.0) as i64)
        };
        let mut results = Vec::new();
        for (rcli, rlist) in grouped.values() {
            let payload = json!({
                "rooms": rlist,
                "add_ids": add_ids,
                "remove_ids": remove_ids,
                "hours": if hours > 0.0 { hours } else { 24.0 },
                "merge_all": merge_all,
            });
            results.push(rcli.ban_sync(&payload).await?);
        }
        if let Some(ref db) = self.db {
            let actor = user.map(|u| u.username.as_str()).unwrap_or("");
            if !add_ids.is_empty() {
                for pid in add_ids {
                    db.upsert_ban_record(
                        pid,
                        "",
                        "",
                        "",
                        reason,
                        actor,
                        expires_at,
                        if merge_all { "all" } else { "global" },
                        &rooms_to_hit,
                    );
                }
            }
            if !remove_ids.is_empty() {
                db.remove_ban_records(
                    remove_ids,
                    if merge_all { None } else { Some(&rooms_to_hit) },
                );
            }
        }
        if let Some(ref st) = self.stats {
            let ban_until = if hours <= 0.0 {
                None
            } else {
                Some(expires_at as f64)
            };
            for pid in add_ids {
                let _ = st.record_ban(pid, now, ban_until, reason);
            }
            for pid in remove_ids {
                let _ = st.clear_ban(pid);
            }
        }
        self.store.poke_room(&canon);
        Ok(json!({ "ok": true, "persist": { "ok": true, "results": results } }))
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
            let eng = self.deck_engine.read().expect("eng read");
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
                let eng = self.deck_engine.read().expect("eng read");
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
        let mut res = match cli.set_maps(&bare, maps, expect, confirm_drop).await {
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
            .set_variables(&bare, &clean_json, expected_sha256)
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
        let eng = self.deck_engine.read().expect("eng read");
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
