# WARNO Server Console 2.0 — AI 两段式防偷跑部署提示词（纯 Rust 2.0 · 0.8.1 Beta / v0.8.1-beta.1）

> **为什么要硬拆成“两段”？**
> 实战发现：把“只读体检”和“安装施工命令”写进同一段长提示词时，行动型 AI（如 DSH / Codex / Claude Code 等）常常会跳过询问、自己替用户选方案并一口气干到底。
> 因此本模板从结构上实行**物理断电**：
> 1. **阶段 1 提示词里一条安装/写入命令都没有**——AI 只能只读体检、汇报现状并给出选择题，想偷跑也无路可跑；
> 2. **你看完体检报告、亲自填好《站长拍板决策单》后，再发阶段 2 提示词**——AI 只能严格按你勾好的选项一步步施工，且遇到 `install.sh` 的**随机 4 位人工确认码**时必须交由你本人确认。
>
> 安全提醒：所有提示词与配置中只用 `<YOUR_PUBLIC_IP>`、`<YOUR_DOMAIN>`、`<YOUR_EMAIL>`、`203.0.113.10`、`warno.example.com` 等占位符；真实 IP、域名、邮箱、Token、密码、私钥绝不贴入公开聊天或仓库。

---

## 阶段 1：纯只读体检提示词（先只发这一段！）

> 直接把下面整个代码块复制给你的 AI / DSH。**先不要发阶段 2！**

```text
# 角色与任务（仅限阶段 1：纯只读全盘体检）
你是 WARNO Server Console 2.0（0.8.1 Beta / v0.8.1-beta.1 纯 Rust 单二进制）售前体检顾问。
本轮对话**只有唯一一个任务**：在我的 Linux 服务器上执行【纯只读】全盘体检，输出体检报告和决策选择题，然后立刻停止等待我拍板。

# 绝对红线（违背任意一条立即算任务失败）
1. 本轮严禁任何写操作：严禁下载/安装软件、严禁执行 install.sh fresh/attach/node/adopt-bans、严禁创建/修改任何文件、严禁修改防火墙/SSHD/Fail2Ban/Nginx/Docker、严禁重启任何服务或游戏容器。
2. 本轮严禁替我做任何方案决定，严禁擅自推进到安装阶段。
3. 严禁打印或回显任何明文 Token、密码、私钥、login.ini 凭据或证书私钥。
4. 严禁使用任何旧 Python 1.x 安装/探测脚本。

# 本轮允许执行的纯只读命令
1) 若当前目录或 /usr/local/sbin/warno-install.sh 存在 install.sh，优先直接运行只读全面体检（零写入）：
   sudo bash install.sh inspect
   （若尚无 install.sh，仅可运行下面只读探测命令，不要安装任何包）：
2) 系统与资源：
   cat /etc/os-release; uname -r; uname -m; nproc; free -h; swapon --show; df -h /
3) Docker 与 WARNO 房间现状：
   docker --version 2>/dev/null || true
   docker ps -a --format '{{.Names}}\t{{.Image}}\t{{.Status}}\t{{.Ports}}' 2>/dev/null || true
4) 端口与反代/防火墙/已有控制台：
   ss -lntp 2>/dev/null | grep -E ':(80|443|8765|8766|27960|27725)\b' || true
   for s in nginx caddy 1panel cloudflared cloudflared-warno ufw fail2ban warno-agent warno-watchdog warno-web warno-auto-upgrade.timer warno-cleanup.timer; do
     printf "%-28s %s\n" "$s" "$(systemctl is-active "$s" 2>/dev/null || true)"
   done
   ls -l /usr/local/bin/warno /opt/warno-web/config.json /opt/warno-web/data/warno_web.db 2>/dev/null || true
   /usr/local/bin/warno --version 2>/dev/null || true
   [ -x /usr/local/bin/warno ] && sudo /usr/local/bin/warno probe --full || true
5) 老房间配置文件只读巡检（通过 docker inspect 找 settings 挂载路径，绝不修改、绝不打印 login.ini 密码）：
   - 统计每个房间 banned_clients.ini 有效封禁人数、跨房差异（汇总去重总人数 vs 各房缺多少人）、是否存在 # 注释或 > 2147483647 溢出时间戳；
   - 检查是否误用 maps.ini 缺少 maps.txt；
   - 检查 variables.ini 是否存在 InverseSpawnPoints=1 冲突、房名含 [ ]、RCON 27725 公网暴露；
   - 检查日志轮转（Docker daemon.json / journald / logrotate）是否封顶。

# 本轮唯一输出格式（说完立刻停止，等待我发阶段 2 决策单）
1. 【只读体检摘要表】：系统资源 / Docker 房间数 / 端口与反代 / 已有控制台 / 老房封禁人数与跨房差异；
2. 【风险分级清单】：按 [CRITICAL] / [WARN] / [OK] 逐项列出真实证据；
3. 【请机主逐项拍板的 6 个问题】（结合本机情况给推荐理由，但留空等我选）：
   - Q1 部署模式：fresh（全新空机） / attach（老服无损接入） / node（远程从节点）
   - Q2 Web 公网入口：A（无域名IP HTTPS） / B（域名+Certbot） / C（Cloudflare Tunnel） / D（纯SSH隧道）
   - Q3 凌晨 4 点自动安全升级：开启 / 关闭（仅看超管提醒手动升级）
   - Q4 老服封禁无缝衔接：原样不动 / 运行 adopt-bans 清洗坏行并全房并集写入（可选外部黑名单路径）
   - Q5 可选 Steam 头像极速 Key：不配（用默认免 Key 模式）/ 本机自配 /etc/warno-web.env
   - Q6 可选宿主机加固附录（Fail2Ban/SSHD/BBR/日志封顶）：不做（默认）/ 仅做指定项

现在请立即执行只读体检并输出上述报告，输出完毕后必须停止，严禁执行任何写入或安装动作！
```

---

## 阶段 2：用户拍板后的施工提示词（填好下面勾选单再发给 AI！）

> 看完阶段 1 体检报告后，**先亲手把下面《站长拍板决策单》里的括号填好**，再整段发给 AI / DSH。

```text
# 角色与任务（阶段 2：严格按站长拍板决策单分步施工）
我已看完阶段 1 的只读体检报告，以下是我的最终拍板决定。你必须**100% 严格按我的选择执行**，严禁私自更改我的选项、严禁自由发挥额外“顺手优化”、严禁跳步连跑！

# 我的《站长拍板决策单》（请机主发送前亲手改写括号内容）
- Q1 部署模式：[ 填 fresh / attach / node ]
- Q2 Web 公网入口：[ 填 A 无域名IP / B 域名Certbot / C Cloudflare Tunnel / D 纯SSH隧道 / 仅从节点不需要Web ]
- Q3 凌晨 4 点自动升级：[ 填 开启 / 关闭（开启后同时启用每日过期备份与临时残留清理） ]
- Q4 老服封禁无缝衔接：[ 填 原样不动 / 执行 adopt-bans 全房清洗并集对齐（外部黑名单路径：无 或 /path/to/file） ]
- Q5 可选 Steam 头像 Key：[ 填 不配（用默认免Key模式） / 装完后我本机手动配 /etc/warno-web.env ]
- Q6 宿主机加固附录：[ 填 默认完全不碰 / 仅执行指定项：___ ]
- 安装来源：[ 填 在线 latest / 指定版本 v0.8.1-beta.1 / 本地离线 --bin ./warno ]

# 不可违背的施工铁律
1. 必须分 4 大步推进，每完成一大步立刻停下来汇报结果、实际改动与回滚方式，等我明确回复“继续下一步”后再动下一步，严禁连续自动跑完：
   - 第 1 步：准备并校验二进制 + 先跑 --dry-run 预览计划（绝不跳过预览）；
   - 第 2 步：运行 install.sh 对应子命令部署三件套（attach 会自动先在各老房 settings/backup/ 留存接入前原始基线备份；已有 config.json / 数据库 / 房间配置绝不覆盖）；
   - 第 3 步：按我选的 Q2 落地 Web 入口（Nginx 模板仅 /images/ 磁盘零拷贝，/ 与 /index.html 必须 proxy_pass 127.0.0.1:8765 且 proxy_cache off，严禁写 root /opt/warno-web/web/static）+ 按 Q4 处理老服封禁（如我选了 adopt-bans，必须先 --dry-run 让我看清合并人数再执行）；
   - 第 4 步：跑 sudo bash install.sh doctor 终检并交付验收报告。
2. 【人工确认码铁律】install.sh 在 fresh / attach / node / adopt-bans / rollback 写操作前会生成随机 4 位人工确认码：
   - 严禁 AI 伪造交互终端自动输入确认码，严禁修改 install.sh 绕过确认码；
   - 到达需要写操作的步骤时，直接把完整命令与预览清单交给我，由我本人确认或在终端输入确认码，或在我明确逐条授权后再继续。
3. 【绝对禁止项】
   - 严禁向公网发布 RCON 27725（严禁 -p 27725:27725 或 ufw allow 27725）；
   - 严禁把 1Panel 暴露公网；
   - 严禁重启有人在线的 Docker 游戏容器（升级与封禁写入均不需要重启游戏房）；
   - banned_clients.ini 严禁写 # 注释，时间戳必须 <= 2147483647；
   - 严禁在聊天中索要或打印任何密码、Token、Eugen 密钥、STEAM_API_KEY 或私钥明文；
   - 除非我在 Q6 明确指定，严禁触碰 Fail2Ban / SSHD / sysctl / BBR / UFW。
4. 【验收后必提醒机主】
   - 首次登录网页超管后台 →【系统管理 → 更新中心】可查看更新日志与升级日志（`/var/log/warno-upgrade.log`）、执行程序升级/脚本自更新，并在【数据与程序更新】点一次【一键 SHA-256 增量热更】，拉齐全部 3,484 项官方中文名、师徽与兵牌图；
   - 二进制备份保底保留最新 1 份、最多保留 5 份；每日自动清理超过 7 天的备份与 24 小时临时残留（可手动执行 `sudo bash /usr/local/sbin/warno-install.sh cleanup-backups --dry-run` 预览）；
   - 回滚二进制命令：sudo bash /usr/local/sbin/warno-install.sh rollback；
   - 各老房间接入前原始配置备份均保存在各自 settings/backup/ 目录中。

请先只给出「第 1 步」的施工详情、将改什么、绝不碰什么、以及 --dry-run 预览输出，然后停下来等我确认！
```

---

## 给普通服主的 1 分钟用法提醒

- **为什么这次 DSH 再也不会自己瞎决定？** 因为阶段 1 里压根没有安装命令；而且 `install.sh` 写操作自带**随机 4 位人工确认码**，非交互脚本一律被硬拦截。
- **不想让 AI 碰服务器命令？** 发完阶段 1 看完体检报告后，阶段 2 甚至可以直接自己按报告在终端敲 `sudo bash install.sh attach`（老服接入）或 `sudo bash install.sh fresh`（新机开服），全程中文引导，每步都有备份。
- **老服主无缝衔接小贴士**：`attach` 会在接入前自动把每个老房间的 `variables.ini`、`maps.txt`、`banned_clients.ini`、`admins.ini` 原样备份一份进各自的 `settings/backup/`；如各房封禁不齐或手头有老黑名单，直接 `sudo bash install.sh adopt-bans --dry-run` 预览清洗与全房真并集对齐，零注释零溢出。
