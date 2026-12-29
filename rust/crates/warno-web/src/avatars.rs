//! Steam64 头像解析（支持可选 `STEAM_API_KEY` 100人批量极速查询 + 免 Key XML 退避回退）与 7 天磁盘小缓存代理。
//! - 磁盘缓存：每张 64x64 头像约 3 KB，落盘在 `data/avatar_cache/<steam64>.img`（7 天 TTL），零内存驻留；
//! - 接口响应：`GET /api/avatar/{steam64}` 命中磁盘 <0.2ms 直出并带 7 天 `immutable` 缓存头（由 CF/浏览器缓存），彻底绕开国内直连 Steam CDN 卡顿。

use serde_json::Value;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::{Notify, Semaphore};
use url::Url;
use warno_core::sync_util::{
    DEFAULT_BLOCKING_EXEC_TIMEOUT, StaticRegex, lock_unpoisoned, run_blocking_bounded,
};

use crate::agent_client::fetch_url_bytes;
use crate::db::now_epoch;
use crate::stats_db::StatsDB;

pub const AVATAR_TTL_SECS: f64 = 7.0 * 86400.0;
pub const AVATAR_CACHE_MAX_BYTES: u64 = 50 * 1024 * 1024;
pub const AVATAR_NEGATIVE_TTL_SECS: f64 = 1800.0;
pub const AVATAR_RATE_LIMIT_COOLDOWN_SECS: f64 = 45.0;
const MAX_QUEUE_LEN: usize = 256;
const MAX_XML_BYTES: usize = 128 * 1024;
const MAX_API_JSON_BYTES: usize = 512 * 1024;
const MAX_AVATAR_IMAGE_BYTES: usize = 256 * 1024;

static STEAM64_RE: LazyLock<StaticRegex> = LazyLock::new(|| StaticRegex::new(r"^\d{17}$"));
static AVATAR_MED_RE: LazyLock<StaticRegex> = LazyLock::new(|| {
    StaticRegex::new(
        r"(?is)<avatarMedium>\s*(?:<!\[CDATA\[)?\s*(https?://[^<\]]+?)\s*(?:\]\]>)?\s*</avatarMedium>",
    )
});
static AVATAR_FULL_RE: LazyLock<StaticRegex> = LazyLock::new(|| {
    StaticRegex::new(
        r"(?is)<avatarFull>\s*(?:<!\[CDATA\[)?\s*(https?://[^<\]]+?)\s*(?:\]\]>)?\s*</avatarFull>",
    )
});
static AVATAR_ICON_RE: LazyLock<StaticRegex> = LazyLock::new(|| {
    StaticRegex::new(
        r"(?is)<avatarIcon>\s*(?:<!\[CDATA\[)?\s*(https?://[^<\]]+?)\s*(?:\]\]>)?\s*</avatarIcon>",
    )
});

pub fn is_valid_steam64(s: &str) -> bool {
    STEAM64_RE.is_match(s.trim())
}

pub fn is_allowed_steam_avatar_url(raw: &str) -> bool {
    let Ok(u) = Url::parse(raw.trim()) else {
        return false;
    };
    if u.scheme() != "https" && u.scheme() != "http" {
        return false;
    }
    let Some(host) = u.host_str() else {
        return false;
    };
    let h = host.to_ascii_lowercase();
    matches!(
        h.as_str(),
        "avatars.steamstatic.com"
            | "avatars.fastly.steamstatic.com"
            | "avatars.akamai.steamstatic.com"
            | "cdn.cloudflare.steamstatic.com"
            | "cdn.akamai.steamstatic.com"
            | "steamcdn-a.akamaihd.net"
    )
}

pub fn parse_steam_avatar_xml(xml: &str) -> Option<String> {
    for re in [&*AVATAR_MED_RE, &*AVATAR_FULL_RE, &*AVATAR_ICON_RE] {
        if let Some(caps) = re.captures(xml) {
            let candidate = caps[1].trim().replace("http://", "https://");
            if is_allowed_steam_avatar_url(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

/// 解析 Steam Web API `GetPlayerSummaries/v2` JSON 响应，提取白名单头像 URL。
pub fn parse_steam_api_summaries(body: &[u8]) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let Ok(val) = serde_json::from_slice::<Value>(body) else {
        return out;
    };
    let Some(players) = val
        .get("response")
        .and_then(|r| r.get("players"))
        .and_then(Value::as_array)
    else {
        return out;
    };
    for p in players {
        let Some(sid) = p.get("steamid").and_then(Value::as_str) else {
            continue;
        };
        if !is_valid_steam64(sid) {
            continue;
        }
        for key in ["avatarmedium", "avatarfull", "avatar"] {
            if let Some(raw) = p.get(key).and_then(Value::as_str) {
                let candidate = raw.trim().replace("http://", "https://");
                if is_allowed_steam_avatar_url(&candidate) {
                    out.insert(sid.to_string(), candidate);
                    break;
                }
            }
        }
    }
    out
}

pub fn detect_image_content_type(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        "image/png"
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "image/webp"
    } else if bytes.starts_with(b"GIF8") {
        "image/gif"
    } else {
        "image/jpeg"
    }
}

fn cache_file_path(dir: &Path, steam64: &str) -> PathBuf {
    dir.join(format!("{steam64}.img"))
}

fn read_disk_cache(dir: &Path, steam64: &str) -> Option<(Vec<u8>, &'static str)> {
    if !is_valid_steam64(steam64) {
        return None;
    }
    let path = cache_file_path(dir, steam64);
    let meta = fs::metadata(&path).ok()?;
    let mtime = meta
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_secs_f64();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_secs_f64();
    if now - mtime > AVATAR_TTL_SECS {
        return None;
    }
    let bytes = fs::read(&path).ok()?;
    if bytes.is_empty() || bytes.len() > MAX_AVATAR_IMAGE_BYTES {
        return None;
    }
    let ct = detect_image_content_type(&bytes);
    Some((bytes, ct))
}

static CACHE_WRITE_COUNTER: AtomicU64 = AtomicU64::new(0);

fn prune_disk_cache_to_budget(dir: &Path, max_bytes: u64) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0);
    let mut files: Vec<(PathBuf, u64, f64)> = Vec::new();
    let mut total: u64 = 0;

    for ent in entries.flatten() {
        let path = ent.path();
        if path.extension().and_then(|s| s.to_str()) != Some("img") {
            continue;
        }
        let Ok(meta) = ent.metadata() else { continue };
        if !meta.is_file() {
            continue;
        }
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0);
        if now > 0.0 && now - mtime > AVATAR_TTL_SECS {
            let _ = fs::remove_file(&path);
            continue;
        }
        let len = meta.len();
        total = total.saturating_add(len);
        files.push((path, len, mtime));
    }

    if total <= max_bytes {
        return;
    }
    // 按修改时间从旧到新淘汰，清理到上限的 80% 避免频繁扫描
    files.sort_by(|a, b| a.2.total_cmp(&b.2));
    let target = (max_bytes * 4) / 5;
    for (path, len, _) in files {
        if total <= target {
            break;
        }
        if fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(len);
        }
    }
}

fn write_disk_cache(dir: &Path, steam64: &str, bytes: &[u8]) {
    if !is_valid_steam64(steam64) || bytes.is_empty() || bytes.len() > MAX_AVATAR_IMAGE_BYTES {
        return;
    }
    if fs::create_dir_all(dir).is_err() {
        return;
    }
    let final_path = cache_file_path(dir, steam64);
    let tmp_path = dir.join(format!("{steam64}.tmp"));
    if fs::write(&tmp_path, bytes).is_ok() {
        let _ = fs::rename(&tmp_path, &final_path);
        let n = CACHE_WRITE_COUNTER.fetch_add(1, Ordering::Relaxed) + 1;
        if n.is_multiple_of(64) {
            prune_disk_cache_to_budget(dir, AVATAR_CACHE_MAX_BYTES);
        }
    }
}

struct QueueState {
    pending: VecDeque<String>,
    inflight: HashSet<String>,
    /// 失败冷却表（避免不存在或私密档案反复刷 Steam）
    failed_until: HashMap<String, f64>,
    /// 触发 429 时的全局退避截止时间戳
    rate_limited_until: f64,
}

#[derive(Clone)]
pub struct SteamAvatarService {
    stats: Option<Arc<StatsDB>>,
    cache_dir: Option<PathBuf>,
    steam_api_key: Option<String>,
    queue: Arc<Mutex<QueueState>>,
    notify: Arc<Notify>,
    demo: bool,
}

impl SteamAvatarService {
    pub fn new(
        stats: Option<Arc<StatsDB>>,
        cache_dir: Option<PathBuf>,
        steam_api_key: Option<String>,
        demo: bool,
    ) -> Self {
        let clean_key = steam_api_key
            .map(|k| k.trim().to_string())
            .filter(|k| !k.is_empty());
        let svc = Self {
            stats,
            cache_dir,
            steam_api_key: clean_key,
            queue: Arc::new(Mutex::new(QueueState {
                pending: VecDeque::new(),
                inflight: HashSet::new(),
                failed_until: HashMap::new(),
                rate_limited_until: 0.0,
            })),
            notify: Arc::new(Notify::new()),
            demo,
        };
        if !demo && svc.stats.is_some() {
            svc.spawn_worker();
        }
        svc
    }

    fn spawn_worker(&self) {
        let svc = self.clone();
        if svc.steam_api_key.is_some() {
            // 有 STEAM_API_KEY：合并 80ms，单次 HTTP 批量查最多 100 个 Steam64，毫秒级全房间出图且不撞 429
            tokio::spawn(async move {
                loop {
                    let has_any = {
                        let q = lock_unpoisoned(&svc.queue);
                        !q.pending.is_empty()
                    };
                    if !has_any {
                        svc.notify.notified().await;
                        tokio::time::sleep(Duration::from_millis(80)).await;
                        continue;
                    }
                    let wait_s = {
                        let q = lock_unpoisoned(&svc.queue);
                        (q.rate_limited_until - now_epoch()).max(0.0)
                    };
                    if wait_s > 0.0 {
                        tokio::time::sleep(Duration::from_secs_f64(wait_s.min(15.0))).await;
                    }
                    let batch: Vec<String> = {
                        let mut q = lock_unpoisoned(&svc.queue);
                        let mut out = Vec::with_capacity(100);
                        while out.len() < 100 {
                            let Some(id) = q.pending.pop_front() else {
                                break;
                            };
                            out.push(id);
                        }
                        out
                    };
                    if batch.is_empty() {
                        continue;
                    }
                    let key = svc.steam_api_key.as_deref().unwrap_or("");
                    match fetch_steam_avatars_api_batch(key, &batch).await {
                        Ok(map) => {
                            let now = now_epoch();
                            if let Some(ref db) = svc.stats {
                                for (sid, url) in &map {
                                    let _ = db.upsert_steam_avatar(sid, url, now);
                                }
                            }
                            let mut q = lock_unpoisoned(&svc.queue);
                            if q.failed_until.len() > 1024 {
                                q.failed_until.retain(|_, exp| *exp > now);
                            }
                            for sid in &batch {
                                if !map.contains_key(sid) {
                                    q.failed_until
                                        .insert(sid.clone(), now + AVATAR_NEGATIVE_TTL_SECS);
                                }
                                q.inflight.remove(sid);
                            }
                        }
                        Err(is_rate_limit) => {
                            let now = now_epoch();
                            let cd = if is_rate_limit {
                                AVATAR_RATE_LIMIT_COOLDOWN_SECS
                            } else {
                                15.0
                            };
                            let mut q = lock_unpoisoned(&svc.queue);
                            if is_rate_limit {
                                q.rate_limited_until = now + 10.0;
                            }
                            for sid in &batch {
                                q.failed_until.insert(sid.clone(), now + cd);
                                q.inflight.remove(sid);
                            }
                        }
                    }
                }
            });
            return;
        }

        // 免 Key 回退模式：温和并发 2 + 180ms 节奏 + 遇到 429 自动退避 12s（不再打进 30 分钟冷宫）
        tokio::spawn(async move {
            let sem = Arc::new(Semaphore::new(2));
            loop {
                let next_id = {
                    let mut q = lock_unpoisoned(&svc.queue);
                    q.pending.pop_front()
                };
                let Some(steam64) = next_id else {
                    svc.notify.notified().await;
                    continue;
                };
                let wait_s = {
                    let q = lock_unpoisoned(&svc.queue);
                    (q.rate_limited_until - now_epoch()).max(0.0)
                };
                if wait_s > 0.0 {
                    tokio::time::sleep(Duration::from_secs_f64(wait_s.min(15.0))).await;
                }
                let Ok(permit) = sem.clone().acquire_owned().await else {
                    break;
                };
                let svc_c = svc.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    let res = fetch_steam_avatar_url_xml(&steam64).await;
                    let now = now_epoch();
                    match res {
                        Ok(Some(url)) => {
                            if let Some(ref db) = svc_c.stats {
                                let _ = db.upsert_steam_avatar(&steam64, &url, now);
                            }
                        }
                        Ok(None) => {
                            let mut q = lock_unpoisoned(&svc_c.queue);
                            if q.failed_until.len() > 1024 {
                                q.failed_until.retain(|_, exp| *exp > now);
                            }
                            q.failed_until
                                .insert(steam64.clone(), now + AVATAR_NEGATIVE_TTL_SECS);
                        }
                        Err(is_rate_limit) => {
                            let mut q = lock_unpoisoned(&svc_c.queue);
                            if is_rate_limit {
                                q.rate_limited_until = now + 12.0;
                                q.failed_until
                                    .insert(steam64.clone(), now + AVATAR_RATE_LIMIT_COOLDOWN_SECS);
                            } else {
                                q.failed_until.insert(steam64.clone(), now + 60.0);
                            }
                        }
                    }
                    let mut q = lock_unpoisoned(&svc_c.queue);
                    q.inflight.remove(&steam64);
                });
                tokio::time::sleep(Duration::from_millis(180)).await;
            }
        });
    }

    pub fn enqueue(&self, steam64: &str) {
        if self.demo || !is_valid_steam64(steam64) {
            return;
        }
        let now = now_epoch();
        let mut q = lock_unpoisoned(&self.queue);
        if q.pending.len() >= MAX_QUEUE_LEN || q.inflight.contains(steam64) {
            return;
        }
        if q.failed_until.get(steam64).is_some_and(|&exp| exp > now) {
            return;
        }
        q.inflight.insert(steam64.to_string());
        q.pending.push_back(steam64.to_string());
        drop(q);
        self.notify.notify_one();
    }

    /// 批量读取缓存的头像 URL，对缺失或超过 7 天的条目后台异步排队拉取，返回 `(命中表, 正在后台拉取数)`。
    pub fn lookup_batch(&self, ids: &[String]) -> (HashMap<String, String>, usize) {
        let valid: Vec<String> = ids
            .iter()
            .map(|s| s.trim().to_string())
            .filter(|s| is_valid_steam64(s))
            .take(60)
            .collect();
        if valid.is_empty() {
            return (HashMap::new(), 0);
        }
        let now = now_epoch();
        let cached = self
            .stats
            .as_ref()
            .map(|db| db.get_steam_avatars(&valid))
            .unwrap_or_default();
        let mut out = HashMap::new();
        let mut pending_count = 0usize;
        for id in &valid {
            match cached.get(id) {
                Some((url, fetched_at)) => {
                    if !url.is_empty() {
                        out.insert(id.clone(), url.clone());
                    }
                    if now - *fetched_at > AVATAR_TTL_SECS {
                        self.enqueue(id);
                    }
                }
                None => {
                    self.enqueue(id);
                    pending_count += 1;
                }
            }
        }
        (out, pending_count)
    }

    /// 头像代理接口：先查 7 天磁盘缓存（<0.2ms 零内存），未命中则拉取 Steam CDN 小图并顺手落盘。
    pub async fn fetch_avatar_image_bytes(
        &self,
        steam64: &str,
    ) -> Result<(Vec<u8>, &'static str), String> {
        let sid = steam64.trim();
        if !is_valid_steam64(sid) {
            return Err("无效的 Steam64 ID".to_string());
        }
        if let Some(dir) = self.cache_dir.clone() {
            let sid_owned = sid.to_string();
            if let Ok(Some(hit)) = run_blocking_bounded(
                "读取头像磁盘缓存",
                DEFAULT_BLOCKING_EXEC_TIMEOUT,
                move || read_disk_cache(&dir, &sid_owned),
            )
            .await
            {
                return Ok(hit);
            }
        }

        let mut url = self
            .stats
            .as_ref()
            .and_then(|db| db.get_steam_avatars(&[sid.to_string()]).remove(sid))
            .map(|(u, _)| u)
            .unwrap_or_default();
        if url.is_empty() && !self.demo {
            let fetched = if let Some(ref key) = self.steam_api_key {
                fetch_steam_avatars_api_batch(key, &[sid.to_string()])
                    .await
                    .ok()
                    .and_then(|mut m| m.remove(sid))
            } else {
                fetch_steam_avatar_url_xml(sid).await.ok().flatten()
            };
            if let Some(u) = fetched {
                if let Some(ref db) = self.stats {
                    let _ = db.upsert_steam_avatar(sid, &u, now_epoch());
                }
                url = u;
            }
        }
        if url.is_empty() || !is_allowed_steam_avatar_url(&url) {
            return Err("未找到有效 Steam 头像".to_string());
        }
        let bytes = fetch_url_bytes(&url, 8, MAX_AVATAR_IMAGE_BYTES).await?;
        if bytes.is_empty() {
            return Err("头像图片为空".to_string());
        }
        if let Some(dir) = self.cache_dir.clone() {
            let sid_owned = sid.to_string();
            let bytes_c = bytes.clone();
            let _ = run_blocking_bounded(
                "写入头像磁盘缓存",
                DEFAULT_BLOCKING_EXEC_TIMEOUT,
                move || {
                    write_disk_cache(&dir, &sid_owned, &bytes_c);
                },
            )
            .await;
        }
        let ct = detect_image_content_type(&bytes);
        Ok((bytes, ct))
    }
}

async fn fetch_steam_avatars_api_batch(
    api_key: &str,
    steam64s: &[String],
) -> Result<HashMap<String, String>, bool> {
    let csv = steam64s.join(",");
    let url = format!(
        "https://api.steampowered.com/ISteamUser/GetPlayerSummaries/v2/?key={api_key}&steamids={csv}"
    );
    match fetch_url_bytes(&url, 8, MAX_API_JSON_BYTES).await {
        Ok(bytes) => Ok(parse_steam_api_summaries(&bytes)),
        Err(e) => Err(e.contains("HTTP 429")),
    }
}

async fn fetch_steam_avatar_url_xml(steam64: &str) -> Result<Option<String>, bool> {
    let xml_url = format!("https://steamcommunity.com/profiles/{steam64}/?xml=1");
    match fetch_url_bytes(&xml_url, 8, MAX_XML_BYTES).await {
        Ok(bytes) => {
            let text = String::from_utf8_lossy(&bytes);
            Ok(parse_steam_avatar_xml(&text))
        }
        Err(e) => Err(e.contains("HTTP 429")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xml_parser_extracts_medium_and_rejects_ssrf_hosts() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<profile>
  <steamID64>76561198011223344</steamID64>
  <avatarIcon><![CDATA[https://avatars.fastly.steamstatic.com/abc123.jpg]]></avatarIcon>
  <avatarMedium><![CDATA[https://avatars.fastly.steamstatic.com/abc123_medium.jpg]]></avatarMedium>
  <avatarFull><![CDATA[https://avatars.fastly.steamstatic.com/abc123_full.jpg]]></avatarFull>
</profile>"#;
        assert_eq!(
            parse_steam_avatar_xml(xml).as_deref(),
            Some("https://avatars.fastly.steamstatic.com/abc123_medium.jpg")
        );

        let evil = r#"<profile><avatarMedium><![CDATA[http://127.0.0.1:8080/secret.jpg]]></avatarMedium></profile>"#;
        assert!(parse_steam_avatar_xml(evil).is_none());
        assert!(!is_allowed_steam_avatar_url(
            "https://evil.example.com/a.jpg"
        ));
        assert!(is_allowed_steam_avatar_url(
            "https://avatars.steamstatic.com/x_medium.jpg"
        ));
        assert!(is_valid_steam64("76561198011223344"));
        assert!(!is_valid_steam64("12345"));
    }

    #[test]
    fn steam_api_summary_parser_and_disk_cache_roundtrip() {
        let body = br#"{
            "response": {
                "players": [
                    {
                        "steamid": "76561198011223344",
                        "avatarmedium": "https://avatars.steamstatic.com/good_medium.jpg"
                    },
                    {
                        "steamid": "76561198099999999",
                        "avatarmedium": "http://127.0.0.1/evil.jpg"
                    }
                ]
            }
        }"#;
        let map = parse_steam_api_summaries(body);
        assert_eq!(
            map.get("76561198011223344").map(String::as_str),
            Some("https://avatars.steamstatic.com/good_medium.jpg")
        );
        assert!(!map.contains_key("76561198099999999"));

        let dir = tempfile::tempdir().unwrap();
        let png = [0x89u8, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3];
        write_disk_cache(dir.path(), "76561198011223344", &png);
        let (read_bytes, ct) = read_disk_cache(dir.path(), "76561198011223344").unwrap();
        assert_eq!(read_bytes, png);
        assert_eq!(ct, "image/png");
    }

    #[test]
    fn disk_cache_prunes_oldest_files_when_over_budget() {
        let dir = tempfile::tempdir().unwrap();
        let payload = vec![0xABu8; 40];
        for i in 0..5u64 {
            let sid = format!("7656119800000000{i}");
            write_disk_cache(dir.path(), &sid, &payload);
            std::thread::sleep(Duration::from_millis(15));
        }
        // 5 * 40 = 200B，预算设 120B（目标清理到 96B），应留下最新的 2 个文件（80B）
        prune_disk_cache_to_budget(dir.path(), 120);
        let mut remaining: Vec<String> = fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .collect();
        remaining.sort();
        assert_eq!(remaining.len(), 2);
        assert!(remaining.contains(&"76561198000000003.img".to_string()));
        assert!(remaining.contains(&"76561198000000004.img".to_string()));
    }
}
