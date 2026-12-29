//! 独立只读体检探针（对齐 `agent/probe_docker.py`，零写副作用）。

use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::sync::LazyLock;
use std::time::Duration;
use tokio::process::Command;
use warno_core::eugen::{MAX_BAN_TS, check_eugen_hard_limit};
use warno_core::ini::{parse_variables_entries, unquote_variable_value};
use warno_core::rcon::RconClient;
use warno_core::sync_util::StaticRegex;

use crate::docker::{DockerClient, parse_rcon_from_inspect, select_settings_dir_from_mounts};
use crate::ops::{read_maps_from_dir, read_variables_from_dir, resolve_maps_file};
use crate::state::AGENT_VERSION;

pub const PROBE_VERSION: &str = "0.1.0";
pub const LEVEL_CRITICAL: &str = "CRITICAL";
pub const LEVEL_WARN: &str = "WARN";
pub const LEVEL_OK: &str = "OK";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UfwStatus {
    pub active: bool,
    pub default_deny: bool,
    pub single_ports: Vec<u16>,
    pub ranges: Vec<(u16, u16)>,
}

pub fn parse_ufw_status(text: &str) -> UfwStatus {
    static ACTIVE_RE: LazyLock<StaticRegex> =
        LazyLock::new(|| StaticRegex::new(r"(?i)Status:\s*active\b"));
    static ALLOW_RE: LazyLock<StaticRegex> =
        LazyLock::new(|| StaticRegex::new(r"(?i)^(\S+)(?:\s+\(v6\))?\s+ALLOW\b"));

    let active = ACTIVE_RE.is_match(text);
    let mut default_deny = true;
    for line in text.lines() {
        let low = line.to_ascii_lowercase();
        if low.contains("default:") && low.contains("incoming") {
            if low.contains("allow") && !low.contains("deny") && !low.contains("reject") {
                default_deny = false;
            } else {
                default_deny = low.contains("deny") || low.contains("reject");
            }
            break;
        }
    }

    let mut single_ports = Vec::new();
    let mut ranges = Vec::new();
    for raw in text.lines() {
        let s = raw.trim();
        if s.is_empty()
            || s.starts_with("To")
            || s.starts_with("--")
            || s.starts_with("Status:")
            || s.to_ascii_lowercase().starts_with("default:")
        {
            continue;
        }
        let Some(caps) = ALLOW_RE.captures(s) else {
            continue;
        };
        let target = caps[1].split('/').next().unwrap_or("");
        if let Some((a, b)) = target.split_once(':') {
            if let (Ok(lo), Ok(hi)) = (a.parse::<u16>(), b.parse::<u16>()) {
                ranges.push((lo, hi));
            }
        } else if let Ok(p) = target.parse::<u16>() {
            single_ports.push(p);
        }
    }
    UfwStatus {
        active,
        default_deny,
        single_ports,
        ranges,
    }
}

fn port_allowed(ufw: &UfwStatus, port: u16) -> bool {
    ufw.single_ports.contains(&port) || ufw.ranges.iter().any(|&(lo, hi)| port >= lo && port <= hi)
}

pub fn assess_rcon_exposure(info: &Value, rcon_port: Option<u16>, ufw_text: &str) -> Value {
    let Some(port) = rcon_port else {
        return json!({
            "level": LEVEL_OK,
            "reason": "未配置 RCON 端口，无公网暴露面",
            "fix_hint": "",
        });
    };
    let net_mode = info
        .get("HostConfig")
        .and_then(|h| h.get("NetworkMode"))
        .and_then(Value::as_str)
        .unwrap_or("bridge")
        .trim()
        .to_ascii_lowercase();

    if net_mode == "host" {
        let ufw = parse_ufw_status(ufw_text);
        let base_fix = format!(
            "立即执行 `ufw deny {port}/tcp` 并确认云安全组关闭 {port}/tcp；采集器与 RCON 同机可走 127.0.0.1。"
        );
        if !ufw.active {
            return json!({
                "level": LEVEL_CRITICAL,
                "reason": format!("容器使用 host 网络且 UFW 未启用，{port}/tcp 直接暴露公网"),
                "fix_hint": format!("启用 UFW（ufw default deny incoming && ufw enable）并执行 `ufw deny {port}/tcp`；{base_fix}"),
            });
        }
        if port_allowed(&ufw, port) {
            return json!({
                "level": LEVEL_WARN,
                "reason": format!("容器使用 host 网络，UFW 显式 ALLOW 了 {port}/tcp（公网可达）"),
                "fix_hint": format!("删除放行规则：`ufw delete allow {port}/tcp && ufw deny {port}/tcp`；{base_fix}"),
            });
        }
        if !ufw.default_deny {
            return json!({
                "level": LEVEL_WARN,
                "reason": format!("容器使用 host 网络，UFW 默认入站不是拒绝策略，{port}/tcp 可能暴露"),
                "fix_hint": format!("设置 `ufw default deny incoming` 并执行 `ufw deny {port}/tcp`；{base_fix}"),
            });
        }
        return json!({
            "level": LEVEL_OK,
            "reason": format!("容器使用 host 网络，但 UFW 已启用、默认拒绝且未放行 {port}/tcp"),
            "fix_hint": format!("保持现状；同时确认云安全组未放行 {port}/tcp。"),
        });
    }

    let bindings = info
        .get("NetworkSettings")
        .and_then(|n| n.get("Ports"))
        .and_then(Value::as_object)
        .and_then(|m| {
            m.get(&format!("{port}/tcp"))
                .or_else(|| m.get(&port.to_string()))
        })
        .and_then(Value::as_array);
    let Some(list) = bindings.filter(|l| !l.is_empty()) else {
        return json!({
            "level": LEVEL_OK,
            "reason": format!("RCON 端口 {port}/tcp 未发布到宿主机（仅容器内网可达）"),
            "fix_hint": "",
        });
    };

    let mut risky = Vec::new();
    let mut other = Vec::new();
    for b in list {
        let hip = b.get("HostIp").and_then(Value::as_str).unwrap_or("").trim();
        if matches!(hip, "" | "0.0.0.0" | "::" | "[::]") {
            risky.push(if hip.is_empty() { "(空)" } else { hip });
        } else if !matches!(hip, "127.0.0.1" | "::1" | "[::1]" | "localhost") {
            other.push(hip);
        }
    }
    if !risky.is_empty() {
        risky.sort_unstable();
        risky.dedup();
        return json!({
            "level": LEVEL_CRITICAL,
            "reason": format!(
                "bridge 模式把 RCON 端口 {port}/tcp 发布到了 {}（公网所有网卡），Docker iptables 会绕过 UFW",
                risky.join("/")
            ),
            "fix_hint": format!("请改为 `-p 127.0.0.1:{port}:{port}` 或移除 `-p` 映射让采集器直连容器内网 IP。"),
        });
    }
    if !other.is_empty() {
        other.sort_unstable();
        other.dedup();
        return json!({
            "level": LEVEL_WARN,
            "reason": format!("RCON 端口 {port}/tcp 绑定到非回环地址 {}", other.join("/")),
            "fix_hint": format!("改为只监听 127.0.0.1：`-p 127.0.0.1:{port}:{port}`，并确认云安全组关闭 {port}/tcp。"),
        });
    }
    json!({
        "level": LEVEL_OK,
        "reason": format!("RCON 端口 {port}/tcp 仅绑定 127.0.0.1（或回环地址），未暴露公网"),
        "fix_hint": "",
    })
}

fn diag(level: &str, code: &str, reason: impl Into<String>, fix_hint: impl Into<String>) -> Value {
    let r = reason.into();
    json!({
        "level": level,
        "code": code,
        "reason": r,
        "message": r,
        "fix_hint": fix_hint.into(),
    })
}

/// `--full` 模式 6 类老教程配置误区排雷诊断。
pub fn diagnose_settings_dir(sdir: &Path) -> Vec<Value> {
    let mut diags = Vec::new();
    let vars_path = sdir.join("variables.ini");
    let raw_vars = fs::read_to_string(&vars_path).unwrap_or_default();
    let (entries, _) = parse_variables_entries(&raw_vars);
    let ini: indexmap::IndexMap<String, String> =
        entries.into_iter().map(|e| (e.key, e.value)).collect();

    // 1) Eugen 5 条硬下限
    for key in [
        "LoadingTimeMax",
        "WarmupCountdown",
        "DeploiementTimeMax",
        "IncomeRate",
        "DeltaTimeCheckAutoFillAI",
    ] {
        if let Some(val) = ini.get(key)
            && let Some(err) = check_eugen_hard_limit(key, val)
        {
            diags.push(diag(
                LEVEL_CRITICAL,
                "eugen_hard_limit",
                format!(
                    "variables.ini 违反 Eugen 硬下限：{err}；服务端启动时会直接拒绝 (invalid value)"
                ),
                format!("按允许范围修正 {key} 后再重启房间"),
            ));
        }
    }

    // 2) ServerName 含方括号 / 未加引号的 '='
    let mut raw_server: Option<String> = None;
    for line in raw_vars.trim_start_matches('\u{feff}').lines() {
        let s = line.trim();
        if s.is_empty() || s.starts_with('#') || s.starts_with(';') {
            continue;
        }
        if let Some((k, v)) = s.split_once('=')
            && k.trim() == "ServerName"
        {
            raw_server = Some(v.trim().to_string());
        }
    }
    let name_val = ini
        .get("ServerName")
        .cloned()
        .or_else(|| raw_server.as_deref().map(|r| unquote_variable_value(r).0))
        .unwrap_or_default();
    if name_val.contains('[') || name_val.contains(']') {
        diags.push(diag(
            LEVEL_WARN,
            "servername_bracket",
            "ServerName 包含方括号 [ 或 ]，可能与引擎/配置解析冲突",
            "去掉 ServerName 中的 [ 和 ]",
        ));
    }
    if let Some(raw_s) = raw_server {
        let quoted = raw_s.len() >= 2 && raw_s.starts_with('"') && raw_s.ends_with('"');
        if raw_s.contains('=') && !quoted {
            diags.push(diag(
                LEVEL_WARN,
                "servername_unquoted_equals",
                "ServerName 含未加引号的 '='，INI 解析会截断房名",
                "用英文双引号包裹整个房名：ServerName = \"你的房名\"",
            ));
        }
    } else if name_val.contains('=') {
        diags.push(diag(
            LEVEL_WARN,
            "servername_unquoted_equals",
            "ServerName 含 '=' 且未能确认已加引号，INI 解析可能截断房名",
            "用英文双引号包裹整个房名：ServerName = \"你的房名\"",
        ));
    }

    // 3) login.ini 值被引号包裹
    let login_path = sdir.join("login.ini");
    if login_path.is_file()
        && let Ok(text) = fs::read_to_string(&login_path)
    {
        for (idx, line) in text.trim_start_matches('\u{feff}').lines().enumerate() {
            let s = line.trim();
            if s.is_empty() || s.starts_with('#') || s.starts_with(';') {
                continue;
            }
            if let Some((k, v)) = s.split_once('=') {
                let key = k.trim();
                let val = v.trim();
                if matches!(key.to_ascii_lowercase().as_str(), "login" | "dedicated_key")
                    && val.len() >= 2
                    && ((val.starts_with('"') && val.ends_with('"'))
                        || (val.starts_with('\'') && val.ends_with('\'')))
                {
                    diags.push(diag(
                        LEVEL_CRITICAL,
                        "login_quoted",
                        format!("login.ini 的 {key} 值被引号包裹（第 {} 行），服务端会把引号当凭据字符导致登录失败", idx + 1),
                        format!("去掉引号，写成 {key} = 原始值"),
                    ));
                }
            }
        }
    }

    // 4) 只有旧教程 maps.ini（含 Map =）而缺官方 maps.txt
    let maps_ini = sdir.join("maps.ini");
    let maps_txt = sdir.join("maps.txt");
    if maps_ini.is_file()
        && !maps_txt.is_file()
        && let Ok(mt) = fs::read_to_string(&maps_ini)
        && mt
            .lines()
            .any(|l| l.trim_start().to_ascii_lowercase().starts_with("map") && l.contains('='))
    {
        diags.push(diag(
            LEVEL_WARN,
            "legacy_maps_ini",
            "仅存在旧教程格式的 maps.ini（含 Map =），缺少官方 maps.txt；游戏二进制只认 maps.txt 裸地图代码",
            "保存一次地图轮换池会自动生成 maps.txt，或手动改写成 maps.txt",
        ));
    }

    // 5) banned_clients.ini 的 BUG-015 风险
    let bans_path = sdir.join("banned_clients.ini");
    if bans_path.is_file()
        && let Ok(bt) = fs::read_to_string(&bans_path)
    {
        let mut comment_lines = Vec::new();
        let mut bad_ts = Vec::new();
        for (idx, line) in bt.trim_start_matches('\u{feff}').lines().enumerate() {
            let s = line.trim();
            if s.is_empty() {
                continue;
            }
            if s.starts_with('#') {
                comment_lines.push((idx + 1).to_string());
                continue;
            }
            if s.starts_with(';') || (s.starts_with('[') && s.ends_with(']')) {
                continue;
            }
            if let Some((k, v)) = s.split_once('=')
                && let Ok(ts_f) = v.trim().parse::<f64>()
                && (ts_f as i64) > MAX_BAN_TS
            {
                bad_ts.push(format!("{}={}", k.trim(), v.trim()));
            }
        }
        if !comment_lines.is_empty() {
            let sample: Vec<String> = comment_lines.into_iter().take(5).collect();
            diags.push(diag(
                LEVEL_CRITICAL,
                "banned_comment",
                format!("banned_clients.ini 含 # 注释行（第 {} 行），服务端会直接 Fatal error（BUG-015）", sample.join(", ")),
                "删除所有 # 注释行，只保留 [bans] 与 ID = 时间戳",
            ));
        }
        if !bad_ts.is_empty() {
            let sample: Vec<String> = bad_ts.into_iter().take(3).collect();
            diags.push(diag(
                LEVEL_CRITICAL,
                "banned_ts_overflow",
                format!("banned_clients.ini 存在超过 int32 上限 {MAX_BAN_TS} 的时间戳（{}），BUG-015 会溢出被当成已过期", sample.join(", ")),
                "把时间戳钳制到 <= 2147483647 后重新写入",
            ));
        }
    }

    // 6) InverseSpawnPoints = 1 的误区 / 与随机出生点冲突
    let inv = ini
        .get("InverseSpawnPoints")
        .map(|s| s.trim())
        .unwrap_or("");
    let rnd = ini
        .get("MustRandomizeStartingPoints")
        .map(|s| s.trim())
        .unwrap_or("");
    if inv == "1" {
        if rnd == "1" {
            diags.push(diag(
                LEVEL_WARN,
                "inverse_spawn_conflict",
                "InverseSpawnPoints = 1 与 MustRandomizeStartingPoints = 1 冲突：InverseSpawnPoints=1 会跳过每局随机出生点",
                "需要每局随机时把 InverseSpawnPoints 改为 0，或移除该键",
            ));
        } else {
            diags.push(diag(
                LEVEL_WARN,
                "inverse_spawn_fixed",
                "InverseSpawnPoints = 1：每局固定反转阵营/出生点，不会自动轮换",
                "若想每局随机轮换，请改为 InverseSpawnPoints = 0 并配合 MustRandomizeStartingPoints = 1",
            ));
        }
    }
    diags
}

async fn read_ufw_status() -> String {
    match tokio::time::timeout(
        Duration::from_secs(10),
        Command::new("ufw").args(["status", "verbose"]).output(),
    )
    .await
    {
        Ok(Ok(out)) => format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
        _ => String::new(),
    }
}

async fn docker_log_readable(container: &str) -> bool {
    tokio::time::timeout(
        Duration::from_secs(15),
        Command::new("docker")
            .args(["logs", "--tail", "1", container])
            .output(),
    )
    .await
    .ok()
    .and_then(|r| r.ok())
    .is_some_and(|o| o.status.success())
}

pub async fn run_probe(image_filter: &str, explicit: &[String], full: bool, json_output: bool) {
    let docker = DockerClient::new();
    let names = if !explicit.is_empty() {
        let mut out = Vec::new();
        for item in explicit {
            for part in item.split(',') {
                let n = part.trim();
                if !n.is_empty() && !out.iter().any(|x: &String| x == n) {
                    out.push(n.to_string());
                }
            }
        }
        out
    } else {
        docker.discover_containers(image_filter).await
    };

    let mut reports = Vec::new();
    let mut crit = 0usize;
    let mut warn = 0usize;
    let mut ok = 0usize;

    for name in &names {
        let info = docker
            .inspect_raw(name, false)
            .await
            .unwrap_or_else(|| json!({}));
        let image = info
            .get("Config")
            .and_then(|c| c.get("Image"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let running = info
            .get("State")
            .and_then(|s| s.get("Running"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let network_mode = info
            .get("HostConfig")
            .and_then(|h| h.get("NetworkMode"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let log_driver = info
            .get("HostConfig")
            .and_then(|h| h.get("LogConfig"))
            .and_then(|l| l.get("Type"))
            .and_then(Value::as_str)
            .unwrap_or("json-file");
        let log_readable = if running {
            docker_log_readable(name).await
        } else {
            false
        };

        let (rcon_val, rcon_port) = match parse_rcon_from_inspect(&info) {
            None => (
                json!({ "configured": false, "host": "", "port": null, "reachable": false, "error": "未配置 RCON（端口/密码）" }),
                None,
            ),
            Some(ep) => {
                let client = RconClient::new(
                    ep.host.clone(),
                    ep.port,
                    ep.password,
                    Duration::from_secs(3),
                    false,
                );
                let (reachable, error) = match client.ping().await {
                    Ok(_) => (true, String::new()),
                    Err(e) => (false, e.to_string()),
                };
                (
                    json!({ "configured": true, "host": ep.host, "port": ep.port, "reachable": reachable, "error": error }),
                    Some(ep.port),
                )
            }
        };

        let ufw_text = if network_mode.eq_ignore_ascii_case("host") {
            read_ufw_status().await
        } else {
            String::new()
        };
        let exposure = assess_rcon_exposure(&info, rcon_port, &ufw_text);
        match exposure.get("level").and_then(Value::as_str) {
            Some(LEVEL_CRITICAL) => crit += 1,
            Some(LEVEL_WARN) => warn += 1,
            _ => ok += 1,
        }

        let sdir = info.get("Mounts").and_then(select_settings_dir_from_mounts);
        let (
            settings_writable,
            maps_file,
            maps_codes,
            bans_count,
            bans_path,
            admins_exists,
            admins_count,
            admins_path,
            vars_entries,
            server_name,
            diagnostics,
        ) = if let Some(ref d) = sdir {
            let writable = d.is_dir()
                && fs::metadata(d)
                    .map(|m| !m.permissions().readonly())
                    .unwrap_or(false);
            let (_mp, mf, _) = resolve_maps_file(d);
            let mc = read_maps_from_dir(d).map(|(c, _, _)| c).unwrap_or_default();
            let bp = d.join("banned_clients.ini");
            let bc = fs::read_to_string(&bp)
                .ok()
                .map(|t| warno_core::ini::parse_ban_file(&t).0.len())
                .unwrap_or(0);
            let ap = d.join("admins.ini");
            let ae = ap.is_file();
            let ac = if ae {
                fs::read_to_string(&ap)
                    .ok()
                    .map(|t| {
                        t.trim_start_matches('\u{feff}')
                            .lines()
                            .filter(|l| {
                                let s = l.trim();
                                !s.is_empty()
                                    && !s.starts_with('#')
                                    && !s.starts_with(';')
                                    && s.contains('=')
                            })
                            .count()
                    })
                    .unwrap_or(0)
            } else {
                0
            };
            let ini = read_variables_from_dir(d);
            let sn = ini.get("ServerName").cloned().unwrap_or_default();
            let ve: Vec<Value> = ini
                .iter()
                .map(|(k, v)| {
                    let mv = if k.eq_ignore_ascii_case("password") {
                        if v.is_empty() { "<空>" } else { "<已设置>" }
                    } else {
                        v.as_str()
                    };
                    json!({ "key": k, "value": mv })
                })
                .collect();
            let diags = if full {
                diagnose_settings_dir(d)
            } else {
                Vec::new()
            };
            (
                writable,
                mf,
                mc,
                bc,
                bp.to_string_lossy().into_owned(),
                ae,
                ac,
                ap.to_string_lossy().into_owned(),
                ve,
                sn,
                diags,
            )
        } else {
            (
                false,
                "",
                Vec::new(),
                0,
                String::new(),
                false,
                0,
                String::new(),
                Vec::new(),
                String::new(),
                Vec::new(),
            )
        };

        let preview: Vec<String> = maps_codes.iter().take(20).cloned().collect();
        reports.push(json!({
            "container": name,
            "image": image,
            "running": running,
            "network_mode": network_mode,
            "log_driver": log_driver,
            "log_readable": log_readable,
            "rcon": rcon_val,
            "rcon_public_exposure": exposure,
            "settings_dir": sdir.as_ref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
            "settings_writable": settings_writable,
            "maps_file": maps_file,
            "maps_count": maps_codes.len(),
            "maps_preview": preview,
            "bans_count": bans_count,
            "bans_path": bans_path,
            "admins_exists": admins_exists,
            "admins_count": admins_count,
            "admins_path": admins_path,
            "variables_entries": vars_entries,
            "server_name": server_name,
            "diagnostics": diagnostics,
        }));
    }

    let result = json!({
        "ok": true,
        "probe_version": PROBE_VERSION,
        "agent_version": AGENT_VERSION,
        "generated_at": chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
        "image_filter": image_filter,
        "summary": { "containers": reports.len(), "critical": crit, "warn": warn, "ok": ok },
        "containers": reports,
    });

    if json_output {
        println!(
            "{}",
            serde_json::to_string_pretty(&result).unwrap_or_default()
        );
    } else {
        println!(
            "WARNO 容器只读体检报告 (probe {PROBE_VERSION} / agent {AGENT_VERSION})\n时间: {}  镜像过滤: {image_filter}\n共 {} 个容器：CRITICAL {crit} / WARN {warn} / OK {ok}",
            result["generated_at"].as_str().unwrap_or(""),
            reports.len()
        );
        for r in &reports {
            let exp = &r["rcon_public_exposure"];
            let lv = exp["level"].as_str().unwrap_or(LEVEL_OK);
            println!("\n[{lv}] {}", r["container"].as_str().unwrap_or(""));
            println!(
                "  镜像: {} | 运行中: {} | 网络: {} | 日志驱动: {} (可读: {})",
                r["image"].as_str().unwrap_or(""),
                if r["running"].as_bool().unwrap_or(false) {
                    "是"
                } else {
                    "否"
                },
                r["network_mode"].as_str().unwrap_or(""),
                r["log_driver"].as_str().unwrap_or(""),
                if r["log_readable"].as_bool().unwrap_or(false) {
                    "是"
                } else {
                    "否"
                },
            );
            println!("  暴露面: {lv} - {}", exp["reason"].as_str().unwrap_or(""));
            if let Some(hint) = exp["fix_hint"].as_str().filter(|s| !s.is_empty()) {
                println!("  修复建议: {hint}");
            }
            if full {
                let diags = r["diagnostics"].as_array().cloned().unwrap_or_default();
                if diags.is_empty() {
                    println!("  诊断检查: 未发现常见配置误区");
                } else {
                    println!("  诊断检查: {} 项", diags.len());
                    for d in diags {
                        println!(
                            "    [{}] {}",
                            d["level"].as_str().unwrap_or(LEVEL_OK),
                            d["reason"].as_str().unwrap_or("")
                        );
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagnoses_all_six_common_pitfalls() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("variables.ini"),
            "ServerName = Bad[Name]=10v10\nLoadingTimeMax = 30\nInverseSpawnPoints = 1\nMustRandomizeStartingPoints = 1\n",
        )
        .unwrap();
        fs::write(dir.path().join("login.ini"), "login = \"abc\"\n").unwrap();
        fs::write(dir.path().join("maps.ini"), "Map = _Hesse\n").unwrap();
        fs::write(
            dir.path().join("banned_clients.ini"),
            "[bans]\n# bad\n\t111 = 4070908800\n",
        )
        .unwrap();
        let diags = diagnose_settings_dir(dir.path());
        let codes: Vec<&str> = diags.iter().filter_map(|d| d["code"].as_str()).collect();
        assert!(codes.contains(&"eugen_hard_limit"));
        assert!(codes.contains(&"servername_bracket"));
        assert!(codes.contains(&"servername_unquoted_equals"));
        assert!(codes.contains(&"login_quoted"));
        assert!(codes.contains(&"legacy_maps_ini"));
        assert!(codes.contains(&"banned_comment"));
        assert!(codes.contains(&"banned_ts_overflow"));
        assert!(codes.contains(&"inverse_spawn_conflict"));
    }

    #[test]
    fn assesses_bridge_and_host_rcon_exposure() {
        let bridge_bad = json!({
            "HostConfig": { "NetworkMode": "bridge" },
            "NetworkSettings": { "Ports": { "27725/tcp": [{ "HostIp": "0.0.0.0", "HostPort": "27725" }] } }
        });
        assert_eq!(
            assess_rcon_exposure(&bridge_bad, Some(27725), "")["level"],
            LEVEL_CRITICAL
        );

        let host_ok = json!({ "HostConfig": { "NetworkMode": "host" } });
        let ufw = "Status: active\nDefault: deny (incoming), allow (outgoing)\n22/tcp ALLOW IN Anywhere\n";
        assert_eq!(
            assess_rcon_exposure(&host_ok, Some(27725), ufw)["level"],
            LEVEL_OK
        );
    }
}
