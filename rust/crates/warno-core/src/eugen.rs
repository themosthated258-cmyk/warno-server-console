//! Eugen / WARNO 服务端硬校验规则、RCON 白名单与安全指令构造器。

use indexmap::IndexMap;
use regex::Regex;
use std::collections::HashSet;
use std::sync::LazyLock;

use crate::deck;
use crate::{CoreError, CoreResult};

/// BUG-015：WARNO 封禁到期时间戳有符号 int32 上限（2038-01-19）。
pub const MAX_BAN_TS: i64 = 2_147_483_647;

/// RCON 指令最大字符数（`setpvar` 大卡组码允许到 2048，其余 400）。
pub const MAX_RCON_LEN: usize = 2048;

/// 已知 WARNO 服务端变量集合（43 项；仅用于提示未知键，不拦截自定义键）。
pub const KNOWN_SERVER_VARS: &[&str] = &[
    "ServerName",
    "Password",
    "NbMaxPlayer",
    "NbMinPlayer",
    "MaxTeamSize",
    "DeltaMaxTeamSize",
    "GameType",
    "CombatRule",
    "InitMoney",
    "IncomeRate",
    "Upkeep",
    "TimeLimit",
    "ScoreLimit",
    "WarmupCountdown",
    "LoadingTimeMax",
    "DeploiementTimeMax",
    "DebriefingTimeMax",
    "AllowObservers",
    "ObserverDelay",
    "MapRotationType",
    "InverseSpawnPoints",
    "Map",
    "AutoFillAI",
    "NbIA",
    "CoopVsAI",
    "DeltaTimeCheckAutoFillAI",
    "Private",
    "NeedPassword",
    "Seed",
    "WithHost",
    "TickRate",
    "ModList",
    "ModTagList",
    "ServerTag",
    "IsNetworkMode",
    "EnvironmentSettings",
    "GameMode",
    "DeploymentMode",
    "MapSelection",
    "MustRandomizeStartingPoints",
    "DivisionTagFilter",
    "PlayerMinLevel",
    "PlayerMaxLevel",
];

/// 允许随永久配置保存同步下发 RCON `setsvar` 的 20 个安全键。
pub const SAFE_RCON_VARIABLE_KEYS: &[&str] = &[
    "ServerName",
    "NbMaxPlayer",
    "NbMinPlayer",
    "GameType",
    "CombatRule",
    "InitMoney",
    "IncomeRate",
    "Upkeep",
    "TimeLimit",
    "ScoreLimit",
    "WarmupCountdown",
    "LoadingTimeMax",
    "DeploiementTimeMax",
    "DebriefingTimeMax",
    "AllowObservers",
    "ObserverDelay",
    "MapRotationType",
    "InverseSpawnPoints",
    "MustRandomizeStartingPoints",
    "Password",
];

/// 网页端 / 控制台允许的 6 条核心 RCON 命令头（小写）。
pub const ALLOWED_RCON_HEADS: &[&str] = &[
    "display_all_clients",
    "kick",
    "ban",
    "unban",
    "setsvar",
    "setpvar",
];

/// 只读 RCON 命令头（无需 `--allow-write`）。
pub const READONLY_RCON_HEADS: &[&str] = &["display_all_clients"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EugenHardLimit {
    pub key: &'static str,
    pub min: i64,
    pub max: Option<i64>,
    pub range_desc: &'static str,
}

/// Eugen 服务端二进制 5 条硬下限 / 硬范围。
pub const EUGEN_HARD_LIMITS: &[EugenHardLimit] = &[
    EugenHardLimit {
        key: "LoadingTimeMax",
        min: 60,
        max: None,
        range_desc: ">= 60",
    },
    EugenHardLimit {
        key: "WarmupCountdown",
        min: 10,
        max: None,
        range_desc: ">= 10",
    },
    EugenHardLimit {
        key: "DeploiementTimeMax",
        min: 10,
        max: None,
        range_desc: ">= 10",
    },
    EugenHardLimit {
        key: "IncomeRate",
        min: 0,
        max: Some(5),
        range_desc: "在 0..5 之间（含 0 和 5）",
    },
    EugenHardLimit {
        key: "DeltaTimeCheckAutoFillAI",
        min: 10,
        max: None,
        range_desc: ">= 10",
    },
];

static STRICT_INT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[+-]?\d+$").expect("valid int regex"));
static VALID_SVAR_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z][A-Za-z0-9_]{1,40}$").expect("valid svar regex"));
static VALID_PID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[0-9]{1,20}$").expect("valid pid regex"));
static VALID_POLICY_MAP_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_.-]{3,120}$").expect("valid policy map regex"));
static VALID_DECK_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9+/=]{8,4096}$").expect("valid deck regex"));

pub fn is_known_server_var(key: &str) -> bool {
    static SET: LazyLock<HashSet<&'static str>> =
        LazyLock::new(|| KNOWN_SERVER_VARS.iter().copied().collect());
    SET.contains(key)
}

pub fn is_safe_rcon_variable_key(key: &str) -> bool {
    static SET: LazyLock<HashSet<&'static str>> =
        LazyLock::new(|| SAFE_RCON_VARIABLE_KEYS.iter().copied().collect());
    SET.contains(key)
}

pub fn eugen_hard_limit(key: &str) -> Option<&'static EugenHardLimit> {
    EUGEN_HARD_LIMITS.iter().find(|l| l.key == key)
}

pub fn eugen_hard_limit_text(key: &str) -> &'static str {
    eugen_hard_limit(key).map_or("", |l| l.range_desc)
}

/// 校验 Eugen 5 条硬下限：合法或非受控键返回 `None`，非法返回中文错误描述。
pub fn check_eugen_hard_limit(key: &str, raw: &str) -> Option<String> {
    let limit = eugen_hard_limit(key)?;
    let s = raw.trim();
    if !STRICT_INT_RE.is_match(s) {
        return Some(format!(
            "{key} = {s} 不合法：必须是整数且允许范围 {}",
            limit.range_desc
        ));
    }
    let val = match s.parse::<i64>() {
        Ok(v) => v,
        Err(_) => {
            return Some(format!(
                "{key} = {s} 不合法：必须是整数且允许范围 {}",
                limit.range_desc
            ));
        }
    };
    if val < limit.min || limit.max.is_some_and(|hi| val > hi) {
        return Some(format!(
            "{key} = {val} 不合法：必须是整数且允许范围 {}",
            limit.range_desc
        ));
    }
    None
}

/// 检测 `variables.ini` 中的非阻塞配置冲突与风险。
pub fn check_variable_conflicts(kv: &IndexMap<String, String>) -> Vec<String> {
    let mut warnings = Vec::new();
    if kv.get("MapRotationType").is_some_and(|v| v.trim() == "0") {
        let mv = kv.get("Map").map(|v| v.trim()).unwrap_or("");
        if mv.is_empty() || mv == "\"\"" {
            warnings.push(
                "MapRotationType=0（关闭轮换）但未设置 Map，重启后房间初始地图可能为空".to_string(),
            );
        }
    }
    if kv
        .get("InverseSpawnPoints")
        .is_some_and(|v| v.trim() == "1")
        && kv
            .get("MustRandomizeStartingPoints")
            .is_some_and(|v| v.trim() == "1")
    {
        warnings.push(
            "InverseSpawnPoints = 1 与 MustRandomizeStartingPoints = 1 同时设置：\
             InverseSpawnPoints = 1 会跳过每局随机出生点，建议设 InverseSpawnPoints = 0"
                .to_string(),
        );
    }
    warnings
}

/// 校验 RCON 指令是否合法、无注入且在白名单内。
pub fn validate_rcon_command(cmd: &str, allow_deck_push: bool) -> CoreResult<String> {
    let clean = cmd.trim();
    if clean.is_empty() {
        return Err(CoreError::Validation("命令不能为空".to_string()));
    }
    if clean.contains('\n') || clean.contains('\r') || clean.contains('\0') {
        return Err(CoreError::Validation(
            "命令不能包含换行或空字符".to_string(),
        ));
    }
    let head = clean.split(' ').next().unwrap_or("").to_ascii_lowercase();
    if !ALLOWED_RCON_HEADS.contains(&head.as_str()) {
        return Err(CoreError::Validation(format!(
            "命令不在允许白名单内: {head}"
        )));
    }
    let limit = if allow_deck_push && head == "setpvar" {
        MAX_RCON_LEN
    } else {
        400
    };
    if clean.chars().count() > limit {
        return Err(CoreError::Validation(format!(
            "命令过长（上限 {limit} 字符）"
        )));
    }
    Ok(clean.to_string())
}

fn validate_pid(player_id: &str) -> CoreResult<&str> {
    let pid = player_id.trim();
    if !VALID_PID_RE.is_match(pid) {
        return Err(CoreError::Validation(format!(
            "玩家 ID 不合法: {player_id:?}"
        )));
    }
    Ok(pid)
}

pub fn build_kick_cmd(player_id: &str) -> CoreResult<String> {
    let pid = validate_pid(player_id)?;
    Ok(format!("kick {pid}"))
}

/// 构造 `ban <pid> <hours>` 指令，自动钳制到期时间 <= int32 上限（BUG-015）。
pub fn build_ban_cmd(player_id: &str, hours: f64, now_epoch: i64) -> CoreResult<String> {
    let pid = validate_pid(player_id)?;
    if !hours.is_finite() || hours <= 0.0 || hours > 1_000_000.0 {
        return Err(CoreError::Validation(
            "封禁时长超出范围 (0, 1000000]".to_string(),
        ));
    }
    let max_hours = ((MAX_BAN_TS - now_epoch) / 3600).max(1);
    let rounded = hours.round_ties_even() as i64;
    let h_int = rounded.max(1).min(max_hours);
    Ok(format!("ban {pid} {h_int}"))
}

pub fn build_unban_cmd(player_id: &str) -> CoreResult<String> {
    let pid = validate_pid(player_id)?;
    Ok(format!("unban {pid}"))
}

pub fn build_switch_side_cmd(player_id: &str, alliance: i32) -> CoreResult<String> {
    let pid = validate_pid(player_id)?;
    if alliance != 0 && alliance != 1 {
        return Err(CoreError::Validation(
            "阵营值只能是 0（蓝方）或 1（红方）".to_string(),
        ));
    }
    Ok(format!("setpvar {pid} PlayerAlliance {alliance}"))
}

pub fn build_rename_cmd(player_id: &str, new_name: &str) -> CoreResult<String> {
    let pid = validate_pid(player_id)?;
    let name = new_name.trim();
    let len = name.chars().count();
    if len == 0 || len > 40 || name.chars().any(|c| (c as u32) < 32) {
        return Err(CoreError::Validation(
            "新名字不合法（1-40 字符，不能包含控制字符或换行）".to_string(),
        ));
    }
    let wrapped = name.len() >= 2 && name.starts_with('[') && name.ends_with(']');
    let inner = if wrapped {
        &name[1..name.len() - 1]
    } else {
        name
    };
    if inner.trim().is_empty() {
        return Err(CoreError::Validation("新名字不能为空".to_string()));
    }
    if inner.contains('[') || inner.contains(']') {
        return Err(CoreError::Validation(
            "新名字不能包含方括号 [ 或 ]（会触发 RCON 语法截断）".to_string(),
        ));
    }
    if name.contains(' ') && !wrapped {
        Ok(format!("setpvar {pid} PlayerName [{name}]"))
    } else {
        Ok(format!("setpvar {pid} PlayerName {name}"))
    }
}

pub fn build_set_deck_cmd(player_id: &str, deck_code: &str) -> CoreResult<String> {
    let pid = validate_pid(player_id)?;
    let code = deck_code.trim();
    if !VALID_DECK_RE.is_match(code) {
        return Err(CoreError::Validation("卡组代码格式不合法".to_string()));
    }
    deck::parse_deck(code)?;
    Ok(format!("setpvar {pid} PlayerDeckContent {code}"))
}

pub fn build_setsvar_cmd(key: &str, value: Option<&str>) -> CoreResult<String> {
    let k = key.trim();
    if !VALID_SVAR_RE.is_match(k) {
        return Err(CoreError::Validation(format!(
            "服务器变量名不合法: {key:?}"
        )));
    }
    let v = value.unwrap_or("").trim();
    if v.chars().any(|c| (c as u32) < 32) {
        return Err(CoreError::Validation(
            "变量值不能包含换行或控制字符".to_string(),
        ));
    }
    if v.chars().count() > 350 {
        return Err(CoreError::Validation(
            "变量值过长（上限 350 字符）".to_string(),
        ));
    }
    if v.is_empty() {
        return Ok(format!("setsvar {k}"));
    }
    let wrapped = v.len() >= 2 && v.starts_with('[') && v.ends_with(']');
    let inner = if wrapped { &v[1..v.len() - 1] } else { v };
    if inner.trim().is_empty() {
        return Ok(format!("setsvar {k}"));
    }
    if inner.contains('[') || inner.contains(']') {
        return Err(CoreError::Validation(
            "变量值不能包含方括号 [ 或 ]（会触发 RCON 语法截断）".to_string(),
        ));
    }
    if v.contains(' ') && !wrapped {
        Ok(format!("setsvar {k} [{v}]"))
    } else {
        Ok(format!("setsvar {k} {v}"))
    }
}

pub fn build_change_map_cmd(map_code: &str) -> CoreResult<String> {
    let code = map_code.trim();
    if !VALID_POLICY_MAP_RE.is_match(code) {
        return Err(CoreError::Validation(format!(
            "地图代号不合法: {map_code:?}"
        )));
    }
    Ok(format!("setsvar Map {code}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hard_limits_enforce_eugen_bounds() {
        assert!(check_eugen_hard_limit("LoadingTimeMax", "60").is_none());
        assert!(check_eugen_hard_limit("LoadingTimeMax", "59").is_some());
        assert!(check_eugen_hard_limit("WarmupCountdown", "10").is_none());
        assert!(check_eugen_hard_limit("WarmupCountdown", "9").is_some());
        assert!(check_eugen_hard_limit("DeploiementTimeMax", "10").is_none());
        assert!(check_eugen_hard_limit("DeploiementTimeMax", "0").is_some());
        assert!(check_eugen_hard_limit("IncomeRate", "0").is_none());
        assert!(check_eugen_hard_limit("IncomeRate", "5").is_none());
        assert!(check_eugen_hard_limit("IncomeRate", "6").is_some());
        assert!(check_eugen_hard_limit("IncomeRate", "1.5").is_some());
        assert!(check_eugen_hard_limit("DeltaTimeCheckAutoFillAI", "10").is_none());
        assert!(check_eugen_hard_limit("DeltaTimeCheckAutoFillAI", "5").is_some());
        assert!(check_eugen_hard_limit("ServerName", "anything").is_none());
    }

    #[test]
    fn conflict_warnings_detect_spawn_and_rotation() {
        let mut kv = IndexMap::new();
        kv.insert("MapRotationType".into(), "0".into());
        kv.insert("InverseSpawnPoints".into(), "1".into());
        kv.insert("MustRandomizeStartingPoints".into(), "1".into());
        let warnings = check_variable_conflicts(&kv);
        assert_eq!(warnings.len(), 2);

        kv.insert("Map".into(), "_3x3_Airport_10vs10_CONQ".into());
        kv.insert("InverseSpawnPoints".into(), "0".into());
        assert!(check_variable_conflicts(&kv).is_empty());
    }

    #[test]
    fn rcon_policy_and_builders() {
        assert_eq!(
            validate_rcon_command("  display_all_clients ", true).unwrap(),
            "display_all_clients"
        );
        assert!(validate_rcon_command("launch_game", true).is_err());
        assert!(validate_rcon_command("kick 1\nban 2 1", true).is_err());
        assert_eq!(build_kick_cmd("12345").unwrap(), "kick 12345");
        assert_eq!(
            build_ban_cmd("12345", 999_999.0, 1_760_000_000).unwrap(),
            format!("ban 12345 {}", (MAX_BAN_TS - 1_760_000_000) / 3600)
        );
        assert_eq!(
            build_rename_cmd("123", "Hello World").unwrap(),
            "setpvar 123 PlayerName [Hello World]"
        );
        assert!(build_rename_cmd("123", "Bad[Name]").is_err());
        assert_eq!(
            build_setsvar_cmd("ServerName", Some("My Room = 10v10")).unwrap(),
            "setsvar ServerName [My Room = 10v10]"
        );
        assert_eq!(
            build_setsvar_cmd("Password", Some("")).unwrap(),
            "setsvar Password"
        );
        assert!(build_setsvar_cmd("ServerName", Some("Bad[Tag]")).is_err());
    }
}
