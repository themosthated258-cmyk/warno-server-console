# 案例 B：域名 + Certbot HTTPS（最标准方案）

适合有域名、希望使用浏览器绿锁的服务器。Certbot 90 天证书自动续期，Nginx 模板见
[nginx-warno-domain.conf.example](nginx-warno-domain.conf.example)。

> 把下面所有 `<YOUR_DOMAIN>`、`<YOUR_EMAIL>` 替换成你的值；示例 `warno.example.com`、
> `203.0.113.10` 仅作占位。

---

## 1. 前置条件

- 域名 A/AAAA 记录已解析到本机（示例：`warno.example.com -> 203.0.113.10`）。
- 安全组/防火墙放行 TCP **80、443**。
- 已部署纯 Rust 2.0 控制台，`warno-web` 监听 `127.0.0.1:8765`。若尚未部署：

```bash
sudo TRUST_PROXY=nginx SECURE_COOKIE=1 bash install.sh attach
```

> `install.sh attach` 会先运行只读 `warno probe --full` 并反复确认，不会覆盖已有房间配置与
> `config.json`。

- 安装 Nginx 与 Certbot：

```bash
sudo apt-get update
sudo apt-get install -y nginx certbot
sudo mkdir -p /var/www/html/.well-known/acme-challenge
```

## 2. 申请证书（webroot 模式，不中断现有站点）

```bash
sudo certbot certonly --webroot \
  -w /var/www/html \
  -d <YOUR_DOMAIN> \
  --email <YOUR_EMAIL> \
  --agree-tos --no-eff-email
```

证书位置：

- `/etc/letsencrypt/live/<YOUR_DOMAIN>/fullchain.pem`
- `/etc/letsencrypt/live/<YOUR_DOMAIN>/privkey.pem`

> 若 80 尚未被 Nginx 占用，也可以让 certbot 临时起 standalone；但 webroot 更适合已有站点且
> 不会打断 80 上的 ACME 路径。申请前请确保 `/.well-known/acme-challenge/` 可公网访问。

## 3. 配置 Nginx

```bash
sudo cp deploy/examples/02-domain-certbot-https/nginx-warno-domain.conf.example /etc/nginx/conf.d/warno.conf
# 用编辑器打开 /etc/nginx/conf.d/warno.conf，把全部 <YOUR_DOMAIN> 替换为真实域名
# （例如你的域名，不要保留示例占位符），再检查证书路径后加载：
sudo nginx -t && sudo systemctl reload nginx
```

> 建议用编辑器手动替换并核对 `ssl_certificate` 与 `server_name`，避免批量替换误改路径。
>
> 模板说明：Rust 2.0 前端（Vue 3）**已内嵌进 `warno` 二进制**，磁盘上不存在
> `/opt/warno-web/web/static`。因此模板只保留 `/images/` 的磁盘零拷贝直出（`alias
> /opt/warno-web/web/images/;`，`/opt/warno-web` 权限 `0751`），并把 `/`、`/index.html` 与
> `/api/` 全部 `proxy_pass` 到 `127.0.0.1:8765`；`/` 与 `/index.html` 已 `proxy_cache off`，
> 由 `warno-web` 统一发 `Cache-Control: no-store, no-cache, must-revalidate` 与哈希资源
> `immutable`，避免升级后 Nginx 缓出旧页面。

## 4. 自动续期

Certbot 的 systemd timer 通常已自带：

```bash
systemctl list-timers 'certbot*'
sudo systemctl enable --now certbot.timer
```

如未配置 reload 钩子，添加 deploy hook，续期后自动重载 Nginx：

```bash
sudo tee /etc/letsencrypt/renewal-hooks/deploy/reload-nginx.sh >/dev/null <<'EOF'
#!/bin/sh
systemctl reload nginx
EOF
sudo chmod +x /etc/letsencrypt/renewal-hooks/deploy/reload-nginx.sh

# 演练续期（不真正申请新证书）
sudo certbot renew --dry-run
```

## 5. 验收

```bash
# HTTP -> HTTPS 跳转（ACME 路径除外）
curl -sSI http://<YOUR_DOMAIN>/ | head -n 5

# 严格 TLS 校验
curl -fsS https://<YOUR_DOMAIN>/ | head -n 5
curl -fsS https://<YOUR_DOMAIN>/api/health

# 证书链、到期时间与 SAN
openssl s_client -connect <YOUR_DOMAIN>:443 -servername <YOUR_DOMAIN> </dev/null 2>/dev/null \
  | openssl x509 -noout -subject -issuer -dates -ext subjectAltName

# 图片直出与权限
curl -sSI https://<YOUR_DOMAIN>/images/ | head -n 5
sudo stat -c '%a %U:%G %n' /opt/warno-web /opt/warno-web/web/images /opt/warno-web/data /opt/warno-web/config.json

# 服务体检
sudo /usr/local/bin/warno doctor
```

## 6. 常见问题

- **certbot 验证失败**：确认域名已解析到本机、80 端口公网可达、安全组放行；检查
  `/var/www/html/.well-known/acme-challenge/` 是否被 Nginx 的跳转规则抢先拦截（模板已用
  `location ^~` 优先匹配 ACME）。
- **首页 404**：检查是否误用了旧版模板中的 `root /opt/warno-web/web/static;`。Rust 2.0 前端
  已内嵌，必须反代 `/` 到 `127.0.0.1:8765`。
- **升级后看到旧界面/旧数据**：清理 Cloudflare/浏览器缓存并确认 Nginx 模板
  `/`、`/index.html` 均为 `proxy_cache off`；控制台本身采用 `index.html` 禁缓存 + 切回强拉 +
  新版界面智能自动刷新三重防旧缓存。
- **登录后立即掉线**：设置 `TRUST_PROXY=nginx SECURE_COOKIE=1` 重新生成服务单元，确认
  `X-Forwarded-Proto` 为 `https`。
