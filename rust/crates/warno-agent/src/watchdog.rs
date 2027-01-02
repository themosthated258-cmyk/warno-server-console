//! 内置看门狗（对齐 `watchdog/warno_watchdog.sh v2.2`，直读 `/proc/net/tcp(6)` 零子进程防误杀）。

use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::process::Command;

use crate::docker::{DockerClient, exposed_host_ports};
use crate::state::now_epoch_f64;

pub const STARTUP_INITIAL_DELAY_SECS: u64 = 3;
pub const STARTUP_GRACE_SECS: u64 = 15;

pub(crate) fn in_startup_grace(elapsed_secs: u64) -> bool {
    elapsed_secs < STARTUP_GRACE_SECS
}

#[derive(Debug, Clone)]
pub struct WatchdogConfig {
    pub alert_only: bool,
    pub stale_min: u64,
    pub rcon_stale_sec: u64,
    pub second_wait_sec: u64,
    pub check_interval_sec: u64,
    pub cooldown_sec: u64,
    pub daily_max: u32,
    pub name_prefix: String,
    pub discover_from_agent: bool,
    pub game_port_start: u16,
    pub agent_env_file: PathBuf,
    pub agent_cert_file: PathBuf,
    pub state_dir: PathBuf,
    pub agent_url_override: Option<String>,
    pub agent_token_override: Option<String>,
}

impl Default for WatchdogConfig {
    fn default() -> Self {
        Self {
            alert_only: true,
            stale_min: 10,
            rcon_stale_sec: 120,
            second_wait_sec: 60,
            check_interval_sec: 60,
            cooldown_sec: 1800,
            daily_max: 5,
            name_prefix: "warno-server".to_string(),
            discover_from_agent: true,
            game_port_start: 13128,
            agent_env_file: PathBuf::from("/etc/warno_agent.env"),
            agent_cert_file: PathBuf::from("/etc/warno_agent/cert.pem"),
            state_dir: PathBuf::from("/var/lib/warno-watchdog"),
            agent_url_override: None,
            agent_token_override: None,
        }
    }
}

fn load_env_map(path: &Path) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let Ok(text) = fs::read_to_string(path) else {
        return map;
    };
    for line in text.lines() {
        let s = line.trim();
        if s.is_empty() || s.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = s.split_once('=') {
            map.insert(k.trim().to_string(), v.trim().trim_matches('"').to_string());
        }
    }
    map
}

fn wlog(msg: &str) {
    println!(
        "{} [warno-watchdog] {msg}",
        warno_core::time_util::local_now_ymd_hms()
    );
}

/// 解析 Linux `/proc/net/tcp` 或 `/proc/net/tcp6` 文本，统计指定本地端口上
/// 状态为 `01`（ESTABLISHED）且远端非回环（`127.0.0.1` / `::1`）的连接数。
pub fn count_proc_net_tcp_external(text: &str, ports: &[u16]) -> usize {
    if ports.is_empty() {
        return 0;
    }
    let mut count = 0usize;
    for line in text.lines().skip(1) {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 4 {
            continue;
        }
        if fields[3] != "01" {
            continue;
        }
        let Some((_, local_port_hex)) = fields[1].split_once(':') else {
            continue;
        };
        let Ok(local_port) = u16::from_str_radix(local_port_hex, 16) else {
            continue;
        };
        if !ports.contains(&local_port) {
            continue;
        }
        let Some((rem_ip_hex, _)) = fields[2].split_once(':') else {
            continue;
        };
        let is_loopback = if rem_ip_hex.len() == 8 {
            // IPv4 小端 127.0.0.1 -> 0100007F（大端 7F000001）
            rem_ip_hex.eq_ignore_ascii_case("0100007F")
                || rem_ip_hex.eq_ignore_ascii_case("7F000001")
        } else if rem_ip_hex.len() == 32 {
            rem_ip_hex.eq_ignore_ascii_case("00000000000000000000000001000000")
                || rem_ip_hex.eq_ignore_ascii_case("0000000000000000FFFF00000100007F")
        } else {
            false
        };
        if !is_loopback {
            count += 1;
        }
    }
    count
}

async fn count_external_conns(docker: &DockerClient, name: &str, cfg: &WatchdogConfig) -> usize {
    let mut ports = docker
        .inspect_raw(name, true)
        .await
        .map(|info| exposed_host_ports(&info))
        .unwrap_or_default();
    if ports.is_empty()
        && let Some(suffix) = name.strip_prefix(&cfg.name_prefix)
        && let Ok(idx) = suffix.parse::<u16>()
        && idx > 0
    {
        ports.push(cfg.game_port_start.saturating_add(idx - 1));
    }
    if ports.is_empty() {
        return 0;
    }

    let mut read_any = false;
    let mut total = 0usize;
    for path in ["/proc/net/tcp", "/proc/net/tcp6"] {
        if let Ok(content) = fs::read_to_string(path) {
            read_any = true;
            total += count_proc_net_tcp_external(&content, &ports);
        }
    }
    if read_any {
        return total;
    }

    // 非 Linux 或无法读 /proc 时兜底 ss
    for p in ports {
        if let Ok(Ok(out)) = tokio::time::timeout(
            Duration::from_secs(5),
            Command::new("ss")
                .args(["-tn", "state", "established", &format!("( sport = :{p} )")])
                .output(),
        )
        .await
        {
            let text = String::from_utf8_lossy(&out.stdout);
            for line in text.lines().skip(1) {
                let peer = line.split_whitespace().nth(4).unwrap_or("");
                if !peer.is_empty() && !peer.starts_with("127.0.0.1") && !peer.starts_with("[::1]")
                {
                    total += 1;
                }
            }
        }
    }
    total
}

#[derive(Debug)]
struct NoVerifyCert;

impl rustls::client::danger::ServerCertVerifier for NoVerifyCert {
    fn verify_server_cert(
        &self,
        _: &rustls::pki_types::CertificateDer<'_>,
        _: &[rustls::pki_types::CertificateDer<'_>],
        _: &rustls::pki_types::ServerName<'_>,
        _: &[u8],
        _: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &rustls::pki_types::CertificateDer<'_>,
        _: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
    }
    fn verify_tls13_signature(
        &self,
        _: &[u8],
        _: &rustls::pki_types::CertificateDer<'_>,
        _: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
    }
    #[allow(deprecated)]
    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        rustls::crypto::ring::default_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

async fn local_agent_get_json(cfg: &WatchdogConfig, path: &str) -> Option<Value> {
    let env_map = load_env_map(&cfg.agent_env_file);
    let token = cfg
        .agent_token_override
        .clone()
        .or_else(|| env_map.get("WARNO_AGENT_TOKEN").cloned())
        .unwrap_or_default();
    let port: u16 = env_map
        .get("WARNO_AGENT_PORT")
        .and_then(|s| s.parse().ok())
        .unwrap_or(27960);

    let (primary_tls, host, use_port) = if let Some(ref ov) = cfg.agent_url_override {
        let stripped = ov.trim_end_matches('/');
        let tls = stripped.starts_with("https://");
        let rest = stripped
            .trim_start_matches("https://")
            .trim_start_matches("http://");
        let (h, p) = match rest.split_once(':') {
            Some((hh, pp)) => (hh.to_string(), pp.parse::<u16>().unwrap_or(port)),
            None => (rest.to_string(), if tls { 443 } else { 80 }),
        };
        (tls, h, p)
    } else {
        (cfg.agent_cert_file.exists(), "127.0.0.1".to_string(), port)
    };

    for is_tls in [primary_tls, !primary_tls] {
        let req = format!(
            "GET {path} HTTP/1.1\r\nHost: {host}:{use_port}\r\nX-Agent-Token: {token}\r\nConnection: close\r\n\r\n"
        );
        let addr = format!("{host}:{use_port}");
        let res = tokio::time::timeout(Duration::from_secs(4), async {
            let stream = TcpStream::connect(&addr).await.ok()?;
            let mut raw = Vec::new();
            if is_tls {
                #[allow(deprecated)]
                let tls_cfg = rustls::ClientConfig::builder()
                    .dangerous()
                    .with_custom_certificate_verifier(Arc::new(NoVerifyCert))
                    .with_no_client_auth();
                let connector = tokio_rustls::TlsConnector::from(Arc::new(tls_cfg));
                let server_name =
                    rustls::pki_types::ServerName::try_from("localhost".to_string()).ok()?;
                let mut tls_stream = connector.connect(server_name, stream).await.ok()?;
                tls_stream.write_all(req.as_bytes()).await.ok()?;
                tls_stream.read_to_end(&mut raw).await.ok()?;
            } else {
                let mut s = stream;
                s.write_all(req.as_bytes()).await.ok()?;
                s.read_to_end(&mut raw).await.ok()?;
            }
            let sep = raw.windows(4).position(|w| w == b"\r\n\r\n")?;
            serde_json::from_slice::<Value>(&raw[sep + 4..]).ok()
        })
        .await
        .ok()
        .flatten();
        if res.is_some() {
            return res;
        }
        if cfg.agent_url_override.is_some() {
            break;
        }
    }
    None
}

async fn container_log_age_s(docker: &DockerClient, name: &str) -> Option<f64> {
    let ep = docker.container_log_last_epoch(name).await?;
    Some((now_epoch_f64() - ep).max(0.0))
}

fn extract_room_metrics(v: &Value) -> (Option<f64>, Option<i64>) {
    let rcon_at = v.get("rcon_at").and_then(Value::as_f64);
    let p_srv = v
        .get("server")
        .and_then(|s| s.get("players_count"))
        .and_then(Value::as_i64);
    let p_on = v.get("online_count").and_then(Value::as_i64);
    let pc = match (p_srv, p_on) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => v
            .get("online_players")
            .and_then(Value::as_array)
            .map(|a| a.len() as i64),
    };
    (rcon_at, pc)
}

async fn do_restart(docker: &DockerClient, cfg: &WatchdogConfig, name: &str, why: &str) {
    let _ = fs::create_dir_all(&cfg.state_dir);
    let last_file = cfg.state_dir.join(format!("{name}.last"));
    let day_file = cfg.state_dir.join(format!("{name}.day"));
    let now = now_epoch_f64() as u64;
    let today = warno_core::time_util::local_now_ymd();

    if let Ok(s) = fs::read_to_string(&last_file)
        && let Ok(last_ts) = s.trim().parse::<u64>()
        && now.saturating_sub(last_ts) < cfg.cooldown_sec
    {
        wlog(&format!(
            "SKIP {name} 冷却中（{}s 内已重启过）",
            cfg.cooldown_sec
        ));
        return;
    }

    let mut day_count = 0u32;
    if let Ok(s) = fs::read_to_string(&day_file) {
        let mut parts = s.split_whitespace();
        if parts.next() == Some(today.as_str()) {
            day_count = parts.next().and_then(|x| x.parse().ok()).unwrap_or(0);
        }
    }
    if day_count >= cfg.daily_max {
        wlog(&format!(
            "SKIP {name} 今日已达重启上限（{} 次）",
            cfg.daily_max
        ));
        return;
    }
    if cfg.alert_only {
        wlog(&format!("ALERT(只告警，不重启) {name} 原因：{why}"));
        return;
    }

    wlog(&format!("RESTART {name} 原因：{why}"));
    match docker.restart_container(name).await {
        Ok(()) => {
            let _ = fs::write(&last_file, format!("{now}\n"));
            let _ = fs::write(&day_file, format!("{today} {}\n", day_count + 1));
        }
        Err(e) => {
            wlog(&format!("ERROR {name} 执行 docker restart 失败: {e}"));
        }
    }
}

pub async fn run_watchdog_loop(cfg: WatchdogConfig) {
    let docker = DockerClient::new();
    let _ = fs::create_dir_all(&cfg.state_dir);
    wlog(&format!(
        "===== 启动 rust watchdog v2.2 ALERT_ONLY={} STALE_MIN={} RCON_STALE_SEC={} SECOND_WAIT={} =====",
        u8::from(cfg.alert_only),
        cfg.stale_min,
        cfg.rcon_stale_sec,
        cfg.second_wait_sec
    ));

    let started_at = std::time::Instant::now();
    tokio::time::sleep(Duration::from_secs(STARTUP_INITIAL_DELAY_SECS)).await;
    let mut startup_wait_logged = false;
    let mut fail_streak = 0u64;
    loop {
        if local_agent_get_json(&cfg, "/health").await.is_none() {
            if in_startup_grace(started_at.elapsed().as_secs()) && fail_streak == 0 {
                if !startup_wait_logged {
                    startup_wait_logged = true;
                    wlog("INFO 采集器启动中，等待就绪后重试…");
                }
                tokio::time::sleep(Duration::from_secs(3)).await;
                continue;
            }
            fail_streak += 1;
            if fail_streak == 1 || fail_streak.is_multiple_of(5) {
                wlog(&format!(
                    "WARN 采集器不可达（连续 {fail_streak} 轮），看门狗降级为只告警、不执行任何重启"
                ));
            }
            tokio::time::sleep(Duration::from_secs(cfg.check_interval_sec)).await;
            continue;
        }
        if fail_streak > 0 {
            wlog(&format!(
                "INFO 采集器连接已恢复（此前连续不可达 {fail_streak} 轮）"
            ));
            fail_streak = 0;
        }

        let mut names = Vec::new();
        if cfg.discover_from_agent
            && let Some(v) = local_agent_get_json(&cfg, "/servers").await
            && let Some(cs) = v.get("containers")
        {
            if let Some(arr) = cs.as_array() {
                for item in arr {
                    if let Some(n) = item.as_str() {
                        names.push(n.to_string());
                    }
                }
            } else if let Some(map) = cs.as_object() {
                for k in map.keys() {
                    names.push(k.clone());
                }
            }
        }
        if names.is_empty() {
            names = docker.discover_containers(&cfg.name_prefix).await;
        }
        names.sort();
        names.dedup();

        let stale_limit = (cfg.stale_min * 60) as f64;
        for name in names {
            let Some(age) = container_log_age_s(&docker, &name).await else {
                wlog(&format!("ALERT {name} 读不到日志时间（不动作）"));
                continue;
            };
            if age <= stale_limit {
                continue;
            }
            let Some(metrics) =
                local_agent_get_json(&cfg, &format!("/state?container={name}")).await
            else {
                continue;
            };
            let (ra, pc) = extract_room_metrics(&metrics);
            let Some(rcon_at) = ra else {
                wlog(&format!(
                    "ALERT {name} 日志停滞 {:.0}s，但读不到采集器 rcon_at（不动作）",
                    age
                ));
                continue;
            };
            let rnow = (now_epoch_f64() - rcon_at).max(0.0);
            if rnow <= cfg.rcon_stale_sec as f64 {
                continue;
            }
            if pc.unwrap_or(0) > 0 {
                wlog(&format!(
                    "ALERT {name} 日志停滞 {:.0}s 且 RCON {rnow:.0}s 无应答，但在线 {} 人，绝不重启",
                    age,
                    pc.unwrap_or(0)
                ));
                continue;
            }

            wlog(&format!(
                "INFO {name} 日志停滞 {age:.0}s 且 RCON {rnow:.0}s 无应答，{}s 后二次确认",
                cfg.second_wait_sec
            ));
            tokio::time::sleep(Duration::from_secs(cfg.second_wait_sec)).await;

            let Some(metrics2) =
                local_agent_get_json(&cfg, &format!("/state?container={name}")).await
            else {
                continue;
            };
            let (ra2, pc2) = extract_room_metrics(&metrics2);
            let rnow2 = ra2.map(|t| (now_epoch_f64() - t).max(0.0)).unwrap_or(rnow);
            if rnow2 <= cfg.rcon_stale_sec as f64 {
                wlog(&format!("INFO {name} RCON 已恢复（{rnow2:.0}s），跳过"));
                continue;
            }
            if let Some(age2) = container_log_age_s(&docker, &name).await
                && age2 <= stale_limit
            {
                wlog(&format!("INFO {name} 日志已恢复（{age2:.0}s），跳过"));
                continue;
            }
            if pc2.unwrap_or(0) > 0 {
                wlog(&format!(
                    "ALERT {name} 二次确认显示在线 {} 人，取消重启",
                    pc2.unwrap_or(0)
                ));
                continue;
            }
            let conns = count_external_conns(&docker, &name, &cfg).await;
            if conns > 0 {
                wlog(&format!("ALERT {name} 检测到 {conns} 条外部连接，取消重启"));
                continue;
            }
            do_restart(
                &docker,
                &cfg,
                &name,
                &format!("RCON {rnow2:.0}s 无应答 + 日志停滞 {age:.0}s + 0 在线 + 无外部连接"),
            )
            .await;
        }

        tokio::time::sleep(Duration::from_secs(cfg.check_interval_sec)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_proc_net_tcp_external_conns() {
        // 13128 = 0x3348
        let sample = "\
  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 00000000:3348 0100007F:C350 01 00000000:00000000 00:00000000 00000000     0        0 100
   1: 00000000:3348 01020304:C351 01 00000000:00000000 00:00000000 00000000     0        0 101
   2: 00000000:3348 05060708:C352 0A 00000000:00000000 00:00000000 00000000     0        0 102
   3: 00000000:1234 05060708:C353 01 00000000:00000000 00:00000000 00000000     0        0 103
";
        assert_eq!(count_proc_net_tcp_external(sample, &[13128]), 1);
    }

    #[test]
    fn startup_grace_covers_only_first_fifteen_seconds() {
        assert!(in_startup_grace(0));
        assert!(in_startup_grace(3));
        assert!(in_startup_grace(14));
        assert!(!in_startup_grace(15));
        assert!(!in_startup_grace(60));
    }
}
