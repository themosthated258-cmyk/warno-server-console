# 案例 B：域名 + Certbot HTTPS

适用：已有域名，且域名的 A/AAAA 记录指向服务器公网 IP；服务器可开放入站 `80/tcp` 与 `443/tcp`。

特点：使用 Certbot（Let's Encrypt）标准 90 天证书，自动续期；443 启用 HTTP/2 + TLS 1.2/1.3，`/images/` 与 `/assets/` 走 Nginx 磁盘零拷贝，Web 服务使用 `TRUST_PROXY=nginx` + `SECURE_COOKIE=1`（即 `--secure-cookie`）。

> 请把 `<YOUR_DOMAIN>`、`<YOUR_EMAIL>` 替换为真实值；不要把证书私钥或账号密码写入仓库。

## 0. 前置条件

1. 域名 DNS 已解析到本机公网 IP（先在本地验证）：

   ```bash
   dig +short <YOUR_DOMAIN> A
   # 应输出你的服务器公网 IPv4
   ```

2. 云安全组与主机防火墙放行 `80/tcp`、`443/tcp`：

   ```bash
   sudo ufw allow 80/tcp
   sudo ufw allow 443/tcp
   sudo ufw status
   ```

3. 已部署三件套（至少 agent + web）。若尚未部署，先在仓库根目录执行 `sudo bash install.sh fresh` 或 `sudo bash install.sh attach`，按提示确认。

4. 安装 Nginx 与 Certbot：

   ```bash
   sudo apt-get update
   sudo apt-get install -y nginx certbot openssl curl
   ```

## 1. 准备 ACME webroot 与临时 80 站点

```bash
sudo install -d -m 755 /var/www/html/.well-known/acme-challenge
```

写入临时 80 站点用于签发证书（签发完成后会替换为完整模板）：

```bash
sudo tee /etc/nginx/conf.d/warno-acme.conf >/dev/null <<'EOF'
server {
    listen 80;
    listen [::]:80;
    server_name <YOUR_DOMAIN>;

    location ^~ /.well-known/acme-challenge/ {
        root /var/www/html;
        default_type "text/plain";
        try_files $uri =404;
    }
    location / {
        return 301 https://$host$request_uri;
    }
}
EOF

sudo nginx -t && sudo systemctl reload nginx
```

## 2. 用 Certbot 签发 90 天证书

```bash
sudo certbot certonly \
  --webroot -w /var/www/html \
  -d <YOUR_DOMAIN> \
  --email <YOUR_EMAIL> \
  --agree-tos --no-eff-email \
  --deploy-hook "systemctl reload nginx"
```

说明：

- 证书保存在 `/etc/letsencrypt/live/<YOUR_DOMAIN>/`（`fullchain.pem` / `privkey.pem`）；
- `--deploy-hook "systemctl reload nginx"` 会在续期成功后自动 reload Nginx（Debian 的 Certbot 包通常已带 `certbot.timer`，每日检查两次）；
- 验证自动续期配置：

  ```bash
  systemctl list-timers --all | grep certbot
  sudo certbot renew --dry-run
  ```

## 3. 启用完整 Nginx HTTPS 模板

```bash
sudo rm -f /etc/nginx/conf.d/warno-acme.conf
sudo cp deploy/examples/02-domain-certbot-https/nginx-warno-domain.conf.example /etc/nginx/conf.d/warno.conf
sudo sed -i 's/<YOUR_DOMAIN>/你的域名/g' /etc/nginx/conf.d/warno.conf
sudo nginx -t && sudo systemctl reload nginx
```

模板特性：

- 80 仅保留 `/.well-known/acme-challenge/`，其余 `301` 到 HTTPS；
- 443：TLS 1.2/1.3 + HTTP/2 + HSTS `max-age=604800`；
- `/images/` 与 `/assets/` 使用 `alias` 磁盘零拷贝直出；
- `/api/events` 关闭代理缓冲（SSE）；
- 登录/改密按 IP 限流 `5r/m`；
- 隐藏文件 `444` 断开。

## 4. 确认 Web 的 `--secure-cookie` 生效

`web/install_web.sh` 默认 `TRUST_PROXY=nginx`、`SECURE_COOKIE=1`。如果你之前改过默认值，重新执行一次即可（已有 `config.json` 与 `data/` 不会被覆盖）：

```bash
sudo TRUST_PROXY=nginx SECURE_COOKIE=1 bash web/install_web.sh --yes
# 确认 systemd 单元里带 --secure-cookie 与 --trust-proxy nginx
systemctl cat warno-web | sed -n '1,40p'
curl -fsS http://127.0.0.1:8765/api/health
```

> `--secure-cookie` 生效后，浏览器必须通过 `https://<YOUR_DOMAIN>` 访问，HTTP 明文访问时浏览器不会发送 Secure Cookie；这是预期安全行为。

## 5. 公网验收

```bash
# 严格 CA 校验（不要加 -k）
curl -fsS https://<YOUR_DOMAIN>/api/health
curl -sS -o /dev/null -w 'http_code=%{http_code} http_version=%{http_version} ssl_verify=%{ssl_verify_result}\n' \
  https://<YOUR_DOMAIN>/api/health
curl -fsSI --http2 https://<YOUR_DOMAIN>/ | sed -n '1,20p'

# 证书信息
echo | openssl s_client -connect <YOUR_DOMAIN>:443 -servername <YOUR_DOMAIN> \
  -verify_return_error -CAfile /etc/ssl/certs/ca-certificates.crt 2>/dev/null \
  | openssl x509 -noout -issuer -subject -dates -ext subjectAltName

# HTTP 应 301 到 HTTPS
curl -sSI http://<YOUR_DOMAIN>/ | sed -n '1,5p'
```

预期：`ssl_verify=0`、`http_version=2`、证书 Issuer 为 Let's Encrypt、有效期约 90 天，Certbot timer 处于 active 状态。

## 6. 故障排查

- 签发失败：确认域名解析已生效、80 端口公网可达、Nginx 正在监听 80，且 webroot 目录对 `www-data` 可读。
- 续期后 Nginx 仍返回旧证书：检查 `/etc/letsencrypt/renewal-hooks/deploy/` 或重新执行带 `--deploy-hook` 的续期配置；也可以手动 `sudo systemctl reload nginx`。
- 登录后掉线：确认使用 HTTPS 访问，且 `systemctl cat warno-web` 中有 `--secure-cookie`。
- 登录接口返回 429：触发 `5r/m` 限流，稍等后再试；不要通过调大限流来掩盖异常登录尝试。
