# 案例 A：无域名公网 IP HTTPS（Let's Encrypt shortlived EC-384）

适合**只有公网 IPv4、没有域名**的服务器。证书由 Let's Encrypt 的 `shortlived` 配置签发：
ECDSA P-384、有效期约 **3 天**，需要每 **12 小时**检查续期一次（剩余有效期 < 72 小时即续）。
配套 Nginx 模板见 [nginx-warno-https-ip.conf.example](nginx-warno-https-ip.conf.example)。

> 把下面所有 `<YOUR_PUBLIC_IP>`、`<YOUR_EMAIL>` 替换成你的值。示例 IP
> `203.0.113.10` 仅作文档占位。

---

## 1. 前置条件

- 已放行安全组/防火墙的 **TCP 80 与 443**（80 仅用于 ACME HTTP-01 验证，其余 301 到 HTTPS）。
- 已部署纯 Rust 2.0 控制台，`warno-web` 监听 `127.0.0.1:8765`。
  若尚未部署，可用统一脚本（已有房间配置不会被覆盖，中途会要求确认）：

```bash
sudo TRUST_PROXY=nginx SECURE_COOKIE=1 bash install.sh attach
```

- 安装 Nginx 与 acme.sh（示例用 root 安装到 `/root/.acme.sh`）：

```bash
sudo apt-get update
sudo apt-get install -y nginx curl socat openssl
curl -fsSL https://get.acme.sh | sudo sh -s email="<YOUR_EMAIL>"
sudo /root/.acme.sh/acme.sh --set-default-ca --server letsencrypt
```

> `<YOUR_EMAIL>` 必须换成你的真实邮箱占位替换；教程/仓库中不得保留任何真实邮箱。

## 2. 先用 80 端口签发 IP 证书（shortlived EC-384，3 天）

创建 ACME webroot，并确保 80 端口暂时不被“整站跳转 HTTPS”或其他服务占用：

```bash
sudo mkdir -p /var/www/html/.well-known/acme-challenge

sudo /root/.acme.sh/acme.sh --issue \
  -d <YOUR_PUBLIC_IP> \
  --webroot /var/www/html \
  --cert-profile shortlived \
  --days 3 \
  --keylength ec-384 \
  --server letsencrypt
```

确认签发成功（检查证书有效期约 3 天、公钥为 EC P-384）：

```bash
sudo /root/.acme.sh/acme.sh --list
sudo openssl x509 -in /root/.acme.sh/<YOUR_PUBLIC_IP>_ecc/fullchain.cer -noout -dates -text | grep -E "Not Before|Not After|Public Key Algorithm|ASN1 OID"
```

## 3. 安装证书到 Nginx 目录

```bash
sudo mkdir -p /etc/nginx/ssl
sudo /root/.acme.sh/acme.sh --install-cert -d <YOUR_PUBLIC_IP> --ecc \
  --fullchain-file /etc/nginx/ssl/warno-ip.fullchain.pem \
  --key-file       /etc/nginx/ssl/warno-ip.key \
  --reloadcmd      "systemctl reload nginx"
sudo chmod 600 /etc/nginx/ssl/warno-ip.key
```

`install-cert` 会写入续期配置，之后 acme.sh 每次续期成功都会自动执行 `reloadcmd`。

## 4. 配置 Nginx 并校验

```bash
sudo cp deploy/examples/01-no-domain-ip-https/nginx-warno-https-ip.conf.example /etc/nginx/conf.d/warno.conf
# 用编辑器打开 /etc/nginx/conf.d/warno.conf，把全部 <YOUR_PUBLIC_IP> 替换成你的公网 IPv4，
# 核对证书路径 /etc/nginx/ssl/warno-ip.fullchain.pem 与 key 后加载：
sudo nginx -t && sudo systemctl reload nginx
```

> `203.0.113.10` 只是文档示例地址，不要把它写进真实配置。

> 模板说明：仅 `/images/` 由 Nginx 磁盘零拷贝直出（`/opt/warno-web` 需 `0751`）；
> `/`、`/index.html`、`/assets/` 与 `/api/` 全部反代给 `warno-web`（Rust 2.0 前端已内嵌
> 二进制，磁盘上没有 `web/static`）。`/` 与 `/index.html` 已 `proxy_cache off`，由
> `warno-web` 输出 `Cache-Control: no-store, no-cache, must-revalidate`，避免升级后看到旧页面。

## 5. 每 12 小时自动续期（3 天短证书必须）

本案例目录附带续期检查脚本/定时器示例（若为 systemd timer，请把示例中的
`<YOUR_PUBLIC_IP>` 或邮箱占位替换后复制到 `/etc/systemd/system/`）。也可以直接用 cron：

```bash
sudo crontab -l 2>/dev/null | { cat; echo "0 */12 * * * /root/.acme.sh/acme.sh --cron --home /root/.acme.sh >/dev/null 2>&1"; } | sudo crontab -
```

- 12 小时一轮，acme.sh 会自动判断剩余有效期；`shortlived` 剩余 < 72 小时即触发续期。
- 续期成功后自动 `systemctl reload nginx`。
- 建议在控制台 `warno doctor` 与外部监控中同时观察证书到期时间。

## 6. 验收（严格 TLS 校验）

```bash
# 1) HTTP 自动跳转 HTTPS（80 上 ACME 路径除外）
curl -sSI http://<YOUR_PUBLIC_IP>/ | head -n 5

# 2) 严格校验证书链与主机名（不要加 -k）
curl -fsS --tlsv1.2 https://<YOUR_PUBLIC_IP>/ | head -n 5
curl -fsS https://<YOUR_PUBLIC_IP>/api/health

# 3) 查看实际下发的证书与到期时间
openssl s_client -connect <YOUR_PUBLIC_IP>:443 -servername <YOUR_PUBLIC_IP> </dev/null 2>/dev/null \
  | openssl x509 -noout -subject -issuer -dates -ext subjectAltName

# 4) 图片零拷贝直出与权限
curl -sSI https://<YOUR_PUBLIC_IP>/images/ | head -n 5
sudo stat -c '%a %U:%G %n' /opt/warno-web /opt/warno-web/web/images /opt/warno-web/data /opt/warno-web/config.json

# 5) 服务体检
sudo /usr/local/bin/warno doctor
```

预期：首页/API 返回 200，`/images/` 返回 404 或目录禁止（不应能列目录），
`/opt/warno-web` 为 `751`，`data` 为 `700`，`config.json` 为 `600`。

## 7. 常见问题

- **证书签发失败**：确认 80 端口公网可达、`/var/www/html/.well-known/acme-challenge/`
  可被外部访问；如果已有 Nginx 站点占用了 80，请先让 `/.well-known/` 指向该 webroot。
- **浏览器提示不安全**：IP 证书必须用严格校验测试（不要 `curl -k`）；确认系统时间正确、
  已放行 443，且证书包含当前公网 IP 的 SAN。
- **续期没生效**：检查 `acme.sh --list` 的 Next Renew Time、cron 是否在跑、`reloadcmd` 是否
  成功；`shortlived` 证书生命周期短，务必保证 12 小时检查一次。
- **升级后看到旧页面**：确认 Nginx 使用的是本案例最新模板（无 `root .../web/static`，
  `/` 与 `/index.html` 是 `proxy_pass` 且 `proxy_cache off`）。
- **登录无限 401/429**：检查 Nginx 是否用 `X-Forwarded-For` 还原真实 IP，以及 `warno-web`
  是否以 `TRUST_PROXY=nginx` 运行。
