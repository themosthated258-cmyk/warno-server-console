# WARNO Server Console 2.0 — 部署案例库（纯 Rust 2.0 公开分发版）

本目录给出 4 套 **纯 Rust 2.0** 的 Web 公网/内网访问方案。控制台本体只有一个二进制
`/usr/local/bin/warno`（Vue 3 前端已内嵌二进制），`agent` / `watchdog` / `web` 三件套由
`install.sh` 或 `warno install-service` 生成 systemd 服务，**无需任何 Python/Node 运行时**，
也不再使用任何 Python 1.x 旧安装/探测流程。

> 所有示例中的 `<YOUR_PUBLIC_IP>`、`<YOUR_DOMAIN>`、`<YOUR_EMAIL>`、`<SERVER_IP>`、
> `203.0.113.10`、`warno.example.com` 都是占位符，请替换成你自己的值；**不要把真实密码、
> Token、私钥或未脱敏配置提交到公开仓库**。

---

## 一张表选方案

| 案例 | 适用场景 | 公网端口 | 证书/续期 | 难度 | 备注 |
|---|---|---|---|---|---|
| [A. 无域名公网 IP HTTPS](01-no-domain-ip-https/README.md) | 只有 IPv4、不想买域名 | 80 + 443 | Let's Encrypt `shortlived` EC-384，3 天有效，每 12 小时续期 | 中 | 必须开放 80 给 ACME HTTP-01 |
| [B. 域名 + Certbot HTTPS](02-domain-certbot-https/README.md) | 有域名、希望浏览器绿锁 | 80 + 443 | Certbot 90 天，自动续期 | 低 | 最标准、最省心 |
| [C. Cloudflare Tunnel + CDN](03-cloudflare-tunnel-cdn/README.md) | 不想暴露源站 IP / 家宽无公网 | 无（仅回环 8766） | Cloudflare 边缘证书 | 中 | 需要域名托管在 Cloudflare |
| [D. 纯 SSH 隧道](04-lan-ssh-tunnel/README.md) | 只给自己/少数管理员用 | 无（仅 127.0.0.1:8765） | 无需证书 | 低 | 不配 Nginx，最安全但需 SSH |

### 反代方式怎么选？

- **SPA 反代（推荐）**：Nginx / Caddy 监听 443，把 `/api/`、`/api/events`（SSE）与 `/`
  反代到 `127.0.0.1:8765`，仅 `/images/` 由 Nginx 从磁盘零拷贝直出。三个 Nginx 模板都已按
  此方式写好。
- **L4 透传（可选）**：若让 Nginx 直接 `stream` 转发 443 → 8765，warno-web 自己终止 TLS，
  此时请设置 `TRUST_PROXY=none`、按需 `SECURE_COOKIE=0`，且 `/images/` 不再由 Nginx 直出。
- **关键避坑**：Rust 2.0 的前端**已经内嵌进 `warno` 二进制**，磁盘上没有
  `/opt/warno-web/web/static`。Nginx 绝对不能再写 `root /opt/warno-web/web/static;` 或
  `location /assets/ { alias .../web/static/assets/; }`，否则首页/静态资源必然 404 或出现
  升级后旧页面缓存。`/` 与 `/index.html` 必须 `proxy_pass` 给 `warno-web` 并关闭
  `proxy_cache`。

### 网络模式（Docker 房间）

| 模式 | 说明 | 风险/注意 |
|---|---|---|
| `host` 网络 | 游戏服直接用宿主机端口，`EXPOSEDIP` 与 NAT 最省事 | 需自行管理端口冲突与防火墙 |
| `bridge` + 端口映射 | 容器隔离更好，端口按需映射 | 公网/共享 NAT 场景需正确设置 `EXPOSEDIP` |
| 云服务器 VPC / 共享 NAT | 常见于云主机 | 确认安全组只放行必要端口，RCON 绝不暴露公网 |

### 安全基线与通用约定

- `warno-agent` 只监听回环或内网，RCON 端口不对外开放；Web 登录入口用 Nginx `limit_req`
  限流（模板已配 `5r/m`）。
- `/opt/warno-web` 权限 `0751`（Nginx 可穿越但不可列目录），`/opt/warno-web/data` 为
  `0700`，`/opt/warno-web/config.json` 与 `/etc/warno_agent.env` 为 `0600`，
  `/opt/warno-web/web/images` 为 `0755`。
- 反代后建议在生成服务单元时设置 `TRUST_PROXY=nginx SECURE_COOKIE=1`（Cloudflare Tunnel
  场景也可用 `TRUST_PROXY=cloudflare` 或按模板在回环 Nginx 上还原真实 IP）。
- 服务器加固（Fail2Ban / SSHD / sysctl / BBR / UFW）是**可选项**，默认不要擅自改动，
  只有用户明确同意后才按 [APPENDIX-host-hardening-optional.md](APPENDIX-host-hardening-optional.md) 实施。

---

## 安装命令速查（纯 Rust 2.0）

```bash
# 全新空机：装游戏服 + 安装/下载 warno + 三件套 + 初始化超管 + 终检
sudo bash install.sh fresh

# 已有老服：强制只读 probe 体检 → 人工确认不覆盖房间配置 → 只补三件套
sudo bash install.sh attach

# 远程从节点：只装 agent + watchdog，并打印主控机 config.json 对接模板
sudo bash install.sh node

# 只读体检
sudo /usr/local/bin/warno probe --full
sudo /usr/local/bin/warno doctor

# 安全升级 / 回滚 / 定时自动升级
sudo bash install.sh upgrade
sudo bash install.sh rollback
sudo bash install.sh auto-upgrade enable

# 离线整合包：把 warno 二进制与 install.sh 放同一目录
sudo bash install.sh fresh --bin ./warno
```

首次登录网页控制台后，进入 **【系统管理 → 数据与程序更新】** 点一次
**【一键 SHA-256 增量热更】**，即可免重启拉齐全部 3,484 项官方中文译名、师徽与兵牌图。
