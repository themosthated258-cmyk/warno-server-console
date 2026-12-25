//! 配置文件安全读写模块：`variables.ini`、`maps.txt`/`maps.ini`、`banned_clients.ini`、`admins.ini`、原子写盘与滚动备份。

use chrono::Local;
use indexmap::IndexMap;
use regex::Regex;
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::sync::LazyLock;

use crate::eugen::{
    MAX_BAN_TS, check_eugen_hard_limit, check_variable_conflicts, is_known_server_var,
};
use crate::{CoreError, CoreResult};

pub static VALID_ROOM_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9_.-]{0,63}$").expect("valid room regex"));
pub static VALID_MAP_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^_[A-Za-z0-9_]{3,80}$").expect("valid map regex"));
pub static VALID_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[0-9]{1,12}$").expect("valid id regex"));
pub static VALID_RIGHTS_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[spkbu]{1,5}$").expect("valid rights regex"));
pub static VALID_VARIABLE_KEY_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z][A-Za-z0-9_]{0,63}$").expect("valid var key regex"));

/// 剥离 UTF-8 BOM（`\u{feff}`）。
pub fn strip_bom(text: &str) -> &str {
    text.strip_prefix('\u{feff}').unwrap_or(text)
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

// ============================================================
//  variables.ini
// ============================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VariableEntry {
    pub key: String,
    pub value: String,
    pub quoted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedVariables {
    pub entries: Vec<(String, String)>,
    pub rendered: String,
    pub auto_quoted_keys: Vec<String>,
    pub unknown_keys: Vec<String>,
    pub warnings: Vec<String>,
}

/// 去掉 `variables.ini` 值外层一对双引号，并把 `\"` 还原为 `"`。
pub fn unquote_variable_value(raw: &str) -> (String, bool) {
    let s = raw.trim();
    if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') {
        return (s[1..s.len() - 1].replace("\\\"", "\""), true);
    }
    (s.to_string(), false)
}

/// 序列化 `variables.ini` 值：含 `=` / 首尾空格 / `"` 自动加双引号并转义。
pub fn serialize_variable_value(raw: &str) -> (String, bool) {
    if raw.len() >= 2 && raw.starts_with('"') && raw.ends_with('"') {
        return (raw.to_string(), false);
    }
    if raw.contains('=') || raw != raw.trim() || raw.contains('"') {
        return (format!("\"{}\"", raw.replace('"', "\\\"")), true);
    }
    (raw.to_string(), false)
}

/// 按原顺序解析 `variables.ini` 文本，返回 `(entries, warnings)`。
pub fn parse_variables_entries(text: &str) -> (Vec<VariableEntry>, Vec<String>) {
    let mut entries: Vec<VariableEntry> = Vec::new();
    let mut index: IndexMap<String, usize> = IndexMap::new();
    let mut warnings = Vec::new();

    for line in strip_bom(text).lines() {
        let s = line.trim();
        if s.is_empty() || s.starts_with('#') || s.starts_with(';') {
            continue;
        }
        let Some((raw_k, raw_v)) = s.split_once('=') else {
            continue;
        };
        let k = raw_k.trim();
        if k.is_empty() {
            continue;
        }
        if !VALID_VARIABLE_KEY_RE.is_match(k) {
            let preview: String = k.chars().take(64).collect();
            warnings.push(format!("忽略非法变量名行: {preview}"));
            continue;
        }
        let (value, quoted) = unquote_variable_value(raw_v);
        if let Some(&idx) = index.get(k) {
            entries[idx] = VariableEntry {
                key: k.to_string(),
                value,
                quoted,
            };
            warnings.push(format!("variables.ini 存在重复键 {k}，已采用最后一条的值"));
        } else {
            index.insert(k.to_string(), entries.len());
            entries.push(VariableEntry {
                key: k.to_string(),
                value,
                quoted,
            });
        }
    }
    (entries, warnings)
}

/// 渲染 `variables.ini` 文本，返回 `(text, auto_quoted_keys)`。
pub fn render_variables_ini(entries: &[(String, String)]) -> (String, Vec<String>) {
    let mut lines = Vec::with_capacity(entries.len());
    let mut auto_quoted = Vec::new();
    for (k, v) in entries {
        let (rendered, quoted) = serialize_variable_value(v);
        if quoted {
            auto_quoted.push(k.clone());
        }
        lines.push(format!("{k} = {rendered}"));
    }
    let text = if lines.is_empty() {
        String::new()
    } else {
        format!("{}\n", lines.join("\n"))
    };
    (text, auto_quoted)
}

/// 严格校验永久参数条目（含 Eugen 5 条硬下限、ServerName 禁方括号、冲突告警）。
pub fn validate_variable_entries(entries: &[(String, String)]) -> CoreResult<ValidatedVariables> {
    if entries.is_empty() {
        return Err(CoreError::Validation("entries 必须是非空数组".to_string()));
    }
    if entries.len() > 200 {
        return Err(CoreError::Validation("entries 最多 200 项".to_string()));
    }
    let mut clean = Vec::with_capacity(entries.len());
    let mut seen = HashSet::new();
    let mut unknown_keys = Vec::new();
    let mut kv = IndexMap::new();

    for (k, v) in entries {
        if !VALID_VARIABLE_KEY_RE.is_match(k) {
            return Err(CoreError::Validation(format!("变量名不合法: {k:?}")));
        }
        if !seen.insert(k.as_str()) {
            return Err(CoreError::Validation(format!(
                "同一请求中出现重复变量名: {k}"
            )));
        }
        if v.contains('\r') || v.contains('\n') || v.contains('\0') {
            return Err(CoreError::Validation(format!(
                "变量值不能包含换行或空字符: {k}"
            )));
        }
        if k == "ServerName" && (v.contains('[') || v.contains(']')) {
            return Err(CoreError::Validation(
                "ServerName 不能包含方括号 [ 或 ]".to_string(),
            ));
        }
        if let Some(err) = check_eugen_hard_limit(k, v) {
            return Err(CoreError::Validation(err));
        }
        if !is_known_server_var(k) && !unknown_keys.contains(k) {
            unknown_keys.push(k.clone());
        }
        kv.insert(k.clone(), v.clone());
        clean.push((k.clone(), v.clone()));
    }

    let (rendered, auto_quoted_keys) = render_variables_ini(&clean);
    let warnings = check_variable_conflicts(&kv);
    Ok(ValidatedVariables {
        entries: clean,
        rendered,
        auto_quoted_keys,
        unknown_keys,
        warnings,
    })
}

// ============================================================
//  maps.txt / maps.ini
// ============================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MapFileFormat {
    Bare,
    Kv,
}

/// 解析地图池文本，自动识别 `maps.txt`（裸代号）与 `maps.ini`（`map = CODE`）。
pub fn parse_maps_text(text: &str) -> (Vec<String>, MapFileFormat) {
    let mut codes = Vec::new();
    let mut kv_cnt = 0usize;
    let mut bare_cnt = 0usize;

    for line in strip_bom(text).lines() {
        let s = line.trim();
        if s.is_empty() || s.starts_with('#') || s.starts_with(';') {
            continue;
        }
        if let Some((k, v)) = s.split_once('=') {
            if k.trim().eq_ignore_ascii_case("map") {
                let code = v.trim();
                if !code.is_empty() {
                    kv_cnt += 1;
                    if !codes.iter().any(|c| c == code) {
                        codes.push(code.to_string());
                    }
                }
            }
        } else if VALID_MAP_RE.is_match(s) {
            bare_cnt += 1;
            if !codes.iter().any(|c| c == s) {
                codes.push(s.to_string());
            }
        }
    }

    let fmt = if kv_cnt > 0 && bare_cnt == 0 {
        MapFileFormat::Kv
    } else {
        MapFileFormat::Bare
    };
    (codes, fmt)
}

pub fn clean_map_codes(codes: &[String]) -> CoreResult<Vec<String>> {
    if codes.is_empty() {
        return Err(CoreError::Validation("地图列表不能为空".to_string()));
    }
    let mut out = Vec::new();
    let mut bad = Vec::new();
    for raw in codes {
        let code = raw.trim();
        if !VALID_MAP_RE.is_match(code) {
            bad.push(code.to_string());
            continue;
        }
        if !out.iter().any(|c| c == code) {
            out.push(code.to_string());
        }
    }
    if !bad.is_empty() {
        let sample: Vec<String> = bad.into_iter().take(3).collect();
        return Err(CoreError::Validation(format!("地图代号不合法: {sample:?}")));
    }
    if out.is_empty() {
        return Err(CoreError::Validation("地图列表不能为空".to_string()));
    }
    Ok(out)
}

pub fn render_maps_text(codes: &[String], fmt: MapFileFormat) -> String {
    let mut out = String::new();
    for code in codes {
        match fmt {
            MapFileFormat::Kv => {
                out.push_str("map = ");
                out.push_str(code);
                out.push('\n');
            }
            MapFileFormat::Bare => {
                out.push_str(code);
                out.push('\n');
            }
        }
    }
    out
}

// ============================================================
//  banned_clients.ini（BUG-015：绝不写注释，时间戳 <= 2147483647）
// ============================================================

pub const fn clamp_ban_ts(ts: i64) -> i64 {
    if ts > MAX_BAN_TS { MAX_BAN_TS } else { ts }
}

/// 解析 `banned_clients.ini`，返回 `(有序 bans 字典, 读到的注释行列表)`。
/// 写回时注释行**必须丢弃**，否则 WARNO 服务端启动直接 Fatal error。
pub fn parse_ban_file(text: &str) -> (IndexMap<String, String>, Vec<String>) {
    let mut bans = IndexMap::new();
    let mut comments = Vec::new();

    for line in strip_bom(text).lines() {
        let s = line.trim();
        if s.is_empty() {
            continue;
        }
        if s.starts_with('#') || s.starts_with(';') {
            comments.push(line.to_string());
            continue;
        }
        if s.starts_with('[') && s.ends_with(']') {
            continue;
        }
        if let Some((k, v)) = s.split_once('=') {
            let k = k.trim();
            let v = v.trim();
            if !k.is_empty() {
                bans.insert(k.to_string(), v.to_string());
            }
        }
    }
    (bans, comments)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanedBans {
    pub bans: IndexMap<String, String>,
    pub expired_pruned: usize,
    pub clamped_overflow: usize,
}

/// 清洗封禁字典：剥离非法 ID / 已过期项，并钳制 int32 溢出时间戳。
pub fn clean_ban_entries(bans: &IndexMap<String, String>, now_epoch: i64) -> CleanedBans {
    let mut cleaned = IndexMap::new();
    let mut expired_pruned = 0usize;
    let mut clamped_overflow = 0usize;

    for (k, v) in bans {
        let pid = k.trim();
        if pid.is_empty() || !VALID_ID_RE.is_match(pid) {
            continue;
        }
        let Ok(ts_f) = v.trim().parse::<f64>() else {
            continue;
        };
        if !ts_f.is_finite() {
            continue;
        }
        let mut ts = ts_f as i64;
        if ts <= now_epoch {
            expired_pruned += 1;
            continue;
        }
        if ts > MAX_BAN_TS {
            ts = MAX_BAN_TS;
            clamped_overflow += 1;
        }
        cleaned.insert(pid.to_string(), ts.to_string());
    }
    CleanedBans {
        bans: cleaned,
        expired_pruned,
        clamped_overflow,
    }
}

/// 渲染 `banned_clients.ini`：保留 UTF-8 BOM + `[bans]` + `\tID = ts`，绝不含任何注释。
pub fn render_ban_file(bans: &IndexMap<String, String>) -> String {
    let mut lines = Vec::with_capacity(bans.len() + 1);
    lines.push("[bans]".to_string());
    for (k, v) in bans {
        lines.push(format!("\t{k} = {v}"));
    }
    format!("\u{feff}{}\n", lines.join("\n"))
}

// ============================================================
//  admins.ini
// ============================================================

pub fn render_admins_file(entries: &IndexMap<String, String>) -> CoreResult<String> {
    let mut keys: Vec<&String> = entries.keys().collect();
    keys.sort_by_key(|k| (k.len(), k.as_str()));

    let mut lines = vec![
        "# WARNO 管理员权限说明".to_string(),
        "# s = 更改服务器变量 | p = 更改玩家变量 | b = 封禁".to_string(),
        "# k = 踢出 | u = 解封".to_string(),
        "# 格式：玩家ID = 权限字母组合".to_string(),
    ];
    for pid in keys {
        let rights = entries[pid].trim();
        if !VALID_ID_RE.is_match(pid) {
            return Err(CoreError::Validation(format!("玩家 ID 不合法: {pid}")));
        }
        if !VALID_RIGHTS_RE.is_match(rights) {
            return Err(CoreError::Validation(format!(
                "权限字母不合法: {rights}（只能是 s p k b u 的组合）"
            )));
        }
        lines.push(format!("{pid} ={rights}"));
    }
    Ok(format!("{}\n", lines.join("\n")))
}

// ============================================================
//  原子写盘与滚动 10 份时间戳备份
// ============================================================

/// 滚动保留某文件最近 `keep_max` 份 `.bak-YYYYMMDD-HHMMSS` 备份。
pub fn cleanup_file_backups(path: &Path, keep_max: usize) {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let Some(base) = path.file_name().and_then(|s| s.to_str()) else {
        return;
    };
    let prefix = format!("{base}.bak-");
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    let mut names: Vec<String> = rd
        .filter_map(|e| e.ok())
        .filter(|e| e.path().is_file())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.starts_with(&prefix))
        .collect();
    names.sort();
    let remove_count = names.len().saturating_sub(keep_max);
    for old in names.into_iter().take(remove_count) {
        let _ = fs::remove_file(dir.join(old));
    }
}

/// 覆写前创建 `.bak-YYYYMMDD-HHMMSS` 时间戳备份并滚动保留 `keep_max` 份。
pub fn backup_timestamp_rolling(path: &Path, keep_max: usize) -> CoreResult<String> {
    if !path.exists() {
        return Ok(String::new());
    }
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let base = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| CoreError::Validation("无效文件路径".to_string()))?;
    let ts = Local::now().format("%Y%m%d-%H%M%S").to_string();
    let mut bak_name = format!("{base}.bak-{ts}");
    let mut bak_path = dir.join(&bak_name);
    let mut n = 1usize;
    while bak_path.exists() {
        bak_name = format!("{base}.bak-{ts}-{n}");
        bak_path = dir.join(&bak_name);
        n += 1;
    }
    fs::copy(path, &bak_path)?;
    cleanup_file_backups(path, keep_max);
    Ok(bak_name)
}

/// 原子写盘：先备份 `.bak`，再写 `.tmp.<pid>.<tid>` 并 `rename` 替换（异常清理临时文件）。
pub fn write_text_atomic(path: &Path, text: &str) -> CoreResult<()> {
    let pid = std::process::id();
    let tid = format!("{:?}", std::thread::current().id())
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>();
    let tmp = path.with_file_name(format!(
        "{}.tmp.{pid}.{tid}",
        path.file_name().and_then(|s| s.to_str()).unwrap_or("file")
    ));

    if path.exists() {
        let old = fs::read(path)?;
        let bak = path.with_file_name(format!(
            "{}.bak",
            path.file_name().and_then(|s| s.to_str()).unwrap_or("file")
        ));
        fs::write(bak, old)?;
    }
    if let Err(e) = fs::write(&tmp, text.as_bytes()) {
        let _ = fs::remove_file(&tmp);
        return Err(CoreError::Io(e));
    }
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(CoreError::Io(e));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variables_ini_quotes_and_roundtrip() {
        let entries = vec![
            ("ServerName".into(), "WARNO = 10v10".into()),
            ("LoadingTimeMax".into(), "120".into()),
            ("InverseSpawnPoints".into(), "0".into()),
            ("MustRandomizeStartingPoints".into(), "1".into()),
        ];
        let v = validate_variable_entries(&entries).unwrap();
        assert_eq!(v.auto_quoted_keys, vec!["ServerName"]);
        assert!(v.rendered.contains("ServerName = \"WARNO = 10v10\""));
        let (parsed, warns) = parse_variables_entries(&v.rendered);
        assert!(warns.is_empty());
        assert_eq!(parsed[0].value, "WARNO = 10v10");
        assert!(parsed[0].quoted);
    }

    #[test]
    fn ban_file_strips_comments_and_clamps_int32() {
        let raw =
            "\u{feff}[bans]\n# bad comment\n\t111 = 4070908800\n\t222 = 1000\n\t333 = 2000000000\n";
        let (bans, comments) = parse_ban_file(raw);
        assert_eq!(comments.len(), 1);
        let cleaned = clean_ban_entries(&bans, 1_760_000_000);
        assert_eq!(cleaned.expired_pruned, 1);
        assert_eq!(cleaned.clamped_overflow, 1);
        let rendered = render_ban_file(&cleaned.bans);
        assert!(rendered.starts_with("\u{feff}[bans]\n"));
        assert!(!rendered.contains('#'));
        assert!(rendered.contains("\t111 = 2147483647\n"));
        assert!(rendered.contains("\t333 = 2000000000\n"));
    }

    #[test]
    fn maps_parse_both_formats() {
        let (bare, fmt1) = parse_maps_text("_Map_Alpha\n_Map_Beta\n_Map_Alpha\n");
        assert_eq!(fmt1, MapFileFormat::Bare);
        assert_eq!(bare, vec!["_Map_Alpha", "_Map_Beta"]);
        let (kv, fmt2) = parse_maps_text("map = _Map_Alpha\nmap = _Map_Beta\n");
        assert_eq!(fmt2, MapFileFormat::Kv);
        assert_eq!(kv, vec!["_Map_Alpha", "_Map_Beta"]);
    }

    #[test]
    fn atomic_write_and_rolling_backups() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("variables.ini");
        write_text_atomic(&target, "a = 1\n").unwrap();
        for i in 0..13 {
            backup_timestamp_rolling(&target, 10).unwrap();
            write_text_atomic(&target, &format!("a = {i}\n")).unwrap();
        }
        let bak_count = fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("variables.ini.bak-")
            })
            .count();
        assert_eq!(bak_count, 10);
        assert_eq!(fs::read_to_string(&target).unwrap(), "a = 12\n");
    }
}
