# 案例 A：无域名公网 IP HTTPS（Let's Encrypt shortlived EC-384）

适用：服务器有 **独立公网 IPv4**，没有域名（或不想维护域名解析），希望直接用 `https://<YOUR_PUBLIC_IP>/` 访问 Web 控制台。

原理：Let's Encrypt 已支持基于 HTTP-01 的 **公网 IP 证书**，使用 `shortlived` 证书配置（有效期约 160 小时，即约 6-7 天），签发算法为 **EC-384**。因为有效期很短，本案例配套了每 12 小时检查一次的 `warno-cert-check.timer`，当证书剩余不足 72 小时时强制调用 `acme.sh --cron --force` 续期，并 `nginx -t && systemctl reload nginx`。

> 本案例中的 `<YOUR_PUBLIC_IP>`、`<YOUR_EMAIL>` 请全部替换为真实值。脚本 `warno-cert-check.sh` 里使用 `YOUR_PUBLIC_IP`（不带尖括号）作为占位符，也请替换，或设置环境变量 `WARNO_CERT_DOMAIN`。

## 0. 前置条件

- 已部署至少 `agent` + `web` 三件套；如果尚未部署，先在仓库根目录执行 `sudo bash install.sh fresh` 或 `sudo bash install.sh attach`（按提示确认）。
- 云厂商 **VPC 安全组 / 主机防火墙** 放行入站 `80/tcp`、`443/tcp`；否则 ACME 验证和 HTTPS 都无法从公网访问。
  - UFW 示例（仅在你确认需要时手动执行，三件套安装器不会替你改加固配置）：
    ```bash
    sudo ufw allow 80/tcp
    sudo ufw allow 443/tcp
    sudo ufw status
    ```
- 本机 `nginx` 已安装且运行正常：
  ```bash
  sudo apt-get update
  sudo apt-get install -y nginx openssl curl
  ```

## 1. 准备 80 端口 ACME webroot 与临时 HTTP 站点

```bash
sudo install -d -m 755 /var/www/html/.well-known/acme-challenge
```

先写入一个只用于 ACME 验证与 301 跳转的临时 80 站点（证书签发后再替换为完整模板）：

```bash
sudo tee /etc/nginx/conf.d/warno-acme.conf >/dev/null <<'EOF'
server {
    listen 80;
    listen [::]:80;
    server_name <YOUR_PUBLIC_IP>;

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

> 请把上面 heredoc 中的 `<YOUR_PUBLIC_IP>` 替换为你的公网 IPv4（heredoc 用单引号 `'EOF'` 不会展开变量，需要你先手动替换后再执行，或先用编辑器写入文件）。

> **避坑提示（Debian `nginx-light` 默认站点冲突）**：Debian 的 `nginx-light` 默认会同时加载 `/etc/nginx/conf.d/*.conf` 与 `/etc/nginx/sites-enabled/*`。动手前先检查 `ls -la /etc/nginx/sites-enabled/`，如存在占着 `default_server` 的旧站点（如 `default`），请先备份移除或确认不冲突，防止 ACME HTTP-01 验证撞到默认页报 `reader size limit exceeded`。

## 2. 安装 acme.sh

使用 root 安装（安装到 `/root/.acme.sh`）：

```bash
curl -fsSL https://get.acme.sh | sudo sh -s email=<YOUR_EMAIL>
sudo /root/.acme.sh/acme.sh --version
```

如果已有旧版本，先升级到支持 `--cert-profile shortlived` 的版本（`--certificate-profile` 是等价别名）：

```bash
sudo /root/.acme.sh/acme.sh --upgrade
```

## 3. 签发 Let's Encrypt shortlived EC-384 公网 IP 证书

```bash
sudo /root/.acme.sh/acme.sh --issue \
  --server letsencrypt \
  --cert-profile shortlived \
  --days 3 \
  --keylength ec-384 \
  -d <YOUR_PUBLIC_IP> \
  --webroot /var/www/html
```

说明：

- `--server letsencrypt` 指定 Let's Encrypt；
- `--cert-profile shortlived` + `--days 3`：IP 证书必须用 shortlived 配置，有效期约 160h，acme.sh 会在剩余约 3 天时安排续期（`--certificate-profile` 是等价别名，写法二选一即可）；
- `--keylength ec-384`：EC-384；
- 成功后会生成 `/root/.acme.sh/<YOUR_PUBLIC_IP>_ecc/` 目录。

## 4. 部署证书文件并切换到完整 443 HTTPS 配置

把证书安装到 `/etc/nginx/ssl/`（该目录已约定被本案例 Nginx 模板引用）：

```bash
sudo install -d -m 750 /etc/nginx/ssl
sudo /root/.acme.sh/acme.sh --install-cert -d <YOUR_PUBLIC_IP> --ecc \
  --fullchain-file /etc/nginx/ssl/warno-ip.fullchain.pem \
  --key-file /etc/nginx/ssl/warno-ip.key \
  --reloadcmd "systemctl reload nginx"
sudo chmod 600 /etc/nginx/ssl/warno-ip.key
sudo chmod 644 /etc/nginx/ssl/warno-ip.fullchain.pem
```

确认 Web 已按 HTTPS 场景安装（`TRUST_PROXY=nginx`、`SECURE_COOKIE=1` 为 `install_web.sh` 默认值；如果你之前用了别的值，重新执行一次即可，已有 `config.json` 与 `data/` 不会被覆盖）：

```bash
sudo bash web/install_web.sh --yes
```

替换临时配置为完整模板，并替换占位符：

```bash
sudo rm -f /etc/nginx/conf.d/warno-acme.conf
sudo cp deploy/examples/01-no-domain-ip-https/nginx-warno-https-ip.conf.example /etc/nginx/conf.d/warno.conf
# 替换 <YOUR_PUBLIC_IP>（请确认替换成你的公网 IPv4）
sudo sed -i 's/<YOUR_PUBLIC_IP>/你的公网IPv4/g' /etc/nginx/conf.d/warno.conf
sudo nginx -t && sudo systemctl reload nginx
```

模板要点：

- 80 端口只保留 `/.well-known/acme-challenge/`，其余请求全部 `301` 到 HTTPS；
- 443 端口启用 TLS 1.2/1.3 与 HTTP/2；
- HSTS `max-age=604800`；
- `/images/`、`/assets/` 走磁盘 `alias` 零拷贝直出，不经过 Python 后端；
- `/api/events` SSE 关闭代理缓冲；
- 登录与改密接口按来源 IP 限流 `5r/m`（`burst=5 nodelay`，超限返回 429）；
- 隐藏文件（如 `.git`、`.env`）直接 `444` 断开。

## 5. 安装 12h 自动续期 timer

```bash
sudo cp deploy/examples/01-no-domain-ip-https/warno-cert-check.sh /usr/local/sbin/warno-cert-check.sh
sudo chmod 755 /usr/local/sbin/warno-cert-check.sh
# 替换脚本中的 YOUR_PUBLIC_IP 占位符（或稍后用 systemd Environment 设置 WARNO_CERT_DOMAIN）
sudo sed -i 's/YOUR_PUBLIC_IP/你的公网IPv4/g' /usr/local/sbin/warno-cert-check.sh

sudo cp deploy/examples/01-no-domain-ip-https/warno-cert-check.service /etc/systemd/system/warno-cert-check.service
sudo cp deploy/examples/01-no-domain-ip-https/warno-cert-check.timer /etc/systemd/system/warno-cert-check.timer
sudo systemctl daemon-reload
sudo systemctl enable --now warno-cert-check.timer

# 查看下一次触发时间
systemctl list-timers --all | grep warno-cert-check
# 立即手动跑一次验收（证书还充足时应输出“跳过续期”并返回 0）
sudo systemctl start warno-cert-check.service
sudo journalctl -u warno-cert-check.service -n 30 --no-pager
```

脚本逻辑：读取 `/etc/nginx/ssl/warno-ip.fullchain.pem`（若不存在则回退到 acme.sh 目录的 `fullchain.cer`），用 `openssl x509 -noout -enddate` 计算剩余小时数；剩余 `< 72h` 时执行 `acme.sh --cron --force`，随后执行 `nginx -t && systemctl reload nginx`。Timer 每 12 小时（00:15 / 12:15，带最多 300 秒随机延迟）触发一次。

## 6. 公网严格 CA 验收命令（不要加 `-k`）

以下命令应能通过系统 CA 校验并返回 HTTP/2 与 200：

```bash
# 1) 健康检查（严格校验证书与主机名/IP SAN）
curl -fsS https://<YOUR_PUBLIC_IP>/api/health

# 2) 查看 HTTP 状态码、HTTP 版本与 TLS 校验结果（0 表示校验通过）
curl -sS -o /dev/null -w 'http_code=%{http_code} http_version=%{http_version} ssl_verify=%{ssl_verify_result}\n' \
  https://<YOUR_PUBLIC_IP>/api/health

# 3) 查看响应头中的 HTTP/2 与 HSTS
curl -fsSI --http2 https://<YOUR_PUBLIC_IP>/ | sed -n '1,20p'

# 4) 用系统 CA 严格验证证书链
echo | openssl s_client -connect <YOUR_PUBLIC_IP>:443 -servername <YOUR_PUBLIC_IP> \
  -verify_return_error -CAfile /etc/ssl/certs/ca-certificates.crt 2>/dev/null \
  | openssl x509 -noout -issuer -subject -dates -ext subjectAltName

# 5) HTTP 应 301 跳转到 HTTPS
curl -sSI http://<YOUR_PUBLIC_IP>/ | sed -n '1,5p'

# 6) SSE 不应被 Nginx 缓冲（查看响应头，且应保持长连接）
curl -sSI --max-time 3 https://<YOUR_PUBLIC_IP>/api/events | sed -n '1,15p'
```

预期：`ssl_verify=0`、`http_version=2`、证书 Issuer 为 Let's Encrypt、`subjectAltName` 包含 `IP Address:<YOUR_PUBLIC_IP>`、`notAfter` 在未来约 6-7 天内，`warno-cert-check.timer` 处于 active 状态。

## 7. 故障排查

- `acme.sh --issue` 报 80 端口验证失败：确认云安全组/UFW 放行 80、Nginx 正在监听 80、`http://<YOUR_PUBLIC_IP>/.well-known/acme-challenge/test` 能命中 404（而不是被 301 或跳转到别处）。
- `nginx -t` 报证书文件不存在：确认已执行 `--install-cert` 且路径与模板一致。
- 浏览器能打开但登录后立刻掉登录：确认是通过 `https://` 访问，且服务单元带 `--secure-cookie`（`SECURE_COOKIE=1`）；用 HTTP 访问时 Secure Cookie 不会被发送。
- 续期失败：先手动执行 `sudo /usr/local/sbin/warno-cert-check.sh` 看输出；shortlived 证书重新签发有频率限制，若返回“尚未到续期窗口”，等待下一个 12h 周期即可，不要反复手动强制签发。
