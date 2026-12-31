//! WARNO 日志解析器（完整对齐 `agent/warno_agent.py` 20 条 RULES 与卡组保安联动）。

use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, LazyLock};
use warno_core::deck::{DivisionMeta, GuardDecision, guard_decision, guard_filter, parse_deck};
use warno_core::models::BannedUnit;
use warno_core::rcon::RconClient;
use warno_core::sync_util::StaticRegex;

use crate::ops::{AuditLogger, MetaStore, apply_maps_ini_to_state, apply_settings_ini_to_state};
use crate::state::{
    BanRecord, DECK_EMPTY_GRACE_S, MAX_BANS, MAX_OBSERVERS, MAX_OFFLINE_PLAYERS, MAX_RAW_LINES,
    MAX_RCON_LOG, Observer, PRUNE_EVERY, PinMode, Player, RawLogLine, RconLogEntry, RoomState,
    engine_phase_alias, iso_to_epoch, now_epoch_f64, now_epoch_rounded, reason_text,
};

const PLAYER_KEYS: &[&str] = &[
    "PlayerUserId",
    "PlayerName",
    "PlayerLevel",
    "PlayerElo",
    "PlayerRank",
    "PlayerAvatar",
    "PlayerDeckContent",
    "PlayerReady",
    "PlayerAlliance",
    "PlayerIALevel",
];

struct Rule {
    kind: &'static str,
    regex: StaticRegex,
}

static RULES: LazyLock<Vec<Rule>> = LazyLock::new(|| {
    vec![
        Rule {
            kind: "player_join",
            regex: StaticRegex::new(
                r"Client added in session \(EugNetId : (?P<id>\d+),.*?IP : (?P<ip>[\d.]+):(?P<port>\d+)\)",
            ),
        },
        Rule {
            kind: "player_prop",
            regex: StaticRegex::new(
                r"Setting initial player property (?P<key>\w+) with value (?P<val>.*?) \(mms id (?P<id>\d+)\)",
            ),
        },
        Rule {
            kind: "client_var",
            regex: StaticRegex::new(
                r#"Client (?P<id>\d+) variable (?P<key>\w+) set to "?(?P<val>.*?)"?$"#,
            ),
        },
        Rule {
            kind: "client_req",
            regex: StaticRegex::new(r"Client (?P<id>\d+) request command : (?P<cmd>.+)$"),
        },
        Rule {
            kind: "player_leave",
            regex: StaticRegex::new(
                r"Disconnecting client (?P<id>\d+) with IP (?P<ip>[\d.]+):(?P<port>\d+) \(reason : (?P<reason>\d+)\)",
            ),
        },
        Rule {
            kind: "player_neterr",
            regex: StaticRegex::new(r"Network error with player (?P<id>\d+) at IP"),
        },
        Rule {
            kind: "pending_reject",
            regex: StaticRegex::new(
                r"Rejecting pending client with IP (?P<ip>[\d.]+):(?P<port>\d+) \(reason : (?P<reason>\d+)\)",
            ),
        },
        Rule {
            kind: "new_client",
            regex: StaticRegex::new(
                r"New client trying to connect from IP (?P<ip>[\d.]+):(?P<port>\d+)",
            ),
        },
        Rule {
            kind: "banned",
            regex: StaticRegex::new(
                r"Client (?P<id>\d+) has been banned during (?P<hours>\d+) hours?",
            ),
        },
        Rule {
            kind: "unbanned",
            regex: StaticRegex::new(r"Client (?P<id>\d+) has been unbanned"),
        },
        Rule {
            kind: "server_var",
            regex: StaticRegex::new(r#"^Variable (?P<key>\w+) set to "?(?P<val>.*?)"?$"#),
        },
        Rule {
            kind: "server_var_rejected",
            regex: StaticRegex::new(
                r#"^Variable (?P<key>\w+) not set to "?(?P<val>.*?)"? \(reason : (?P<reason>.+)\)$"#,
            ),
        },
        Rule {
            kind: "map_added",
            regex: StaticRegex::new(r"^Adding map : (?P<code>.+)$"),
        },
        Rule {
            kind: "map_reading",
            regex: StaticRegex::new(r"^Reading Map list from (?P<file>.+)$"),
        },
        Rule {
            kind: "server_boot",
            regex: StaticRegex::new(r"^Initializing Server Properties"),
        },
        Rule {
            kind: "server_matchmaking",
            regex: StaticRegex::new(r"^Entering in matchmaking state"),
        },
        Rule {
            kind: "phase_line",
            regex: StaticRegex::new(r"^Entering in (?P<name>\w+) phase state"),
        },
        Rule {
            kind: "rcon_cmd",
            regex: StaticRegex::new(r"^RCon request command : (?P<cmd>.+)$"),
        },
        Rule {
            kind: "rcon_auth",
            regex: StaticRegex::new(
                r"New rcon connection validated -> (?P<ip>\S+) : (?P<port>\d+)",
            ),
        },
        Rule {
            kind: "rcon_new",
            regex: StaticRegex::new(r"^New Rcon connection in progress"),
        },
        Rule {
            kind: "public_addr",
            regex: StaticRegex::new(
                r"dedicated server can be used by clients on IP (?P<ip>[\d.]+):(?P<port>\d+)",
            ),
        },
        Rule {
            kind: "steam64",
            regex: StaticRegex::new(r"VirtualData/SteamGamerPicture/(?P<steam64>\d{17})"),
        },
        Rule {
            kind: "obs_join",
            regex: StaticRegex::new(
                r"Obs added in session \(EugNetId : (?P<id>\d+),.*?IP : (?P<ip>[\d.]+):(?P<port>\d+)\)",
            ),
        },
        Rule {
            kind: "obs_neterr",
            regex: StaticRegex::new(r"Network error with obs (?P<id>\d+)"),
        },
        Rule {
            kind: "launch_game",
            regex: StaticRegex::new(r"^Launch game$"),
        },
        Rule {
            kind: "cancel_launch",
            regex: StaticRegex::new(r"^Canceling launch game$"),
        },
        Rule {
            kind: "db_write_timeout",
            regex: StaticRegex::new(r"TWriteGameResultInDatabase::VirtualOnOperationTimeout"),
        },
        Rule {
            kind: "banlist_reloaded",
            regex: StaticRegex::new(r"^Updating clients banned list$"),
        },
        Rule {
            kind: "conn_anomaly",
            regex: StaticRegex::new(
                r"(?:Pending client connection failed|Failed to receive a packet from pending client|has taken too much time to login|Drop packet from pending client)",
            ),
        },
    ]
});

static STEAM_AVATAR_RE: LazyLock<StaticRegex> =
    LazyLock::new(|| StaticRegex::new(r"SteamGamerPicture/(\d{17})"));
static DECK_SETPVAR_RE: LazyLock<StaticRegex> =
    LazyLock::new(|| StaticRegex::new(r"(?i)^setpvar\s+(\d+)\s+PlayerDeckContent\s+(\S.*)$"));

pub fn normalize_password_plain(value: &str, strip_brackets: bool) -> String {
    let mut s = value.trim();
    if s == "\"\"" || s == "''" {
        return String::new();
    }
    if strip_brackets && s.len() >= 2 && s.starts_with('[') && s.ends_with(']') {
        s = s[1..s.len() - 1].trim();
        if s == "\"\"" || s == "''" {
            return String::new();
        }
    }
    s.to_string()
}

pub fn sync_deck_state(p: &mut Player, val: &str, at: f64, div_meta: &HashMap<u32, DivisionMeta>) {
    p.deck_len = Some(val.len());
    p.deck = val.to_string();
    p.deck_at = at;
    if val.is_empty() {
        p.division = None;
        if p.alliance_at == 0.0 {
            p.coalition = None;
        }
        return;
    }
    match parse_deck(val) {
        Ok(d) => {
            p.division = Some(d.division);
            let meta = if d.modded == 0 {
                div_meta.get(&d.division)
            } else {
                None
            };
            if let Some(m) = meta {
                if at >= p.alliance_at {
                    p.coalition = m.coal;
                }
            } else if p.alliance_at == 0.0 {
                p.coalition = None;
            }
        }
        Err(_) => {
            p.division = None;
            if p.alliance_at == 0.0 {
                p.coalition = None;
            }
        }
    }
}

/// 强制卡组锁判定结果（优先级高于普通禁卡黑名单，防互打死循环）。
#[derive(Debug, PartialEq, Eq)]
pub enum PinDecision {
    /// 未命中任何强制卡组锁，交由普通禁卡黑名单判定。
    None,
    /// 非大厅阶段或回扫期静默跳过（开局后绝不发任何 RCON）。
    Silent,
    /// 玩家当前卡组已与锁定的目标一致，跳过普通禁卡黑名单防互打。
    Matched,
    /// 全锁定遇跨阵营（且未开锁阵营）：暂停强推并标记冲突提示。
    ConflictAlliance,
    /// 命中强制锁，需要立即回推目标卡组码。
    Push(String),
}

pub fn maybe_enforce_deck_pin(st: &mut RoomState, pid: &str, code: &str) -> PinDecision {
    if st.suppress_events || st.historical || !st.is_lobby_phase() {
        return PinDecision::Silent;
    }
    let now = now_epoch_f64();
    let player_coal = st.players.get(pid).and_then(|p| p.coalition);
    let parsed_div = parse_deck(code).ok().map(|d| d.division);
    let independent_locked_alliance = st
        .deck_pins
        .iter()
        .find(|p| {
            p.player_id == pid
                && p.mode == PinMode::AllianceOnly
                && !p.is_expired(now)
                && p.lock_alliance.is_some()
        })
        .and_then(|p| p.lock_alliance);

    // 1) 优先检查全锁定（AnyDivision）
    if let Some(pin) = st
        .deck_pins
        .iter_mut()
        .find(|p| p.player_id == pid && p.mode == PinMode::AnyDivision && !p.is_expired(now))
    {
        if let (Some(tc), Some(pc)) = (pin.target_coalition, player_coal)
            && tc != pc
        {
            let target_locked =
                pin.lock_alliance == Some(tc) || independent_locked_alliance == Some(tc);
            if !target_locked {
                pin.conflict_alliance = true;
                return PinDecision::ConflictAlliance;
            }
        }
        pin.conflict_alliance = false;
        if code.trim() == pin.deck_code.trim() {
            return PinDecision::Matched;
        }
        pin.enforce_count = pin.enforce_count.saturating_add(1);
        let target = pin.deck_code.clone();
        st.guard_stats.pin_push = st.guard_stats.pin_push.saturating_add(1);
        return PinDecision::Push(target);
    }

    // 2) 检查按师锁定（ByDivision）：仅切回指定师团时强推
    if let Some(div) = parsed_div
        && let Some(pin) = st.deck_pins.iter_mut().find(|p| {
            p.player_id == pid
                && p.mode == PinMode::ByDivision
                && p.target_division == div
                && !p.is_expired(now)
        })
    {
        pin.conflict_alliance = false;
        if code.trim() == pin.deck_code.trim() {
            return PinDecision::Matched;
        }
        pin.enforce_count = pin.enforce_count.saturating_add(1);
        let target = pin.deck_code.clone();
        st.guard_stats.pin_push = st.guard_stats.pin_push.saturating_add(1);
        return PinDecision::Push(target);
    }

    PinDecision::None
}

/// 卡组禁限判定：回扫/关闭/回声一律不推；非可玩师/modded/元表缺失先于 `noop` 返回 `skip_strat`。
pub fn maybe_guard(
    st: &mut RoomState,
    pid: &str,
    code: &str,
    div_meta: &HashMap<u32, DivisionMeta>,
    unit_names: &HashMap<u32, String>,
) -> (&'static str, Option<String>) {
    if st.suppress_events || st.historical || !st.is_lobby_phase() {
        return ("backfill", None);
    }
    if !st.guard.enabled {
        return ("off", None);
    }
    if st.last_pushed.get(pid).is_some_and(|c| c == code) {
        return ("loop", None);
    }
    let banned_ids: HashSet<u32> = st
        .guard
        .banned
        .iter()
        .filter_map(|b| u32::try_from(b.id).ok())
        .collect();
    let res = guard_filter(code, &banned_ids, Some(unit_names));
    if res.ok {
        let playable = div_meta.get(&res.division).is_some_and(|m| m.playable);
        if !playable || res.modded != 0 {
            st.guard_stats.skip_strat += 1;
            return ("skip_strat", None);
        }
    }
    let decision = guard_decision(&res, div_meta);
    match decision {
        GuardDecision::Push => {
            st.guard_stats.push += 1;
            ("push", res.new_code)
        }
        GuardDecision::DegradeComplex | GuardDecision::DegradeEmptied => {
            st.guard_stats.degrade += 1;
            (decision.as_str(), None)
        }
        GuardDecision::SkipStrat => {
            st.guard_stats.skip_strat += 1;
            ("skip_strat", None)
        }
        other => (other.as_str(), None),
    }
}

/// 锁外待执行的 RCON 禁限/强制锁卡组回推任务。
pub struct GuardPushJob {
    pub rcon_link: Arc<RconClient>,
    pub room: String,
    pub pid: String,
    pub orig_code: String,
    pub new_code: String,
    pub banned: Vec<BannedUnit>,
    pub is_pin: bool,
}

/// 锁外待执行的 RCON 锁阵营回推任务（仅大厅等候期且管理员显式开启锁阵营时触发）。
pub struct AlliancePushJob {
    pub rcon_link: Arc<RconClient>,
    pub room: String,
    pub pid: String,
    pub target_alliance: i64,
}

pub struct ParseOutcome {
    #[allow(dead_code)]
    pub kind: Option<&'static str>,
    pub guard_push: Option<GuardPushJob>,
    pub alliance_push: Option<AlliancePushJob>,
}

/// 解析单行日志（同步持锁更新状态；网络 I/O 留给调用方锁外执行）。
pub fn parse_line(
    st: &mut RoomState,
    raw_line: &str,
    ts: Option<&str>,
    meta: &MetaStore,
    audit: &AuditLogger,
    settings_dir: Option<&Path>,
) -> ParseOutcome {
    let line = raw_line.trim_end_matches(['\r', '\n']);
    if line.trim().is_empty() {
        return ParseOutcome {
            kind: None,
            guard_push: None,
            alliance_push: None,
        };
    }
    let at = iso_to_epoch(ts).unwrap_or_else(now_epoch_rounded);
    let (div_meta, unit_names) = meta.snapshot_maps();

    st.line_count += 1;
    if st.raw_lines.len() >= MAX_RAW_LINES {
        st.raw_lines.pop_front();
    }
    st.raw_lines.push_back(RawLogLine {
        at,
        line: line.to_string(),
        backfill: st.suppress_events,
    });
    if let Some(t) = ts
        && !t.trim().is_empty()
    {
        st.last_line_at = Some(t.trim().to_string());
    }
    if st.line_count.is_multiple_of(PRUNE_EVERY) {
        st.prune_offline_players(MAX_OFFLINE_PLAYERS);
    }

    let mut matched_kind: Option<&'static str> = None;
    let mut guard_push: Option<GuardPushJob> = None;
    let mut alliance_push: Option<AlliancePushJob> = None;

    for rule in RULES.iter() {
        let Some(caps) = rule.regex.captures(line) else {
            continue;
        };
        match rule.kind {
            "player_join" => {
                let id = caps.name("id").map(|m| m.as_str()).unwrap_or("");
                let ip = caps.name("ip").map(|m| m.as_str()).unwrap_or("");
                // 玩家重进房间立即清空防回声缓存（保留 deck_pins 锁），杜绝退房重进漏推一次
                st.last_pushed.remove(id);
                st.last_alliance_pushed.remove(id);
                let suppress = st.suppress_events;
                let p = st.ensure_player(id);
                if !ip.is_empty() {
                    p.ip = ip.to_string();
                }
                let was_offline = !p.online;
                let display = if p.name.is_empty() {
                    id.to_string()
                } else {
                    p.name.clone()
                };
                if was_offline {
                    p.online = true;
                    if !suppress {
                        p.joined_at = Some(now_epoch_f64());
                    }
                    st.last_roster_activity_at = now_epoch_f64();
                    st.emit(
                        "join",
                        format!("玩家 {display} 加入"),
                        vec![("player_id", json!(id))],
                    );
                }
                matched_kind = Some("player_join");
            }
            "player_prop" => {
                let id = caps.name("id").map(|m| m.as_str()).unwrap_or("");
                let key = caps.name("key").map(|m| m.as_str()).unwrap_or("");
                let val = caps.name("val").map(|m| m.as_str()).unwrap_or("");
                let p = st.ensure_player(id);
                match key {
                    "PlayerName" => {
                        if !val.is_empty() && p.original_name.is_empty() {
                            p.original_name = val.to_string();
                        }
                        p.name = val.to_string();
                    }
                    "PlayerLevel" => p.level = val.parse::<i64>().ok(),
                    "PlayerElo" => p.elo = val.parse::<i64>().ok(),
                    "PlayerRank" => p.rank = val.parse::<i64>().ok(),
                    "PlayerAvatar" => {
                        if let Some(m2) = STEAM_AVATAR_RE.captures(val) {
                            p.steam64 = m2[1].to_string();
                        }
                    }
                    _ => {}
                }
                p.identified = true;
                p.last_seen = now_epoch_f64();
                matched_kind = Some("player_prop");
            }
            "client_var" => {
                let id = caps
                    .name("id")
                    .map(|m| m.as_str())
                    .unwrap_or("")
                    .to_string();
                let key = caps.name("key").map(|m| m.as_str()).unwrap_or("");
                let val = caps
                    .name("val")
                    .map(|m| m.as_str())
                    .unwrap_or("")
                    .to_string();
                match key {
                    "PlayerName" => {
                        let old_name = {
                            let p = st.ensure_player(&id);
                            p.last_seen = now_epoch_f64();
                            if !val.is_empty() && p.original_name.is_empty() {
                                p.original_name = val.clone();
                            }
                            let prev = p.name.clone();
                            p.name = val.clone();
                            prev
                        };
                        if !old_name.is_empty() && old_name != val {
                            st.emit(
                                "rename",
                                format!("玩家 {old_name} 改名为 {val}"),
                                vec![("player_id", json!(id))],
                            );
                        }
                    }
                    "PlayerReady" => {
                        let p = st.ensure_player(&id);
                        p.last_seen = now_epoch_f64();
                        p.ready = val == "1";
                    }
                    "PlayerAlliance" => {
                        let (coal_opt, cur_deck) = {
                            let p = st.ensure_player(&id);
                            p.last_seen = now_epoch_f64();
                            if val == "0" || val == "1" {
                                let coal_val = val.parse::<i64>().unwrap_or(0);
                                if at >= p.deck_at {
                                    p.coalition = Some(coal_val);
                                }
                                p.alliance_at = p.alliance_at.max(at);
                                (Some(coal_val), p.deck.clone())
                            } else {
                                (None, p.deck.clone())
                            }
                        };
                        if let Some(coal_val) = coal_opt
                            && !st.suppress_events
                            && !st.historical
                            && st.is_lobby_phase()
                        {
                            let now = now_epoch_f64();
                            let locked_alliance = st
                                .deck_pins
                                .iter()
                                .find(|p| {
                                    p.player_id == id
                                        && p.mode == PinMode::AllianceOnly
                                        && !p.is_expired(now)
                                        && p.lock_alliance.is_some()
                                })
                                .or_else(|| {
                                    st.deck_pins.iter().find(|p| {
                                        p.player_id == id
                                            && !p.is_expired(now)
                                            && p.lock_alliance.is_some()
                                    })
                                })
                                .and_then(|p| p.lock_alliance);
                            if let Some(target_a) = locked_alliance
                                && coal_val != target_a
                                && let Some(link) = st.rcon_link.clone()
                            {
                                alliance_push = Some(AlliancePushJob {
                                    rcon_link: link,
                                    room: st.container.clone(),
                                    pid: id.clone(),
                                    target_alliance: target_a,
                                });
                            } else {
                                // 未锁阵营：玩家换去对面阵营则标记冲突暂停；换回原阵营则立刻恢复强推
                                let mut resume_code: Option<String> = None;
                                if let Some(pin) = st.deck_pins.iter_mut().find(|p| {
                                    p.player_id == id
                                        && p.mode == PinMode::AnyDivision
                                        && !p.is_expired(now)
                                }) && let Some(tc) = pin.target_coalition
                                {
                                    if tc != coal_val {
                                        pin.conflict_alliance = true;
                                    } else {
                                        pin.conflict_alliance = false;
                                        if cur_deck.trim() != pin.deck_code.trim() {
                                            pin.enforce_count = pin.enforce_count.saturating_add(1);
                                            resume_code = Some(pin.deck_code.clone());
                                        }
                                    }
                                }
                                if let (Some(target_code), Some(link)) =
                                    (resume_code, st.rcon_link.clone())
                                {
                                    st.guard_stats.pin_push =
                                        st.guard_stats.pin_push.saturating_add(1);
                                    guard_push = Some(GuardPushJob {
                                        rcon_link: link,
                                        room: st.container.clone(),
                                        pid: id.clone(),
                                        orig_code: cur_deck,
                                        new_code: target_code,
                                        banned: Vec::new(),
                                        is_pin: true,
                                    });
                                }
                            }
                        }
                    }
                    "PlayerDeckContent" => {
                        let (skip, division) = {
                            let p = st.ensure_player(&id);
                            p.last_seen = now_epoch_f64();
                            if val.is_empty()
                                && !p.deck.is_empty()
                                && (at - p.deck_at) <= DECK_EMPTY_GRACE_S
                            {
                                (true, p.division)
                            } else {
                                sync_deck_state(p, &val, at, &div_meta);
                                (false, p.division)
                            }
                        };
                        if !skip {
                            match maybe_enforce_deck_pin(st, &id, &val) {
                                PinDecision::Push(target_code) => {
                                    if let Some(link) = st.rcon_link.clone() {
                                        guard_push = Some(GuardPushJob {
                                            rcon_link: link,
                                            room: st.container.clone(),
                                            pid: id,
                                            orig_code: val,
                                            new_code: target_code,
                                            banned: Vec::new(),
                                            is_pin: true,
                                        });
                                    }
                                }
                                PinDecision::Matched
                                | PinDecision::ConflictAlliance
                                | PinDecision::Silent => {}
                                PinDecision::None => {
                                    let (act, nc) =
                                        maybe_guard(st, &id, &val, &div_meta, &unit_names);
                                    if act == "push"
                                        && let (Some(link), Some(new_code)) =
                                            (st.rcon_link.clone(), nc)
                                    {
                                        guard_push = Some(GuardPushJob {
                                            rcon_link: link,
                                            room: st.container.clone(),
                                            pid: id,
                                            orig_code: val,
                                            new_code,
                                            banned: st.guard.banned.clone(),
                                            is_pin: false,
                                        });
                                    } else if matches!(
                                        act,
                                        "degrade_complex"
                                            | "degrade_emptied"
                                            | "skip_strat"
                                            | "skip_invalid"
                                    ) {
                                        audit.record(
                                            &format!("guard_{act}"),
                                            json!({
                                                "room": st.container,
                                                "player": id,
                                                "division": division,
                                            }),
                                        );
                                    }
                                }
                            }
                        }
                    }
                    _ => {
                        let p = st.ensure_player(&id);
                        p.last_seen = now_epoch_f64();
                    }
                }
                matched_kind = Some("client_var");
            }
            "client_req" | "rcon_cmd" => {
                let cmd = caps
                    .name("cmd")
                    .map(|m| m.as_str())
                    .unwrap_or("")
                    .to_string();
                if let Some(m_deck) = DECK_SETPVAR_RE.captures(cmd.trim()) {
                    let d_pid = m_deck[1].to_string();
                    let d_code = m_deck[2].trim().to_string();
                    if !d_code.is_empty() {
                        let division = {
                            let p = st.ensure_player(&d_pid);
                            p.last_seen = now_epoch_f64();
                            sync_deck_state(p, &d_code, at, &div_meta);
                            p.division
                        };
                        // rcon_cmd 是回推本体，绝不触发 maybe_enforce_deck_pin / maybe_guard 防回声死循环
                        if rule.kind == "client_req" {
                            match maybe_enforce_deck_pin(st, &d_pid, &d_code) {
                                PinDecision::Push(target_code) => {
                                    if let Some(link) = st.rcon_link.clone() {
                                        guard_push = Some(GuardPushJob {
                                            rcon_link: link,
                                            room: st.container.clone(),
                                            pid: d_pid,
                                            orig_code: d_code,
                                            new_code: target_code,
                                            banned: Vec::new(),
                                            is_pin: true,
                                        });
                                    }
                                }
                                PinDecision::Matched
                                | PinDecision::ConflictAlliance
                                | PinDecision::Silent => {}
                                PinDecision::None => {
                                    let (act, nc) =
                                        maybe_guard(st, &d_pid, &d_code, &div_meta, &unit_names);
                                    if act == "push"
                                        && let (Some(link), Some(new_code)) =
                                            (st.rcon_link.clone(), nc)
                                    {
                                        guard_push = Some(GuardPushJob {
                                            rcon_link: link,
                                            room: st.container.clone(),
                                            pid: d_pid,
                                            orig_code: d_code,
                                            new_code,
                                            banned: st.guard.banned.clone(),
                                            is_pin: false,
                                        });
                                    } else if matches!(
                                        act,
                                        "degrade_complex"
                                            | "degrade_emptied"
                                            | "skip_strat"
                                            | "skip_invalid"
                                    ) {
                                        audit.record(
                                            &format!("guard_{act}"),
                                            json!({
                                                "room": st.container,
                                                "player": d_pid,
                                                "division": division,
                                            }),
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
                if rule.kind == "rcon_cmd" {
                    if st.rcon_log.len() >= MAX_RCON_LOG {
                        st.rcon_log.pop_front();
                    }
                    st.rcon_log.push_back(RconLogEntry {
                        at: now_epoch_f64(),
                        cmd: cmd.clone(),
                    });
                    st.emit(
                        "rcon",
                        format!("RCON 指令：{cmd}"),
                        vec![("cmd", json!(cmd))],
                    );
                }
                matched_kind = Some(rule.kind);
            }
            "player_leave" => {
                let id = caps
                    .name("id")
                    .map(|m| m.as_str())
                    .unwrap_or("")
                    .to_string();
                let ip = caps.name("ip").map(|m| m.as_str()).unwrap_or("");
                // 离房时清空防回声缓存，但保留 deck_pins 直到本局结束或手动解锁
                st.last_pushed.remove(&id);
                st.last_alliance_pushed.remove(&id);
                let reason = caps
                    .name("reason")
                    .map(|m| m.as_str())
                    .unwrap_or("")
                    .to_string();
                let suppress = st.suppress_events;
                let display = {
                    let p = st.ensure_player(&id);
                    p.ip = ip.to_string();
                    if p.online {
                        p.online = false;
                        if !suppress {
                            p.left_at = Some(now_epoch_f64());
                        }
                    }
                    p.clear_match_state();
                    if p.name.is_empty() {
                        id.clone()
                    } else {
                        p.name.clone()
                    }
                };
                st.observers.shift_remove(&id);
                st.last_roster_activity_at = now_epoch_f64();
                st.emit(
                    "leave",
                    format!("玩家 {display} 离开（{}）", reason_text(&reason)),
                    vec![("player_id", json!(id)), ("reason", json!(reason))],
                );
                matched_kind = Some("player_leave");
            }
            "banned" => {
                let id = caps
                    .name("id")
                    .map(|m| m.as_str())
                    .unwrap_or("")
                    .to_string();
                let hours = caps
                    .name("hours")
                    .map(|m| m.as_str())
                    .unwrap_or("")
                    .to_string();
                let name = {
                    let p = st.ensure_player(&id);
                    p.name.clone()
                };
                let display = if name.is_empty() {
                    id.clone()
                } else {
                    name.clone()
                };
                if st.bans.len() >= MAX_BANS {
                    st.bans.pop_front();
                }
                st.bans.push_back(BanRecord {
                    at: now_epoch_f64(),
                    player_id: id.clone(),
                    name,
                    hours: Some(hours.clone()),
                    action: "ban".to_string(),
                });
                st.emit(
                    "ban",
                    format!("玩家 {display} 被封禁 {hours} 小时"),
                    vec![("player_id", json!(id)), ("hours", json!(hours))],
                );
                matched_kind = Some("banned");
            }
            "unbanned" => {
                let id = caps
                    .name("id")
                    .map(|m| m.as_str())
                    .unwrap_or("")
                    .to_string();
                let name = {
                    let p = st.ensure_player(&id);
                    p.name.clone()
                };
                let display = if name.is_empty() {
                    id.clone()
                } else {
                    name.clone()
                };
                if st.bans.len() >= MAX_BANS {
                    st.bans.pop_front();
                }
                st.bans.push_back(BanRecord {
                    at: now_epoch_f64(),
                    player_id: id.clone(),
                    name,
                    hours: None,
                    action: "unban".to_string(),
                });
                st.emit(
                    "unban",
                    format!("玩家 {display} 已被解封"),
                    vec![("player_id", json!(id))],
                );
                matched_kind = Some("unbanned");
            }
            "server_var" => {
                let key = caps.name("key").map(|m| m.as_str()).unwrap_or("");
                let mut val = caps
                    .name("val")
                    .map(|m| m.as_str())
                    .unwrap_or("")
                    .to_string();
                if PLAYER_KEYS.contains(&key) {
                    matched_kind = None;
                    break;
                }
                match key {
                    "Map" => {
                        if val != st.server.map {
                            st.server.map = val.clone();
                            st.emit(
                                "map",
                                format!("切换地图 → {val}"),
                                vec![("map", json!(val))],
                            );
                        }
                    }
                    "GameState" => {
                        if let Ok(nv) = val.parse::<i64>() {
                            st.set_phase(nv, None, "");
                        }
                    }
                    "TimeLeft" => {
                        if let Ok(n) = val.parse::<i64>() {
                            if n == 4_294_967_295 {
                                st.server.time_left = None;
                                st.server.time_left_unlimited = true;
                            } else {
                                st.server.time_left = Some(n);
                                st.server.time_left_unlimited = false;
                            }
                        }
                    }
                    "NbPlayersAndIA" => {
                        st.server.players_count = val.parse::<i64>().ok();
                    }
                    "UniqueSessionId" => {
                        st.server.session_id = val.clone();
                        st.emit("boot", format!("服务器会话开始 ({val})"), vec![]);
                    }
                    "Version" => {
                        let trimmed = val.trim();
                        if !trimmed.is_empty() && trimmed != "0" {
                            st.server.version = trimmed.to_string();
                        }
                    }
                    "Password" => {
                        let plain = normalize_password_plain(&val, true);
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
                    _ => {
                        if let Some(ini_val) = st.ini_settings.get(key)
                            && (val.contains('[') || val.contains(']'))
                            && ini_val != &val
                            && val.replace(['[', ']'], "") == *ini_val
                        {
                            val = ini_val.clone();
                        }
                        st.accept_var(key, &val);
                        let old = st.server.settings.insert(key.to_string(), val.clone());
                        if let Some(old_val) = old
                            && old_val != val
                        {
                            st.emit(
                                "setting",
                                format!("设置 {key}: {old_val} → {val}"),
                                vec![("key", json!(key)), ("value", json!(val))],
                            );
                        }
                    }
                }
                matched_kind = Some("server_var");
            }
            "server_var_rejected" => {
                let key = caps.name("key").map(|m| m.as_str()).unwrap_or("");
                let val = caps.name("val").map(|m| m.as_str()).unwrap_or("");
                let reason = caps.name("reason").map(|m| m.as_str()).unwrap_or("");
                if PLAYER_KEYS.contains(&key) {
                    matched_kind = None;
                    break;
                }
                let fresh = !st.rejected.contains_key(key);
                st.reject_var(key, val, reason);
                if fresh {
                    st.emit(
                        "warning",
                        format!("设置 {key} = {val} 被拒绝（{reason}）"),
                        vec![],
                    );
                }
                matched_kind = Some("server_var_rejected");
            }
            "map_added" => {
                let code = caps.name("code").map(|m| m.as_str()).unwrap_or("");
                if !st.server.rotation.iter().any(|c| c == code) {
                    st.server.rotation.push(code.to_string());
                }
                matched_kind = Some("map_added");
            }
            "map_reading" => {
                let loaded = settings_dir.is_some_and(|d| apply_maps_ini_to_state(st, d, false));
                if !loaded {
                    st.server.rotation.clear();
                }
                st.emit("rotation", "读取服务器地图轮换表", vec![]);
                matched_kind = Some("map_reading");
            }
            "server_boot" => {
                st.server.boot_count += 1;
                st.drop_online();
                st.clear_ephemeral_pins();
                st.server.settings.clear();
                st.server.password_set = false;
                st.server.password_plain.clear();
                if let Some(dir) = settings_dir {
                    apply_settings_ini_to_state(st, dir, false);
                    apply_maps_ini_to_state(st, dir, false);
                }
                st.emit("boot", "服务器正在启动", vec![]);
                matched_kind = Some("server_boot");
            }
            "phase_line" => {
                let name = caps
                    .name("name")
                    .map(|m| m.as_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                let cur = engine_phase_alias(&name).or(st.server.game_state);
                if let Some(state_code) = cur {
                    st.set_phase(state_code, Some(&name), "phase-line");
                }
                matched_kind = Some("phase_line");
            }
            "public_addr" => {
                let ip = caps.name("ip").map(|m| m.as_str()).unwrap_or("");
                let port = caps.name("port").map(|m| m.as_str()).unwrap_or("");
                st.server.public_addr = format!("{ip}:{port}");
                matched_kind = Some("public_addr");
            }
            "obs_join" => {
                let id = caps
                    .name("id")
                    .map(|m| m.as_str())
                    .unwrap_or("")
                    .to_string();
                let ip = caps
                    .name("ip")
                    .map(|m| m.as_str())
                    .unwrap_or("")
                    .to_string();
                if !id.is_empty() {
                    if st.observers.len() >= MAX_OBSERVERS && !st.observers.contains_key(&id) {
                        st.observers.shift_remove_index(0);
                    }
                    st.observers.insert(
                        id.clone(),
                        Observer {
                            id: id.clone(),
                            ip,
                            joined_at: at,
                        },
                    );
                    st.last_roster_activity_at = now_epoch_f64();
                    st.emit(
                        "obs_join",
                        format!("观战者 {id} 进入房间"),
                        vec![("player_id", json!(id))],
                    );
                }
                matched_kind = Some("obs_join");
            }
            "obs_neterr" => {
                let id = caps
                    .name("id")
                    .map(|m| m.as_str())
                    .unwrap_or("")
                    .to_string();
                st.observers.shift_remove(&id);
                st.emit(
                    "obs_leave",
                    format!("观战者 {id} 网络断开"),
                    vec![("player_id", json!(id))],
                );
                matched_kind = Some("obs_neterr");
            }
            "launch_game" => {
                st.server.launching = true;
                st.emit("launch", "房间开始倒计时发车", vec![]);
                matched_kind = Some("launch_game");
            }
            "cancel_launch" => {
                st.server.launching = false;
                st.server.launch_cancel_count += 1;
                st.emit("launch_cancel", "房间取消发车", vec![]);
                matched_kind = Some("cancel_launch");
            }
            "db_write_timeout" => {
                st.server.db_timeout_count += 1;
                st.server.last_db_timeout_at = Some(at);
                st.emit(
                    "warning",
                    "Eugen 战绩数据库写入超时 (TWriteGameResultInDatabase)",
                    vec![("code", json!("eugen_db_timeout"))],
                );
                matched_kind = Some("db_write_timeout");
            }
            "banlist_reloaded" => {
                st.server.banlist_reloaded_at = Some(at);
                matched_kind = Some("banlist_reloaded");
            }
            "conn_anomaly" => {
                st.record_conn_anomaly(at);
                matched_kind = Some("conn_anomaly");
            }
            other => {
                matched_kind = Some(other);
            }
        }
        break;
    }

    ParseOutcome {
        kind: matched_kind,
        guard_push,
        alliance_push,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn parses_core_warno_log_lines() {
        let meta = MetaStore::load(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../meta"));
        let dir = tempfile::tempdir().unwrap();
        let audit = AuditLogger::new(dir.path().join("audit.log"));
        let mut st = RoomState::new("test-room");

        parse_line(
            &mut st,
            "Initializing Server Properties",
            None,
            &meta,
            &audit,
            None,
        );
        parse_line(
            &mut st,
            "Variable ServerName set to \"[My Room]\"",
            None,
            &meta,
            &audit,
            None,
        );
        parse_line(
            &mut st,
            "Variable Password set to \"[secret123]\"",
            None,
            &meta,
            &audit,
            None,
        );
        parse_line(
            &mut st,
            "Variable Map set to \"_3x3_Airport_10vs10_CONQ\"",
            None,
            &meta,
            &audit,
            None,
        );
        parse_line(
            &mut st,
            "Variable GameState set to \"52\"",
            None,
            &meta,
            &audit,
            None,
        );
        parse_line(
            &mut st,
            "Variable TimeLeft set to \"4294967295\"",
            None,
            &meta,
            &audit,
            None,
        );
        parse_line(
            &mut st,
            "Client added in session (EugNetId : 12345, something IP : 1.2.3.4:5555)",
            None,
            &meta,
            &audit,
            None,
        );
        parse_line(
            &mut st,
            "Setting initial player property PlayerName with value Tester (mms id 12345)",
            None,
            &meta,
            &audit,
            None,
        );
        parse_line(
            &mut st,
            "Setting initial player property PlayerAvatar with value VirtualData/SteamGamerPicture/76561198000000001 (mms id 12345)",
            None,
            &meta,
            &audit,
            None,
        );
        parse_line(
            &mut st,
            "Client 12345 variable PlayerDeckContent set to \"FhJ0xpRNYlwABiXAAB5yAAHnIABgNwKaAy9aoDL1pgSPRh5jApIDAAAgMAAKB4AAoHgABekgAF6oAAXqoACjVPWmA7AuHqAAAgVvRF6+AAYQgABkkAACB8AAIHwABgRwKWBE86YDz0sehPTWEUAAYDjzqedgAF22AAYRIABeigAGBE86I/L0QIA=\"",
            None,
            &meta,
            &audit,
            None,
        );
        // 房密绝不进事件
        assert!(st.server.password_set);
        assert_eq!(st.server.password_plain, "secret123");
        assert!(
            !st.events
                .iter()
                .any(|e| e.to_string().contains("secret123"))
        );
        assert_eq!(st.server.game_phase, "deployment");
        assert!(st.server.time_left_unlimited);
        let p = st.players.get("12345").unwrap();
        assert_eq!(p.name, "Tester");
        assert_eq!(p.steam64, "76561198000000001");
        assert_eq!(p.division, Some(422));
    }

    #[test]
    fn all_parser_static_regexes_compile_validly() {
        assert!(!RULES.is_empty());
        for r in RULES.iter() {
            assert!(r.regex.is_valid(), "规则正则编译失败: {}", r.kind);
        }
        assert!(STEAM_AVATAR_RE.is_valid());
        assert!(DECK_SETPVAR_RE.is_valid());
    }

    #[test]
    fn parses_five_new_high_value_log_signals() {
        let meta = MetaStore::load(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../meta"));
        let dir = tempfile::tempdir().unwrap();
        let audit = AuditLogger::new(dir.path().join("audit.log"));
        let mut st = RoomState::new("test-room");

        parse_line(
            &mut st,
            "Obs added in session (EugNetId : 998877, socket : 12, IP : 5.6.7.8:12345)",
            None,
            &meta,
            &audit,
            None,
        );
        assert_eq!(st.observers.len(), 1);
        assert_eq!(st.observers["998877"].ip, "5.6.7.8");

        parse_line(
            &mut st,
            "Network error with obs 998877 -> Error during reading. End of file received.",
            None,
            &meta,
            &audit,
            None,
        );
        assert!(st.observers.is_empty());

        parse_line(&mut st, "Launch game", None, &meta, &audit, None);
        assert!(st.server.launching);
        parse_line(&mut st, "Canceling launch game", None, &meta, &audit, None);
        assert!(!st.server.launching);
        assert_eq!(st.server.launch_cancel_count, 1);

        parse_line(
            &mut st,
            "TWriteGameResultInDatabase::VirtualOnOperationTimeout()",
            None,
            &meta,
            &audit,
            None,
        );
        assert_eq!(st.server.db_timeout_count, 1);
        assert!(st.server.last_db_timeout_at.is_some());

        parse_line(
            &mut st,
            "Updating clients banned list",
            None,
            &meta,
            &audit,
            None,
        );
        assert!(st.server.banlist_reloaded_at.is_some());

        for l in [
            "Pending client connection failed -> Error during reading. End of file received.",
            "Client with IP 1.2.3.4 has taken too much time to login (state : Connecting). Disconnecting.",
            "Drop packet from pending client with IP 1.2.3.4 (reason : invalid channel, channel 2)",
        ] {
            parse_line(&mut st, l, None, &meta, &audit, None);
        }
        assert_eq!(st.recent_conn_anomalies(now_epoch_f64(), 60.0), 3);
    }

    #[test]
    fn deck_pin_dual_modes_alliance_conflict_and_match_lifecycle() {
        use crate::state::{DeckPin, PinMode};
        use warno_core::deck::{DeckCard, ParsedDeck, serialize_deck};

        let dir = tempfile::tempdir().unwrap();
        let meta = MetaStore::load(dir.path().join("meta"));
        let audit = AuditLogger::new(dir.path().join("audit.log"));
        let mut st = RoomState::new("warno-server1");
        st.rcon_link = Some(Arc::new(RconClient::new(
            "127.0.0.1",
            1,
            "pw",
            std::time::Duration::from_secs(2),
            false,
        )));
        st.server.game_state = Some(0); // Lobby

        let div7_good = serialize_deck(&ParsedDeck {
            version: 3,
            modded: 0,
            division: 7,
            cards: vec![DeckCard {
                uid: 100,
                tid: 0,
                xp: 0,
            }],
            xp_w: 2,
            unit_w: 11,
            header_raw: String::new(),
            tail: "00001".to_string(),
        });
        let div7_bad = serialize_deck(&ParsedDeck {
            version: 3,
            modded: 0,
            division: 7,
            cards: vec![DeckCard {
                uid: 200,
                tid: 0,
                xp: 1,
            }],
            xp_w: 2,
            unit_w: 11,
            header_raw: String::new(),
            tail: "00001".to_string(),
        });
        let div99_other = serialize_deck(&ParsedDeck {
            version: 3,
            modded: 0,
            division: 99,
            cards: vec![DeckCard {
                uid: 300,
                tid: 0,
                xp: 0,
            }],
            xp_w: 2,
            unit_w: 11,
            header_raw: String::new(),
            tail: "00001".to_string(),
        });

        // 1) 模式 B：按师锁定（只锁第 7 师），换去 99 师放行，切回 7 师秒拦
        st.upsert_deck_pin(DeckPin {
            player_id: "1001".to_string(),
            player_name: "Test".to_string(),
            mode: PinMode::ByDivision,
            target_division: 7,
            target_coalition: Some(0),
            deck_code: div7_good.clone(),
            division_name: "7th Inf".to_string(),
            lock_alliance: None,
            scope: "room".to_string(),
            persistent: false,
            expires_at: None,
            created_at: now_epoch_f64(),
            created_by: "admin".to_string(),
            conflict_alliance: false,
            enforce_count: 0,
        });
        let out_other = parse_line(
            &mut st,
            &format!("Client 1001 variable PlayerDeckContent set to \"{div99_other}\""),
            None,
            &meta,
            &audit,
            None,
        );
        assert!(out_other.guard_push.is_none(), "按师锁定不应拦其他师");
        let out_hit = parse_line(
            &mut st,
            &format!("Client 1001 variable PlayerDeckContent set to \"{div7_bad}\""),
            None,
            &meta,
            &audit,
            None,
        );
        assert_eq!(
            out_hit.guard_push.as_ref().map(|j| j.new_code.as_str()),
            Some(div7_good.as_str())
        );

        // 2) 退房重进清空 last_pushed 但保留锁
        st.last_pushed.insert("1001".to_string(), div7_good.clone());
        parse_line(
            &mut st,
            "Disconnecting client 1001 with IP 1.2.3.4:1234 (reason : 1)",
            None,
            &meta,
            &audit,
            None,
        );
        assert!(!st.last_pushed.contains_key("1001"));
        assert_eq!(st.deck_pins.len(), 1);

        // 3) 模式 A 全锁定遇跨阵营默认暂停提示不硬推；开锁阵营则拉回
        st.upsert_deck_pin(DeckPin {
            player_id: "1001".to_string(),
            player_name: "Test".to_string(),
            mode: PinMode::AnyDivision,
            target_division: 7,
            target_coalition: Some(0),
            deck_code: div7_good.clone(),
            division_name: "7th Inf".to_string(),
            lock_alliance: None,
            scope: "room".to_string(),
            persistent: false,
            expires_at: None,
            created_at: now_epoch_f64(),
            created_by: "admin".to_string(),
            conflict_alliance: false,
            enforce_count: 0,
        });
        parse_line(
            &mut st,
            "Client 1001 variable PlayerAlliance set to \"1\"",
            None,
            &meta,
            &audit,
            None,
        );
        assert!(st.deck_pins[0].conflict_alliance);
        let out_cross = parse_line(
            &mut st,
            &format!("Client 1001 variable PlayerDeckContent set to \"{div99_other}\""),
            None,
            &meta,
            &audit,
            None,
        );
        assert!(out_cross.guard_push.is_none(), "跨阵营默认暂停强推");

        // 切回原阵营 0 自动恢复强推
        let out_back = parse_line(
            &mut st,
            "Client 1001 variable PlayerAlliance set to \"0\"",
            None,
            &meta,
            &audit,
            None,
        );
        assert!(!st.deck_pins[0].conflict_alliance);
        assert_eq!(
            out_back.guard_push.as_ref().map(|j| j.new_code.as_str()),
            Some(div7_good.as_str())
        );

        // 4) 进入对局（52/53）立刻静默零 RCON；打完结算（101）自动清除本局单次锁
        st.set_phase(53, Some("command"), "test");
        let out_ingame = parse_line(
            &mut st,
            &format!("Client 1001 variable PlayerDeckContent set to \"{div7_bad}\""),
            None,
            &meta,
            &audit,
            None,
        );
        assert!(out_ingame.guard_push.is_none(), "对局进行中绝不发改卡 RCON");
        st.set_phase(101, Some("debriefing"), "test");
        assert!(st.deck_pins.is_empty(), "本局结算后自动解除单次锁");
    }

    #[test]
    fn alliance_only_pin_independent_coexist_unlock_and_push() {
        use crate::state::{DeckPin, PinMode};

        fn pin(mode: PinMode, target_division: u32, lock_alliance: Option<i64>) -> DeckPin {
            DeckPin {
                player_id: "1001".to_string(),
                player_name: "Test".to_string(),
                mode,
                target_division,
                target_coalition: Some(0),
                deck_code: "deck".to_string(),
                division_name: "test".to_string(),
                lock_alliance,
                scope: "room".to_string(),
                persistent: false,
                expires_at: None,
                created_at: now_epoch_f64(),
                created_by: "admin".to_string(),
                conflict_alliance: false,
                enforce_count: 0,
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let meta = MetaStore::load(dir.path().join("meta"));
        let audit = AuditLogger::new(dir.path().join("audit.log"));
        let mut st = RoomState::new("warno-server1");
        st.rcon_link = Some(Arc::new(RconClient::new(
            "127.0.0.1",
            1,
            "pw",
            std::time::Duration::from_secs(2),
            false,
        )));
        st.server.game_state = Some(0);
        st.ensure_player("1001");

        // AllianceOnly 与 ByDivision 共存互不覆盖
        st.upsert_deck_pin(pin(PinMode::ByDivision, 7, None));
        st.upsert_deck_pin(pin(PinMode::AllianceOnly, 0, Some(0)));
        assert_eq!(st.deck_pins.len(), 2);
        assert!(st.deck_pins.iter().any(|p| p.mode == PinMode::ByDivision));
        assert!(
            st.deck_pins
                .iter()
                .any(|p| p.mode == PinMode::AllianceOnly && p.lock_alliance == Some(0))
        );

        // AnyDivision 替换 ByDivision，但保留 AllianceOnly
        st.upsert_deck_pin(pin(PinMode::AnyDivision, 7, None));
        assert_eq!(st.deck_pins.len(), 2);
        assert!(st.deck_pins.iter().any(|p| p.mode == PinMode::AnyDivision));
        assert!(st.deck_pins.iter().any(|p| p.mode == PinMode::AllianceOnly));
        assert!(!st.deck_pins.iter().any(|p| p.mode == PinMode::ByDivision));

        // 更新 AllianceOnly 不覆盖卡组锁
        st.upsert_deck_pin(pin(PinMode::AllianceOnly, 0, Some(1)));
        assert_eq!(st.deck_pins.len(), 2);
        assert!(st.deck_pins.iter().any(|p| p.mode == PinMode::AnyDivision));
        assert_eq!(
            st.deck_pins
                .iter()
                .find(|p| p.mode == PinMode::AllianceOnly)
                .and_then(|p| p.lock_alliance),
            Some(1)
        );

        // 独立解锁 AllianceOnly 不影响卡组锁
        let removed = st.remove_deck_pins("1001", None, Some(PinMode::AllianceOnly));
        assert_eq!(removed, 1);
        assert_eq!(st.deck_pins.len(), 1);
        assert_eq!(st.deck_pins[0].mode, PinMode::AnyDivision);

        // 残留卡组锁上的 lock_alliance 也会被独立解锁清空
        st.upsert_deck_pin(pin(PinMode::AnyDivision, 7, Some(0)));
        st.upsert_deck_pin(pin(PinMode::AllianceOnly, 0, Some(1)));
        let removed = st.remove_deck_pins("1001", None, Some(PinMode::AllianceOnly));
        assert_eq!(removed, 2);
        assert_eq!(st.deck_pins.len(), 1);
        assert_eq!(st.deck_pins[0].lock_alliance, None);

        // 切阵营触发 alliance_push，锁定 AllianceOnly 优先于其他锁
        st.upsert_deck_pin(pin(PinMode::ByDivision, 7, Some(0)));
        st.upsert_deck_pin(pin(PinMode::AllianceOnly, 0, Some(1)));
        st.players.get_mut("1001").unwrap().coalition = Some(0);
        let out = parse_line(
            &mut st,
            "Client 1001 variable PlayerAlliance set to \"0\"",
            None,
            &meta,
            &audit,
            None,
        );
        let job = out.alliance_push.expect("切阵营应触发 alliance_push");
        assert_eq!(job.target_alliance, 1);
    }

    #[test]
    fn independent_lock_on_opposite_alliance_blocks_any_division_push() {
        use crate::state::{DeckPin, PinMode};

        let mut st = RoomState::new("warno-server1");
        st.server.game_state = Some(0);
        st.ensure_player("1001");
        if let Some(p) = st.players.get_mut("1001") {
            p.division = Some(7);
            p.coalition = Some(1);
        }
        st.upsert_deck_pin(DeckPin {
            player_id: "1001".to_string(),
            player_name: "Test".to_string(),
            mode: PinMode::AllianceOnly,
            target_division: 0,
            target_coalition: Some(1),
            deck_code: String::new(),
            division_name: "仅锁华约".to_string(),
            lock_alliance: Some(1),
            scope: "room".to_string(),
            persistent: false,
            expires_at: None,
            created_at: now_epoch_f64(),
            created_by: "admin".to_string(),
            conflict_alliance: false,
            enforce_count: 0,
        });
        st.upsert_deck_pin(DeckPin {
            player_id: "1001".to_string(),
            player_name: "Test".to_string(),
            mode: PinMode::AnyDivision,
            target_division: 7,
            target_coalition: Some(0),
            deck_code: "nato-deck".to_string(),
            division_name: "7th Armored".to_string(),
            lock_alliance: None,
            scope: "room".to_string(),
            persistent: false,
            expires_at: None,
            created_at: now_epoch_f64(),
            created_by: "admin".to_string(),
            conflict_alliance: false,
            enforce_count: 0,
        });

        let decision = maybe_enforce_deck_pin(&mut st, "1001", "other-deck");
        assert!(matches!(decision, PinDecision::ConflictAlliance));
        let any_pin = st.deck_pins.iter().find(|p| p.mode == PinMode::AnyDivision);
        assert!(any_pin.is_some(), "AnyDivision pin 应保留");
        if let Some(any_pin) = any_pin {
            assert!(any_pin.conflict_alliance);
            assert_eq!(any_pin.deck_code, "nato-deck");
            assert_eq!(any_pin.enforce_count, 0);
        }
        assert!(st.last_pushed.is_empty());
    }
}
