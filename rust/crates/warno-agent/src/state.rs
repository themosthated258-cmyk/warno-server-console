//! 房间状态机、玩家档案、事件队列、摘要与全量快照（对齐 `agent/warno_agent.py`）。

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::{Mutex, RwLock};
use warno_core::models::GuardEntry;
use warno_core::rcon::RconClient;

pub const AGENT_VERSION: &str = match option_env!("WARNO_RELEASE_VERSION") {
    Some(v) => v,
    None => "0.8.0-beta.1",
};
pub const AGENT_BUILD: &str = match option_env!("WARNO_RELEASE_VERSION") {
    Some(v) => v,
    None => "rust-2.3.1",
};
pub const MAX_EVENTS: usize = 800;
pub const MAX_RAW_LINES: usize = 2000;
pub const MAX_BANS: usize = 200;
pub const MAX_RCON_LOG: usize = 300;
pub const MAX_OFFLINE_PLAYERS: usize = 200;
pub const MAX_OBSERVERS: usize = 32;
pub const MAX_CONN_ANOMALIES: usize = 120;
pub const CONN_ANOMALY_WINDOW_S: f64 = 60.0;
pub const PLAYER_TTL_S: f64 = 3.0 * 3600.0;
pub const PRUNE_EVERY: u64 = 3000;
pub const DECK_EMPTY_GRACE_S: f64 = 10.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RosterSource {
    Hybrid,
    Rcon,
    Log,
}

impl RosterSource {
    pub fn from_env() -> Self {
        match std::env::var("WARNO_ROSTER_SOURCE")
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "rcon" => Self::Rcon,
            "log" => Self::Log,
            _ => Self::Hybrid,
        }
    }
}

pub fn now_epoch_f64() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

pub fn now_epoch_rounded() -> f64 {
    (now_epoch_f64() * 1000.0).round() / 1000.0
}

pub fn iso_to_epoch(ts: Option<&str>) -> Option<f64> {
    let raw = ts?.trim();
    if raw.is_empty() {
        return None;
    }
    let secs = warno_core::time_util::parse_rfc3339_epoch_f64(raw)?;
    Some((secs * 1000.0).round() / 1000.0)
}

pub fn utc_now_iso() -> String {
    warno_core::time_util::utc_now_rfc3339()
}

pub fn game_phase_info(state: i64) -> Option<(&'static str, &'static str)> {
    match state {
        0 => Some(("lobby", "等待玩家")),
        51 => Some(("loading", "加载地图")),
        52 => Some(("deployment", "部署阶段")),
        53 => Some(("command", "战斗中")),
        101 => Some(("debriefing", "结算")),
        _ => None,
    }
}

pub fn engine_phase_alias(name: &str) -> Option<i64> {
    match name.to_ascii_lowercase().as_str() {
        "loading" => Some(51),
        "deploiement" | "deployment" => Some(52),
        "command" => Some(53),
        "debriephing" | "debriefing" => Some(101),
        _ => None,
    }
}

pub fn reason_text(reason: &str) -> String {
    match reason {
        "21" => "对局结束，断开连接".to_string(),
        "24" => "被踢出 / 被封禁".to_string(),
        "25" | "26" => "连接被拒绝".to_string(),
        "42" => "网络掉线".to_string(),
        other => format!("原因码 {other}"),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Player {
    pub id: String,
    pub name: String,
    pub original_name: String,
    pub level: Option<i64>,
    pub elo: Option<i64>,
    pub rank: Option<i64>,
    pub steam64: String,
    pub deck_len: Option<usize>,
    pub ready: bool,
    pub online: bool,
    pub ip: String,
    pub joined_at: Option<f64>,
    pub left_at: Option<f64>,
    pub last_seen: f64,
    pub identified: bool,
    pub division: Option<u32>,
    pub coalition: Option<i64>,
    pub deck: String,
    pub deck_at: f64,
    pub alliance_at: f64,
}

impl Player {
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            name: String::new(),
            original_name: String::new(),
            level: None,
            elo: None,
            rank: None,
            steam64: String::new(),
            deck_len: None,
            ready: false,
            online: false,
            ip: String::new(),
            joined_at: None,
            left_at: None,
            last_seen: now_epoch_f64(),
            identified: false,
            division: None,
            coalition: None,
            deck: String::new(),
            deck_at: 0.0,
            alliance_at: 0.0,
        }
    }

    pub fn clear_match_state(&mut self) {
        self.ready = false;
        self.alliance_at = 0.0;
        self.deck_at = 0.0;
        self.coalition = None;
        self.division = None;
        self.deck.clear();
        self.deck_len = None;
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Observer {
    pub id: String,
    pub ip: String,
    pub joined_at: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawLogLine {
    pub at: f64,
    pub line: String,
    pub backfill: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BanRecord {
    pub at: f64,
    pub player_id: String,
    pub name: String,
    pub hours: Option<String>,
    pub action: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VarWarning {
    pub key: String,
    pub value: String,
    pub reason: String,
    pub at: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RconLogEntry {
    pub at: f64,
    pub cmd: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerInfo {
    pub map: String,
    pub game_state: Option<i64>,
    pub game_phase: String,
    pub game_phase_label: String,
    pub game_phase_source: String,
    pub time_left: Option<i64>,
    pub time_left_unlimited: bool,
    pub players_count: Option<i64>,
    pub session_id: String,
    pub public_addr: String,
    pub version: String,
    pub settings: IndexMap<String, String>,
    pub rotation: Vec<String>,
    pub password_set: bool,
    pub password_plain: String,
    pub rotation_source: String,
    pub rotation_at: Option<f64>,
    pub maps_ini_ok: bool,
    pub maps_ini_error: String,
    pub maps_ini_at: Option<f64>,
    pub maps_file: String,
    pub container_present: bool,
    pub container_running: bool,
    pub boot_count: u64,
    pub last_event_at: Option<f64>,
    pub launching: bool,
    pub launch_cancel_count: u64,
    pub db_timeout_count: u64,
    pub last_db_timeout_at: Option<f64>,
    pub banlist_reloaded_at: Option<f64>,
}

impl Default for ServerInfo {
    fn default() -> Self {
        Self {
            map: String::new(),
            game_state: None,
            game_phase: String::new(),
            game_phase_label: String::new(),
            game_phase_source: String::new(),
            time_left: None,
            time_left_unlimited: false,
            players_count: Some(0),
            session_id: String::new(),
            public_addr: String::new(),
            version: String::new(),
            settings: IndexMap::new(),
            rotation: Vec::new(),
            password_set: false,
            password_plain: String::new(),
            rotation_source: "log".to_string(),
            rotation_at: None,
            maps_ini_ok: false,
            maps_ini_error: String::new(),
            maps_ini_at: None,
            maps_file: String::new(),
            container_present: true,
            container_running: true,
            boot_count: 0,
            last_event_at: None,
            launching: false,
            launch_cancel_count: 0,
            db_timeout_count: 0,
            last_db_timeout_at: None,
            banlist_reloaded_at: None,
        }
    }
}

fn opt_non_empty(s: &str) -> Value {
    if s.is_empty() {
        Value::Null
    } else {
        Value::String(s.to_string())
    }
}

impl ServerInfo {
    pub fn time_left_unlimited_json(&self) -> Value {
        if self.time_left_unlimited {
            Value::Bool(true)
        } else if self.time_left.is_some() {
            Value::Bool(false)
        } else {
            Value::Null
        }
    }

    pub fn to_json(&self) -> Value {
        json!({
            "map": opt_non_empty(&self.map),
            "game_state": self.game_state,
            "game_phase": opt_non_empty(&self.game_phase),
            "game_phase_label": opt_non_empty(&self.game_phase_label),
            "game_phase_source": opt_non_empty(&self.game_phase_source),
            "time_left": self.time_left,
            "time_left_unlimited": self.time_left_unlimited_json(),
            "players_count": self.players_count,
            "session_id": opt_non_empty(&self.session_id),
            "public_addr": opt_non_empty(&self.public_addr),
            "version": opt_non_empty(&self.version),
            "settings": self.settings,
            "rotation": self.rotation,
            "password_set": self.password_set,
            "password_plain": self.password_plain,
            "rotation_source": self.rotation_source,
            "rotation_at": self.rotation_at,
            "maps_ini_ok": self.maps_ini_ok,
            "maps_ini_error": self.maps_ini_error,
            "maps_ini_at": self.maps_ini_at,
            "maps_file": self.maps_file,
            "container_present": self.container_present,
            "container_running": self.container_running,
            "boot_count": self.boot_count,
            "last_event_at": self.last_event_at,
            "launching": self.launching,
            "launch_cancel_count": self.launch_cancel_count,
            "db_timeout_count": self.db_timeout_count,
            "last_db_timeout_at": self.last_db_timeout_at,
            "banlist_reloaded_at": self.banlist_reloaded_at,
        })
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct GuardStats {
    pub push: u64,
    pub degrade: u64,
    pub skip_strat: u64,
    pub pin_push: u64,
    pub pin_retry_fail: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PinMode {
    /// 全锁定：玩家切换任何师或卡组都强制推回指定卡组（跨阵营默认暂停提示，除非同时锁阵营）。
    AnyDivision,
    /// 按师锁定：玩家仅在选回指定师团时强制推回管理员指定版本，选其他合法师放行。
    ByDivision,
    /// 独立锁阵营，与卡组锁互不覆盖、各自独立解锁，本局结束自动清除。
    AllianceOnly,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeckPin {
    pub player_id: String,
    pub player_name: String,
    pub mode: PinMode,
    pub target_division: u32,
    pub target_coalition: Option<i64>,
    pub deck_code: String,
    pub division_name: String,
    /// 可选「锁阵营」接口（0=北约, 1=华约），默认 None；生命周期与卡组锁一致。
    pub lock_alliance: Option<i64>,
    /// 预留作用域字段（"room" | "cluster"），默认 "room"。
    pub scope: String,
    /// 预留持久化字段，默认 false（本局打完结算自动清除）。
    pub persistent: bool,
    /// 预留自动过期时间戳（秒），默认 None。
    pub expires_at: Option<f64>,
    pub created_at: f64,
    pub created_by: String,
    pub conflict_alliance: bool,
    pub enforce_count: u64,
}

impl DeckPin {
    pub fn is_expired(&self, now: f64) -> bool {
        self.expires_at.is_some_and(|exp| exp > 0.0 && now >= exp)
    }
}

pub struct RoomState {
    pub container: String,
    pub started_at: f64,
    pub line_count: u64,
    pub event_seq: u64,
    pub events: VecDeque<Value>,
    pub raw_lines: VecDeque<RawLogLine>,
    pub players: IndexMap<String, Player>,
    pub observers: IndexMap<String, Observer>,
    pub conn_anomaly_ts: VecDeque<f64>,
    pub last_roster_activity_at: f64,
    pub bans: VecDeque<BanRecord>,
    pub rcon_log: VecDeque<RconLogEntry>,
    pub rejected: IndexMap<String, VarWarning>,
    pub server: ServerInfo,
    pub ini_settings: IndexMap<String, String>,
    pub suppress_events: bool,
    pub historical: bool,
    pub log_ok: bool,
    pub last_line_at: Option<String>,
    pub rcon_online: Option<Vec<(String, String)>>,
    pub rcon_at: Option<f64>,
    pub rcon_link: Option<Arc<RconClient>>,
    pub roster_source: RosterSource,
    pub roster_mismatches: u64,
    pub pending_mismatch: HashSet<String>,
    pub guard: GuardEntry,
    pub deck_pins: Vec<DeckPin>,
    pub last_pushed: HashMap<String, String>,
    pub last_alliance_pushed: HashMap<String, i64>,
    pub guard_stats: GuardStats,
    pub dirty: bool,
    pub empty_since: Option<f64>,
}

impl RoomState {
    pub fn new(container: impl Into<String>) -> Self {
        Self {
            container: container.into(),
            started_at: now_epoch_f64(),
            line_count: 0,
            event_seq: 0,
            events: VecDeque::with_capacity(MAX_EVENTS),
            raw_lines: VecDeque::with_capacity(MAX_RAW_LINES),
            players: IndexMap::new(),
            observers: IndexMap::new(),
            conn_anomaly_ts: VecDeque::with_capacity(MAX_CONN_ANOMALIES),
            last_roster_activity_at: 0.0,
            bans: VecDeque::with_capacity(MAX_BANS),
            rcon_log: VecDeque::with_capacity(MAX_RCON_LOG),
            rejected: IndexMap::new(),
            server: ServerInfo::default(),
            ini_settings: IndexMap::new(),
            suppress_events: false,
            historical: false,
            log_ok: false,
            last_line_at: None,
            rcon_online: None,
            rcon_at: None,
            rcon_link: None,
            roster_source: RosterSource::from_env(),
            roster_mismatches: 0,
            pending_mismatch: HashSet::new(),
            guard: GuardEntry::default(),
            deck_pins: Vec::new(),
            last_pushed: HashMap::new(),
            last_alliance_pushed: HashMap::new(),
            guard_stats: GuardStats::default(),
            dirty: false,
            empty_since: None,
        }
    }

    pub fn ensure_player(&mut self, id: &str) -> &mut Player {
        self.players
            .entry(id.to_string())
            .or_insert_with(|| Player::new(id))
    }

    pub fn emit(&mut self, kind: &str, text: impl Into<String>, extra: Vec<(&str, Value)>) {
        if self.suppress_events {
            return;
        }
        self.event_seq += 1;
        let at = now_epoch_rounded();
        self.server.last_event_at = Some(at);
        let mut obj = serde_json::Map::new();
        obj.insert("seq".into(), json!(self.event_seq));
        obj.insert("kind".into(), json!(kind));
        obj.insert("text".into(), json!(text.into()));
        obj.insert("container".into(), json!(self.container));
        obj.insert("at".into(), json!(at));
        obj.insert("historical".into(), json!(self.historical));
        for (k, v) in extra {
            obj.insert(k.to_string(), v);
        }
        if self.events.len() >= MAX_EVENTS {
            self.events.pop_front();
        }
        self.events.push_back(Value::Object(obj));
    }

    /// 仅大厅等候阶段（game_state 为 None 或 0）允许执行强制锁卡组/锁阵营 RCON 回推，
    /// 一旦进入加载/部署/战斗阶段立刻静默，绝不干扰正在进行的对局。
    pub fn is_lobby_phase(&self) -> bool {
        matches!(self.server.game_state, None | Some(0))
    }

    pub fn upsert_deck_pin(&mut self, pin: DeckPin) {
        let pid = pin.player_id.clone();
        match pin.mode {
            PinMode::AllianceOnly => {
                self.deck_pins
                    .retain(|p| !(p.player_id == pid && p.mode == PinMode::AllianceOnly));
                self.deck_pins.push(pin);
                self.last_alliance_pushed.remove(&pid);
                return;
            }
            PinMode::AnyDivision => {
                self.deck_pins.retain(|p| {
                    !(p.player_id == pid
                        && matches!(p.mode, PinMode::AnyDivision | PinMode::ByDivision))
                });
            }
            PinMode::ByDivision => {
                let div = pin.target_division;
                self.deck_pins.retain(|p| {
                    !(p.player_id == pid
                        && (p.mode == PinMode::AnyDivision
                            || (p.mode == PinMode::ByDivision && p.target_division == div)))
                });
            }
        }
        self.deck_pins.push(pin);
        self.last_pushed.remove(&pid);
        self.last_alliance_pushed.remove(&pid);
    }

    pub fn remove_deck_pins(
        &mut self,
        player_id: &str,
        division_id: Option<u32>,
        mode_filter: Option<PinMode>,
    ) -> usize {
        let before = self.deck_pins.len();
        if player_id == "*" {
            if mode_filter.is_none() {
                self.deck_pins.clear();
                self.last_pushed.clear();
                self.last_alliance_pushed.clear();
                return before;
            }
            if mode_filter == Some(PinMode::AllianceOnly) {
                let mut cleared_lock_fields = 0usize;
                self.deck_pins.retain_mut(|p| {
                    if p.mode == PinMode::AllianceOnly {
                        return false;
                    }
                    if p.lock_alliance.is_some() {
                        p.lock_alliance = None;
                        cleared_lock_fields += 1;
                    }
                    true
                });
                let removed = before.saturating_sub(self.deck_pins.len()) + cleared_lock_fields;
                self.last_alliance_pushed.clear();
                return removed;
            }
            if let Some(m) = mode_filter {
                self.deck_pins.retain(|p| {
                    if p.mode != m {
                        return true;
                    }
                    match division_id {
                        Some(d) => p.target_division != d,
                        None => false,
                    }
                });
                let removed = before.saturating_sub(self.deck_pins.len());
                if removed > 0 {
                    self.last_pushed.clear();
                    self.last_alliance_pushed.clear();
                }
                return removed;
            }
        }
        if mode_filter == Some(PinMode::AllianceOnly) {
            let mut cleared_lock_fields = 0usize;
            self.deck_pins.retain_mut(|p| {
                if p.player_id != player_id {
                    return true;
                }
                if p.mode == PinMode::AllianceOnly {
                    return false;
                }
                if p.lock_alliance.is_some() {
                    p.lock_alliance = None;
                    cleared_lock_fields += 1;
                }
                true
            });
            let removed = before.saturating_sub(self.deck_pins.len()) + cleared_lock_fields;
            if removed > 0 {
                self.last_alliance_pushed.remove(player_id);
            }
            return removed;
        }
        match (mode_filter, division_id) {
            (Some(m), div) => {
                self.deck_pins.retain(|p| {
                    if p.player_id != player_id || p.mode != m {
                        return true;
                    }
                    match div {
                        Some(d) => p.target_division != d,
                        None => false,
                    }
                });
            }
            (None, Some(div)) => {
                self.deck_pins.retain(|p| {
                    !(p.player_id == player_id
                        && p.mode == PinMode::ByDivision
                        && p.target_division == div)
                });
            }
            (None, None) => {
                self.deck_pins.retain(|p| p.player_id != player_id);
            }
        }
        let removed = before.saturating_sub(self.deck_pins.len());
        if removed > 0 {
            self.last_pushed.remove(player_id);
            self.last_alliance_pushed.remove(player_id);
        }
        removed
    }

    /// 清除本局单次临时锁与已过期锁（本局打完结算/返回大厅/容器重启时调用）。
    pub fn clear_ephemeral_pins(&mut self) -> usize {
        let now = now_epoch_f64();
        let before = self.deck_pins.len();
        self.deck_pins
            .retain(|p| p.persistent && !p.is_expired(now));
        let removed = before.saturating_sub(self.deck_pins.len());
        if removed > 0 {
            self.last_pushed.clear();
            self.last_alliance_pushed.clear();
        }
        removed
    }

    pub fn set_phase(&mut self, state: i64, engine_name: Option<&str>, source: &str) {
        let prev_state = self.server.game_state;
        let (phase_key, phase_label) = match game_phase_info(state) {
            Some((k, l)) => (k.to_string(), l.to_string()),
            None => (
                engine_name.unwrap_or("unknown").to_string(),
                format!("状态 {state}"),
            ),
        };
        let changed = self.server.game_state != Some(state) || self.server.game_phase != phase_key;
        self.server.game_state = Some(state);
        self.server.game_phase = phase_key.clone();
        self.server.game_phase_label = phase_label.clone();
        if matches!(state, 51..=53) {
            self.server.launching = false;
        }
        let match_ended = state == 101
            || (state == 0 && prev_state.is_some_and(|ps| matches!(ps, 51..=53)))
            || (state == 51 && prev_state.is_some_and(|ps| matches!(ps, 52..=53)));
        if match_ended {
            let cleared = self.clear_ephemeral_pins();
            if cleared > 0 {
                self.emit(
                    "deck_pin_cleared",
                    format!("本局已结束，自动解除 {cleared} 条单次强制卡组锁"),
                    vec![("cleared", json!(cleared))],
                );
            }
        }
        if !source.is_empty() {
            self.server.game_phase_source = source.to_string();
        } else if let Some(en) = engine_name {
            self.server.game_phase_source = en.to_string();
        }
        if changed {
            self.emit(
                "phase",
                format!("进入阶段：{phase_label}"),
                vec![("game_state", json!(state)), ("phase", json!(phase_key))],
            );
        }
    }

    pub fn accept_var(&mut self, key: &str, _val: &str) {
        self.rejected.shift_remove(key);
    }

    pub fn reject_var(&mut self, key: &str, val: &str, reason: &str) {
        self.rejected.insert(
            key.to_string(),
            VarWarning {
                key: key.to_string(),
                value: val.to_string(),
                reason: reason.to_string(),
                at: now_epoch_rounded(),
            },
        );
    }

    pub fn drop_online(&mut self) {
        for p in self.players.values_mut() {
            if p.online {
                p.online = false;
                p.clear_match_state();
            }
        }
        self.observers.clear();
        self.server.launching = false;
        self.rcon_online = Some(Vec::new());
    }

    pub fn record_conn_anomaly(&mut self, at: f64) {
        while self.conn_anomaly_ts.len() >= MAX_CONN_ANOMALIES {
            self.conn_anomaly_ts.pop_front();
        }
        self.conn_anomaly_ts.push_back(at);
        let cutoff = at - 300.0;
        while self.conn_anomaly_ts.front().is_some_and(|&t| t < cutoff) {
            self.conn_anomaly_ts.pop_front();
        }
    }

    pub fn recent_conn_anomalies(&self, now: f64, window_s: f64) -> usize {
        let cutoff = now - window_s;
        self.conn_anomaly_ts
            .iter()
            .filter(|&&t| t >= cutoff)
            .count()
    }

    pub fn mark_container_down(&mut self) {
        self.server.container_running = false;
        self.server.players_count = Some(0);
        self.drop_online();
    }

    pub fn prune_offline_players(&mut self, max_keep: usize) {
        let now = now_epoch_f64();
        let mut offline: Vec<(String, f64)> = self
            .players
            .iter()
            .filter(|(_, p)| !p.online)
            .map(|(id, p)| (id.clone(), p.left_at.unwrap_or(p.last_seen)))
            .collect();

        // 先清除超过 TTL 的离线玩家
        let expired: Vec<String> = offline
            .iter()
            .filter(|(_, t)| now - *t > PLAYER_TTL_S)
            .map(|(id, _)| id.clone())
            .collect();
        for id in expired {
            self.players.shift_remove(&id);
        }

        // 若仍超出上限，按最久离线时间淘汰
        offline = self
            .players
            .iter()
            .filter(|(_, p)| !p.online)
            .map(|(id, p)| (id.clone(), p.left_at.unwrap_or(p.last_seen)))
            .collect();
        if offline.len() > max_keep {
            offline.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
            let drop_n = offline.len() - max_keep;
            for (id, _) in offline.into_iter().take(drop_n) {
                self.players.shift_remove(&id);
            }
        }
    }

    /// 首次 RCON 轮询成功时播种在线名单。
    pub fn seed_roster(&mut self, rcon_list: &[(String, String)]) {
        self.rcon_online = Some(rcon_list.to_vec());
        self.rcon_at = Some(now_epoch_rounded());
        if self.roster_source == RosterSource::Log {
            return;
        }
        let rcon_ids: HashSet<&str> = rcon_list.iter().map(|(id, _)| id.as_str()).collect();
        for (id, name) in rcon_list {
            let p = self.ensure_player(id);
            p.online = true;
            if p.name.is_empty() && !name.is_empty() {
                p.name = name.clone();
            }
            if p.original_name.is_empty() && !name.is_empty() {
                p.original_name = name.clone();
            }
            p.last_seen = now_epoch_f64();
        }
        for (id, p) in &mut self.players {
            if p.online && !rcon_ids.contains(id.as_str()) {
                p.online = false;
                p.clear_match_state();
            }
        }
    }

    /// 后续 RCON 轮询对账：同一玩家连续两轮差异才计入 `roster_mismatches` 并自愈。
    pub fn reconcile_roster(&mut self, rcon_list: &[(String, String)]) -> Vec<String> {
        self.rcon_online = Some(rcon_list.to_vec());
        self.rcon_at = Some(now_epoch_rounded());
        if self.roster_source == RosterSource::Log {
            return Vec::new();
        }
        let rcon_map: HashMap<&str, &str> = rcon_list
            .iter()
            .map(|(id, name)| (id.as_str(), name.as_str()))
            .collect();
        let log_ids: HashSet<String> = self
            .players
            .iter()
            .filter(|(_, p)| p.online)
            .map(|(id, _)| id.clone())
            .collect();

        let mut current_diff: HashSet<String> = HashSet::new();
        for &id in rcon_map.keys() {
            if !log_ids.contains(id) {
                current_diff.insert(id.to_string());
            }
        }
        for id in &log_ids {
            if !rcon_map.contains_key(id.as_str()) {
                current_diff.insert(id.clone());
            }
        }

        let mut healed = Vec::new();
        for id in &current_diff {
            if self.pending_mismatch.contains(id) {
                self.roster_mismatches += 1;
                healed.push(id.clone());
                if let Some(name) = rcon_map.get(id.as_str()) {
                    let p = self.ensure_player(id);
                    p.online = true;
                    if p.name.is_empty() && !name.is_empty() {
                        p.name = (*name).to_string();
                    }
                    p.last_seen = now_epoch_f64();
                } else if let Some(p) = self.players.get_mut(id) {
                    p.online = false;
                    p.clear_match_state();
                }
            }
        }
        self.pending_mismatch = current_diff
            .into_iter()
            .filter(|id| !healed.contains(id))
            .collect();
        healed
    }

    pub fn effective_online_players(&self) -> (Vec<Player>, &'static str) {
        if self.roster_source == RosterSource::Rcon
            && let Some(ref rlist) = self.rcon_online
        {
            let out = rlist
                .iter()
                .map(|(id, name)| {
                    if let Some(existing) = self.players.get(id) {
                        let mut p = existing.clone();
                        p.online = true;
                        if p.name.is_empty() && !name.is_empty() {
                            p.name = name.clone();
                        }
                        p
                    } else {
                        let mut p = Player::new(id);
                        p.name = name.clone();
                        p.original_name = name.clone();
                        p.online = true;
                        p
                    }
                })
                .collect();
            return (out, "rcon");
        }
        let source = if self.rcon_online.is_some() && self.roster_source == RosterSource::Hybrid {
            "rcon"
        } else {
            "log"
        };
        let out = self
            .players
            .values()
            .filter(|p| p.online)
            .cloned()
            .collect();
        (out, source)
    }

    pub fn summary(&self) -> Value {
        let (online, online_source) = self.effective_online_players();
        let online_count = online.len();
        let uptime_s = (now_epoch_f64() - self.started_at).max(0.0).round() as u64;
        let server_name = self
            .server
            .settings
            .get("ServerName")
            .cloned()
            .unwrap_or_default();
        json!({
            "container": self.container,
            "agent_version": AGENT_VERSION,
            "build": AGENT_BUILD,
            "uptime_s": uptime_s,
            "lines_parsed": self.line_count,
            "log_ok": self.log_ok,
            "map": opt_non_empty(&self.server.map),
            "game_state": self.server.game_state,
            "game_phase": opt_non_empty(&self.server.game_phase),
            "game_phase_label": opt_non_empty(&self.server.game_phase_label),
            "time_left": self.server.time_left,
            "time_left_unlimited": self.server.time_left_unlimited_json(),
            "players_count": self.server.players_count,
            "online_count": online_count,
            "online_human_count": online_count,
            "online_source": online_source,
            "container_running": self.server.container_running,
            "server_name": opt_non_empty(&server_name),
            "settings_count": self.server.settings.len(),
            "rotation_count": self.server.rotation.len(),
            "public_addr": opt_non_empty(&self.server.public_addr),
            "session_id": opt_non_empty(&self.server.session_id),
            "password_set": self.server.password_set,
            "password_plain": self.server.password_plain,
            "container_present": self.server.container_present,
            "last_event_at": self.server.last_event_at,
            "warning_count": self.rejected.len(),
            "observers_count": self.observers.len(),
            "launching": self.server.launching,
            "db_timeout_count": self.server.db_timeout_count,
            "recent_conn_anomalies": self.recent_conn_anomalies(now_epoch_f64(), CONN_ANOMALY_WINDOW_S),
            "deck_pins_count": self.deck_pins.len(),
        })
    }

    pub fn snapshot(&self, full: bool) -> Value {
        let (online, online_source) = self.effective_online_players();
        let online_count = online.len();
        let uptime_s = (now_epoch_f64() - self.started_at).max(0.0).round() as u64;
        let warnings: Vec<&VarWarning> = self.rejected.values().collect();
        let observers: Vec<&Observer> = self.observers.values().collect();
        let recent_conn_anomalies =
            self.recent_conn_anomalies(now_epoch_f64(), CONN_ANOMALY_WINDOW_S);
        let mut obj = json!({
            "agent_version": AGENT_VERSION,
            "build": AGENT_BUILD,
            "container": self.container,
            "uptime_s": uptime_s,
            "lines_parsed": self.line_count,
            "log_ok": self.log_ok,
            "server": self.server.to_json(),
            "online_players": online,
            "online_count": online_count,
            "online_source": online_source,
            "deck_pins": self.deck_pins,
            "observers": observers,
            "observers_count": self.observers.len(),
            "recent_conn_anomalies": recent_conn_anomalies,
            "container_running": self.server.container_running,
            "roster_mismatches": self.roster_mismatches,
            "rcon_at": self.rcon_at,
            "online_human_count": online_count,
            "players_known": self.players.len(),
            "bans": self.bans,
            "warnings": warnings,
        });
        if full {
            let all_players: Vec<&Player> = self.players.values().collect();
            obj["players"] = json!(all_players);
        }
        obj
    }

    pub fn events_since(&self, since: u64) -> Vec<Value> {
        self.events
            .iter()
            .filter(|ev| ev.get("seq").and_then(|v| v.as_u64()).unwrap_or(0) > since)
            .cloned()
            .collect()
    }
}

pub type SharedRoomState = Arc<Mutex<RoomState>>;
pub type SharedStates = Arc<RwLock<IndexMap<String, SharedRoomState>>>;

pub fn new_shared_states() -> SharedStates {
    Arc::new(RwLock::new(IndexMap::new()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ensure_player_is_idempotent() {
        let mut st = RoomState::new("warno-server1");
        {
            let p = st.ensure_player("10001");
            p.name = "Alpha".to_string();
        }
        let p2 = st.ensure_player("10001");
        assert_eq!(p2.id, "10001");
        assert_eq!(p2.name, "Alpha");
        assert_eq!(st.players.len(), 1);
    }

    fn test_pin(player_id: &str, mode: PinMode, lock_alliance: Option<i64>) -> DeckPin {
        DeckPin {
            player_id: player_id.to_string(),
            player_name: player_id.to_string(),
            mode,
            target_division: 1,
            target_coalition: lock_alliance,
            deck_code: String::new(),
            division_name: String::new(),
            lock_alliance,
            scope: "room".to_string(),
            persistent: false,
            expires_at: None,
            created_at: 0.0,
            created_by: "tester".to_string(),
            conflict_alliance: false,
            enforce_count: 0,
        }
    }

    #[test]
    fn remove_deck_pins_wildcard_alliance_only_keeps_deck_locks() {
        let mut st = RoomState::new("warno-server1");
        st.deck_pins
            .push(test_pin("p1", PinMode::AnyDivision, Some(1)));
        st.deck_pins
            .push(test_pin("p1", PinMode::ByDivision, Some(0)));
        st.deck_pins
            .push(test_pin("p1", PinMode::AllianceOnly, Some(1)));
        st.deck_pins
            .push(test_pin("p2", PinMode::AllianceOnly, Some(0)));
        st.last_pushed.insert("p1".to_string(), "deck".to_string());
        st.last_alliance_pushed.insert("p1".to_string(), 1);

        let removed = st.remove_deck_pins("*", None, Some(PinMode::AllianceOnly));

        assert_eq!(removed, 4);
        assert_eq!(st.deck_pins.len(), 2);
        assert!(st.deck_pins.iter().all(|p| p.mode != PinMode::AllianceOnly));
        assert!(st.deck_pins.iter().all(|p| p.lock_alliance.is_none()));
        assert!(st.last_pushed.contains_key("p1"));
        assert!(st.last_alliance_pushed.is_empty());
    }

    #[test]
    fn remove_deck_pins_wildcard_mode_filter_only_removes_matching_mode() {
        let mut st = RoomState::new("warno-server1");
        st.deck_pins
            .push(test_pin("p1", PinMode::AnyDivision, Some(1)));
        st.deck_pins
            .push(test_pin("p1", PinMode::ByDivision, Some(0)));
        st.deck_pins
            .push(test_pin("p2", PinMode::AllianceOnly, Some(0)));
        st.last_pushed.insert("p1".to_string(), "deck".to_string());
        st.last_alliance_pushed.insert("p1".to_string(), 1);

        let removed = st.remove_deck_pins("*", None, Some(PinMode::AnyDivision));

        assert_eq!(removed, 1);
        assert_eq!(st.deck_pins.len(), 2);
        assert!(st.deck_pins.iter().all(|p| p.mode != PinMode::AnyDivision));
        assert!(st.last_pushed.is_empty());
        assert!(st.last_alliance_pushed.is_empty());
    }
}
