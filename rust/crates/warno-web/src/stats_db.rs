//! 独立统计与玩家身份证档案库（`warno_stats.db`，与 `warno_web.db` 物理隔离，SQLite WAL + 90 天滚动清理）。
//! 极简克制设计：
//! - 玩家档案以 `eugnet_id` + `steam64` 双身份证绑定，仅沉淀当前名/历史曾用名马甲、玩过的师团、
//!   首次与最后来过时间、以及有效封禁的时间/原因/倒计时（不记踢人/封禁次数，不记最后房间）；
//! - 玩家历史 IP 仅对 `admin/superadmin` 开放，普通登录用户自动脱敏剥离。

use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::Mutex;
use warno_core::sync_util::lock_unpoisoned;

use crate::db::{LegacyBanRecord, LegacyPlayerProfile, now_epoch};

pub const DEFAULT_RETENTION_DAYS: u64 = 90;
pub const MAX_NEW_DECKS_PER_PLAYER_DAY: i64 = 50;
pub const MAX_TOTAL_PLAYER_DECKS: i64 = 200_000;
const MAX_DECK_CODE_LEN: usize = 4096;
const MAX_ALIASES_PER_PLAYER: usize = 30;
const MAX_DIVISIONS_PER_PLAYER: usize = 120;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AliasRecord {
    pub name: String,
    pub first_at: f64,
    pub last_at: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DivisionRecord {
    pub name: String,
    pub count: u64,
    pub last_at: f64,
}

#[derive(Debug, Clone)]
pub struct PlayerSighting<'a> {
    pub eugnet_id: &'a str,
    pub steam64: &'a str,
    pub name: &'a str,
    pub ip: &'a str,
    pub division_id: Option<u32>,
    pub division_name: &'a str,
    pub seen_at: f64,
}

#[derive(Debug, Clone)]
pub struct MatchRecordInput {
    pub room_id: String,
    pub map: String,
    pub started_at: f64,
    pub ended_at: f64,
    pub peak_players: i64,
    pub divisions: Vec<u32>,
    pub db_timeout: bool,
}

pub struct StatsDB {
    conn: Mutex<Connection>,
}

impl StatsDB {
    pub fn open(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).map_err(|e| format!("创建统计库目录失败: {e}"))?;
        }
        let conn = Connection::open(path).map_err(|e| format!("打开统计库失败: {e}"))?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=NORMAL;
             PRAGMA auto_vacuum=INCREMENTAL;
             PRAGMA busy_timeout=5000;
             PRAGMA journal_size_limit=4194304;",
        )
        .map_err(|e| format!("初始化统计库 PRAGMA 失败: {e}"))?;

        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS players_profile (
                eugnet_id TEXT PRIMARY KEY,
                steam64 TEXT NOT NULL DEFAULT '',
                current_name TEXT NOT NULL DEFAULT '',
                aliases_json TEXT NOT NULL DEFAULT '[]',
                divisions_json TEXT NOT NULL DEFAULT '{}',
                first_seen_at REAL NOT NULL,
                last_seen_at REAL NOT NULL,
                last_ip TEXT NOT NULL DEFAULT '',
                ban_at REAL,
                ban_until REAL,
                ban_reason TEXT NOT NULL DEFAULT ''
            );
            CREATE INDEX IF NOT EXISTS idx_players_steam64 ON players_profile(steam64);
            CREATE INDEX IF NOT EXISTS idx_players_last_seen ON players_profile(last_seen_at DESC);

            CREATE TABLE IF NOT EXISTS match_history (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                room_id TEXT NOT NULL,
                map TEXT NOT NULL,
                started_at REAL NOT NULL,
                ended_at REAL NOT NULL,
                duration_s INTEGER NOT NULL,
                peak_players INTEGER NOT NULL,
                divisions_json TEXT NOT NULL DEFAULT '[]',
                db_timeout INTEGER NOT NULL DEFAULT 0
            );
            CREATE INDEX IF NOT EXISTS idx_match_ended ON match_history(ended_at DESC);

            CREATE TABLE IF NOT EXISTS occupancy_samples (
                ts REAL PRIMARY KEY,
                online_players INTEGER NOT NULL,
                active_rooms INTEGER NOT NULL,
                total_rooms INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS steam_avatars (
                steam64 TEXT PRIMARY KEY,
                avatar_url TEXT NOT NULL,
                fetched_at REAL NOT NULL
            );

            CREATE TABLE IF NOT EXISTS player_decks (
                eugnet_id TEXT NOT NULL,
                deck_code TEXT NOT NULL,
                division_id INTEGER,
                division_name TEXT NOT NULL DEFAULT '',
                room_id TEXT NOT NULL DEFAULT '',
                first_seen_at REAL NOT NULL,
                last_seen_at REAL NOT NULL,
                seen_count INTEGER NOT NULL DEFAULT 1,
                PRIMARY KEY (eugnet_id, deck_code)
            );
            CREATE INDEX IF NOT EXISTS idx_player_decks_eid_seen
                ON player_decks(eugnet_id, last_seen_at DESC);
            CREATE INDEX IF NOT EXISTS idx_player_decks_seen
                ON player_decks(last_seen_at);",
        )
        .map_err(|e| format!("初始化统计表失败: {e}"))?;

        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    pub fn checkpoint_passive(&self) -> Result<(i64, i64, i64), String> {
        let conn = lock_unpoisoned(&self.conn);
        conn.query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .map_err(|e| format!("统计库 wal_checkpoint(PASSIVE) 失败: {e}"))
    }

    pub fn checkpoint_truncate(&self) -> Result<(i64, i64, i64), String> {
        let conn = lock_unpoisoned(&self.conn);
        conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .map_err(|e| format!("统计库 wal_checkpoint(TRUNCATE) 失败: {e}"))
    }

    pub fn open_in_memory() -> Result<Self, String> {
        let conn = Connection::open_in_memory().map_err(|e| format!("创建内存统计库失败: {e}"))?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS players_profile (
                eugnet_id TEXT PRIMARY KEY,
                steam64 TEXT NOT NULL DEFAULT '',
                current_name TEXT NOT NULL DEFAULT '',
                aliases_json TEXT NOT NULL DEFAULT '[]',
                divisions_json TEXT NOT NULL DEFAULT '{}',
                first_seen_at REAL NOT NULL,
                last_seen_at REAL NOT NULL,
                last_ip TEXT NOT NULL DEFAULT '',
                ban_at REAL,
                ban_until REAL,
                ban_reason TEXT NOT NULL DEFAULT ''
            );
            CREATE TABLE IF NOT EXISTS match_history (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                room_id TEXT NOT NULL,
                map TEXT NOT NULL,
                started_at REAL NOT NULL,
                ended_at REAL NOT NULL,
                duration_s INTEGER NOT NULL,
                peak_players INTEGER NOT NULL,
                divisions_json TEXT NOT NULL DEFAULT '[]',
                db_timeout INTEGER NOT NULL DEFAULT 0
            );
            CREATE TABLE IF NOT EXISTS occupancy_samples (
                ts REAL PRIMARY KEY,
                online_players INTEGER NOT NULL,
                active_rooms INTEGER NOT NULL,
                total_rooms INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS steam_avatars (
                steam64 TEXT PRIMARY KEY,
                avatar_url TEXT NOT NULL,
                fetched_at REAL NOT NULL
            );

            CREATE TABLE IF NOT EXISTS player_decks (
                eugnet_id TEXT NOT NULL,
                deck_code TEXT NOT NULL,
                division_id INTEGER,
                division_name TEXT NOT NULL DEFAULT '',
                room_id TEXT NOT NULL DEFAULT '',
                first_seen_at REAL NOT NULL,
                last_seen_at REAL NOT NULL,
                seen_count INTEGER NOT NULL DEFAULT 1,
                PRIMARY KEY (eugnet_id, deck_code)
            );
            CREATE INDEX IF NOT EXISTS idx_player_decks_eid_seen
                ON player_decks(eugnet_id, last_seen_at DESC);
            CREATE INDEX IF NOT EXISTS idx_player_decks_seen
                ON player_decks(last_seen_at);",
        )
        .map_err(|e| format!("初始化内存统计表失败: {e}"))?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    pub fn upsert_steam_avatar(
        &self,
        steam64: &str,
        avatar_url: &str,
        fetched_at: f64,
    ) -> Result<(), String> {
        let sid = steam64.trim();
        let url = avatar_url.trim();
        if sid.is_empty() || url.is_empty() {
            return Ok(());
        }
        let conn = lock_unpoisoned(&self.conn);
        conn.execute(
            "INSERT INTO steam_avatars (steam64, avatar_url, fetched_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(steam64) DO UPDATE SET
                avatar_url = excluded.avatar_url,
                fetched_at = excluded.fetched_at",
            params![sid, url, fetched_at],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn get_steam_avatars(&self, steam64s: &[String]) -> HashMap<String, (String, f64)> {
        let mut out = HashMap::new();
        if steam64s.is_empty() {
            return out;
        }
        let conn = lock_unpoisoned(&self.conn);
        let Ok(mut stmt) =
            conn.prepare("SELECT avatar_url, fetched_at FROM steam_avatars WHERE steam64 = ?1")
        else {
            return out;
        };
        for sid in steam64s {
            if let Ok(Some(pair)) = stmt
                .query_row(params![sid], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?))
                })
                .optional()
            {
                out.insert(sid.clone(), pair);
            }
        }
        out
    }

    /// 按 EugNet ID 批量补全封禁列表所需档案详情（steam64 / current_name / avatar_url）。
    pub fn lookup_profiles_by_eugnet(&self, eids: &[String]) -> HashMap<String, Value> {
        let mut out = HashMap::new();
        if eids.is_empty() {
            return out;
        }
        let conn = lock_unpoisoned(&self.conn);
        let Ok(mut stmt) = conn.prepare(
            "SELECT p.eugnet_id, p.steam64, p.current_name, COALESCE(a.avatar_url, '')
             FROM players_profile p
             LEFT JOIN steam_avatars a ON p.steam64 != '' AND a.steam64 = p.steam64
             WHERE p.eugnet_id = ?1",
        ) else {
            return out;
        };
        for eid in eids {
            if let Ok(Some((id, s64, name, avatar))) = stmt
                .query_row(params![eid], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                    ))
                })
                .optional()
            {
                out.insert(
                    id,
                    json!({
                        "steam_id": s64,
                        "last_name": name,
                        "avatar_url": avatar,
                    }),
                );
            }
        }
        out
    }

    pub fn record_player_sighting(&self, s: &PlayerSighting<'_>) -> Result<(), String> {
        let eid = s.eugnet_id.trim();
        if eid.is_empty() {
            return Ok(());
        }
        let steam64 = s.steam64.trim();
        let name = s.name.trim();
        let ip = s.ip.trim();
        let seen_at = if s.seen_at > 0.0 {
            s.seen_at
        } else {
            now_epoch()
        };

        let conn = lock_unpoisoned(&self.conn);
        let existing: Option<(String, String, String, String, f64, String)> = conn
            .query_row(
                "SELECT steam64, current_name, aliases_json, divisions_json, first_seen_at, last_ip
                 FROM players_profile WHERE eugnet_id = ?1",
                params![eid],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                    ))
                },
            )
            .optional()
            .map_err(|e| e.to_string())?;

        let (old_steam, old_name, old_aliases_json, old_divs_json, first_seen, old_ip) = existing
            .unwrap_or_else(|| {
                (
                    String::new(),
                    String::new(),
                    "[]".to_string(),
                    "{}".to_string(),
                    seen_at,
                    String::new(),
                )
            });

        let new_steam = if !steam64.is_empty() {
            steam64.to_string()
        } else {
            old_steam
        };
        let new_name = if !name.is_empty() {
            name.to_string()
        } else {
            old_name
        };
        let new_ip = if !ip.is_empty() {
            ip.to_string()
        } else {
            old_ip
        };

        let mut aliases: Vec<AliasRecord> =
            serde_json::from_str(&old_aliases_json).unwrap_or_default();
        if !name.is_empty() {
            if let Some(rec) = aliases.iter_mut().find(|a| a.name == name) {
                rec.last_at = rec.last_at.max(seen_at);
            } else {
                aliases.push(AliasRecord {
                    name: name.to_string(),
                    first_at: seen_at,
                    last_at: seen_at,
                });
                aliases.sort_by(|a, b| {
                    b.last_at
                        .partial_cmp(&a.last_at)
                        .unwrap_or(std::cmp::Ordering::Equal)
                });
                if aliases.len() > MAX_ALIASES_PER_PLAYER {
                    aliases.truncate(MAX_ALIASES_PER_PLAYER);
                }
            }
        }

        let mut divs: BTreeMap<String, DivisionRecord> =
            serde_json::from_str(&old_divs_json).unwrap_or_default();
        if let Some(div_id) = s.division_id {
            let key = div_id.to_string();
            let entry = divs.entry(key).or_insert_with(|| DivisionRecord {
                name: if s.division_name.is_empty() {
                    format!("Division #{div_id}")
                } else {
                    s.division_name.to_string()
                },
                count: 0,
                last_at: 0.0,
            });
            if !s.division_name.is_empty() {
                entry.name = s.division_name.to_string();
            }
            // 同一个师 10 分钟内重复采样不虚增次数，防止单局轮询刷高计数
            if seen_at - entry.last_at >= 600.0 || entry.count == 0 {
                entry.count = entry.count.saturating_add(1);
            }
            entry.last_at = entry.last_at.max(seen_at);
            if divs.len() > MAX_DIVISIONS_PER_PLAYER
                && let Some(oldest_key) = divs
                    .iter()
                    .min_by(|a, b| {
                        a.1.last_at
                            .partial_cmp(&b.1.last_at)
                            .unwrap_or(std::cmp::Ordering::Equal)
                    })
                    .map(|(k, _)| k.clone())
            {
                divs.remove(&oldest_key);
            }
        }

        let aliases_str = serde_json::to_string(&aliases).unwrap_or_else(|_| "[]".to_string());
        let divs_str = serde_json::to_string(&divs).unwrap_or_else(|_| "{}".to_string());

        conn.execute(
            "INSERT INTO players_profile
                (eugnet_id, steam64, current_name, aliases_json, divisions_json, first_seen_at, last_seen_at, last_ip)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(eugnet_id) DO UPDATE SET
                steam64 = excluded.steam64,
                current_name = excluded.current_name,
                aliases_json = excluded.aliases_json,
                divisions_json = excluded.divisions_json,
                first_seen_at = MIN(players_profile.first_seen_at, excluded.first_seen_at),
                last_seen_at = MAX(players_profile.last_seen_at, excluded.last_seen_at),
                last_ip = excluded.last_ip",
            params![
                eid,
                new_steam,
                new_name,
                aliases_str,
                divs_str,
                first_seen,
                seen_at,
                new_ip
            ],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// 记录当前有效封禁状态（只留被封时间、到期时间与原因，不累记封禁次数）。
    pub fn record_ban(
        &self,
        eugnet_id: &str,
        ban_at: f64,
        ban_until: Option<f64>,
        reason: &str,
    ) -> Result<(), String> {
        let eid = eugnet_id.trim();
        if eid.is_empty() {
            return Ok(());
        }
        let now = if ban_at > 0.0 { ban_at } else { now_epoch() };
        let conn = lock_unpoisoned(&self.conn);
        conn.execute(
            "INSERT INTO players_profile
                (eugnet_id, first_seen_at, last_seen_at, ban_at, ban_until, ban_reason)
             VALUES (?1, ?2, ?2, ?3, ?4, ?5)
             ON CONFLICT(eugnet_id) DO UPDATE SET
                ban_at = excluded.ban_at,
                ban_until = excluded.ban_until,
                ban_reason = excluded.ban_reason",
            params![eid, now, now, ban_until, reason.trim()],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn clear_ban(&self, eugnet_id: &str) -> Result<(), String> {
        let eid = eugnet_id.trim();
        if eid.is_empty() {
            return Ok(());
        }
        let conn = lock_unpoisoned(&self.conn);
        conn.execute(
            "UPDATE players_profile SET ban_at = NULL, ban_until = NULL, ban_reason = '' WHERE eugnet_id = ?1",
            params![eid],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// 启动时一次性迁移老 `warno_web.db` 的玩家档案（双 ID + 曾用名）与封禁记录，不覆盖已有更丰富字段。
    pub fn import_legacy_data(
        &self,
        profiles: &[LegacyPlayerProfile],
        bans: &[LegacyBanRecord],
    ) -> Result<(usize, usize), String> {
        let now = now_epoch();
        let mut conn = lock_unpoisoned(&self.conn);
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        let mut prof_n = 0usize;
        for p in profiles {
            let eid = p.player_id.trim();
            if eid.is_empty() {
                continue;
            }
            let mut aliases = Vec::new();
            let orig = p.original_name.trim();
            let last = p.last_name.trim();
            let cur = if !last.is_empty() { last } else { orig };
            let first_ts = if p.first_seen > 0.0 {
                p.first_seen
            } else {
                now
            };
            let last_ts = if p.last_seen > 0.0 {
                p.last_seen
            } else {
                first_ts
            };
            if !cur.is_empty() {
                aliases.push(AliasRecord {
                    name: cur.to_string(),
                    first_at: first_ts,
                    last_at: last_ts,
                });
            }
            if !orig.is_empty() && orig != cur {
                aliases.push(AliasRecord {
                    name: orig.to_string(),
                    first_at: first_ts,
                    last_at: first_ts,
                });
            }
            let aliases_str = serde_json::to_string(&aliases).unwrap_or_else(|_| "[]".to_string());
            let _ = tx.execute(
                "INSERT INTO players_profile
                    (eugnet_id, steam64, current_name, aliases_json, divisions_json, first_seen_at, last_seen_at, last_ip)
                 VALUES (?1, ?2, ?3, ?4, '{}', ?5, ?6, '')
                 ON CONFLICT(eugnet_id) DO UPDATE SET
                    steam64 = CASE WHEN players_profile.steam64 = '' THEN excluded.steam64 ELSE players_profile.steam64 END,
                    current_name = CASE WHEN players_profile.current_name = '' THEN excluded.current_name ELSE players_profile.current_name END,
                    aliases_json = CASE WHEN players_profile.aliases_json = '[]' THEN excluded.aliases_json ELSE players_profile.aliases_json END,
                    first_seen_at = MIN(players_profile.first_seen_at, excluded.first_seen_at)",
                params![eid, p.steam_id.trim(), cur, aliases_str, first_ts, last_ts],
            );
            prof_n += 1;
        }

        let mut ban_n = 0usize;
        for b in bans {
            let eid = b.player_id.trim();
            if eid.is_empty() {
                continue;
            }
            // 仅导入仍有效或永久的封禁
            let ban_until: Option<f64> = if b.expires_at <= 0 || b.expires_at >= 2_147_483_647 {
                None
            } else {
                let ts = b.expires_at as f64;
                if ts <= now {
                    continue;
                }
                Some(ts)
            };
            let cur = if !b.last_name.trim().is_empty() {
                b.last_name.trim()
            } else {
                b.original_name.trim()
            };
            let bat = if b.banned_at > 0.0 { b.banned_at } else { now };
            let _ = tx.execute(
                "INSERT INTO players_profile
                    (eugnet_id, steam64, current_name, first_seen_at, last_seen_at, ban_at, ban_until, ban_reason)
                 VALUES (?1, ?2, ?3, ?4, ?4, ?4, ?5, ?6)
                 ON CONFLICT(eugnet_id) DO UPDATE SET
                    steam64 = CASE WHEN players_profile.steam64 = '' THEN excluded.steam64 ELSE players_profile.steam64 END,
                    current_name = CASE WHEN players_profile.current_name = '' THEN excluded.current_name ELSE players_profile.current_name END,
                    ban_at = COALESCE(players_profile.ban_at, excluded.ban_at),
                    ban_until = excluded.ban_until,
                    ban_reason = CASE WHEN players_profile.ban_reason = '' THEN excluded.ban_reason ELSE players_profile.ban_reason END",
                params![eid, b.steam_id.trim(), cur, bat, ban_until, b.reason.trim()],
            );
            ban_n += 1;
        }
        tx.commit().map_err(|e| e.to_string())?;
        Ok((prof_n, ban_n))
    }

    /// 同步房间 `banned_clients.ini` 里的有效封禁（即使玩家从未在本服留下历史档案，也完整写入并在「仅封禁中」显示）。
    pub fn upsert_active_ban_from_ini(
        &self,
        eugnet_id: &str,
        expires_at: Option<f64>,
        fallback_reason: &str,
    ) -> Result<(), String> {
        let eid = eugnet_id.trim();
        if eid.is_empty() {
            return Ok(());
        }
        let now = now_epoch();
        if let Some(u) = expires_at
            && u <= now
        {
            return Ok(());
        }
        let conn = lock_unpoisoned(&self.conn);
        conn.execute(
            "INSERT INTO players_profile
                (eugnet_id, first_seen_at, last_seen_at, ban_at, ban_until, ban_reason)
             VALUES (?1, ?2, ?2, ?2, ?3, ?4)
             ON CONFLICT(eugnet_id) DO UPDATE SET
                ban_at = COALESCE(players_profile.ban_at, excluded.ban_at),
                ban_until = CASE
                    WHEN players_profile.ban_until IS NULL AND players_profile.ban_at IS NOT NULL THEN NULL
                    WHEN excluded.ban_until IS NULL THEN NULL
                    ELSE MAX(COALESCE(players_profile.ban_until, 0), excluded.ban_until)
                END,
                ban_reason = CASE WHEN players_profile.ban_reason = '' THEN excluded.ban_reason ELSE players_profile.ban_reason END",
            params![eid, now, expires_at, fallback_reason.trim()],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn search_players(
        &self,
        query: &str,
        division_filter: Option<u32>,
        limit: i64,
        offset: i64,
        include_ip: bool,
        ban_only: bool,
    ) -> Result<Value, String> {
        let lim = limit.clamp(1, 200);
        let off = offset.max(0);
        let q = query.trim();
        let now = now_epoch();

        let conn = lock_unpoisoned(&self.conn);
        let mut items = Vec::new();

        let like = format!("%{q}%");
        let order_col = if ban_only {
            "COALESCE(p.ban_at, p.last_seen_at) DESC"
        } else {
            "p.last_seen_at DESC"
        };

        let mut conds: Vec<String> = Vec::new();
        let mut where_params: Vec<SqlValue> = Vec::new();
        if ban_only {
            conds.push(
                "p.ban_at IS NOT NULL AND (p.ban_until IS NULL OR p.ban_until > ?)".to_string(),
            );
            where_params.push(SqlValue::Real(now));
        } else {
            conds.push("1 = 1".to_string());
        }
        if !q.is_empty() {
            conds.push(
                "(p.eugnet_id LIKE ? OR p.steam64 LIKE ? OR p.current_name LIKE ? COLLATE NOCASE OR p.aliases_json LIKE ? COLLATE NOCASE)"
                    .to_string(),
            );
            for _ in 0..4 {
                where_params.push(SqlValue::Text(like.clone()));
            }
        }
        if let Some(div_id) = division_filter {
            conds.push("json_extract(p.divisions_json, ?) IS NOT NULL".to_string());
            where_params.push(SqlValue::Text(format!("$.\"{div_id}\"")));
        }
        let where_sql = conds.join(" AND ");
        let sql = format!(
            "SELECT p.eugnet_id, p.steam64, p.current_name, p.aliases_json, p.divisions_json,
                    p.first_seen_at, p.last_seen_at, p.last_ip, p.ban_at, p.ban_until, p.ban_reason,
                    COALESCE(a.avatar_url, '')
             FROM players_profile p
             LEFT JOIN steam_avatars a ON p.steam64 != '' AND a.steam64 = p.steam64
             WHERE {where_sql}
             ORDER BY {order_col}
             LIMIT ? OFFSET ?"
        );
        let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;

        let map_row = |row: &rusqlite::Row<'_>| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, f64>(5)?,
                row.get::<_, f64>(6)?,
                row.get::<_, String>(7)?,
                row.get::<_, Option<f64>>(8)?,
                row.get::<_, Option<f64>>(9)?,
                row.get::<_, String>(10)?,
                row.get::<_, String>(11)?,
            ))
        };

        let mut list_params = where_params.clone();
        list_params.push(SqlValue::Integer(lim));
        list_params.push(SqlValue::Integer(off));
        let raw_rows: Vec<_> = stmt
            .query_map(rusqlite::params_from_iter(list_params.iter()), map_row)
            .map_err(|e| e.to_string())?
            .filter_map(Result::ok)
            .collect();

        for (
            eid,
            steam64,
            cur_name,
            aliases_json,
            divs_json,
            first_seen,
            last_seen,
            last_ip,
            ban_at,
            ban_until,
            ban_reason,
            avatar_url,
        ) in raw_rows
        {
            let aliases: Vec<AliasRecord> = serde_json::from_str(&aliases_json).unwrap_or_default();
            let divs_map: BTreeMap<String, DivisionRecord> =
                serde_json::from_str(&divs_json).unwrap_or_default();

            let mut divisions_list: Vec<Value> = divs_map
                .into_iter()
                .map(|(k, v)| {
                    json!({
                        "id": k.parse::<u32>().unwrap_or(0),
                        "name": v.name,
                        "count": v.count,
                        "last_at": v.last_at,
                    })
                })
                .collect();
            divisions_list.sort_by(|a, b| {
                b["last_at"]
                    .as_f64()
                    .unwrap_or(0.0)
                    .partial_cmp(&a["last_at"].as_f64().unwrap_or(0.0))
                    .unwrap_or(std::cmp::Ordering::Equal)
            });

            let ban_val = ban_at.map(|bat| {
                let (active, remaining_s) = match ban_until {
                    Some(until) => {
                        let rem = (until - now).max(0.0).round() as u64;
                        (rem > 0, Some(rem))
                    }
                    None => (true, None),
                };
                json!({
                    "at": bat,
                    "until": ban_until,
                    "reason": ban_reason,
                    "active": active,
                    "remaining_s": remaining_s,
                })
            });

            let mut obj = json!({
                "eugnet_id": eid,
                "steam64": steam64,
                "current_name": cur_name,
                "avatar_url": avatar_url,
                "aliases": aliases,
                "divisions": divisions_list,
                "first_seen_at": first_seen,
                "last_seen_at": last_seen,
                "ban": ban_val,
            });
            if include_ip {
                obj["last_ip"] = json!(last_ip);
            }
            items.push(obj);
        }

        let count_sql = format!("SELECT COUNT(*) FROM players_profile p WHERE {where_sql}");
        let total_players: i64 = conn
            .query_row(
                &count_sql,
                rusqlite::params_from_iter(where_params.iter()),
                |r| r.get(0),
            )
            .unwrap_or(0);

        Ok(json!({
            "ok": true,
            "total_players": total_players,
            "items": items,
        }))
    }

    pub fn record_match(&self, m: &MatchRecordInput) -> Result<(), String> {
        let dur = (m.ended_at - m.started_at).max(0.0).round() as i64;
        let divs_json = serde_json::to_string(&m.divisions).unwrap_or_else(|_| "[]".to_string());
        let conn = lock_unpoisoned(&self.conn);
        conn.execute(
            "INSERT INTO match_history
                (room_id, map, started_at, ended_at, duration_s, peak_players, divisions_json, db_timeout)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                m.room_id,
                m.map,
                m.started_at,
                m.ended_at,
                dur,
                m.peak_players,
                divs_json,
                i64::from(m.db_timeout),
            ],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn recent_matches(&self, room_filter: &str, limit: i64) -> Result<Vec<Value>, String> {
        let lim = limit.clamp(1, 200);
        let rf = room_filter.trim();
        let conn = lock_unpoisoned(&self.conn);
        let mut stmt = if rf.is_empty() {
            conn.prepare(
                "SELECT id, room_id, map, started_at, ended_at, duration_s, peak_players, divisions_json, db_timeout
                 FROM match_history ORDER BY ended_at DESC LIMIT ?1",
            )
            .map_err(|e| e.to_string())?
        } else {
            conn.prepare(
                "SELECT id, room_id, map, started_at, ended_at, duration_s, peak_players, divisions_json, db_timeout
                 FROM match_history WHERE room_id = ?1 ORDER BY ended_at DESC LIMIT ?2",
            )
            .map_err(|e| e.to_string())?
        };
        let mapper = |row: &rusqlite::Row<'_>| {
            let divs_str: String = row.get(7)?;
            let divs: Vec<u32> = serde_json::from_str(&divs_str).unwrap_or_default();
            Ok(json!({
                "id": row.get::<_, i64>(0)?,
                "room_id": row.get::<_, String>(1)?,
                "map": row.get::<_, String>(2)?,
                "started_at": row.get::<_, f64>(3)?,
                "ended_at": row.get::<_, f64>(4)?,
                "duration_s": row.get::<_, i64>(5)?,
                "peak_players": row.get::<_, i64>(6)?,
                "divisions": divs,
                "db_timeout": row.get::<_, i64>(8)? != 0,
            }))
        };
        let rows: Vec<Value> = if rf.is_empty() {
            stmt.query_map(params![lim], mapper)
                .map_err(|e| e.to_string())?
                .filter_map(Result::ok)
                .collect()
        } else {
            stmt.query_map(params![rf, lim], mapper)
                .map_err(|e| e.to_string())?
                .filter_map(Result::ok)
                .collect()
        };
        Ok(rows)
    }

    pub fn record_occupancy(
        &self,
        ts: f64,
        online_players: i64,
        active_rooms: i64,
        total_rooms: i64,
    ) -> Result<(), String> {
        let conn = lock_unpoisoned(&self.conn);
        conn.execute(
            "INSERT OR REPLACE INTO occupancy_samples (ts, online_players, active_rooms, total_rooms)
             VALUES (?1, ?2, ?3, ?4)",
            params![ts, online_players, active_rooms, total_rooms],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn overview(&self, days: u64) -> Result<Value, String> {
        let days_clamped = days.clamp(1, DEFAULT_RETENTION_DAYS);
        let since = now_epoch() - (days_clamped as f64) * 86400.0;
        let conn = lock_unpoisoned(&self.conn);

        let total_players: i64 = conn
            .query_row("SELECT COUNT(*) FROM players_profile", [], |r| r.get(0))
            .unwrap_or(0);
        let recent_active_players: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM players_profile WHERE last_seen_at >= ?1",
                params![since],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let total_matches: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM match_history WHERE ended_at >= ?1",
                params![since],
                |r| r.get(0),
            )
            .unwrap_or(0);

        // 热门地图排行
        let mut map_stmt = conn
            .prepare(
                "SELECT map, COUNT(*) as cnt FROM match_history
                 WHERE ended_at >= ?1 AND map != ''
                 GROUP BY map ORDER BY cnt DESC LIMIT 12",
            )
            .map_err(|e| e.to_string())?;
        let top_maps: Vec<Value> = map_stmt
            .query_map(params![since], |r| {
                Ok(json!({ "map": r.get::<_, String>(0)?, "count": r.get::<_, i64>(1)? }))
            })
            .map_err(|e| e.to_string())?
            .filter_map(Result::ok)
            .collect();

        // 热门师团排行（从近期活跃玩家档案聚合）
        let mut div_counts: HashMap<u32, (String, u64)> = HashMap::new();
        let mut div_stmt = conn
            .prepare("SELECT divisions_json FROM players_profile WHERE last_seen_at >= ?1")
            .map_err(|e| e.to_string())?;
        let div_rows = div_stmt
            .query_map(params![since], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        for raw in div_rows.flatten() {
            if let Ok(map) = serde_json::from_str::<BTreeMap<String, DivisionRecord>>(&raw) {
                for (k, v) in map {
                    if let Ok(id) = k.parse::<u32>() {
                        let e = div_counts.entry(id).or_insert_with(|| (v.name.clone(), 0));
                        e.1 = e.1.saturating_add(v.count);
                    }
                }
            }
        }
        let mut top_divs: Vec<Value> = div_counts
            .into_iter()
            .map(|(id, (name, count))| json!({ "id": id, "name": name, "count": count }))
            .collect();
        top_divs.sort_by(|a, b| b["count"].as_u64().cmp(&a["count"].as_u64()));
        top_divs.truncate(15);

        // 上座率曲线：<= 2500 点原样返回；超出时按等宽时间桶取峰值 MAX，
        // 完整覆盖 [min_ts, max_ts] 全部时间跨度且严格保证返回点数 <= 2500。
        const MAX_OCCUPANCY_POINTS: usize = 2500;
        let (occ_count, min_ts_opt, max_ts_opt): (i64, Option<f64>, Option<f64>) = conn
            .query_row(
                "SELECT COUNT(*), MIN(ts), MAX(ts) FROM occupancy_samples WHERE ts >= ?1",
                params![since],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .map_err(|e| e.to_string())?;

        let occupancy: Vec<Value> = if occ_count <= MAX_OCCUPANCY_POINTS as i64 {
            let mut occ_stmt = conn
                .prepare(
                    "SELECT ts, online_players, active_rooms, total_rooms
                     FROM occupancy_samples WHERE ts >= ?1 ORDER BY ts ASC LIMIT ?2",
                )
                .map_err(|e| e.to_string())?;
            let rows = occ_stmt
                .query_map(params![since, MAX_OCCUPANCY_POINTS as i64], |r| {
                    Ok(json!({
                        "ts": r.get::<_, f64>(0)?,
                        "online_players": r.get::<_, i64>(1)?,
                        "active_rooms": r.get::<_, i64>(2)?,
                        "total_rooms": r.get::<_, i64>(3)?,
                    }))
                })
                .map_err(|e| e.to_string())?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row.map_err(|e| e.to_string())?);
            }
            out
        } else {
            let min_ts = min_ts_opt.unwrap_or(since);
            let max_ts = max_ts_opt.unwrap_or(min_ts);
            let span = (max_ts - min_ts).max(1.0);
            let bucket_secs = (span / ((MAX_OCCUPANCY_POINTS - 1) as f64)).ceil().max(1.0);
            let mut occ_stmt = conn
                .prepare(
                    "SELECT
                        MAX(ts) AS bucket_ts,
                        MAX(online_players) AS peak_players,
                        MAX(active_rooms) AS peak_active,
                        MAX(total_rooms) AS peak_total
                     FROM occupancy_samples
                     WHERE ts >= ?1
                     GROUP BY CAST((ts - ?2) / ?3 AS INTEGER)
                     ORDER BY bucket_ts ASC
                     LIMIT ?4",
                )
                .map_err(|e| e.to_string())?;
            let rows = occ_stmt
                .query_map(
                    params![since, min_ts, bucket_secs, MAX_OCCUPANCY_POINTS as i64],
                    |r| {
                        Ok(json!({
                            "ts": r.get::<_, f64>(0)?,
                            "online_players": r.get::<_, i64>(1)?,
                            "active_rooms": r.get::<_, i64>(2)?,
                            "total_rooms": r.get::<_, i64>(3)?,
                        }))
                    },
                )
                .map_err(|e| e.to_string())?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row.map_err(|e| e.to_string())?);
            }
            out
        };

        Ok(json!({
            "ok": true,
            "days": days_clamped,
            "total_players": total_players,
            "recent_active_players": recent_active_players,
            "total_matches": total_matches,
            "top_maps": top_maps,
            "top_divisions": top_divs,
            "occupancy": occupancy,
        }))
    }

    /// 记录玩家 90 天去重历史卡组（仅存原始卡组字符串，展示时按需解码；带单人单日防刷上限）。
    pub fn record_player_deck(
        &self,
        eugnet_id: &str,
        deck_code: &str,
        division_id: Option<u32>,
        division_name: &str,
        room_id: &str,
        seen_at: f64,
    ) -> Result<bool, String> {
        let eid = eugnet_id.trim();
        let code = deck_code.trim();
        if eid.is_empty()
            || code.is_empty()
            || code.len() > MAX_DECK_CODE_LEN
            || code.contains(['\r', '\n', '\0'])
        {
            return Ok(false);
        }
        let div_id_i64 = division_id.map(i64::from);
        let div_name = division_name.trim();
        let room = room_id.trim();
        let conn = lock_unpoisoned(&self.conn);
        let updated = conn
            .execute(
                "UPDATE player_decks
                 SET last_seen_at = MAX(last_seen_at, ?3),
                     room_id = CASE WHEN ?4 != '' THEN ?4 ELSE room_id END,
                     division_id = COALESCE(?5, division_id),
                     division_name = CASE WHEN ?6 != '' THEN ?6 ELSE division_name END,
                     seen_count = seen_count + 1
                 WHERE eugnet_id = ?1 AND deck_code = ?2",
                params![eid, code, seen_at, room, div_id_i64, div_name],
            )
            .map_err(|e| e.to_string())?;
        if updated > 0 {
            return Ok(true);
        }
        let day_cutoff = seen_at - 86400.0;
        let recent_new: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM player_decks WHERE eugnet_id = ?1 AND first_seen_at >= ?2",
                params![eid, day_cutoff],
                |r| r.get(0),
            )
            .unwrap_or(0);
        if recent_new >= MAX_NEW_DECKS_PER_PLAYER_DAY {
            return Ok(false);
        }
        conn.execute(
            "INSERT OR IGNORE INTO player_decks
             (eugnet_id, deck_code, division_id, division_name, room_id, first_seen_at, last_seen_at, seen_count)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6, 1)",
            params![eid, code, div_id_i64, div_name, room, seen_at],
        )
        .map_err(|e| e.to_string())?;
        Ok(true)
    }

    /// 按最近使用时间倒序查询某玩家的 90 天历史卡组列表。
    pub fn list_player_decks(&self, eugnet_id: &str, limit: usize) -> Result<Vec<Value>, String> {
        let eid = eugnet_id.trim();
        if eid.is_empty() {
            return Ok(Vec::new());
        }
        let lim = limit.clamp(1, 100) as i64;
        let conn = lock_unpoisoned(&self.conn);
        let mut stmt = conn
            .prepare(
                "SELECT deck_code, division_id, division_name, room_id, first_seen_at, last_seen_at, seen_count
                 FROM player_decks
                 WHERE eugnet_id = ?1
                 ORDER BY last_seen_at DESC
                 LIMIT ?2",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![eid, lim], |r| {
                Ok(json!({
                    "deck_code": r.get::<_, String>(0)?,
                    "division_id": r.get::<_, Option<i64>>(1)?,
                    "division_name": r.get::<_, String>(2)?,
                    "room_id": r.get::<_, String>(3)?,
                    "first_seen_at": r.get::<_, f64>(4)?,
                    "last_seen_at": r.get::<_, f64>(5)?,
                    "seen_count": r.get::<_, i64>(6)?,
                }))
            })
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for item in rows.flatten() {
            out.push(item);
        }
        Ok(out)
    }

    pub fn player_decks_count(&self) -> i64 {
        let conn = lock_unpoisoned(&self.conn);
        conn.query_row("SELECT COUNT(*) FROM player_decks", [], |r| r.get(0))
            .unwrap_or(0)
    }

    /// 读取近期活跃玩家的 4 项公开字段（`eugnet_id / steam64 / current_name / last_seen_at`）供公益社区速查库增量同步。
    /// 绝不读取 `last_ip` 或 `player_decks`。
    pub fn recent_players_for_registry(
        &self,
        limit: usize,
    ) -> Result<Vec<crate::registry_sync::RegistryPlayerRow>, String> {
        let conn = lock_unpoisoned(&self.conn);
        let lim = limit.clamp(1, 500) as i64;
        let mut stmt = conn
            .prepare(
                "SELECT eugnet_id, steam64, current_name, last_seen_at
                 FROM players_profile
                 WHERE eugnet_id != ''
                 ORDER BY last_seen_at DESC
                 LIMIT ?1",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![lim], |r| {
                Ok(crate::registry_sync::RegistryPlayerRow {
                    eugnet_id: r.get::<_, String>(0)?,
                    steam64: r.get::<_, String>(1)?,
                    name: r.get::<_, String>(2)?,
                    last_seen_at: r.get::<_, f64>(3)?.round() as i64,
                })
            })
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for item in rows.flatten() {
            out.push(item);
        }
        Ok(out)
    }

    pub fn prune_older_than_days(&self, retention_days: u64) -> Result<(), String> {
        let cutoff = now_epoch() - (retention_days.max(1) as f64) * 86400.0;
        let conn = lock_unpoisoned(&self.conn);
        let _ = conn.execute(
            "DELETE FROM match_history WHERE ended_at < ?1",
            params![cutoff],
        );
        let _ = conn.execute(
            "DELETE FROM occupancy_samples WHERE ts < ?1",
            params![cutoff],
        );
        let _ = conn.execute(
            "DELETE FROM player_decks WHERE last_seen_at < ?1",
            params![cutoff],
        );
        let total_decks: i64 = conn
            .query_row("SELECT COUNT(*) FROM player_decks", [], |r| r.get(0))
            .unwrap_or(0);
        if total_decks > MAX_TOTAL_PLAYER_DECKS {
            let excess = total_decks - MAX_TOTAL_PLAYER_DECKS;
            let _ = conn.execute(
                "DELETE FROM player_decks
                 WHERE rowid IN (
                     SELECT rowid FROM player_decks ORDER BY last_seen_at ASC LIMIT ?1
                 )",
                params![excess],
            );
        }
        let _ = conn.execute_batch("PRAGMA incremental_vacuum(64);");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn player_profile_tracks_aliases_divisions_ban_countdown_and_ip_privacy() {
        let dir = tempfile::tempdir().unwrap();
        let db = StatsDB::open(&dir.path().join("warno_stats.db")).unwrap();
        let now = now_epoch();

        // 同一个 EugNetId 先用 Alpha 玩 82 空降，后改名 Bravo 玩第 3 装并绑定 Steam64
        db.record_player_sighting(&PlayerSighting {
            eugnet_id: "123456",
            steam64: "76561198000000099",
            name: "Alpha",
            ip: "10.20.30.40",
            division_id: Some(422),
            division_name: "82nd Airborne",
            seen_at: now - 3600.0,
        })
        .unwrap();
        db.record_player_sighting(&PlayerSighting {
            eugnet_id: "123456",
            steam64: "76561198000000099",
            name: "Bravo",
            ip: "10.20.30.41",
            division_id: Some(11),
            division_name: "3rd Armored",
            seen_at: now - 10.0,
        })
        .unwrap();

        // 封禁 2 小时，验证封禁时间/原因/倒计时
        db.record_ban("123456", now, Some(now + 7200.0), "恶意 TK")
            .unwrap();

        // 用历史曾用名 "Alpha" 也能搜出，且普通角色绝不泄露 last_ip
        let res_viewer = db
            .search_players("alpha", None, 20, 0, false, false)
            .unwrap();
        let arr = res_viewer["items"].as_array().unwrap();
        assert_eq!(arr.len(), 1);
        let p = &arr[0];
        assert_eq!(p["eugnet_id"], "123456");
        assert_eq!(p["steam64"], "76561198000000099");
        assert_eq!(p["current_name"], "Bravo");
        assert_eq!(p["aliases"].as_array().unwrap().len(), 2);
        assert_eq!(p["divisions"].as_array().unwrap().len(), 2);
        assert!(p.get("last_ip").is_none());
        assert!(p.get("last_room").is_none());
        assert!(p.get("kick_count").is_none());
        assert_eq!(p["ban"]["active"], true);
        assert_eq!(p["ban"]["reason"], "恶意 TK");
        assert!(p["ban"]["remaining_s"].as_u64().unwrap() > 7000);

        // 未曾进过服的冷门 EugNet ID 从 banned_clients.ini 同步后，ban_only=true 也能完整查出
        db.upsert_active_ban_from_ini("9998887", None, "来自服务器封禁文件")
            .unwrap();
        let res_ban_only = db.search_players("", None, 20, 0, false, true).unwrap();
        let ban_ids: Vec<&str> = res_ban_only["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|x| x["eugnet_id"].as_str())
            .collect();
        assert!(ban_ids.contains(&"123456"));
        assert!(ban_ids.contains(&"9998887"));

        // 用 Steam64 搜，admin 角色可见 last_ip
        let res_admin = db
            .search_players("76561198000000099", Some(422), 20, 0, true, false)
            .unwrap();
        assert_eq!(res_admin["items"][0]["last_ip"], "10.20.30.41");

        // 解封后 ban 清空
        db.clear_ban("123456").unwrap();
        let res_unban = db
            .search_players("123456", None, 20, 0, false, false)
            .unwrap();
        assert!(res_unban["items"][0]["ban"].is_null());
    }

    #[test]
    fn division_filter_paginates_in_sql_with_exact_total_players() {
        let dir = tempfile::tempdir().unwrap();
        let db = StatsDB::open(&dir.path().join("warno_stats.db")).unwrap();
        let now = now_epoch();

        for i in 0..5u32 {
            let (eid, div, name) = if i < 3 {
                (format!("422{i}"), Some(422u32), "div422")
            } else {
                (format!("11{i}"), Some(11u32), "div11")
            };
            db.record_player_sighting(&PlayerSighting {
                eugnet_id: &eid,
                steam64: "",
                name,
                ip: "",
                division_id: div,
                division_name: "test",
                seen_at: now - f64::from(i) * 10.0,
            })
            .unwrap();
        }

        let page1 = db
            .search_players("", Some(422), 2, 0, false, false)
            .unwrap();
        assert_eq!(page1["total_players"], 3);
        assert_eq!(page1["items"].as_array().unwrap().len(), 2);

        let page2 = db
            .search_players("", Some(422), 2, 2, false, false)
            .unwrap();
        assert_eq!(page2["total_players"], 3);
        assert_eq!(page2["items"].as_array().unwrap().len(), 1);

        let filtered_q = db
            .search_players("div422", Some(422), 10, 0, false, false)
            .unwrap();
        assert_eq!(filtered_q["total_players"], 3);
        assert_eq!(filtered_q["items"].as_array().unwrap().len(), 3);

        let other_div = db
            .search_players("", Some(11), 10, 0, false, false)
            .unwrap();
        assert_eq!(other_div["total_players"], 2);
        assert_eq!(other_div["items"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn match_history_overview_and_90d_retention() {
        let dir = tempfile::tempdir().unwrap();
        let db = StatsDB::open(&dir.path().join("warno_stats.db")).unwrap();
        let now = now_epoch();

        db.record_match(&MatchRecordInput {
            room_id: "VPS3/warno-server1".to_string(),
            map: "_2x3_TwoWays_CONQ".to_string(),
            started_at: now - 1800.0,
            ended_at: now - 60.0,
            peak_players: 20,
            divisions: vec![422, 11],
            db_timeout: false,
        })
        .unwrap();
        // 写入一条 120 天前的老数据，验证滚动清理
        db.record_match(&MatchRecordInput {
            room_id: "VPS3/warno-server1".to_string(),
            map: "_old_map".to_string(),
            started_at: now - 120.0 * 86400.0 - 600.0,
            ended_at: now - 120.0 * 86400.0,
            peak_players: 10,
            divisions: vec![],
            db_timeout: false,
        })
        .unwrap();
        db.record_occupancy(now - 300.0, 18, 2, 14).unwrap();

        db.prune_older_than_days(90).unwrap();
        let matches = db.recent_matches("", 10).unwrap();
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0]["map"], "_2x3_TwoWays_CONQ");

        let ov = db.overview(7).unwrap();
        assert_eq!(ov["total_matches"], 1);
        assert_eq!(ov["top_maps"][0]["map"], "_2x3_TwoWays_CONQ");
        assert_eq!(ov["occupancy"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn player_decks_dedup_90d_retention_and_rate_cap() {
        let dir = tempfile::tempdir().unwrap();
        let db = StatsDB::open(&dir.path().join("warno_stats.db")).unwrap();
        let now = now_epoch();

        assert!(
            db.record_player_deck(
                "p1",
                "FhCodeA",
                Some(11),
                "第3装甲师",
                "VPS1/warno-server1",
                now - 600.0
            )
            .unwrap()
        );
        assert!(
            db.record_player_deck(
                "p1",
                "FhCodeA",
                Some(11),
                "第3装甲师",
                "VPS1/warno-server2",
                now - 10.0
            )
            .unwrap()
        );
        assert!(
            db.record_player_deck(
                "p1",
                "FhOld95d",
                Some(12),
                "旧师",
                "VPS1/warno-server1",
                now - 95.0 * 86400.0
            )
            .unwrap()
        );
        db.prune_older_than_days(90).unwrap();

        let list = db.list_player_decks("p1", 20).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0]["deck_code"], "FhCodeA");
        assert_eq!(list[0]["seen_count"], 2);
        assert_eq!(list[0]["room_id"], "VPS1/warno-server2");

        for i in 0..(MAX_NEW_DECKS_PER_PLAYER_DAY + 5) {
            let _ = db
                .record_player_deck(
                    "spammer",
                    &format!("FhSpam{i}"),
                    Some(11),
                    "3rd",
                    "VPS1/r1",
                    now,
                )
                .unwrap();
        }
        let spam_list = db.list_player_decks("spammer", 100).unwrap();
        assert_eq!(spam_list.len() as i64, MAX_NEW_DECKS_PER_PLAYER_DAY);
    }

    #[test]
    fn checkpoint_passive_and_truncate_preserve_stats_on_temp_db() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("warno_stats.db");
        let db = StatsDB::open(&db_path).unwrap();
        let ts = now_epoch();
        db.record_occupancy(ts, 12, 2, 4).unwrap();
        let (busy_p, _log_p, _ckpt_p) = db.checkpoint_passive().unwrap();
        assert_eq!(busy_p, 0);
        assert_eq!(
            db.overview(7).unwrap()["occupancy"]
                .as_array()
                .unwrap()
                .len(),
            1
        );

        db.record_occupancy(ts + 1.0, 18, 3, 4).unwrap();
        let (busy_t, _log_t, _ckpt_t) = db.checkpoint_truncate().unwrap();
        assert_eq!(busy_t, 0);
        drop(db);

        let reopened = StatsDB::open(&db_path).unwrap();
        assert_eq!(
            reopened.overview(7).unwrap()["occupancy"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
    }

    #[test]
    fn occupancy_overview_downsamples_over_2500_points_preserving_full_span_and_peaks() {
        let db = StatsDB::open_in_memory().unwrap();
        let now = now_epoch();
        let start = now - 29.0 * 86400.0;
        let step = (29.0 * 86400.0) / 3000.0;
        // 写入 3001 条横跨 29 天的采样点，并在最后一天（最新时刻）制造峰值 180 人
        {
            let mut conn = lock_unpoisoned(&db.conn);
            let tx = conn.transaction().unwrap();
            for i in 0..=3000usize {
                let ts = start + (i as f64) * step;
                let players = if i == 3000 {
                    180
                } else if i == 1500 {
                    140
                } else {
                    (i % 20) as i64
                };
                tx.execute(
                    "INSERT OR REPLACE INTO occupancy_samples (ts, online_players, active_rooms, total_rooms)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![ts, players, 4i64, 10i64],
                )
                .unwrap();
            }
            tx.commit().unwrap();
        }

        let ov = db.overview(30).unwrap();
        let occ = ov["occupancy"].as_array().unwrap();
        assert!(
            occ.len() <= 2500 && occ.len() >= 1000,
            "unexpected len={}",
            occ.len()
        );

        // 时间必须严格单调递增，且覆盖从最早到最新（不能把最近 21 天截丢）
        let first_ts = occ.first().unwrap()["ts"].as_f64().unwrap();
        let last_ts = occ.last().unwrap()["ts"].as_f64().unwrap();
        assert!((first_ts - start).abs() < 3600.0);
        assert!((last_ts - now).abs() < 60.0);
        for w in occ.windows(2) {
            assert!(w[0]["ts"].as_f64().unwrap() < w[1]["ts"].as_f64().unwrap());
        }

        // 中期峰值 140 和最新峰值 180 都必须被 MAX 分桶保留
        assert!(
            occ.iter()
                .any(|p| p["online_players"].as_i64() == Some(140))
        );
        assert_eq!(occ.last().unwrap()["online_players"].as_i64(), Some(180));
    }
}
