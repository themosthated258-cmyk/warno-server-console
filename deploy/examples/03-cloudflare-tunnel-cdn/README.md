# 案例 C：Cloudflare Tunnel 零开端口 + 独立卡图 CDN

适用：

- 云主机/共享 NAT 小鸡 **无法或不想开放 80/443 入站**；
- 已有直接 HTTPS 入口，想把 Cloudflare Tunnel 作为 **晚高峰备用入口**；
- 想给游戏卡图单独做 CDN 缓存（独立 `img.<YOUR_DOMAIN>` 域名或同一域名下 `/images/` 缓存规则）。

架构：

```
浏览器 --HTTPS--> Cloudflare 边缘（自动证书/CDN 缓存）
                     |
                     | Cloudflare Tunnel（服务器只需出站到 Cloudflare）
                     v
              本机 cloudflared 守护进程
                     |
                     v
       Nginx 127.0.0.1:8766（静态零拷贝 + 还原真实 IP + 限流 + SSE 关闭缓冲）
                     |
                     v
       warno-web 127.0.0.1:8765（TRUST_PROXY=nginx, SECURE_COOKIE=1）
```

本机只监听回环端口 `8765` 与 `8766`，公网无需开放 `80/443/8765/8766`。`cloudflared` 需要能出站连接到 Cloudflare（默认使用出站 `7844/tcp` 或 `7844/udp`，以及必要的 `443/tcp` DNS/HTTPS；绝大多数主机默认放行出站）。

> 请替换 `<YOUR_DOMAIN>`、`<YOUR_CDN_DOMAIN>`、`<TUNNEL_UUID>`、`<TUNNEL_NAME>` 等占位符；不要把 `credentials-file` 指向的 JSON 凭据或完整 `config.json` 提交到仓库。

## 1. 安装 Web 三件套并确认监听回环

如果还没部署三件套，先在仓库根目录执行 `sudo bash install.sh fresh` 或 `attach`（按提示确认）。然后确认 Web 以 `TRUST_PROXY=nginx`、`SECURE_COOKIE=1` 运行：

```bash
sudo TRUST_PROXY=nginx SECURE_COOKIE=1 bash web/install_web.sh --yes
curl -fsS http://127.0.0.1:8765/api/health
```

> 为什么本案例不让 cloudflared 直连 8765？因为多一层回环 Nginx 可以做：静态资源磁盘零拷贝、登录 `5r/m` 限流、`/api/events` SSE 关闭缓冲、以及通过 `CF-Connecting-IP` 还原真实访客 IP。若你不用 Nginx 直连 `127.0.0.1:8765`，需要把 `web/install_web.sh` 改为 `TRUST_PROXY=cloudflare`，并自行承担限流/静态直出。

## 2. 配置回环 Nginx（127.0.0.1:8766）

```bash
sudo apt-get update
sudo apt-get install -y nginx
sudo cp deploy/examples/03-cloudflare-tunnel-cdn/nginx-warno-cf.conf.example /etc/nginx/conf.d/warno-cf.conf
sudo sed -i 's/<YOUR_DOMAIN>/你的主域名/g' /etc/nginx/conf.d/warno-cf.conf
sudo nginx -t && sudo systemctl reload nginx
```

确认只监听回环：

```bash
ss -lntp | grep -E ':(8765|8766)\b'
# 期望看到 127.0.0.1:8765 与 127.0.0.1:8766，而不是 0.0.0.0:8765
```

模板已包含：

- `set_real_ip_from 127.0.0.1 / ::1; real_ip_header CF-Connecting-IP;`：只信任本机 cloudflared，把真实访客 IP 还原到 `$remote_addr`，再作为 `X-Real-IP` 传给 warno-web；
- `/images/` 与 `/assets/` 磁盘 `alias` 零拷贝 + 长缓存；
- `/api/events` SSE 关闭缓冲；
- 登录/改密按还原后的真实 IP 限流 `5r/m`；
- 隐藏文件 `444`。

> 安全提醒：上述 `set_real_ip_from 127.0.0.1` 只适用于本机 cloudflared 隧道模式。如果以后把 Nginx 直接暴露公网并套 Cloudflare 代理，必须改成 Cloudflare 官方 IP 段，否则客户端可伪造 `CF-Connecting-IP`。

## 3. 安装并配置 cloudflared

1. 安装 `cloudflared`（任选官方方式之一，以 Cloudflare 官方文档为准）：

   ```bash
   # 方式一：Cloudflare 官方 apt 源（Debian/Ubuntu）
   sudo install -d -m 755 /usr/share/keyrings
   curl -fsSL https://pkg.cloudflare.com/cloudflare-main.gpg | sudo tee /usr/share/keyrings/cloudflare-main.gpg >/dev/null
   echo "deb [signed-by=/usr/share/keyrings/cloudflare-main.gpg] https://pkg.cloudflare.com/cloudflared any main" \
     | sudo tee /etc/apt/sources.list.d/cloudflared.list >/dev/null
   sudo apt-get update && sudo apt-get install -y cloudflared
   cloudflared --version
   ```

   ```bash
   # 方式二：下载官方二进制（按 CPU 架构选择，示例为 amd64）
   curl -fsSL -o /tmp/cloudflared https://github.com/cloudflare/cloudflared/releases/latest/download/cloudflared-linux-amd64
   sudo install -m 755 /tmp/cloudflared /usr/local/bin/cloudflared
   cloudflared --version
   ```

2. 登录并创建隧道（按提示在浏览器打开授权链接）：

   ```bash
   cloudflared tunnel login
   cloudflared tunnel create <TUNNEL_NAME>
   cloudflared tunnel list
   ```

   记下输出中的 `<TUNNEL_UUID>`，凭据 JSON 默认在 `/root/.cloudflared/<TUNNEL_UUID>.json`。

3. 把域名 CNAME 指向隧道：

   ```bash
   cloudflared tunnel route dns <TUNNEL_NAME> <YOUR_DOMAIN>
   cloudflared tunnel route dns <TUNNEL_NAME> <YOUR_CDN_DOMAIN>   # 可选：独立卡图 CDN 域名
   ```

4. 安装配置与凭据（注意权限，凭据只允许 root 读取）：

   ```bash
   sudo install -d -m 700 /etc/cloudflared
   sudo cp /root/.cloudflared/<TUNNEL_UUID>.json /etc/cloudflared/<TUNNEL_UUID>.json
   sudo chmod 600 /etc/cloudflared/<TUNNEL_UUID>.json
   sudo cp deploy/examples/03-cloudflare-tunnel-cdn/cloudflared-config.yml.example /etc/cloudflared/config.yml
   # 替换三个占位符
   sudo sed -i 's/<TUNNEL_UUID>/实际隧道UUID/g; s/<YOUR_DOMAIN>/主域名/g; s/<YOUR_CDN_DOMAIN>/卡图CDN域名/g' /etc/cloudflared/config.yml
   ```

5. 注册并启动系统服务：

   ```bash
   # 使用官方 service install（读取 /etc/cloudflared/config.yml）
   sudo cloudflared --config /etc/cloudflared/config.yml service install
   sudo systemctl enable --now cloudflared
   sudo systemctl status cloudflared --no-pager
   cloudflared tunnel info <TUNNEL_NAME>
   ```

   若你的系统未自动使用 `/etc/cloudflared/config.yml`，检查 `systemctl cat cloudflared` 的 `ExecStart` 是否带 `--config /etc/cloudflared/config.yml`，必要时手动调整后 `sudo systemctl daemon-reload && sudo systemctl restart cloudflared`。

## 4. 子域入口与“独立卡图 CDN”架构

### 4.1 主控制台（`<YOUR_DOMAIN>`）

- Cloudflare 边缘自动管理 TLS 证书，浏览器始终走 HTTPS；
- Web 服务保持 `--secure-cookie`（`SECURE_COOKIE=1`），在浏览器侧是 HTTPS 所以 Cookie 正常发送；
- Cloudflare 缓存规则只对静态资源开启，**不要缓存 `/api/*`、`/`、`/index.html`**（SSE 也不应被边缘缓存）。

### 4.2 独立卡图 CDN（`<YOUR_CDN_DOMAIN>`，例如 `img.<YOUR_DOMAIN>`）

- 把 `img.<YOUR_DOMAIN>` 通过 `cloudflared tunnel route dns` 指向同一隧道，`cloudflared-config.yml.example` 中第二条 ingress 已指向本机 Nginx；
- Nginx 模板的 `/images/`、`/assets/` 返回 `Cache-Control: public, max-age=31536000, immutable` 与 CORS `*`；
- 在 Cloudflare 控制台为该域名配置 Cache Rules：
  - 匹配 `/images/*`、`/assets/*` → Cache Eligibility: Eligible，Edge TTL 1 年，Browser TTL 1 年；
  - 匹配 `/api/*`、`/` → Bypass cache；
- 如果希望后端 API 直接下发 CDN 前缀（前端据此拼接卡图地址），可以在 `warno-web.service` 的 `ExecStart` 末尾追加 `--image-base-url https://img.<YOUR_DOMAIN>`，然后：

  ```bash
  sudo systemctl daemon-reload && sudo systemctl restart warno-web
  curl -fsS https://<YOUR_DOMAIN>/api/health
  ```

  `--image-base-url` 只是前缀（不要带结尾 `/images`）；不配置时前端使用相对路径，同样会命中 Cloudflare 缓存。

### 4.3 作为晚高峰备用入口

- 主入口如果已经用案例 A/B 的直连 HTTPS，可以把 Cloudflare Tunnel 作为第二条入口保留：对外多一个域名（或仅在需要时切换 DNS/书签），主入口故障或晚高峰线路抖动时切换到隧道域名；
- 备用入口不需要额外开放服务器入站端口，`cloudflared` 会自动重连边缘；
- 两条入口都可以指向同一个 `warno-web`/`agent`，不需要复制数据库；注意同时只运行一个 `warno-web` 实例，避免 SQLite 双写。

## 5. 防火墙与暴露面

本案例**不需要**公网开放任何 Web 端口：

```bash
# 只检查，不自动改防火墙；三件套安装器也不会修改你的主机加固配置
sudo ss -lntp | grep -E ':(8765|8766)\b'
sudo ufw status
```

- 期望 `8765/8766` 只绑定 `127.0.0.1`（或 `::1`）；
- 公网扫描 `8765/8766` 应连接失败/超时；
- 本机需允许出站到 Cloudflare 的 `7844/tcp`、`7844/udp`（以及 `443/tcp`、DNS）；若严格出站防火墙，请放行这些目标；
- 如使用云厂商安全组，同样不要给 `8765/8766/80/443` 开公网入站（SSH 管理端口按需）。

## 6. 验收与排障

```bash
# 公网严格 CA 校验（不要加 -k）
curl -fsS https://<YOUR_DOMAIN>/api/health
curl -sS -o /dev/null -w 'http_code=%{http_code} http_version=%{http_version} ssl_verify=%{ssl_verify_result}\n' \
  https://<YOUR_DOMAIN>/api/health
curl -fsSI https://<YOUR_DOMAIN>/ | sed -n '1,20p'

# 卡图 CDN 缓存命中情况（看 cf-cache-status，第二次请求应为 HIT）
curl -sSI https://img.<YOUR_DOMAIN>/images/<某个已存在图片文件> | grep -iE 'cf-cache-status|cache-control|content-type'

# 本地与隧道状态
curl -fsS http://127.0.0.1:8765/api/health
sudo systemctl status cloudflared --no-pager
sudo journalctl -u cloudflared -n 80 --no-pager
sudo tail -n 20 /var/log/nginx/warno-access.log
```

真实 IP 验证：从公网访问一次失败登录或任意 API，然后查看 `/var/log/nginx/warno-access.log`，客户端地址应为你的公网 IP，而不是 `127.0.0.1` 或 Cloudflare 边缘 IP。

常见问题：

- 访问返回 Cloudflare 502/1033：`cloudflared` 未连上 Cloudflare 或 Nginx 未监听 `127.0.0.1:8766`；先查 `systemctl status cloudflared`、`ss -lntp | grep 8766`、`nginx -t`。
- SSE 不实时/断开：确认 Nginx 对 `/api/events` 关闭了 `proxy_buffering`；Cloudflare 侧不要对 `/api/*` 开缓存或强制压缩；必要时检查 Cloudflare 的 Rocket Loader 等前端注入功能是否干扰。
- 登录报 429：限流键已还原为真实公网 IP，若同一出口 IP 多人共用，请用账号体系而不是放宽限流来区分。
- 卡图 CDN 不缓存：确认 Cloudflare 域名解析为 Proxied（橙云）、Cache Rule 匹配 `/images/*`，且源站返回了可缓存响应头。
