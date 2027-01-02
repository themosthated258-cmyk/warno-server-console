//! `warno` 唯一服务端纯静态单文件入口：分发合一、运行多进程彻底隔离。
//! 子命令：`web` / `agent` (`serve`) / `watchdog` / `probe` / `init-admin` / `doctor` / `install-service` / `setup` / `run`。
//! 支持 BusyBox `argv[0]` 自动识别（软链/改名为 `warno-agent` 或 `warno-web`）。

#![deny(unsafe_code)]

mod setup;

// Linux musl 纯静态发行版替换默认 mallocng，避免多线程高频 JSON 分配产生碎片化高水位。
#[cfg(target_env = "musl")]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

use clap::{Args, Parser, Subcommand};
use serde_json::json;
use setup::{InstallServiceArgs, SetupArgs, run_install_service, run_setup};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command as AsyncCommand;
use warno_agent::{ProbeArgs, ServeArgs, WatchdogArgs};
use warno_core::crypto::{cert_der_sha256_fingerprint, pem_cert_to_der};
use warno_web::db::AuthDB;
use warno_web::{DEFAULT_DATA_FEED_URL, WEB_VERSION, WebConfig, run_init_admin, run_web};

#[derive(Parser)]
#[command(
    name = "warno",
    version = WEB_VERSION,
    about = "WARNO 统一服务端纯静态单文件（web / agent / watchdog / probe / init-admin / doctor / install-service / run）"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// 启动网页控制台后端（内置 Vue 3 + 28 个 API + SSE + SQLite）
    Web(WebArgs),
    /// 启动节点采集器（Logs + RCON + 卡组保安 + HTTPS）
    #[command(alias = "serve")]
    Agent(ServeArgs),
    /// 启动看门狗（默认 ALERT_ONLY=1，直读 /proc/net/tcp 防误杀）
    Watchdog(WatchdogArgs),
    /// 纯只读容器体检与 6 类配置误区排雷
    Probe(ProbeArgs),
    /// 初始化或重置超级管理员账号
    InitAdmin(InitAdminArgs),
    /// 一站式全身检查（容器体检 + 数据库完整性 + 证书指纹 + 本机端口探测）
    Doctor(DoctorArgs),
    /// 生成彼此独立的 systemd 服务单元（支持全自定义路径、自动备份与 --dry-run 预览）
    InstallService(Box<InstallServiceArgs>),
    /// 礼貌型交互式部署向导（先侦测本机环境，绝不侵入已有 Nginx/Caddy/1Panel）
    Setup(SetupArgs),
    /// 保姆模式：以彼此独立的操作系统子进程运行多角色，谁崩只重启谁
    Run(RunArgs),
}

#[derive(Args)]
struct WebArgs {
    #[arg(long, default_value = "config.json")]
    config: PathBuf,
    #[arg(long, default_value = "127.0.0.1")]
    bind: String,
    #[arg(long, default_value_t = 8765)]
    port: u16,
    #[arg(long, default_value_t = 0.5)]
    interval: f64,
    #[arg(long)]
    demo: bool,
    #[arg(long)]
    db: Option<PathBuf>,
    #[arg(long)]
    secure_cookie: bool,
    #[arg(long, default_value = "cloudflare")]
    trust_proxy: String,
    #[arg(long, default_value = "")]
    image_base_url: String,
    #[arg(long, default_value = ".")]
    data_root: PathBuf,
    #[arg(long)]
    static_dir: Option<PathBuf>,
    #[arg(long)]
    images_dir: Option<PathBuf>,
    #[arg(long, env = "DATA_FEED_URL", default_value = DEFAULT_DATA_FEED_URL)]
    data_feed_url: String,
    #[arg(long)]
    cert: Option<PathBuf>,
    #[arg(long)]
    key: Option<PathBuf>,
    #[arg(long)]
    auto_cert: Option<PathBuf>,
}

#[derive(Args)]
struct InitAdminArgs {
    #[arg(long, default_value = "data/warno_web.db")]
    db: PathBuf,
    #[arg(long, default_value = "")]
    user: String,
    #[arg(long, default_value = "")]
    name: String,
    #[arg(long)]
    reset: bool,
    /// 非交互脚本用（可选，未传则交互输入两次）
    #[arg(long)]
    password: Option<String>,
}

#[derive(Args)]
struct DoctorArgs {
    #[arg(long)]
    json: bool,
    #[arg(long)]
    db: Option<PathBuf>,
    #[arg(long)]
    cert: Option<PathBuf>,
    #[arg(long, default_value_t = 8765)]
    web_port: u16,
    #[arg(long, default_value_t = 27960)]
    agent_port: u16,
}

#[derive(Args)]
struct RunArgs {
    /// 逗号分隔的独立子进程角色：web,agent,watchdog
    #[arg(long, default_value = "web,agent,watchdog")]
    roles: String,
    /// 传递给 `warno web` 的额外参数字符串
    #[arg(long, default_value = "", allow_hyphen_values = true)]
    web_args: String,
    /// 传递给 `warno agent` 的额外参数字符串
    #[arg(long, default_value = "", allow_hyphen_values = true)]
    agent_args: String,
    /// 传递给 `warno watchdog` 的额外参数字符串
    #[arg(long, default_value = "", allow_hyphen_values = true)]
    watchdog_args: String,
}

/// 按 `argv[0]`（BusyBox 式软链）与老参数自动补全子命令。
fn normalize_cli_args(mut args: Vec<String>) -> Vec<String> {
    if args.len() >= 2 {
        let first = &args[1];
        if matches!(first.as_str(), "-h" | "--help" | "-V" | "--version") {
            return args;
        }
        let known = [
            "web",
            "agent",
            "serve",
            "watchdog",
            "probe",
            "init-admin",
            "doctor",
            "install-service",
            "setup",
            "run",
        ];
        if known.contains(&first.as_str()) {
            return args;
        }
    }

    let stem = args
        .first()
        .and_then(|p| Path::new(p).file_stem())
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    let inferred = if stem.contains("agent") {
        Some("agent")
    } else if stem.contains("watchdog") {
        Some("watchdog")
    } else if stem.contains("probe") {
        Some("probe")
    } else if stem.contains("web") {
        Some("web")
    } else if args.get(1).is_some_and(|a| {
        matches!(
            a.as_str(),
            "--auto" | "--container" | "--replay" | "--allow-write"
        )
    }) {
        Some("agent")
    } else {
        None
    };

    if let Some(sub) = inferred {
        args.insert(1, sub.to_string());
    }
    args
}

/// Linux 仅对本进程禁用 2MB 透明大页（THP），避免内核 `always` 策略把 4KB 稀疏堆页折成 2MB 虚胖；
/// 绝不改动宿主机内核配置，也不影响任何其他进程或游戏容器。
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn disable_process_thp() {
    // SAFETY: `PR_SET_THP_DISABLE` 仅作用于当前进程自身虚拟内存标志，不解引用任何指针；
    // 已由用户在生产验收规则中明确书面豁免此单行 Linux 系统调用。
    unsafe {
        let _ = libc::prctl(libc::PR_SET_THP_DISABLE, 1, 0, 0, 0);
    }
}

#[cfg(not(target_os = "linux"))]
fn disable_process_thp() {}

/// 按子命令角色计算 Tokio 工作线程数（原生适配 1C1G，同时避免 8+ 核机白开大量空闲分配器缓存）。
/// 支持环境变量 `WARNO_WORKERS` 显式覆盖（范围 1..=16）。
fn resolve_worker_threads(is_server: bool, env_override: Option<&str>, cpus: usize) -> usize {
    if let Some(raw) = env_override
        && let Ok(n) = raw.trim().parse::<usize>()
        && n >= 1
    {
        return n.min(16);
    }
    if is_server { cpus.clamp(1, 2) } else { 1 }
}

fn build_tokio_runtime(workers: usize) -> std::io::Result<tokio::runtime::Runtime> {
    let mut builder = if workers <= 1 {
        tokio::runtime::Builder::new_current_thread()
    } else {
        let mut b = tokio::runtime::Builder::new_multi_thread();
        b.worker_threads(workers);
        b
    };
    builder.enable_all().build()
}

fn run_with_runtime<F>(workers: usize, fut: F) -> i32
where
    F: std::future::Future<Output = i32>,
{
    match build_tokio_runtime(workers) {
        Ok(rt) => rt.block_on(fut),
        Err(e) => {
            eprintln!("[warno] 创建异步运行时失败: {e}");
            1
        }
    }
}

fn main() {
    disable_process_thp();

    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();

    let cli = Cli::parse_from(normalize_cli_args(std::env::args().collect()));
    let cpus = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    let env_workers = std::env::var("WARNO_WORKERS").ok();

    let code = match cli.command {
        Commands::InitAdmin(a) => {
            run_init_admin(&a.db, &a.user, &a.name, a.reset, a.password.as_deref())
        }
        Commands::InstallService(a) => run_install_service(*a),
        Commands::Web(a) => {
            let workers = resolve_worker_threads(true, env_workers.as_deref(), cpus);
            run_with_runtime(
                workers,
                run_web(WebConfig {
                    config_path: a.config,
                    bind: a.bind,
                    port: a.port,
                    interval: a.interval,
                    demo: a.demo,
                    db_path: a.db,
                    secure_cookie: a.secure_cookie,
                    trust_proxy: a.trust_proxy,
                    image_base_url: a.image_base_url,
                    data_root: a.data_root,
                    static_dir: a.static_dir,
                    images_dir: a.images_dir,
                    data_feed_url: a.data_feed_url,
                    app_release_url: None,
                    cert: a.cert,
                    key: a.key,
                    auto_cert: a.auto_cert,
                }),
            )
        }
        Commands::Agent(a) => {
            let workers = resolve_worker_threads(true, env_workers.as_deref(), cpus);
            run_with_runtime(workers, warno_agent::run_serve(a))
        }
        Commands::Watchdog(a) => {
            let workers = resolve_worker_threads(false, env_workers.as_deref(), cpus);
            run_with_runtime(workers, async move {
                warno_agent::run_watchdog(a).await;
                0
            })
        }
        Commands::Probe(a) => {
            let workers = resolve_worker_threads(false, env_workers.as_deref(), cpus);
            run_with_runtime(workers, async move {
                warno_agent::run_probe(a).await;
                0
            })
        }
        Commands::Doctor(a) => {
            let workers = resolve_worker_threads(false, env_workers.as_deref(), cpus);
            run_with_runtime(workers, run_doctor(a))
        }
        Commands::Setup(a) => {
            let workers = resolve_worker_threads(false, env_workers.as_deref(), cpus);
            run_with_runtime(workers, run_setup(a))
        }
        Commands::Run(a) => {
            let workers = resolve_worker_threads(false, env_workers.as_deref(), cpus);
            run_with_runtime(workers, run_supervisor(a))
        }
    };
    if code != 0 {
        std::process::exit(code);
    }
}

async fn check_tcp_open(port: u16) -> bool {
    let addr = format!("127.0.0.1:{port}");
    matches!(
        tokio::time::timeout(
            Duration::from_millis(600),
            tokio::net::TcpStream::connect(&addr)
        )
        .await,
        Ok(Ok(_))
    )
}

fn extract_agent_bind_from_unit(unit_text: &str) -> String {
    for line in unit_text.lines() {
        let trimmed = line.trim();
        let Some(exec) = trimmed.strip_prefix("ExecStart=") else {
            continue;
        };
        let tokens = split_shell_args(exec);
        let mut iter = tokens.iter();
        while let Some(tok) = iter.next() {
            if tok == "--bind" {
                if let Some(val) = iter.next() {
                    let v = val.trim();
                    if !v.is_empty() {
                        return v.to_string();
                    }
                }
            } else if let Some(val) = tok.strip_prefix("--bind=") {
                let v = val.trim();
                if !v.is_empty() {
                    return v.to_string();
                }
            }
        }
    }
    "0.0.0.0".to_string()
}

fn config_uses_local_agent(config_json_text: &str) -> bool {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(config_json_text) else {
        return false;
    };
    let Some(groups) = val.get("groups").and_then(|g| g.as_array()) else {
        return false;
    };
    for group in groups {
        let Some(servers) = group.get("servers").and_then(|s| s.as_array()) else {
            continue;
        };
        for srv in servers {
            let Some(url) = srv.get("agent_url").and_then(|u| u.as_str()) else {
                continue;
            };
            let lower = url.trim().to_ascii_lowercase();
            if lower.starts_with("https://127.0.0.1:")
                || lower.starts_with("http://127.0.0.1:")
                || lower.starts_with("https://localhost:")
                || lower.starts_with("http://localhost:")
                || lower.starts_with("https://[::1]:")
                || lower.starts_with("http://[::1]:")
            {
                return true;
            }
        }
    }
    false
}

fn assess_agent_exposure(
    agent_unit_text: Option<&str>,
    web_unit_exists: bool,
    config_json_text: Option<&str>,
    agent_port: u16,
) -> serde_json::Value {
    let Some(unit_text) = agent_unit_text else {
        return json!({ "level": "ok", "checked": false });
    };
    let bind = extract_agent_bind_from_unit(unit_text);
    let is_wildcard = matches!(bind.as_str(), "0.0.0.0" | "::" | "*");
    let uses_local = config_json_text.is_some_and(config_uses_local_agent);
    if web_unit_exists && uses_local && is_wildcard {
        return json!({
            "level": "warn",
            "checked": true,
            "bind": bind,
            "port": agent_port,
            "message": format!("本机同时运行 Web 与 Agent（且配置连接本机回环），但 warno-agent 监听 {bind}:{agent_port}（对外开放）"),
            "fix_hint": format!("如无外部主控远程连接本机，建议执行 install.sh upgrade 自动收紧单机 --bind 127.0.0.1，并核查防火墙关闭 {agent_port}/tcp 外网放行"),
        });
    }
    json!({
        "level": "ok",
        "checked": true,
        "bind": bind,
        "port": agent_port,
    })
}

async fn run_doctor(args: DoctorArgs) -> i32 {
    let web_listening = check_tcp_open(args.web_port).await;
    let agent_listening = check_tcp_open(args.agent_port).await;

    let agent_unit_text = tokio::fs::read_to_string("/etc/systemd/system/warno-agent.service")
        .await
        .ok();
    let web_unit_exists = tokio::fs::try_exists("/etc/systemd/system/warno-web.service")
        .await
        .unwrap_or(false);
    let config_path = args
        .db
        .as_ref()
        .and_then(|p| p.parent())
        .and_then(|p| p.parent())
        .map(|root| root.join("config.json"))
        .unwrap_or_else(|| PathBuf::from("/opt/warno-web/config.json"));
    let config_json_text = tokio::fs::read_to_string(&config_path).await.ok();
    let agent_exposure = assess_agent_exposure(
        agent_unit_text.as_deref(),
        web_unit_exists,
        config_json_text.as_deref(),
        args.agent_port,
    );

    let db_status = if let Some(ref p) = args.db {
        if !p.is_file() {
            json!({ "ok": true, "exists": false, "skipped": true })
        } else {
            match AuthDB::open(p) {
                Ok(db) => match db.integrity_check() {
                    Ok(res) => {
                        json!({ "ok": res == "ok", "integrity": res, "tables": db.list_tables().unwrap_or_default() })
                    }
                    Err(e) => json!({ "ok": false, "error": e }),
                },
                Err(e) => json!({ "ok": false, "error": e }),
            }
        }
    } else {
        json!({ "checked": false })
    };

    let cert_status = if let Some(ref p) = args.cert {
        match fs::read_to_string(p).and_then(|s| {
            pem_cert_to_der(&s)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))
        }) {
            Ok(der) => json!({ "ok": true, "fingerprint": cert_der_sha256_fingerprint(&der) }),
            Err(e) => json!({ "ok": false, "error": e.to_string() }),
        }
    } else {
        json!({ "checked": false })
    };

    let report = json!({
        "ok": true,
        "version": WEB_VERSION,
        "agent_version": warno_agent::state::AGENT_VERSION,
        "ports": {
            "web": { "port": args.web_port, "listening": web_listening },
            "agent": { "port": args.agent_port, "listening": agent_listening },
        },
        "database": db_status,
        "certificate": cert_status,
        "agent_exposure": agent_exposure,
    });

    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).unwrap_or_default()
        );
    } else {
        println!("WARNO Doctor 自检 (version {WEB_VERSION})");
        println!(
            "  - 网页端口 {} : {}",
            args.web_port,
            if web_listening {
                "监听中"
            } else {
                "未启动"
            }
        );
        println!(
            "  - 节点端口 {} : {}",
            args.agent_port,
            if agent_listening {
                "监听中"
            } else {
                "未启动"
            }
        );
        if args.db.is_some() {
            if db_status.get("skipped").and_then(|v| v.as_bool()) == Some(true) {
                println!("  - 数据库校验  : 未发现数据库文件（只读体检已跳过，未创建）");
            } else {
                println!("  - 数据库校验  : {}", db_status);
            }
        }
        if args.cert.is_some() {
            println!("  - TLS 证书    : {}", cert_status);
        }
        if agent_exposure.get("level").and_then(|v| v.as_str()) == Some("warn") {
            let msg = agent_exposure
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let hint = agent_exposure
                .get("fix_hint")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            println!("  - [警告] 暴露面: {msg}");
            if !hint.is_empty() {
                println!("    修复建议    : {hint}");
            }
        }
    }
    0
}

fn split_shell_args(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    for ch in raw.chars() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => cur.push(ch),
            None if ch == '"' || ch == '\'' => quote = Some(ch),
            None if ch.is_whitespace() => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            None => cur.push(ch),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// 保姆模式：把每个角色作为独立操作系统子进程拉起，崩哪个只重启哪个，绝不连坐。
async fn run_supervisor(args: RunArgs) -> i32 {
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("[run] 获取自身路径失败: {e}");
            return 1;
        }
    };
    let roles: Vec<String> = args
        .roles
        .split(',')
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    if roles.is_empty() {
        eprintln!("错误：--roles 不能为空");
        return 2;
    }

    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let mut handles = Vec::new();

    for role in roles {
        let extra = match role.as_str() {
            "web" => split_shell_args(&args.web_args),
            "agent" => split_shell_args(&args.agent_args),
            "watchdog" => split_shell_args(&args.watchdog_args),
            other => {
                eprintln!("错误：未知角色 {other}（支持 web / agent / watchdog）");
                return 2;
            }
        };
        let exe_c = exe.clone();
        let mut rx = stop_rx.clone();
        handles.push(tokio::spawn(async move {
            let mut backoff_s = 1u64;
            loop {
                if *rx.borrow() {
                    break;
                }
                let mut cmd = AsyncCommand::new(&exe_c);
                cmd.arg(&role)
                    .args(&extra)
                    .stdin(Stdio::null())
                    .stdout(Stdio::inherit())
                    .stderr(Stdio::inherit());
                let mut child = match cmd.spawn() {
                    Ok(c) => c,
                    Err(e) => {
                        eprintln!("[run:{role}] 启动失败: {e}");
                        tokio::select! {
                            _ = rx.changed() => break,
                            _ = tokio::time::sleep(Duration::from_secs(backoff_s)) => {}
                        }
                        backoff_s = (backoff_s * 2).min(5);
                        continue;
                    }
                };
                if let Some(pid) = child.id() {
                    println!("[run:{role}] 已启动独立子进程 pid={pid}");
                }
                tokio::select! {
                    _ = rx.changed() => {
                        let _ = child.kill().await;
                        let _ = child.wait().await;
                        println!("[run:{role}] 已停止");
                        break;
                    }
                    status = child.wait() => {
                        if *rx.borrow() {
                            break;
                        }
                        eprintln!("[run:{role}] 子进程退出 ({status:?})，{backoff_s}s 后仅重启该角色");
                        tokio::select! {
                            _ = rx.changed() => break,
                            _ = tokio::time::sleep(Duration::from_secs(backoff_s)) => {}
                        }
                        backoff_s = (backoff_s * 2).min(5);
                    }
                }
            }
        }));
    }

    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut sigterm) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = sigterm.recv() => {}
                }
            }
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }

    let _ = stop_tx.send(true);
    for h in handles {
        let _ = h.await;
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_threads_fit_1c1g_and_cap_multicore() {
        assert_eq!(resolve_worker_threads(true, None, 1), 1);
        assert_eq!(resolve_worker_threads(true, None, 8), 2);
        assert_eq!(resolve_worker_threads(false, None, 8), 1);
        assert_eq!(resolve_worker_threads(true, Some("4"), 8), 4);
        assert_eq!(resolve_worker_threads(false, Some("3"), 8), 3);
        assert_eq!(resolve_worker_threads(true, Some("99"), 8), 16);
        assert_eq!(resolve_worker_threads(true, Some("bad"), 8), 2);
        assert_eq!(resolve_worker_threads(true, Some("0"), 8), 2);
    }

    #[tokio::test]
    async fn doctor_does_not_create_missing_db_or_parent_dir() {
        let dir = tempfile::tempdir().expect("tempdir");
        let missing_root = dir.path().join("no_such_web_dir");
        let missing_db = missing_root.join("data").join("warno_web.db");

        let code = run_doctor(DoctorArgs {
            json: true,
            db: Some(missing_db.clone()),
            cert: None,
            web_port: 65534,
            agent_port: 65533,
        })
        .await;

        assert_eq!(code, 0);
        assert!(!missing_db.exists(), "doctor 绝不能在纯从节点创建空数据库");
        assert!(
            !missing_root.exists(),
            "doctor 绝不能在纯从节点创建 /opt/warno-web 父目录"
        );
    }

    #[test]
    fn build_tokio_runtime_succeeds_for_single_and_multi_worker() {
        assert!(build_tokio_runtime(1).is_ok());
        assert!(build_tokio_runtime(2).is_ok());
    }

    #[test]
    fn doctor_exposure_warns_only_for_single_host_wildcard_agent() {
        let local_cfg =
            r#"{"groups":[{"id":"g1","servers":[{"agent_url":"https://127.0.0.1:27960"}]}]}"#;
        let wildcard_unit =
            "[Service]\nExecStart=/usr/local/bin/warno agent --auto --allow-write\n";
        let local_unit = "[Service]\nExecStart=/usr/local/bin/warno agent --auto --allow-write --bind 127.0.0.1\n";

        let warn = assess_agent_exposure(Some(wildcard_unit), true, Some(local_cfg), 27960);
        assert_eq!(warn["level"], "warn");
        assert_eq!(warn["bind"], "0.0.0.0");

        let ok_bound = assess_agent_exposure(Some(local_unit), true, Some(local_cfg), 27960);
        assert_eq!(ok_bound["level"], "ok");
        assert_eq!(ok_bound["bind"], "127.0.0.1");

        let ok_remote_node = assess_agent_exposure(Some(wildcard_unit), false, None, 27960);
        assert_eq!(ok_remote_node["level"], "ok");
    }
}
