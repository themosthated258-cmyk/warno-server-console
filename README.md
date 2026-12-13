# WARNO 服务器控制台 Web v2 (`v0.3.0`) & 采集器 (`v0.2.1`)

面向多节点 / 多容器 WARNO 私服的实时网页控制台、卡组保安与 Linux 采集器，配合 Cloudflare Tunnel 实现**零源站 Web 端口暴露**、边缘 CDN 静态卡图加速与完整 RBAC 审计。

> **架构状态（2026-12-13）**
> - **现役主力**：网页控制台 Web v2（`web/`，Vue 3 + TypeScript + Tailwind + Python 标准库/SQLite）+ Linux 采集器（`agent/warno_agent.py` v0.2.1）。
> - **历史冻结资产**：老 PySide6 桌面端源码（`desktop/`、`backend.py`、`rcon.py` 等）已停止开发并冻结归档于本仓库，已知问题与历史缺陷台账见 [docs/BUG清单与桌面端遗留记录.md](docs/BUG清单与桌面端遗留记录.md)。

---

## 目录结构

| 目录 / 文件 | 用途 |
|---|---|
| `web/` | 网页控制台服务端（`warno_web.py`、`auth_db.py`、`ops_bridge.py`、`deck_engine.py`、`rcon_policy.py`、`traffic.py`）与内置前端构建产物 `web/static/` |
| `web/frontend/` | Vue 3 + TypeScript + Tailwind CSS + Vite 前端源码 |
| `agent/` | Linux 采集器 `warno_agent.py`（v0.2.1，默认 `hybrid` 实时日志 + 60s RCON 自愈）、`install_agent.sh`、元数据和完整采集器单测 `agent/tests/` |
| `tools/` | 游戏大更新一键全量提取与热推送工具（`sync_game_data.py` + `warno_extract/`，根目录入口 `sync_game_data.cmd`） |
| `deploy/` | 生产环境模板（`warno-web.service`、`cloudflared-config.example.yml`） |
| `meta/` | 地图中英文库、师规则、单位名/价格/描述与内容哈希清单 `data_manifest.json` |
| `tests/` | 后端、鉴权、SSE 端到端与历史模块回归测试 |
| `docs/` | 使用手册、原理文档与历史桌面端 BUG 遗留记录 |
| `desktop/` | **已冻结**的老版桌面端源码（保留供历史参考与回归测试） |

---

## 核心特性

- **实时零延迟看板与名单自愈**：采集器默认 `ROSTER_SOURCE=hybrid`（0.2s 实时日志 + 启动 RCON 种子 + 60s RCON 连续两轮防抖自愈）+ 阵营时间戳融合，彻底解决人数不同步与阵营错乱。
- **全功能房控与可视化卡组编辑器**：跨房模糊搜人、一键换图/地图池、21 项 RCON 游戏设置、全自动卡组保安（含改黑名单全房重扫）、网页端实时增删改卡与强制载具选择、一键重启房间。
- **权限、审计与安全运维**：SQLite `scrypt` 账号体系（超级管理员/管理员/协管员/观察员 + 7 项细分权限 + 房间范围）、操作审计与 RCON 命令历史、配置快照与一键回滚（支持保安/轮换/账号，绝不碰 `variables.ini`）、采集器版本握手与掉线降级告警。
- **生产部署与安全边界**：`warno_web.py` 仅监听 `127.0.0.1:8765`，通过 Cloudflare Tunnel 出站接入，支持 `--trust-proxy cloudflare` 提取 `CF-Connecting-IP` 真实访客 IP，静态资源 `/images/*` 与 `/assets/*` 配合 `immutable` 缓存走 CF 边缘 CDN。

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

1. **绝不修改 `variables.ini`**（BUG-022）：房间 21 项游戏设置一律通过 RCON `setsvar` 下发；采集器 `POST /vars` 已显式返回 `410 Gone`。
2. **绝不往 `banned_clients.ini` 写注释**；封禁过期时间戳钳制在 `2147483647`（BUG-015）。
3. **绝不提交密钥与运行数据**：`config.json`、`*.db`、`audit.jsonl`、`web/images/`、Tunnel 凭证均已被 `.gitignore` 排除。
