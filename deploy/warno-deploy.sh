#!/usr/bin/env bash
# ============================================================
# WARNO 通用一键开服脚本 v0.4.2（Debian / Ubuntu，含 NAT 云主机）
#
# 子命令：
#   check     只读体检（红绿灯报告）
#   deploy    创建 / 重建房间（默认交互向导，可 --yes / --dry-run）
#   firewall  仅配置 UFW（绝不放行 RCON 端口）
#   swap      仅创建 2G /swapfile（vm.swappiness=10）
#   status    查看当前部署状态
#   uninstall 停止并删除本脚本管理的容器（保留配置文件）
#
# 通用选项：--dry-run  --yes / -y  --help / -h
#
# 修复旧版开服坑：
#   1. 默认镜像使用官方 eugensystems/warno:latest；
#   2. 生成官方正统 maps.txt（每行裸地图代号，不使用 key=value 格式）；
#   3. banned_clients.ini 生成纯空文件（绝不写任何注释，严防 BUG-015）；
#   4. 默认房名 WARNO Room N - 10vs10，交互输入禁止方括号；
#   5. UFW 只放行 SSH + 游戏端口 + 可选 Web，不放行 RCON；
#   6. 自动探测公网 IP（不把 NAT 内网 IP 写入 EXPOSEDIP），配置日志轮转、
#      journald 限额，低内存无 Swap 时自动建 2G /swapfile；
#   7. 不内嵌旧看门狗/采集器，部署完成后提示运行包内脚本；
#   8. 永不覆盖已存在的 variables.ini / maps.txt / banned_clients.ini /
#      admins.ini / login.ini；重建容器前检查在线人数防误杀。
#   9. v0.4.1 防呆：ServerName 含 = 或双引号时自动套双引号并转义内部引号；
#      新建 variables.ini 显式关闭 AI（AutoFillAI/NbIA/CoopVsAI=0）；
#      支持 LOCK_MAP（新建房间固定单图：MapRotationType=0 + Map= + 单行 maps.txt）。
#  10. v0.4.2：新建 variables.ini 默认加入 LoadingTimeMax = 120、
#      InverseSpawnPoints = 0、MustRandomizeStartingPoints = 1（已有文件绝不覆盖）。
# ============================================================
set -Eeuo pipefail

VERSION="0.4.2"
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

IMAGE="${IMAGE:-eugensystems/warno:latest}"
BASE_DIR="${BASE_DIR:-/root/warno-server}"
NAME_PREFIX="${NAME_PREFIX:-warno-server}"
SERVERS="${SERVERS:-2}"
GAME_PORT_START="${GAME_PORT_START:-13128}"
RCON_PORT="${RCON_PORT:-27725}"
ENABLE_WEB="${ENABLE_WEB:-0}"
EXPOSEDIP="${EXPOSEDIP:-}"
EUGEN_LOGIN="${EUGEN_LOGIN:-}"
EUGEN_DEDICATED_KEY="${EUGEN_DEDICATED_KEY:-}"
FORCE_RECREATE="${FORCE_RECREATE:-0}"
SKIP_FIREWALL="${SKIP_FIREWALL:-0}"
LOCK_MAP="${LOCK_MAP:-}"
DOCKER_DAEMON_JSON="${DOCKER_DAEMON_JSON:-/etc/docker/daemon.json}"
JOURNALD_CONF="${JOURNALD_CONF:-/etc/systemd/journald.conf.d/warno-limit.conf}"

DRY_RUN=0
ASSUME_YES=0
ACTION=""
LOGIN_PROMPTED=0
declare -a ROOM_NAMES=()

# 10 张常见 10v10 官图（Conquest）场景代号，每行一张，供 maps.txt 使用
MAPS_TXT_CONTENT='_3x3_Airport_10vs10_CONQ
_3x3_Cyrus_10vs10_CONQ
_3x3_DangerHills_10vs10_CONQ
_3x3_Valley_10vs10_CONQ
_3x3_Volcano_10vs10_CONQ
_3x3_UrbanFrontlines_10vs10_CONQ
_3x3_TwinCities_10vs10_CONQ
_3x3_TripleStrike_10vs10_CONQ
_3x3_Surrounded_10vs10_CONQ
_3x3_Stoneware_10vs10_CONQ
'

if [ -t 1 ] && [ -z "${NO_COLOR:-}" ]; then
  C_RESET=$'\033[0m'
  C_GREEN=$'\033[32m'
  C_YELLOW=$'\033[33m'
  C_RED=$'\033[31m'
  C_CYAN=$'\033[36m'
else
  C_RESET=""
  C_GREEN=""
  C_YELLOW=""
  C_RED=""
  C_CYAN=""
fi

say()  { printf '%s%s%s\n' "$C_CYAN" "$*" "$C_RESET"; }
info() { printf '%s[INFO]%s %s\n' "$C_CYAN" "$C_RESET" "$*"; }
ok()   { printf '%s[OK]%s %s\n' "$C_GREEN" "$C_RESET" "$*"; }
warn() { printf '%s[WARN]%s %s\n' "$C_YELLOW" "$C_RESET" "$*" >&2; }
err()  { printf '%s[FAIL]%s %s\n' "$C_RED" "$C_RESET" "$*" >&2; }
die()  { err "$*"; exit 1; }

usage() {
  cat <<'EOF'
WARNO 通用一键开服脚本 v0.4.2

用法：
  sudo bash deploy/warno-deploy.sh [子命令] [--dry-run] [--yes]

子命令：
  check     只读体检（红绿灯报告）
  deploy    部署 / 重建房间（默认交互向导）
  firewall  仅配置 UFW（只放行 SSH + 游戏端口 + 可选 Web，绝不放行 RCON）
  swap      创建 / 启用 2G /swapfile 并设置 vm.swappiness=10
  status    查看当前状态
  uninstall 停止并删除本脚本管理的容器（保留配置文件）

选项：
  --dry-run   只打印将执行的操作，不修改系统
  --yes, -y   非交互模式，全部使用默认值 / 环境变量
  --help, -h  显示帮助

常用环境变量：
  IMAGE            默认 eugensystems/warno:latest
  BASE_DIR         宿主机配置根目录，默认 /root/warno-server
  SERVERS          房间数量，默认 2
  GAME_PORT_START  起始游戏端口，默认 13128
  RCON_PORT        容器内 RCON 端口，默认 27725（绝不对外发布）
  EXPOSEDIP        对外公网 IP（留空自动探测；禁止填内网 IP）
  ENABLE_WEB=1     防火墙额外放行 80/443（默认 0）
  EUGEN_LOGIN / EUGEN_DEDICATED_KEY  写入新建的 login.ini
  SKIP_FIREWALL=1  部署时跳过 UFW 配置
  FORCE_RECREATE=1 在线人数未知时仍强制重建/删除容器
  LOCK_MAP         可选：新建房间固定单图（如 _3x3_Airport_10vs10_CONQ），
                   自动写 MapRotationType=0 + Map=<LOCK_MAP>，maps.txt 仅写这一张
EOF
}

have() { command -v "$1" >/dev/null 2>&1; }

format_cmd() {
  local out=() a skip=0
  for a in "$@"; do
    if [ "$skip" -eq 1 ]; then
      out+=("<已隐藏>")
      skip=0
      continue
    fi
    if [ "$a" = "-rcon_password" ]; then
      out+=("$a")
      skip=1
      continue
    fi
    out+=("$a")
  done
  printf '%q ' "${out[@]}"
}

run() {
  if [ "$DRY_RUN" -eq 1 ]; then
    printf '[dry-run] %s\n' "$(format_cmd "$@")"
    return 0
  fi
  "$@"
}

require_root() {
  if [ "$(id -u)" -ne 0 ] && [ "$DRY_RUN" -eq 0 ]; then
    die "该操作需要 root 权限，请使用 sudo 运行（或先加 --dry-run 预览）"
  fi
}

confirm() {
  local prompt="$1" ans=""
  if [ "$ASSUME_YES" -eq 1 ]; then
    return 0
  fi
  if [ ! -t 0 ]; then
    return 1
  fi
  read -r -p "$prompt [y/N] " ans || return 1
  case "$ans" in
    y|Y|yes|YES) return 0 ;;
    *) return 1 ;;
  esac
}

default_room_name() {
  printf 'WARNO Room %s - 10vs10' "$1"
}

validate_room_name() {
  local n="$1"
  [ -n "$n" ] || return 1
  case "$n" in
    *"["*|*"]"*) return 1 ;;
  esac
  # 禁止换行/制表符等控制字符，避免破坏 variables.ini
  case "$n" in
    *$'\n'*|*$'\r'*|*$'\t'*) return 1 ;;
  esac
  return 0
}

# variables.ini 值防呆：含 "=" 或双引号时自动套外层双引号并转义内部双引号，
# 避免 Eugen 报 Fatal error: Line 1: .INI parsing error。
quote_ini_value() {
  local v="$1"
  case "$v" in
    *\"*|*=*)
      v="${v//\"/\\\"}"
      printf '"%s"' "$v"
      ;;
    *)
      printf '%s' "$v"
      ;;
  esac
}

valid_ipv4() {
  local ip="$1" IFS=. o=()
  [[ "$ip" =~ ^([0-9]{1,3}\.){3}[0-9]{1,3}$ ]] || return 1
  read -r -a o <<< "$ip"
  for x in "${o[@]}"; do
    [ "$x" -ge 1 ] 2>/dev/null || { [ "$x" = "0" ] || return 1; }
    [ "$x" -le 255 ] 2>/dev/null || return 1
  done
  return 0
}

is_private_ipv4() {
  local ip="$1"
  case "$ip" in
    10.*|127.*|0.*|255.*|169.254.*|192.168.*) return 0 ;;
    172.1[6-9].*|172.2[0-9].*|172.3[0-1].*) return 0 ;;
    100.6[4-9].*|100.[7-9][0-9].*|100.1[0-1][0-9].*|100.12[0-7].*) return 0 ;;
  esac
  return 1
}

detect_public_ip() {
  local url ip=""
  have curl || return 1
  for url in https://api.ipify.org https://ifconfig.me/ip https://icanhazip.com; do
    ip="$(curl -4fsS --max-time 4 "$url" 2>/dev/null | tr -d '[:space:]' || true)"
    if valid_ipv4 "$ip" && ! is_private_ipv4 "$ip"; then
      printf '%s' "$ip"
      return 0
    fi
  done
  return 1
}

resolve_exposed_ip() {
  local ip="${EXPOSEDIP:-}"
  ip="${ip//[[:space:]]/}"
  if [ -z "$ip" ]; then
    ip="$(detect_public_ip || true)"
  fi
  if [ -n "$ip" ]; then
    if ! valid_ipv4 "$ip" || is_private_ipv4 "$ip"; then
      die "EXPOSEDIP 必须是公网 IPv4（收到非法/内网地址：${ip}）；NAT 云主机绝不能把内网 IP 填进 EXPOSEDIP"
    fi
    EXPOSEDIP="$ip"
    ok "对外公网 IP（EXPOSEDIP）：$EXPOSEDIP"
    return 0
  fi
  if [ -t 0 ] && [ "$ASSUME_YES" -eq 0 ] && [ "$DRY_RUN" -eq 0 ]; then
    while :; do
      read -r -p "自动探测公网 IP 失败，请手动输入公网 IPv4（留空取消）: " ip || true
      [ -n "$ip" ] || die "无法确定公网 IP，已取消"
      if valid_ipv4 "$ip" && ! is_private_ipv4 "$ip"; then
        EXPOSEDIP="$ip"
        ok "对外公网 IP（EXPOSEDIP）：$EXPOSEDIP"
        return 0
      fi
      warn "请输入有效的公网 IPv4（不能是 10/172.16-31/192.168/127/169.254 等内网地址）"
    done
  fi
  if [ "$DRY_RUN" -eq 1 ]; then
    EXPOSEDIP="<自动探测的公网IP>"
    warn "--dry-run：未探测到公网 IP，将以占位符继续演示"
    return 0
  fi
  die "无法自动探测公网 IP；请设置 EXPOSEDIP=<公网 IPv4> 后重试（NAT 云主机不能填内网 IP）"
}

write_file_if_missing() {
  local path="$1" content="$2" mode="${3:-644}"
  if [ -e "$path" ]; then
    info "保留已有文件，不覆盖：$path"
    return 1
  fi
  if [ "$DRY_RUN" -eq 1 ]; then
    info "[dry-run] 将创建 $path（权限 $mode，已存在则跳过）"
    return 0
  fi
  mkdir -p "$(dirname "$path")"
  local tmp="${path}.tmp.$$"
  ( umask 077; printf '%s' "$content" > "$tmp" )
  chmod "$mode" "$tmp"
  if [ -e "$path" ]; then
    rm -f "$tmp"
    info "保留已有文件，不覆盖：$path"
    return 1
  fi
  mv -n "$tmp" "$path"
  if [ -e "$tmp" ]; then rm -f "$tmp"; fi
  ok "已创建 $path"
  return 0
}

write_managed_conf() {
  local path="$1" content="$2"
  if [ -f "$path" ] && [ "$(cat "$path" 2>/dev/null || true)" = "$(printf '%s' "$content")" ]; then
    ok "配置已是最新：$path"
    return 1
  fi
  if [ "$DRY_RUN" -eq 1 ]; then
    info "[dry-run] 将更新 $path"
    return 0
  fi
  mkdir -p "$(dirname "$path")"
  if [ -f "$path" ]; then
    cp -a "$path" "${path}.bak.$VERSION"
  fi
  local tmp="${path}.tmp.$$"
  printf '%s' "$content" > "$tmp"
  mv -f "$tmp" "$path"
  ok "已更新 $path"
  return 0
}

configure_docker_logging() {
  say "== Docker 日志轮转（max-size=50m / max-file=3）=="
  if ! have python3; then
    warn "未找到 python3，无法安全合并 ${DOCKER_DAEMON_JSON}；请手动配置 Docker 日志轮转"
    return 0
  fi
  local result=""
  if ! result="$(python3 - "$DOCKER_DAEMON_JSON" "$DRY_RUN" <<'PY' 2>&1
import json, os, shutil, sys
path, dry = sys.argv[1], sys.argv[2] == "1"
data = {}
if os.path.exists(path):
    try:
        with open(path, "r", encoding="utf-8") as f:
            txt = f.read().strip()
        if txt:
            data = json.loads(txt)
    except Exception as e:
        print("INVALID:%s" % e)
        sys.exit(3)
if not isinstance(data, dict):
    print("INVALID:daemon.json 顶层不是对象")
    sys.exit(3)
changed = False
if data.get("log-driver") != "json-file":
    data["log-driver"] = "json-file"
    changed = True
opts = data.get("log-opts")
if not isinstance(opts, dict):
    opts = {}
if opts.get("max-size") != "50m":
    opts["max-size"] = "50m"
    changed = True
if opts.get("max-file") != "3":
    opts["max-file"] = "3"
    changed = True
if data.get("log-opts") != opts:
    data["log-opts"] = opts
    changed = True
if not changed:
    print("UNCHANGED")
    sys.exit(0)
if dry:
    print("DRYRUN")
    sys.exit(0)
os.makedirs(os.path.dirname(path) or ".", exist_ok=True)
if os.path.exists(path):
    shutil.copy2(path, path + ".bak")
tmp = path + ".tmp"
with open(tmp, "w", encoding="utf-8", newline="\n") as f:
    json.dump(data, f, ensure_ascii=False, indent=2)
    f.write("\n")
os.replace(tmp, path)
print("UPDATED")
PY
)"; then
    case "$result" in
      INVALID:*)
        warn "现有 ${DOCKER_DAEMON_JSON} 无法解析（${result#INVALID:}），未修改；请手动合并日志轮转配置"
        ;;
      *)
        warn "写入 ${DOCKER_DAEMON_JSON} 失败：$result"
        ;;
    esac
    return 0
  fi
  case "$result" in
    UPDATED)
      ok "已写入 ${DOCKER_DAEMON_JSON}"
      local running=0
      if have docker && docker info >/dev/null 2>&1; then
        running="$(docker ps --filter "name=${NAME_PREFIX}" --format '{{.Names}}' 2>/dev/null | wc -l | tr -d ' ')"
        if [ "${running:-0}" -eq 0 ]; then
          if have systemctl; then
            if confirm "需要重启 Docker 使日志轮转生效，现在重启？"; then
              run systemctl restart docker || warn "重启 Docker 失败，请稍后手动重启"
            else
              warn "未重启 Docker；日志轮转将在下次 Docker 重启后生效"
            fi
          else
            warn "没有 systemctl，请手动重启 Docker 使日志轮转生效"
          fi
        else
          warn "检测到 ${running} 个 WARNO 容器正在运行，暂不自动重启 Docker（避免打断房间）；将在下次 Docker 重启后生效"
        fi
      else
        info "Docker 当前未运行或不可用，配置将在 Docker 启动时生效"
      fi
      ;;
    DRYRUN)
      info "[dry-run] 将更新 ${DOCKER_DAEMON_JSON}"
      ;;
    UNCHANGED)
      ok "Docker 日志轮转配置无需修改"
      ;;
    *)
      info "$result"
      ;;
  esac
}

configure_journald_limit() {
  say "== journald 日志限额（1G / 30 天）=="
  local content
  content=$'# WARNO 服务器 journald 日志限额\n[Journal]\nSystemMaxUse=1G\nSystemMaxFileSize=64M\nMaxRetentionSec=30day\n'
  if write_managed_conf "$JOURNALD_CONF" "$content"; then
    if have systemctl; then
      run systemctl restart systemd-journald || warn "重启 systemd-journald 失败，请手动执行：systemctl restart systemd-journald"
    fi
  fi
}

setup_swap() {
  local force="${1:-0}"
  say "== Swap 检查（低内存自动 2G /swapfile，vm.swappiness=10）=="
  local mem_kb=0 swap_kb=0 need=0
  if [ -r /proc/meminfo ]; then
    mem_kb="$(awk '/^MemTotal:/{print $2}' /proc/meminfo 2>/dev/null || echo 0)"
    swap_kb="$(awk '/^SwapTotal:/{print $2}' /proc/meminfo 2>/dev/null || echo 0)"
  fi
  if [ "$force" -eq 1 ]; then
    need=1
  elif [ "${mem_kb:-0}" -le 2097152 ] && [ "${swap_kb:-0}" -eq 0 ]; then
    need=1
  fi
  if [ "$need" -eq 0 ]; then
    if [ "${swap_kb:-0}" -gt 0 ]; then
      ok "已有可用 Swap（${swap_kb} KB），无需创建"
    else
      ok "内存充足（${mem_kb} KB > 2 GiB），无需创建 Swap"
    fi
    return 0
  fi
  if [ "$DRY_RUN" -eq 1 ]; then
    info "[dry-run] 将创建/启用 2G /swapfile（fallocate 或 dd），写入 /etc/fstab 并设置 vm.swappiness=10"
  else
    if [ ! -f /swapfile ] || [ "$(stat -c %s /swapfile 2>/dev/null || echo 0)" -lt 2147483648 ]; then
      if [ -f /swapfile ]; then
        die "/swapfile 已存在但小于 2G，为安全起见不覆盖，请手动检查后再运行"
      fi
      if have fallocate; then
        run fallocate -l 2G /swapfile || run dd if=/dev/zero of=/swapfile bs=1M count=2048 status=none
      else
        run dd if=/dev/zero of=/swapfile bs=1M count=2048 status=none
      fi
      run chmod 600 /swapfile
      run mkswap /swapfile
    else
      run chmod 600 /swapfile
    fi
    if ! swapon --show=NAME --noheadings 2>/dev/null | grep -qx '/swapfile'; then
      run swapon /swapfile || warn "swapon /swapfile 失败（可能已启用或内核不支持）"
    fi
    if ! grep -qE '^[[:space:]]*/swapfile[[:space:]]' /etc/fstab 2>/dev/null; then
      printf '/swapfile none swap sw 0 0\n' >> /etc/fstab
      ok "已写入 /etc/fstab"
    fi
  fi
  local sysctl_conf=$'# WARNO Swap 使用策略\nvm.swappiness=10\n'
  write_managed_conf /etc/sysctl.d/99-warno-swap.conf "$sysctl_conf" || true
  if [ "$DRY_RUN" -eq 0 ]; then
    if have sysctl; then
      sysctl -w vm.swappiness=10 >/dev/null 2>&1 || warn "设置 vm.swappiness=10 失败，请手动执行 sysctl -w vm.swappiness=10"
    fi
  else
    info "[dry-run] 将执行 sysctl -w vm.swappiness=10"
  fi
  ok "Swap 配置完成"
}

detect_ssh_port() {
  local p=""
  if have sshd; then
    p="$(sshd -T 2>/dev/null | awk '$1=="port"{print $2; exit}' || true)"
  fi
  if [ -z "$p" ] && [ -r /etc/ssh/sshd_config ]; then
    p="$(awk 'tolower($1)=="port"{print $2; exit}' /etc/ssh/sshd_config 2>/dev/null || true)"
  fi
  case "$p" in
    ''|*[!0-9]*) p=22 ;;
  esac
  printf '%s' "$p"
}

print_port_plan() {
  local ssh_port="$1" i p
  say "================ 云厂商安全组 / 轻量防火墙端口清单 ================"
  printf '  1) SSH 管理端口：%s/tcp\n' "$ssh_port"
  for ((i=1; i<=SERVERS; i++)); do
    p=$((GAME_PORT_START + i - 1))
    printf '  2) 房间 %s 游戏端口：%s/tcp 与 %s/udp（两者都要放行）\n' "$i" "$p" "$p"
  done
  if [ "${ENABLE_WEB}" = "1" ]; then
    printf '  3) 网页端（可选）：80/tcp、443/tcp\n'
  fi
  printf '%s\n' "  -------------------------------------------------------------"
  printf '%s\n' "  !! 不要放行 RCON 端口（${RCON_PORT}/tcp）!!"
  printf '%s\n' "  !! RCON 只走 Docker 容器内网，由采集器直连；绝不要做公网端口映射 !!"
  printf '%s\n' "  !! Docker 的 iptables 规则会绕过 UFW，映射公网 RCON 等于裸奔 !!"
  say "================================================================"
}

configure_firewall() {
  require_root
  say "== UFW 防火墙配置（只放行 SSH + 游戏端口 + 可选 Web，绝不放行 RCON）=="
  if ! have ufw; then
    if [ "$DRY_RUN" -eq 1 ]; then
      info "[dry-run] 将安装 ufw"
    else
      if have apt-get; then
        apt-get update -y >/dev/null || warn "apt-get update 失败，继续尝试安装"
        DEBIAN_FRONTEND=noninteractive apt-get install -y ufw >/dev/null || die "安装 ufw 失败，请手动安装后重试"
      else
        die "未找到 ufw，且系统没有 apt-get，请手动安装 UFW 后重试"
      fi
    fi
  fi
  local ssh_port i p
  ssh_port="$(detect_ssh_port)"
  ok "检测到 SSH 端口：${ssh_port}/tcp"
  run ufw --force default deny incoming
  run ufw --force default allow outgoing
  run ufw allow "${ssh_port}/tcp"
  for ((i=1; i<=SERVERS; i++)); do
    p=$((GAME_PORT_START + i - 1))
    run ufw allow "${p}/tcp"
    run ufw allow "${p}/udp"
  done
  if [ "${ENABLE_WEB}" = "1" ]; then
    run ufw allow 80/tcp
    run ufw allow 443/tcp
  fi
  # 清掉旧版脚本可能留下的 RCON 放行规则；并显式拒绝 RCON 端口
  if [ "$DRY_RUN" -eq 0 ]; then
    ufw --force delete allow "${RCON_PORT}/tcp" >/dev/null 2>&1 || true
    ufw --force delete allow "${RCON_PORT}/udp" >/dev/null 2>&1 || true
  else
    info "[dry-run] 清理可能存在的 RCON ${RCON_PORT} 放行规则"
  fi
  run ufw deny "${RCON_PORT}/tcp"
  run ufw --force enable
  ok "UFW 已配置（未放行任何 RCON 端口）"
  print_port_plan "$ssh_port"
}

seed_room_settings() {
  local name="$1" dir="$2" room_name="$3"
  say "== 房间 ${name} 配置目录：${dir} =="
  if [ -n "$LOCK_MAP" ]; then
    info "锁定单图模式：LOCK_MAP=${LOCK_MAP}（仅对新建 variables.ini / maps.txt 生效，已有文件绝不覆盖）"
  fi
  if [ "$DRY_RUN" -eq 0 ]; then
    mkdir -p "$dir"
  else
    info "[dry-run] mkdir -p $dir"
  fi

  # 1) variables.ini：存在则绝不覆盖
  local vars="$dir/variables.ini"
  if [ -e "$vars" ]; then
    info "保留已有 variables.ini（绝不覆盖）：$vars"
  else
    local vars_content server_name_value
    server_name_value="$(quote_ini_value "$room_name")"
    if [ -n "$LOCK_MAP" ]; then
      printf -v vars_content 'ServerName = %s\nNbMaxPlayer = 20\nMaxTeamSize = 10\nNbMinPlayer = 1\nGameType = 0\nAutoFillAI = 0\nNbIA = 0\nCoopVsAI = 0\nMapRotationType = 0\nMap = %s\nLoadingTimeMax = 120\nInverseSpawnPoints = 0\nMustRandomizeStartingPoints = 1\n' "$server_name_value" "$LOCK_MAP"
    else
      printf -v vars_content 'ServerName = %s\nNbMaxPlayer = 20\nMaxTeamSize = 10\nNbMinPlayer = 1\nGameType = 0\nAutoFillAI = 0\nNbIA = 0\nCoopVsAI = 0\nMapRotationType = 1\nLoadingTimeMax = 120\nInverseSpawnPoints = 0\nMustRandomizeStartingPoints = 1\n' "$server_name_value"
    fi
    write_file_if_missing "$vars" "$vars_content" 644 || true
  fi

  # 2) maps.txt：官方正统裸地图代号；保留已有 maps.txt，兼容保留旧 maps.ini
  local maps_txt="$dir/maps.txt"
  local maps_ini="$dir/maps.ini"
  if [ -e "$maps_txt" ]; then
    info "保留已有 maps.txt（绝不覆盖）：$maps_txt"
  elif [ -e "$maps_ini" ]; then
    warn "检测到旧版 maps.ini，已保留不覆盖，也不再生成 maps.txt：$maps_ini"
  else
    local maps_content="$MAPS_TXT_CONTENT"
    if [ -n "$LOCK_MAP" ]; then
      maps_content="${LOCK_MAP}"$'\n'
    fi
    write_file_if_missing "$maps_txt" "$maps_content" 644 || true
  fi

  # 3) banned_clients.ini：纯空文件，绝不写任何注释或内容（BUG-015）
  local bans="$dir/banned_clients.ini"
  if [ -e "$bans" ]; then
    info "保留已有 banned_clients.ini（绝不覆盖）：$bans"
  else
    write_file_if_missing "$bans" "" 644 || true
  fi

  # 4) params_for_ai.json：官方容器必填（缺了会段错误 139），存在则绝不覆盖
  local ai_json="$dir/params_for_ai.json"
  if [ -e "$ai_json" ]; then
    info "保留已有 params_for_ai.json（绝不覆盖）：$ai_json"
  else
    local ai_content
    ai_content='{
    "0": [
        {
            "name": "Deck name in the lobby",
            "deckContent": "FhE00IWAvwAABoAAMsACl8ggCGGIBagdCZwHxM6CABAACPeAAAaAAANAAAGgAADQAACAAABAAACMEzBGCZgIgAADIAASkY+NiABHFAAjdAARtwAI2wAEbwACl4AAL/GPBFBSgwAAI2AAEbEAAIA=",
            "iaLevel": 1
        }
    ],
    "1": [
        {
            "name": "Deck name in the lobby",
            "deckContent": "FhF2aUTAjQAADUAAQawAFtoABILE1C9h9wV8fgL9H3oPDSQV4fgeEE1CDBNUxwABMcAATZwAEy4AAMtAADLwACD0fgMJAAShwAExgABMWAAE8gAEXAfcDSAAAUgAAywABEYAACGQAEhwAAF5H3SZQAEhcAAFyIhCDB+AFYAAIA==",
            "iaLevel": 2
        }
    ]
}
'
    write_file_if_missing "$ai_json" "$ai_content" 644 || true
  fi

  # 5) admins.ini：存在则绝不覆盖；缺失时创建空文件 0 字节、无注释
  local admins="$dir/admins.ini"
  if [ -e "$admins" ]; then
    info "保留已有 admins.ini（绝不覆盖）：$admins"
  else
    write_file_if_missing "$admins" "" 644 || true
  fi

  # 5) login.ini：存在则绝不覆盖；缺失时用环境变量/交互输入生成
  local login="$dir/login.ini"
  if [ -e "$login" ]; then
    info "保留已有 login.ini（绝不覆盖）：$login"
  else
    local login_content
    login_content="login=${EUGEN_LOGIN}
dedicated_key=${EUGEN_DEDICATED_KEY}
"
    write_file_if_missing "$login" "$login_content" 600 || true
    if [ -z "$EUGEN_LOGIN" ] || [ -z "$EUGEN_DEDICATED_KEY" ]; then
      warn "login.ini 已生成但 Eugen 登录名 / dedicated_key 为空；请向 Eugen 申请后手动编辑，脚本以后不会覆盖它"
    fi
  fi
}

prepare_eugen_credentials() {
  if [ "$LOGIN_PROMPTED" -eq 1 ]; then return 0; fi
  local need_prompt=0 i name dir login
  for ((i=1; i<=SERVERS; i++)); do
    name="${NAME_PREFIX}${i}"
    dir="${BASE_DIR}/${name}/settings"
    login="${dir}/login.ini"
    if [ ! -e "$login" ] && { [ -z "$EUGEN_LOGIN" ] || [ -z "$EUGEN_DEDICATED_KEY" ]; }; then
      need_prompt=1
      break
    fi
  done
  if [ "$need_prompt" -eq 1 ] && [ -t 0 ] && [ "$ASSUME_YES" -eq 0 ] && [ "$DRY_RUN" -eq 0 ]; then
    info "官方 dedicated server 需要在 login.ini 填写 Eugen 登录名与 dedicated_key（同一对可开最多 5 个房间）"
    if [ -z "$EUGEN_LOGIN" ]; then
      read -r -p "Eugen login（可留空稍后手动编辑）: " EUGEN_LOGIN || true
    fi
    if [ -z "$EUGEN_DEDICATED_KEY" ]; then
      read -r -s -p "Eugen dedicated_key（可留空稍后手动编辑）: " EUGEN_DEDICATED_KEY || true
      printf '\n'
    fi
  fi
  LOGIN_PROMPTED=1
}

container_exists() {
  have docker && docker inspect "$1" >/dev/null 2>&1
}

container_running() {
  have docker && [ "$(docker inspect -f '{{.State.Running}}' "$1" 2>/dev/null || true)" = "true" ]
}

online_players() {
  local name="$1" out=""
  if ! have python3 || [ ! -f "${SCRIPT_DIR}/../agent/warno_agent.py" ]; then
    printf ''
    return 0
  fi
  out="$(python3 - "${SCRIPT_DIR}/../agent" "$name" <<'PY' 2>/dev/null || true
import sys
sys.path.insert(0, sys.argv[1])
try:
    import warno_agent as ag
    cfg = ag.rcon_config(sys.argv[2])
    if not cfg:
        sys.exit(0)
    port, password, host = cfg
    text = ag.rcon_command(port, password, "display_all_clients", timeout=3.0, host=host)
    if text is None:
        sys.exit(0)
    print(len(ag.parse_client_list(text)))
except Exception:
    pass
PY
)"
  printf '%s' "$out"
}

generate_rcon_password() {
  if have openssl; then
    openssl rand -hex 16
  else
    od -An -N16 -tx1 /dev/urandom | tr -d ' \n'
  fi
}

ensure_container() {
  local name="$1" game_port="$2" settings_dir="$3"
  local rcon_pw
  rcon_pw="$(generate_rcon_password)"

  if container_exists "$name"; then
    if container_running "$name"; then
      local players=""
      players="$(online_players "$name" || true)"
      case "$players" in
        ''|*[!0-9]*)
          if [ "$FORCE_RECREATE" != "1" ]; then
            warn "容器 ${name} 在线人数未知（RCON 未就绪或无法查询），为防误杀跳过重建；确认无人后可设 FORCE_RECREATE=1 重试"
            return 0
          fi
          warn "在线人数未知，但已设置 FORCE_RECREATE=1，继续重建 ${name}"
          ;;
        *)
          if [ "$players" -gt 0 ]; then
            warn "容器 ${name} 当前有 ${players} 名玩家在线，跳过重建以防误杀"
            return 0
          fi
          ok "容器 ${name} 在线人数为 0，可安全重建"
          ;;
      esac
    else
      info "容器 ${name} 已停止，将重建"
    fi
    if [ "$DRY_RUN" -eq 1 ]; then
      info "[dry-run] 将删除并重建容器 ${name}"
    else
      docker rm -f "$name" >/dev/null
    fi
  fi

  local cmd=(
    docker run -d
    --name "$name"
    --restart unless-stopped
    --network bridge
    --log-driver json-file
    --log-opt max-size=50m
    --log-opt max-file=3
    -e "EXPOSEDIP=${EXPOSEDIP}"
    -e "EXPOSEDPORT=${game_port}"
    -p "${game_port}:${game_port}/tcp"
    -p "${game_port}:${game_port}/udp"
    --mount "type=bind,src=${settings_dir},target=/server/settings"
    "$IMAGE"
    -rcon_password "$rcon_pw"
    -rcon_port "$RCON_PORT"
  )
  # 注意：绝不发布 RCON 端口；采集器通过容器内网 IP 直连
  run "${cmd[@]}"
}

prepare_room_names() {
  ROOM_NAMES=()
  local i def ans
  for ((i=1; i<=SERVERS; i++)); do
    def="$(default_room_name "$i")"
    if [ -t 0 ] && [ "$ASSUME_YES" -eq 0 ] && [ "$DRY_RUN" -eq 0 ] && [ "${INTERACTIVE_PARAMS:-0}" -eq 1 ]; then
      while :; do
        read -r -p "房间 ${i} 名称 [${def}]: " ans || true
        ans="${ans:-$def}"
        if validate_room_name "$ans"; then
          ROOM_NAMES[i]="$ans"
          break
        fi
        warn "房间名称禁止包含方括号 [ 或 ]，请重新输入"
      done
    else
      if ! validate_room_name "$def"; then
        die "默认房间名不合法：$def"
      fi
      ROOM_NAMES[i]="$def"
    fi
  done
}

interactive_params() {
  if [ "$ASSUME_YES" -eq 1 ] || [ ! -t 0 ] || [ "$DRY_RUN" -eq 1 ]; then
    return 0
  fi
  INTERACTIVE_PARAMS=1
  say "================ WARNO 开服交互向导 ================"
  local ans=""
  read -r -p "房间数量 [${SERVERS}]: " ans || true
  ans="${ans:-$SERVERS}"
  case "$ans" in
    ''|*[!0-9]*) die "房间数量必须是正整数" ;;
  esac
  [ "$ans" -ge 1 ] || die "房间数量必须 >= 1"
  [ "$ans" -le 20 ] || die "房间数量过大（最多 20）"
  SERVERS="$ans"

  ans=""
  read -r -p "起始游戏端口 [${GAME_PORT_START}]: " ans || true
  ans="${ans:-$GAME_PORT_START}"
  case "$ans" in
    ''|*[!0-9]*) die "游戏端口必须是数字" ;;
  esac
  if [ "$ans" -lt 1024 ] || [ "$ans" -gt 65535 ]; then
    die "游戏端口必须在 1024-65535 之间"
  fi
  GAME_PORT_START="$ans"

  ans=""
  read -r -p "是否放行网页端 80/443？[y/N]: " ans || true
  case "$ans" in y|Y|yes|YES) ENABLE_WEB=1 ;; *) ENABLE_WEB=0 ;; esac
  prepare_room_names
}

run_deploy() {
  require_root
  interactive_params
  prepare_room_names
  if ! have docker; then
    if [ "$DRY_RUN" -eq 1 ]; then
      warn "未找到 docker（--dry-run 继续演示）"
    else
      die "未找到 docker，请先安装 Docker Engine 后重试"
    fi
  fi
  if [ "$DRY_RUN" -eq 0 ] && ! have curl; then
    warn "未找到 curl，将无法自动探测公网 IP 与下载镜像（如已设置 EXPOSEDIP 可继续）"
  fi
  say "================ WARNO 一键开服 v${VERSION} ================"
  info "镜像：${IMAGE}"
  info "配置根目录：${BASE_DIR}；房间数：${SERVERS}；起始游戏端口：${GAME_PORT_START}；RCON 容器内端口：${RCON_PORT}（不对外发布）"
  if [ -n "$LOCK_MAP" ]; then
    case "$LOCK_MAP" in
      *$'\n'*|*$'\r'*|*$'\t'*|*" "*) die "LOCK_MAP 不能包含空格、制表符或换行：${LOCK_MAP}" ;;
    esac
    info "锁定单图：${LOCK_MAP}（仅新建房间写 MapRotationType=0 + Map=${LOCK_MAP}，maps.txt 仅此一张）"
  fi

  configure_docker_logging
  configure_journald_limit
  setup_swap 0
  resolve_exposed_ip

  local ssh_port
  ssh_port="$(detect_ssh_port)"
  if [ "${SKIP_FIREWALL}" = "1" ]; then
    warn "已设置 SKIP_FIREWALL=1，跳过 UFW 配置；仍请确保云安全组只放行 SSH 与游戏端口，绝不放行 RCON"
    print_port_plan "$ssh_port"
  else
    configure_firewall
  fi

  prepare_eugen_credentials
  if [ "$DRY_RUN" -eq 0 ] && have docker && docker info >/dev/null 2>&1; then
    if ! docker image inspect "$IMAGE" >/dev/null 2>&1; then
      info "拉取镜像：${IMAGE}"
      if ! run docker pull "$IMAGE"; then
        warn "拉取镜像失败，请检查网络/Docker 配置后重试"
      fi
    fi
  elif [ "$DRY_RUN" -eq 1 ]; then
    info "[dry-run] 如本机无镜像将执行：docker pull ${IMAGE}"
  fi

  local i name dir game_port room_name
  for ((i=1; i<=SERVERS; i++)); do
    name="${NAME_PREFIX}${i}"
    dir="${BASE_DIR}/${name}/settings"
    game_port=$((GAME_PORT_START + i - 1))
    room_name="${ROOM_NAMES[i]}"
    if ! validate_room_name "$room_name"; then
      die "房间 ${i} 名称不合法（禁止包含方括号 [ 或 ]）：${room_name}"
    fi
    seed_room_settings "$name" "$dir" "$room_name"
    ensure_container "$name" "$game_port" "$dir"
  done

  say "================ 部署完成 ================"
  ok "房间配置目录：${BASE_DIR}/${NAME_PREFIX}N/settings"
  print_port_plan "$ssh_port"
  say "下一步（请使用根目录 Rust 2.0 统一安装器 install.sh）："
  printf '  1) 无损接入三件套（采集器/看门狗/网页控制台）：sudo bash install.sh attach\n'
  printf '  2) 纯只读体检与 RCON 暴露排查：sudo /usr/local/bin/warno probe --full\n'
  printf '  3) 一键全身检查：sudo bash install.sh doctor\n'
  printf '  提示：首次部署后请确认各房间 login.ini 已填入 Eugen 登录名与 dedicated_key。\n'
}

check_variables_ini() {
  local vars="$1"
  python3 - "$vars" <<'PY'
import sys

path = sys.argv[1]
issues = []
seen = {}
try:
    with open(path, "r", encoding="utf-8", errors="replace") as f:
        lines = f.readlines()
except OSError as e:
    print("无法读取 variables.ini: %s" % e)
    sys.exit(0)

for idx, raw in enumerate(lines, 1):
    s = raw.strip()
    if not s or s[0] in "#;":
        continue
    if "=" not in s:
        continue
    key, val = s.split("=", 1)
    key = key.strip()
    val = val.strip()
    lk = key.lower()
    seen[lk] = val
    if lk == "servername":
        quoted = False
        if len(val) >= 2 and val.startswith('"') and val.endswith('"'):
            bs = 0
            i = len(val) - 2
            while i >= 1 and val[i] == "\\":
                bs += 1
                i -= 1
            quoted = (bs % 2 == 0)
        if ("=" in val or '"' in val) and not quoted:
            issues.append("第 %d 行 ServerName 含 = 或双引号但未正确加外层引号" % idx)

if seen.get("maprotationtype", "").strip() == "0" and not seen.get("map", "").strip():
    issues.append("MapRotationType=0 但缺少 Map 键")

for item in issues:
    print(item)
PY
}

run_check() {
  local fails=0 warns=0 ssh_port
  say "================ WARNO 部署体检 v${VERSION} ================"
  if [ "$(id -u)" -eq 0 ]; then ok "当前是 root 权限"; else warn "当前非 root，部分只读检查可能受限"; warns=$((warns+1)); fi

  if have docker; then
    if docker info >/dev/null 2>&1; then
      ok "Docker 已安装且正在运行：$(docker --version 2>/dev/null || true)"
    else
      warn "Docker 已安装但服务未运行或当前用户无权限访问"
      warns=$((warns+1))
    fi
  else
    err "未安装 Docker"
    fails=$((fails+1))
  fi
  if have curl; then ok "curl 可用"; else warn "未安装 curl（无法自动探测公网 IP）"; warns=$((warns+1)); fi
  if have python3; then ok "python3 可用：$(python3 --version 2>&1 || true)"; else warn "未安装 python3（采集器与探针需要）"; warns=$((warns+1)); fi

  local mem_kb=0 swap_kb=0
  if [ -r /proc/meminfo ]; then
    mem_kb="$(awk '/^MemTotal:/{print $2}' /proc/meminfo 2>/dev/null || echo 0)"
    swap_kb="$(awk '/^SwapTotal:/{print $2}' /proc/meminfo 2>/dev/null || echo 0)"
  fi
  if [ "${swap_kb:-0}" -gt 0 ]; then
    ok "内存 ${mem_kb} KB，Swap ${swap_kb} KB"
  elif [ "${mem_kb:-0}" -le 2097152 ]; then
    warn "内存 ${mem_kb} KB <= 2 GiB 且无 Swap，建议运行：sudo bash deploy/warno-deploy.sh swap"
    warns=$((warns+1))
  else
    ok "内存 ${mem_kb} KB，无 Swap（内存充足）"
  fi

  local pub_ip=""
  if [ -n "${EXPOSEDIP:-}" ]; then
    pub_ip="$EXPOSEDIP"
  else
    pub_ip="$(detect_public_ip || true)"
  fi
  if [ -n "$pub_ip" ]; then
    if valid_ipv4 "$pub_ip" && ! is_private_ipv4 "$pub_ip"; then
      ok "公网 IP（EXPOSEDIP）：${pub_ip}"
    else
      err "公网 IP 不合法（${pub_ip}）；NAT 云主机严禁把内网 IP 填进 EXPOSEDIP"
      fails=$((fails+1))
    fi
  else
    warn "无法自动探测公网 IP（请设置 EXPOSEDIP 或检查网络）"
    warns=$((warns+1))
  fi

  if [ -f "$DOCKER_DAEMON_JSON" ] && grep -q '"log-driver"[[:space:]]*:[[:space:]]*"json-file"' "$DOCKER_DAEMON_JSON" 2>/dev/null; then
    ok "Docker 日志轮转配置存在"
  else
    warn "Docker 日志轮转尚未配置（deploy 会自动写入 ${DOCKER_DAEMON_JSON}）"
    warns=$((warns+1))
  fi
  if grep -rqE '^[[:space:]]*SystemMaxUse=' /etc/systemd/journald.conf.d/ 2>/dev/null; then
    ok "journald 日志限额配置存在"
  else
    warn "journald 限额配置缺失：${JOURNALD_CONF}"
    warns=$((warns+1))
  fi

  if have ufw; then
    local ufw_out=""
    ufw_out="$(ufw status verbose 2>/dev/null || true)"
    if printf '%s\n' "$ufw_out" | grep -qi 'Status: active'; then
      ok "UFW 已启用"
      if printf '%s\n' "$ufw_out" | grep -E "${RCON_PORT}/(tcp|udp).*ALLOW" >/dev/null 2>&1; then
        err "UFW 存在放行 RCON ${RCON_PORT} 的规则，请立即删除：ufw --force delete allow ${RCON_PORT}/tcp"
        fails=$((fails+1))
      else
        ok "UFW 未放行 RCON 端口 ${RCON_PORT}"
      fi
    else
      warn "UFW 未启用，建议运行：sudo bash deploy/warno-deploy.sh firewall"
      warns=$((warns+1))
    fi
  else
    warn "未安装 ufw"
    warns=$((warns+1))
  fi

  local i name dir game_port
  for ((i=1; i<=SERVERS; i++)); do
    name="${NAME_PREFIX}${i}"
    dir="${BASE_DIR}/${name}/settings"
    game_port=$((GAME_PORT_START + i - 1))
    say "--- 房间 ${i}：${name}（游戏端口 ${game_port} tcp/udp）---"
    if container_exists "$name"; then
      if container_running "$name"; then
        ok "容器运行中：${name}"
        local ports=""
        ports="$(docker port "$name" 2>/dev/null || true)"
        if printf '%s\n' "$ports" | grep -qE "(^|[^0-9])${RCON_PORT}/tcp"; then
          err "容器 ${name} 疑似发布了 RCON 端口，请立即移除 RCON 的 -p 映射"
          fails=$((fails+1))
        else
          ok "容器未发布 RCON 端口（仅游戏端口对外）"
        fi
      else
        warn "容器存在但未运行：${name}"
        warns=$((warns+1))
      fi
    else
      warn "容器不存在：${name}"
      warns=$((warns+1))
    fi
    if [ -d "$dir" ]; then
      local f
      for f in variables.ini maps.txt params_for_ai.json banned_clients.ini admins.ini login.ini; do
        if [ -e "${dir}/${f}" ]; then
          ok "存在 ${f}"
        else
          warn "缺少 ${f}（${dir}/${f}）"
          warns=$((warns+1))
        fi
      done
      if [ -f "${dir}/banned_clients.ini" ] && grep -qE '^[[:space:]]*[#;]' "${dir}/banned_clients.ini" 2>/dev/null; then
        err "banned_clients.ini 含注释行，会导致服务器崩溃（BUG-015）：${dir}/banned_clients.ini"
        fails=$((fails+1))
      fi
      if [ -f "${dir}/maps.txt" ] && grep -q '=' "${dir}/maps.txt" 2>/dev/null; then
        err "maps.txt 不应写 key=value 格式，应为每行裸地图代号：${dir}/maps.txt"
        fails=$((fails+1))
      elif [ -f "${dir}/maps.txt" ]; then
        ok "maps.txt 为裸地图代号格式（$(grep -cve '^[[:space:]]*$' "${dir}/maps.txt" 2>/dev/null || echo 0) 张）"
      fi
      if [ -f "${dir}/variables.ini" ] && grep -E '^[[:space:]]*ServerName[[:space:]]*=' "${dir}/variables.ini" 2>/dev/null | grep -qE '[\[\]]'; then
        err "variables.ini 的 ServerName 含方括号 [ 或 ]，请删除：${dir}/variables.ini"
        fails=$((fails+1))
      fi
      if [ -f "${dir}/variables.ini" ]; then
        local var_issue=""
        while IFS= read -r var_issue; do
          [ -n "$var_issue" ] || continue
          err "variables.ini 存在 INI 解析风险：${var_issue}（${dir}/variables.ini）"
          fails=$((fails+1))
        done < <(check_variables_ini "${dir}/variables.ini" || true)
      fi
    else
      warn "配置目录不存在：${dir}"
      warns=$((warns+1))
    fi
  done

  say "================ 体检摘要：FAIL=${fails} WARN=${warns} ================"
  if command -v warno >/dev/null 2>&1 || [ -x /usr/local/bin/warno ]; then
    info "如需检查 RCON 公网暴露面，请运行：sudo /usr/local/bin/warno probe --full"
  fi
  if [ "$fails" -gt 0 ]; then
    return 1
  fi
  return 0
}

run_status() {
  say "================ WARNO 部署状态 v${VERSION} ================"
  if have docker && docker info >/dev/null 2>&1; then
    say "--- WARNO 容器 ---"
    docker ps -a --filter "name=${NAME_PREFIX}" --format 'table {{.Names}}\t{{.Status}}\t{{.Image}}\t{{.Ports}}' 2>/dev/null || true
  else
    warn "Docker 不可用"
  fi
  local i name dir
  for ((i=1; i<=SERVERS; i++)); do
    name="${NAME_PREFIX}${i}"
    dir="${BASE_DIR}/${name}/settings"
    printf '房间 %s：%s\n' "$i" "$name"
    printf '  配置目录：%s\n' "$dir"
    if [ -d "$dir" ]; then
      ls -l "$dir" 2>/dev/null | tail -n +2 | awk '{print "  " $1 " " $5 " " $9}' || true
    else
      printf '  （目录不存在）\n'
    fi
  done
  if [ -r /proc/meminfo ]; then
    printf '内存/Swap：%s / %s\n' \
      "$(awk '/^MemTotal:/{print $2}' /proc/meminfo) KB" \
      "$(awk '/^SwapTotal:/{print $2}' /proc/meminfo) KB"
  fi
  if have ufw; then
    printf 'UFW：%s\n' "$(ufw status 2>/dev/null | head -n 1 || true)"
  fi
  if [ -f "$DOCKER_DAEMON_JSON" ]; then
    printf 'Docker 日志配置：%s\n' "$(tr '\n' ' ' < "$DOCKER_DAEMON_JSON" | cut -c1-200)"
  fi
  if [ -f "$JOURNALD_CONF" ]; then
    printf 'journald 限额：%s\n' "$(grep -E 'SystemMaxUse|SystemMaxFileSize|MaxRetentionSec' "$JOURNALD_CONF" | tr '\n' ' ')"
  fi
}

run_uninstall() {
  require_root
  say "== 卸载 WARNO 容器（保留配置目录）=="
  if ! container_exists "${NAME_PREFIX}1" && ! (have docker && docker ps -a --format '{{.Names}}' 2>/dev/null | grep -q "^${NAME_PREFIX}"); then
    info "未发现由本脚本管理的容器（${NAME_PREFIX}*）"
  else
    if ! confirm "确定停止并删除所有 ${NAME_PREFIX}* 容器？配置目录会保留"; then
      info "已取消"
      return 0
    fi
    local names=() c players
    if have docker; then
      while IFS= read -r c; do
        [ -n "$c" ] || continue
        case "$c" in
          "${NAME_PREFIX}"*) names+=("$c") ;;
        esac
      done < <(docker ps -a --format '{{.Names}}' 2>/dev/null || true)
    fi
    # 也覆盖尚未创建但按编号命名的容器名
    local i n
    for ((i=1; i<=SERVERS; i++)); do
      n="${NAME_PREFIX}${i}"
      if container_exists "$n"; then
        local found=0
        for c in "${names[@]:-}"; do
          if [ "$c" = "$n" ]; then found=1; fi
        done
        if [ "$found" -eq 0 ]; then names+=("$n"); fi
      fi
    done
    for c in "${names[@]:-}"; do
      [ -n "$c" ] || continue
      if container_running "$c"; then
        players="$(online_players "$c" || true)"
        case "$players" in
          ''|*[!0-9]*)
            if [ "$FORCE_RECREATE" != "1" ]; then
              warn "容器 ${c} 在线人数未知，为防误杀跳过删除；确认无人后可设 FORCE_RECREATE=1 重试"
              continue
            fi
            ;;
          *)
            if [ "$players" -gt 0 ]; then
              warn "容器 ${c} 当前有 ${players} 名玩家在线，跳过删除以防误杀"
              continue
            fi
            ;;
        esac
      fi
      run docker rm -f "$c"
    done
  fi
  ok "容器卸载完成；配置目录保留在 ${BASE_DIR}（未删除任何 variables.ini / maps.txt / banned_clients.ini / admins.ini / login.ini）"
  info "UFW 规则与 Swap 未自动回滚；如需清理请手动处理"
}

interactive_wizard() {
  if [ ! -t 0 ]; then
    usage
    exit 2
  fi
  say "================ WARNO 开服向导 v${VERSION} ================"
  cat <<'EOF'
  1) check     只读体检
  2) deploy    部署 / 重建房间（默认）
  3) firewall  配置 UFW（不放行 RCON）
  4) swap      创建 2G Swap
  5) status    查看状态
  6) uninstall 卸载容器（保留配置）
EOF
  local choice=""
  read -r -p "请选择 [2]: " choice || true
  choice="${choice:-2}"
  case "$choice" in
    1|check) ACTION="check" ;;
    2|deploy) ACTION="deploy" ;;
    3|firewall) ACTION="firewall" ;;
    4|swap) ACTION="swap" ;;
    5|status) ACTION="status" ;;
    6|uninstall) ACTION="uninstall" ;;
    *) die "无效选择：$choice" ;;
  esac
}

main() {
  while [ "$#" -gt 0 ]; do
    case "$1" in
      check|deploy|firewall|swap|status|uninstall)
        if [ -n "$ACTION" ] && [ "$ACTION" != "$1" ]; then
          die "只能指定一个子命令（已有 ${ACTION}，又收到 ${1}）"
        fi
        ACTION="$1"
        shift
        ;;
      --dry-run)
        DRY_RUN=1
        shift
        ;;
      --yes|-y)
        ASSUME_YES=1
        shift
        ;;
      --help|-h)
        usage
        exit 0
        ;;
      *)
        die "未知参数：$1（使用 --help 查看用法）"
        ;;
    esac
  done
  if [ -z "$ACTION" ]; then
    if [ -t 0 ] && [ "$ASSUME_YES" -eq 0 ]; then
      interactive_wizard
    else
      ACTION="deploy"
    fi
  fi
  case "$ACTION" in
    check) run_check ;;
    deploy) run_deploy ;;
    firewall) configure_firewall ;;
    swap) require_root; setup_swap 1 ;;
    status) run_status ;;
    uninstall) run_uninstall ;;
    *) usage; exit 2 ;;
  esac
}

main "$@"
