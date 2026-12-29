//! `warno-agent` 库入口：供独立程序与统一单文件 `warno`（`warno-cli`）复用。

#![deny(unsafe_code)]

pub mod docker;
pub mod ops;
pub mod parser;
pub mod probe;
pub mod server;
pub mod state;
pub mod telemetry;
pub mod watchdog;

use clap::{Args, Parser, Subcommand};
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::Mutex;

use ops::{AuditLogger, apply_guard_cfg};
use parser::parse_line;
use server::{
    AppCtx, load_or_generate_tls, run_http_server, spawn_room_worker, spawn_supervise_task,
};
use state::{RoomState, new_shared_states};
use watchdog::{WatchdogConfig, run_watchdog_loop};

#[derive(Parser)]
#[command(name = "warno-agent", version = state::AGENT_VERSION, about = "WARNO 节点三合一：serve / probe / watchdog")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// 启动采集器 HTTP/HTTPS 服务（支持老命令直接省略 serve）
    Serve(ServeArgs),
    /// 纯只读容器体检与 6 类配置误区排雷
    Probe(ProbeArgs),
    /// 内置看门狗（默认 ALERT_ONLY=1，直读 /proc/net/tcp 防误杀）
    Watchdog(WatchdogArgs),
}

#[derive(Args, Debug, Clone)]
pub struct ServeArgs {
    #[arg(long, num_args = 1..)]
    pub container: Vec<String>,
    #[arg(long)]
    pub auto: bool,
    #[arg(long, default_value = "eugensystems/warno")]
    pub image: String,
    #[arg(long, env = "WARNO_AGENT_PORT", default_value_t = 27960)]
    pub port: u16,
    #[arg(long, default_value = "0.0.0.0")]
    pub bind: String,
    #[arg(long, env = "WARNO_AGENT_TOKEN", default_value = "")]
    pub token: String,
    #[arg(long, env = "WARNO_AGENT_CERT", default_value = "")]
    pub cert: String,
    #[arg(long, env = "WARNO_AGENT_KEY", default_value = "")]
    pub key: String,
    /// 若指定目录且缺少 cert.pem/key.pem，免 OpenSSL 自动生成自签证书并打印指纹
    #[arg(long)]
    pub auto_cert: Option<PathBuf>,
    #[arg(long)]
    pub allow_write: bool,
    #[arg(long, default_value_t = 20000)]
    pub tail: usize,
    #[arg(long)]
    pub replay: Option<PathBuf>,
    #[arg(long)]
    pub quiet: bool,
    #[arg(long)]
    pub serve: bool,
    /// 元表与配置文件目录（默认可执行文件所在目录）
    #[arg(long)]
    pub meta_dir: Option<PathBuf>,
    /// 可选：在同一进程内一并启动看门狗（默认关闭，推荐独立跑 `warno watchdog`）
    #[arg(long)]
    pub with_watchdog: bool,
}

#[derive(Args, Debug, Clone)]
pub struct ProbeArgs {
    #[arg(long)]
    pub json: bool,
    #[arg(long, default_value = "eugensystems/warno")]
    pub image: String,
    #[arg(long)]
    pub container: Vec<String>,
    #[arg(long)]
    pub full: bool,
}

#[derive(Args, Debug, Clone)]
pub struct WatchdogArgs {
    #[arg(long, env = "ALERT_ONLY", default_value_t = 1)]
    pub alert_only: u8,
    #[arg(long, env = "STALE_MIN", default_value_t = 10)]
    pub stale_min: u64,
    #[arg(long, env = "RCON_STALE_SEC", default_value_t = 120)]
    pub rcon_stale_sec: u64,
    #[arg(long, env = "SECOND_WAIT", default_value_t = 60)]
    pub second_wait: u64,
    #[arg(long, env = "CHECK_INTERVAL", default_value_t = 60)]
    pub check_interval: u64,
    #[arg(long, env = "COOLDOWN", default_value_t = 1800)]
    pub cooldown: u64,
    #[arg(long, env = "DAILY_MAX", default_value_t = 5)]
    pub daily_max: u32,
    #[arg(long, env = "NAME_PREFIX", default_value = "warno-server")]
    pub name_prefix: String,
    #[arg(long, env = "GAME_PORT_START", default_value_t = 13128)]
    pub game_port_start: u16,
    #[arg(long, env = "AGENT_ENV_FILE", default_value = "/etc/warno_agent.env")]
    pub agent_env_file: PathBuf,
    #[arg(
        long,
        env = "AGENT_CERT_FILE",
        default_value = "/etc/warno_agent/cert.pem"
    )]
    pub agent_cert_file: PathBuf,
    #[arg(long, env = "STATE_DIR", default_value = "/var/lib/warno-watchdog")]
    pub state_dir: PathBuf,
    #[arg(long, env = "AGENT_URL_OVERRIDE")]
    pub agent_url: Option<String>,
    #[arg(long, env = "AGENT_TOKEN_OVERRIDE")]
    pub agent_token: Option<String>,
}

pub fn default_meta_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("."))
}

fn normalized_args(mut args: Vec<String>) -> Vec<String> {
    if let Some(first) = args.get(1)
        && first.starts_with('-')
        && !matches!(first.as_str(), "-h" | "--help" | "-V" | "--version")
    {
        args.insert(1, "serve".to_string());
    }
    args
}

#[allow(deprecated)]
pub async fn run_serve(args: ServeArgs) -> i32 {
    let _ = rustls::crypto::ring::default_provider().install_default();
    if args.allow_write && args.token.is_empty() {
        eprintln!("错误：打开写操作（--allow-write）时 --token 不能为空");
        return 2;
    }
    if args.replay.is_none() && args.container.is_empty() && !args.auto {
        eprintln!("错误：必须指定 --container，或加 --auto 自动发现容器，或用 --replay 本地自测");
        return 2;
    }

    let meta_dir = args.meta_dir.unwrap_or_else(default_meta_dir);
    let audit = AuditLogger::from_env();
    let states = new_shared_states();
    let ctx = AppCtx::new(
        states.clone(),
        args.token.clone(),
        args.allow_write,
        meta_dir,
        audit,
    );

    if let Some(ref replay_path) = args.replay {
        let mut st = RoomState::new("(replay)");
        st.log_ok = true;
        let mut shown = 0u64;
        let content = match fs::read_to_string(replay_path) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("读取回放日志失败: {e}");
                return 1;
            }
        };
        for line in content.lines() {
            let _ = parse_line(&mut st, line, None, &ctx.meta, &ctx.audit, None);
            if !args.quiet {
                for ev in &st.events {
                    let seq = ev.get("seq").and_then(|v| v.as_u64()).unwrap_or(0);
                    if seq > shown {
                        shown = seq;
                        println!(
                            "  [{:<18}] {}",
                            ev.get("kind").and_then(|v| v.as_str()).unwrap_or(""),
                            ev.get("text").and_then(|v| v.as_str()).unwrap_or("")
                        );
                    }
                }
            }
        }
        if !args.quiet {
            println!("\n================ 解析结果快照 ================");
            println!(
                "{}",
                serde_json::to_string_pretty(&st.snapshot(true)).unwrap_or_default()
            );
        }
        println!(
            "\n统计：读取 {} 行，产生 {} 个事件，识别到 {} 名玩家",
            st.line_count,
            st.event_seq,
            st.players.len()
        );
        if !args.serve {
            return 0;
        }
        states
            .write()
            .await
            .insert("(replay)".to_string(), Arc::new(Mutex::new(st)));
    } else {
        {
            let mut g = states.write().await;
            for name in &args.container {
                g.insert(name.clone(), Arc::new(Mutex::new(RoomState::new(name))));
            }
        }
        apply_guard_cfg(&ctx.guard_cfg_path, &states, &ctx.meta).await;
        for name in &args.container {
            spawn_room_worker(ctx.clone(), name.clone(), args.tail);
        }
        if args.auto {
            spawn_supervise_task(ctx.clone(), args.image.clone(), args.tail);
        }
    }

    let cert_opt = (!args.cert.is_empty()).then(|| PathBuf::from(&args.cert));
    let key_opt = (!args.key.is_empty()).then(|| PathBuf::from(&args.key));
    let tls = match load_or_generate_tls(
        cert_opt.as_deref(),
        key_opt.as_deref(),
        args.auto_cert.as_deref(),
    ) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("[agent] TLS 初始化失败: {e}");
            return 2;
        }
    };

    if args.with_watchdog {
        let mut wcfg = WatchdogConfig::default();
        let scheme = if tls.is_some() { "https" } else { "http" };
        wcfg.agent_url_override = Some(format!("{scheme}://127.0.0.1:{}", args.port));
        wcfg.agent_token_override = Some(args.token.clone());
        tokio::spawn(run_watchdog_loop(wcfg));
    }

    match run_http_server(ctx, &args.bind, args.port, tls).await {
        Ok(()) => 0,
        Err(code) => code,
    }
}

pub async fn run_probe(args: ProbeArgs) {
    probe::run_probe(&args.image, &args.container, args.full, args.json).await;
}

#[allow(deprecated)]
pub async fn run_watchdog(args: WatchdogArgs) {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let cfg = WatchdogConfig {
        alert_only: args.alert_only != 0,
        stale_min: args.stale_min,
        rcon_stale_sec: args.rcon_stale_sec,
        second_wait_sec: args.second_wait,
        check_interval_sec: args.check_interval,
        cooldown_sec: args.cooldown,
        daily_max: args.daily_max,
        name_prefix: args.name_prefix,
        discover_from_agent: true,
        game_port_start: args.game_port_start,
        agent_env_file: args.agent_env_file,
        agent_cert_file: args.agent_cert_file,
        state_dir: args.state_dir,
        agent_url_override: args.agent_url,
        agent_token_override: args.agent_token,
    };
    run_watchdog_loop(cfg).await;
}

pub async fn run_from_args(args: Vec<String>) -> i32 {
    let cli = Cli::parse_from(normalized_args(args));
    match cli.command {
        Commands::Probe(a) => {
            run_probe(a).await;
            0
        }
        Commands::Watchdog(a) => {
            run_watchdog(a).await;
            0
        }
        Commands::Serve(a) => run_serve(a).await,
    }
}
