//! Steam64 免 Key 头像 URL 异步解析与低内存按需兜底代理。
//! - 99% 正常场景：仅在 `warno_stats.db` 持久化 80B 头像 URL（7 天 TTL），前端浏览器直连 Steam 官方免费 CDN；
//! - 1% 裂图兜底：`GET /api/avatar/{steam64}` 仅在前端 `<img onerror>` 时触发，严格白名单校验域名防 SSRF，流式直出且内存零缓存图片字节。

use regex::Regex;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, LazyLock, Mutex};
use tokio::sync::{Notify, Semaphore};
use url::Url;

use crate::agent_client::fetch_url_bytes;
use crate::db::now_epoch;
use crate::stats_db::StatsDB;

pub const AVATAR_TTL_SECS: f64 = 7.0 * 86400.0;
pub const AVATAR_NEGATIVE_TTL_SECS: f64 = 1800.0;
const MAX_QUEUE_LEN: usize = 256;
const MAX_XML_BYTES: usize = 128 * 1024;
const MAX_AVATAR_IMAGE_BYTES: usize = 256 * 1024;

static STEAM64_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\d{17}$").expect("steam64 regex"));
static AVATAR_MED_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?is)<avatarMedium>\s*(?:<!\[CDATA\[)?\s*(https?://[^<\]]+?)\s*(?:\]\]>)?\s*</avatarMedium>")
        .expect("avatarMedium regex")
});
static AVATAR_FULL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?is)<avatarFull>\s*(?:<!\[CDATA\[)?\s*(https?://[^<\]]+?)\s*(?:\]\]>)?\s*</avatarFull>",
    )
    .expect("avatarFull regex")
});
static AVATAR_ICON_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?is)<avatarIcon>\s*(?:<!\[CDATA\[)?\s*(https?://[^<\]]+?)\s*(?:\]\]>)?\s*</avatarIcon>",
    )
    .expect("avatarIcon regex")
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

struct QueueState {
    pending: VecDeque<String>,
    inflight: HashSet<String>,
    /// 失败冷却表（避免不存在或私密档案反复刷 Steam）
    failed_until: HashMap<String, f64>,
}

#[derive(Clone)]
pub struct SteamAvatarService {
    stats: Option<Arc<StatsDB>>,
    queue: Arc<Mutex<QueueState>>,
    notify: Arc<Notify>,
    demo: bool,
}

impl SteamAvatarService {
    pub fn new(stats: Option<Arc<StatsDB>>, demo: bool) -> Self {
        let svc = Self {
            stats,
            queue: Arc::new(Mutex::new(QueueState {
                pending: VecDeque::new(),
                inflight: HashSet::new(),
                failed_until: HashMap::new(),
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
        tokio::spawn(async move {
            let sem = Arc::new(Semaphore::new(2));
            loop {
                let next_id = {
                    let mut q = svc.queue.lock().expect("avatar queue lock");
                    q.pending.pop_front()
                };
                let Some(steam64) = next_id else {
                    svc.notify.notified().await;
                    continue;
                };
                let Ok(permit) = sem.clone().acquire_owned().await else {
                    break;
                };
                let svc_c = svc.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    let fetched = fetch_steam_avatar_url_remote(&steam64).await;
                    let now = now_epoch();
                    match fetched {
                        Some(url) => {
                            if let Some(ref db) = svc_c.stats {
                                let _ = db.upsert_steam_avatar(&steam64, &url, now);
                            }
                        }
                        None => {
                            let mut q = svc_c.queue.lock().expect("avatar queue lock");
                            if q.failed_until.len() > 1024 {
                                q.failed_until.retain(|_, exp| *exp > now);
                            }
                            q.failed_until
                                .insert(steam64.clone(), now + AVATAR_NEGATIVE_TTL_SECS);
                        }
                    }
                    let mut q = svc_c.queue.lock().expect("avatar queue lock");
                    q.inflight.remove(&steam64);
                });
            }
        });
    }

    pub fn enqueue(&self, steam64: &str) {
        if self.demo || !is_valid_steam64(steam64) {
            return;
        }
        let now = now_epoch();
        let mut q = self.queue.lock().expect("avatar queue lock");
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

    /// 批量读取缓存的头像 URL，对缺失或超过 7 天的条目后台异步排队拉取。
    pub fn lookup_batch(&self, ids: &[String]) -> HashMap<String, String> {
        let valid: Vec<String> = ids
            .iter()
            .map(|s| s.trim().to_string())
            .filter(|s| is_valid_steam64(s))
            .take(60)
            .collect();
        if valid.is_empty() {
            return HashMap::new();
        }
        let now = now_epoch();
        let cached = self
            .stats
            .as_ref()
            .map(|db| db.get_steam_avatars(&valid))
            .unwrap_or_default();
        let mut out = HashMap::new();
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
                }
            }
        }
        out
    }

    /// 裂图兜底：仅当浏览器无法直连 Steam CDN 时按需拉取小图字节并直接返回，绝不驻留内存。
    pub async fn fetch_avatar_image_bytes(
        &self,
        steam64: &str,
    ) -> Result<(Vec<u8>, &'static str), String> {
        let sid = steam64.trim();
        if !is_valid_steam64(sid) {
            return Err("无效的 Steam64 ID".to_string());
        }
        let mut url = self
            .stats
            .as_ref()
            .and_then(|db| db.get_steam_avatars(&[sid.to_string()]).remove(sid))
            .map(|(u, _)| u)
            .unwrap_or_default();
        if url.is_empty()
            && !self.demo
            && let Some(fetched) = fetch_steam_avatar_url_remote(sid).await
        {
            if let Some(ref db) = self.stats {
                let _ = db.upsert_steam_avatar(sid, &fetched, now_epoch());
            }
            url = fetched;
        }
        if url.is_empty() || !is_allowed_steam_avatar_url(&url) {
            return Err("未找到有效 Steam 头像".to_string());
        }
        let bytes = fetch_url_bytes(&url, 8, MAX_AVATAR_IMAGE_BYTES).await?;
        if bytes.is_empty() {
            return Err("头像图片为空".to_string());
        }
        let ct = detect_image_content_type(&bytes);
        Ok((bytes, ct))
    }
}

async fn fetch_steam_avatar_url_remote(steam64: &str) -> Option<String> {
    let xml_url = format!("https://steamcommunity.com/profiles/{steam64}/?xml=1");
    let bytes = fetch_url_bytes(&xml_url, 8, MAX_XML_BYTES).await.ok()?;
    let text = String::from_utf8_lossy(&bytes);
    parse_steam_avatar_xml(&text)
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
}
