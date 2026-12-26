//! 配置文件安全读写模块：`variables.ini`、`maps.txt`/`maps.ini`、`banned_clients.ini`、`admins.ini`、原子写盘与滚动备份。

use chrono::Local;
use indexmap::IndexMap;
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::path::PathBuf;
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
//  原子写盘与 settings/backup/ 隔离备份目录
// ============================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupRecord {
    pub file: String,
    pub target: String,
    pub kind: String,
    pub created_at: i64,
    pub created_date: String,
    pub created_time: String,
    pub actor: String,
    pub action: String,
    pub size_bytes: u64,
}

/// 统一备份目录：`path.parent()/backup`。
pub fn backup_dir_for(path: &Path) -> PathBuf {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    dir.join("backup")
}

/// 根据配置文件名推断备份类别。
pub fn config_kind_for_filename(name: &str) -> &'static str {
    match name {
        "banned_clients.ini" => "bans",
        "variables.ini" => "variables",
        "maps.txt" | "maps.ini" => "maps",
        "admins.ini" => "admins",
        _ => "other",
    }
}

fn read_backup_index(backup_dir: &Path) -> Vec<BackupRecord> {
    let path = backup_dir.join("backup_index.json");
    let Ok(text) = fs::read_to_string(path) else {
        return Vec::new();
    };
    serde_json::from_str::<Vec<BackupRecord>>(&text).unwrap_or_default()
}

fn write_backup_index(backup_dir: &Path, records: &[BackupRecord]) -> CoreResult<()> {
    let text = serde_json::to_string_pretty(records)?;
    write_text_atomic(&backup_dir.join("backup_index.json"), &format!("{text}\n"))
}

fn remove_old_backup_files(backup_dir: &Path, base: &str, keep_max: usize) -> Vec<String> {
    let prefix = format!("{base}.bak-");
    let Ok(rd) = fs::read_dir(backup_dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = rd
        .filter_map(|e| e.ok())
        .filter(|e| e.path().is_file())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.starts_with(&prefix))
        .collect();
    names.sort();
    let remove_count = names.len().saturating_sub(keep_max);
    let mut removed = Vec::new();
    for old in names.into_iter().take(remove_count) {
        if fs::remove_file(backup_dir.join(&old)).is_ok() {
            removed.push(old);
        }
    }
    removed
}

/// 滚动保留 `settings/backup/` 内某文件最近 `keep_max` 份备份。
pub fn cleanup_file_backups(path: &Path, keep_max: usize) {
    let Some(base) = path.file_name().and_then(|s| s.to_str()) else {
        return;
    };
    let backup_dir = backup_dir_for(path);
    let removed = remove_old_backup_files(&backup_dir, base, keep_max);
    if removed.is_empty() {
        return;
    }
    let mut records = read_backup_index(&backup_dir);
    let before = records.len();
    records.retain(|r| !removed.contains(&r.file));
    if records.len() != before {
        let _ = write_backup_index(&backup_dir, &records);
    }
}

/// 覆写前创建 `backup/<base>.bak-YYYYMMDD-HHMMSS` 备份，并写入 `backup_index.json`。
pub fn backup_with_meta(
    path: &Path,
    keep_max: usize,
    actor: &str,
    action: &str,
) -> CoreResult<String> {
    if !path.exists() {
        return Ok(String::new());
    }
    let base = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| CoreError::Validation("无效文件路径".to_string()))?;
    let backup_dir = backup_dir_for(path);
    fs::create_dir_all(&backup_dir)?;

    let now = Local::now();
    let ts = now.format("%Y%m%d-%H%M%S").to_string();
    let mut bak_name = format!("{base}.bak-{ts}");
    let mut bak_path = backup_dir.join(&bak_name);
    let mut n = 1usize;
    while bak_path.exists() {
        bak_name = format!("{base}.bak-{ts}-{n}");
        bak_path = backup_dir.join(&bak_name);
        n += 1;
    }
    fs::copy(path, &bak_path)?;
    let size_bytes = fs::metadata(&bak_path).map(|m| m.len()).unwrap_or(0);
    let actor_clean = if actor.trim().is_empty() {
        "system"
    } else {
        actor.trim()
    };
    let action_clean = if action.trim().is_empty() {
        "自动备份"
    } else {
        action.trim()
    };
    let record = BackupRecord {
        file: bak_name.clone(),
        target: base.to_string(),
        kind: config_kind_for_filename(base).to_string(),
        created_at: now.timestamp(),
        created_date: now.format("%Y-%m-%d").to_string(),
        created_time: now.format("%H:%M:%S").to_string(),
        actor: actor_clean.to_string(),
        action: action_clean.to_string(),
        size_bytes,
    };

    let mut records = read_backup_index(&backup_dir);
    records.push(record);
    let removed = remove_old_backup_files(&backup_dir, base, keep_max);
    if !removed.is_empty() {
        records.retain(|r| !removed.contains(&r.file));
    }
    write_backup_index(&backup_dir, &records)?;
    Ok(format!("backup/{bak_name}"))
}

/// 覆写前创建时间戳备份并滚动保留 `keep_max` 份（系统自动备份）。
pub fn backup_timestamp_rolling(path: &Path, keep_max: usize) -> CoreResult<String> {
    backup_with_meta(path, keep_max, "system", "自动备份")
}

/// 原子写盘：写 `.tmp.<pid>.<tid>` 后 `rename` 替换（异常清理临时文件；不产生 `.bak`）。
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

fn absolutize_path(p: &Path) -> PathBuf {
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|d| d.join(p))
            .unwrap_or_else(|_| p.to_path_buf())
    }
}

fn parse_admins_map(text: &str) -> IndexMap<String, String> {
    let mut map = IndexMap::new();
    for line in strip_bom(text).lines() {
        let s = line.trim();
        if s.is_empty() || s.starts_with('#') || s.starts_with(';') {
            continue;
        }
        if let Some((k, v)) = s.split_once('=') {
            let key = k.trim();
            if !key.is_empty() {
                map.insert(key.to_string(), v.trim().to_string());
            }
        }
    }
    map
}

fn diff_summary(
    add: usize,
    remove: usize,
    change: usize,
    backup_count: usize,
    live_count: usize,
) -> String {
    if add == 0 && remove == 0 && change == 0 {
        return format!("与当前一致（{backup_count} 条）");
    }
    let mut parts = Vec::new();
    if add > 0 {
        parts.push(format!("新增 {add} 条"));
    }
    if remove > 0 {
        parts.push(format!("移除 {remove} 条"));
    }
    if change > 0 {
        parts.push(format!("变更 {change} 条"));
    }
    format!(
        "回滚将{}（备份 {} 条 ↔ 当前 {} 条）",
        parts.join("、"),
        backup_count,
        live_count
    )
}

fn diff_kv(
    live: &IndexMap<String, String>,
    backup: &IndexMap<String, String>,
) -> (
    Vec<serde_json::Value>,
    Vec<serde_json::Value>,
    Vec<serde_json::Value>,
) {
    use serde_json::json;
    let mut add = Vec::new();
    for (k, bv) in backup {
        if !live.contains_key(k) {
            add.push(json!({ "key": k, "backup_value": bv }));
        }
    }
    let mut remove = Vec::new();
    for (k, lv) in live {
        if !backup.contains_key(k) {
            remove.push(json!({ "key": k, "live_value": lv }));
        }
    }
    let mut change = Vec::new();
    for (k, lv) in live {
        if let Some(bv) = backup.get(k)
            && bv != lv
        {
            change.push(json!({ "key": k, "live_value": lv, "backup_value": bv }));
        }
    }
    (add, remove, change)
}

fn compute_backup_diff(kind: &str, live_path: &Path, backup_path: &Path) -> serde_json::Value {
    use serde_json::json;
    let live_text = fs::read(live_path)
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default();
    let backup_text = fs::read(backup_path)
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default();

    match kind {
        "bans" => {
            let (live_bans, _) = parse_ban_file(&live_text);
            let (backup_bans, _) = parse_ban_file(&backup_text);
            let mut add = Vec::new();
            for (id, bts) in &backup_bans {
                if !live_bans.contains_key(id) {
                    add.push(json!({ "id": id, "backup_ts": bts }));
                }
            }
            let mut remove = Vec::new();
            for (id, lts) in &live_bans {
                if !backup_bans.contains_key(id) {
                    remove.push(json!({ "id": id, "live_ts": lts }));
                }
            }
            let mut change = Vec::new();
            for (id, lts) in &live_bans {
                if let Some(bts) = backup_bans.get(id)
                    && lts.trim() != bts.trim()
                {
                    change.push(json!({ "id": id, "live_ts": lts, "backup_ts": bts }));
                }
            }
            let backup_count = backup_bans.len();
            let live_count = live_bans.len();
            let same = add.is_empty() && remove.is_empty() && change.is_empty();
            let summary = diff_summary(
                add.len(),
                remove.len(),
                change.len(),
                backup_count,
                live_count,
            );
            json!({
                "to_rollback_add": add,
                "to_rollback_remove": remove,
                "to_rollback_change": change,
                "backup_count": backup_count,
                "live_count": live_count,
                "same": same,
                "summary": summary,
            })
        }
        "maps" => {
            let (live_codes, _) = parse_maps_text(&live_text);
            let (backup_codes, _) = parse_maps_text(&backup_text);
            let add: Vec<String> = backup_codes
                .iter()
                .filter(|c| !live_codes.iter().any(|x| x == *c))
                .cloned()
                .collect();
            let remove: Vec<String> = live_codes
                .iter()
                .filter(|c| !backup_codes.iter().any(|x| x == *c))
                .cloned()
                .collect();
            let backup_count = backup_codes.len();
            let live_count = live_codes.len();
            let same = add.is_empty() && remove.is_empty();
            let summary = diff_summary(add.len(), remove.len(), 0, backup_count, live_count);
            json!({
                "to_rollback_add": add,
                "to_rollback_remove": remove,
                "to_rollback_change": [],
                "backup_count": backup_count,
                "live_count": live_count,
                "same": same,
                "summary": summary,
            })
        }
        "variables" => {
            let (live_entries, _) = parse_variables_entries(&live_text);
            let (backup_entries, _) = parse_variables_entries(&backup_text);
            let live: IndexMap<String, String> =
                live_entries.into_iter().map(|e| (e.key, e.value)).collect();
            let backup: IndexMap<String, String> = backup_entries
                .into_iter()
                .map(|e| (e.key, e.value))
                .collect();
            let (add, remove, change) = diff_kv(&live, &backup);
            let backup_count = backup.len();
            let live_count = live.len();
            let same = add.is_empty() && remove.is_empty() && change.is_empty();
            let summary = diff_summary(
                add.len(),
                remove.len(),
                change.len(),
                backup_count,
                live_count,
            );
            json!({
                "to_rollback_add": add,
                "to_rollback_remove": remove,
                "to_rollback_change": change,
                "backup_count": backup_count,
                "live_count": live_count,
                "same": same,
                "summary": summary,
            })
        }
        "admins" => {
            let live = parse_admins_map(&live_text);
            let backup = parse_admins_map(&backup_text);
            let (add, remove, change) = diff_kv(&live, &backup);
            let backup_count = backup.len();
            let live_count = live.len();
            let same = add.is_empty() && remove.is_empty() && change.is_empty();
            let summary = diff_summary(
                add.len(),
                remove.len(),
                change.len(),
                backup_count,
                live_count,
            );
            json!({
                "to_rollback_add": add,
                "to_rollback_remove": remove,
                "to_rollback_change": change,
                "backup_count": backup_count,
                "live_count": live_count,
                "same": same,
                "summary": summary,
            })
        }
        _ => {
            let same = live_text == backup_text;
            json!({
                "to_rollback_add": [],
                "to_rollback_remove": [],
                "to_rollback_change": [],
                "backup_count": 0,
                "live_count": 0,
                "same": same,
                "summary": if same { "与当前一致".to_string() } else { "与当前不同".to_string() },
            })
        }
    }
}

/// 列出 `settings/backup/` 下全部备份及与当前生效文件的结构化差异。
pub fn list_backups_with_diff(
    settings_dir: &Path,
    kind_filter: Option<&str>,
) -> CoreResult<serde_json::Value> {
    use serde_json::json;
    let backup_dir = settings_dir.join("backup");
    let mut records: IndexMap<String, BackupRecord> = IndexMap::new();
    for rec in read_backup_index(&backup_dir) {
        records.insert(rec.file.clone(), rec);
    }
    if let Ok(rd) = fs::read_dir(&backup_dir) {
        for entry in rd.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(name) = entry.file_name().to_str().map(ToString::to_string) else {
                continue;
            };
            if !name.contains(".bak-") || records.contains_key(&name) {
                continue;
            }
            let Some((target, _)) = name.split_once(".bak-") else {
                continue;
            };
            let meta = entry.metadata().ok();
            let size_bytes = meta.as_ref().map(|m| m.len()).unwrap_or(0);
            let mtime = meta.as_ref().and_then(|m| m.modified().ok());
            let (created_at, created_date, created_time) = match mtime {
                Some(st) => {
                    let dt: chrono::DateTime<Local> = st.into();
                    (
                        dt.timestamp(),
                        dt.format("%Y-%m-%d").to_string(),
                        dt.format("%H:%M:%S").to_string(),
                    )
                }
                None => {
                    let now = Local::now();
                    (
                        now.timestamp(),
                        now.format("%Y-%m-%d").to_string(),
                        now.format("%H:%M:%S").to_string(),
                    )
                }
            };
            let target_owned = target.to_string();
            let kind_owned = config_kind_for_filename(&target_owned).to_string();
            records.insert(
                name.clone(),
                BackupRecord {
                    file: name,
                    target: target_owned,
                    kind: kind_owned,
                    created_at,
                    created_date,
                    created_time,
                    actor: "未知".to_string(),
                    action: "未知".to_string(),
                    size_bytes,
                },
            );
        }
    }

    let filter = kind_filter
        .map(str::trim)
        .filter(|k| !k.is_empty() && *k != "all");
    let mut items: Vec<(i64, String, serde_json::Value)> = Vec::new();
    for rec in records.into_values() {
        if let Some(k) = filter
            && rec.kind != k
        {
            continue;
        }
        let bak_path = backup_dir.join(&rec.file);
        if !bak_path.is_file() {
            continue;
        }
        let live_path = settings_dir.join(&rec.target);
        let diff = compute_backup_diff(&rec.kind, &live_path, &bak_path);
        let abs_bak = absolutize_path(&bak_path);
        let abs_live = absolutize_path(&live_path);
        items.push((
            rec.created_at,
            rec.file.clone(),
            json!({
                "file": rec.file,
                "target": rec.target,
                "kind": rec.kind,
                "created_at": rec.created_at,
                "created_date": rec.created_date,
                "created_time": rec.created_time,
                "actor": rec.actor,
                "action": rec.action,
                "size_bytes": rec.size_bytes,
                "path": abs_bak.to_string_lossy(),
                "live_path": abs_live.to_string_lossy(),
                "diff": diff,
            }),
        ));
    }
    items.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    let out_items: Vec<serde_json::Value> = items.into_iter().map(|(_, _, v)| v).collect();
    Ok(json!({
        "ok": true,
        "backup_dir": abs_dir_display(&backup_dir),
        "settings_dir": abs_dir_display(settings_dir),
        "items": out_items,
    }))
}

fn abs_dir_display(p: &Path) -> String {
    absolutize_path(p).to_string_lossy().into_owned()
}

const BACKUP_PREFIXES: [(&str, &str); 5] = [
    ("banned_clients.ini.bak-", "banned_clients.ini"),
    ("variables.ini.bak-", "variables.ini"),
    ("maps.txt.bak-", "maps.txt"),
    ("maps.ini.bak-", "maps.ini"),
    ("admins.ini.bak-", "admins.ini"),
];

fn validate_backup_file(file: &str) -> CoreResult<&'static str> {
    if file.is_empty()
        || file.contains('/')
        || file.contains('\\')
        || file.contains("..")
        || file.contains('\0')
    {
        return Err(CoreError::Validation("非法备份文件名".to_string()));
    }
    for (prefix, target) in BACKUP_PREFIXES {
        if let Some(rest) = file.strip_prefix(prefix)
            && !rest.is_empty()
        {
            return Ok(target);
        }
    }
    Err(CoreError::Validation(format!("不允许的备份文件名: {file}")))
}

/// 删除一份备份文件并从 `backup_index.json` 移除记录。
pub fn delete_backup(settings_dir: &Path, file: &str) -> CoreResult<bool> {
    validate_backup_file(file)?;
    let backup_dir = settings_dir.join("backup");
    let path = backup_dir.join(file);
    let existed = path.is_file();
    if existed {
        fs::remove_file(&path)?;
    }
    let mut records = read_backup_index(&backup_dir);
    let before = records.len();
    records.retain(|r| r.file != file);
    if records.len() != before && backup_dir.is_dir() {
        write_backup_index(&backup_dir, &records)?;
    }
    Ok(existed)
}

/// 从备份恢复配置到当前生效文件（回滚前自动留一份保护备份）。
pub fn restore_backup(
    settings_dir: &Path,
    file: &str,
    actor: &str,
) -> CoreResult<serde_json::Value> {
    use serde_json::json;
    let target = validate_backup_file(file)?;
    let backup_dir = settings_dir.join("backup");
    let backup_path = backup_dir.join(file);
    if !backup_path.is_file() {
        return Err(CoreError::Validation(format!("备份文件不存在: {file}")));
    }
    let raw = fs::read_to_string(&backup_path)?;
    let content = if target == "banned_clients.ini" {
        let (bans, _) = parse_ban_file(&raw);
        let mut clamped: IndexMap<String, String> = IndexMap::new();
        for (id, ts_s) in &bans {
            if let Ok(ts_f) = ts_s.trim().parse::<f64>()
                && ts_f.is_finite()
            {
                clamped.insert(id.clone(), clamp_ban_ts(ts_f as i64).to_string());
            }
        }
        render_ban_file(&clamped)
    } else {
        raw
    };
    let live_path = settings_dir.join(target);
    let pre_rollback_backup = backup_with_meta(
        &live_path,
        20,
        actor,
        &format!("回滚前自动备份（将恢复 {file}）"),
    )?;
    write_text_atomic(&live_path, &content)?;
    let kind = config_kind_for_filename(target);
    Ok(json!({
        "ok": true,
        "file": file,
        "target": target,
        "kind": kind,
        "live_path": abs_dir_display(&live_path),
        "pre_rollback_backup": pre_rollback_backup,
        "note": "已恢复文件；如为配置/地图/封禁，需重启房间或等待空房自动重载生效",
    }))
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
        let backup_dir = dir.path().join("backup");
        let bak_count = fs::read_dir(&backup_dir)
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
        // settings 根目录绝不能残留 .bak
        let root_bak = fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".bak"))
            .count();
        assert_eq!(root_bak, 0);
        let index_text = fs::read_to_string(backup_dir.join("backup_index.json")).unwrap();
        let records: Vec<BackupRecord> = serde_json::from_str(&index_text).unwrap();
        assert_eq!(records.len(), 10);
    }

    #[test]
    fn backup_with_meta_writes_backup_subdir_and_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("banned_clients.ini");
        write_text_atomic(&target, "\u{feff}[bans]\n\t111 = 1000\n").unwrap();
        let rel = backup_with_meta(&target, 20, "alice", "封禁写入").unwrap();
        assert!(rel.starts_with("backup/banned_clients.ini.bak-"));
        assert!(dir.path().join(&rel).is_file());
        assert_eq!(config_kind_for_filename("banned_clients.ini"), "bans");
        assert_eq!(config_kind_for_filename("maps.ini"), "maps");
        assert_eq!(config_kind_for_filename("whatever.txt"), "other");
        assert_eq!(backup_dir_for(&target), dir.path().join("backup"));
        let records = read_backup_index(&dir.path().join("backup"));
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].actor, "alice");
        assert_eq!(records[0].action, "封禁写入");
        assert_eq!(records[0].kind, "bans");
        assert_eq!(records[0].target, "banned_clients.ini");
        assert!(records[0].size_bytes > 0);
        // 根目录无 .bak 残留
        let root_bak = fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".bak"))
            .count();
        assert_eq!(root_bak, 0);
        // 不存在文件返回空串
        assert_eq!(
            backup_with_meta(&dir.path().join("missing.ini"), 20, "a", "b").unwrap(),
            ""
        );
    }

    #[test]
    fn list_backups_with_diff_computes_bans_maps_variables() {
        let dir = tempfile::tempdir().unwrap();

        // bans：备份 1/3/4，当前 1/2/4(改) -> add 3, remove 2, change 4
        let bans_path = dir.path().join("banned_clients.ini");
        write_text_atomic(
            &bans_path,
            "\u{feff}[bans]\n\t1 = 100\n\t3 = 300\n\t4 = 400\n",
        )
        .unwrap();
        let bans_bak = backup_with_meta(&bans_path, 20, "alice", "封禁写入").unwrap();
        write_text_atomic(
            &bans_path,
            "\u{feff}[bans]\n\t1 = 100\n\t2 = 200\n\t4 = 999\n",
        )
        .unwrap();

        // maps：备份 A/B，当前 B/C -> add A, remove C
        let maps_path = dir.path().join("maps.txt");
        write_text_atomic(&maps_path, "_Map_A\n_Map_B\n").unwrap();
        let maps_bak = backup_with_meta(&maps_path, 20, "bob", "修改地图池").unwrap();
        write_text_atomic(&maps_path, "_Map_B\n_Map_C\n").unwrap();

        // variables：备份 ServerName/Foo，当前 ServerName/Bar -> add Foo, remove Bar
        let vars_path = dir.path().join("variables.ini");
        write_text_atomic(&vars_path, "ServerName = X\nFoo = 1\n").unwrap();
        let vars_bak = backup_with_meta(&vars_path, 20, "", "").unwrap();
        write_text_atomic(&vars_path, "ServerName = X\nBar = 2\n").unwrap();

        let all = list_backups_with_diff(dir.path(), None).unwrap();
        assert_eq!(all["ok"], true);
        let items = all["items"].as_array().unwrap();
        assert_eq!(items.len(), 3);

        let bans_item = items
            .iter()
            .find(|it| it["file"] == bans_bak.strip_prefix("backup/").unwrap())
            .unwrap();
        assert_eq!(bans_item["kind"], "bans");
        assert_eq!(bans_item["diff"]["same"], false);
        assert_eq!(bans_item["diff"]["to_rollback_add"][0]["id"], "3");
        assert_eq!(bans_item["diff"]["to_rollback_add"][0]["backup_ts"], "300");
        assert_eq!(bans_item["diff"]["to_rollback_remove"][0]["id"], "2");
        assert_eq!(bans_item["diff"]["to_rollback_change"][0]["id"], "4");
        assert_eq!(bans_item["diff"]["to_rollback_change"][0]["live_ts"], "999");
        assert_eq!(bans_item["diff"]["backup_count"], 3);
        assert_eq!(bans_item["diff"]["live_count"], 3);

        let maps_item = items
            .iter()
            .find(|it| it["file"] == maps_bak.strip_prefix("backup/").unwrap())
            .unwrap();
        assert_eq!(maps_item["kind"], "maps");
        assert_eq!(maps_item["diff"]["to_rollback_add"][0], "_Map_A");
        assert_eq!(maps_item["diff"]["to_rollback_remove"][0], "_Map_C");
        assert_eq!(
            maps_item["diff"]["to_rollback_change"]
                .as_array()
                .unwrap()
                .len(),
            0
        );

        let vars_item = items
            .iter()
            .find(|it| it["file"] == vars_bak.strip_prefix("backup/").unwrap())
            .unwrap();
        assert_eq!(vars_item["kind"], "variables");
        assert_eq!(vars_item["actor"], "system");
        assert_eq!(vars_item["action"], "自动备份");
        assert_eq!(vars_item["diff"]["to_rollback_add"][0]["key"], "Foo");
        assert_eq!(vars_item["diff"]["to_rollback_remove"][0]["key"], "Bar");
        assert_eq!(vars_item["diff"]["same"], false);

        // kind 过滤
        let only_maps = list_backups_with_diff(dir.path(), Some("maps")).unwrap();
        assert_eq!(only_maps["items"].as_array().unwrap().len(), 1);
        let only_all = list_backups_with_diff(dir.path(), Some("all")).unwrap();
        assert_eq!(only_all["items"].as_array().unwrap().len(), 3);
    }

    #[test]
    fn restore_backup_writes_live_and_keeps_pre_rollback_backup() {
        let dir = tempfile::tempdir().unwrap();
        let vars_path = dir.path().join("variables.ini");
        write_text_atomic(&vars_path, "a = 1\n").unwrap();
        let rel = backup_with_meta(&vars_path, 20, "alice", "修改永久配置").unwrap();
        let file = rel.strip_prefix("backup/").unwrap().to_string();
        write_text_atomic(&vars_path, "a = 2\n").unwrap();

        let res = restore_backup(dir.path(), &file, "bob").unwrap();
        assert_eq!(res["ok"], true);
        assert_eq!(res["target"], "variables.ini");
        assert_eq!(res["kind"], "variables");
        assert_eq!(fs::read_to_string(&vars_path).unwrap(), "a = 1\n");
        let pre = res["pre_rollback_backup"].as_str().unwrap();
        assert!(pre.starts_with("backup/variables.ini.bak-"));
        assert!(dir.path().join(pre).is_file());
        // 保护备份记录写入 index
        let records = read_backup_index(&dir.path().join("backup"));
        assert!(
            records
                .iter()
                .any(|r| r.actor == "bob" && r.action.contains("回滚前自动备份"))
        );

        // banned_clients.ini 回滚必须剥离注释（BUG-015）
        let bans_path = dir.path().join("banned_clients.ini");
        write_text_atomic(
            &bans_path,
            "\u{feff}[bans]\n# bad comment\n\t111 = 4070908800\n",
        )
        .unwrap();
        let bfile = backup_with_meta(&bans_path, 20, "sys", "封禁写入")
            .unwrap()
            .strip_prefix("backup/")
            .unwrap()
            .to_string();
        write_text_atomic(&bans_path, "\u{feff}[bans]\n\t222 = 2000000000\n").unwrap();
        let bres = restore_backup(dir.path(), &bfile, "bob").unwrap();
        assert_eq!(bres["kind"], "bans");
        let restored = fs::read_to_string(&bans_path).unwrap();
        assert!(!restored.contains('#'));
        assert!(restored.contains("\t111 = 2147483647\n"));
    }

    #[test]
    fn delete_backup_and_reject_path_traversal() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("maps.txt");
        write_text_atomic(&target, "_Map_A\n").unwrap();
        let rel = backup_with_meta(&target, 20, "alice", "修改地图池").unwrap();
        let file = rel.strip_prefix("backup/").unwrap().to_string();
        assert!(dir.path().join(&rel).is_file());
        assert!(delete_backup(dir.path(), &file).unwrap());
        assert!(!dir.path().join(&rel).exists());
        assert!(!delete_backup(dir.path(), &file).unwrap());
        let records = read_backup_index(&dir.path().join("backup"));
        assert!(records.iter().all(|r| r.file != file));

        for bad in [
            "",
            "../evil",
            "sub/file",
            "sub\\file",
            "maps.txt.bak-../../x",
            "evil.ini.bak-20260101-000000",
            "maps.txt.bak-",
        ] {
            assert!(
                delete_backup(dir.path(), bad).is_err(),
                "should reject {bad:?}"
            );
        }
    }
}
