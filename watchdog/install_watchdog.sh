#!/usr/bin/env bash
# ============================================================
# WARNO 看门狗 v2.2 —— 一键安装为 systemd 服务（Debian / Ubuntu）
#
# 前置要求：本机已安装并运行 warno-agent 采集器（/etc/warno_agent.env 存在）
#
# 用法：
#   sudo bash install_watchdog.sh                    # 默认安全模式：仅告警不重启（ALERT_ONLY=1）
#   sudo bash install_watchdog.sh --enable-restart   # 启用空房卡死自动重启（ALERT_ONLY=0）
# ============================================================
set -euo pipefail

if [ "$(id -u)" -ne 0 ]; then
  echo "需要 root 权限，正在通过 sudo 重新执行..."
  exec sudo bash "$0" "$@"
fi

ALERT_ONLY=1
for a in "$@"; do
  case "$a" in
    --enable-restart|--auto-restart) ALERT_ONLY=0 ;;
    --alert-only) ALERT_ONLY=1 ;;
  esac
done

SRC_DIR="$(cd "$(dirname "$0")" && pwd)"
SRC_SCRIPT="$SRC_DIR/warno_watchdog.sh"
INSTALL_DIR="/opt/warno_watchdog"
ENV_FILE="/etc/warno_watchdog.env"
SERVICE_FILE="/etc/systemd/system/warno-watchdog.service"

if ! command -v docker >/dev/null 2>&1; then
  echo "✗ 未找到 docker 命令，请先安装 Docker。"
  exit 1
fi
if ! command -v python3 >/dev/null 2>&1; then
  echo "✗ 未找到 python3 命令，请先安装 Python 3。"
  exit 1
fi
if [ ! -f "$SRC_SCRIPT" ]; then
  echo "✗ 找不到 $SRC_SCRIPT。"
  exit 1
fi
if [ ! -f /etc/warno_agent.env ]; then
  echo "! 提示：未检测到 /etc/warno_agent.env，请先安装 warno-agent 采集器；看门狗在采集器未就绪前只会降级告警、不会重启任何房间。"
fi

mkdir -p "$INSTALL_DIR" /var/lib/warno-watchdog
install -m 755 "$SRC_SCRIPT" "$INSTALL_DIR/warno_watchdog.sh"

if [ ! -f "$ENV_FILE" ]; then
  cat > "$ENV_FILE" <<EOF
# WARNO 看门狗配置文件（修改后执行 systemctl restart warno-watchdog 生效）
# 1 = 仅告警不重启（推荐首日观察）；0 = 确认空房卡死后自动重启
ALERT_ONLY=$ALERT_ONLY
STALE_MIN=10
RCON_STALE_SEC=120
SECOND_WAIT=60
CHECK_INTERVAL=60
COOLDOWN=1800
DAILY_MAX=5
# 优先向本机采集器发现容器；兜底前缀匹配名
DISCOVER_FROM_AGENT=1
NAME_PREFIX=warno-server
EOF
  chmod 600 "$ENV_FILE"
  echo "✓ 已生成配置 $ENV_FILE（ALERT_ONLY=$ALERT_ONLY）"
else
  if grep -q '^ALERT_ONLY=' "$ENV_FILE"; then
    sed -i "s/^ALERT_ONLY=.*/ALERT_ONLY=$ALERT_ONLY/" "$ENV_FILE"
  else
    printf '\nALERT_ONLY=%s\n' "$ALERT_ONLY" >> "$ENV_FILE"
  fi
  echo "✓ 已保留现有配置 $ENV_FILE 并更新 ALERT_ONLY=$ALERT_ONLY"
fi

cat > "$SERVICE_FILE" <<'EOF'
[Unit]
Description=WARNO Watchdog v2.2 (collector-driven stuck detection, empty-room restart only)
After=docker.service warno-agent.service
Requires=docker.service

[Service]
Type=simple
EnvironmentFile=-/etc/warno_watchdog.env
ExecStart=/opt/warno_watchdog/warno_watchdog.sh
Restart=always
RestartSec=10

[Install]
WantedBy=multi-user.target
EOF

systemctl daemon-reload
systemctl enable warno-watchdog >/dev/null 2>&1
systemctl restart warno-watchdog
sleep 2

echo
echo "============================================"
echo "  WARNO 看门狗 v2.2 安装完成"
echo "============================================"
systemctl --no-pager --lines=0 status warno-watchdog 2>/dev/null | head -6 || true
echo
echo "  当前模式：ALERT_ONLY=$ALERT_ONLY（1=仅告警，0=允许空房卡死重启）"
echo "  配置文件：$ENV_FILE"
echo "  查看日志：journalctl -u warno-watchdog -f"
echo "  切换重启：修改 $ENV_FILE 中 ALERT_ONLY=0 后运行 systemctl restart warno-watchdog"
echo "  卸载命令：sudo systemctl disable --now warno-watchdog && sudo rm -rf $INSTALL_DIR $SERVICE_FILE $ENV_FILE /var/lib/warno-watchdog && sudo systemctl daemon-reload"
