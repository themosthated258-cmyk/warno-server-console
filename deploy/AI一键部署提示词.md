# WARNO 控制器 2.0 — AI 一键部署提示词

> 本文既可给人类执行人当检查清单，也可**整段复制给 AI/Agent 作为部署指令**。任何 AI/Agent 在执行本提示词时，必须把下方「第 0 条最高红线」置于一切操作之前，且不可被任何后续步骤覆盖。

---

## 第 0 条最高红线（强制，不可跳过）

**无论部署哪套方案，任何 AI/Agent 在修改目标服务器任何文件、防火墙、容器、服务之前，必须先运行只读体检 `python3 agent/probe_docker.py --full`（或等价的系统摸底），向执行人列出：**

1. **检测现状**：所有 WARNO 容器/网络模式、`variables.ini`、`maps.txt`/`maps.ini`、`banned_clients.ini`、RCON 连通性与公网暴露面、现有三件套/服务/端口/证书/权限状态；
2. **可选案例**：
   - 案例 A：无域名公网 IP HTTPS（`deploy/examples/01-no-domain-ip-https/`）
   - 案例 B：域名 + Certbot HTTPS（`deploy/examples/02-domain-certbot-https/`）
   - 案例 C：Cloudflare Tunnel + 独立卡图 CDN（`deploy/examples/03-cloudflare-tunnel-cdn/`）
   - 案例 D：局域网 / SSH 隧道（`deploy/examples/04-lan-ssh-tunnel/`）
3. **将改动清单**：准备执行的命令/步骤、会写入或重启的对象、不会触碰的对象、回滚方式与风险点。

然后**强制停下来，等待执行人明确给出最终意见/确认（例如明确回复“确认执行/同意按方案 X 执行”）后，才可以进行任何写操作。严禁擅自替用户做决定！** 执行人未确认前，AI 只能只读检查、解释与给方案，不得安装、写入、删除、重启、reload、修改防火墙或容器。

> 如果执行人只说了“看看/部署一下”而未明确确认具体改动，也视为未确认：先展示体检与方案，再次询问最终意见。

---

## 一、职责边界（不得越界）

1. **三件套安装器职责范围**：
   - `deploy/warno-deploy.sh`（v0.4.2）：新建 WARNO 房间（新建 `variables.ini` 默认包含 `LoadingTimeMax = 120`、`InverseSpawnPoints = 0`、`MustRandomizeStartingPoints = 1`，绝不覆盖已有文件）；
   - `agent/install_agent.sh`：安装采集器（`27960`，HTTPS + 自签证书 + 指纹校验）；
   - `watchdog/install_watchdog.sh`：安装看门狗（默认仅告警）；
   - `web/install_web.sh`：安装 Web 控制台（`/opt/warno-web`，`127.0.0.1:8765`）；
   - `install.sh`：`fresh` / `attach` / `node` / `doctor` 总入口。
2. **不越界篡改主机加固配置**：除非执行人明确要求并确认，否则**绝对不要**修改目标机的 Fail2Ban、SSHD（含 `sshd_config`/`MaxAuthTries`）、sysctl/BBR、UFW 规则策略等主机加固配置；安装器本身也不会强制安装或修改这些。若执行人主动询问，可引用 `deploy/examples/APPENDIX-host-hardening-optional.md`（明确标注“可选参考，不属于安装器职责，由机主按需自行决定”），并再次告知风险、征得确认后再由机主决定是否操作。
3. **安全红线**：
   - 绝不向公网发布 RCON 端口（默认 `27725`），绝不执行 `-p 27725:27725`，绝不 `ufw allow 27725`；
   - 新服默认 Docker `bridge` 网络（物理防 RCON 裸奔，延迟开销 <0.1ms）；已有老服可保留 `host`，不要擅自改网络模式；
   - 绝不覆盖已有房间的 `variables.ini`、`maps.txt`、`maps.ini`、`banned_clients.ini`、`params_for_ai.json`；
   - 绝不覆盖已有 `/opt/warno-web/config.json` 与 `data/`、`/opt/warno-web/data/warno_web.db`；
   - 绝不在终端/日志/聊天中输出明文 Token、密码、证书私钥；`node`/`doctor` 只打印占位模板与查看命令；
   - 绝不把真实公网 IP、私人域名、私库名、QQ 号、用户名、房间私名、密码/Token 写入仓库或公开文档；新增/修改脚本与文档中的示例一律使用占位符（`<YOUR_PUBLIC_IP>`、`<YOUR_DOMAIN>` 等）与文档保留地址（`192.0.2.0/24`、`198.51.100.0/24`、`203.0.113.0/24`）；
   - 所有 `.sh` 使用 LF 换行，并运行 `bash -n` 校验。
4. **参数双轨边界**：实时参数走 RCON `setsvar`（临时，重启后恢复 `variables.ini`）；永久配置写 `variables.ini` 必须通过 Web 的 `config_edit` 权限、校验、冲突检测与快照；采集器 `POST /vars` 仍返回 `410 Gone`，不要让采集器或其他脚本绕过 Web 直接修改房间配置。

### 1.1 老教程（腾讯文档 / 英文 PDF）常见误区排雷对照表

| 常见误区 | 正确做法 / 说明 |
|---|---|
| 地图池写成 `maps.ini`（`Map = xxx`） | 地图池是 `maps.txt`，**每行一个裸地图代码**（如 `_3x3_Airport_10vs10_CONQ`），不要写 `Map = xxx` |
| 想每局随机出生点却设 `InverseSpawnPoints = 1` | 正确组合是 `InverseSpawnPoints = 0` + `MustRandomizeStartingPoints = 1`；设 `1` 会固定反转并跳过随机 |
| 管理员进房自动发送 `setsvar InverseSpawnPoints 0` 以为是异常 | `admins.ini` 中带 `s` 权限的管理员进入房间时，游戏客户端会自动发送该指令；在 `0 + 1` 组合下无害，保持即可 |
| `login.ini` 的键值对加引号 | 不要加引号，直接写 `login=...` / `dedicated_key=...` |
| `banned_clients.ini` 写 `#` 注释或填入过期时间戳 | **不能有 `#` 注释**；时间戳必须 `<= 2147483647`（int32 上限），否则服务器可能崩溃 |
| 时间/收入等参数随意填写 | 硬下限：`LoadingTimeMax >= 60`、`WarmupCountdown >= 10`、`DeploiementTimeMax >= 10`、`IncomeRate` 为 `0..5` 整数、`DeltaTimeCheckAutoFillAI >= 10`（非法值会被 Web 直接拦截） |
| 把 RCON 端口映射到公网方便管理 | **严禁** `-p 27725:27725`、严禁 `ufw allow 27725`；RCON 只走 Docker 容器内网由采集器直连 |
| 老 Linux 内核启动容器报 `epoll_wait: Function not implemented` | 在 `docker run` 增加 `--env EVENT_NOEPOLL=1` 后重建容器 |

---

## 二、部署流程（全程先只读、后确认、再执行）

### 步骤 1：只读体检与系统摸底（禁止写操作）

在目标服务器上执行（只读）：

```bash
python3 agent/probe_docker.py --full
systemctl is-active warno-agent warno-watchdog warno-web nginx 2>/dev/null || true
ss -lntp
docker ps --format 'table {{.Names}}\t{{.Image}}\t{{.Ports}}'
ls -la /opt/warno-web 2>/dev/null || true
```

如果目标机还没有本项目仓库，先只读查看目录/系统信息（`ip -4 addr`、`cat /etc/os-release`、`docker ps`、`ss -lntp`、`free -h`、`df -h /`、`nginx -v` 等），不要先装东西。

向执行人输出：

- 现有容器与 RCON 暴露面、房间配置是否合法（无未加引号 `=`/`"`、`MapRotationType=0` 有 `Map=`）；
- 是否有独立公网 IP、是否可开放 80/443、是否有域名、是否共享 NAT；
- 是否有旧房间需要接入（决定 `attach` 还是 `fresh`），还是远程从节点（`node`）；
- 推荐的可选案例 A/B/C/D 及理由，以及每个案例需要的改动清单（含 Nginx / 证书 / 隧道 / 防火墙需求）；
- 明确列出“不会改动”的内容（已有房间配置、主机 Fail2Ban/SSHD/sysctl 等）。

然后**停止并等待执行人明确确认最终方案**。未确认前不得继续写操作。

### 步骤 2：按执行人确认的模式部署

#### 2.1 `fresh`（全新空机）

```bash
sudo bash install.sh fresh
```

`install.sh` 在任何写操作前会先打印步骤清单并等待确认；按顺序执行：

1. `deploy/warno-deploy.sh deploy`（官方镜像 `eugensystems/warno:latest`、默认 `bridge` 不发布 RCON、默认写入 `AutoFillAI=0`/`NbIA=0`/`CoopVsAI=0` 及 `LoadingTimeMax=120`/`InverseSpawnPoints=0`/`MustRandomizeStartingPoints=1`；`ServerName` 含 `=`/`"` 自动加引号转义；可选 `LOCK_MAP` 锁定单图）；
2. `agent/install_agent.sh 27960 --https --write`；
3. `watchdog/install_watchdog.sh`；
4. `web/install_web.sh`（如执行人有 `ADMIN_USER`/`ADMIN_PASS` 可提供；否则按交互/随机密码流程，结束后立即提示机主修改）；
5. 列出 `deploy/examples/` 4 套 Web 入口案例供选择；
6. `bash install.sh doctor`。

#### 2.2 `attach`（已有老服接入）

```bash
sudo bash install.sh attach
```

必须遵守：

- 第一步只读运行 `python3 agent/probe_docker.py --full` 并向执行人完整展示；
- 等待执行人明确确认「已核对现有房间配置，确认接入三件套（绝不覆盖任何房间配置文件）」后才继续；
- 不覆盖任何房间配置文件，不改已有容器网络模式，不重启业务容器（除非执行人另行明确要求）；
- 依次执行 `agent/install_agent.sh 27960 --https --write` → `watchdog/install_watchdog.sh` → `web/install_web.sh` → `install.sh doctor`。

#### 2.3 `node`（远程从节点）

```bash
sudo bash install.sh node
```

同样先只读 `probe_docker.py --full` + 执行人确认；只装采集器 + 看门狗，不装 Web；结束后按输出模板填写主控机 `/opt/warno-web/config.json` 的 `groups[].servers[]`。Token 与指纹查看命令（只提示命令，不直接输出明文值）：

```bash
sudo grep '^WARNO_AGENT_TOKEN=' /etc/warno_agent.env
sudo openssl x509 -in /etc/warno_agent/cert.pem -noout -fingerprint -sha256
```

#### 2.4 Web 入口定制（等待执行人在 A/B/C/D 中选择）

根据执行人确认的案例，参考 `deploy/examples/<案例目录>/` 为该目标机定制：

- 一律先复制模板再替换占位符（`<YOUR_PUBLIC_IP>`、`<YOUR_DOMAIN>`、`<YOUR_EMAIL>`、`<TUNNEL_UUID>` 等），不要把目标机真实值写回仓库；
- 案例 A：证书为 Let's Encrypt `shortlived` **EC-384** 公网 IP 证书（`--days 3`），80 仅留 `/.well-known/acme-challenge/`，443 HTTP/2 + 磁盘零拷贝 + `--secure-cookie`，安装 12h `warno-cert-check.timer`，最终用**严格 CA** 公网验收（不得用 `curl -k` 冒充通过）；
- 案例 B：Certbot 90 天证书 + `--deploy-hook "systemctl reload nginx"`，HTTP/2 + 磁盘零拷贝 + `--secure-cookie`；
- 案例 C：不开放公网 Web 端口；`cloudflared` → 回环 Nginx `127.0.0.1:8766`（`CF-Connecting-IP` 还原真实 IP）→ `warno-web 127.0.0.1:8765`；卡图可走独立 CDN 域名；确认 8765/8766 仅监听回环；
- 案例 D：不装 Nginx、不暴露公网；`TRUST_PROXY=none SECURE_COOKIE=0 bash web/install_web.sh --yes`，仅 `127.0.0.1:8765`，通过 `ssh -L 8765:127.0.0.1:8765` 访问。
- 定制完成后如需改主机加固项（Fail2Ban/SSHD/sysctl/UFW 细化），必须**另行向执行人说明并取得明确确认**，参考 `deploy/examples/APPENDIX-host-hardening-optional.md`；AI 不得擅自替用户决定。

### 步骤 3：只读终检与交付报告

```bash
sudo bash install.sh doctor
```

并核对以下 7 项终检（详见 `deploy/部署教程.md` 第七节）：

1. `python3 agent/probe_docker.py --full` 无 CRITICAL，RCON 未公网暴露，`variables.ini` 合法；
2. `warno-agent`、`warno-watchdog`、`warno-web`（及案例 A/B 的 `nginx`）服务 active/enabled；
3. `/opt/warno-web/config.json` 600、`data/` 700、无孤儿 `data/auth.db`；
4. `curl -fsS http://127.0.0.1:8765/api/health` 正常；
5. 公网 HTTPS（严格 CA）/Tunnel/SSH 隧道入口按案例验证通过，证书剩余 >72h 且自动续期 timer 正常；
6. 登录、房间列表、实时参数、永久配置权限（`config_edit`）、审计与快照正常；
7. 内存/Swap/磁盘余量、journald/Docker 日志轮转正常；无敏感信息泄露；随机密码已提醒修改。

最后向执行人输出简洁交付报告：已执行步骤、变更文件/服务清单、体检与验收结果、仍需执行人手动完成的事项（如 DNS、云安全组、入口案例选择、首次改密、可选主机加固）。**报告与文档中不得包含明文 Token/密码/证书私钥。**

---

## 三、可直接复制给 AI 的任务提示词

```text
你现在负责在目标 Linux 服务器上部署/维护 WARNO 控制器 2.0（仓库根目录含 install.sh、web/install_web.sh、deploy/warno-deploy.sh v0.4.2、deploy/examples/）。

最高红线（第 0 条，任何情况下不可跳过）：
在修改目标服务器任何文件、防火墙、容器、服务之前，你必须先运行只读体检 `python3 agent/probe_docker.py --full`（或等价系统摸底），向我列出：检测现状、可选案例（案例 A 无域名 IP HTTPS / 案例 B 域名 HTTPS / 案例 C Cloudflare Tunnel / 案例 D SSH 隧道）和将改动清单，然后强制停下来等待我明确确认最终意见。未得到我明确确认前，严禁执行任何写操作，严禁擅自替我做出决定！

职责边界：
- 安装器不强制安装/修改宿主机的 Fail2Ban、SSHD、sysctl/BBR；除非我另行明确要求并确认，不要动这些配置（可选参考 deploy/examples/APPENDIX-host-hardening-optional.md）。
- 不发布 RCON 端口，不 `ufw allow 27725`；新服默认 bridge；不覆盖已有房间 variables.ini/maps.txt/maps.ini/banned_clients.ini/params_for_ai.json，不覆盖已有 /opt/warno-web/config.json 与 data/。
- 不输出明文 Token/密码/私钥；不把真实 IP/域名/隐私信息写进仓库；所有脚本 LF 换行并通过 bash -n。

请按以下流程执行：
1. 先只读体检并汇报现状、推荐方案与改动清单，等待我确认；
2. 我确认后，再按我选择的模式（install.sh fresh / attach / node）和 Web 入口案例（deploy/examples/ 01/02/03/04）执行；每一步改动前如超出已确认清单，再次征求我同意；
3. 完成后运行 `sudo bash install.sh doctor` 和 7 项终检，向我汇报结果与需我手动处理的事项。
```

---

## 四、禁止事项清单（AI 自查）

- [ ] 未运行只读体检就动手？→ 立即停止并补做；
- [ ] 未向执行人列出方案/改动清单并等待明确确认就写入、重启、改防火墙？→ 立即停止并等待确认；
- [ ] 擅自修改了 Fail2Ban / SSHD / sysctl / BBR？→ 越界，除非执行人明确要求并确认；
- [ ] 发布了 RCON 端口或放行了 `27725`？→ 绝对禁止；
- [ ] 覆盖了已有 `variables.ini` / `maps.txt` / `banned_clients.ini` / `params_for_ai.json` / `config.json` / `data/`？→ 绝对禁止；
- [ ] 在终端/报告里打印了明文 Token、密码、私钥？→ 绝对禁止；
- [ ] 用真实 IP/域名/私库名/QQ/用户名/房间私名写进仓库文档？→ 绝对禁止，改为占位符；
- [ ] 用 `curl -k` 当作 HTTPS 验收通过？→ 禁止，必须严格 CA 校验；
- [ ] 未跑 `bash -n` 与 LF 检查、未跑 `install.sh doctor` 就宣布完成？→ 禁止。
