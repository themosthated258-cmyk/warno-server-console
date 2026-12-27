# 案例 C：Cloudflare Tunnel + CDN（零公网端口）

适合家宽无公网 IP、不想暴露源站 IP 的服务器：浏览器 → Cloudflare 边缘(HTTPS) →
本机 `cloudflared` 隧道 → 回环 Nginx（`127.0.0.1:8766`）→ `warno-web`（`127.0.0.1:8765`）。
源站无需开放 80/443/8765/8766 任何公网端口。

> 替换全部 `<YOUR_DOMAIN>`、`<YOUR_EMAIL>` 占位符；`warno.example.com`、`203.0.113.10`
> 仅作文档示例。

---

## 1. 前置条件

- 一个托管在 Cloudflare 的域名（示例 `warno.example.com`）。
- 已部署纯 Rust 2.0 控制台，`warno-web` 监听 `127.0.0.1:8765`：

```bash
sudo TRUST_PROXY=nginx SECURE_COOKIE=1 bash install.sh attach
```

  > 也可用环境变量 `TRUST_PROXY=cloudflare`；本案例默认在回环 Nginx 上还原真实访客 IP
  > （只有本机 `cloudflared` 能连接 8766，因此可安全信任其 `CF-Connecting-IP`）。
  > 若未来让 Nginx 直接面对公网并套 Cloudflare 代理，务必把 `set_real_ip_from` 改成
  > Cloudflare 官方 IP 段，防止客户端伪造 `CF-Connecting-IP`。

- 准备回环 Nginx 监听 8766，模板见
  [nginx-warno-cf.conf.example](nginx-warno-cf.conf.example)：

```bash
sudo apt-get update && sudo apt-get install -y nginx
sudo cp deploy/examples/03-cloudflare-tunnel-cdn/nginx-warno-cf.conf.example /etc/nginx/conf.d/warno-cf.conf
# 手动把 <YOUR_DOMAIN> 替换为真实域名
sudo nginx -t && sudo systemctl reload nginx
```

  > 模板只监听 `127.0.0.1:8766` / `[::1]:8766`，公网无法直连。
  > 仅 `/images/` 由 Nginx 做磁盘零拷贝（`/opt/warno-web` 权限 `0751`）；`/`、`/index.html`、
  > `/assets/` 与 `/api/` 全部反代 `127.0.0.1:8765`，且 `/` 与 `/index.html` 已
  > `proxy_cache off`。Rust 2.0 前端已内嵌二进制，磁盘上没有 `web/static`。

## 2. 安装并登录 cloudflared

```bash
# 以 Cloudflare 官方仓库安装（或按其文档选择你的发行版包）
sudo mkdir -p --mode=0755 /usr/share/keyrings
curl -fsSL https://pkg.cloudflare.com/cloudflare-main.gpg | sudo tee /usr/share/keyrings/cloudflare-main.gpg >/dev/null
echo "deb [signed-by=/usr/share/keyrings/cloudflare-main.gpg] https://pkg.cloudflare.com/cloudflared any main" \
  | sudo tee /etc/apt/sources.list.d/cloudflared.list
sudo apt-get update && sudo apt-get install -y cloudflared

cloudflared tunnel login
```

## 3. 创建隧道并指向回环 Nginx

```bash
cloudflared tunnel create warno-console
# 记下输出的 Tunnel UUID；凭证默认在 /root/.cloudflared/<UUID>.json

cloudflared tunnel route dns warno-console <YOUR_DOMAIN>
```

参考配置（把 UUID 与域名换成自己的；本目录另附 `cloudflared-config.yml.example`）：

```yaml
# /etc/cloudflared/config.yml
tunnel: <TUNNEL_UUID>
credentials-file: /etc/cloudflared/<TUNNEL_UUID>.json

ingress:
  - hostname: <YOUR_DOMAIN>
    service: http://127.0.0.1:8766
    originRequest:
      noTLSVerify: false
      connectTimeout: 30s
  - service: http_status:404
```

安装为系统服务并启动：

```bash
sudo mkdir -p /etc/cloudflared
sudo cp /root/.cloudflared/<TUNNEL_UUID>.json /etc/cloudflared/
sudo cp /root/.cloudflared/config.yml /etc/cloudflared/config.yml   # 或按上面内容手写
sudo chmod 600 /etc/cloudflared/<TUNNEL_UUID>.json
sudo cloudflared --config /etc/cloudflared/config.yml service install
sudo systemctl enable --now cloudflared
sudo systemctl status cloudflared --no-pager
sudo cloudflared tunnel info warno-console
```

> 安全：`/etc/cloudflared/<TUNNEL_UUID>.json` 是隧道凭据，权限必须 `600`，不要外泄或写进
> 配置模板/仓库；文档中永远只写 `<TUNNEL_UUID>` 占位符。

## 4. 可选：图片独立域名 / CDN 回源

如果想让 `/images/` 走独立域名（如 `img.<YOUR_DOMAIN>`）或由 Cloudflare Cache 规则缓存：

- 在 Cloudflare DNS 增加 `img` 记录并指向同一 Tunnel，新增 ingress：
  `hostname: img.<YOUR_DOMAIN>` → `service: http://127.0.0.1:8766`。
- 在 Nginx 或 Cloudflare 上仅对 `/images/` 设置长缓存；**不要缓存 `/`、`/index.html`、`/api/`**。
- 若要前端从独立图片域名加载，可在生成服务单元时传入：

```bash
sudo IMAGE_BASE_URL="https://img.<YOUR_DOMAIN>" TRUST_PROXY=nginx SECURE_COOKIE=1 bash install.sh attach
```

  （`install.sh` 会把它传给 `warno-web` 的 `--image-base-url`。）

- Cloudflare 侧建议为图片配置 Cache Rule：`URI Path starts with /images/` → Cache Eligible，
  Edge TTL 按需设置；同时确保 `/api/`、`/`、`/index.html` 保持不缓存（Bypass Cache 或尊重源站
  `Cache-Control`）。`warno-web` 对入口页下发 `no-store, no-cache, must-revalidate`，对哈希资源
  下发 `immutable`。

## 5. 防火墙与最小暴露面

- 云安全组/本机 UFW 只需保留你的 SSH 来源端口；**不要放行 80/443/8765/8766 到公网**。
- 确认 `ss -lntp` 中 8766/8765 只监听 `127.0.0.1`（或 `::1`）。
- 不要在 Tunnel 控制台配置 `service: http://127.0.0.1:8765` 绕过 Nginx，否则会失去限流与
  图片直出/真实 IP 还原逻辑。
- 可选的主机加固（Fail2Ban 等）默认不做，需用户明确确认后按附录实施。

## 6. 验收

```bash
# 隧道与本地服务
sudo systemctl is-active cloudflared warno-agent warno-watchdog warno-web
ss -lntp | grep -E ':8765|:8766'

# 严格 HTTPS 校验（域名由 Cloudflare 边缘证书覆盖）
curl -fsS https://<YOUR_DOMAIN>/ | head -n 5
curl -fsS https://<YOUR_DOMAIN>/api/health

# SSE 是否被代理缓冲（应持续流式返回而非整包等待）
curl -N --max-time 5 https://<YOUR_DOMAIN>/api/events | head -n 5

# 图片与权限
curl -sSI https://<YOUR_DOMAIN>/images/ | head -n 5
sudo stat -c '%a %U:%G %n' /opt/warno-web /opt/warno-web/web/images /opt/warno-web/data /opt/warno-web/config.json

# 终检
sudo /usr/local/bin/warno doctor
```

## 7. 常见问题

- **502 Bad Gateway**：`cloudflared` 指向了 8766 但 Nginx 未监听回环 8766，或 `warno-web`
  未在 `127.0.0.1:8765` 运行；检查 `systemctl status cloudflared nginx warno-web`。
- **登录后回跳/掉线**：确认 Nginx 把 `X-Forwarded-Proto https` 传给 `warno-web`，且服务单元
  使用 `TRUST_PROXY=nginx SECURE_COOKIE=1`；Cloudflare 侧 SSL/TLS 模式用 Full (strict)。
- **所有访客 IP 都是 127.0.0.1 或限流失灵**：检查模板的 `set_real_ip_from 127.0.0.1/::1` 与
  `real_ip_header CF-Connecting-IP;`，以及 Nginx 是否编译了 realip 模块（官方包默认带）。
- **升级后页面没变化**：确认 Cloudflare 缓存规则没有缓存 `/`、`/index.html`，并确认源站
  Nginx 模板无 `root .../web/static`、`/` 与 `/index.html` 为 `proxy_pass` +
  `proxy_cache off`。控制台自身另有 `index.html` 禁缓存 + 切回强拉 + 新版界面智能刷新三重保障。
- **WebSocket/SSE 断开**：Tunnel 默认支持 HTTP/2，模板已对 `/api/events` 关闭 Nginx 缓冲并延长
  超时；检查 Cloudflare 侧是否开启了会缓冲响应的 Transform Rule。
