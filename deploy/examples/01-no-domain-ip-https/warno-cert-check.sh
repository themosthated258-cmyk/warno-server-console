#!/usr/bin/env bash
# WARNO 控制器 2.0 — 案例 A：公网 IP shortlived EC-384 证书续期检查
# 安装为 /usr/local/sbin/warno-cert-check.sh，由 warno-cert-check.timer 每 12h 触发。
# 启动前请把下面的 YOUR_PUBLIC_IP 替换为你的公网 IPv4，或通过环境变量 WARNO_CERT_DOMAIN 覆盖。
set -Eeuo pipefail

DOMAIN="${WARNO_CERT_DOMAIN:-YOUR_PUBLIC_IP}"
ACME_HOME="${ACME_HOME:-/root/.acme.sh}"
ACME_SH="${ACME_HOME}/acme.sh"
CERT_DIR="${WARNO_CERT_DIR:-/etc/nginx/ssl}"
FULLCHAIN="${CERT_DIR}/warno-ip.fullchain.pem"
THRESHOLD_HOURS="${CERT_THRESHOLD_HOURS:-72}"

log() {
    printf '[warno-cert-check] %s\n' "$*"
}

if [ "$(id -u)" -ne 0 ]; then
    log "需要 root 权限运行"
    exit 1
fi

if [ -z "$DOMAIN" ] || [ "$DOMAIN" = "YOUR_PUBLIC_IP" ]; then
    log "请先在脚本中把 YOUR_PUBLIC_IP 替换为你的公网 IP（或设置 WARNO_CERT_DOMAIN）"
    exit 1
fi

if [ ! -x "$ACME_SH" ]; then
    log "未找到 acme.sh：$ACME_SH"
    exit 1
fi

CERT_FILE="$FULLCHAIN"
if [ ! -s "$CERT_FILE" ]; then
    CERT_FILE="${ACME_HOME}/${DOMAIN}_ecc/fullchain.cer"
fi
if [ ! -s "$CERT_FILE" ]; then
    log "未找到证书文件：$FULLCHAIN 或 ${ACME_HOME}/${DOMAIN}_ecc/fullchain.cer"
    exit 1
fi

end_date="$(openssl x509 -in "$CERT_FILE" -noout -enddate | sed 's/^notAfter=//')"
end_ts="$(date -d "$end_date" +%s)"
now_ts="$(date +%s)"
left_hours=$(( (end_ts - now_ts) / 3600 ))

log "当前证书：$CERT_FILE"
log "到期时间：$end_date（剩余约 ${left_hours}h，续期阈值 ${THRESHOLD_HOURS}h）"

if [ "$left_hours" -lt "$THRESHOLD_HOURS" ]; then
    log "剩余时间低于阈值，触发：acme.sh --cron --force"
    if ! "$ACME_SH" --home "$ACME_HOME" --cron --force; then
        log "acme.sh --cron --force 返回非零（可能尚未进入允许续期窗口），下一个 12h 周期会重试"
    fi
    if nginx -t; then
        systemctl reload nginx
        log "nginx -t 通过并已 reload"
    else
        log "nginx -t 失败，未执行 reload"
        exit 1
    fi
else
    log "证书仍充足，跳过续期"
fi
