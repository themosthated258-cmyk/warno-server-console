//! 轻量级 HTTP 可观测性：无锁请求单号生成 + 固定容量 API 延迟环形统计（p50 / p95 / p99 + 错误率）。
//! 内存物理封顶（512 条延迟样本 + 20 条最近异常/慢请求），绝不产生无界队列。

use serde::Serialize;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use warno_core::sync_util::lock_unpoisoned;
use warno_core::time_util::utc_now_timestamp;

pub const LATENCY_WINDOW_SIZE: usize = 512;
pub const MAX_RECENT_ISSUES: usize = 20;
pub const SLOW_THRESHOLD_MS: f64 = 500.0;
pub const OPS_SLOW_THRESHOLD_MS: f64 = 30_000.0;

pub fn is_long_ops_endpoint(method: &str, path: &str) -> bool {
    if !method.eq_ignore_ascii_case("POST") {
        return false;
    }
    if path.starts_with("/api/rooms/")
        && [
            "/restart",
            "/restart-all",
            "/ban-sync",
            "/restore",
            "/delete",
        ]
        .iter()
        .any(|suffix| path.ends_with(*suffix))
    {
        return true;
    }
    const OPS_PREFIXES: [&str; 3] = [
        "/api/admin/app-update/apply",
        "/api/admin/data-sync",
        "/api/admin/snapshots",
    ];
    OPS_PREFIXES.iter().any(|prefix| {
        path == *prefix
            || path
                .strip_prefix(*prefix)
                .is_some_and(|rest| rest.starts_with('/'))
    })
}

static REQ_SEQ: AtomicU64 = AtomicU64::new(1);

/// 生成紧凑、线程安全、带实例短前缀的请求追踪单号（用于 `X-Request-Id` 与日志关联）。
pub fn next_request_id(instance_id: &str) -> String {
    let seq = REQ_SEQ.fetch_add(1, Ordering::Relaxed);
    let prefix: String = instance_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(4)
        .collect();
    let tag = if prefix.is_empty() { "web" } else { &prefix };
    format!("{tag}-{seq:06x}")
}

#[derive(Debug, Clone, Serialize)]
pub struct IssueRecord {
    pub req_id: String,
    pub at: i64,
    pub method: String,
    pub path: String,
    pub status: u16,
    pub elapsed_ms: f64,
    pub kind: String,
}

#[derive(Debug)]
struct Inner {
    samples: Vec<f64>,
    write_idx: usize,
    total_requests: u64,
    ops_requests: u64,
    err_4xx: u64,
    err_5xx: u64,
    slow_count: u64,
    recent_issues: VecDeque<IssueRecord>,
}

impl Inner {
    fn new() -> Self {
        Self {
            samples: Vec::with_capacity(LATENCY_WINDOW_SIZE),
            write_idx: 0,
            total_requests: 0,
            ops_requests: 0,
            err_4xx: 0,
            err_5xx: 0,
            slow_count: 0,
            recent_issues: VecDeque::with_capacity(MAX_RECENT_ISSUES),
        }
    }
}

pub struct LatencyRing {
    inner: Mutex<Inner>,
}

impl Default for LatencyRing {
    fn default() -> Self {
        Self::new()
    }
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let rank = ((p / 100.0) * (sorted.len() as f64)).ceil() as usize;
    let idx = rank.saturating_sub(1).min(sorted.len() - 1);
    sorted.get(idx).copied().unwrap_or(0.0)
}

fn sanitize_path(path: &str) -> String {
    let mut out = String::new();
    for ch in path.chars() {
        if out.len() >= 128 {
            out.push_str("...");
            break;
        }
        if !ch.is_control() {
            out.push(ch);
        }
    }
    out
}

impl LatencyRing {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(Inner::new()),
        }
    }

    pub fn record(&self, method: &str, path: &str, status: u16, elapsed_ms: f64, req_id: &str) {
        let ms = if elapsed_ms.is_finite() && elapsed_ms >= 0.0 {
            elapsed_ms
        } else {
            0.0
        };
        let is_5xx = status >= 500;
        let is_4xx = (400..500).contains(&status);
        let is_ops = is_long_ops_endpoint(method, path);
        let slow_threshold_ms = if is_ops {
            OPS_SLOW_THRESHOLD_MS
        } else {
            SLOW_THRESHOLD_MS
        };
        let is_slow = ms >= slow_threshold_ms;

        let mut g = lock_unpoisoned(&self.inner);
        g.total_requests = g.total_requests.saturating_add(1);
        if is_ops {
            g.ops_requests = g.ops_requests.saturating_add(1);
        }
        if is_5xx {
            g.err_5xx = g.err_5xx.saturating_add(1);
        } else if is_4xx {
            g.err_4xx = g.err_4xx.saturating_add(1);
        }
        if is_slow {
            g.slow_count = g.slow_count.saturating_add(1);
        }

        if !is_ops {
            if g.samples.len() < LATENCY_WINDOW_SIZE {
                g.samples.push(ms);
            } else {
                let idx = g.write_idx % LATENCY_WINDOW_SIZE;
                if let Some(slot) = g.samples.get_mut(idx) {
                    *slot = ms;
                }
                g.write_idx = (idx + 1) % LATENCY_WINDOW_SIZE;
            }
        }

        if is_5xx || is_slow {
            let safe_path = sanitize_path(path);
            let kind = match (is_5xx, is_slow) {
                (true, true) => "5xx+slow",
                (true, false) => "5xx",
                _ => "slow",
            };
            if g.recent_issues.len() >= MAX_RECENT_ISSUES {
                g.recent_issues.pop_front();
            }
            g.recent_issues.push_back(IssueRecord {
                req_id: req_id.to_string(),
                at: utc_now_timestamp(),
                method: method.to_string(),
                path: safe_path.clone(),
                status,
                elapsed_ms: round1(ms),
                kind: kind.to_string(),
            });
            drop(g);
            eprintln!(
                "[web][req={req_id}] {method} {safe_path} status={status} elapsed_ms={:.1} kind={kind}",
                ms
            );
        }
    }

    pub fn snapshot(&self) -> Value {
        let g = lock_unpoisoned(&self.inner);
        let mut sorted = g.samples.clone();
        sorted.sort_by(f64::total_cmp);
        let sample_count = sorted.len();
        let avg_ms = if sample_count > 0 {
            sorted.iter().sum::<f64>() / (sample_count as f64)
        } else {
            0.0
        };
        let p50_ms = percentile(&sorted, 50.0);
        let p95_ms = percentile(&sorted, 95.0);
        let p99_ms = percentile(&sorted, 99.0);
        let max_ms = sorted.last().copied().unwrap_or(0.0);
        let denom = g.total_requests.max(1) as f64;
        let err_5xx_rate_pct = if g.total_requests > 0 {
            round2((g.err_5xx as f64) * 100.0 / denom)
        } else {
            0.0
        };
        let err_4xx_rate_pct = if g.total_requests > 0 {
            round2((g.err_4xx as f64) * 100.0 / denom)
        } else {
            0.0
        };
        let issues: Vec<IssueRecord> = g.recent_issues.iter().rev().cloned().collect();

        json!({
            "window_size": LATENCY_WINDOW_SIZE,
            "sample_count": sample_count,
            "slow_threshold_ms": SLOW_THRESHOLD_MS,
            "ops_slow_threshold_ms": OPS_SLOW_THRESHOLD_MS,
            "total_requests": g.total_requests,
            "ops_requests": g.ops_requests,
            "err_4xx": g.err_4xx,
            "err_5xx": g.err_5xx,
            "err_4xx_rate_pct": err_4xx_rate_pct,
            "err_5xx_rate_pct": err_5xx_rate_pct,
            "slow_count": g.slow_count,
            "avg_ms": round1(avg_ms),
            "p50_ms": round1(p50_ms),
            "p95_ms": round1(p95_ms),
            "p99_ms": round1(p99_ms),
            "max_ms": round1(max_ms),
            "recent_issues": issues,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_ids_are_monotonic_and_unique() {
        let a = next_request_id("abcd1234");
        let b = next_request_id("abcd1234");
        assert!(a.starts_with("abcd-"));
        assert!(b.starts_with("abcd-"));
        assert_ne!(a, b);
    }

    #[test]
    fn latency_ring_computes_percentiles_and_bounds_memory() {
        let ring = LatencyRing::new();
        for i in 1..=100 {
            ring.record("GET", "/api/rooms", 200, i as f64, "t-1");
        }
        let snap = ring.snapshot();
        assert_eq!(snap["sample_count"], 100);
        assert_eq!(snap["total_requests"], 100);
        assert_eq!(snap["p50_ms"], 50.0);
        assert_eq!(snap["p95_ms"], 95.0);
        assert_eq!(snap["p99_ms"], 99.0);
        assert_eq!(snap["max_ms"], 100.0);
        assert_eq!(snap["err_5xx"], 0);

        // 超过窗口上限后样本数仍严格封顶在 LATENCY_WINDOW_SIZE
        for i in 0..(LATENCY_WINDOW_SIZE + 50) {
            ring.record("POST", "/api/op", 502, 600.0 + (i as f64 % 10.0), "t-err");
        }
        let snap2 = ring.snapshot();
        assert_eq!(snap2["sample_count"], LATENCY_WINDOW_SIZE);
        assert_eq!(
            snap2["recent_issues"].as_array().map(Vec::len),
            Some(MAX_RECENT_ISSUES)
        );
        assert!(snap2["err_5xx"].as_u64().unwrap_or(0) >= 500);
    }

    #[test]
    fn long_ops_endpoint_matching_is_post_only_and_path_scoped() {
        assert!(is_long_ops_endpoint(
            "POST",
            "/api/rooms/VPS1%2Fwarno-server2/restart"
        ));
        assert!(is_long_ops_endpoint(
            "POST",
            "/api/rooms/VPS1%2Fwarno-server2/ban-sync"
        ));
        assert!(is_long_ops_endpoint("POST", "/api/rooms/r1/restart-all"));
        assert!(is_long_ops_endpoint("POST", "/api/admin/app-update/apply"));
        assert!(is_long_ops_endpoint("POST", "/api/admin/data-sync"));
        assert!(is_long_ops_endpoint("POST", "/api/admin/data-sync/check"));
        assert!(is_long_ops_endpoint(
            "POST",
            "/api/admin/snapshots/12/rollback"
        ));
        assert!(!is_long_ops_endpoint(
            "GET",
            "/api/rooms/VPS1%2Fwarno-server2/restart"
        ));
        assert!(!is_long_ops_endpoint("POST", "/api/rooms/r1/status"));
        assert!(!is_long_ops_endpoint("POST", "/api/rooms"));
    }

    #[test]
    fn ops_endpoints_are_excluded_from_latency_percentiles_but_still_audited() {
        let ring = LatencyRing::new();
        for _ in 0..10 {
            ring.record("GET", "/api/rooms", 200, 100.0, "t-normal");
        }
        ring.record(
            "POST",
            "/api/rooms/VPS1%2Fwarno-server2/restart",
            200,
            6266.0,
            "t-restart",
        );
        let snap = ring.snapshot();
        assert_eq!(snap["sample_count"], 10);
        assert_eq!(snap["p99_ms"], 100.0);
        assert_eq!(snap["max_ms"], 100.0);
        assert_eq!(snap["slow_count"], 0);
        assert_eq!(snap["ops_requests"], 1);
        assert_eq!(snap["total_requests"], 11);
        assert_eq!(snap["recent_issues"].as_array().map(Vec::len), Some(0));

        // 运维接口 5xx 仍记入错误与最近异常，且不污染延迟样本
        ring.record(
            "POST",
            "/api/rooms/VPS1%2Fwarno-server2/restart",
            500,
            1200.0,
            "t-restart-err",
        );
        let snap2 = ring.snapshot();
        assert_eq!(snap2["err_5xx"], 1);
        assert_eq!(snap2["sample_count"], 10);
        assert_eq!(snap2["recent_issues"].as_array().map(Vec::len), Some(1));

        // 超过 30 秒的运维接口仍记为慢请求
        ring.record(
            "POST",
            "/api/rooms/VPS1%2Fwarno-server2/restart",
            200,
            35_000.0,
            "t-restart-slow",
        );
        let snap3 = ring.snapshot();
        assert_eq!(snap3["slow_count"], 1);
        assert_eq!(snap3["sample_count"], 10);
        assert_eq!(snap3["ops_requests"], 3);
        assert_eq!(snap3["recent_issues"].as_array().map(Vec::len), Some(2));
    }
}
