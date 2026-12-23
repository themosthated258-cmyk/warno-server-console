# WARNO 服务器控制台 Web v2 (`v0.3.0`) & 采集器 (`v0.2.1`) & 部署套件 (`v0.4.1`)

面向多节点 / 多容器 WARNO 私服的实时网页控制台、卡组保安与 Linux 采集器，配合 Cloudflare Tunnel 实现**零源站 Web 端口暴露**、边缘 CDN 静态卡图加速与完整 RBAC 审计。

> **架构状态（2026-12-13）**
> - **现役主力**：网页控制台 Web v2（`web/`，Vue 3 + TypeScript + Tailwind + Python 标准库/SQLite）+ Linux 采集器（`agent/warno_agent.py` v0.2.1）。
> - **阶段 3 部署套件**：根目录统一入口 `install.sh`（`fresh` / `attach` / `node` / `doctor`）+ 独立 `web/install_web.sh` + `deploy/warno-deploy.sh` v0.4.1 + 4 套实战入口案例 `deploy/examples/`。
> - **历史冻结资产**：老 PySide6 桌面端源码（`desktop/`、`backend.py`、`rcon.py` 等）已停止开发并冻结归档于本仓库，已知问题与历史缺陷台账见 [docs/BUG清单与桌面端遗留记录.md](docs/BUG清单与桌面端遗留记录.md)。

---

## 目录结构

| 目录 / 文件 | 用途 |
|---|---|
| `install.sh` | 统一安装总入口向导：`fresh` 全新空机一条龙 / `attach` 老服只读体检后接入 / `node` 远程从节点 / `doctor` 只读体检；写操作前强制打印计划并等待执行人确认 |
| `web/` | 网页控制台服务端（`warno_web.py`、`auth_db.py`、`ops_bridge.py`、`deck_engine.py`、`rcon_policy.py`、`traffic.py`）、独立安装脚本 `web/install_web.sh` 与内置前端构建产物 `web/static/` |
| `web/frontend/` | Vue 3 + TypeScript + Tailwind CSS + Vite 前端源码 |
| `agent/` | Linux 采集器 `warno_agent.py`（v0.2.5，默认 `hybrid` 实时日志 + 60s RCON 自愈 + 跨环境 Docker 兼容）、`install_agent.sh`、元数据和完整采集器单测 `agent/tests/` |
| `watchdog/` | 纯采集器驱动的 Linux 看门狗 `warno_watchdog.sh`（v2.2，空房卡死二次确认重启 + 防误杀保护）与 `install_watchdog.sh` |
| `tools/` | 游戏大更新一键全量提取与热推送工具（`sync_game_data.py` + `warno_extract/`，根目录入口 `sync_game_data.cmd`） |
| `deploy/` | 生产环境模板（`warno-web.service`、Nginx/Cloudflare 示例）、`warno-deploy.sh` v0.4.1、4 套实战部署案例 `deploy/examples/`、[`部署教程.md`](deploy/部署教程.md) 与 [`AI一键部署提示词.md`](deploy/AI一键部署提示词.md) |
| `meta/` | 地图中英文库、师规则、单位名/价格/描述与内容哈希清单 `data_manifest.json` |
| `tests/` | 后端、鉴权、SSE 端到端与历史模块回归测试 |
| `docs/` | 使用手册、原理文档与历史桌面端 BUG 遗留记录 |
| `desktop/` | **已冻结**的老版桌面端源码（保留供历史参考与回归测试） |

---

## 核心特性

- **实时零延迟看板与名单自愈**：采集器默认 `ROSTER_SOURCE=hybrid`（0.2s 实时日志 + 启动 RCON 种子 + 60s RCON 连续两轮防抖自愈）+ 阵营时间戳融合，彻底解决人数不同步与阵营错乱。
- **全功能房控与可视化卡组编辑器**：跨房模糊搜人、一键换图/地图池、21 项 RCON 游戏设置、双轨参数（RCON 临时参数 vs `variables.ini` 永久配置）、全自动卡组保安（含改黑名单全房重扫）、网页端实时增删改卡与强制载具选择、一键重启房间。
- **双轨参数与永久配置**：房间面板分「实时参数（RCON 临时，本局生效、重启恢复）」与「永久配置（`variables.ini` 写盘持久化）」；永久配置读写需要 `config_edit` 权限，带前端/后端校验、`expected_sha256` 冲突检测、保存前自动快照与回滚（保存时仅将安全键通过 RCON `setsvar` 同步，不自动重启有人房间）；`ServerName` 含 `=` 或 `"` 时自动加外层引号并转义内部 `"`，新建房间默认 `AutoFillAI=0`/`NbIA=0`/`CoopVsAI=0`。
- **权限、审计与安全运维**：SQLite `scrypt` 账号体系（超级管理员/管理员/协管员/观察员 + 8 项细分权限含 `config_edit` + 房间范围）、操作审计与 RCON 命令历史、配置快照与一键回滚（支持保安/轮换池/账号/永久配置 `variables.ini`，其它类别快照绝不触碰 `variables.ini`）、采集器版本握手与掉线降级告警。
- **生产部署与安全边界**：`warno_web.py` 仅监听 `127.0.0.1:8765`，由 `web/install_web.sh` 安装为 `warno-web.service`（`config.json` 600、`data/` 700、目录 755 供 Nginx 零拷贝直出），支持 `--trust-proxy nginx|cloudflare|none` 与 `--secure-cookie`；采集器兼容 Docker `bridge`/`host`（新服默认 `bridge`，不发布 RCON 且延迟开销 <0.1ms），Web 入口支持无域名 IP HTTPS / 域名 Certbot / Cloudflare Tunnel / SSH 隧道 4 套实战案例。

---

## 一键部署入口与文档导航

### 总入口 `install.sh`

```bash
bash install.sh                 # 交互菜单：fresh / attach / node / doctor
sudo bash install.sh fresh      # 全新空机一条龙：部署房间 -> 采集器 -> 看门狗 -> Web -> doctor
sudo bash install.sh attach     # 已有老服：先只读 probe_docker.py --full 并强制确认，再接入三件套
sudo bash install.sh node       # 远程从节点：只装采集器 + 看门狗，并打印主控机对接模板
sudo bash install.sh doctor     # 一键只读体检（零副作用）
bash install.sh <子命令> --dry-run   # 只预览计划，不写任何文件
```

- **强制征询执行人意见**：`install.sh` 在交互/正式模式的任何写操作前先打印体检/计划并等待执行人明确确认；`attach`/`node` 第一步强制运行只读 `python3 agent/probe_docker.py --full` 并展示现有房间配置与暴露面，确认后才继续，绝不覆盖任何房间配置文件。
- **职责边界**：安装器绝不强制安装或修改宿主机的 Fail2Ban、SSHD 配置、sysctl/BBR；此类主机加固仅作为可选参考列在 [`deploy/examples/APPENDIX-host-hardening-optional.md`](deploy/examples/APPENDIX-host-hardening-optional.md)。

### 独立 Web 安装器 `web/install_web.sh`

```bash
sudo bash web/install_web.sh --help
sudo bash web/install_web.sh --dry-run
sudo TRUST_PROXY=nginx SECURE_COOKIE=1 SITE_NAME=主服 bash web/install_web.sh --yes
```

支持 `INSTALL_DIR=/opt/warno-web`、`SITE_NAME`、`AGENT_URL`、`TRUST_PROXY`、`SECURE_COOKIE`、`WEB_PORT`、`ADMIN_USER`、`ADMIN_PASS`；自动创建 `warno-web` 系统用户、读取本机采集器 Token/证书 SHA-256 指纹生成 `config.json`（绝不覆盖已有配置、不打印明文 Token）、统一数据库到 `/opt/warno-web/data/warno_web.db`、初始化超级管理员并安装 `warno-web.service`（`127.0.0.1:${WEB_PORT}`）。

### 4 套 Web 入口实战案例（`deploy/examples/`）

| 案例 | 适用 | 目录 |
|---|---|---|
| 案例 A：无域名公网 IP HTTPS | 独立公网 IPv4，无域名；Let's Encrypt shortlived EC-384 IP 证书 + 12h 自动续期 timer | [`deploy/examples/01-no-domain-ip-https/`](deploy/examples/01-no-domain-ip-https/) |
| 案例 B：域名 + Certbot HTTPS | 域名指向公网 IP；Certbot 90 天证书 + HTTP/2 + 磁盘零拷贝 | [`deploy/examples/02-domain-certbot-https/`](deploy/examples/02-domain-certbot-https/) |
| 案例 C：Cloudflare Tunnel + 独立卡图 CDN | 零开端口 / 共享 NAT / 晚高峰备用入口；回环 Nginx 8766 还原真实 IP | [`deploy/examples/03-cloudflare-tunnel-cdn/`](deploy/examples/03-cloudflare-tunnel-cdn/) |
| 案例 D：局域网 / SSH 隧道 | 不装 Nginx、不暴露公网，仅回环 8765 + `ssh -L` | [`deploy/examples/04-lan-ssh-tunnel/`](deploy/examples/04-lan-ssh-tunnel/) |

完整选型对比、VPC 1:1 独享公网 IP vs 廉价共享 NAT 小鸡、Docker `bridge` vs `host` 科普见 [`deploy/examples/README.md`](deploy/examples/README.md)；完整操作、`doctor` 排障与 7 项终检清单见 [`deploy/部署教程.md`](deploy/部署教程.md)；给 AI/Agent 的强制红线提示词见 [`deploy/AI一键部署提示词.md`](deploy/AI一键部署提示词.md)（置顶第 0 条：修改服务器前必须先只读体检、列出方案与改动清单并强制等待执行人确认，严禁擅自替用户做决定）。

---

## 快速开发与测试

### 1. 前端构建与单测
```bash
cd web/frontend
npm install
npm run typecheck
npm run test
npm run build
```

### 2. 后端与采集器全量单测
```bash
# 主仓库后端 + E2E + 历史回归
python -m unittest discover -s tests

# 采集器专项单测
python -m unittest discover -s agent/tests
```

### 3. 本机演示模式启动
```bash
python -m web.warno_web --demo --bind 127.0.0.1 --port 8766
```

### 4. 游戏版本更新后热更数据
双击仓库根目录 `sync_game_data.cmd`（或运行 `python tools/sync_game_data.py`），自动从 Steam WARNO 目录全量重提地图、师规则、单位数值与 WebP 卡图，并按内容哈希推送至线上控制台免重启热重载。

---

## 铁律与红线

1. **双轨参数边界，禁止绕过 Web 偷写 `variables.ini`**（BUG-022）：实时参数一律通过 RCON `setsvar` 下发（临时，重启后恢复 `variables.ini`）；永久配置写盘只能走 Web「永久配置」页签，需 `config_edit` 权限并通过校验、冲突检测与自动快照；采集器 `POST /vars` 仍显式返回 `410 Gone`。
2. **绝不往 `banned_clients.ini` 写注释**；封禁过期时间戳钳制在 `2147483647`（BUG-015）。
3. **绝不提交密钥与运行数据**：`config.json`、`*.db`、`audit.jsonl`、`web/images/`、Tunnel 凭证均已被 `.gitignore` 排除。
4. **绝不向公网发布 RCON 端口**：新服默认 `bridge` 网络不发布 `27725`、UFW 不放行 RCON；已有老服保持原样但需通过 `probe_docker.py --full` 核对暴露面。
5. **安装器不越界**：不强制安装或修改宿主机的 Fail2Ban、SSHD、sysctl/BBR；任何 Agent 在修改服务器前必须先只读体检并强制询问执行人最终意见（详见 `deploy/AI一键部署提示词.md` 第 0 条）。
