# WARNO 控制器 2.0 实战部署案例库

本目录提供 4 套可直接复制、按占位符替换后使用的 Web 入口实战案例。四套案例共享同一套后端三件套：

- `agent/install_agent.sh`：采集器（默认监听 `27960`，HTTPS + 证书指纹校验）
- `watchdog/install_watchdog.sh`：看门狗（默认只告警，可选自动重启）
- `web/install_web.sh`：Web 控制台（默认监听 `127.0.0.1:8765`，默认 `TRUST_PROXY=nginx`、`SECURE_COOKIE=1`）

> 所有案例中的 `<YOUR_PUBLIC_IP>`、`<YOUR_DOMAIN>`、`<YOUR_EMAIL>`、`<ADMIN_USER>` 等均为占位符，请替换为你自己的值后再使用；不要把真实 Token、证书私钥、密码或完整 `config.json` 提交到任何仓库。

## 一、4 套方案选型对比

| 案例 | 目录 | 适用场景 | 公网入口 | 证书与续期 | 需要开放的入站端口 | 难度 |
|---|---|---|---|---|---|---|
| 案例 A：无域名 IP HTTPS | `01-no-domain-ip-https/` | 有独立公网 IPv4，没有域名或不想维护域名解析 | `https://<YOUR_PUBLIC_IP>/` | Let's Encrypt `shortlived` **EC-384** 公网 IP 证书（约 6-7 天有效），`warno-cert-check.timer` 每 12h 检查，剩余 <72h 自动续期 | `80/tcp`（仅 ACME 验证，其余 301）、`443/tcp`；（游戏端口按需） | 中 |
| 案例 B：域名 + Certbot HTTPS | `02-domain-certbot-https/` | 已有域名，A 记录指向本机公网 IP | `https://<YOUR_DOMAIN>/` | Certbot 90 天证书，自动续期 | `80/tcp`、`443/tcp`；（游戏端口按需） | 低 |
| 案例 C：Cloudflare Tunnel + 卡图 CDN | `03-cloudflare-tunnel-cdn/` | 不想开放 80/443；共享 NAT 无公网入站；或作为晚高峰备用入口；卡图走独立 CDN | Cloudflare 边缘域名 → 本机 `cloudflared` → 回环 Nginx `127.0.0.1:8766` | Cloudflare 边缘证书，自动管理 | 无需开放 80/443；只需出站访问 Cloudflare；本机 `8766`/`8765` 只监听回环 | 中 |
| 案例 D：局域网 / SSH 隧道 | `04-lan-ssh-tunnel/` | 内网机器、不装 Nginx、绝不暴露公网，仅本人通过 SSH 访问 | 本机 `http://127.0.0.1:8765/`，通过 `ssh -L` 加密转发 | 由 SSH 提供加密，无需 Web 证书 | 不开放 80/443/8765；仅按需开放 SSH（建议改端口/密钥登录） | 低 |

选择建议：

1. **有独立公网 IP、没有域名** → 选案例 A；注意 IP 证书有效期很短，务必启用随案例提供的 12h `warno-cert-check.timer`。
2. **有域名、服务器有公网 80/443** → 选案例 B 最省心。
3. **云厂商安全组不便开放 80/443、共享 NAT 小鸡、或想要 CDN 缓存卡图** → 选案例 C。
4. **只想本地/内网管理、不暴露任何公网端口** → 选案例 D。

> 注意：案例 A/B/C 只解决 **Web 控制台入口**。WARNO 游戏端口（默认 UDP/TCP `13128` 起）是否需要对公网开放，取决于你的实际玩法与云安全组/防火墙策略；无论哪种入口，**都不要把 RCON 端口（默认 `27725`）发布到公网**。

## 二、重点科普：VPC 1:1 独享公网 IP 云主机 vs 廉价共享 NAT 小鸡

### 1. VPC 1:1 独享公网 IP 云主机

- 每个实例拥有自己的公网 IPv4（NAT 网关 1:1 映射到你的 VPC 网卡），入站端口由你的 VPC 安全组 / 主机防火墙独立控制。
- 优点是：
  - 可以直接开放 `80/443` 申请 Let's Encrypt 证书，包括案例 A 的 **公网 IP 证书**（IP 出现在证书 SAN 中）。
  - 游戏端口可以直接由 Docker `bridge` 模式发布到该独享公网 IP，`EXPOSEDIP` 填这个公网 IP 即可。
  - IP 信誉由自己承担，不会因为同 IP 的其他租户被扫描/滥发而受牵连。
- 需要同时检查 **云厂商安全组 + 主机 UFW**：两层都放行才是真的放行；排查“外网打不开但本机 curl 正常”时优先看安全组。

### 2. 廉价共享 NAT 小鸡

- 多个租户共享同一个宿主机公网 IP，容器/虚拟机一般只有内网地址（如 `10.x`/`172.x`/`192.168.x`），入站要靠商家面板做端口映射。
- 限制与坑：
  - 通常无法独占 `80/443`，也就无法直接做 ACME HTTP-01 或申请绑定该 IP 的 IP 证书；**不要**拿共享公网 IP 去签 IP 证书当私有入口用。
  - 商家可能只给少量端口映射，或封禁 P2P/游戏常用端口；`EXPOSEDIP` 只能填 **商家映射后的公网地址**，而不是小鸡的内网 IP。
  - 同公网 IP 的其他租户可能带来脏 IP 信誉，晚高峰也更容易被 QoS/限速。
- 共享 NAT 也能玩：推荐用 **案例 C（Cloudflare Tunnel，全程只需出站）** 暴露 Web；游戏端口如果商家支持端口映射，可用映射后的公网地址作为 `EXPOSEDIP`；如果只是自己管理，用 **案例 D（SSH 隧道）** 最稳。

## 三、重点科普：Docker `bridge` vs `host` 模式

采集器 `agent/probe_docker.py` 与 Agent 对两种网络模式 **均原生兼容**，不需要为了接入控制器而改容器网络模式。

| 对比项 | `bridge`（新服默认推荐） | `host`（老服兼容） |
|---|---|---|
| 网络隔离 | 容器有独立网络命名空间，只发布游戏端口 | 容器直接共享宿主机网络栈 |
| RCON 暴露面 | **物理防 RCON 裸奔**：`27725` 未 `-p` 发布，公网无法直连，Docker iptables 也无法绕过 | RCON 默认监听宿主机 `0.0.0.0:27725`，必须靠防火墙/绑定地址限制，易被 UFW/Docker iptables 规则绕过 |
| 延迟开销 | 实际游戏流量额外延迟 **<0.1ms**，日常体感无差异 | 无额外 NAT 开销 |
| 迁移/既有服 | 新建房间使用 `deploy/warno-deploy.sh` 默认即 `bridge` | 老服可以原样保留，`probe_docker.py` 会识别并提示 RCON 暴露面 |
| 适用建议 | 新部署、需要严格最小暴露面 | 历史遗留、或明确依赖 host 网络的特殊配置 |

结论：**新服默认用 `bridge` 更安全，性能代价可忽略；老服不必强行改网络模式，但要确保 RCON 不对公网裸奔。** 无论哪种模式，都不要执行 `-p 27725:27725` 这类发布 RCON 的操作。

## 四、通用安全基线（四套案例都适用）

1. Web 服务只监听 `127.0.0.1:${WEB_PORT}`（默认 `8765`），由 Nginx / Tunnel / SSH 隧道对外；不要把 `8765` 直接绑到 `0.0.0.0`。
2. `config.json` 权限 `600`，`data/` 权限 `700`，属主 `warno-web:warno-web`；`web/install_web.sh` 会自动设置。
3. 使用 `config_edit` 权限控制前端“永久配置”页签；没有该权限的账号只能看/改“实时参数（RCON 临时）”。
4. 公网 HTTPS 入口开启 `--secure-cookie`（即 `SECURE_COOKIE=1`）；案例 D 走 SSH 隧道到本机 HTTP 时需显式 `SECURE_COOKIE=0`。
5. 不越界修改宿主机的 Fail2Ban / SSHD / sysctl / BBR：三件套安装器不会改动这些配置；确有需要请参考 [`APPENDIX-host-hardening-optional.md`](APPENDIX-host-hardening-optional.md)，并由机主自行决定。

## 五、目录索引

- [`01-no-domain-ip-https/`](01-no-domain-ip-https/)：acme.sh + Let's Encrypt shortlived EC-384 IP 证书 + 12h 续期 timer
- [`02-domain-certbot-https/`](02-domain-certbot-https/)：Certbot 90 天证书
- [`03-cloudflare-tunnel-cdn/`](03-cloudflare-tunnel-cdn/)：Cloudflare Tunnel + 独立卡图 CDN
- [`04-lan-ssh-tunnel/`](04-lan-ssh-tunnel/)：无 Nginx、纯 SSH 隧道
- [`APPENDIX-host-hardening-optional.md`](APPENDIX-host-hardening-optional.md)：**可选**主机加固参考（非安装器职责）
