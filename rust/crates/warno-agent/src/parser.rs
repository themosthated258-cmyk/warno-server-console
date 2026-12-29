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
    MAX_RCON_LOG, Observer, PRUNE_EVERY, Player, RawLogLine, RconLogEntry, RoomState,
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

/// 卡组保安判定：回扫/关闭/回声一律不推；非可玩师/modded/元表缺失先于 `noop` 返回 `skip_strat`。
pub fn maybe_guard(
    st: &mut RoomState,
    pid: &str,
    code: &str,
    div_meta: &HashMap<u32, DivisionMeta>,
    unit_names: &HashMap<u32, String>,
) -> (&'static str, Option<String>) {
    if st.suppress_events || st.historical {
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

/// 锁外待执行的 RCON 保安回推任务。
pub struct GuardPushJob {
    pub rcon_link: Arc<RconClient>,
    pub room: String,
    pub pid: String,
    pub orig_code: String,
    pub new_code: String,
    pub banned: Vec<BannedUnit>,
}

pub struct ParseOutcome {
    #[allow(dead_code)]
    pub kind: Option<&'static str>,
    pub guard_push: Option<GuardPushJob>,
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

    for rule in RULES.iter() {
        let Some(caps) = rule.regex.captures(line) else {
            continue;
        };
        match rule.kind {
            "player_join" => {
                let id = caps.name("id").map(|m| m.as_str()).unwrap_or("");
                let ip = caps.name("ip").map(|m| m.as_str()).unwrap_or("");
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
                        let p = st.ensure_player(&id);
                        p.last_seen = now_epoch_f64();
                        if val == "0" || val == "1" {
                            let coal_val = val.parse::<i64>().unwrap_or(0);
                            if at >= p.deck_at {
                                p.coalition = Some(coal_val);
                            }
                            p.alliance_at = p.alliance_at.max(at);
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
                            let (act, nc) = maybe_guard(st, &id, &val, &div_meta, &unit_names);
                            if act == "push"
                                && let (Some(link), Some(new_code)) = (st.rcon_link.clone(), nc)
                            {
                                guard_push = Some(GuardPushJob {
                                    rcon_link: link,
                                    room: st.container.clone(),
                                    pid: id,
                                    orig_code: val,
                                    new_code,
                                    banned: st.guard.banned.clone(),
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
                        // rcon_cmd 是回推本体，绝不触发 maybe_guard 防回声死循环
                        if rule.kind == "client_req" {
                            let (act, nc) =
                                maybe_guard(st, &d_pid, &d_code, &div_meta, &unit_names);
                            if act == "push"
                                && let (Some(link), Some(new_code)) = (st.rcon_link.clone(), nc)
                            {
                                guard_push = Some(GuardPushJob {
                                    rcon_link: link,
                                    room: st.container.clone(),
                                    pid: d_pid,
                                    orig_code: d_code,
                                    new_code,
                                    banned: st.guard.banned.clone(),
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
                let cur = match st.server.game_state {
                    Some(gs) if warno_core_phase_known(gs) => Some(gs),
                    _ => engine_phase_alias(&name).or(st.server.game_state),
                };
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
    }
}

const fn warno_core_phase_known(gs: i64) -> bool {
    matches!(gs, 0 | 51 | 52 | 53 | 101)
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
}
