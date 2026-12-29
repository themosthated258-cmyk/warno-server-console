//! 内存出站流量统计（对齐 `web/traffic.py`，UTC+8 日期桶，最多留 31 天）。

use chrono::{FixedOffset, Utc};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};
use warno_core::sync_util::lock_unpoisoned;

const DEFAULT_MONTHLY_BUDGET_GB: f64 = 1024.0;
const MAX_DAYS: usize = 31;

fn now_epoch() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn today_cn() -> String {
    if let Some(tz) = FixedOffset::east_opt(8 * 3600) {
        Utc::now().with_timezone(&tz).format("%Y-%m-%d").to_string()
    } else {
        Utc::now().format("%Y-%m-%d").to_string()
    }
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

#[derive(Debug, Default, Clone)]
struct Bucket {
    bytes: u64,
    requests: u64,
}

#[derive(Debug)]
struct Inner {
    started_at: f64,
    total_bytes: u64,
    total_requests: u64,
    by_category: BTreeMap<String, Bucket>,
    by_user: BTreeMap<String, Bucket>,
    by_day: BTreeMap<String, Bucket>,
}

pub struct TrafficMeter {
    budget_gb: f64,
    inner: Mutex<Inner>,
}

impl Default for TrafficMeter {
    fn default() -> Self {
        Self::new(DEFAULT_MONTHLY_BUDGET_GB)
    }
}

impl TrafficMeter {
    pub fn new(monthly_budget_gb: f64) -> Self {
        let mut by_category = BTreeMap::new();
        for cat in ["api", "sse", "static", "images"] {
            by_category.insert(cat.to_string(), Bucket::default());
        }
        Self {
            budget_gb: monthly_budget_gb.max(1.0),
            inner: Mutex::new(Inner {
                started_at: now_epoch(),
                total_bytes: 0,
                total_requests: 0,
                by_category,
                by_user: BTreeMap::new(),
                by_day: BTreeMap::new(),
            }),
        }
    }

    pub fn record(&self, category: &str, bytes: u64, user: Option<&str>, count_request: bool) {
        let cat = match category {
            "api" | "sse" | "static" | "images" => category,
            _ => "api",
        };
        let uname = user
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("anonymous");
        let day = today_cn();
        let req_inc = u64::from(count_request);

        let mut g = lock_unpoisoned(&self.inner);
        g.total_bytes = g.total_bytes.saturating_add(bytes);
        g.total_requests = g.total_requests.saturating_add(req_inc);

        let cb = g.by_category.entry(cat.to_string()).or_default();
        cb.bytes = cb.bytes.saturating_add(bytes);
        cb.requests = cb.requests.saturating_add(req_inc);

        let ub = g.by_user.entry(uname.to_string()).or_default();
        ub.bytes = ub.bytes.saturating_add(bytes);
        ub.requests = ub.requests.saturating_add(req_inc);

        let db = g.by_day.entry(day).or_default();
        db.bytes = db.bytes.saturating_add(bytes);
        db.requests = db.requests.saturating_add(req_inc);

        while g.by_day.len() > MAX_DAYS {
            if let Some(oldest) = g.by_day.keys().next().cloned() {
                g.by_day.remove(&oldest);
            } else {
                break;
            }
        }
    }

    pub fn snapshot(&self) -> Value {
        let g = lock_unpoisoned(&self.inner);
        let now = now_epoch();
        let today = today_cn();
        let month_prefix = &today[..7];

        let today_bytes = g.by_day.get(&today).map_or(0, |b| b.bytes);
        let month_bytes: u64 = g
            .by_day
            .iter()
            .filter(|(k, _)| k.starts_with(month_prefix))
            .map(|(_, b)| b.bytes)
            .sum();

        let mb = |b: u64| round2((b as f64) / (1024.0 * 1024.0));
        let budget_bytes = self.budget_gb * 1024.0 * 1024.0 * 1024.0;
        let month_pct = if budget_bytes > 0.0 {
            round2((month_bytes as f64) * 100.0 / budget_bytes)
        } else {
            0.0
        };

        let by_category: serde_json::Map<String, Value> = g
            .by_category
            .iter()
            .map(|(k, b)| {
                (
                    k.clone(),
                    json!({ "bytes": b.bytes, "requests": b.requests }),
                )
            })
            .collect();
        let by_user: serde_json::Map<String, Value> = g
            .by_user
            .iter()
            .map(|(k, b)| {
                (
                    k.clone(),
                    json!({ "bytes": b.bytes, "requests": b.requests }),
                )
            })
            .collect();
        let by_day: serde_json::Map<String, Value> = g
            .by_day
            .iter()
            .map(|(k, b)| {
                (
                    k.clone(),
                    json!({ "bytes": b.bytes, "requests": b.requests }),
                )
            })
            .collect();

        json!({
            "started_at": g.started_at,
            "uptime_s": (now - g.started_at).max(0.0).round() as u64,
            "total_bytes": g.total_bytes,
            "total_mb": mb(g.total_bytes),
            "total_requests": g.total_requests,
            "today_bytes": today_bytes,
            "today_mb": mb(today_bytes),
            "month_bytes": month_bytes,
            "month_mb": mb(month_bytes),
            "budget_gb": self.budget_gb,
            "month_pct": month_pct,
            "by_category": by_category,
            "by_user": by_user,
            "by_day": by_day,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn traffic_meter_records_categories_and_users() {
        let m = TrafficMeter::new(100.0);
        m.record("api", 2048, Some("admin"), true);
        m.record("sse", 512, Some("admin"), false);
        m.record("static", 1024, None, true);
        m.record("unknown", 100, Some("bob"), true);
        let snap = m.snapshot();
        assert_eq!(snap["total_bytes"], 3684);
        assert_eq!(snap["total_requests"], 3);
        assert_eq!(snap["by_category"]["api"]["bytes"], 2148);
        assert_eq!(snap["by_category"]["sse"]["bytes"], 512);
        assert_eq!(snap["by_user"]["admin"]["bytes"], 2560);
        assert_eq!(snap["by_user"]["anonymous"]["bytes"], 1024);
    }

    #[test]
    fn today_cn_returns_valid_date_format() {
        let day = today_cn();
        assert_eq!(day.len(), 10);
        assert_eq!(day.as_bytes()[4], b'-');
        assert_eq!(day.as_bytes()[7], b'-');
    }
}
