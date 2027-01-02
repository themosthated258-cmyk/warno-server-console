//! `install-service`（全自定义路径 + 覆盖前自动备份）与礼貌型 `setup` 交互式部署向导。
//! 设计原则：小白裸机一步到位，老手已有 Nginx/Caddy/1Panel/自定义目录绝不侵入、绝不覆盖。

use clap::Args;
use rand::RngCore;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;
use warno_agent::docker::DockerClient;

#[derive(Args, Debug, Clone)]
pub struct InstallServiceArgs {
    /// 逗号分隔的角色列表：web,agent,watchdog
    #[arg(long, default_value = "agent,watchdog")]
    pub roles: String,
    /// systemd 单元输出目录
    #[arg(long)]
    pub output_dir: Option<PathBuf>,
    /// 仅预览输出，不写入磁盘
    #[arg(long)]
    pub dry_run: bool,
    /// `warno` 二进制绝对路径
    #[arg(long, default_value = "/usr/local/bin/warno")]
    pub bin_path: String,
    /// 可选：systemd 运行用户（默认不指定即 root）
    #[arg(long)]
    pub user: Option<String>,

    // ---- Web 角色自定义参数 ----
    /// Web 节点配置文件路径
    #[arg(long, default_value = "/opt/warno-web/config.json")]
    pub config: PathBuf,
    /// Web SQLite 数据库路径
    #[arg(long, default_value = "/opt/warno-web/data/warno_web.db")]
    pub db: PathBuf,
    /// Web 监听地址（反代场景建议 127.0.0.1，直连可设 0.0.0.0）
    #[arg(long, default_value = "127.0.0.1")]
    pub bind: String,
    /// Web 监听端口
    #[arg(long, default_value_t = 8765)]
    pub port: u16,
    /// 可选：外部兵牌/师徽图片目录（与二进制解耦）
    #[arg(long)]
    pub images_dir: Option<PathBuf>,
    /// 可选：外部前端静态目录覆盖（默认使用内置前端）
    #[arg(long)]
    pub static_dir: Option<PathBuf>,
    /// 可选：Web 数据根目录（meta/data 所在目录）
    #[arg(long)]
    pub data_root: Option<PathBuf>,
    /// 可选：Web 原生 HTTPS 证书路径
    #[arg(long)]
    pub web_cert: Option<PathBuf>,
    /// 可选：Web 原生 HTTPS 私钥路径
    #[arg(long)]
    pub web_key: Option<PathBuf>,
    /// 可选：Web 自动生成自签证书目录（纯 IP 零反代 HTTPS）
    #[arg(long)]
    pub web_auto_cert: Option<PathBuf>,
    /// 启用 Secure Cookie（HTTPS / CF Tunnel / 反代场景推荐开启）
    #[arg(long)]
    pub secure_cookie: bool,
    /// 反代信任模式：cloudflare / local / none
    #[arg(long, default_value = "cloudflare")]
    pub trust_proxy: String,
    /// 传给 `warno web` 的额外参数字符串
    #[arg(long, default_value = "", allow_hyphen_values = true)]
    pub web_extra: String,

    // ---- Agent 角色自定义参数 ----
    /// Agent 元数据与卡组保安规则目录
    #[arg(long, default_value = "/opt/warno_agent")]
    pub meta_dir: PathBuf,
    /// Agent HTTPS 证书路径
    #[arg(long)]
    pub cert: Option<PathBuf>,
    /// Agent HTTPS 私钥路径
    #[arg(long)]
    pub key: Option<PathBuf>,
    /// 可选：Agent 自动生成自签证书目录（未提供 --cert/--key 时生效）
    #[arg(long)]
    pub auto_cert: Option<PathBuf>,
    /// Agent 环境变量文件（EnvironmentFile=-<path>，放 WARNO_AGENT_TOKEN 等）
    #[arg(long, default_value = "/etc/warno_agent.env")]
    pub agent_env: PathBuf,
    /// Agent 以只读模式运行（不传 --allow-write）
    #[arg(long)]
    pub read_only: bool,
    /// 可选：Agent 监听地址（单机模式推荐 127.0.0.1；留空则沿用默认 0.0.0.0）
    #[arg(long)]
    pub agent_bind: Option<String>,
    /// 传给 `warno agent` 的额外参数字符串
    #[arg(long, default_value = "", allow_hyphen_values = true)]
    pub agent_extra: String,

    // ---- Watchdog 角色自定义参数 ----
    /// Watchdog 环境变量文件（EnvironmentFile=-<path>）
    #[arg(long, default_value = "/root/.warno-watchdog.env")]
    pub watchdog_env: PathBuf,
    /// Watchdog 默认告警模式（1=只告警不重启，0=允许安全重启）
    #[arg(long, default_value_t = 1)]
    pub alert_only: u8,
    /// 可选：Watchdog 标准输出追加到指定日志文件（如 /root/watchdog.log）
    #[arg(long)]
    pub watchdog_log: Option<PathBuf>,
    /// 传给 `warno watchdog` 的额外参数字符串
    #[arg(long, default_value = "", allow_hyphen_values = true)]
    pub watchdog_extra: String,
}

impl Default for InstallServiceArgs {
    fn default() -> Self {
        Self {
            roles: "agent,watchdog".to_string(),
            output_dir: None,
            dry_run: false,
            bin_path: "/usr/local/bin/warno".to_string(),
            user: None,
            config: PathBuf::from("/opt/warno-web/config.json"),
            db: PathBuf::from("/opt/warno-web/data/warno_web.db"),
            bind: "127.0.0.1".to_string(),
            port: 8765,
            images_dir: None,
            static_dir: None,
            data_root: None,
            web_cert: None,
            web_key: None,
            web_auto_cert: None,
            secure_cookie: false,
            trust_proxy: "cloudflare".to_string(),
            web_extra: String::new(),
            meta_dir: PathBuf::from("/opt/warno_agent"),
            cert: None,
            key: None,
            auto_cert: None,
            agent_env: PathBuf::from("/etc/warno_agent.env"),
            read_only: false,
            agent_bind: None,
            agent_extra: String::new(),
            watchdog_env: PathBuf::from("/root/.warno-watchdog.env"),
            alert_only: 1,
            watchdog_log: None,
            watchdog_extra: String::new(),
        }
    }
}

#[derive(Args, Debug, Clone)]
pub struct SetupArgs {
    /// 仅侦测环境并预览计划与反代配置片段，不写入任何文件
    #[arg(long)]
    pub dry_run: bool,
    /// 非交互模式（使用命令行参数与自动侦测默认值，适合脚本/测试）
    #[arg(long)]
    pub non_interactive: bool,
    /// 角色组合：agent,watchdog / web,agent,watchdog / web
    #[arg(long)]
    pub roles: Option<String>,
    /// 公网暴露方式：existing-proxy / caddy / cloudflare / ip-autocert
    #[arg(long)]
    pub exposure: Option<String>,
    /// 可选域名（用于生成 Nginx / Caddy 配置片段，如 warno.example.com）
    #[arg(long)]
    pub domain: Option<String>,
    /// 自定义 Web 根目录（默认自动侦测或 /opt/warno-web）
    #[arg(long)]
    pub web_dir: Option<PathBuf>,
    /// 自定义 Agent 元数据目录（默认自动侦测或 /opt/warno_agent）
    #[arg(long)]
    pub agent_dir: Option<PathBuf>,
    /// 自定义 Agent 证书目录（默认自动侦测或 /etc/warno_agent）
    #[arg(long)]
    pub cert_dir: Option<PathBuf>,
    /// 自定义 Agent 环境变量文件路径
    #[arg(long)]
    pub agent_env: Option<PathBuf>,
    /// 自定义 systemd 单元输出目录
    #[arg(long)]
    pub systemd_dir: Option<PathBuf>,
    /// 自定义 `warno` 二进制路径
    #[arg(long, default_value = "/usr/local/bin/warno")]
    pub bin_path: String,
    /// 自定义 Web 监听端口
    #[arg(long, default_value_t = 8765)]
    pub web_port: u16,
    /// 可选 systemd 运行用户
    #[arg(long)]
    pub user: Option<String>,
}

#[derive(Debug, Clone)]
pub struct HostProbe {
    pub port_80_open: bool,
    pub port_443_open: bool,
    pub port_8765_open: bool,
    pub port_27960_open: bool,
    pub existing_proxies: Vec<&'static str>,
    pub detected_web_dir: Option<PathBuf>,
    pub detected_agent_dir: Option<PathBuf>,
    pub detected_cert_dir: Option<PathBuf>,
    pub docker_containers: Vec<String>,
}

fn quote_systemd_arg(s: &str) -> String {
    if s.is_empty()
        || s.chars()
            .any(|c| c.is_whitespace() || c == '"' || c == '\'')
    {
        let escaped = s.replace('\\', "\\\\").replace('"', "\\\"");
        format!("\"{escaped}\"")
    } else {
        s.to_string()
    }
}

fn push_opt_path(parts: &mut Vec<String>, flag: &str, p: &Option<PathBuf>) {
    if let Some(path) = p {
        parts.push(flag.to_string());
        parts.push(quote_systemd_arg(&path.to_string_lossy()));
    }
}

pub fn render_systemd_unit(role: &str, args: &InstallServiceArgs) -> Option<(String, String)> {
    let bin = quote_systemd_arg(&args.bin_path);
    let mut after = "network-online.target".to_string();
    let mut env_file: Option<&Path> = None;
    let mut extra_service_lines: Vec<String> = Vec::new();

    if let Some(ref u) = args.user
        && !u.trim().is_empty()
    {
        extra_service_lines.push(format!("User={}", u.trim()));
    }

    let (name, desc, exec, mem_max) = match role {
        "web" => {
            let mut cmd = vec![
                bin,
                "web".to_string(),
                "--config".to_string(),
                quote_systemd_arg(&args.config.to_string_lossy()),
                "--db".to_string(),
                quote_systemd_arg(&args.db.to_string_lossy()),
                "--bind".to_string(),
                quote_systemd_arg(&args.bind),
                "--port".to_string(),
                args.port.to_string(),
            ];
            push_opt_path(&mut cmd, "--images-dir", &args.images_dir);
            push_opt_path(&mut cmd, "--static-dir", &args.static_dir);
            push_opt_path(&mut cmd, "--data-root", &args.data_root);
            push_opt_path(&mut cmd, "--cert", &args.web_cert);
            push_opt_path(&mut cmd, "--key", &args.web_key);
            push_opt_path(&mut cmd, "--auto-cert", &args.web_auto_cert);
            if args.secure_cookie {
                cmd.push("--secure-cookie".to_string());
            }
            if !args.trust_proxy.trim().is_empty() {
                cmd.push("--trust-proxy".to_string());
                cmd.push(quote_systemd_arg(args.trust_proxy.trim()));
            }
            if !args.web_extra.trim().is_empty() {
                cmd.push(args.web_extra.trim().to_string());
            }
            (
                "warno-web.service",
                "WARNO Web Console (Rust static, isolated)",
                cmd.join(" "),
                "512M",
            )
        }
        "agent" => {
            after = "network-online.target docker.service".to_string();
            env_file = Some(args.agent_env.as_path());
            let mut cmd = vec![bin, "agent".to_string(), "--auto".to_string()];
            if !args.read_only {
                cmd.push("--allow-write".to_string());
            }
            if let Some(ref ab) = args.agent_bind {
                let ab = ab.trim();
                if !ab.is_empty() {
                    cmd.push("--bind".to_string());
                    cmd.push(quote_systemd_arg(ab));
                }
            }
            cmd.push("--meta-dir".to_string());
            cmd.push(quote_systemd_arg(&args.meta_dir.to_string_lossy()));
            if args.cert.is_some() && args.key.is_some() {
                push_opt_path(&mut cmd, "--cert", &args.cert);
                push_opt_path(&mut cmd, "--key", &args.key);
            } else {
                push_opt_path(&mut cmd, "--auto-cert", &args.auto_cert);
            }
            if !args.agent_extra.trim().is_empty() {
                cmd.push(args.agent_extra.trim().to_string());
            }
            (
                "warno-agent.service",
                "WARNO Node Agent (Rust static, isolated)",
                cmd.join(" "),
                "256M",
            )
        }
        "watchdog" => {
            after = "network-online.target docker.service warno-agent.service".to_string();
            env_file = Some(args.watchdog_env.as_path());
            let mut cmd = vec![
                bin,
                "watchdog".to_string(),
                "--alert-only".to_string(),
                u8::from(args.alert_only != 0).to_string(),
            ];
            if !args.watchdog_extra.trim().is_empty() {
                cmd.push(args.watchdog_extra.trim().to_string());
            }
            if let Some(ref log_p) = args.watchdog_log {
                let lp = log_p.to_string_lossy();
                extra_service_lines.push(format!("StandardOutput=append:{lp}"));
                extra_service_lines.push(format!("StandardError=append:{lp}"));
            }
            (
                "warno-watchdog.service",
                "WARNO Watchdog (Rust static, isolated)",
                cmd.join(" "),
                "128M",
            )
        }
        _ => return None,
    };

    let mut svc_body = String::new();
    svc_body.push_str("Type=simple\n");
    if let Some(ef) = env_file {
        svc_body.push_str(&format!("EnvironmentFile=-{}\n", ef.display()));
    }
    for line in &extra_service_lines {
        svc_body.push_str(line);
        svc_body.push('\n');
    }
    svc_body.push_str(&format!("ExecStart={exec}\n"));
    svc_body.push_str("Restart=always\n");
    svc_body.push_str("RestartSec=2\n");
    svc_body.push_str(&format!("MemoryMax={mem_max}\n"));
    svc_body.push_str("NoNewPrivileges=true\n");

    let content = format!(
        "[Unit]\nDescription={desc}\nAfter={after}\nWants={after}\n\n\
         [Service]\n{svc_body}\n\
         [Install]\nWantedBy=multi-user.target\n"
    );
    Some((name.to_string(), content))
}

/// 写入文件前，若目标已存在则先自动备份为 `<name>.bak-<YYYYMMDD-HHMMSS>`。
pub fn write_file_with_backup(path: &Path, content: &str) -> io::Result<Option<PathBuf>> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let backup = if path.exists() {
        let ts = warno_core::time_util::local_now_compact();
        let fname = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "file".to_string());
        let mut bak = path.with_file_name(format!("{fname}.bak-{ts}"));
        let mut seq = 1u32;
        while bak.exists() {
            bak = path.with_file_name(format!("{fname}.bak-{ts}-{seq}"));
            seq += 1;
        }
        fs::copy(path, &bak)?;
        Some(bak)
    } else {
        None
    };
    fs::write(path, content)?;
    Ok(backup)
}

pub fn run_install_service(args: InstallServiceArgs) -> i32 {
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
    let out_dir = args
        .output_dir
        .clone()
        .unwrap_or_else(|| PathBuf::from("/etc/systemd/system"));
    for role in roles {
        let Some((fname, content)) = render_systemd_unit(&role, &args) else {
            eprintln!("错误：未知角色 {role}（支持 web / agent / watchdog）");
            return 2;
        };
        let target = out_dir.join(&fname);
        if args.dry_run {
            println!("===== {} =====\n{content}", target.display());
        } else {
            match write_file_with_backup(&target, &content) {
                Ok(Some(bak)) => {
                    println!("已备份原文件 -> {}", bak.display());
                    println!("已生成 {}", target.display());
                }
                Ok(None) => println!("已生成 {}", target.display()),
                Err(e) => {
                    eprintln!("写入 {} 失败: {e}", target.display());
                    return 1;
                }
            }
        }
    }
    if !args.dry_run {
        println!("\n下一步（手动确认后再执行，本工具绝不擅自重启运行中的服务）：");
        println!("  systemctl daemon-reload");
        println!("  systemctl enable --now warno-agent warno-watchdog   # 按你安装的角色调整");
    }
    0
}

async fn check_local_port(port: u16) -> bool {
    let addr = format!("127.0.0.1:{port}");
    matches!(
        tokio::time::timeout(
            Duration::from_millis(350),
            tokio::net::TcpStream::connect(&addr),
        )
        .await,
        Ok(Ok(_))
    )
}

pub async fn probe_host_environment() -> HostProbe {
    let (p80, p443, p8765, p27960) = tokio::join!(
        check_local_port(80),
        check_local_port(443),
        check_local_port(8765),
        check_local_port(27960),
    );
    let mut existing_proxies = Vec::new();
    for (label, path) in [
        ("Nginx", "/etc/nginx"),
        ("Caddy", "/etc/caddy"),
        ("1Panel", "/opt/1panel"),
        ("Cloudflared", "/etc/cloudflared"),
    ] {
        if Path::new(path).exists() {
            existing_proxies.push(label);
        }
    }
    let detected_web_dir = ["/opt/warno-web", "/etc/warno"]
        .iter()
        .map(PathBuf::from)
        .find(|p| p.exists());
    let detected_agent_dir = ["/opt/warno_agent", "/etc/warno"]
        .iter()
        .map(PathBuf::from)
        .find(|p| p.exists());
    let detected_cert_dir = ["/etc/warno_agent", "/etc/warno/certs"]
        .iter()
        .map(PathBuf::from)
        .find(|p| p.exists());

    let docker_containers = DockerClient::new().discover_containers("warno").await;

    HostProbe {
        port_80_open: p80,
        port_443_open: p443,
        port_8765_open: p8765,
        port_27960_open: p27960,
        existing_proxies,
        detected_web_dir,
        detected_agent_dir,
        detected_cert_dir,
        docker_containers,
    }
}

pub fn render_proxy_snippet(exposure: &str, domain: &str, bind: &str, port: u16) -> String {
    let host = if domain.trim().is_empty() {
        "warno.example.com"
    } else {
        domain.trim()
    };
    let upstream = format!("http://{bind}:{port}");
    match exposure {
        "caddy" => format!(
            "# 保存为 /etc/caddy/Caddyfile（Caddy 会自动签发/续签 HTTPS 证书）\n\
             {host} {{\n\
             \treverse_proxy {upstream} {{\n\
             \t\tflush_interval -1\n\
             \t}}\n\
             }}\n"
        ),
        "cloudflare" => format!(
            "# Cloudflare Tunnel（无需暴露 80/443 公网端口）\n\
             # 在 Zero Trust Tunnel Public Hostname 中将 {host} 指向：\n\
             #   Service: {upstream}\n\
             # 提示：warno-web 已自动开启 --trust-proxy cloudflare --secure-cookie\n"
        ),
        "ip-autocert" => format!(
            "# 纯 IP 原生 HTTPS（零 Nginx / 零 Caddy）\n\
             # warno-web 已启用 --auto-cert，启动后直接访问 https://<服务器公网IP>:{port}/\n\
             # 提示：首次访问浏览器会提示自签证书；如需浏览器受信任 IP 证书，可按部署文档使用 acme.sh --cert-profile shortlived。\n"
        ),
        _ => format!(
            "# Nginx / 1Panel 站点反代片段（绝不自动修改你现有的 Nginx 配置，请按需复制粘贴）\n\
             location /api/events {{\n\
             \tproxy_pass {upstream};\n\
             \tproxy_http_version 1.1;\n\
             \tproxy_set_header Connection \"\";\n\
             \tproxy_buffering off;\n\
             \tproxy_cache off;\n\
             \tproxy_read_timeout 3600s;\n\
             \tproxy_set_header Host $host;\n\
             \tproxy_set_header X-Real-IP $remote_addr;\n\
             \tproxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;\n\
             \tproxy_set_header X-Forwarded-Proto $scheme;\n\
             }}\n\
             location / {{\n\
             \tproxy_pass {upstream};\n\
             \tproxy_http_version 1.1;\n\
             \tproxy_set_header Host $host;\n\
             \tproxy_set_header X-Real-IP $remote_addr;\n\
             \tproxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;\n\
             \tproxy_set_header X-Forwarded-Proto $scheme;\n\
             }}\n"
        ),
    }
}

fn generate_random_token_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    rand::rngs::OsRng.fill_bytes(&mut buf);
    hex::encode(buf)
}

fn prompt_line(prompt: &str, default_val: &str) -> String {
    print!("{prompt} [默认: {default_val}]: ");
    let _ = io::stdout().flush();
    let mut line = String::new();
    if io::stdin().read_line(&mut line).is_ok() {
        let trimmed = line.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    default_val.to_string()
}

fn write_if_absent(path: &Path, content: &str, restrict_mode: bool) -> io::Result<bool> {
    if path.exists() {
        return Ok(false);
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, content)?;
    #[cfg(unix)]
    if restrict_mode {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    let _ = restrict_mode;
    Ok(true)
}

pub async fn run_setup(args: SetupArgs) -> i32 {
    println!("============================================================");
    println!("  WARNO 礼貌型部署向导 (warno setup)");
    println!("  原则：先只读侦测，绝不触碰你已有的 Nginx / 1Panel / 防火墙");
    println!("============================================================\n");

    let probe = probe_host_environment().await;
    println!("[1/4] 本机只读侦测结果：");
    println!(
        "  - 端口占用：80={}  443={}  8765(Web)={}  27960(Agent)={}",
        if probe.port_80_open {
            "已占"
        } else {
            "空闲"
        },
        if probe.port_443_open {
            "已占"
        } else {
            "空闲"
        },
        if probe.port_8765_open {
            "监听中"
        } else {
            "空闲"
        },
        if probe.port_27960_open {
            "监听中"
        } else {
            "空闲"
        },
    );
    if probe.existing_proxies.is_empty() {
        println!("  - 已有反代特征：未检测到常见 Nginx/Caddy/1Panel 目录（裸机环境）");
    } else {
        println!(
            "  - 已有反代特征：{}（向导绝不会修改你的现有反代配置）",
            probe.existing_proxies.join(", ")
        );
    }
    if probe.docker_containers.is_empty() {
        println!("  - WARNO 游戏容器：暂未发现（可随时先安装服务，开服后自动发现）");
    } else {
        println!(
            "  - WARNO 游戏容器：发现 {} 个 ({})",
            probe.docker_containers.len(),
            probe.docker_containers.join(", ")
        );
    }
    println!();

    let default_roles = args
        .roles
        .clone()
        .unwrap_or_else(|| "agent,watchdog".to_string());
    let has_existing_web_proxy =
        probe.port_80_open || probe.port_443_open || !probe.existing_proxies.is_empty();
    let default_exposure = args.exposure.clone().unwrap_or_else(|| {
        if has_existing_web_proxy {
            "existing-proxy".to_string()
        } else {
            "caddy".to_string()
        }
    });
    let default_web_dir = args
        .web_dir
        .clone()
        .or(probe.detected_web_dir.clone())
        .unwrap_or_else(|| PathBuf::from("/opt/warno-web"));
    let default_agent_dir = args
        .agent_dir
        .clone()
        .or(probe.detected_agent_dir.clone())
        .unwrap_or_else(|| PathBuf::from("/opt/warno_agent"));
    let default_cert_dir = args
        .cert_dir
        .clone()
        .or(probe.detected_cert_dir.clone())
        .unwrap_or_else(|| PathBuf::from("/etc/warno_agent"));
    let default_agent_env = args
        .agent_env
        .clone()
        .unwrap_or_else(|| PathBuf::from("/etc/warno_agent.env"));

    let (roles, web_dir, agent_dir, cert_dir, exposure, domain) = if args.non_interactive {
        (
            default_roles,
            default_web_dir,
            default_agent_dir,
            default_cert_dir,
            default_exposure,
            args.domain.clone().unwrap_or_default(),
        )
    } else {
        println!("[2/4] 请确认安装选项（直接回车采用默认值）：");
        let r = prompt_line(
            "  要安装的角色 (agent,watchdog / web,agent,watchdog / web)",
            &default_roles,
        );
        let wd = if r.contains("web") {
            PathBuf::from(prompt_line(
                "  Web 根目录",
                &default_web_dir.to_string_lossy(),
            ))
        } else {
            default_web_dir
        };
        let ad = if r.contains("agent") {
            PathBuf::from(prompt_line(
                "  Agent 元数据目录",
                &default_agent_dir.to_string_lossy(),
            ))
        } else {
            default_agent_dir
        };
        let cd = if r.contains("agent") {
            PathBuf::from(prompt_line(
                "  Agent 证书目录",
                &default_cert_dir.to_string_lossy(),
            ))
        } else {
            default_cert_dir
        };
        let (exp, dom) = if r.contains("web") {
            let e = prompt_line(
                "  公网暴露方式 (existing-proxy / caddy / cloudflare / ip-autocert)",
                &default_exposure,
            );
            let d = if e == "ip-autocert" {
                String::new()
            } else {
                prompt_line(
                    "  访问域名（仅用于生成反代配置参考，可留空）",
                    args.domain.as_deref().unwrap_or("warno.example.com"),
                )
            };
            (e, d)
        } else {
            (default_exposure, String::new())
        };
        (r, wd, ad, cd, exp, dom)
    };

    let has_web = roles
        .split(',')
        .any(|r| r.trim().eq_ignore_ascii_case("web"));
    let has_agent = roles
        .split(',')
        .any(|r| r.trim().eq_ignore_ascii_case("agent"));

    let (bind, trust_proxy, secure_cookie, web_auto_cert) = match exposure.as_str() {
        "ip-autocert" => (
            "0.0.0.0".to_string(),
            "none".to_string(),
            true,
            Some(web_dir.join("certs")),
        ),
        "cloudflare" => (
            "127.0.0.1".to_string(),
            "cloudflare".to_string(),
            true,
            None,
        ),
        _ => ("127.0.0.1".to_string(), "local".to_string(), true, None),
    };

    let existing_cert = cert_dir.join("cert.pem");
    let existing_key = cert_dir.join("key.pem");
    let (cert_opt, key_opt, auto_cert_opt) = if existing_cert.is_file() && existing_key.is_file() {
        (Some(existing_cert), Some(existing_key), None)
    } else {
        (None, None, Some(cert_dir.clone()))
    };

    let svc_args = InstallServiceArgs {
        roles: roles.clone(),
        output_dir: args.systemd_dir.clone(),
        dry_run: true,
        bin_path: args.bin_path.clone(),
        user: args.user.clone(),
        config: web_dir.join("config.json"),
        db: web_dir.join("data/warno_web.db"),
        bind: bind.clone(),
        port: args.web_port,
        images_dir: Some(web_dir.join("web/images")),
        static_dir: None,
        data_root: Some(web_dir.clone()),
        web_cert: None,
        web_key: None,
        web_auto_cert,
        secure_cookie,
        trust_proxy,
        web_extra: String::new(),
        meta_dir: agent_dir.clone(),
        cert: cert_opt,
        key: key_opt,
        auto_cert: auto_cert_opt,
        agent_env: default_agent_env.clone(),
        read_only: false,
        agent_bind: if has_web && has_agent {
            Some("127.0.0.1".to_string())
        } else {
            None
        },
        agent_extra: String::new(),
        watchdog_env: PathBuf::from("/root/.warno-watchdog.env"),
        alert_only: 1,
        watchdog_log: None,
        watchdog_extra: String::new(),
    };

    println!("\n[3/4] 即将生成的 systemd 服务单元预览：");
    let preview_code = run_install_service(svc_args.clone());
    if preview_code != 0 {
        return preview_code;
    }

    if has_web {
        println!("[参考] 对应的公网入口配置片段（请按需手动应用，本工具绝不改动现有反代）：\n");
        println!(
            "{}",
            render_proxy_snippet(&exposure, &domain, &bind, args.web_port)
        );
    }

    if args.dry_run {
        println!("[4/4] 已处于 --dry-run 模式，未对磁盘做任何修改。");
        return 0;
    }

    if !args.non_interactive {
        let confirm = prompt_line(
            "[4/4] 确认写入以上 systemd 单元与缺失的初始文件？(y/N)",
            "N",
        );
        if !matches!(confirm.to_ascii_lowercase().as_str(), "y" | "yes") {
            println!("已取消写入，本机未做任何变更。");
            return 0;
        }
    }

    if has_agent {
        let env_template = format!(
            "WARNO_AGENT_TOKEN={}\nWARNO_AGENT_PORT=27960\n",
            generate_random_token_hex(24)
        );
        match write_if_absent(&default_agent_env, &env_template, true) {
            Ok(true) => println!(
                "已初始化 {}（已生成随机安全 Token，权限 0600）",
                default_agent_env.display()
            ),
            Ok(false) => println!("已保留现有 {}（绝不覆盖）", default_agent_env.display()),
            Err(e) => {
                eprintln!("写入 {} 失败: {e}", default_agent_env.display());
                return 1;
            }
        }
    }

    if has_web {
        let cfg_path = web_dir.join("config.json");
        let cfg_template = "{\n  \"servers\": []\n}\n";
        match write_if_absent(&cfg_path, cfg_template, true) {
            Ok(true) => println!("已初始化最小配置 {}", cfg_path.display()),
            Ok(false) => println!("已保留现有 {}（绝不覆盖）", cfg_path.display()),
            Err(e) => {
                eprintln!("写入 {} 失败: {e}", cfg_path.display());
                return 1;
            }
        }
    }

    let mut real_svc_args = svc_args;
    real_svc_args.dry_run = false;
    run_install_service(real_svc_args)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_service_renders_custom_paths_and_docker_deps() {
        let args = InstallServiceArgs {
            roles: "web,agent,watchdog".to_string(),
            bin_path: "/opt/custom/bin/warno".to_string(),
            user: Some("warno-svc".to_string()),
            config: PathBuf::from("/srv/my-warno/config.json"),
            db: PathBuf::from("/srv/my-warno/data/auth.db"),
            bind: "127.0.0.1".to_string(),
            port: 9876,
            images_dir: Some(PathBuf::from("/srv/my-warno/images")),
            secure_cookie: true,
            trust_proxy: "local".to_string(),
            meta_dir: PathBuf::from("/srv/agent-meta"),
            cert: Some(PathBuf::from("/srv/certs/c.pem")),
            key: Some(PathBuf::from("/srv/certs/k.pem")),
            agent_env: PathBuf::from("/srv/agent.env"),
            watchdog_env: PathBuf::from("/srv/wd.env"),
            alert_only: 0,
            watchdog_log: Some(PathBuf::from("/var/log/warno-wd.log")),
            ..InstallServiceArgs::default()
        };

        let (w_name, w_unit) = render_systemd_unit("web", &args).unwrap();
        assert_eq!(w_name, "warno-web.service");
        assert!(w_unit.contains("User=warno-svc"));
        assert!(w_unit.contains("--config /srv/my-warno/config.json"));
        assert!(w_unit.contains("--db /srv/my-warno/data/auth.db"));
        assert!(w_unit.contains("--port 9876"));
        assert!(w_unit.contains("--images-dir /srv/my-warno/images"));
        assert!(w_unit.contains("--secure-cookie"));
        assert!(!w_unit.contains("/etc/warno/config.json"));

        let (a_name, a_unit) = render_systemd_unit("agent", &args).unwrap();
        assert_eq!(a_name, "warno-agent.service");
        assert!(a_unit.contains("After=network-online.target docker.service"));
        assert!(a_unit.contains("EnvironmentFile=-/srv/agent.env"));
        assert!(a_unit.contains("--meta-dir /srv/agent-meta"));
        assert!(a_unit.contains("--cert /srv/certs/c.pem --key /srv/certs/k.pem"));

        let (wd_name, wd_unit) = render_systemd_unit("watchdog", &args).unwrap();
        assert_eq!(wd_name, "warno-watchdog.service");
        assert!(wd_unit.contains("After=network-online.target docker.service warno-agent.service"));
        assert!(wd_unit.contains("EnvironmentFile=-/srv/wd.env"));
        assert!(wd_unit.contains("--alert-only 0"));
        assert!(wd_unit.contains("StandardOutput=append:/var/log/warno-wd.log"));

        let local_agent_args = InstallServiceArgs {
            agent_bind: Some("127.0.0.1".to_string()),
            ..args
        };
        let (_, a_local_unit) = render_systemd_unit("agent", &local_agent_args).unwrap();
        assert!(a_local_unit.contains("--bind 127.0.0.1"));
    }

    #[test]
    fn install_service_backs_up_existing_unit_before_overwrite() {
        let dir = tempfile::tempdir().unwrap();
        let existing = dir.path().join("warno-agent.service");
        fs::write(&existing, "# old custom unit\n").unwrap();

        let args = InstallServiceArgs {
            roles: "agent".to_string(),
            output_dir: Some(dir.path().to_path_buf()),
            dry_run: false,
            ..InstallServiceArgs::default()
        };
        assert_eq!(run_install_service(args), 0);

        let new_content = fs::read_to_string(&existing).unwrap();
        assert!(new_content.contains("WARNO Node Agent"));

        let backups: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("warno-agent.service.bak-")
            })
            .collect();
        assert_eq!(backups.len(), 1);
        assert_eq!(
            fs::read_to_string(backups[0].path()).unwrap(),
            "# old custom unit\n"
        );
    }

    #[test]
    fn proxy_snippets_cover_nginx_caddy_cloudflare_and_autocert() {
        let nginx = render_proxy_snippet("existing-proxy", "warno.test", "127.0.0.1", 8765);
        assert!(nginx.contains("location /api/events"));
        assert!(nginx.contains("proxy_buffering off;"));
        assert!(nginx.contains("X-Forwarded-For"));

        let caddy = render_proxy_snippet("caddy", "warno.test", "127.0.0.1", 8765);
        assert!(caddy.contains("warno.test"));
        assert!(caddy.contains("flush_interval -1"));

        let cf = render_proxy_snippet("cloudflare", "warno.test", "127.0.0.1", 8765);
        assert!(cf.contains("http://127.0.0.1:8765"));

        let ip = render_proxy_snippet("ip-autocert", "", "0.0.0.0", 8765);
        assert!(ip.contains("--auto-cert"));
    }

    #[tokio::test]
    async fn setup_non_interactive_never_overwrites_existing_config_or_env() {
        let dir = tempfile::tempdir().unwrap();
        let web_dir = dir.path().join("web");
        let agent_dir = dir.path().join("agent");
        let cert_dir = dir.path().join("certs");
        let systemd_dir = dir.path().join("systemd");
        let env_file = dir.path().join("warno_agent.env");

        fs::create_dir_all(&web_dir).unwrap();
        fs::write(
            web_dir.join("config.json"),
            "{\"servers\":[{\"id\":\"keep\"}]}\n",
        )
        .unwrap();
        fs::write(&env_file, "WARNO_AGENT_TOKEN=keep-my-secret\n").unwrap();

        let code = run_setup(SetupArgs {
            dry_run: false,
            non_interactive: true,
            roles: Some("web,agent,watchdog".to_string()),
            exposure: Some("existing-proxy".to_string()),
            domain: Some("warno.example.com".to_string()),
            web_dir: Some(web_dir.clone()),
            agent_dir: Some(agent_dir),
            cert_dir: Some(cert_dir),
            agent_env: Some(env_file.clone()),
            systemd_dir: Some(systemd_dir.clone()),
            bin_path: "/usr/local/bin/warno".to_string(),
            web_port: 8765,
            user: None,
        })
        .await;
        assert_eq!(code, 0);

        // 已有配置文件和 Token 绝不被覆盖
        assert_eq!(
            fs::read_to_string(web_dir.join("config.json")).unwrap(),
            "{\"servers\":[{\"id\":\"keep\"}]}\n"
        );
        assert_eq!(
            fs::read_to_string(&env_file).unwrap(),
            "WARNO_AGENT_TOKEN=keep-my-secret\n"
        );
        // 3 个独立 systemd 单元均已生成，且单机模式默认绑定本机 127.0.0.1
        assert!(systemd_dir.join("warno-web.service").is_file());
        assert!(systemd_dir.join("warno-agent.service").is_file());
        assert!(systemd_dir.join("warno-watchdog.service").is_file());
        let agent_unit = fs::read_to_string(systemd_dir.join("warno-agent.service")).unwrap();
        assert!(agent_unit.contains("--bind 127.0.0.1"));
        let wd_unit = fs::read_to_string(systemd_dir.join("warno-watchdog.service")).unwrap();
        assert!(wd_unit.contains("warno-agent.service"));
    }
}
