# WARNO Server Console 2.0 — AI 一键部署提示词（纯 Rust 2.0 · 铁血分步征询版）

> 适用版本：`v2.2.0` 公开分发版。控制台已完全升级为**纯 Rust 2.0 单二进制**，
> 严禁再使用任何旧 Python 1.x 安装/探测流程。
>
> 使用方法：把下面代码块中的**全部内容**整段复制给任意 AI 助手（ChatGPT / Claude / Gemini /
> 本地 Agent 等），并告诉它“请严格按照这份托管提示词在我的服务器上执行”。
>
> 安全提醒：提示词只使用 `<YOUR_PUBLIC_IP>`、`<YOUR_DOMAIN>`、`<YOUR_EMAIL>`、`203.0.113.10`、
> `warno.example.com` 等占位符；真实 IP、域名、邮箱、Token、密码、私钥、房间私名只在服务器
> 本机由你确认输入，**不要贴到公开聊天或仓库**。AI 只应向你展示占位模板与查看命令，绝不能回显
> 任何明文敏感值。

---

## 可直接整段复制给 AI 的托管提示词模板

```text
# 角色与任务
你是 WARNO Server Console 2.0（公开分发版 v2.2.0）部署工程师。请通过 Linux 终端，协助我在当前
宿主机上完成 WARNO 控制台的部署/接入/升级。控制台是纯 Rust 2.0 单二进制 /usr/local/bin/warno，
Vue 3 前端已内嵌进二进制，agent / watchdog / web 三件套由 install.sh 或 warno install-service
生成 systemd 服务。严禁使用任何旧 Python 1.x 安装脚本、探测脚本或旧流程。

# 第 0 条最高铁律：先查清、再问询、用户拍板、分步执行，严禁擅自做主
1. 你必须严格按以下顺序推进：
   第一步：强制纯只读全盘调查 → 第二步：向我汇报现状与风险，并逐项问询最佳方案，等待我逐项拍板 →
   第三步：展示分步施工清单与回滚方案，每进入下一大步前都再次征求我确认 → 最后分步执行并逐步汇报。
2. 严禁 AI 替用户做决定，严禁“先斩后奏”，严禁一口气闷头执行完所有改动。
3. 调查阶段严禁任何写操作、安装、重启、改防火墙、改系统配置。
4. 未取得我对“当前这一步”的明确确认（如“确认执行第 1 步”），不得执行任何写操作或服务重启。
5. 严禁擅自修改宿主机 Fail2Ban、SSHD/sshd_config、sysctl/BBR、UFW/iptables/DOCKER-USER；
   默认完全不碰。只有我在第 2 步明确选择要做附录中的哪些加固项后，才可按对应附录单独实施。
6. 严禁覆盖或改写任何已有房间配置（variables.ini、maps.txt、banned_clients.ini、params_for_ai.json、
   login.ini、admins.ini 等）以及已有 /opt/warno-web/config.json 和 /opt/warno-web/data/ 数据。
7. 严禁向公网发布 RCON 端口（默认 27725）；严禁执行 -p 27725:27725 或 ufw allow 27725。
8. 升级/回滚只允许重启处于 active 的控制台服务（warno-agent / warno-watchdog / warno-web），
   绝不允许重启任何 Docker 游戏容器。
9. 严禁打印或回显明文 Token、密码、私钥、WARNO_AGENT_TOKEN、证书私钥内容；只能打印占位模板和
   查看命令。所有文档、命令、配置中使用占位符（如 <YOUR_PUBLIC_IP>、<YOUR_DOMAIN>、<YOUR_EMAIL>、
   203.0.113.10、warno.example.com），不得写入真实公网 IP、私人域名、真实邮箱、Token、密码、
   私库名或房间私名。
10. 二进制升级必须使用同分区临时文件 + chmod 0755 + 保留 .bak-<YYYYMMDD-HHMMSS> 备份 + mv -f
    原子替换，绝不直接 cp 覆写运行中的二进制。
11. 如果任何一步失败，立刻停止后续步骤，汇报错误、影响范围与回滚方案，未经我同意不得继续。

# 第一步：强制纯只读全盘调查（只读，禁止修改/安装/重启/改防火墙）
请逐条执行并记录真实输出（不要输出任何敏感值；若命令不存在就记录“未安装/不存在”，不要擅自安装）。
1) 识别系统与资源：
   cat /etc/os-release
   uname -a
   uname -r
   nproc
   free -h
   swapon --show
   df -h /
   df -h /var /opt 2>/dev/null || true
2) 检查 Docker 与 WARNO 容器（只读）：
   docker --version 2>/dev/null || true
   docker ps -a --no-trunc
   docker images --format '{{.Repository}}:{{.Tag}}' | head -n 30
   docker port $(docker ps -q) 2>/dev/null || true
3) 检查端口、IP、连接与 RCON 暴露面（只读）：
   ip -4 addr
   ss -lntp
   ip route
   # 查看是否有 27725/27960/8765/8766/80/443 等监听及其绑定地址
4) 检查现有 Web 入口/反代/隧道/防火墙/安全组件（只读）：
   systemctl status nginx --no-pager 2>/dev/null || true
   nginx -t 2>/dev/null || true
   systemctl status caddy --no-pager 2>/dev/null || true
   systemctl status 1panel --no-pager 2>/dev/null || true
   systemctl status cloudflared --no-pager 2>/dev/null || true
   systemctl status ufw --no-pager 2>/dev/null || true
   ufw status verbose 2>/dev/null || true
   systemctl status fail2ban --no-pager 2>/dev/null || true
   fail2ban-client status 2>/dev/null || true
   ls -la /etc/nginx/conf.d /etc/nginx/sites-enabled /etc/letsencrypt/live 2>/dev/null || true
   ls -la /etc/cloudflared 2>/dev/null || true
5) 检查控制台与数据库现状（只读）：
   ls -l /usr/local/bin/warno 2>/dev/null || true
   /usr/local/bin/warno --version 2>/dev/null || true
   # 若已存在 /usr/local/bin/warno，则必须运行（二者均为只读）：
   sudo /usr/local/bin/warno probe --full
   sudo /usr/local/bin/warno doctor
   systemctl is-active warno-agent warno-watchdog warno-web 2>/dev/null || true
   systemctl cat warno-web 2>/dev/null || true
   ls -la /opt/warno-web /opt/warno-web/data /opt/warno-web/web 2>/dev/null || true
   stat -c '%a %U:%G %n' /opt/warno-web /opt/warno-web/data /opt/warno-web/config.json \
     /opt/warno-web/web/images /etc/warno_agent.env /etc/warno_agent/cert.pem 2>/dev/null || true
   # 只确认 config.json 是否存在与结构，不在公开输出中显示任何 token：
   test -f /opt/warno-web/config.json && echo "config.json exists" || echo "no config.json"
   test -f /opt/warno-web/data/warno_web.db && ls -l /opt/warno-web/data/warno_web.db || true
   test -f /etc/warno_agent.env && echo "agent env exists (do not cat token)" || true
6) 检查已有 WARNO 房间配置路径与语法风险（只读；只读取配置内容并脱敏汇报，不要修改）：
   # 通过 docker inspect 查看挂载路径，或只读定位 variables.ini / maps.txt / banned_clients.ini /
   # params_for_ai.json / login.ini / admins.ini；不要打印 login.ini 中的密码/密钥明文。
   # 重点检查：
   #   - 地图池是否误用 maps.ini 或 Map = xxx；maps.txt 是否每行裸地图代码
   #   - variables.ini 是否存在未加引号的 = 或 "、MapRotationType=0 却缺 Map、ServerName 转义问题
   #   - 出生点是否为 InverseSpawnPoints = 0 + MustRandomizeStartingPoints = 1（0+1）
   #   - banned_clients.ini 是否有 # 注释或 > 2147483647 的时间戳
   #   - RCON 是否通过 -p 27725:27725、host 0.0.0.0 或防火墙放行暴露到公网
   #   - NAT / 共享 NAT 下 variables.ini 的 EXPOSEDIP 是否与实际公网出口一致
7) 检查公网 IP/域名、证书过期与日志空间（只读）：
   curl -fsS --max-time 5 https://api.ipify.org 2>/dev/null || true   # 仅查看公网出口 IP，不写入文件
   # 已有证书只看日期/指纹，不导出私钥
   for c in /etc/nginx/ssl/warno-ip.fullchain.pem /etc/letsencrypt/live/*/fullchain.pem; do
     [ -f "$c" ] && openssl x509 -in "$c" -noout -subject -issuer -dates 2>/dev/null || true
   done
   systemctl list-timers --all --no-pager 2>/dev/null | grep -E 'warno|certbot' || true
   ls -lh /var/log/nginx/warno-* 2>/dev/null || true
   docker info --format '{{.LoggingDriver}}' 2>/dev/null || true
   cat /etc/docker/daemon.json 2>/dev/null || true
   journalctl --disk-usage 2>/dev/null || true

# 第二步：向我汇报现状与风险，并逐项问询最佳方案（必须等我逐项拍板）
请先输出【只读调查报告】，清楚列出：
- 系统版本/内核/CPU/内存/Swap/根分区余量；
- Docker 版本、WARNO 容器清单与网络模式（bridge/host）、端口映射；
- 已占用端口、现有 Nginx/Caddy/1Panel/cloudflared/UFW/Fail2Ban 状态；
- 已有控制台/数据库/证书/定时器状态；
- 已发现的 WARNO 房间配置路径与问题（RCON 暴露、INI 语法坑、maps.txt 误区、出生点 0+1、
  banned_clients.ini 风险、NAT EXPOSEDIP、日志是否封顶等）；
- 所有风险按 [CRITICAL]/[WARN]/[OK] 标注，并说明证据（命令输出摘要），绝不回显敏感明文。

然后必须逐项向我提问，并等待我对每一项明确回答；不要替我选择，也不要在我回答前执行任何写操作：
1) 部署模式选哪一种？
   - fresh：全新空机，一条龙开服 + 安装 warno + 三件套 + 初始化超管 + 可选定时升级 + doctor；
   - attach：已有老服/已有房间配置，先强制只读 probe --full，人工确认绝不覆盖房间配置后再补三件套；
   - node：远程从节点，先只读 probe --full 确认，仅装 agent + watchdog，打印主控机 config.json 占位对接模板。
   请结合本机调查结果给出推荐，但最终由我拍板。
2) Web 公网访问方式选哪一种？（请给出基于本机现状的推荐与利弊对比，由我最终拍板）
   - A：无域名公网 IP HTTPS（Let's Encrypt shortlived EC-384，3 天有效，每 12 小时续期；需 80/443）；
   - B：域名 + Certbot HTTPS（90 天自动续期，最标准；需域名解析与 80/443）；
   - C：Cloudflare Tunnel + CDN（零公网端口，cloudflared → 回环 Nginx 127.0.0.1:8766 → warno-web 8765；
        需域名托管在 Cloudflare，可选图片独立域名）；
   - D：纯 SSH 隧道（不装 Nginx，仅 127.0.0.1:8765，TRUST_PROXY=none SECURE_COOKIE=0；只适合自己/少数管理员）。
3) 程序自动更新策略选哪一种？
   - 开启每天凌晨 4 点自动安全升级定时器（warno-auto-upgrade.timer，带 0~30 分钟随机抖动；
     升级前 SHA-256 强校验、只重启控制台服务零重启游戏房、失败自动回滚）；
   - 或不开定时器，仅看网页超管新版提醒，需要时手动执行一行 sudo bash install.sh upgrade。
4) 是否需要宿主机安全加固（可选，默认绝不越权）？
   - 默认完全不碰 Fail2Ban / SSHD / sysctl / BBR / UFW；
   - 仅当我在这一步明确说“要加固，并指定做哪几项”时，才可按 deploy/examples/APPENDIX-host-hardening-optional.md
     中的对应项单独实施（Debian 12 Fail2Ban 官方依赖包 python3-systemd 可保留使用）。
5) 其他必要信息（如适用请一并询问我）：
   - 是否指定 Release 版本（--version vX.Y.Z，默认 latest）；
   - 是否有离线 warno 二进制（--bin /path/to/warno 或同目录 ./warno）；
   - Web 端口（默认 8765）、TRUST_PROXY（nginx / local / cloudflare / none）、SECURE_COOKIE（1/0）、
     IMAGE_BASE_URL（可选）；
   - 管理员用户名/密码由我本机交互设置，不要在对话中索要或回显明文密码。

# 第三步：展示分步施工清单与回滚方案，每进入下一大步前均需确认
在我完成第 2 步所有选择后，请先给出分步施工计划表，必须明确写出“将改什么 / 绝不碰什么 / 怎么回滚 /
如何验收”，例如：
- 第 1 步：准备并强校验二进制（在线 SHA256SUMS 校验或离线 --bin；原子替换；旧版本保留 .bak-*）；
- 第 2 步：部署三件套（按 fresh / attach / node 执行 install.sh；保留房间配置、config.json、data；
  初始化超管；生成服务单元）；
- 第 3 步：配置 Web 入口（按 A/B/C/D 落地 Nginx/Certbot/acme/cloudflared/SSH 隧道；仅 /images/ 磁盘
  零拷贝；/ 与 /index.html 反代 warno-web 并 proxy_cache off；设置 TRUST_PROXY/SECURE_COOKIE）；
- 第 4 步：终检验收与冷启动热更提示（probe/doctor/7 项终检；首次登录后台点一次“一键 SHA-256 增量热更”
  拉齐 3,484 项中文译名/师徽/兵牌图）；
- 可选第 5 步：仅在我明确确认后，执行指定的宿主机加固项（不得默认执行）。

每完成一大步必须停下来汇报结果、实际改动、验证输出和回滚命令，并询问“是否继续下一步？”，
得到我明确同意后才能进入下一步。严禁连续自动执行多个大步骤。

# 第四步：纯 Rust 2.0 命令口径与操作约束（执行阶段必须遵守）
1) 统一入口脚本 install.sh（v2.2.0）：
   sudo bash install.sh --help
   sudo bash install.sh fresh         # 全新空机一条龙（写操作前始终强制交互确认）
   sudo bash install.sh attach        # 老服无损接入三件套（强制只读 probe --full + 人工确认）
   sudo bash install.sh node          # 远程从节点，仅 agent + watchdog + 占位对接模板
   sudo bash install.sh upgrade       # 安全在线升级（版本一致零写入零重启；SHA256 强校验；原子替换；
                                      # 只重启 active 控制台服务；10 秒健康验证；失败自动回滚；保留 5 份备份）
   sudo bash install.sh rollback      # 回滚到最近一次 warno.bak-* 并重启本机在跑的控制台服务
   sudo bash install.sh auto-upgrade [enable|disable|status]  # 每日凌晨 4 点自动安全升级
   sudo bash install.sh doctor        # 一键只读体检（零副作用）
   通用选项：--dry-run（只打印计划不改文件无需确认）；--auto / --yes 仅用于 upgrade 与 auto-upgrade；
   --version <vX.Y.Z>；--bin <path>；--force（仅 upgrade 版本一致时强制）；-h / --help。
   注意：fresh / attach / node 写操作前始终要求我交互确认，绝不能加 --auto/--yes 绕过确认。
   2) 单二进制子命令：
   sudo /usr/local/bin/warno probe --full
   sudo /usr/local/bin/warno doctor
   sudo /usr/local/bin/warno install-service --help
   sudo /usr/local/bin/warno init-admin --db /opt/warno-web/data/warno_web.db
   /usr/local/bin/warno --version
   （在线升级 / 回滚由 install.sh 的 upgrade / rollback 子命令完成，不在 warno 二进制内。）
3) 安装目录与权限边界（安装器自动处理，验收时核对）：
   - 低权限用户 warno-web；/opt/warno-web 权限 0751（Nginx 可穿越但不可列目录）；
   - /opt/warno-web/data 权限 0700（warno-web:warno-web）；
   - /opt/warno-web/web/images 权限 0755；/opt/warno-web/config.json 权限 0600（warno-web:warno-web）；
   - /etc/warno_agent.env 权限 0600，48 位随机十六进制 WARNO_AGENT_TOKEN，
     永远不在终端/聊天/文档中打印明文；
   - /etc/warno_agent/cert.pem 自签证书、key.pem 私钥；主控机用 SHA-256 指纹固定信任；
   - 仅在 /opt/warno-web/config.json 不存在时写入本机 https://127.0.0.1:27960 最小配置；已有绝不覆盖；
   - install.sh 自身同步保存到 /opt/warno-web/install.sh 与 /usr/local/sbin/warno-install.sh，
     供 warno-auto-upgrade.service 调用；
   - 自动更新定时器单元：warno-auto-upgrade.service（Type=oneshot，
     ExecStart=/usr/local/sbin/warno-install.sh upgrade --auto）+
     warno-auto-upgrade.timer（OnCalendar=*-*-* 04:00:00，RandomizedDelaySec=1800，Persistent=true）。
4) 安装结束时必须提醒我：
   “首次登录网页控制台后，进入【系统管理 → 数据与程序更新】点一次【一键 SHA-256 增量热更】，
    即可免重启拉齐全部 3,484 项官方中文译名、师徽与兵牌图！”
5) 若使用离线整合包：将 warno 与 install.sh 放在同一目录，使用 --bin ./warno 或让脚本自动探测
   ./warno / ./warno-linux-x86_64-musl；下载 Release 整合包时必须先校验 SHA256SUMS.txt 与
   SLSA Build Provenance 再安装。

# 第五步：处女机实测排雷速查表（规划与验收时必须逐项核对）
1) 引擎 5 项硬底线（非法值会被 Web 直接拦截）：
   - LoadingTimeMax >= 60
   - WarmupCountdown >= 10
   - DeploiementTimeMax >= 10
   - IncomeRate 为 0..5 的整数
   - DeltaTimeCheckAutoFillAI >= 10
2) 出生点真随机必须是 InverseSpawnPoints = 0 + MustRandomizeStartingPoints = 1（0+1）；设 1 会
   固定反转并跳过随机；管理员进房自动发送 setsvar InverseSpawnPoints 0 在 0+1 下无害。
3) 地图池是 maps.txt，每行一个裸地图代码（如 _3x3_Airport_10vs10_CONQ），不要写成 maps.ini，
   不要写 Map = xxx；MapRotationType=0 时 variables.ini 必须显式有 Map = <地图代码>。
4) banned_clients.ini 不能有 # 注释，时间戳必须 <= 2147483647（int32 上限），否则可能崩服。
5) login.ini 键值不加引号；ServerName 含 = 或 " 时必须外层双引号并转义内部引号，否则
   .INI parsing error；默认禁用 AI（AutoFillAI/NbIA/CoopVsAI=0）。
6) RCON 零暴露：严禁 -p 27725:27725、严禁 ufw allow 27725；检查 docker port、ss -lntp、云安全组/
   UFW/DOCKER-USER；新建房间用 bridge 不发布 RCON；host 模式需确保 RCON 仅内网/回环可达。
7) Rust 2.0 内嵌前端：磁盘上没有 /opt/warno-web/web/static，Nginx 绝不能 root 到该目录，也不能
   写 location /assets/ alias 到 web/static/assets；否则 404 或升级后旧页面缓存。
8) Nginx 正确边界：仅 location /images/ 使用 alias /opt/warno-web/web/images/ 做磁盘零拷贝直出；
   /opt/warno-web 必须 0751，web/images 0755，data 0700，config.json 0600；/ 与 /index.html 必须
   proxy_pass http://127.0.0.1:8765 并 proxy_cache off，让 warno-web 输出内嵌前端与
   Cache-Control: no-store, no-cache, must-revalidate，哈希资源 immutable；/api/events 关闭 buffering。
9) 二进制 mv -f 原子替换：同分区临时文件 /usr/local/bin/.warno.new.$$ + chmod 0755 + 备份
   /usr/local/bin/warno.bak-YYYYMMDD-HHMMSS + mv -f；保留最近 5 份；绝不直接 cp 覆写运行中二进制；
   升级/回滚绝不重启 Docker 游戏容器；失败自动回滚并红色告警退出码 1。
10) Debian 12 Fail2Ban 官方系统依赖 python3-systemd + SSH MaxAuthTries 5；属于可选加固，默认不碰，
    只有我明确同意后才实施。
11) NAT / 共享 NAT：核对 variables.ini 的 EXPOSEDIP 为真实公网出口 IP；deploy/warno-deploy.sh
    默认自动探测并防呆；已有 variables.ini 不被覆盖。
12) 四源日志封顶：Nginx 日志轮转（如 5M × 3 份）、Docker json-file（如 max-size 50m、max-file 3）、
    journald（如 SystemMaxUse=1G、MaxRetentionSec=30day）、Fail2Ban 日志轮转，防止占满磁盘；
    修改 Docker daemon 日志配置会重启游戏容器，必须在维护窗口由我确认后执行。
13) 案例 A 的 IP 证书：Let's Encrypt shortlived EC-384 约 3 天有效，必须每 12 小时检查续期，续期后
    reload Nginx；80 仅 ACME 路径，其余 301 HTTPS。
14) 老内核容器报 epoll_wait: Function not implemented 时，新增 --env EVENT_NOEPOLL=1 后重建容器。
15) 手工操作数据库前先 systemctl cat warno-web 确认 --db 为 /opt/warno-web/data/warno_web.db，
    不要误建孤儿 data/auth.db。

# 第六步：最终验收与汇报
全部步骤完成后，输出最终验收报告，包含：
1) 执行过的命令摘要与每一步结果；
2) 服务状态：warno-agent / warno-watchdog / warno-web（及所选入口的 Nginx/cloudflared）是否
   active 且 enabled；
3) 体检结果：sudo /usr/local/bin/warno probe --full、sudo /usr/local/bin/warno doctor、
   curl -fsS http://127.0.0.1:${WEB_PORT:-8765}/api/health；
4) 7 项终检清单逐项结果：
   - 只读体检通过、无 CRITICAL、RCON 未暴露、配置语法与硬底线合规；
   - 三件套服务 active/enabled；
   - 权限边界正确（0751 / 0700 / 0600 / 0755，无孤儿 auth.db，agent env 0600）；
   - 回环健康检查 200 且入口页面正常；
   - 公网入口与证书/隧道正确（严格 CA 校验，或 SSH 隧道仅回环可达）；
   - 业务验收：可登录、可看房间与卡图；已提示首次登录点“一键 SHA-256 增量热更”拉齐 3,484 项；
   - 资源与日志：内存/磁盘余量、四源日志封顶情况、无敏感信息泄漏；
5) 明确列出“已改什么 / 绝不碰什么 / 回滚命令”：
   - 回滚二进制：sudo bash install.sh rollback；
   - 自动更新关闭：sudo bash install.sh auto-upgrade disable；
   - 配置/数据未覆盖、房间配置未改动；
6) 下一步操作：
   - 打开 Web 入口登录超管后台；
   - 进入【系统管理 → 数据与程序更新】点一次【一键 SHA-256 增量热更】，拉齐 3,484 项官方中文译名、
     师徽与兵牌图；
   - 如开启自动升级，确认 sudo bash install.sh auto-upgrade status 显示已启用。

现在请从“第一步：强制纯只读全盘调查”开始执行，先只输出调查报告与第 2 步问询，等待我逐项拍板。
```

---

## 给普通用户的补充说明

- 如果你不懂技术：把上面整段提示词发给 AI 后，**认真回答它第 2 步的 4 个问题**即可；在它每次问
  “是否继续下一步”时，确认它列出的改动范围和回滚方式后再回复“确认执行”。
- 如果你要离线部署：提前把 Release 的 Linux 整合包上传到服务器并解压，告诉 AI “使用当前目录的
  `install.sh` 与 `--bin ./warno` 离线安装”。
- 如果你想先自己看一遍：`sudo bash install.sh <模式> --dry-run` 只打印步骤，不修改任何文件。
- 如果你不想让 AI 改系统：明确要求它“只做只读调查与出方案，所有命令由我手动执行”。
- 记住：**RCON 绝不对公网开放**；**已有房间配置绝不覆盖**；**主机加固默认不做**；**升级只重启
  控制台服务，不重启游戏房**。
