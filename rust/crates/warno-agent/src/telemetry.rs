//! 零子进程宿主机与容器级健康遥测（Linux 直读 `/proc` + `/sys/fs/cgroup` + `statvfs`，零 fork）。

use serde::Serialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs;
use std::sync::{Arc, Mutex as StdMutex};

use crate::docker::DockerClient;
use crate::state::{CONN_ANOMALY_WINDOW_S, SharedStates, now_epoch_f64, now_epoch_rounded};
use crate::watchdog::count_proc_net_tcp_external;
use warno_core::sync_util::{DEFAULT_BLOCKING_EXEC_TIMEOUT, run_blocking_bounded};

pub const TELEMETRY_INTERVAL_S: u64 = 5;
pub const DB_TIMEOUT_ALERT_WINDOW_S: f64 = 1800.0;

#[derive(Debug, Clone, Default, Serialize)]
pub struct DiskUsage {
    pub path: String,
    pub total_gb: f64,
    pub free_gb: f64,
    pub used_pct: f64,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct HostTelemetry {
    pub cpu_pct: Option<f64>,
    pub mem_total_mb: Option<f64>,
    pub mem_used_mb: Option<f64>,
    pub mem_pct: Option<f64>,
    pub load_1m: Option<f64>,
    pub load_5m: Option<f64>,
    pub load_15m: Option<f64>,
    pub uptime_s: Option<u64>,
    pub disks: Vec<DiskUsage>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct ContainerTelemetry {
    pub name: String,
    pub running: bool,
    pub mem_mb: Option<f64>,
    pub restart_count: u64,
    pub oom_killed: bool,
    pub external_conns: usize,
    pub observers_count: usize,
    pub recent_conn_anomalies: usize,
    pub db_timeout_count: u64,
    pub last_db_timeout_at: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TelemetryAlert {
    pub level: &'static str,
    pub code: &'static str,
    pub target: String,
    pub message: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct TelemetrySnapshot {
    pub ok: bool,
    pub sampled_at: f64,
    pub host: HostTelemetry,
    pub containers: Vec<ContainerTelemetry>,
    pub alerts: Vec<TelemetryAlert>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct CpuSample {
    pub total: u64,
    pub idle: u64,
}

pub fn parse_proc_stat_cpu(text: &str) -> Option<CpuSample> {
    let first = text.lines().next()?;
    let mut parts = first.split_whitespace();
    if parts.next()? != "cpu" {
        return None;
    }
    let vals: Vec<u64> = parts.filter_map(|s| s.parse::<u64>().ok()).collect();
    if vals.len() < 4 {
        return None;
    }
    let idle = vals[3].saturating_add(*vals.get(4).unwrap_or(&0));
    let total: u64 = vals.iter().copied().sum();
    Some(CpuSample { total, idle })
}

pub fn compute_cpu_pct(prev: Option<CpuSample>, cur: CpuSample) -> Option<f64> {
    let p = prev?;
    let dt = cur.total.saturating_sub(p.total);
    if dt == 0 {
        return None;
    }
    let di = cur.idle.saturating_sub(p.idle).min(dt);
    let busy = dt.saturating_sub(di) as f64;
    Some(((busy / dt as f64) * 1000.0).round() / 10.0)
}

pub fn parse_proc_meminfo(text: &str) -> Option<(f64, f64, f64)> {
    let mut map: HashMap<&str, f64> = HashMap::new();
    for line in text.lines() {
        let Some((k, rest)) = line.split_once(':') else {
            continue;
        };
        if let Some(val) = rest
            .split_whitespace()
            .next()
            .and_then(|s| s.parse::<f64>().ok())
        {
            map.insert(k.trim(), val);
        }
    }
    let total_kb = *map.get("MemTotal")?;
    if total_kb <= 0.0 {
        return None;
    }
    let avail_kb = map.get("MemAvailable").copied().unwrap_or_else(|| {
        map.get("MemFree").copied().unwrap_or(0.0)
            + map.get("Buffers").copied().unwrap_or(0.0)
            + map.get("Cached").copied().unwrap_or(0.0)
    });
    let used_kb = (total_kb - avail_kb).max(0.0);
    let total_mb = (total_kb / 1024.0 * 10.0).round() / 10.0;
    let used_mb = (used_kb / 1024.0 * 10.0).round() / 10.0;
    let pct = ((used_kb / total_kb) * 1000.0).round() / 10.0;
    Some((total_mb, used_mb, pct))
}

pub fn parse_proc_loadavg(text: &str) -> Option<(f64, f64, f64)> {
    let mut parts = text.split_whitespace();
    let l1 = parts.next()?.parse::<f64>().ok()?;
    let l5 = parts.next()?.parse::<f64>().ok()?;
    let l15 = parts.next()?.parse::<f64>().ok()?;
    Some((l1, l5, l15))
}

pub fn parse_proc_uptime(text: &str) -> Option<u64> {
    let first = text.split_whitespace().next()?;
    first.parse::<f64>().ok().map(|v| v.max(0.0) as u64)
}

#[cfg(unix)]
#[allow(unsafe_code)]
fn read_disk_usage(path: &str) -> Option<DiskUsage> {
    use std::ffi::CString;
    use std::path::Path;
    if !Path::new(path).exists() {
        return None;
    }
    let cpath = CString::new(path).ok()?;
    // SAFETY: `libc::statvfs` 是 POD C 结构体，全零初始化合法；`cpath` 为以 NUL 结尾的有效只读路径指针，
    // 且由用户在生产验收规则中明确书面豁免此单行只读磁盘用量查询。
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::statvfs(cpath.as_ptr(), &mut stat) };
    if rc != 0 {
        return None;
    }
    let block_size = if stat.f_frsize > 0 {
        stat.f_frsize as f64
    } else {
        stat.f_bsize as f64
    };
    let total_bytes = (stat.f_blocks as f64) * block_size;
    let avail_bytes = (stat.f_bavail as f64) * block_size;
    if total_bytes <= 0.0 {
        return None;
    }
    let gib = 1024.0 * 1024.0 * 1024.0;
    let total_gb = (total_bytes / gib * 10.0).round() / 10.0;
    let free_gb = (avail_bytes / gib * 10.0).round() / 10.0;
    let used_pct = (((total_bytes - avail_bytes).max(0.0) / total_bytes) * 1000.0).round() / 10.0;
    Some(DiskUsage {
        path: path.to_string(),
        total_gb,
        free_gb,
        used_pct,
    })
}

#[cfg(not(unix))]
fn read_disk_usage(_path: &str) -> Option<DiskUsage> {
    None
}

fn read_container_cgroup_mem_mb(container_id: &str) -> Option<f64> {
    if container_id.is_empty() {
        return None;
    }
    let candidates = [
        format!("/sys/fs/cgroup/system.slice/docker-{container_id}.scope/memory.current"),
        format!("/sys/fs/cgroup/docker/{container_id}/memory.current"),
        format!("/sys/fs/cgroup/memory/docker/{container_id}/memory.usage_in_bytes"),
    ];
    for p in candidates {
        if let Ok(raw) = fs::read_to_string(&p)
            && let Ok(bytes) = raw.trim().parse::<f64>()
        {
            return Some((bytes / (1024.0 * 1024.0) * 10.0).round() / 10.0);
        }
    }
    None
}

pub fn evaluate_alerts(
    host: &HostTelemetry,
    containers: &[ContainerTelemetry],
) -> Vec<TelemetryAlert> {
    evaluate_alerts_at(host, containers, now_epoch_f64())
}

pub fn evaluate_alerts_at(
    host: &HostTelemetry,
    containers: &[ContainerTelemetry],
    now: f64,
) -> Vec<TelemetryAlert> {
    let mut alerts = Vec::new();
    if let Some(pct) = host.mem_pct {
        if pct >= 93.0 {
            alerts.push(TelemetryAlert {
                level: "critical",
                code: "host_mem_high",
                target: "host".to_string(),
                message: format!("宿主机内存占用高达 {pct:.1}%"),
            });
        } else if pct >= 85.0 {
            alerts.push(TelemetryAlert {
                level: "warn",
                code: "host_mem_high",
                target: "host".to_string(),
                message: format!("宿主机内存占用偏高 ({pct:.1}%)"),
            });
        }
    }
    for d in &host.disks {
        let free_pct = (100.0 - d.used_pct).max(0.0);
        if free_pct <= 8.0 {
            alerts.push(TelemetryAlert {
                level: "critical",
                code: "host_disk_low",
                target: d.path.clone(),
                message: format!(
                    "磁盘 {} 剩余仅 {:.1} GB ({free_pct:.1}%)",
                    d.path, d.free_gb
                ),
            });
        } else if free_pct <= 15.0 {
            alerts.push(TelemetryAlert {
                level: "warn",
                code: "host_disk_low",
                target: d.path.clone(),
                message: format!(
                    "磁盘 {} 空间偏紧，剩余 {:.1} GB ({free_pct:.1}%)",
                    d.path, d.free_gb
                ),
            });
        }
    }
    for c in containers {
        if c.oom_killed {
            alerts.push(TelemetryAlert {
                level: "critical",
                code: "container_oom",
                target: c.name.clone(),
                message: format!("容器 {} 发生过 OOM 强杀", c.name),
            });
        }
        if c.db_timeout_count > 0
            && c.last_db_timeout_at
                .is_some_and(|ts| (now - ts) <= DB_TIMEOUT_ALERT_WINDOW_S)
        {
            alerts.push(TelemetryAlert {
                level: "warn",
                code: "eugen_db_timeout",
                target: c.name.clone(),
                message: format!(
                    "容器 {} 近 30 分钟内出现 Eugen 战绩库写入超时（启动以来累计 {} 次）",
                    c.name, c.db_timeout_count
                ),
            });
        }
        if c.recent_conn_anomalies >= 5 {
            alerts.push(TelemetryAlert {
                level: "warn",
                code: "conn_anomaly_spike",
                target: c.name.clone(),
                message: format!(
                    "容器 {} 近 60s 内出现 {} 次连接失败/异常包",
                    c.name, c.recent_conn_anomalies
                ),
            });
        }
    }
    alerts
}

fn sample_host_blocking(mut prev_cpu: Option<CpuSample>) -> (HostTelemetry, Option<CpuSample>) {
    let mut host = HostTelemetry::default();

    if let Ok(stat_txt) = fs::read_to_string("/proc/stat")
        && let Some(cur) = parse_proc_stat_cpu(&stat_txt)
    {
        host.cpu_pct = compute_cpu_pct(prev_cpu, cur);
        prev_cpu = Some(cur);
    }
    if let Ok(mem_txt) = fs::read_to_string("/proc/meminfo")
        && let Some((tot, used, pct)) = parse_proc_meminfo(&mem_txt)
    {
        host.mem_total_mb = Some(tot);
        host.mem_used_mb = Some(used);
        host.mem_pct = Some(pct);
    }
    if let Ok(load_txt) = fs::read_to_string("/proc/loadavg")
        && let Some((l1, l5, l15)) = parse_proc_loadavg(&load_txt)
    {
        host.load_1m = Some(l1);
        host.load_5m = Some(l5);
        host.load_15m = Some(l15);
    }
    if let Ok(up_txt) = fs::read_to_string("/proc/uptime") {
        host.uptime_s = parse_proc_uptime(&up_txt);
    }

    // 检查根目录与 Docker 数据目录磁盘余量（若挂载点容量完全一致去重避免重复告警）
    if let Some(root_d) = read_disk_usage("/") {
        let root_tot = root_d.total_gb;
        let root_free = root_d.free_gb;
        host.disks.push(root_d);
        if let Some(docker_d) = read_disk_usage("/var/lib/docker")
            && ((docker_d.total_gb - root_tot).abs() > 0.2
                || (docker_d.free_gb - root_free).abs() > 0.2)
        {
            host.disks.push(docker_d);
        }
    }
    (host, prev_cpu)
}

pub async fn sample_telemetry(
    docker: &DockerClient,
    states: &SharedStates,
    prev_cpu: &mut Option<CpuSample>,
) -> TelemetrySnapshot {
    let prev_in = *prev_cpu;
    let (host, next_cpu) = run_blocking_bounded(
        "采集宿主机遥测指标",
        DEFAULT_BLOCKING_EXEC_TIMEOUT,
        move || sample_host_blocking(prev_in),
    )
    .await
    .unwrap_or_else(|_| (HostTelemetry::default(), prev_in));
    *prev_cpu = next_cpu;

    // 一次读取 /proc/net/tcp(6)，供所有容器共享统计外部连接数
    let tcp4 = fs::read_to_string("/proc/net/tcp").unwrap_or_default();
    let tcp6 = fs::read_to_string("/proc/net/tcp6").unwrap_or_default();

    let rooms: Vec<(String, crate::state::SharedRoomState)> = {
        let g = states.read().await;
        g.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
    };

    let now = now_epoch_f64();
    let mut containers = Vec::with_capacity(rooms.len());
    for (name, st_arc) in rooms {
        let (running, observers_count, recent_conn_anomalies, db_timeout_count, last_db_timeout_at) = {
            let st = st_arc.lock().await;
            (
                st.server.container_running,
                st.observers.len(),
                st.recent_conn_anomalies(now, CONN_ANOMALY_WINDOW_S),
                st.server.db_timeout_count,
                st.server.last_db_timeout_at,
            )
        };
        let mut ct = ContainerTelemetry {
            name: name.clone(),
            running,
            observers_count,
            recent_conn_anomalies,
            db_timeout_count,
            last_db_timeout_at,
            ..ContainerTelemetry::default()
        };
        if let Some(meta) = docker.telemetry_meta(&name).await {
            ct.mem_mb = read_container_cgroup_mem_mb(&meta.id);
            ct.restart_count = meta.restart_count;
            ct.oom_killed = meta.oom_killed;
            if !meta.ports.is_empty() {
                ct.external_conns = count_proc_net_tcp_external(&tcp4, &meta.ports)
                    + count_proc_net_tcp_external(&tcp6, &meta.ports);
            }
        }
        containers.push(ct);
    }

    let alerts = evaluate_alerts_at(&host, &containers, now);
    TelemetrySnapshot {
        ok: true,
        sampled_at: now_epoch_rounded(),
        host,
        containers,
        alerts,
    }
}

pub fn snapshot_to_json(snap: &TelemetrySnapshot) -> Value {
    json!(snap)
}

pub fn spawn_telemetry_loop(
    docker: DockerClient,
    states: SharedStates,
    cache: Arc<StdMutex<TelemetrySnapshot>>,
) {
    tokio::spawn(async move {
        let mut prev_cpu: Option<CpuSample> = None;
        loop {
            let snap = sample_telemetry(&docker, &states, &mut prev_cpu).await;
            if let Ok(mut g) = cache.lock() {
                *g = snap;
            }
            tokio::time::sleep(std::time::Duration::from_secs(TELEMETRY_INTERVAL_S)).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_linux_proc_metrics_accurately() {
        let stat1 = "cpu  100 0 50 850 0 0 0 0 0 0\ncpu0 50 0 25 425 0 0 0 0 0 0\n";
        let stat2 = "cpu  140 0 60 900 0 0 0 0 0 0\n";
        let s1 = parse_proc_stat_cpu(stat1).unwrap();
        let s2 = parse_proc_stat_cpu(stat2).unwrap();
        // dt = 100, di = 50 => 50.0%
        assert_eq!(compute_cpu_pct(Some(s1), s2), Some(50.0));

        let mem =
            "MemTotal:       4096000 kB\nMemFree:        512000 kB\nMemAvailable:   1024000 kB\n";
        let (tot, used, pct) = parse_proc_meminfo(mem).unwrap();
        assert_eq!(tot, 4000.0);
        assert_eq!(used, 3000.0);
        assert_eq!(pct, 75.0);

        assert_eq!(
            parse_proc_loadavg("0.42 0.31 0.25 1/234 5678\n"),
            Some((0.42, 0.31, 0.25))
        );
        assert_eq!(parse_proc_uptime("123456.78 987654.32\n"), Some(123456));
    }

    #[test]
    fn evaluates_host_and_container_alerts() {
        let host = HostTelemetry {
            mem_pct: Some(88.5),
            disks: vec![DiskUsage {
                path: "/".to_string(),
                total_gb: 40.0,
                free_gb: 2.5,
                used_pct: 93.8,
            }],
            ..HostTelemetry::default()
        };
        let now = 1_800_000_000.0;
        let containers = vec![ContainerTelemetry {
            name: "warno-server1".to_string(),
            running: true,
            oom_killed: true,
            recent_conn_anomalies: 7,
            db_timeout_count: 2,
            last_db_timeout_at: Some(now - 60.0),
            ..ContainerTelemetry::default()
        }];
        let alerts = evaluate_alerts_at(&host, &containers, now);
        let codes: Vec<&str> = alerts.iter().map(|a| a.code).collect();
        assert!(codes.contains(&"host_mem_high"));
        assert!(codes.contains(&"host_disk_low"));
        assert!(codes.contains(&"container_oom"));
        assert!(codes.contains(&"eugen_db_timeout"));
        assert!(codes.contains(&"conn_anomaly_spike"));
    }

    #[test]
    fn eugen_db_timeout_alert_clears_after_window() {
        let host = HostTelemetry::default();
        let now = 1_800_000_000.0;

        // 超过 30 分钟窗口（31 分钟前）：历史计数仍在，但自动消灯
        let stale = vec![ContainerTelemetry {
            name: "warno-server1".to_string(),
            running: true,
            db_timeout_count: 14,
            last_db_timeout_at: Some(now - DB_TIMEOUT_ALERT_WINDOW_S - 60.0),
            ..ContainerTelemetry::default()
        }];
        assert!(evaluate_alerts_at(&host, &stale, now).is_empty());

        // 缺少时间戳：不误报
        let no_ts = vec![ContainerTelemetry {
            name: "warno-server2".to_string(),
            running: true,
            db_timeout_count: 5,
            last_db_timeout_at: None,
            ..ContainerTelemetry::default()
        }];
        assert!(evaluate_alerts_at(&host, &no_ts, now).is_empty());

        // 窗口内（10 分钟前）：正常告警并保留历史累计计数
        let recent = vec![ContainerTelemetry {
            name: "warno-server3".to_string(),
            running: true,
            db_timeout_count: 9,
            last_db_timeout_at: Some(now - 600.0),
            ..ContainerTelemetry::default()
        }];
        let alerts = evaluate_alerts_at(&host, &recent, now);
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].code, "eugen_db_timeout");
        assert!(alerts[0].message.contains("累计 9 次"));
    }
}
