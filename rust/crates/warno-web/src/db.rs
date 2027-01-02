//! SQLite WAL 持久化层（100% 兼容 `web/auth_db.py` 8 张表 + 老 `scrypt` 密码 + `init-admin`）。

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rand::RngCore;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::io::{self, Write};
use std::path::Path;
use std::sync::{LazyLock, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use warno_core::crypto::{hash_password, hash_token, redact_detail, verify_password};
use warno_core::sync_util::{StaticRegex, lock_unpoisoned};

pub const DEFAULT_SESSION_TTL_S: f64 = 7.0 * 86400.0;
pub const MAX_SNAPSHOTS_PER_KEY: i64 = 30;
pub const DEFAULT_SUPERADMINS: &[(&str, &str)] = &[("admin", "主管理员")];

pub const ALL_PERMISSIONS: &[&str] = &[
    "view",
    "moderate",
    "ban",
    "room_ops",
    "guard",
    "deck_edit",
    "rcon",
    "config_edit",
];

static USERNAME_RE: LazyLock<StaticRegex> =
    LazyLock::new(|| StaticRegex::new(r"^[A-Za-z0-9_.-]{2,32}$"));
static ROOM_RE: LazyLock<StaticRegex> =
    LazyLock::new(|| StaticRegex::new(r"^(\*|[\p{L}\p{N}_.-]{1,64}(/[\p{L}\p{N}_.-]{1,64})?)$"));

fn is_valid_room_scope(r: &str) -> bool {
    ROOM_RE.is_match(r)
        && !r.contains("..")
        && r != "."
        && !r.ends_with("/.")
        && !r.starts_with("./")
}

#[derive(Debug, Clone)]
pub struct LegacyPlayerProfile {
    pub player_id: String,
    pub original_name: String,
    pub last_name: String,
    pub steam_id: String,
    pub first_seen: f64,
    pub last_seen: f64,
}

#[derive(Debug, Clone)]
pub struct LegacyBanRecord {
    pub player_id: String,
    pub original_name: String,
    pub last_name: String,
    pub steam_id: String,
    pub reason: String,
    pub banned_at: f64,
    pub expires_at: i64,
}

impl AuthDB {
    pub fn export_all_player_profiles(&self) -> Vec<LegacyPlayerProfile> {
        let g = lock_unpoisoned(&self.conn);
        let Ok(mut stmt) = g.prepare(
            "SELECT player_id, original_name, last_name, steam_id, first_seen, last_seen
             FROM player_profiles",
        ) else {
            return Vec::new();
        };
        let Ok(rows) = stmt.query_map([], |r| {
            Ok(LegacyPlayerProfile {
                player_id: r.get(0)?,
                original_name: r.get(1)?,
                last_name: r.get(2)?,
                steam_id: r.get(3)?,
                first_seen: r.get(4)?,
                last_seen: r.get(5)?,
            })
        }) else {
            return Vec::new();
        };
        rows.filter_map(Result::ok).collect()
    }

    pub fn export_all_ban_records(&self) -> Vec<LegacyBanRecord> {
        let g = lock_unpoisoned(&self.conn);
        let Ok(mut stmt) = g.prepare(
            "SELECT player_id, original_name, last_name, steam_id, reason, banned_at, expires_at
             FROM ban_records",
        ) else {
            return Vec::new();
        };
        let Ok(rows) = stmt.query_map([], |r| {
            Ok(LegacyBanRecord {
                player_id: r.get(0)?,
                original_name: r.get(1)?,
                last_name: r.get(2)?,
                steam_id: r.get(3)?,
                reason: r.get(4)?,
                banned_at: r.get(5)?,
                expires_at: r.get(6)?,
            })
        }) else {
            return Vec::new();
        };
        rows.filter_map(Result::ok).collect()
    }
}

pub fn now_epoch() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

pub fn role_labels_json() -> Value {
    json!({
        "superadmin": "超级管理员",
        "admin": "管理员",
        "moderator": "协管员",
        "viewer": "观察员",
    })
}

pub fn permission_labels_json() -> Value {
    json!({
        "view": "查看房间与玩家",
        "moderate": "踢人 / 换边 / 改名",
        "ban": "封禁 / 解封 / 同步封禁",
        "room_ops": "切图 / 轮换 / 房间设置 / 重启",
        "guard": "卡组禁限管理",
        "deck_edit": "卡组校验与推送",
        "rcon": "RCON 控制台",
        "config_edit": "编辑 variables.ini",
    })
}

pub fn role_defaults(role: &str) -> Vec<String> {
    match role {
        "superadmin" => ALL_PERMISSIONS.iter().map(|s| (*s).to_string()).collect(),
        "admin" => ["view", "moderate", "ban", "room_ops", "guard", "deck_edit"]
            .into_iter()
            .map(String::from)
            .collect(),
        "moderator" => ["view", "moderate", "guard"]
            .into_iter()
            .map(String::from)
            .collect(),
        _ => vec!["view".to_string()],
    }
}

pub fn role_defaults_json() -> Value {
    json!({
        "superadmin": role_defaults("superadmin"),
        "admin": role_defaults("admin"),
        "moderator": role_defaults("moderator"),
        "viewer": role_defaults("viewer"),
    })
}

pub fn is_valid_role(role: &str) -> bool {
    matches!(role, "superadmin" | "admin" | "moderator" | "viewer")
}

pub fn normalize_permissions(perms: &[String], role: &str) -> Result<Vec<String>, String> {
    if role == "superadmin" {
        return Ok(ALL_PERMISSIONS.iter().map(|s| (*s).to_string()).collect());
    }
    let allowed: HashSet<&str> = ALL_PERMISSIONS.iter().copied().collect();
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for raw in perms {
        let p = raw.trim();
        if !allowed.contains(p) {
            return Err(format!("未知权限: {p}"));
        }
        if seen.insert(p.to_string()) {
            out.push(p.to_string());
        }
    }
    if !out.is_empty() && !seen.contains("view") {
        out.insert(0, "view".to_string());
    }
    Ok(out)
}

pub fn normalize_rooms(rooms: &[String], role: &str) -> Result<Vec<String>, String> {
    if role == "superadmin" {
        return Ok(vec!["*".to_string()]);
    }
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for raw in rooms {
        let r = raw.trim();
        if r.is_empty() {
            continue;
        }
        if !is_valid_room_scope(r) {
            return Err(format!("非法房间范围: {r}"));
        }
        if seen.insert(r.to_string()) {
            out.push(r.to_string());
        }
    }
    if out.is_empty() {
        return Err("非超级管理员必须至少选择一个房间，或勾选「全部房间 (*)」".to_string());
    }
    Ok(out)
}

pub fn room_in_scope(room: &str, allowed_rooms: &[String]) -> bool {
    if allowed_rooms.iter().any(|r| r == "*") {
        return true;
    }
    if allowed_rooms.iter().any(|r| r == room) {
        return true;
    }
    if let Some((_, bare)) = room.rsplit_once('/') {
        return allowed_rooms.iter().any(|r| r == bare);
    }
    false
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthUser {
    pub username: String,
    pub display_name: String,
    pub role: String,
    pub permissions: Vec<String>,
    pub allowed_rooms: Vec<String>,
    pub enabled: bool,
    pub created_at: f64,
    pub created_by: String,
    pub updated_at: f64,
    pub last_login_at: Option<f64>,
}

impl AuthUser {
    pub fn can(&self, perm: &str, room: Option<&str>) -> bool {
        if !self.enabled {
            return false;
        }
        let has_perm = self.role == "superadmin" || self.permissions.iter().any(|p| p == perm);
        if !has_perm {
            return false;
        }
        if let Some(r) = room
            && !r.is_empty()
            && self.role != "superadmin"
        {
            return room_in_scope(r, &self.allowed_rooms);
        }
        true
    }
}

#[derive(Debug, Default)]
struct LimiterBucket {
    fails: Vec<f64>,
    locked_until: f64,
}

/// 登陆与改密限流器（5 次/300s 锁定 300s，按 `ip:<ip>` 与 `user:<lower>` 双键）。
pub struct LoginRateLimiter {
    max_attempts: usize,
    window_s: f64,
    lock_s: f64,
    inner: Mutex<HashMap<String, LimiterBucket>>,
}

impl Default for LoginRateLimiter {
    fn default() -> Self {
        Self::new(5, 300.0, 300.0)
    }
}

impl LoginRateLimiter {
    pub fn new(max_attempts: usize, window_s: f64, lock_s: f64) -> Self {
        Self {
            max_attempts,
            window_s,
            lock_s,
            inner: Mutex::new(HashMap::new()),
        }
    }

    pub fn check_blocked(&self, ip: &str, username: &str) -> Option<u64> {
        let now = now_epoch();
        let g = lock_unpoisoned(&self.inner);
        let keys = [
            format!("ip:{ip}"),
            format!("user:{}", username.trim().to_ascii_lowercase()),
        ];
        let mut max_wait = 0.0f64;
        for k in keys {
            if let Some(b) = g.get(&k)
                && b.locked_until > now
            {
                max_wait = max_wait.max(b.locked_until - now);
            }
        }
        if max_wait > 0.0 {
            Some(max_wait.ceil() as u64)
        } else {
            None
        }
    }

    pub fn record_fail(&self, ip: &str, username: &str) {
        let now = now_epoch();
        let mut g = lock_unpoisoned(&self.inner);
        let keys = [
            format!("ip:{ip}"),
            format!("user:{}", username.trim().to_ascii_lowercase()),
        ];
        for k in keys {
            let b = g.entry(k).or_default();
            b.fails.retain(|t| now - *t <= self.window_s);
            b.fails.push(now);
            if b.fails.len() >= self.max_attempts {
                b.locked_until = now + self.lock_s;
            }
        }
    }

    pub fn record_ok(&self, ip: &str, username: &str) {
        let mut g = lock_unpoisoned(&self.inner);
        g.remove(&format!("ip:{ip}"));
        g.remove(&format!("user:{}", username.trim().to_ascii_lowercase()));
    }
}

pub struct CreateUserInput {
    pub username: String,
    pub password: String,
    pub role: String,
    pub display_name: String,
    pub permissions: Option<Vec<String>>,
    pub allowed_rooms: Option<Vec<String>>,
    pub enabled: bool,
    pub created_by: String,
}

pub struct UpdateUserInput {
    pub display_name: Option<String>,
    pub role: Option<String>,
    pub permissions: Option<Vec<String>>,
    pub allowed_rooms: Option<Vec<String>>,
    pub enabled: Option<bool>,
    pub password: Option<String>,
}

pub struct AuthDB {
    conn: Mutex<Connection>,
    pub session_ttl_s: f64,
    last_cleanup: Mutex<f64>,
}

impl AuthDB {
    pub fn open(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).map_err(|e| format!("创建数据库目录失败: {e}"))?;
        }
        let conn = Connection::open(path).map_err(|e| format!("打开数据库失败: {e}"))?;
        Self::init_conn(conn)
    }

    pub fn open_in_memory() -> Result<Self, String> {
        let conn = Connection::open_in_memory().map_err(|e| format!("创建内存库失败: {e}"))?;
        Self::init_conn(conn)
    }

    fn init_conn(conn: Connection) -> Result<Self, String> {
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA foreign_keys=ON;
             PRAGMA busy_timeout=5000;
             PRAGMA journal_size_limit=4194304;

             CREATE TABLE IF NOT EXISTS users (
                 username      TEXT PRIMARY KEY,
                 display_name  TEXT NOT NULL DEFAULT '',
                 role          TEXT NOT NULL,
                 pw_hash       TEXT NOT NULL,
                 permissions   TEXT NOT NULL DEFAULT '[\"view\"]',
                 allowed_rooms TEXT NOT NULL DEFAULT '[\"*\"]',
                 enabled       INTEGER NOT NULL DEFAULT 1,
                 created_at    REAL NOT NULL,
                 created_by    TEXT NOT NULL DEFAULT 'system',
                 updated_at    REAL NOT NULL,
                 last_login_at REAL
             );

             CREATE TABLE IF NOT EXISTS sessions (
                 token_hash   TEXT PRIMARY KEY,
                 username     TEXT NOT NULL REFERENCES users(username) ON DELETE CASCADE,
                 ip           TEXT NOT NULL DEFAULT '',
                 user_agent   TEXT NOT NULL DEFAULT '',
                 created_at   REAL NOT NULL,
                 expires_at   REAL NOT NULL,
                 last_seen_at REAL NOT NULL,
                 revoked      INTEGER NOT NULL DEFAULT 0
             );
             CREATE INDEX IF NOT EXISTS idx_sessions_user ON sessions(username);

             CREATE TABLE IF NOT EXISTS audit_logs (
                 id          INTEGER PRIMARY KEY AUTOINCREMENT,
                 at          REAL NOT NULL,
                 username    TEXT NOT NULL,
                 role        TEXT NOT NULL DEFAULT '',
                 ip          TEXT NOT NULL DEFAULT '',
                 action      TEXT NOT NULL,
                 room        TEXT NOT NULL DEFAULT '',
                 target      TEXT NOT NULL DEFAULT '',
                 detail_json TEXT NOT NULL DEFAULT '{}',
                 ok          INTEGER NOT NULL DEFAULT 1,
                 result      TEXT NOT NULL DEFAULT ''
             );
             CREATE INDEX IF NOT EXISTS idx_audit_at ON audit_logs(at DESC);
             CREATE INDEX IF NOT EXISTS idx_audit_user ON audit_logs(username);

             CREATE TABLE IF NOT EXISTS rcon_history (
                 id       INTEGER PRIMARY KEY AUTOINCREMENT,
                 at       REAL NOT NULL,
                 username TEXT NOT NULL,
                 role     TEXT NOT NULL DEFAULT '',
                 ip       TEXT NOT NULL DEFAULT '',
                 room     TEXT NOT NULL,
                 source   TEXT NOT NULL DEFAULT 'console',
                 command  TEXT NOT NULL,
                 reply    TEXT NOT NULL DEFAULT '',
                 ok       INTEGER NOT NULL DEFAULT 1
             );
             CREATE INDEX IF NOT EXISTS idx_rcon_at ON rcon_history(at DESC);
             CREATE INDEX IF NOT EXISTS idx_rcon_user ON rcon_history(username);
             CREATE INDEX IF NOT EXISTS idx_rcon_room ON rcon_history(room);

             CREATE TABLE IF NOT EXISTS player_profiles (
                 player_id     TEXT PRIMARY KEY,
                 original_name TEXT NOT NULL DEFAULT '',
                 last_name     TEXT NOT NULL DEFAULT '',
                 steam_id      TEXT NOT NULL DEFAULT '',
                 first_seen    REAL NOT NULL,
                 last_seen     REAL NOT NULL
             );

             CREATE TABLE IF NOT EXISTS ban_records (
                 player_id     TEXT PRIMARY KEY,
                 original_name TEXT NOT NULL DEFAULT '',
                 last_name     TEXT NOT NULL DEFAULT '',
                 steam_id      TEXT NOT NULL DEFAULT '',
                 reason        TEXT NOT NULL DEFAULT '',
                 banned_by     TEXT NOT NULL DEFAULT '',
                 banned_at     REAL NOT NULL,
                 expires_at    INTEGER NOT NULL DEFAULT 0,
                 scope         TEXT NOT NULL DEFAULT 'room',
                 rooms_json    TEXT NOT NULL DEFAULT '[]'
             );

             CREATE TABLE IF NOT EXISTS room_kv (
                 room       TEXT NOT NULL,
                 key        TEXT NOT NULL,
                 value      TEXT NOT NULL DEFAULT '',
                 updated_at REAL NOT NULL,
                 PRIMARY KEY (room, key)
             );

             CREATE TABLE IF NOT EXISTS config_snapshots (
                 id           INTEGER PRIMARY KEY AUTOINCREMENT,
                 at           REAL NOT NULL,
                 scope        TEXT NOT NULL,
                 room         TEXT NOT NULL DEFAULT '',
                 label        TEXT NOT NULL DEFAULT '',
                 created_by   TEXT NOT NULL DEFAULT '',
                 auto         INTEGER NOT NULL DEFAULT 1,
                 payload_json TEXT NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_snapshots_scope_at ON config_snapshots(scope, at DESC);",
        )
        .map_err(|e| format!("初始化数据库结构失败: {e}"))?;

        Ok(Self {
            conn: Mutex::new(conn),
            session_ttl_s: DEFAULT_SESSION_TTL_S,
            last_cleanup: Mutex::new(0.0),
        })
    }

    pub fn integrity_check(&self) -> Result<String, String> {
        let g = lock_unpoisoned(&self.conn);
        g.query_row("PRAGMA integrity_check", [], |row| row.get::<_, String>(0))
            .map_err(|e| format!("integrity_check 失败: {e}"))
    }

    pub fn checkpoint_passive(&self) -> Result<(i64, i64, i64), String> {
        let g = lock_unpoisoned(&self.conn);
        g.query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .map_err(|e| format!("wal_checkpoint(PASSIVE) 失败: {e}"))
    }

    pub fn checkpoint_truncate(&self) -> Result<(i64, i64, i64), String> {
        let g = lock_unpoisoned(&self.conn);
        g.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .map_err(|e| format!("wal_checkpoint(TRUNCATE) 失败: {e}"))
    }

    pub fn list_tables(&self) -> Result<Vec<String>, String> {
        let g = lock_unpoisoned(&self.conn);
        let mut stmt = g
            .prepare("SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| e.to_string())?);
        }
        Ok(out)
    }

    fn row_to_user(row: &rusqlite::Row<'_>) -> rusqlite::Result<AuthUser> {
        let role: String = row.get(2)?;
        let perms_raw: String = row.get(4)?;
        let rooms_raw: String = row.get(5)?;
        let perms: Vec<String> = serde_json::from_str(&perms_raw).unwrap_or_else(|_| {
            if role == "superadmin" {
                ALL_PERMISSIONS.iter().map(|s| (*s).to_string()).collect()
            } else {
                Vec::new()
            }
        });
        let rooms: Vec<String> = serde_json::from_str(&rooms_raw).unwrap_or_else(|_| {
            if role == "superadmin" {
                vec!["*".into()]
            } else {
                Vec::new()
            }
        });
        let enabled_i: i64 = row.get(6)?;
        Ok(AuthUser {
            username: row.get(0)?,
            display_name: row.get(1)?,
            role,
            permissions: perms,
            allowed_rooms: rooms,
            enabled: enabled_i != 0,
            created_at: row.get(7)?,
            created_by: row.get(8)?,
            updated_at: row.get(9)?,
            last_login_at: row.get(10)?,
        })
    }

    fn get_user_conn(conn: &Connection, username: &str) -> Result<Option<AuthUser>, String> {
        conn.query_row(
            "SELECT username, display_name, role, pw_hash, permissions, allowed_rooms, enabled, created_at, created_by, updated_at, last_login_at
             FROM users WHERE username = ?1",
            params![username],
            Self::row_to_user,
        )
        .optional()
        .map_err(|e| e.to_string())
    }

    pub fn get_user(&self, username: &str) -> Result<Option<AuthUser>, String> {
        let g = lock_unpoisoned(&self.conn);
        Self::get_user_conn(&g, username.trim())
    }

    pub fn list_users(&self) -> Result<Vec<AuthUser>, String> {
        let g = lock_unpoisoned(&self.conn);
        let mut stmt = g
            .prepare(
                "SELECT username, display_name, role, pw_hash, permissions, allowed_rooms, enabled, created_at, created_by, updated_at, last_login_at
                 FROM users ORDER BY role='superadmin' DESC, username ASC",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], Self::row_to_user)
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| e.to_string())?);
        }
        Ok(out)
    }

    pub fn create_user(&self, inp: CreateUserInput) -> Result<AuthUser, String> {
        let uname = inp.username.trim().to_string();
        if !USERNAME_RE.is_match(&uname) {
            return Err("用户名必须是 2-32 位字母、数字或 _.-".to_string());
        }
        if !is_valid_role(&inp.role) {
            return Err(format!("未知角色: {}", inp.role));
        }
        let pw_hash = hash_password(&inp.password).map_err(|e| e.to_string())?;
        let perms = match inp.permissions {
            Some(p) => normalize_permissions(&p, &inp.role)?,
            None => role_defaults(&inp.role),
        };
        let rooms = match inp.allowed_rooms {
            Some(r) => normalize_rooms(&r, &inp.role)?,
            None => normalize_rooms(&[], &inp.role)?,
        };
        let now = now_epoch();
        let perms_json = serde_json::to_string(&perms).unwrap_or_else(|_| "[\"view\"]".into());
        let rooms_json = serde_json::to_string(&rooms).unwrap_or_else(|_| "[\"*\"]".into());

        let g = lock_unpoisoned(&self.conn);
        let exists: bool = g
            .query_row(
                "SELECT COUNT(*) FROM users WHERE username = ?1",
                params![uname],
                |r| r.get::<_, i64>(0),
            )
            .map_err(|e| e.to_string())?
            > 0;
        if exists {
            return Err(format!("用户名已存在: {uname}"));
        }
        g.execute(
            "INSERT INTO users(username, display_name, role, pw_hash, permissions, allowed_rooms, enabled, created_at, created_by, updated_at, last_login_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?8, NULL)",
            params![
                uname,
                inp.display_name.trim(),
                inp.role,
                pw_hash,
                perms_json,
                rooms_json,
                i64::from(inp.enabled),
                now,
                inp.created_by,
            ],
        )
        .map_err(|e| e.to_string())?;
        Self::get_user_conn(&g, &uname)?.ok_or_else(|| "创建后读取用户失败".to_string())
    }

    fn count_active_superadmins(conn: &Connection) -> Result<i64, String> {
        conn.query_row(
            "SELECT COUNT(*) FROM users WHERE role='superadmin' AND enabled=1",
            [],
            |r| r.get::<_, i64>(0),
        )
        .map_err(|e| e.to_string())
    }

    pub fn update_user(&self, username: &str, inp: UpdateUserInput) -> Result<AuthUser, String> {
        let uname = username.trim();
        let g = lock_unpoisoned(&self.conn);
        let cur = Self::get_user_conn(&g, uname)?.ok_or_else(|| format!("用户不存在: {uname}"))?;
        let new_role = inp.role.unwrap_or_else(|| cur.role.clone());
        if !is_valid_role(&new_role) {
            return Err(format!("未知角色: {new_role}"));
        }
        let new_enabled = inp.enabled.unwrap_or(cur.enabled);
        if cur.role == "superadmin"
            && cur.enabled
            && (new_role != "superadmin" || !new_enabled)
            && Self::count_active_superadmins(&g)? <= 1
        {
            return Err("不能禁用或降级最后一个启用的超级管理员".to_string());
        }
        let new_display = inp
            .display_name
            .map(|s| s.trim().to_string())
            .unwrap_or(cur.display_name);
        let new_perms = match inp.permissions {
            Some(p) => normalize_permissions(&p, &new_role)?,
            None => {
                if new_role != cur.role {
                    role_defaults(&new_role)
                } else {
                    normalize_permissions(&cur.permissions, &new_role)?
                }
            }
        };
        let new_rooms = match inp.allowed_rooms {
            Some(r) => normalize_rooms(&r, &new_role)?,
            None => normalize_rooms(&cur.allowed_rooms, &new_role)?,
        };
        let perms_json = serde_json::to_string(&new_perms).unwrap_or_else(|_| "[\"view\"]".into());
        let rooms_json = serde_json::to_string(&new_rooms).unwrap_or_else(|_| "[\"*\"]".into());
        let now = now_epoch();

        let mut revoke_sessions = !new_enabled;
        if let Some(ref pw) = inp.password {
            let pw_hash = hash_password(pw).map_err(|e| e.to_string())?;
            g.execute(
                "UPDATE users SET display_name=?1, role=?2, pw_hash=?3, permissions=?4, allowed_rooms=?5, enabled=?6, updated_at=?7 WHERE username=?8",
                params![new_display, new_role, pw_hash, perms_json, rooms_json, i64::from(new_enabled), now, uname],
            )
            .map_err(|e| e.to_string())?;
            revoke_sessions = true;
        } else {
            g.execute(
                "UPDATE users SET display_name=?1, role=?2, permissions=?3, allowed_rooms=?4, enabled=?5, updated_at=?6 WHERE username=?7",
                params![new_display, new_role, perms_json, rooms_json, i64::from(new_enabled), now, uname],
            )
            .map_err(|e| e.to_string())?;
        }

        if revoke_sessions {
            let _ = g.execute(
                "UPDATE sessions SET revoked=1 WHERE username=?1",
                params![uname],
            );
        }
        Self::get_user_conn(&g, uname)?.ok_or_else(|| "更新后读取用户失败".to_string())
    }

    pub fn delete_user(&self, username: &str) -> Result<(), String> {
        let uname = username.trim();
        let g = lock_unpoisoned(&self.conn);
        let cur = Self::get_user_conn(&g, uname)?.ok_or_else(|| format!("用户不存在: {uname}"))?;
        if cur.role == "superadmin" && cur.enabled && Self::count_active_superadmins(&g)? <= 1 {
            return Err("不能删除最后一个启用的超级管理员".to_string());
        }
        g.execute("DELETE FROM users WHERE username=?1", params![uname])
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// 校验密码（返回 Ok(Some(user)) / Ok(None) 密码错 / Err("disabled") 账号被禁用）。
    pub fn authenticate(&self, username: &str, password: &str) -> Result<AuthUser, &'static str> {
        let uname = username.trim();
        let g = lock_unpoisoned(&self.conn);
        let row: Option<(String, i64)> = g
            .query_row(
                "SELECT pw_hash, enabled FROM users WHERE username=?1",
                params![uname],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .unwrap_or(None);
        let Some((pw_hash, enabled_i)) = row else {
            return Err("bad_credentials");
        };
        if !verify_password(password, &pw_hash) {
            return Err("bad_credentials");
        }
        if enabled_i == 0 {
            return Err("disabled");
        }
        let now = now_epoch();
        let _ = g.execute(
            "UPDATE users SET last_login_at=?1 WHERE username=?2",
            params![now, uname],
        );
        Self::get_user_conn(&g, uname)
            .ok()
            .flatten()
            .ok_or("bad_credentials")
    }

    pub fn change_own_password(
        &self,
        username: &str,
        old_password: &str,
        new_password: &str,
        keep_raw_token: &str,
    ) -> Result<usize, String> {
        if old_password == new_password {
            return Err("新密码不能与旧密码相同".to_string());
        }
        let new_hash = hash_password(new_password).map_err(|e| e.to_string())?;
        let g = lock_unpoisoned(&self.conn);
        let stored: Option<String> = g
            .query_row(
                "SELECT pw_hash FROM users WHERE username=?1",
                params![username],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        let Some(pw_hash) = stored else {
            return Err("用户不存在".to_string());
        };
        if !verify_password(old_password, &pw_hash) {
            return Err("旧密码错误".to_string());
        }
        let now = now_epoch();
        g.execute(
            "UPDATE users SET pw_hash=?1, updated_at=?2 WHERE username=?3",
            params![new_hash, now, username],
        )
        .map_err(|e| e.to_string())?;
        let keep_hash = hash_token(keep_raw_token);
        let revoked = g
            .execute(
                "UPDATE sessions SET revoked=1 WHERE username=?1 AND revoked=0 AND token_hash!=?2",
                params![username, keep_hash],
            )
            .map_err(|e| e.to_string())?;
        Ok(revoked)
    }

    pub fn create_session(
        &self,
        username: &str,
        ip: &str,
        user_agent: &str,
    ) -> Result<(String, f64), String> {
        self.maybe_cleanup_sessions();
        let mut raw_bytes = [0u8; 32];
        rand::rngs::OsRng.fill_bytes(&mut raw_bytes);
        let raw_token = URL_SAFE_NO_PAD.encode(raw_bytes);
        let tok_hash = hash_token(&raw_token);
        let now = now_epoch();
        let expires_at = now + self.session_ttl_s;
        let g = lock_unpoisoned(&self.conn);
        g.execute(
            "INSERT INTO sessions(token_hash, username, ip, user_agent, created_at, expires_at, last_seen_at, revoked)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?5, 0)",
            params![tok_hash, username, ip, user_agent.chars().take(200).collect::<String>(), now, expires_at],
        )
        .map_err(|e| e.to_string())?;
        Ok((raw_token, expires_at))
    }

    pub fn verify_session(&self, raw_token: &str, touch: bool) -> Option<AuthUser> {
        if raw_token.is_empty() {
            return None;
        }
        let tok_hash = hash_token(raw_token);
        let now = now_epoch();
        let g = lock_unpoisoned(&self.conn);
        let row: Option<(String, f64, f64, i64)> = g
            .query_row(
                "SELECT username, expires_at, last_seen_at, revoked FROM sessions WHERE token_hash=?1",
                params![tok_hash],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()
            .ok()
            .flatten();
        let (username, expires_at, last_seen_at, revoked) = row?;
        if revoked != 0 || expires_at <= now {
            return None;
        }
        let user = Self::get_user_conn(&g, &username).ok().flatten()?;
        if !user.enabled {
            return None;
        }
        if touch && (now - last_seen_at) >= 60.0 {
            let _ = g.execute(
                "UPDATE sessions SET last_seen_at=?1 WHERE token_hash=?2",
                params![now, tok_hash],
            );
        }
        Some(user)
    }

    pub fn revoke_session(&self, raw_token: &str) {
        if raw_token.is_empty() {
            return;
        }
        let tok_hash = hash_token(raw_token);
        let g = lock_unpoisoned(&self.conn);
        let _ = g.execute(
            "UPDATE sessions SET revoked=1 WHERE token_hash=?1",
            params![tok_hash],
        );
    }

    fn maybe_cleanup_sessions(&self) {
        let now = now_epoch();
        let mut last = lock_unpoisoned(&self.last_cleanup);
        if now - *last < 3600.0 {
            return;
        }
        *last = now;
        drop(last);
        let g = lock_unpoisoned(&self.conn);
        let _ = g.execute(
            "DELETE FROM sessions WHERE expires_at <= ?1 OR (revoked=1 AND last_seen_at <= ?2)",
            params![now, now - 86400.0],
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn log_audit(
        &self,
        username: &str,
        role: &str,
        ip: &str,
        action: &str,
        room: &str,
        target: &str,
        detail: &Value,
        ok: bool,
        result: &str,
    ) {
        let masked = redact_detail(detail);
        let detail_json = serde_json::to_string(&masked).unwrap_or_else(|_| "{}".into());
        let g = lock_unpoisoned(&self.conn);
        let _ = g.execute(
            "INSERT INTO audit_logs(at, username, role, ip, action, room, target, detail_json, ok, result)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![now_epoch(), username, role, ip, action, room, target, detail_json, i64::from(ok), result],
        );
    }

    pub fn query_audit(
        &self,
        username: &str,
        action: &str,
        room: &str,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<Value>, String> {
        let lim = limit.clamp(1, 500);
        let off = offset.max(0);
        let g = lock_unpoisoned(&self.conn);
        let mut stmt = g
            .prepare(
                "SELECT id, at, username, role, ip, action, room, target, detail_json, ok, result
                 FROM audit_logs
                 WHERE (?1='' OR username=?1) AND (?2='' OR action=?2) AND (?3='' OR room=?3)
                 ORDER BY at DESC, id DESC LIMIT ?4 OFFSET ?5",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![username, action, room, lim, off], |r| {
                let d_raw: String = r.get(8)?;
                let detail: Value = serde_json::from_str(&d_raw).unwrap_or_else(|_| json!({}));
                Ok(json!({
                    "id": r.get::<_, i64>(0)?,
                    "at": r.get::<_, f64>(1)?,
                    "username": r.get::<_, String>(2)?,
                    "role": r.get::<_, String>(3)?,
                    "ip": r.get::<_, String>(4)?,
                    "action": r.get::<_, String>(5)?,
                    "room": r.get::<_, String>(6)?,
                    "target": r.get::<_, String>(7)?,
                    "detail": detail,
                    "ok": r.get::<_, i64>(9)? != 0,
                    "result": r.get::<_, String>(10)?,
                }))
            })
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| e.to_string())?);
        }
        Ok(out)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn log_rcon(
        &self,
        username: &str,
        role: &str,
        ip: &str,
        room: &str,
        source: &str,
        command: &str,
        reply: &str,
        ok: bool,
    ) {
        // 按管理员契约：rcon_history 保留 setsvar Password 明文（audit_logs 才脱敏）
        let g = lock_unpoisoned(&self.conn);
        let _ = g.execute(
            "INSERT INTO rcon_history(at, username, role, ip, room, source, command, reply, ok)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                now_epoch(),
                username,
                role,
                ip,
                room,
                source,
                command,
                reply,
                i64::from(ok)
            ],
        );
    }

    pub fn query_rcon_history(
        &self,
        username: &str,
        room: &str,
        source: &str,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<Value>, String> {
        let lim = limit.clamp(1, 500);
        let off = offset.max(0);
        let g = lock_unpoisoned(&self.conn);
        let mut stmt = g
            .prepare(
                "SELECT id, at, username, role, ip, room, source, command, reply, ok
                 FROM rcon_history
                 WHERE (?1='' OR username=?1) AND (?2='' OR room=?2) AND (?3='' OR source=?3)
                 ORDER BY at DESC, id DESC LIMIT ?4 OFFSET ?5",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![username, room, source, lim, off], |r| {
                Ok(json!({
                    "id": r.get::<_, i64>(0)?,
                    "at": r.get::<_, f64>(1)?,
                    "username": r.get::<_, String>(2)?,
                    "role": r.get::<_, String>(3)?,
                    "ip": r.get::<_, String>(4)?,
                    "room": r.get::<_, String>(5)?,
                    "source": r.get::<_, String>(6)?,
                    "command": r.get::<_, String>(7)?,
                    "reply": r.get::<_, String>(8)?,
                    "ok": r.get::<_, i64>(9)? != 0,
                }))
            })
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| e.to_string())?);
        }
        Ok(out)
    }

    /// 记录玩家档案：`original_name` 一经写入永久锁定，`steam_id` 仅在为空时回填一次。
    pub fn upsert_player_profile(&self, player_id: &str, name: &str, steam_id: &str) {
        let pid = player_id.trim();
        if pid.is_empty() {
            return;
        }
        let now = now_epoch();
        let clean_name = name.trim();
        let clean_steam = steam_id.trim();
        let g = lock_unpoisoned(&self.conn);
        let existing: Option<(String, String)> = g
            .query_row(
                "SELECT original_name, steam_id FROM player_profiles WHERE player_id=?1",
                params![pid],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .ok()
            .flatten();
        if let Some((orig_name, old_steam)) = existing {
            let final_orig = if orig_name.is_empty() {
                clean_name
            } else {
                orig_name.as_str()
            };
            let final_steam = if old_steam.is_empty() {
                clean_steam
            } else {
                old_steam.as_str()
            };
            let _ = g.execute(
                "UPDATE player_profiles SET original_name=?1, last_name=CASE WHEN ?2!='' THEN ?2 ELSE last_name END, steam_id=?3, last_seen=?4 WHERE player_id=?5",
                params![final_orig, clean_name, final_steam, now, pid],
            );
        } else {
            let _ = g.execute(
                "INSERT INTO player_profiles(player_id, original_name, last_name, steam_id, first_seen, last_seen)
                 VALUES (?1, ?2, ?2, ?3, ?4, ?4)",
                params![pid, clean_name, clean_steam, now],
            );
        }
    }

    pub fn get_player_profiles(&self, pids: &[String]) -> HashMap<String, Value> {
        let mut out = HashMap::new();
        let g = lock_unpoisoned(&self.conn);
        for pid in pids {
            if let Ok(Some(v)) = g
                .query_row(
                    "SELECT original_name, last_name, steam_id FROM player_profiles WHERE player_id=?1",
                    params![pid],
                    |r| {
                        Ok(json!({
                            "original_name": r.get::<_, String>(0)?,
                            "last_name": r.get::<_, String>(1)?,
                            "steam_id": r.get::<_, String>(2)?,
                        }))
                    },
                )
                .optional()
            {
                out.insert(pid.clone(), v);
            }
        }
        out
    }

    #[allow(clippy::too_many_arguments)]
    pub fn upsert_ban_record(
        &self,
        player_id: &str,
        original_name: &str,
        last_name: &str,
        steam_id: &str,
        reason: &str,
        banned_by: &str,
        expires_at: i64,
        scope: &str,
        rooms: &[String],
    ) {
        let pid = player_id.trim();
        if pid.is_empty() {
            return;
        }
        let now = now_epoch();
        let g = lock_unpoisoned(&self.conn);
        let existing: Option<(String, String, String, String, i64, String, String)> = g
            .query_row(
                "SELECT original_name, last_name, steam_id, reason, expires_at, scope, rooms_json FROM ban_records WHERE player_id=?1",
                params![pid],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)),
            )
            .optional()
            .ok()
            .flatten();
        if let Some((e_orig, e_last, e_steam, e_reason, e_exp, e_scope, e_rooms_raw)) = existing {
            let mut merged: Vec<String> = serde_json::from_str(&e_rooms_raw).unwrap_or_default();
            for r in rooms {
                if !merged.contains(r) {
                    merged.push(r.clone());
                }
            }
            let f_orig = if e_orig.is_empty() {
                original_name
            } else {
                &e_orig
            };
            let f_last = if last_name.is_empty() {
                &e_last
            } else {
                last_name
            };
            let f_steam = if e_steam.is_empty() {
                steam_id
            } else {
                &e_steam
            };
            let f_reason = if reason.trim().is_empty() {
                &e_reason
            } else {
                reason.trim()
            };
            let f_exp = e_exp.max(expires_at);
            let f_scope = if scope == "all" || e_scope == "all" {
                "all"
            } else {
                scope
            };
            let rooms_json = serde_json::to_string(&merged).unwrap_or_else(|_| "[]".into());
            let _ = g.execute(
                "UPDATE ban_records SET original_name=?1, last_name=?2, steam_id=?3, reason=?4, banned_by=?5, banned_at=?6, expires_at=?7, scope=?8, rooms_json=?9 WHERE player_id=?10",
                params![f_orig, f_last, f_steam, f_reason, banned_by, now, f_exp, f_scope, rooms_json, pid],
            );
        } else {
            let rooms_json = serde_json::to_string(rooms).unwrap_or_else(|_| "[]".into());
            let _ = g.execute(
                "INSERT INTO ban_records(player_id, original_name, last_name, steam_id, reason, banned_by, banned_at, expires_at, scope, rooms_json)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![pid, original_name, last_name, steam_id, reason.trim(), banned_by, now, expires_at, scope, rooms_json],
            );
        }
    }

    pub fn remove_ban_records(&self, pids: &[String], rooms: Option<&[String]>) {
        let g = lock_unpoisoned(&self.conn);
        for pid in pids {
            if let Some(rm_rooms) = rooms {
                let raw: Option<String> = g
                    .query_row(
                        "SELECT rooms_json FROM ban_records WHERE player_id=?1",
                        params![pid],
                        |r| r.get(0),
                    )
                    .optional()
                    .ok()
                    .flatten();
                let Some(rj) = raw else { continue };
                let mut cur: Vec<String> = serde_json::from_str(&rj).unwrap_or_default();
                cur.retain(|r| !rm_rooms.contains(r));
                if cur.is_empty() {
                    let _ = g.execute("DELETE FROM ban_records WHERE player_id=?1", params![pid]);
                } else {
                    let new_rj = serde_json::to_string(&cur).unwrap_or_else(|_| "[]".into());
                    let _ = g.execute(
                        "UPDATE ban_records SET rooms_json=?1 WHERE player_id=?2",
                        params![new_rj, pid],
                    );
                }
            } else {
                let _ = g.execute("DELETE FROM ban_records WHERE player_id=?1", params![pid]);
            }
        }
    }

    pub fn get_ban_records(&self, pids: &[String]) -> HashMap<String, Value> {
        let mut out = HashMap::new();
        let g = lock_unpoisoned(&self.conn);
        for pid in pids {
            if let Ok(Some(v)) = g
                .query_row(
                    "SELECT original_name, last_name, steam_id, reason, banned_by, banned_at, expires_at, scope, rooms_json
                     FROM ban_records WHERE player_id=?1",
                    params![pid],
                    |r| {
                        let rj: String = r.get(8)?;
                        let rooms: Value = serde_json::from_str(&rj).unwrap_or_else(|_| json!([]));
                        Ok(json!({
                            "original_name": r.get::<_, String>(0)?,
                            "last_name": r.get::<_, String>(1)?,
                            "steam_id": r.get::<_, String>(2)?,
                            "reason": r.get::<_, String>(3)?,
                            "banned_by": r.get::<_, String>(4)?,
                            "banned_at": r.get::<_, f64>(5)?,
                            "expires_at": r.get::<_, i64>(6)?,
                            "scope": r.get::<_, String>(7)?,
                            "rooms": rooms,
                        }))
                    },
                )
                .optional()
            {
                out.insert(pid.clone(), v);
            }
        }
        out
    }

    pub fn set_room_kv(&self, room: &str, key: &str, value: &str) {
        let g = lock_unpoisoned(&self.conn);
        let _ = g.execute(
            "INSERT INTO room_kv(room, key, value, updated_at) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(room, key) DO UPDATE SET value=excluded.value, updated_at=excluded.updated_at",
            params![room, key, value, now_epoch()],
        );
    }

    pub fn get_room_kv_all(&self, key: &str) -> HashMap<String, String> {
        let mut out = HashMap::new();
        let g = lock_unpoisoned(&self.conn);
        if let Ok(mut stmt) = g.prepare("SELECT room, value FROM room_kv WHERE key=?1")
            && let Ok(rows) = stmt.query_map(params![key], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
        {
            for (room, val) in rows.flatten() {
                out.insert(room, val);
            }
        }
        out
    }

    pub fn delete_room_kv(&self, room: &str, key: &str) {
        let g = lock_unpoisoned(&self.conn);
        let _ = g.execute(
            "DELETE FROM room_kv WHERE room=?1 AND key=?2",
            params![room, key],
        );
    }

    pub fn save_snapshot(
        &self,
        scope: &str,
        room: &str,
        label: &str,
        created_by: &str,
        auto: bool,
        payload: &Value,
    ) -> Result<Value, String> {
        let now = now_epoch();
        let payload_json = serde_json::to_string(payload).map_err(|e| e.to_string())?;
        let summary = summarize_snapshot(scope, payload);
        let g = lock_unpoisoned(&self.conn);
        g.execute(
            "INSERT INTO config_snapshots(at, scope, room, label, created_by, auto, payload_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                now,
                scope,
                room,
                label,
                created_by,
                i64::from(auto),
                payload_json
            ],
        )
        .map_err(|e| e.to_string())?;
        let id = g.last_insert_rowid();
        // 每个 (scope, room) 最多保留 30 份
        let _ = g.execute(
            "DELETE FROM config_snapshots WHERE scope=?1 AND room=?2 AND id NOT IN (
                SELECT id FROM config_snapshots WHERE scope=?1 AND room=?2 ORDER BY id DESC LIMIT ?3
             )",
            params![scope, room, MAX_SNAPSHOTS_PER_KEY],
        );
        Ok(json!({
            "id": id,
            "at": now,
            "scope": scope,
            "room": room,
            "label": label,
            "created_by": created_by,
            "auto": auto,
            "summary": summary,
        }))
    }

    pub fn list_snapshots(
        &self,
        scope: &str,
        room: &str,
        limit: i64,
    ) -> Result<Vec<Value>, String> {
        let lim = limit.clamp(1, 200);
        let g = lock_unpoisoned(&self.conn);
        let mut stmt = g
            .prepare(
                "SELECT id, at, scope, room, label, created_by, auto, payload_json
                 FROM config_snapshots
                 WHERE (?1='' OR scope=?1) AND (?2='' OR room=?2)
                 ORDER BY id DESC LIMIT ?3",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![scope, room, lim], |r| {
                let sc: String = r.get(2)?;
                let raw_payload: String = r.get(7)?;
                let payload_val: Value =
                    serde_json::from_str(&raw_payload).unwrap_or_else(|_| json!({}));
                let summary = summarize_snapshot(&sc, &payload_val);
                Ok(json!({
                    "id": r.get::<_, i64>(0)?,
                    "at": r.get::<_, f64>(1)?,
                    "scope": sc,
                    "room": r.get::<_, String>(3)?,
                    "label": r.get::<_, String>(4)?,
                    "created_by": r.get::<_, String>(5)?,
                    "auto": r.get::<_, i64>(6)? != 0,
                    "summary": summary,
                }))
            })
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| e.to_string())?);
        }
        Ok(out)
    }

    pub fn get_snapshot(&self, id: i64) -> Result<Option<(String, String, Value)>, String> {
        let g = lock_unpoisoned(&self.conn);
        g.query_row(
            "SELECT scope, room, payload_json FROM config_snapshots WHERE id=?1",
            params![id],
            |r| {
                let raw: String = r.get(2)?;
                let val: Value = serde_json::from_str(&raw).unwrap_or_else(|_| json!({}));
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, val))
            },
        )
        .optional()
        .map_err(|e| e.to_string())
    }

    pub fn delete_snapshot(&self, id: i64) -> Result<bool, String> {
        let g = lock_unpoisoned(&self.conn);
        let rows = g
            .execute("DELETE FROM config_snapshots WHERE id=?1", params![id])
            .map_err(|e| e.to_string())?;
        Ok(rows > 0)
    }

    pub fn export_users_snapshot(&self) -> Result<Value, String> {
        let g = lock_unpoisoned(&self.conn);
        let mut stmt = g
            .prepare(
                "SELECT username, display_name, role, pw_hash, permissions, allowed_rooms, enabled, created_at, created_by
                 FROM users ORDER BY username ASC",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| {
                let role: String = r.get(2)?;
                let perms: Value =
                    serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or_else(|_| {
                        if role == "superadmin" {
                            json!(ALL_PERMISSIONS)
                        } else {
                            json!([])
                        }
                    });
                let rooms: Value =
                    serde_json::from_str(&r.get::<_, String>(5)?).unwrap_or_else(|_| {
                        if role == "superadmin" {
                            json!(["*"])
                        } else {
                            json!([])
                        }
                    });
                Ok(json!({
                    "username": r.get::<_, String>(0)?,
                    "display_name": r.get::<_, String>(1)?,
                    "role": role,
                    "pw_hash": r.get::<_, String>(3)?,
                    "permissions": perms,
                    "allowed_rooms": rooms,
                    "enabled": r.get::<_, i64>(6)? != 0,
                    "created_at": r.get::<_, f64>(7)?,
                    "created_by": r.get::<_, String>(8)?,
                }))
            })
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| e.to_string())?);
        }
        Ok(json!({ "users": out }))
    }

    pub fn apply_users_snapshot(&self, payload: &Value, actor: &str) -> Result<Value, String> {
        let arr = payload
            .get("users")
            .and_then(Value::as_array)
            .ok_or_else(|| "用户快照格式错误".to_string())?;
        let now = now_epoch();

        struct ParsedUser<'a> {
            uname: &'a str,
            display_name: &'a str,
            role: &'a str,
            pw_hash: &'a str,
            perms_json: String,
            rooms_json: String,
            enabled: bool,
            created_at: f64,
            created_by: &'a str,
        }

        let mut parsed: Vec<ParsedUser<'_>> = Vec::new();
        let mut kept_names = HashSet::new();
        let mut has_active_superadmin = false;
        let mut actor_active_superadmin = false;

        for (idx, item) in arr.iter().enumerate() {
            if !item.is_object() {
                return Err(format!("拒绝回滚：快照第 {} 条账号格式非法", idx + 1));
            }
            let uname_raw = item
                .get("username")
                .and_then(Value::as_str)
                .ok_or_else(|| format!("拒绝回滚：快照第 {} 条缺少 username", idx + 1))?;
            let uname = uname_raw.trim();
            if !USERNAME_RE.is_match(uname) {
                return Err(format!("拒绝回滚：快照包含非法用户名 {uname}"));
            }
            if !kept_names.insert(uname.to_string()) {
                return Err(format!("拒绝回滚：快照包含重复用户名 {uname}"));
            }
            let pw_hash = item
                .get("pw_hash")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| format!("拒绝回滚：账号 {uname} 缺少密码哈希"))?;
            let role = item
                .get("role")
                .and_then(Value::as_str)
                .ok_or_else(|| format!("拒绝回滚：账号 {uname} 缺少角色字段"))?;
            if !is_valid_role(role) {
                return Err(format!("拒绝回滚：快照包含未知角色 {role}"));
            }
            let display_name = item
                .get("display_name")
                .and_then(Value::as_str)
                .unwrap_or("");
            let enabled = item
                .get("enabled")
                .and_then(Value::as_bool)
                .ok_or_else(|| format!("拒绝回滚：账号 {uname} 缺少有效的 enabled 布尔字段"))?;
            let created_at = item
                .get("created_at")
                .and_then(Value::as_f64)
                .unwrap_or(now);
            let created_by = item
                .get("created_by")
                .and_then(Value::as_str)
                .unwrap_or("rollback");

            let raw_perms: Vec<String> = item
                .get("permissions")
                .and_then(Value::as_array)
                .ok_or_else(|| format!("拒绝回滚：账号 {uname} 缺少有效的 permissions 数组"))?
                .iter()
                .map(|v| {
                    v.as_str()
                        .map(String::from)
                        .ok_or_else(|| format!("拒绝回滚：账号 {uname} permissions 包含非字符串项"))
                })
                .collect::<Result<Vec<_>, _>>()?;
            let norm_perms = normalize_permissions(&raw_perms, role)?;
            let perms_json = serde_json::to_string(&norm_perms).map_err(|e| e.to_string())?;

            let norm_rooms: Vec<String> = if role == "superadmin" {
                vec!["*".to_string()]
            } else {
                let raw_rooms: Vec<String> = item
                    .get("allowed_rooms")
                    .and_then(Value::as_array)
                    .ok_or_else(|| format!("拒绝回滚：账号 {uname} 缺少有效的 allowed_rooms 数组"))?
                    .iter()
                    .map(|v| {
                        v.as_str().map(String::from).ok_or_else(|| {
                            format!("拒绝回滚：账号 {uname} allowed_rooms 包含非字符串项")
                        })
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                normalize_rooms(&raw_rooms, role)?
            };
            let rooms_json = serde_json::to_string(&norm_rooms).map_err(|e| e.to_string())?;

            if role == "superadmin" && enabled {
                has_active_superadmin = true;
                if uname == actor {
                    actor_active_superadmin = true;
                }
            }
            parsed.push(ParsedUser {
                uname,
                display_name,
                role,
                pw_hash,
                perms_json,
                rooms_json,
                enabled,
                created_at,
                created_by,
            });
        }
        if !has_active_superadmin {
            return Err("拒绝回滚：快照中没有启用的超级管理员".to_string());
        }
        if !actor.is_empty() && !kept_names.contains(actor) {
            return Err("拒绝回滚：快照会删除当前操作者账号".to_string());
        }
        if !actor.is_empty() && !actor_active_superadmin {
            return Err("拒绝回滚：快照会禁用或降级当前操作者超级管理员权限".to_string());
        }

        let mut g = lock_unpoisoned(&self.conn);
        let tx = g
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| e.to_string())?;

        // 记录回滚前的现有账号状态，用于删除快照外账号及精准吊销变更/禁用账号的会话
        let mut prev_users: HashMap<String, (String, String, String, String, bool)> =
            HashMap::new();
        {
            let mut stmt = tx
                .prepare(
                    "SELECT username, pw_hash, role, permissions, allowed_rooms, enabled FROM users",
                )
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        (
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, String>(3)?,
                            r.get::<_, String>(4)?,
                            r.get::<_, i64>(5)? != 0,
                        ),
                    ))
                })
                .map_err(|e| e.to_string())?;
            for r in rows {
                let (u, state) = r.map_err(|e| e.to_string())?;
                prev_users.insert(u, state);
            }
        }

        let mut restored = 0usize;
        let mut deleted = 0usize;
        let mut revoked_sessions = 0usize;

        for u in &parsed {
            tx.execute(
                "INSERT INTO users(username, display_name, role, pw_hash, permissions, allowed_rooms, enabled, created_at, created_by, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                 ON CONFLICT(username) DO UPDATE SET
                   display_name=excluded.display_name,
                   role=excluded.role,
                   pw_hash=excluded.pw_hash,
                   permissions=excluded.permissions,
                   allowed_rooms=excluded.allowed_rooms,
                   enabled=excluded.enabled,
                   updated_at=excluded.updated_at",
                params![
                    u.uname,
                    u.display_name,
                    u.role,
                    u.pw_hash,
                    u.perms_json,
                    u.rooms_json,
                    i64::from(u.enabled),
                    u.created_at,
                    u.created_by,
                    now
                ],
            )
            .map_err(|e| e.to_string())?;
            restored += 1;

            let needs_revoke = match prev_users.get(u.uname) {
                Some((old_pw, old_role, old_perms, old_rooms, old_en)) => {
                    !u.enabled
                        || old_pw != u.pw_hash
                        || old_role != u.role
                        || old_perms != &u.perms_json
                        || old_rooms != &u.rooms_json
                        || *old_en != u.enabled
                }
                None => !u.enabled,
            };
            if needs_revoke {
                let rev = tx
                    .execute(
                        "UPDATE sessions SET revoked=1 WHERE username=?1 AND revoked=0",
                        params![u.uname],
                    )
                    .map_err(|e| e.to_string())?;
                revoked_sessions += rev;
            }
        }

        // 删除不在快照中的账号，并立即吊销/清除其全部会话
        for old_uname in prev_users.keys() {
            if !kept_names.contains(old_uname) {
                let rev = tx
                    .execute(
                        "UPDATE sessions SET revoked=1 WHERE username=?1 AND revoked=0",
                        params![old_uname],
                    )
                    .map_err(|e| e.to_string())?;
                revoked_sessions += rev;
                tx.execute("DELETE FROM sessions WHERE username=?1", params![old_uname])
                    .map_err(|e| e.to_string())?;
                let del = tx
                    .execute("DELETE FROM users WHERE username=?1", params![old_uname])
                    .map_err(|e| e.to_string())?;
                deleted += del;
            }
        }

        tx.commit().map_err(|e| e.to_string())?;
        Ok(json!({
            "restored": restored,
            "deleted": deleted,
            "revoked_sessions": revoked_sessions,
        }))
    }
}

/// CLI `init-admin` 入口（兼容 `web/init_admin.py`）。
pub fn run_init_admin(
    db_path: &Path,
    user: &str,
    name: &str,
    reset: bool,
    password_opt: Option<&str>,
) -> i32 {
    let db = match AuthDB::open(db_path) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("[init-admin] 打开数据库失败: {e}");
            return 1;
        }
    };
    let targets: Vec<(String, String)> = if !user.trim().is_empty() {
        let u = user.trim().to_string();
        let n = if name.trim().is_empty() {
            u.clone()
        } else {
            name.trim().to_string()
        };
        vec![(u, n)]
    } else {
        DEFAULT_SUPERADMINS
            .iter()
            .map(|(u, n)| ((*u).to_string(), (*n).to_string()))
            .collect()
    };

    for (uname, disp) in targets {
        let existing = db.get_user(&uname).ok().flatten();
        if existing.is_some() && !reset {
            println!("[init-admin] 跳过已存在账号：{uname}（如需重设请加 --reset）");
            continue;
        }
        let pw = if let Some(p) = password_opt {
            p.to_string()
        } else {
            match prompt_password_twice(&uname) {
                Ok(p) => p,
                Err(e) => {
                    eprintln!("[init-admin] {e}");
                    return 1;
                }
            }
        };
        if existing.is_some() {
            match db.update_user(
                &uname,
                UpdateUserInput {
                    display_name: None,
                    role: Some("superadmin".to_string()),
                    permissions: None,
                    allowed_rooms: None,
                    enabled: Some(true),
                    password: Some(pw),
                },
            ) {
                Ok(_) => println!("[init-admin] 已重置超级管理员：{uname}"),
                Err(e) => {
                    eprintln!("[init-admin] 重置失败 {uname}: {e}");
                    return 1;
                }
            }
        } else {
            match db.create_user(CreateUserInput {
                username: uname.clone(),
                password: pw,
                role: "superadmin".to_string(),
                display_name: disp,
                permissions: None,
                allowed_rooms: None,
                enabled: true,
                created_by: "init_admin".to_string(),
            }) {
                Ok(_) => println!("[init-admin] 已创建超级管理员：{uname}"),
                Err(e) => {
                    eprintln!("[init-admin] 创建失败 {uname}: {e}");
                    return 1;
                }
            }
        }
    }
    0
}

fn prompt_password_twice(username: &str) -> Result<String, String> {
    let read_one = |prompt: &str| -> Result<String, String> {
        print!("{prompt}");
        io::stdout().flush().map_err(|e| e.to_string())?;
        let mut buf = String::new();
        io::stdin().read_line(&mut buf).map_err(|e| e.to_string())?;
        Ok(buf.trim_end_matches(&['\r', '\n'][..]).to_string())
    };
    let p1 = read_one(&format!("请输入 {username} 的密码（至少 6 位）："))?;
    if p1.chars().count() < 6 {
        return Err("密码长度至少 6 位".to_string());
    }
    let p2 = read_one("请再次确认密码：")?;
    if p1 != p2 {
        return Err("两次输入的密码不一致".to_string());
    }
    Ok(p1)
}

/// 为配置快照生成简洁可读的内容摘要，避免在列表/回滚弹窗里误选。
pub fn summarize_snapshot(scope: &str, payload: &Value) -> String {
    match scope {
        "variables" => {
            let entries = payload.get("entries").and_then(Value::as_array);
            let count = entries.map_or(0, Vec::len);
            let server_name = entries.and_then(|arr| {
                arr.iter().find_map(|item| {
                    let k = item.get("key").and_then(Value::as_str)?;
                    if k.eq_ignore_ascii_case("ServerName") {
                        let raw = item.get("value").and_then(Value::as_str).unwrap_or("");
                        let clean = raw
                            .trim()
                            .strip_prefix('"')
                            .and_then(|s| s.strip_suffix('"'))
                            .unwrap_or(raw.trim());
                        if !clean.is_empty() {
                            return Some(clean.to_string());
                        }
                    }
                    None
                })
            });
            if let Some(name) = server_name {
                let short: String = if name.chars().count() > 36 {
                    format!("{}…", name.chars().take(36).collect::<String>())
                } else {
                    name
                };
                format!("房名: {short} · 共 {count} 项")
            } else {
                format!("共 {count} 项参数")
            }
        }
        "guard" => {
            let enabled = payload
                .get("enabled")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let banned_n = payload
                .get("banned")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            format!(
                "{} · 禁卡 {banned_n} 个",
                if enabled { "已开启" } else { "已关闭" }
            )
        }
        "rotation" => {
            let maps_n = payload
                .get("maps")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            format!("地图池 {maps_n} 张")
        }
        "users" => {
            let users_n = payload
                .get("users")
                .and_then(Value::as_array)
                .or_else(|| payload.as_array())
                .map_or(0, Vec::len);
            format!("账号 {users_n} 个")
        }
        "bans" => {
            let n = payload
                .get("bans")
                .and_then(Value::as_object)
                .map_or(0, Map::len);
            format!("共 {n} 条封禁记录")
        }
        _ => "已保存".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_has_all_8_tables_and_verifies_python_scrypt() {
        let db = AuthDB::open_in_memory().unwrap();
        let tables = db.list_tables().unwrap();
        assert_eq!(
            tables,
            vec![
                "audit_logs",
                "ban_records",
                "config_snapshots",
                "player_profiles",
                "rcon_history",
                "room_kv",
                "sessions",
                "users",
            ]
        );
        // 模拟老 Python scrypt 哈希写入后登录校验
        let py_hash = "scrypt$16384$8$1$1e8ce83310a20e943fa058e410543742$ae7998aa210f09fdcbc3674b2660a1c0ce87049d1c49f68556743be716107e6c";
        let now = now_epoch();
        db.conn
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO users(username, display_name, role, pw_hash, permissions, allowed_rooms, enabled, created_at, created_by, updated_at)
                 VALUES ('legacy', 'Legacy', 'superadmin', ?1, '[\"view\"]', '[\"*\"]', 1, ?2, 'py', ?2)",
                params![py_hash, now],
            )
            .unwrap();
        let u = db.authenticate("legacy", "WarnoTest!2026").unwrap();
        assert_eq!(u.username, "legacy");
        assert!(db.authenticate("legacy", "wrong").is_err());

        // 不能删除/降级最后一个启用的超级管理员
        assert!(db.delete_user("legacy").is_err());
        assert!(
            db.update_user(
                "legacy",
                UpdateUserInput {
                    display_name: None,
                    role: Some("viewer".into()),
                    permissions: None,
                    allowed_rooms: None,
                    enabled: None,
                    password: None,
                },
            )
            .is_err()
        );
    }

    #[test]
    fn sessions_rate_limit_and_profile_lock() {
        let db = AuthDB::open_in_memory().unwrap();
        db.create_user(CreateUserInput {
            username: "alice".into(),
            password: "Password!1".into(),
            role: "admin".into(),
            display_name: "Alice".into(),
            permissions: None,
            allowed_rooms: Some(vec!["warno-server1".into()]),
            enabled: true,
            created_by: "test".into(),
        })
        .unwrap();
        let (t1, _) = db.create_session("alice", "127.0.0.1", "ua").unwrap();
        let (t2, _) = db.create_session("alice", "127.0.0.1", "ua").unwrap();
        assert!(db.verify_session(&t1, false).is_some());
        assert!(room_in_scope(
            "VPS1/warno-server1",
            &["warno-server1".into()]
        ));
        assert!(!room_in_scope(
            "VPS1/warno-server2",
            &["warno-server1".into()]
        ));

        // 自助改密保留当前会话、踢掉其它会话
        let revoked = db
            .change_own_password("alice", "Password!1", "Password!2", &t1)
            .unwrap();
        assert_eq!(revoked, 1);
        assert!(db.verify_session(&t1, false).is_some());
        assert!(db.verify_session(&t2, false).is_none());

        // original_name 锁定
        db.upsert_player_profile("1001", "FirstName", "76561198000000001");
        db.upsert_player_profile("1001", "NewName", "76561198999999999");
        let profs = db.get_player_profiles(&["1001".into()]);
        assert_eq!(profs["1001"]["original_name"], "FirstName");
        assert_eq!(profs["1001"]["last_name"], "NewName");
        assert_eq!(profs["1001"]["steam_id"], "76561198000000001");

        // 限流器 5 次锁定
        let rl = LoginRateLimiter::default();
        for _ in 0..5 {
            rl.record_fail("1.2.3.4", "alice");
        }
        assert!(rl.check_blocked("1.2.3.4", "alice").is_some());
        rl.record_ok("1.2.3.4", "alice");
        assert!(rl.check_blocked("1.2.3.4", "alice").is_none());
    }

    #[test]
    fn snapshots_include_human_readable_summary() {
        let db = AuthDB::open_in_memory().unwrap();
        let s1 = db
            .save_snapshot(
                "variables",
                "VPS1/warno-server1",
                "修改前备份",
                "admin",
                true,
                &json!({
                    "entries": [
                        { "key": "ServerName", "value": "\"Hanover 1-1th Arm Cav - 10vs10\"" },
                        { "key": "InitMoney", "value": "1500" }
                    ]
                }),
            )
            .unwrap();
        assert_eq!(
            s1["summary"].as_str().unwrap(),
            "房名: Hanover 1-1th Arm Cav - 10vs10 · 共 2 项"
        );

        let _ = db
            .save_snapshot(
                "guard",
                "VPS1/warno-server1",
                "保安快照",
                "admin",
                false,
                &json!({ "enabled": true, "banned": [{ "id": 100 }, { "id": 200 }] }),
            )
            .unwrap();
        let _ = db
            .save_snapshot(
                "rotation",
                "VPS1/warno-server1",
                "地图池快照",
                "admin",
                false,
                &json!({ "maps": ["MapA", "MapB", "MapC"] }),
            )
            .unwrap();
        let _ = db
            .save_snapshot(
                "users",
                "",
                "账号快照",
                "admin",
                false,
                &json!({ "users": [{ "username": "a" }, { "username": "b" }] }),
            )
            .unwrap();

        let list = db.list_snapshots("", "", 10).unwrap();
        assert_eq!(list.len(), 4);
        assert_eq!(list[0]["summary"], "账号 2 个");
        assert_eq!(list[1]["summary"], "地图池 3 张");
        assert_eq!(list[2]["summary"], "已开启 · 禁卡 2 个");
        assert_eq!(
            list[3]["summary"],
            "房名: Hanover 1-1th Arm Cav - 10vs10 · 共 2 项"
        );
    }

    #[test]
    fn sqlite_upgrade_backup_restore_and_downgrade_format_compatibility() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("warno_web.db");
        let bak_path = dir.path().join("warno_web.db.bak");

        // 1) 用升级后的 rusqlite 0.44 / libsqlite3-sys 0.41 写入数据与快照
        {
            let db = AuthDB::open(&db_path).unwrap();
            let _ = db
                .create_user(CreateUserInput {
                    username: "compat_admin".to_string(),
                    password: "CompatPass#2026".to_string(),
                    role: "superadmin".to_string(),
                    display_name: "兼容测试管理员".to_string(),
                    permissions: None,
                    allowed_rooms: None,
                    enabled: true,
                    created_by: "test".to_string(),
                })
                .unwrap();
            db.set_room_kv("VPS1/warno-server1", "password", "secret_before");
            let _ = db
                .save_snapshot(
                    "rotation",
                    "VPS1/warno-server1",
                    "升级前快照",
                    "compat_admin",
                    false,
                    &json!({ "maps": ["_Map_Test"] }),
                )
                .unwrap();
            // 触发 WAL checkpoint 以落盘做离线一致备份
            let conn = lock_unpoisoned(&db.conn);
            conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
                .unwrap();
        }

        // 2) 校验 SQLite 3 标准文件头与格式版本（read/write version <= 2，可被旧版 SQLite 3.x / rusqlite 0.32 无损降级读取）
        let header = std::fs::read(&db_path).unwrap();
        assert!(header.len() >= 100);
        assert_eq!(&header[..16], b"SQLite format 3\0");
        assert!(
            header[18] <= 2 && header[19] <= 2,
            "SQLite 文件格式版本超标（write={}, read={}），可能破坏旧版降级兼容",
            header[18],
            header[19]
        );

        // 3) 备份 -> 变更 -> 恢复备份 -> 验证数据完整回滚
        std::fs::copy(&db_path, &bak_path).unwrap();
        {
            let db = AuthDB::open(&db_path).unwrap();
            db.set_room_kv("VPS1/warno-server1", "password", "mutated_after");
            assert_eq!(
                db.get_room_kv_all("password")
                    .get("VPS1/warno-server1")
                    .map(String::as_str),
                Some("mutated_after")
            );
        }
        // 清理 WAL/SHM 后恢复备份文件
        let _ = std::fs::remove_file(dir.path().join("warno_web.db-wal"));
        let _ = std::fs::remove_file(dir.path().join("warno_web.db-shm"));
        std::fs::copy(&bak_path, &db_path).unwrap();

        let restored = AuthDB::open(&db_path).unwrap();
        assert_eq!(
            restored
                .get_room_kv_all("password")
                .get("VPS1/warno-server1")
                .map(String::as_str),
            Some("secret_before")
        );
        let auth_u = restored
            .authenticate("compat_admin", "CompatPass#2026")
            .unwrap();
        assert_eq!(auth_u.username, "compat_admin");
        let snaps = restored.list_snapshots("", "", 10).unwrap();
        assert_eq!(snaps.len(), 1);
    }

    #[test]
    fn checkpoint_passive_and_truncate_preserve_data_on_temp_db() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("warno_web.db");
        let db = AuthDB::open(&db_path).unwrap();
        db.set_room_kv("VPS1/warno-server1", "password", "secret_passive");
        let (busy_p, _log_p, _ckpt_p) = db.checkpoint_passive().unwrap();
        assert_eq!(busy_p, 0);
        assert_eq!(
            db.get_room_kv_all("password")
                .get("VPS1/warno-server1")
                .map(String::as_str),
            Some("secret_passive")
        );

        db.set_room_kv("VPS1/warno-server1", "password", "secret_truncate");
        let (busy_t, _log_t, _ckpt_t) = db.checkpoint_truncate().unwrap();
        assert_eq!(busy_t, 0);
        drop(db);

        let reopened = AuthDB::open(&db_path).unwrap();
        assert_eq!(
            reopened
                .get_room_kv_all("password")
                .get("VPS1/warno-server1")
                .map(String::as_str),
            Some("secret_truncate")
        );
        assert_eq!(reopened.integrity_check().unwrap(), "ok");
    }

    #[test]
    fn allowed_rooms_is_fail_closed_on_empty_and_corrupt_json() {
        // 1) 非超管提交空房间列表必须被拒绝，严禁静默提权为 ["*"]；支持多节点 site/room 格式并拒绝路径穿越
        assert!(normalize_rooms(&[], "admin").is_err());
        assert!(normalize_rooms(&[], "moderator").is_err());
        assert!(normalize_rooms(&[], "viewer").is_err());
        assert_eq!(normalize_rooms(&[], "superadmin").unwrap(), vec!["*"]);
        assert_eq!(
            normalize_rooms(
                &["VPS1/warno-server1".into(), "warno-server2".into()],
                "admin"
            )
            .unwrap(),
            vec!["VPS1/warno-server1", "warno-server2"]
        );
        assert!(normalize_rooms(&["VPS1/..".into()], "admin").is_err());
        assert!(normalize_rooms(&["VPS1/*".into()], "admin").is_err());
        assert!(normalize_rooms(&["a/b/c".into()], "admin").is_err());

        // 2) 数据库里 allowed_rooms / permissions JSON 损坏时，普通管理员必须 fail-closed（0 房间 / 无权限）
        let db = AuthDB::open_in_memory().unwrap();
        db.create_user(CreateUserInput {
            username: "root_sa".into(),
            password: "Password!1".into(),
            role: "superadmin".into(),
            display_name: "Root".into(),
            permissions: None,
            allowed_rooms: None,
            enabled: true,
            created_by: "test".into(),
        })
        .unwrap();
        db.create_user(CreateUserInput {
            username: "sub_admin".into(),
            password: "Password!1".into(),
            role: "admin".into(),
            display_name: "Sub".into(),
            permissions: Some(vec!["view".into(), "ban".into()]),
            allowed_rooms: Some(vec!["VPS1/warno-server1".into()]),
            enabled: true,
            created_by: "test".into(),
        })
        .unwrap();

        {
            let conn = lock_unpoisoned(&db.conn);
            conn.execute(
                "UPDATE users SET allowed_rooms='{corrupt_json' WHERE username='sub_admin'",
                [],
            )
            .unwrap();
            conn.execute(
                "UPDATE users SET allowed_rooms='{corrupt_json' WHERE username='root_sa'",
                [],
            )
            .unwrap();
        }

        let sub = db.get_user("sub_admin").unwrap().unwrap();
        assert!(sub.allowed_rooms.is_empty());
        assert!(!sub.can("view", Some("VPS1/warno-server1")));
        assert!(!sub.can("ban", Some("VPS1/warno-server1")));

        let root = db.get_user("root_sa").unwrap().unwrap();
        assert_eq!(root.allowed_rooms, vec!["*"]);
        assert!(root.can("ban", Some("VPS1/warno-server1")));

        // 快照导出同样不得把损坏 JSON 放大为 ["*"]
        let snap = db.export_users_snapshot().unwrap();
        let sub_snap = snap["users"]
            .as_array()
            .unwrap()
            .iter()
            .find(|u| u["username"] == "sub_admin")
            .unwrap();
        assert_eq!(sub_snap["allowed_rooms"], json!([]));
    }

    #[test]
    fn create_user_omitted_allowed_rooms_is_fail_closed_for_non_superadmin() {
        let db = AuthDB::open_in_memory().unwrap();
        for role in ["admin", "moderator", "viewer"] {
            let uname = format!("u_{role}");
            let res = db.create_user(CreateUserInput {
                username: uname.clone(),
                password: "Password!1".into(),
                role: role.into(),
                display_name: "Test".into(),
                permissions: None,
                allowed_rooms: None,
                enabled: true,
                created_by: "test".into(),
            });
            assert!(
                res.is_err(),
                "role {role} must reject omitted allowed_rooms"
            );
            assert!(db.get_user(&uname).unwrap().is_none());
        }

        let sa = db
            .create_user(CreateUserInput {
                username: "sa_omitted".into(),
                password: "Password!1".into(),
                role: "superadmin".into(),
                display_name: "SA".into(),
                permissions: None,
                allowed_rooms: None,
                enabled: true,
                created_by: "test".into(),
            })
            .unwrap();
        assert_eq!(sa.allowed_rooms, vec!["*"]);
    }

    #[test]
    fn apply_users_snapshot_deletes_removed_users_and_revokes_changed_sessions() {
        let db = AuthDB::open_in_memory().unwrap();
        db.create_user(CreateUserInput {
            username: "owner".into(),
            password: "Password!1".into(),
            role: "superadmin".into(),
            display_name: "Owner".into(),
            permissions: None,
            allowed_rooms: None,
            enabled: true,
            created_by: "test".into(),
        })
        .unwrap();
        db.create_user(CreateUserInput {
            username: "mod1".into(),
            password: "Password!1".into(),
            role: "moderator".into(),
            display_name: "Mod1".into(),
            permissions: Some(vec!["view".into(), "ban".into()]),
            allowed_rooms: Some(vec!["VPS1/warno-server1".into()]),
            enabled: true,
            created_by: "owner".into(),
        })
        .unwrap();

        let snap = db.export_users_snapshot().unwrap();

        // 快照之后：新建未授权账号 rogue、并给 mod1 改密提权
        db.create_user(CreateUserInput {
            username: "rogue".into(),
            password: "Password!1".into(),
            role: "admin".into(),
            display_name: "Rogue".into(),
            permissions: Some(vec!["view".into(), "ban".into()]),
            allowed_rooms: Some(vec!["*".into()]),
            enabled: true,
            created_by: "owner".into(),
        })
        .unwrap();
        db.update_user(
            "mod1",
            UpdateUserInput {
                display_name: None,
                role: Some("admin".into()),
                permissions: Some(vec!["view".into(), "ban".into(), "config_edit".into()]),
                allowed_rooms: Some(vec!["*".into()]),
                enabled: None,
                password: Some("Password!2".into()),
            },
        )
        .unwrap();

        let (owner_tok, _) = db.create_session("owner", "127.0.0.1", "ua").unwrap();
        let (mod_tok, _) = db.create_session("mod1", "127.0.0.1", "ua").unwrap();
        let (rogue_tok, _) = db.create_session("rogue", "127.0.0.1", "ua").unwrap();

        let res = db.apply_users_snapshot(&snap, "owner").unwrap();
        assert_eq!(res["restored"], 2);
        assert_eq!(res["deleted"], 1);
        assert_eq!(res["revoked_sessions"], 2);

        // rogue 已彻底删除且会话失效；mod1 恢复旧角色且会话被吊销；未变动的 owner 保持登录
        assert!(db.get_user("rogue").unwrap().is_none());
        assert!(db.verify_session(&rogue_tok, false).is_none());
        assert!(db.verify_session(&mod_tok, false).is_none());
        assert!(db.verify_session(&owner_tok, false).is_some());
        let mod_after = db.get_user("mod1").unwrap().unwrap();
        assert_eq!(mod_after.role, "moderator");
        assert_eq!(mod_after.allowed_rooms, vec!["VPS1/warno-server1"]);

        // 缺少 pw_hash、重复用户名、损坏非超管条目、降级操作者、缺失 enabled 均必须整体拒绝（不得静默跳过删号或自锁）
        let bad_snap = json!({
            "users": [
                { "username": "owner", "role": "superadmin", "pw_hash": "", "permissions": ["view"], "allowed_rooms": ["*"], "enabled": true }
            ]
        });
        assert!(db.apply_users_snapshot(&bad_snap, "owner").is_err());

        let owner_hash = snap["users"][1]["pw_hash"].as_str().unwrap_or("");
        let owner_hash = if owner_hash.is_empty() {
            snap["users"][0]["pw_hash"].as_str().unwrap()
        } else {
            owner_hash
        };
        // 1) 重复用户名（先超管后禁用 viewer）必须被拒绝，不能绕过超管校验
        let dup_snap = json!({
            "users": [
                { "username": "owner", "role": "superadmin", "pw_hash": owner_hash, "permissions": ["view"], "allowed_rooms": ["*"], "enabled": true },
                { "username": " owner ", "role": "viewer", "pw_hash": owner_hash, "permissions": ["view"], "allowed_rooms": ["*"], "enabled": false }
            ]
        });
        assert!(db.apply_users_snapshot(&dup_snap, "owner").is_err());

        // 2) 非超管条目缺少 pw_hash 必须整份拒绝，不能静默跳过并把原 mod1 删掉
        let corrupt_mod_snap = json!({
            "users": [
                { "username": "owner", "role": "superadmin", "pw_hash": owner_hash, "permissions": ["view"], "allowed_rooms": ["*"], "enabled": true },
                { "username": "mod1", "role": "moderator", "pw_hash": "", "permissions": ["view"], "allowed_rooms": ["VPS1/warno-server1"], "enabled": true }
            ]
        });
        assert!(db.apply_users_snapshot(&corrupt_mod_snap, "owner").is_err());
        assert!(db.get_user("mod1").unwrap().is_some());

        // 3) 快照把当前操作者降级或禁用必须被拒绝（防止自锁）
        let demote_actor_snap = json!({
            "users": [
                { "username": "backup_sa", "role": "superadmin", "pw_hash": owner_hash, "permissions": ["view"], "allowed_rooms": ["*"], "enabled": true },
                { "username": "owner", "role": "viewer", "pw_hash": owner_hash, "permissions": ["view"], "allowed_rooms": ["*"], "enabled": true }
            ]
        });
        assert!(
            db.apply_users_snapshot(&demote_actor_snap, "owner")
                .is_err()
        );

        // 4) 缺少 enabled 字段或非法用户名必须被拒绝
        let missing_enabled_snap = json!({
            "users": [
                { "username": "owner", "role": "superadmin", "pw_hash": owner_hash, "permissions": ["view"], "allowed_rooms": ["*"] }
            ]
        });
        assert!(
            db.apply_users_snapshot(&missing_enabled_snap, "owner")
                .is_err()
        );

        let bad_uname_snap = json!({
            "users": [
                { "username": "owner", "role": "superadmin", "pw_hash": owner_hash, "permissions": ["view"], "allowed_rooms": ["*"], "enabled": true },
                { "username": "bad user/name", "role": "viewer", "pw_hash": owner_hash, "permissions": ["view"], "allowed_rooms": ["*"], "enabled": true }
            ]
        });
        assert!(db.apply_users_snapshot(&bad_uname_snap, "owner").is_err());
    }
}
