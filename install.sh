#!/usr/bin/env bash
# ==============================================================================
# WARNO Server Console 2.0 公开分发版 - 纯 Rust 2.0 统一安装/升级/回滚/体检脚本
# 版本: 0.8.1 Beta (0.8.1-beta.2)
#
# 使用方式（请使用 root 或 sudo）:
#   sudo bash install.sh inspect      # 纯只读全盘体检（系统/房间/封禁差异与隐患，零写入）
#   sudo bash install.sh fresh        # 全新空机一条龙部署
#   sudo bash install.sh attach       # 已有老服无损接入三件套（接入前自动备份 + 可选封禁对齐）
#   sudo bash install.sh adopt-bans   # 老服封禁无缝衔接（清洗坏行 + 多房/外部黑名单真并集写入）
#   sudo bash install.sh node         # 仅安装远程从节点 agent + watchdog
#   sudo bash install.sh upgrade      # 安全在线升级 /usr/local/bin/warno
#   sudo bash install.sh rollback     # 一键回滚至最近一次 .bak-* 备份
#   sudo bash install.sh auto-upgrade # 每日凌晨 4 点自动安全升级定时器
#   sudo bash install.sh cleanup-backups # 立即清理过期备份与临时残留（支持 --dry-run）
#   sudo bash install.sh doctor       # 只读体检（零副作用）
#
# 通用选项:
#   --dry-run             仅打印将执行步骤，不改任何文件，无需确认
#   --auto / --yes        仅用于 upgrade 与 auto-upgrade（跳过交互确认）
#   --version <vX.Y.Z>    指定下载/升级的 Release 版本（默认 latest）
#   --bin <path>          指定本地离线 warno 二进制（支持网盘/群发整合包离线安装）
#   --import-bans <file>  adopt-bans / attach 可选导入外部旧封禁名单文件
#   --rooms-dir <dir>     inspect / adopt-bans 可选显式指定房间配置父目录（默认自动从 Docker 发现）
#   --force               upgrade 时即使版本一致也强制重新安装
#   -h, --help            显示帮助
#
# 安全说明:
#   - 在线下载强制使用 SHA256SUMS.txt 校验，校验失败立即退出，绝不覆盖旧二进制。
#   - 二进制更新一律先写同分区临时文件，校验可执行后 mv -f 原子替换并保留 .bak 备份。
#   - fresh / attach / node / adopt-bans / rollback 写操作强制要求人工输入随机 4 位确认码，
#     防止 AI 助手或非交互脚本擅自替用户拍板执行。
#   - upgrade/rollback 只重启 warno-agent / warno-watchdog / warno-web，
#     绝不重启任何 Docker 游戏容器或房间。
# ==============================================================================

set -uo pipefail

VERSION="0.8.1-beta.2"
REPO="themosthated258-cmyk/warno-server-console"
GITHUB_BASE="https://github.com/${REPO}"
LATEST_API="https://api.github.com/repos/${REPO}/releases/latest"
ASSET_NAME="warno-linux-x86_64-musl"

BIN_PATH="/usr/local/bin/warno"
INSTALLER_SELF="/usr/local/sbin/warno-install.sh"
WEB_DIR="/opt/warno-web"
WEB_CONFIG="${WEB_DIR}/config.json"
WEB_DATA="${WEB_DIR}/data"
WEB_DB="${WEB_DATA}/warno_web.db"
WEB_IMAGES="${WEB_DIR}/web/images"
UPGRADE_LOG_FILE="${WARNO_UPGRADE_LOG_FILE:-/var/log/warno-upgrade.log}"
UPGRADE_LOCK_FILE="${WARNO_UPGRADE_LOCK_FILE:-/run/warno-upgrade.lock}"
UPGRADE_TRIGGER_DIR="${WARNO_UPGRADE_TRIGGER_DIR:-/var/lib/warno-upgrade}"
AGENT_META_DIR="/opt/warno_agent"
AGENT_CERT_DIR="/etc/warno_agent"
AGENT_ENV_FILE="/etc/warno_agent.env"
AGENT_CERT_FILE="${AGENT_CERT_DIR}/cert.pem"
AGENT_KEY_FILE="${AGENT_CERT_DIR}/key.pem"
AGENT_PORT="27960"

TMP_STAGE=""
ATOMIC_TMP=""
BAK_TMP=""
STAGED_BIN=""
LAST_BACKUP=""
ORIG_ARGS=()
CONSOLE_SERVICES=()
DOCTOR_FAILS=0
DOCTOR_WARNS=0

if [[ -t 1 ]]; then
  C_RED=$'\033[31m'
  C_GREEN=$'\033[32m'
  C_YELLOW=$'\033[33m'
  C_CYAN=$'\033[36m'
  C_BOLD=$'\033[1m'
  C_DIM=$'\033[2m'
  C_RESET=$'\033[0m'
else
  C_RED=""
  C_GREEN=""
  C_YELLOW=""
  C_CYAN=""
  C_BOLD=""
  C_DIM=""
  C_RESET=""
fi

cleanup() {
  if [[ -n "${TMP_STAGE:-}" && -d "$TMP_STAGE" ]]; then
    rm -rf -- "$TMP_STAGE" 2>/dev/null || true
  fi
  if [[ -n "${ATOMIC_TMP:-}" && -e "$ATOMIC_TMP" ]]; then
    rm -f -- "$ATOMIC_TMP" 2>/dev/null || true
  fi
  if [[ -n "${BAK_TMP:-}" && -e "$BAK_TMP" ]]; then
    rm -f -- "$BAK_TMP" 2>/dev/null || true
  fi
}
trap cleanup EXIT

info() { printf '%s[信息]%s %s\n' "$C_CYAN" "$C_RESET" "$*"; }
ok()   { printf '%s[通过]%s %s\n' "$C_GREEN" "$C_RESET" "$*"; }
warn() { printf '%s[警告]%s %s\n' "$C_YELLOW" "$C_RESET" "$*" >&2; }
rerror() { printf '%s[错误]%s %s\n' "$C_RED$C_BOLD" "$*" "$C_RESET" >&2; }
die()  { rerror "$*"; exit 1; }
step() { printf '\n%s==> %s%s\n' "$C_BOLD$C_CYAN" "$*" "$C_RESET"; }

usage() {
  cat <<EOF
WARNO Server Console 2.0 公开分发版 - 统一安装/升级/回滚/体检脚本 v${VERSION}

用法:
  sudo bash install.sh <子命令> [选项]

子命令:
  inspect       纯只读全盘体检（系统/端口/代理/Docker 房间/封禁差异与坏行/配置隐患，
                零写入零副作用，适合作为 AI 两段式部署的第 1 阶段）
  fresh         全新空机一条龙：开服 + 安装 warno + 部署 agent/watchdog/web
                + 初始化超管 + 可选每日凌晨 4 点自动安全升级 + doctor 终检
  attach        已有老服无损接入三件套：只读体检 → 人工确认 → 自动在各房 settings/backup/
                留存接入前原始基线备份 → 安装三件套 → 可选封禁清洗并集对齐 → doctor 终检
  adopt-bans    老服封禁无缝衔接：先在各房 settings/backup/ 留存原文件备份，再清洗 # 注释
                与超限时间戳（<=2147483647），将多房（含可选外部黑名单）取真并集原子写入各房
  node          远程从节点：只读 probe 确认后仅装 agent + watchdog，
                并打印主控机 config.json 占位对接模板与查看敏感值的命令
  upgrade       安全在线升级 /usr/local/bin/warno（SHA-256 强校验、
                只重启在跑的控制台服务、失败自动回滚、绝不重启游戏容器）
  rollback      一键回滚 /usr/local/bin/warno 至最近一次 .bak-* 备份并重启服务
  auto-upgrade  [enable|disable|status] 开启/关闭/查看每日 04:00 自动升级定时器
  cleanup-backups 清理过期备份与临时残留（7 天留存 / 24 小时零残留，支持 --dry-run）
  doctor        一键只读体检（warno doctor + 服务 + 权限 + 健康检查 + 证书 +
                磁盘/内存/日志轮转，零副作用）

选项:
  --dry-run             仅打印将执行步骤，不改任何文件，无需确认
  --auto, --yes         仅用于 upgrade 与 auto-upgrade，跳过交互确认
  --version <vX.Y.Z>    指定下载/升级的 Release 版本（默认 latest）
  --bin <path>          指定本地离线 warno 二进制（也自动探测脚本同目录的
                        ./warno 或 ./warno-linux-x86_64-musl，用于完全离线安装）
  --import-bans <file>  adopt-bans / attach 可选导入外部旧封禁名单文件
  --rooms-dir <dir>     inspect / adopt-bans 可选指定房间配置父目录（默认自动从 Docker 发现）
  --force               upgrade 时即使版本一致也强制重新安装
  -h, --help            显示本帮助

环境变量（用于 fresh/attach 配置 systemd 服务，可按需覆盖）:
  WEB_PORT=8765
  TRUST_PROXY=local        (cloudflare / local / none / nginx)
  SECURE_COOKIE=1          (1/0；HTTPS 反代请保持 1，纯 SSH 隧道用 0)
  IMAGE_BASE_URL=          (可选：独立图片 CDN 前缀，如 https://img.<YOUR_DOMAIN>)

示例:
  sudo bash install.sh inspect
  sudo bash install.sh fresh
  sudo bash install.sh attach --dry-run
  sudo bash install.sh adopt-bans --dry-run
  sudo bash install.sh adopt-bans --import-bans /path/to/old_bans.ini
  sudo bash install.sh node
  sudo bash install.sh upgrade --auto
  sudo bash install.sh upgrade --version v0.8.1-beta.2
  sudo bash install.sh upgrade --bin ./warno-linux-x86_64-musl
  sudo bash install.sh rollback
  sudo bash install.sh auto-upgrade enable
  sudo bash install.sh auto-upgrade status
  sudo bash install.sh cleanup-backups --dry-run
  sudo bash install.sh doctor
EOF
}

ACTION=""
DRY_RUN=0
ASSUME_YES=0
FORCE=0
TARGET_VERSION="latest"
LOCAL_BIN=""
AUTO_SUB=""
IMPORT_BANS_FILE=""
ROOMS_DIR_OVERRIDE=""
ORIG_ARGS=()

parse_args() {
  while (($#)); do
    case "$1" in
      --dry-run) DRY_RUN=1 ;;
      --auto|--yes) ASSUME_YES=1 ;;
      --force) FORCE=1 ;;
      --version)
        shift
        [[ $# -gt 0 && -n "$1" ]] || die "--version 需要一个版本号，例如 v0.8.1-beta.2"
        TARGET_VERSION="$1"
        ;;
      --version=*)
        TARGET_VERSION="${1#--version=}"
        [[ -n "$TARGET_VERSION" ]] || die "--version 需要一个版本号，例如 v0.8.1-beta.2"
        ;;
      --bin)
        shift
        [[ $# -gt 0 && -n "$1" ]] || die "--bin 需要一个本地二进制路径"
        LOCAL_BIN="$1"
        ;;
      --bin=*)
        LOCAL_BIN="${1#--bin=}"
        [[ -n "$LOCAL_BIN" ]] || die "--bin 需要一个本地二进制路径"
        ;;
      --import-bans)
        shift
        [[ $# -gt 0 && -n "$1" ]] || die "--import-bans 需要一个文件路径"
        IMPORT_BANS_FILE="$1"
        ;;
      --import-bans=*)
        IMPORT_BANS_FILE="${1#--import-bans=}"
        [[ -n "$IMPORT_BANS_FILE" ]] || die "--import-bans 需要一个文件路径"
        ;;
      --rooms-dir)
        shift
        [[ $# -gt 0 && -n "$1" ]] || die "--rooms-dir 需要一个目录路径"
        ROOMS_DIR_OVERRIDE="$1"
        ;;
      --rooms-dir=*)
        ROOMS_DIR_OVERRIDE="${1#--rooms-dir=}"
        [[ -n "$ROOMS_DIR_OVERRIDE" ]] || die "--rooms-dir 需要一个目录路径"
        ;;
      -h|--help)
        usage
        exit 0
        ;;
      -*)
        die "未知选项: $1（使用 --help 查看用法）"
        ;;
      *)
        if [[ -z "$ACTION" ]]; then
          ACTION="$1"
        elif [[ "$ACTION" == "auto-upgrade" && -z "$AUTO_SUB" ]]; then
          AUTO_SUB="$1"
        else
          die "多余的参数: $1（使用 --help 查看用法）"
        fi
        ;;
    esac
    shift
  done

  if [[ -z "$ACTION" ]]; then
    usage
    exit 1
  fi

  case "$ACTION" in
    inspect|fresh|attach|adopt-bans|node|upgrade|rollback|auto-upgrade|cleanup-backups|doctor) ;;
    *) die "未知子命令: $ACTION（使用 --help 查看用法）" ;;
  esac

  if [[ $ASSUME_YES -eq 1 && "$ACTION" != "upgrade" && "$ACTION" != "auto-upgrade" ]]; then
    die "--auto / --yes 仅可用于 upgrade 与 auto-upgrade；fresh/attach/adopt-bans/node/rollback 写操作必须人工输入随机确认码"
  fi

  if [[ "$ACTION" == "auto-upgrade" ]]; then
    case "$AUTO_SUB" in
      ""|enable|disable|status) ;;
      *) die "auto-upgrade 仅支持 enable / disable / status" ;;
    esac
  elif [[ -n "$AUTO_SUB" ]]; then
    die "多余的参数: $AUTO_SUB"
  fi
}

need_root() {
  if [[ $DRY_RUN -eq 1 ]]; then
    return 0
  fi
  if [[ ${EUID:-$(id -u)} -ne 0 ]]; then
    die "请使用 root 运行本脚本（例如: sudo bash $0 $ACTION）"
  fi
}

check_arch() {
  local arch
  arch="$(uname -m 2>/dev/null || echo unknown)"
  case "$arch" in
    x86_64|amd64) ;;
    *) die "当前仅提供 Linux x86_64 静态二进制，检测到架构: $arch" ;;
  esac
}

detect_tty_source() {
  if [[ -t 0 ]]; then
    printf 'stdin'
    return 0
  fi
  if [[ -r /dev/tty && -w /dev/tty ]] && (exec </dev/tty && [[ -t 0 ]]) 2>/dev/null; then
    printf 'tty'
    return 0
  fi
  printf 'none'
  return 1
}

gen_confirm_code() {
  local charset="ABCDEFGHJKLMNPQRSTUVWXYZ23456789"
  local code="" i=0 idx=0 len=${#charset}
  for ((i = 0; i < 4; i++)); do
    idx=$((RANDOM % len))
    code+="${charset:$idx:1}"
  done
  printf '%s' "$code"
}

confirm_or_abort() {
  local prompt="${1:-是否继续？}"
  if [[ $DRY_RUN -eq 1 ]]; then
    return 0
  fi
  local tty_src="" code="" ans=""
  tty_src="$(detect_tty_source || true)"
  if [[ "$tty_src" == "none" ]]; then
    die "当前不是交互终端，写操作已拦截。请由机主本人登录交互终端执行，或改用只读 inspect / --dry-run（$prompt）"
  fi
  code="$(gen_confirm_code)"
  printf '\n%s%s%s\n' "$C_YELLOW$C_BOLD" "$prompt" "$C_RESET"
  printf '【人工确认门禁】为防止 AI / 自动化脚本越权代劳，请手动输入随机 4 位确认码 %s%s%s 继续（其它任意输入取消）: ' "$C_RED$C_BOLD" "$code" "$C_RESET"
  if [[ "$tty_src" == "tty" ]]; then
    read -r ans </dev/tty || true
  else
    read -r ans || true
  fi
  if [[ "${ans^^}" != "$code" ]]; then
    die "确认码不匹配（已取消），未对系统做任何修改"
  fi
}

ask_yes_no() {
  local prompt="${1:-是否继续？}" default="${2:-n}" ans="" tty_src=""
  if [[ $DRY_RUN -eq 1 ]]; then
    return 1
  fi
  tty_src="$(detect_tty_source || true)"
  if [[ "$tty_src" == "none" ]]; then
    return 1
  fi
  if [[ "$tty_src" == "tty" ]]; then
    read -r -p "$prompt [y/N]: " ans </dev/tty || true
  else
    read -r -p "$prompt [y/N]: " ans || true
  fi
  ans="${ans,,}"
  [[ "$ans" == "y" || "$ans" == "yes" ]]
}

extract_version() {
  awk '{
    for (i = 1; i <= NF; i++) {
      if ($i ~ /^v?[0-9]+\.[0-9]+(\.[0-9]+)?([-+][A-Za-z0-9._-]+)?$/) {
        v = $i
        sub(/^[vV]/, "", v)
        print v
        exit
      }
    }
  }' <<<"$1"
}

fetch_latest_tag() {
  command -v curl >/dev/null 2>&1 || return 1
  curl -fsSL --retry 3 --connect-timeout 15 --max-time 30 \
    -H 'Accept: application/vnd.github+json' \
    -H 'User-Agent: warno-install-script' \
    "$LATEST_API" 2>/dev/null \
    | sed -nE 's/.*"tag_name"[[:space:]]*:[[:space:]]*"([^"]+)".*/\1/p' \
    | head -n 1
}

_prune_remove() {
  local target="$1"
  if [[ $DRY_RUN -eq 1 ]]; then
    info "[dry-run] 将清理: $target"
    return 0
  fi
  rm -rf -- "$target" 2>/dev/null || warn "清理失败（已跳过）: $target"
}

_prune_legacy_group() {
  local expected_root="$1"
  local cfg_keep_secs="$2"
  shift 2
  local -a legacy_baks=() legacy_sorted=()
  local path="" mt="" now="" idx=0
  now="$(date +%s)"
  for path in "$@"; do
    [[ -e "$path" && ! -L "$path" ]] || continue
    [[ "$path" == "${expected_root}/"* ]] || continue
    legacy_baks+=("$path")
  done
  if ((${#legacy_baks[@]} <= 2)); then
    return 0
  fi
  while IFS=$'\t' read -r mt path; do
    [[ -n "$path" && "$path" == "${expected_root}/"* ]] && legacy_sorted+=("$path")
  done < <(
    for path in "${legacy_baks[@]}"; do
      stat -c $'%Y\t%n' -- "$path" 2>/dev/null || printf '0\t%s\n' "$path"
    done | sort -t $'\t' -k1,1nr -k2,2r
  )
  if ((${#legacy_sorted[@]} != ${#legacy_baks[@]})); then
    mapfile -t legacy_sorted < <(printf '%s\n' "${legacy_baks[@]}" | sort -r)
  fi
  idx=0
  for path in "${legacy_sorted[@]}"; do
    if ((idx < 2)); then
      idx=$((idx + 1))
      continue
    fi
    [[ "$path" == "${expected_root}/"* && ! -L "$path" ]] || { idx=$((idx + 1)); continue; }
    mt="$(stat -c '%Y' -- "$path" 2>/dev/null || printf '%s' "$now")"
    [[ "$mt" =~ ^[0-9]+$ ]] || mt="$now"
    if ((now - mt > cfg_keep_secs)) || ((idx >= 5)); then
      _prune_remove "$path"
    fi
    idx=$((idx + 1))
  done
}

prune_backups_and_temp() {
  local bin_dir="${WARNO_BIN_DIR:-/usr/local/bin}"
  local tmp_root="${WARNO_TMP_ROOT:-${TMPDIR:-/tmp}}"
  local web_data_dir="${WARNO_WEB_DATA_DIR:-${WEB_DATA}}"
  local keep_days="${WARNO_BACKUP_KEEP_DAYS:-7}"
  local temp_max_hours="${WARNO_TEMP_MAX_HOURS:-24}"
  [[ "$keep_days" =~ ^[0-9]+$ ]] || keep_days=7
  [[ "$temp_max_hours" =~ ^[0-9]+$ ]] || temp_max_hours=24
  local now keep_secs tmp_secs mt path
  now="$(date +%s)"
  keep_secs=$((keep_days * 86400))
  tmp_secs=$((temp_max_hours * 3600))

  # 规则 1：程序二进制备份，永远保底保留最新 1 份；其余超过 keep_days 或最多 5 份
  local -a backups=() sorted=()
  shopt -s nullglob
  backups=("${bin_dir}"/warno.bak-*)
  shopt -u nullglob
  if ((${#backups[@]} > 0)); then
    sorted=()
    while IFS=$'\t' read -r mt path; do
      [[ -n "$path" ]] && sorted+=("$path")
    done < <(
      for path in "${backups[@]}"; do
        stat -c $'%Y\t%n' -- "$path" 2>/dev/null || printf '0\t%s\n' "$path"
      done | sort -t $'\t' -k1,1nr -k2,2r
    )
    if ((${#sorted[@]} != ${#backups[@]})); then
      mapfile -t sorted < <(printf '%s\n' "${backups[@]}" | sort -r)
    fi
    local idx=0
    for path in "${sorted[@]}"; do
      if ((idx == 0)); then
        idx=$((idx + 1))
        continue
      fi
      mt="$(stat -c '%Y' -- "$path" 2>/dev/null || printf '%s' "$now")"
      [[ "$mt" =~ ^[0-9]+$ ]] || mt="$now"
      if ((idx >= 5)) || ((now - mt > keep_secs)); then
        _prune_remove "$path"
      fi
      idx=$((idx + 1))
    done
  fi

  # 规则 2：游戏数据热更备份 bak-* 目录，过期严格全删，7 天内最多保留 5 份
  local -a sync_backups=() sync_sorted=()
  shopt -s nullglob
  for path in "${web_data_dir}/.sync_backups"/bak-*; do
    [[ -d "$path" ]] && sync_backups+=("$path")
  done
  shopt -u nullglob
  if ((${#sync_backups[@]} > 0)); then
    sync_sorted=()
    while IFS=$'\t' read -r mt path; do
      [[ -n "$path" ]] && sync_sorted+=("$path")
    done < <(
      for path in "${sync_backups[@]}"; do
        stat -c $'%Y\t%n' -- "$path" 2>/dev/null || printf '0\t%s\n' "$path"
      done | sort -t $'\t' -k1,1nr -k2,2r
    )
    if ((${#sync_sorted[@]} != ${#sync_backups[@]})); then
      mapfile -t sync_sorted < <(printf '%s\n' "${sync_backups[@]}" | sort -r)
    fi
    idx=0
    for path in "${sync_sorted[@]}"; do
      mt="$(stat -c '%Y' -- "$path" 2>/dev/null || printf '%s' "$now")"
      [[ "$mt" =~ ^[0-9]+$ ]] || mt="$now"
      if ((now - mt > keep_secs)) || ((idx >= 5)); then
        _prune_remove "$path"
      fi
      idx=$((idx + 1))
    done
  fi

  # 规则 3：超过 temp_max_hours 的临时与暂存残留彻底清理
  local -a temp_items=()
  shopt -s nullglob
  temp_items+=(
    "${bin_dir}"/.warno.new.*
    "${bin_dir}"/.warno.rollback.*
    "${tmp_root}"/warno-install.*
    "${tmp_root}"/.warno-install-self.*
    "${tmp_root}"/.warno-sudoers.*
    "${web_data_dir}"/.sync_staging/*
    "${web_data_dir}"/.sync_staging/.[!.]*
    "${web_data_dir}"/.sync_staging/..?*
  )
  shopt -u nullglob
  for path in "${temp_items[@]}"; do
    [[ -e "$path" || -L "$path" ]] || continue
    mt="$(stat -c '%Y' -- "$path" 2>/dev/null || printf '%s' "$now")"
    [[ "$mt" =~ ^[0-9]+$ ]] || mt="$now"
    if ((now - mt > tmp_secs)); then
      _prune_remove "$path"
    fi
  done

  # 规则 4：工具自动生成的配置/数据库/升级前热备，超过 14 天滚动清理，每类永远保底留最新 2 份
  local web_dir_root="${WARNO_WEB_DIR:-${WEB_DIR}}"
  local cfg_keep_days="${WARNO_CONFIG_BACKUP_KEEP_DAYS:-14}"
  [[ "$cfg_keep_days" =~ ^[0-9]+$ ]] || cfg_keep_days=14
  local cfg_keep_secs=$((cfg_keep_days * 86400))
  shopt -s nullglob
  _prune_legacy_group "$web_dir_root" "$cfg_keep_secs" "${web_dir_root}"/config.json.bak-*
  _prune_legacy_group "$web_data_dir" "$cfg_keep_secs" "${web_data_dir}"/warno_web.db.bak-*
  _prune_legacy_group "$web_data_dir" "$cfg_keep_secs" "${web_data_dir}"/backup-pre-*
  shopt -u nullglob
}

check_upgrade_disk_space() {
  local min_mb="${WARNO_MIN_FREE_MB:-100}"
  [[ "$min_mb" =~ ^[0-9]+$ ]] || min_mb=100
  local target="/usr/local/bin"
  [[ -d "$target" ]] || target="/"
  local avail_mb=""
  avail_mb="$(df -Pm "$target" 2>/dev/null | awk 'NR==2 {print $4}')"
  if [[ ! "$avail_mb" =~ ^[0-9]+$ ]]; then
    warn "无法读取磁盘可用空间，跳过磁盘空间预检"
    return 0
  fi
  if ((avail_mb < min_mb)); then
    die "磁盘可用空间不足（当前 ${avail_mb} MB，至少需要 ${min_mb} MB），已中止升级，未改动任何文件"
  fi
  info "磁盘可用空间预检通过：${target} 所在分区可用 ${avail_mb} MB（至少需要 ${min_mb} MB）"
}

self_update_installer_if_needed() {
  if [[ $DRY_RUN -eq 1 || -n "$LOCAL_BIN" || "${WARNO_SELF_UPDATED:-0}" == "1" ]]; then
    return 0
  fi
  command -v curl >/dev/null 2>&1 || return 0
  local url="${WARNO_INSTALL_SELF_URL:-https://raw.githubusercontent.com/${REPO}/main/install.sh}"
  local tmp_new="" first_line=""
  tmp_new="$(mktemp "${TMPDIR:-/tmp}/.warno-install-self.XXXXXX" 2>/dev/null)" || {
    warn "拉取最新 install.sh 失败，降级使用本地脚本继续升级"
    return 0
  }
  if ! curl -fsSL --connect-timeout 10 --max-time 30 -o "$tmp_new" "$url" 2>/dev/null; then
    rm -f -- "$tmp_new" 2>/dev/null || true
    warn "拉取最新 install.sh 失败，降级使用本地脚本继续升级"
    return 0
  fi
  first_line="$(head -n 1 -- "$tmp_new" 2>/dev/null | tr -d '\r' || true)"
  if [[ ! -s "$tmp_new" ]] \
    || [[ "$first_line" != "#!/usr/bin/env bash" ]] \
    || grep -q $'\r' "$tmp_new" 2>/dev/null \
    || ! bash -n "$tmp_new" 2>/dev/null; then
    rm -f -- "$tmp_new" 2>/dev/null || true
    warn "拉取最新 install.sh 校验失败，降级使用本地脚本继续升级"
    return 0
  fi

  local need_copy=0 old_sum="" new_sum=""
  if [[ -f "$INSTALLER_SELF" ]]; then
    if command -v sha256sum >/dev/null 2>&1; then
      old_sum="$(sha256sum "$INSTALLER_SELF" 2>/dev/null | awk '{print $1}')"
      new_sum="$(sha256sum "$tmp_new" 2>/dev/null | awk '{print $1}')"
      if [[ -z "$old_sum" || "$old_sum" != "$new_sum" ]]; then
        need_copy=1
      fi
    elif ! cmp -s -- "$tmp_new" "$INSTALLER_SELF" 2>/dev/null; then
      need_copy=1
    fi
  else
    need_copy=1
  fi
  if [[ $need_copy -eq 0 ]]; then
    rm -f -- "$tmp_new" 2>/dev/null || true
    info "安装脚本 install.sh 已是最新，跳过自更新"
    return 0
  fi

  install -d -m 0755 "$(dirname -- "$INSTALLER_SELF")" 2>/dev/null || true
  local tmp_dst="${INSTALLER_SELF}.tmp.$$"
  if ! { cp -- "$tmp_new" "$tmp_dst" && chmod 0755 "$tmp_dst" && mv -f -- "$tmp_dst" "$INSTALLER_SELF"; }; then
    rm -f -- "$tmp_dst" "$tmp_new" 2>/dev/null || true
    warn "自更新 install.sh 失败，降级使用本地脚本继续升级"
    return 0
  fi
  if [[ -d "$WEB_DIR" ]]; then
    local tmp_web="${WEB_DIR}/.install.sh.tmp.$$"
    if cp -- "$tmp_new" "$tmp_web" 2>/dev/null && chmod 0755 "$tmp_web" 2>/dev/null; then
      mv -f -- "$tmp_web" "${WEB_DIR}/install.sh" 2>/dev/null || warn "同步 ${WEB_DIR}/install.sh 失败"
    else
      warn "同步 ${WEB_DIR}/install.sh 失败"
    fi
    rm -f -- "$tmp_web" 2>/dev/null || true
  fi
  rm -f -- "$tmp_new" 2>/dev/null || true
  info "已自更新 install.sh，正在使用最新脚本重新执行升级..."
  WARNO_SELF_UPDATED=1 exec /usr/bin/env bash "$INSTALLER_SELF" "${ORIG_ARGS[@]}"
}

stage_warno_binary() {
  local allow_auto="${1:-1}"
  if [[ $DRY_RUN -eq 1 ]]; then
    info "[dry-run] 将获取并校验 warno 二进制（离线 --bin/同目录文件优先，否则从 GitHub Release 下载 + SHA256SUMS 强校验）"
    return 0
  fi
  if [[ -n "${STAGED_BIN:-}" && -x "$STAGED_BIN" ]]; then
    return 0
  fi
  check_arch

  local offline="" candidate="" script_dir=""
  if [[ -n "$LOCAL_BIN" ]]; then
    [[ -f "$LOCAL_BIN" ]] || die "--bin 指定的离线二进制不存在: $LOCAL_BIN"
    offline="$LOCAL_BIN"
  elif [[ "$allow_auto" == "1" ]]; then
    script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" >/dev/null 2>&1 && pwd)"
    for candidate in "${script_dir}/warno" "${script_dir}/warno-linux-x86_64-musl"; do
      if [[ -f "$candidate" ]]; then
        offline="$candidate"
        break
      fi
    done
  fi

  TMP_STAGE="$(mktemp -d "${TMPDIR:-/tmp}/warno-install.XXXXXX")" || die "创建临时目录失败"
  STAGED_BIN="${TMP_STAGE}/${ASSET_NAME}"

  if [[ -n "$offline" ]]; then
    info "使用本地离线二进制: $offline"
    cp -- "$offline" "$STAGED_BIN" || die "复制离线二进制到临时目录失败: $offline"
    chmod 0755 "$STAGED_BIN" || die "设置临时二进制执行权限失败"
    if ! "$STAGED_BIN" --version >/dev/null 2>&1; then
      die "离线二进制无法正常执行 --version，请确认下载完整且架构为 x86_64: $offline"
    fi
    ok "离线二进制可用（完全离线模式，无需访问网络）"
    return 0
  fi

  command -v curl >/dev/null 2>&1 || die "缺少 curl，无法在线下载；可改用 --bin 指定本地离线二进制"
  command -v sha256sum >/dev/null 2>&1 || die "缺少 sha256sum，无法进行强校验；请安装 coreutils"

  local base sums_url bin_url
  if [[ "$TARGET_VERSION" == "latest" ]]; then
    base="${GITHUB_BASE}/releases/latest/download"
  else
    local tag="$TARGET_VERSION"
    [[ "$tag" == v* ]] || tag="v${tag}"
    base="${GITHUB_BASE}/releases/download/${tag}"
  fi
  bin_url="${base}/${ASSET_NAME}"
  sums_url="${base}/SHA256SUMS.txt"
  local sums_file="${TMP_STAGE}/SHA256SUMS.txt"

  info "正在下载 warno 二进制: $bin_url"
  curl -fsSL --retry 3 --connect-timeout 15 --max-time 240 -o "$STAGED_BIN" "$bin_url" \
    || die "下载 warno 二进制失败，请检查网络或使用 --bin 离线安装"
  info "正在下载校验文件: $sums_url"
  curl -fsSL --retry 3 --connect-timeout 15 --max-time 60 -o "$sums_file" "$sums_url" \
    || die "下载 SHA256SUMS.txt 失败，已中止（绝不安装未校验二进制）"

  local expected actual
  expected="$(awk -v f="$ASSET_NAME" '{
    name = $2
    sub(/^\*/, "", name)
    if (name == f) { print $1; exit }
  }' "$sums_file")"
  if [[ ! "$expected" =~ ^[0-9a-fA-F]{64}$ ]]; then
    die "SHA256SUMS.txt 中未找到 ${ASSET_NAME} 的有效 SHA-256 条目，已中止"
  fi
  actual="$(sha256sum "$STAGED_BIN" | awk '{print $1}')"
  if [[ "${actual,,}" != "${expected,,}" ]]; then
    die "SHA-256 校验失败！期望 ${expected}，实际 ${actual}；已中止，绝不覆盖 /usr/local/bin/warno"
  fi
  chmod 0755 "$STAGED_BIN" || die "设置下载二进制可执行权限失败"
  if ! "$STAGED_BIN" --version >/dev/null 2>&1; then
    die "下载的新二进制无法执行 --version，已中止（绝不覆盖旧二进制）"
  fi
  ok "SHA-256 强校验通过（${ASSET_NAME}）"
}

install_binary_atomic() {
  local src="$1"
  LAST_BACKUP=""
  if [[ $DRY_RUN -eq 1 ]]; then
    info "[dry-run] 将原子安装 $src -> ${BIN_PATH}（写临时文件 .warno.new.$$，chmod 0755，备份旧文件，再 mv -f）"
    return 0
  fi
  [[ -f "$src" ]] || die "待安装的二进制不存在: $src"
  install -d -m 0755 /usr/local/bin || die "创建 /usr/local/bin 失败"

  ATOMIC_TMP="/usr/local/bin/.warno.new.$$"
  cp -- "$src" "$ATOMIC_TMP" || die "复制二进制到同分区临时文件失败: $ATOMIC_TMP"
  chmod 0755 "$ATOMIC_TMP" || die "设置临时二进制权限失败"

  local new_ver_raw=""
  if ! new_ver_raw="$("$ATOMIC_TMP" --version 2>&1)"; then
    die "新二进制 --version 校验失败，已中止（旧二进制未改动）: $new_ver_raw"
  fi

  if [[ -e "$BIN_PATH" ]]; then
    local ts backup bak_tmp
    ts="$(date +%Y%m%d-%H%M%S)"
    backup="${BIN_PATH}.bak-${ts}-$$"
    bak_tmp="${BIN_PATH}.bak-tmp.$$"
    BAK_TMP="$bak_tmp"
    cp -f -- "$BIN_PATH" "$bak_tmp" || die "备份旧二进制失败: $backup"
    chmod 0755 "$bak_tmp" || { rm -f -- "$bak_tmp" 2>/dev/null || true; BAK_TMP=""; die "设置备份文件权限失败: $backup"; }
    if ! touch "$bak_tmp"; then
      rm -f -- "$bak_tmp" 2>/dev/null || true
      BAK_TMP=""
      die "刷新备份文件时间戳失败"
    fi
    if ! mv -f -- "$bak_tmp" "$backup"; then
      rm -f -- "$bak_tmp" 2>/dev/null || true
      BAK_TMP=""
      die "备份旧二进制失败: $backup"
    fi
    BAK_TMP=""
    LAST_BACKUP="$backup"
    info "已备份旧二进制: $backup"
  fi

  mv -f -- "$ATOMIC_TMP" "$BIN_PATH" || die "原子替换 ${BIN_PATH} 失败"
  ATOMIC_TMP=""
  prune_backups_and_temp
  ok "已原子安装 warno 到 ${BIN_PATH}（版本: $(extract_version "$new_ver_raw")）"
}

restore_backup_atomic() {
  local backup="$1"
  [[ -n "$backup" && -f "$backup" ]] || return 1
  local tmp="/usr/local/bin/.warno.rollback.$$"
  ATOMIC_TMP="$tmp"
  if ! cp -- "$backup" "$tmp"; then
    rm -f -- "$tmp" 2>/dev/null || true
    ATOMIC_TMP=""
    return 1
  fi
  if ! chmod 0755 "$tmp"; then
    rm -f -- "$tmp" 2>/dev/null || true
    ATOMIC_TMP=""
    return 1
  fi
  if ! "$tmp" --version >/dev/null 2>&1; then
    rm -f -- "$tmp" 2>/dev/null || true
    ATOMIC_TMP=""
    return 1
  fi
  if ! mv -f -- "$tmp" "$BIN_PATH"; then
    rm -f -- "$tmp" 2>/dev/null || true
    ATOMIC_TMP=""
    return 1
  fi
  ATOMIC_TMP=""
  return 0
}

sync_installer_self() {
  if [[ $DRY_RUN -eq 1 ]]; then
    info "[dry-run] 将同步 install.sh 到 ${INSTALLER_SELF} 与 ${WEB_DIR}/install.sh"
    return 0
  fi
  install -d -m 0755 /usr/local/sbin || die "创建 /usr/local/sbin 失败"
  local src="${BASH_SOURCE[0]:-}" src_real dst_real tmp_self=""
  if [[ ! -f "$src" ]]; then
    if [[ -z "$LOCAL_BIN" ]] && command -v curl >/dev/null 2>&1; then
      tmp_self="$(mktemp "${TMPDIR:-/tmp}/.warno-install-self.XXXXXX")"
      if curl -fsSL --connect-timeout 10 --max-time 30 "https://raw.githubusercontent.com/${REPO}/main/install.sh" -o "$tmp_self" 2>/dev/null \
        && [[ -s "$tmp_self" ]] && bash -n "$tmp_self" 2>/dev/null; then
        src="$tmp_self"
      else
        rm -f -- "$tmp_self" 2>/dev/null || true
        warn "当前 install.sh 通过管道执行且无法拉取副本，跳过自身同步"
        return 0
      fi
    else
      warn "当前 install.sh 不是普通文件（${src:-stdin}），跳过自身同步"
      return 0
    fi
  fi
  src_real="$(readlink -f -- "$src" 2>/dev/null || printf '%s' "$src")"
  dst_real="$(readlink -f -- "$INSTALLER_SELF" 2>/dev/null || printf '%s' "$INSTALLER_SELF")"
  if [[ "$src_real" == "$dst_real" ]]; then
    ok "安装脚本已位于 ${INSTALLER_SELF}，跳过自复制"
  else
    install -m 0755 "$src_real" "$INSTALLER_SELF" || { [[ -n "$tmp_self" ]] && rm -f -- "$tmp_self" 2>/dev/null || true; die "同步安装脚本到 ${INSTALLER_SELF} 失败"; }
    ok "已同步安装脚本到 ${INSTALLER_SELF}（供定时自动升级调用）"
  fi
  if [[ -d "$WEB_DIR" ]]; then
    dst_real="$(readlink -f -- "${WEB_DIR}/install.sh" 2>/dev/null || printf '%s' "${WEB_DIR}/install.sh")"
    if [[ "$src_real" == "$dst_real" ]]; then
      ok "安装脚本已位于 ${WEB_DIR}/install.sh，跳过自复制"
    else
      install -m 0755 "$src_real" "${WEB_DIR}/install.sh" || warn "同步到 ${WEB_DIR}/install.sh 失败"
      [[ -f "${WEB_DIR}/install.sh" ]] && ok "已同步安装脚本到 ${WEB_DIR}/install.sh"
    fi
  fi
  if [[ -n "$tmp_self" ]]; then
    rm -f -- "$tmp_self" 2>/dev/null || true
  fi
}

install_cleanup_timer() {
  if [[ $DRY_RUN -eq 1 ]]; then
    info "[dry-run] 将写入 /etc/systemd/system/warno-cleanup.service 与 warno-cleanup.timer（每日清理过期备份与临时残留）"
    return 0
  fi
  if ! command -v systemctl >/dev/null 2>&1; then
    warn "未找到 systemctl，跳过每日清理定时器安装"
    return 0
  fi
  cat > /etc/systemd/system/warno-cleanup.service <<'EOF'
[Unit]
Description=WARNO Server Console Daily Cleanup of Old Backups and Temp Residue

[Service]
Type=oneshot
ExecStart=/usr/local/sbin/warno-install.sh cleanup-backups
EOF
  cat > /etc/systemd/system/warno-cleanup.timer <<'EOF'
[Unit]
Description=WARNO Server Console Daily Cleanup Timer

[Timer]
OnCalendar=daily
RandomizedDelaySec=1800
Persistent=true
Unit=warno-cleanup.service

[Install]
WantedBy=timers.target
EOF
  systemctl daemon-reload >/dev/null 2>&1 || true
  if systemctl enable --now warno-cleanup.timer >/dev/null 2>&1; then
    ok "已启用每日清理定时器 warno-cleanup.timer（7 天备份留存 / 24 小时零残留）"
  else
    warn "启用 warno-cleanup.timer 失败（可稍后手动执行: sudo bash ${INSTALLER_SELF} cleanup-backups）"
  fi
}

install_web_upgrade_trigger() {
  if [[ $DRY_RUN -eq 1 ]]; then
    info "[dry-run] 将安装 warno-upgrade.service（ExecStart=${INSTALLER_SELF} upgrade --auto）"
    info "[dry-run] 将安装 warno-upgrade-force.service（ExecStart=${INSTALLER_SELF} upgrade --auto --force）"
    if id -u warno-web >/dev/null 2>&1; then
      info "[dry-run] 将创建 ${UPGRADE_TRIGGER_DIR}（0700 warno-web:warno-web），启用 warno-upgrade.path 与 warno-upgrade-force.path（systemd .path 零 sudo 监听）"
      info "[dry-run] 将清理废弃的 /etc/sudoers.d/warno-web-upgrade"
    fi
    install_cleanup_timer
    install_logrotate_config
    return 0
  fi
  if ! command -v systemctl >/dev/null 2>&1; then
    warn "未找到 systemctl，跳过网页端一键升级触发器安装"
    return 0
  fi
  local rm_bin=""
  if [[ -x /usr/bin/rm ]]; then
    rm_bin="/usr/bin/rm"
  elif [[ -x /bin/rm ]]; then
    rm_bin="/bin/rm"
  else
    rm_bin="$(command -v rm 2>/dev/null || echo /bin/rm)"
  fi
  cat > /etc/systemd/system/warno-upgrade.service <<EOF
[Unit]
Description=WARNO Server Console One-Click Safe Upgrade
After=network-online.target
Wants=network-online.target
StartLimitIntervalSec=60
StartLimitBurst=2

[Service]
Type=oneshot
ExecStartPre=${rm_bin} -f ${UPGRADE_TRIGGER_DIR}/trigger
ExecStart=/usr/local/sbin/warno-install.sh upgrade --auto
EOF
  cat > /etc/systemd/system/warno-upgrade-force.service <<EOF
[Unit]
Description=WARNO Server Console One-Click Force Safe Upgrade
After=network-online.target
Wants=network-online.target
StartLimitIntervalSec=60
StartLimitBurst=2

[Service]
Type=oneshot
ExecStartPre=${rm_bin} -f ${UPGRADE_TRIGGER_DIR}/trigger-force
ExecStart=/usr/local/sbin/warno-install.sh upgrade --auto --force
EOF
  systemctl daemon-reload >/dev/null 2>&1 || true
  if id -u warno-web >/dev/null 2>&1; then
    if ! install -d -m 0700 -o warno-web -g warno-web "$UPGRADE_TRIGGER_DIR"; then
      warn "创建升级触发目录 ${UPGRADE_TRIGGER_DIR} 失败"
    fi
    rm -f -- "${UPGRADE_TRIGGER_DIR}/trigger" "${UPGRADE_TRIGGER_DIR}/trigger-force" 2>/dev/null || true
    cat > /etc/systemd/system/warno-upgrade.path <<EOF
[Unit]
Description=WARNO Server Console Web Upgrade Trigger Path

[Path]
PathExists=${UPGRADE_TRIGGER_DIR}/trigger
Unit=warno-upgrade.service

[Install]
WantedBy=multi-user.target
EOF
    cat > /etc/systemd/system/warno-upgrade-force.path <<EOF
[Unit]
Description=WARNO Server Console Web Force Upgrade Trigger Path

[Path]
PathExists=${UPGRADE_TRIGGER_DIR}/trigger-force
Unit=warno-upgrade-force.service

[Install]
WantedBy=multi-user.target
EOF
    systemctl daemon-reload >/dev/null 2>&1 || true
    if systemctl enable --now warno-upgrade.path warno-upgrade-force.path >/dev/null 2>&1; then
      ok "已激活网页端超管一键安全升级触发器（systemd .path 零 sudo 监听，保留 NoNewPrivileges=true）"
    else
      warn "启用 warno-upgrade.path / warno-upgrade-force.path 失败"
    fi
    rm -f /etc/sudoers.d/warno-web-upgrade 2>/dev/null || true
  else
    systemctl daemon-reload >/dev/null 2>&1 || true
    ok "已激活从节点升级服务（warno-upgrade.service / warno-upgrade-force.service）"
  fi
  install_cleanup_timer
  install_logrotate_config
}

install_logrotate_config() {
  if [[ $DRY_RUN -eq 1 ]]; then
    info "[dry-run] 若存在 /etc/logrotate.d，将写入 /etc/logrotate.d/warno（自动轮转 /root/watchdog.log 与 /var/log/warno-agent-audit.log）"
    return 0
  fi
  if [[ ! -d /etc/logrotate.d ]]; then
    return 0
  fi
  local tmp_cfg="/etc/logrotate.d/.warno.tmp.$$"
  cat > "$tmp_cfg" <<'EOF'
/root/watchdog.log /var/log/warno-agent-audit.log {
    weekly
    rotate 4
    maxsize 20M
    compress
    delaycompress
    missingok
    notifempty
    copytruncate
}
EOF
  chmod 0644 "$tmp_cfg" 2>/dev/null || true
  mv -f "$tmp_cfg" /etc/logrotate.d/warno 2>/dev/null || rm -f "$tmp_cfg" 2>/dev/null || true
}

ensure_warno_binary() {
  if [[ $DRY_RUN -eq 1 ]]; then
    info "[dry-run] ensure_warno_binary: 获取/校验二进制后原子安装到 ${BIN_PATH} 并同步 install.sh"
    return 0
  fi
  stage_warno_binary "${ALLOW_AUTO_OFFLINE:-1}"
  install_binary_atomic "$STAGED_BIN"
  sync_installer_self
}

wait_service_active() {
  local svc="$1" timeout="${2:-10}"
  local deadline=$((SECONDS + timeout))
  while ((SECONDS < deadline)); do
    if systemctl is-active --quiet "$svc" 2>/dev/null; then
      return 0
    fi
    sleep 1
  done
  systemctl is-active --quiet "$svc" 2>/dev/null
}

detect_web_port() {
  local port="${WEB_PORT:-}"
  if [[ -z "$port" ]] && command -v systemctl >/dev/null 2>&1; then
    port="$(systemctl cat warno-web.service 2>/dev/null \
      | sed -n 's/.*--port[ =]\([0-9][0-9]*\).*/\1/p' | head -n 1 || true)"
  fi
  printf '%s' "${port:-8765}"
}

wait_web_health() {
  local port="${1:-$(detect_web_port)}" timeout="${2:-10}"
  local url="http://127.0.0.1:${port}/api/health"
  local deadline=$((SECONDS + timeout)) code=""
  while ((SECONDS < deadline)); do
    code="$(curl -sS -o /dev/null -w '%{http_code}' --max-time 3 "$url" 2>/dev/null || true)"
    if [[ "$code" == "200" ]]; then
      return 0
    fi
    sleep 1
  done
  code="$(curl -sS -o /dev/null -w '%{http_code}' --max-time 3 "$url" 2>/dev/null || true)"
  [[ "$code" == "200" ]]
}

detect_active_console_services() {
  CONSOLE_SERVICES=()
  local svc
  for svc in warno-agent warno-watchdog warno-web; do
    if systemctl is-active --quiet "$svc" 2>/dev/null; then
      CONSOLE_SERVICES+=("$svc")
    fi
  done
}

restart_and_verify_console_services() {
  local -a svcs=("$@")
  if ((${#svcs[@]} == 0)); then
    warn "未检测到处于 active 状态的控制台服务（warno-agent / warno-watchdog / warno-web），跳过重启"
    return 0
  fi
  local svc has_web=0
  for svc in "${svcs[@]}"; do
    info "重启控制台服务: ${svc}.service（不触碰任何 Docker 游戏容器）"
    if ! systemctl restart "$svc"; then
      warn "systemctl restart ${svc} 返回失败"
      return 1
    fi
  done
  for svc in "${svcs[@]}"; do
    if wait_service_active "$svc" 10; then
      ok "${svc} 已恢复 active"
    else
      warn "服务 ${svc} 在 10 秒内未恢复 active 状态"
      return 1
    fi
    if [[ "$svc" == "warno-web" ]]; then
      has_web=1
    fi
  done
  if [[ $has_web -eq 1 ]]; then
    local web_port
    web_port="$(detect_web_port)"
    if wait_web_health "$web_port" 10; then
      ok "warno-web /api/health 返回 HTTP 200"
    else
      warn "warno-web /api/health 健康检查失败（127.0.0.1:${web_port}）"
      return 1
    fi
  fi
  return 0
}

latest_binary_backup() {
  local backups=()
  shopt -s nullglob
  backups=(/usr/local/bin/warno.bak-*)
  shopt -u nullglob
  local filtered=() p
  for p in "${backups[@]}"; do
    [[ -f "$p" ]] || continue
    [[ "$p" == *.bak-tmp.* ]] && continue
    filtered+=("$p")
  done
  backups=("${filtered[@]}")
  if ((${#backups[@]} == 0)); then
    return 0
  fi
  local sorted=() mt path
  while IFS=$'\t' read -r mt path; do
    [[ -n "$path" ]] && sorted+=("$path")
  done < <(
    for path in "${backups[@]}"; do
      stat -c $'%Y\t%n' -- "$path" 2>/dev/null || printf '0\t%s\n' "$path"
    done | sort -t $'\t' -k1,1nr -k2,2r
  )
  if ((${#sorted[@]} == 0)); then
    printf '%s\n' "${backups[@]}" | sort -r | head -n 1
    return 0
  fi
  printf '%s\n' "${sorted[0]}"
}

ensure_warno_web_user() {
  if ! getent group warno-web >/dev/null 2>&1; then
    groupadd --system warno-web || die "创建系统组 warno-web 失败"
  fi
  if ! id -u warno-web >/dev/null 2>&1; then
    local login_shell
    login_shell="$(command -v nologin 2>/dev/null || echo /bin/false)"
    useradd --system --gid warno-web --home-dir "$WEB_DIR" --no-create-home --shell "$login_shell" warno-web \
      || die "创建低权限系统用户 warno-web 失败"
  fi
}

setup_local_dirs() {
  ensure_warno_web_user
  install -d -m 0751 -o root -g root "$WEB_DIR" || die "创建 ${WEB_DIR} 失败"
  install -d -m 0700 -o warno-web -g warno-web "$WEB_DATA" || die "创建 ${WEB_DATA} 失败"
  install -d -m 0755 -o warno-web -g warno-web "${WEB_DIR}/meta" || die "创建 ${WEB_DIR}/meta 失败"
  install -d -m 0755 -o root -g root "${WEB_DIR}/web" || die "创建 ${WEB_DIR}/web 失败"
  install -d -m 0755 -o warno-web -g warno-web "$WEB_IMAGES" || die "创建 ${WEB_IMAGES} 失败"
  install -d -m 0755 -o root -g root "$AGENT_META_DIR" || die "创建 ${AGENT_META_DIR} 失败"
  install -d -m 0755 -o root -g root "$AGENT_CERT_DIR" || die "创建 ${AGENT_CERT_DIR} 失败"
  ok "目录与权限已就绪：${WEB_DIR}(0751)、${WEB_DATA}(0700)、${WEB_DIR}/meta(0755 warno-web)、${WEB_IMAGES}(0755 warno-web)"
}

setup_node_dirs() {
  install -d -m 0755 -o root -g root "$AGENT_META_DIR" || die "创建 ${AGENT_META_DIR} 失败"
  install -d -m 0755 -o root -g root "$AGENT_CERT_DIR" || die "创建 ${AGENT_CERT_DIR} 失败"
  ok "从节点目录已就绪：${AGENT_META_DIR}、${AGENT_CERT_DIR}"
}

ensure_agent_token() {
  if [[ -f "$AGENT_ENV_FILE" ]]; then
    chmod 0600 "$AGENT_ENV_FILE" 2>/dev/null || true
    info "检测到已有 ${AGENT_ENV_FILE}，保留现有 Token 不覆盖（不打印明文）"
    return 0
  fi
  local token="" old_umask
  if command -v openssl >/dev/null 2>&1; then
    token="$(openssl rand -hex 24 2>/dev/null || true)"
  fi
  if [[ ${#token} -ne 48 ]]; then
    token="$(head -c 24 /dev/urandom | od -An -tx1 | tr -d ' \n')"
  fi
  [[ ${#token} -eq 48 ]] || die "生成 48 位随机 Agent Token 失败"
  old_umask="$(umask)"
  umask 077
  if ! {
    printf 'WARNO_AGENT_TOKEN=%s\n' "$token"
    printf 'WARNO_AGENT_PORT=%s\n' "$AGENT_PORT"
  } > "$AGENT_ENV_FILE"; then
    umask "$old_umask"
    die "写入 ${AGENT_ENV_FILE} 失败"
  fi
  umask "$old_umask"
  chmod 0600 "$AGENT_ENV_FILE" || die "设置 ${AGENT_ENV_FILE} 权限 0600 失败"
  ok "已生成 48 位随机 WARNO_AGENT_TOKEN 并写入 ${AGENT_ENV_FILE}（权限 0600，不打印明文）"
}

install_console_units() {
  local roles="$1"
  local root_roles="" has_web=0 has_agent=0 r
  IFS=',' read -r -a _role_list <<< "$roles"
  for r in "${_role_list[@]}"; do
    r="${r// /}"
    if [[ "$r" == "web" ]]; then
      has_web=1
    elif [[ -n "$r" ]]; then
      if [[ "$r" == "agent" ]]; then
        has_agent=1
      fi
      root_roles="${root_roles:+${root_roles},}${r}"
    fi
  done

  if [[ -n "$root_roles" ]]; then
    local -a root_args=(
      install-service
      --roles "$root_roles"
      --bin-path "$BIN_PATH"
      --agent-env "$AGENT_ENV_FILE"
      --meta-dir "$AGENT_META_DIR"
      --auto-cert "$AGENT_CERT_DIR"
    )
    if [[ $has_web -eq 1 && $has_agent -eq 1 ]]; then
      root_args+=(--agent-bind 127.0.0.1)
    fi
    info "生成 systemd 服务单元（roles=${root_roles}，root 运行以访问 Docker Socket）..."
    "$BIN_PATH" "${root_args[@]}" || die "warno install-service (${root_roles}) 执行失败"
  fi

  if [[ $has_web -eq 1 ]]; then
    local secure_enabled=1 sc="${SECURE_COOKIE:-1}"
    case "${sc,,}" in
      0|false|no|off|disabled) secure_enabled=0 ;;
    esac
    local -a web_args=(
      install-service
      --roles web
      --bin-path "$BIN_PATH"
      --user warno-web
      --config "$WEB_CONFIG"
      --db "$WEB_DB"
      --bind 127.0.0.1
      --port "${WEB_PORT:-8765}"
      --images-dir "$WEB_IMAGES"
      --data-root "$WEB_DIR"
      --trust-proxy "${TRUST_PROXY:-local}"
    )
    if [[ $secure_enabled -eq 1 ]]; then
      web_args+=(--secure-cookie)
    fi
    if [[ -n "${IMAGE_BASE_URL:-}" ]]; then
      web_args+=(--web-extra "--image-base-url ${IMAGE_BASE_URL}")
    fi
    info "生成 systemd 服务单元（roles=web，低权限用户 warno-web 运行）..."
    "$BIN_PATH" "${web_args[@]}" || die "warno install-service (web) 执行失败"
  fi

  systemctl daemon-reload || die "systemctl daemon-reload 失败"
  ok "systemd 单元已生成并重载"
}

wait_agent_cert_ready() {
  local i
  for ((i = 0; i < 10; i++)); do
    if [[ -s "$AGENT_CERT_FILE" && -s "$AGENT_KEY_FILE" ]]; then
      return 0
    fi
    sleep 0.5
  done
  [[ -s "$AGENT_CERT_FILE" && -s "$AGENT_KEY_FILE" ]]
}

start_agent_service() {
  systemctl enable warno-agent.service >/dev/null 2>&1 || warn "systemctl enable warno-agent 返回非零，继续尝试启动"
  systemctl restart warno-agent.service || die "启动 warno-agent.service 失败，请查看: journalctl -u warno-agent -n 80 --no-pager"
  if ! wait_agent_cert_ready; then
    warn "journalctl -u warno-agent -n 80 --no-pager"
    die "warno-agent 未在 5 秒内生成自签证书 ${AGENT_CERT_FILE}"
  fi
  if ! systemctl is-active --quiet warno-agent; then
    die "warno-agent 未处于 active 状态，请查看: journalctl -u warno-agent -n 80 --no-pager"
  fi
  ok "warno-agent 已启动，自签证书已生成（${AGENT_CERT_FILE}）"
}

cert_sha256_fingerprint() {
  local cert="$1" fp=""
  if command -v openssl >/dev/null 2>&1; then
    fp="$(openssl x509 -in "$cert" -noout -fingerprint -sha256 2>/dev/null \
      | sed 's/^.*=//' | tr -d ':' | tr -d '\r\n' | tr 'A-F' 'a-f')"
  fi
  if [[ -z "$fp" ]] && command -v base64 >/dev/null 2>&1 && command -v sha256sum >/dev/null 2>&1; then
    fp="$(sed -n '/-----BEGIN CERTIFICATE-----/,/-----END CERTIFICATE-----/p' "$cert" \
      | sed '/-----BEGIN CERTIFICATE-----/d; /-----END CERTIFICATE-----/d' \
      | tr -d '\r\n ' | base64 -d 2>/dev/null | sha256sum 2>/dev/null | awk '{print $1}')"
  fi
  printf '%s' "${fp,,}"
}

json_escape() {
  local s="$1"
  s="${s//\\/\\\\}"
  s="${s//\"/\\\"}"
  printf '%s' "$s"
}

write_local_config_if_absent() {
  if [[ -e "$WEB_CONFIG" ]]; then
    info "检测到已有 ${WEB_CONFIG}，严格保留不覆盖"
    return 0
  fi
  local token="" fp="" etoken="" efp="" tmp="${WEB_DIR}/.config.json.tmp.$$" old_umask=""
  token="$(awk -F= '/^WARNO_AGENT_TOKEN=/{sub(/^WARNO_AGENT_TOKEN=/, ""); print; exit}' "$AGENT_ENV_FILE")"
  [[ -n "$token" ]] || die "无法从 ${AGENT_ENV_FILE} 读取 WARNO_AGENT_TOKEN"
  fp="$(cert_sha256_fingerprint "$AGENT_CERT_FILE")"
  [[ ${#fp} -eq 64 ]] || die "无法读取 Agent 证书 SHA-256 指纹"
  etoken="$(json_escape "$token")"
  efp="$(json_escape "$fp")"
  old_umask="$(umask)"
  umask 077
  if ! cat > "$tmp" <<EOF
{
  "groups": [
    {
      "id": "local",
      "name": "本机节点",
      "servers": [
        {
          "id": "local-1",
          "name": "本机服务器",
          "agent_url": "https://127.0.0.1:${AGENT_PORT}",
          "agent_token": "${etoken}",
          "agent_fingerprint": "${efp}"
        }
      ]
    }
  ]
}
EOF
  then
    umask "$old_umask"
    rm -f -- "$tmp" 2>/dev/null || true
    die "写入临时 config.json 失败"
  fi
  umask "$old_umask"
  chown warno-web:warno-web "$tmp" || { rm -f -- "$tmp"; die "设置 config.json 属主 warno-web 失败"; }
  chmod 0600 "$tmp" || { rm -f -- "$tmp"; die "设置 config.json 权限 0600 失败"; }
  mv -f -- "$tmp" "$WEB_CONFIG" || { rm -f -- "$tmp"; die "保存 ${WEB_CONFIG} 失败"; }
  ok "已生成最小本机对接配置 ${WEB_CONFIG}（0600，指向 https://127.0.0.1:${AGENT_PORT}，未覆盖已有配置）"
}

ensure_superadmin() {
  local db="$WEB_DB" need=0 cnt=""
  if [[ ! -f "$db" ]]; then
    need=1
  elif command -v sqlite3 >/dev/null 2>&1; then
    cnt="$(sqlite3 "$db" "SELECT COUNT(*) FROM users WHERE role='superadmin' AND enabled=1;" 2>/dev/null || true)"
    if [[ "$cnt" =~ ^[0-9]+$ ]]; then
      if [[ "$cnt" -eq 0 ]]; then
        need=1
      else
        info "数据库已有 ${cnt} 个启用中的超级管理员，跳过 init-admin"
      fi
    else
      warn "无法查询管理员数量（数据库可能尚未建表），尝试调用 warno init-admin"
      need=1
    fi
  else
    warn "系统未安装 sqlite3，无法只读查询管理员数量；检测到已有数据库 ${db}，为保护现有账号跳过 init-admin"
    info "如确需创建/重置超级管理员，请手动执行: sudo ${BIN_PATH} init-admin --db ${db}"
  fi

  if [[ $need -eq 0 ]]; then
    return 0
  fi
  info "将交互初始化超级管理员账号（密码输入时不会回显）..."
  if ! "$BIN_PATH" init-admin --db "$db"; then
    die "初始化超级管理员失败，请手动执行: sudo ${BIN_PATH} init-admin --db ${db}"
  fi
  chown -R warno-web:warno-web "$WEB_DATA" 2>/dev/null || true
  chmod 0700 "$WEB_DATA" 2>/dev/null || true
  if [[ -f "$db" ]]; then
    chmod 0600 "$db" 2>/dev/null || true
  fi
  local f
  for f in "${db}-wal" "${db}-shm"; do
    if [[ -e "$f" ]]; then
      chmod 0600 "$f" 2>/dev/null || true
    fi
  done
  ok "超级管理员初始化完成"
}

start_web_and_watchdog() {
  systemctl enable warno-watchdog.service warno-web.service >/dev/null 2>&1 \
    || warn "systemctl enable warno-watchdog/warno-web 返回非零，继续尝试启动"
  systemctl restart warno-watchdog.service || die "启动 warno-watchdog.service 失败"
  systemctl restart warno-web.service || die "启动 warno-web.service 失败"
  if wait_web_health "${WEB_PORT:-8765}" 10; then
    ok "warno-watchdog 与 warno-web 已启动，/api/health 返回 200"
  else
    warn "warno-web 尚未在 10 秒内通过 /api/health 健康检查，请查看: journalctl -u warno-web -n 80 --no-pager"
  fi
}

print_hot_update_tip() {
  printf '\n%s%s======================================================================%s\n' "$C_BOLD" "$C_YELLOW" "$C_RESET"
  printf '%s%s重要提示：首次登录网页控制台后，进入【系统管理 → 数据与程序更新】点一次【一键 SHA-256 增量热更】，即可免重启拉齐全部 3,484 项官方中文译名、师徽与兵牌图！%s\n' "$C_BOLD" "$C_YELLOW" "$C_RESET"
  printf '%s%s======================================================================%s\n\n' "$C_BOLD" "$C_YELLOW" "$C_RESET"
}

setup_local_console() {
  step "部署本机控制台三件套（agent / watchdog / web）"
  setup_local_dirs
  ensure_agent_token
  install_console_units "agent,watchdog,web"
  start_agent_service
  write_local_config_if_absent
  ensure_superadmin
  start_web_and_watchdog
  sync_installer_self
  install_web_upgrade_trigger
  print_hot_update_tip
}

print_auto_upgrade_mechanism() {
  cat <<'EOF'
自动安全升级机制说明：
  - 每天凌晨 04:00 触发（带 0~30 分钟随机抖动；Persistent=true，关机错过会补跑）
  - 仅在线升级 /usr/local/bin/warno：先下载 SHA256SUMS.txt 强校验，校验失败绝不覆盖
  - 只重启当前处于 active 的 warno-agent / warno-watchdog / warno-web 控制台服务，
    绝不重启任何 Docker 游戏容器或游戏房间
  - 任一服务 10 秒未恢复 active 或 warno-web /api/health 非 200，立即自动回滚 .bak 并告警
  - 查看日志：sudo journalctl -u warno-auto-upgrade.service -n 100 --no-pager
EOF
}

write_auto_upgrade_units() {
  cat > /etc/systemd/system/warno-auto-upgrade.service <<'EOF'
[Unit]
Description=WARNO Server Console 2.0 每日自动安全升级（零重启游戏房 + SHA-256 校验 + 失败自动回滚）
After=network-online.target
Wants=network-online.target

[Service]
Type=oneshot
ExecStart=/usr/local/sbin/warno-install.sh upgrade --auto
Nice=10
EOF

  cat > /etc/systemd/system/warno-auto-upgrade.timer <<'EOF'
[Unit]
Description=WARNO Server Console 2.0 每日凌晨 4 点自动安全升级定时器

[Timer]
OnCalendar=*-*-* 04:00:00
RandomizedDelaySec=1800
Persistent=true
Unit=warno-auto-upgrade.service

[Install]
WantedBy=timers.target
EOF
}

auto_upgrade_status() {
  echo "WARNO 自动安全升级定时器状态"
  echo "  单元文件: /etc/systemd/system/warno-auto-upgrade.service"
  echo "  定时器  : /etc/systemd/system/warno-auto-upgrade.timer"
  if [[ -f /etc/systemd/system/warno-auto-upgrade.timer ]]; then
    echo "  文件状态: 已安装"
  else
    echo "  文件状态: 未安装"
  fi
  if command -v systemctl >/dev/null 2>&1; then
    local enabled="unknown" active="unknown"
    enabled="$(systemctl is-enabled warno-auto-upgrade.timer 2>/dev/null || true)"
    active="$(systemctl is-active warno-auto-upgrade.timer 2>/dev/null || true)"
    echo "  enabled : ${enabled:-unknown}"
    echo "  active  : ${active:-unknown}"
    local next_line=""
    next_line="$(systemctl list-timers warno-auto-upgrade.timer --no-pager --no-legend 2>/dev/null | head -n 1 || true)"
    if [[ -n "$next_line" ]]; then
      echo "  下次触发: ${next_line}"
    fi
  fi
  return 0
}

auto_upgrade_enable() {
  local skip_confirm="${1:-0}"
  print_auto_upgrade_mechanism
  if [[ $DRY_RUN -eq 1 ]]; then
    info "[dry-run] 将写入 /etc/systemd/system/warno-auto-upgrade.service 与 warno-auto-upgrade.timer"
    info "[dry-run] 将同步安装脚本到 ${INSTALLER_SELF}，并执行 systemctl daemon-reload && systemctl enable --now warno-auto-upgrade.timer"
    return 0
  fi
  need_root
  if [[ $skip_confirm -ne 1 && $ASSUME_YES -ne 1 ]]; then
    confirm_or_abort "确认开启每天凌晨 4 点自动安全升级定时器？"
  fi
  sync_installer_self
  write_auto_upgrade_units || die "写入 warno-auto-upgrade 单元文件失败"
  systemctl daemon-reload || die "systemctl daemon-reload 失败"
  systemctl enable --now warno-auto-upgrade.timer || die "启用 warno-auto-upgrade.timer 失败"
  ok "已开启每日凌晨 4 点自动安全升级定时器（warno-auto-upgrade.timer）"
  auto_upgrade_status
}

auto_upgrade_disable() {
  local skip_confirm="${1:-0}"
  if [[ $DRY_RUN -eq 1 ]]; then
    info "[dry-run] 将执行 systemctl disable --now warno-auto-upgrade.timer && systemctl daemon-reload"
    return 0
  fi
  need_root
  if [[ $skip_confirm -ne 1 && $ASSUME_YES -ne 1 ]]; then
    confirm_or_abort "确认关闭并停用 warno-auto-upgrade.timer？"
  fi
  systemctl disable --now warno-auto-upgrade.timer 2>/dev/null || true
  systemctl daemon-reload 2>/dev/null || true
  ok "每日自动安全升级定时器已停用（单元文件保留，可随时重新 enable）"
  auto_upgrade_status
}

cmd_auto_upgrade() {
  case "$AUTO_SUB" in
    status)
      auto_upgrade_status
      ;;
    enable)
      auto_upgrade_enable 0
      ;;
    disable)
      auto_upgrade_disable 0
      ;;
    "")
      if [[ $DRY_RUN -eq 1 ]]; then
        info "[dry-run] 将显示定时器状态，并交互询问是否开启/关闭每日 04:00 自动安全升级定时器"
        return 0
      fi
      auto_upgrade_status
      if [[ "$(detect_tty_source || true)" == "none" ]]; then
        info "非交互终端仅显示状态；可用: sudo bash $0 auto-upgrade enable|disable"
        return 0
      fi
      if ask_yes_no "是否开启每天凌晨 4 点自动安全升级定时器？" n; then
        auto_upgrade_enable 1
      elif ask_yes_no "是否关闭并停用当前自动安全升级定时器？" n; then
        auto_upgrade_disable 1
      else
        info "未做更改"
      fi
      ;;
  esac
}

maybe_enable_auto_upgrade() {
  if [[ $DRY_RUN -eq 1 ]]; then
    info "[dry-run] 将询问是否开启每天凌晨 4 点自动安全升级定时器"
    return 0
  fi
  if systemctl is-enabled --quiet warno-auto-upgrade.timer 2>/dev/null; then
    ok "检测到每日凌晨 4 点自动安全升级定时器已启用"
    return 0
  fi
  echo
  print_auto_upgrade_mechanism
  if ask_yes_no "是否现在开启「每天凌晨 4 点自动安全升级定时器（warno-auto-upgrade.timer）」？" n; then
    auto_upgrade_enable 1
  else
    info "未开启自动升级定时器；稍后可随时执行: sudo bash ${INSTALLER_SELF} auto-upgrade enable"
  fi
}

run_probe_readonly() {
  local probe_bin="$BIN_PATH"
  if [[ ! -x "$probe_bin" ]]; then
    probe_bin="$STAGED_BIN"
  fi
  [[ -n "$probe_bin" && -x "$probe_bin" ]] || die "没有可执行的 warno 二进制用于只读 probe"
  step "只读体检：${probe_bin} probe --full"
  if ! "$probe_bin" probe --full; then
    warn "warno probe --full 返回非零，请人工仔细核对上方输出"
  fi
}

print_node_integration_template() {
  cat <<'EOF'

==================== 主控机 /opt/warno-web/config.json 对接占位模板 ====================
{
  "groups": [
    {
      "id": "remote-nodes",
      "name": "远程从节点",
      "servers": [
        {
          "id": "node-1",
          "name": "我的从节点",
          "agent_url": "https://<YOUR_PUBLIC_IP>:27960",
          "agent_token": "<YOUR_AGENT_TOKEN>",
          "agent_fingerprint": "<AGENT_CERT_SHA256_FINGERPRINT>"
        }
      ]
    }
  ]
}
====================================================================================

安全提示：本脚本绝不打印 Token 与指纹明文。请登录从节点后手动查看并填写到主控机：
  查看 Token（仅手动执行时输出）：
    sudo sed -n 's/^WARNO_AGENT_TOKEN=//p' /etc/warno_agent.env
  查看 Agent 自签证书 SHA-256 指纹：
    sudo openssl x509 -in /etc/warno_agent/cert.pem -noout -fingerprint -sha256
  （系统无 openssl 时可执行：sudo sed -n '/BEGIN CERTIFICATE/,/END CERTIFICATE/{/BEGIN/d;/END/d;p}' /etc/warno_agent/cert.pem | tr -d '\r\n' | base64 -d | sha256sum）
  主控机修改 config.json 后执行：
    sudo systemctl restart warno-web
  请勿在聊天记录、仓库、日志或截图中公开 Token 明文；从节点公网防火墙只需放行 27960/tcp。
EOF
}

setup_node_console() {
  step "部署远程从节点（仅 agent + watchdog）"
  setup_node_dirs
  ensure_agent_token
  install_console_units "agent,watchdog"
  start_agent_service
  systemctl enable warno-watchdog.service >/dev/null 2>&1 || warn "systemctl enable warno-watchdog 返回非零，继续尝试启动"
  systemctl restart warno-watchdog.service || die "启动 warno-watchdog.service 失败"
  ok "warno-watchdog 已启动"
  sync_installer_self
  install_web_upgrade_trigger
  print_node_integration_template
}

print_dry_binary_plan() {
  info "[dry-run] 获取 warno 二进制（本地离线 --bin/同目录文件优先，否则在线下载 + SHA256SUMS 强校验）"
  info "[dry-run] 校验新二进制 --version 可执行后，写 /usr/local/bin/.warno.new.$$，chmod 0755，备份旧文件，再 mv -f 原子替换"
  info "[dry-run] 同步 install.sh 到 ${INSTALLER_SELF} 与 ${WEB_DIR}/install.sh"
}

cmd_fresh() {
  local script_dir="" deploy_script="" cand=""
  script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" >/dev/null 2>&1 && pwd)"
  for cand in "${script_dir}/deploy/warno-deploy.sh" "${PWD}/deploy/warno-deploy.sh"; do
    if [[ -f "$cand" ]]; then
      deploy_script="$cand"
      break
    fi
  done

  step "fresh 全新空机一条龙部署计划"
  cat <<EOF
将执行：
  1. 获取/校验 warno 二进制并原子安装到 ${BIN_PATH}，同步安装脚本到 ${INSTALLER_SELF}
  2. 运行开服脚本 deploy/warno-deploy.sh deploy（游戏服务器容器与房间）
  3. 创建低权限用户 warno-web 与安全目录（${WEB_DIR} 0751 / data 0700 / images 0755）
  4. 生成 48 位随机 Agent Token（${AGENT_ENV_FILE} 0600，不打印）
  5. warno install-service 生成并启动 warno-agent / warno-watchdog / warno-web
  6. 仅当 ${WEB_CONFIG} 不存在时写入本机对接配置（0600，不覆盖已有配置）
  7. 若数据库尚无管理员，交互执行 warno init-admin 设置超管账号密码
  8. 询问是否开启每天凌晨 4 点自动安全升级定时器
  9. 运行 doctor 只读终检
绝不碰：已有 ${WEB_CONFIG} 与已有数据库账号数据（除非数据库不存在管理员）
EOF

  if [[ -z "$deploy_script" ]]; then
    if [[ $DRY_RUN -eq 1 ]]; then
      warn "未检测到 deploy/warno-deploy.sh；实际执行 fresh 时请从完整 Release 整合包目录运行"
    else
      die "未找到 deploy/warno-deploy.sh；请从完整 Release 整合包/仓库目录运行 fresh"
    fi
  fi

  if [[ $DRY_RUN -eq 1 ]]; then
    info "[dry-run] 将首先询问确认（fresh 写操作必须交互确认）"
    print_dry_binary_plan
    info "[dry-run] 将执行 bash ${deploy_script:-deploy/warno-deploy.sh} deploy"
    info "[dry-run] 将创建用户/目录/Token，生成并启动 warno-agent/watchdog/web，必要时生成 config.json 与初始化超管"
    info "[dry-run] 将询问是否开启 warno-auto-upgrade.timer，最后执行 doctor 只读终检"
    return 0
  fi

  need_root
  confirm_or_abort "确认开始 fresh 全新部署？将写入系统目录并创建 WARNO 服务，但绝不覆盖已有房间配置。"

  ensure_warno_binary
  step "执行开服脚本（deploy/warno-deploy.sh deploy）"
  if ! bash "$deploy_script" deploy; then
    die "deploy/warno-deploy.sh deploy 执行失败，请排查后重新执行"
  fi
  setup_local_console
  maybe_enable_auto_upgrade
  step "doctor 只读终检"
  if ! doctor_report; then
    die "终检存在失败项，请按上方提示修复后重新执行: sudo bash ${INSTALLER_SELF} doctor"
  fi
}

ROOM_SETTINGS_DIRS=()
ROOM_SETTINGS_NAMES=()
INSPECT_ISSUES_CRIT=0
INSPECT_ISSUES_WARN=0
BANS_NEED_ATTENTION=0

discover_room_settings_dirs() {
  ROOM_SETTINGS_DIRS=()
  ROOM_SETTINGS_NAMES=()
  local seen_paths=$'\n'

  if [[ -n "$ROOMS_DIR_OVERRIDE" ]]; then
    [[ -d "$ROOMS_DIR_OVERRIDE" ]] || die "--rooms-dir 指定的目录不存在: ${ROOMS_DIR_OVERRIDE}"
    if [[ -f "${ROOMS_DIR_OVERRIDE}/variables.ini" || -f "${ROOMS_DIR_OVERRIDE}/banned_clients.ini" ]]; then
      ROOM_SETTINGS_DIRS+=("$ROOMS_DIR_OVERRIDE")
      ROOM_SETTINGS_NAMES+=("$(basename -- "$(dirname -- "$ROOMS_DIR_OVERRIDE")")/$(basename -- "$ROOMS_DIR_OVERRIDE")")
      return 0
    fi
    local d="" sub=""
    for d in "${ROOMS_DIR_OVERRIDE}"/*; do
      [[ -d "$d" ]] || continue
      if [[ -d "${d}/settings" ]]; then
        sub="${d}/settings"
      elif [[ -f "${d}/variables.ini" || -f "${d}/banned_clients.ini" ]]; then
        sub="$d"
      else
        continue
      fi
      ROOM_SETTINGS_DIRS+=("$sub")
      ROOM_SETTINGS_NAMES+=("$(basename -- "$d")")
    done
    return 0
  fi

  command -v docker >/dev/null 2>&1 || return 0
  local cname="" line="" src="" dst=""
  while IFS= read -r cname; do
    [[ -n "$cname" ]] || continue
    while IFS=$'\t' read -r src dst; do
      [[ -n "$src" && -d "$src" ]] || continue
      if [[ "$dst" == *settings* || -f "${src}/variables.ini" || -f "${src}/banned_clients.ini" ]]; then
        if [[ "$seen_paths" != *$'\n'"${src}"$'\n'* ]]; then
          seen_paths+="${src}"$'\n'
          ROOM_SETTINGS_DIRS+=("$src")
          ROOM_SETTINGS_NAMES+=("$cname")
        fi
        break
      fi
    done < <(docker inspect -f '{{range .Mounts}}{{if eq .Type "bind"}}{{.Source}}{{"\t"}}{{.Destination}}{{"\n"}}{{end}}{{end}}' "$cname" 2>/dev/null || true)
  done < <(docker ps -a --format '{{.Names}}' 2>/dev/null | sort || true)
}

backup_rooms_pre_attach() {
  discover_room_settings_dirs
  if ((${#ROOM_SETTINGS_DIRS[@]} == 0)); then
    info "未发现需要留存基线备份的本地房间目录"
    return 0
  fi
  local ts="" i=0 sdir="" rname="" bdir="" fname="" backed=0
  ts="$(date +%Y%m%d-%H%M%S)"
  step "接入前自动留存各老房间原始配置基线到 settings/backup/（绝不修改原文件）"
  for ((i = 0; i < ${#ROOM_SETTINGS_DIRS[@]}; i++)); do
    sdir="${ROOM_SETTINGS_DIRS[$i]}"
    rname="${ROOM_SETTINGS_NAMES[$i]}"
    bdir="${sdir}/backup"
    mkdir -p "$bdir" || warn "无法创建备份目录 ${bdir}，跳过该房间基线备份"
    for fname in variables.ini maps.txt banned_clients.ini admins.ini; do
      if [[ -f "${sdir}/${fname}" ]]; then
        cp -p "${sdir}/${fname}" "${bdir}/${fname}.bak-${ts}-pre-attach" 2>/dev/null \
          && backed=$((backed + 1)) || warn "备份失败: ${sdir}/${fname}"
      fi
    done
    info "  ${rname}: 原始配置已留档至 ${bdir}/"
  done
  ok "接入前原始基线备份完成（共归档 ${backed} 个文件，原文件零改动）"
}

audit_rooms_seamless() {
  BANS_NEED_ATTENTION=0
  discover_room_settings_dirs
  echo "  ---- WARNO 老房间无缝衔接体检（只读）----"
  if ((${#ROOM_SETTINGS_DIRS[@]} == 0)); then
    info "未检测到本机挂载的 WARNO 房间 settings 目录（若是全新空机属正常）"
    return 0
  fi

  local union_tmp="" i=0 sdir="" rname="" bfile=""
  union_tmp="$(mktemp "${TMPDIR:-/tmp}/.warno_bans_union.XXXXXX")"
  local -a room_valid_counts=()
  local total_comments=0 total_overflow=0

  for ((i = 0; i < ${#ROOM_SETTINGS_DIRS[@]}; i++)); do
    sdir="${ROOM_SETTINGS_DIRS[$i]}"
    rname="${ROOM_SETTINGS_NAMES[$i]}"
    bfile="${sdir}/banned_clients.ini"
    local cnt=0 cmts=0 ovf=0
    if [[ -f "$bfile" ]]; then
      local stats=""
      stats="$(awk '
        BEGIN { valid=0; cmt=0; ovf=0; }
        {
          gsub(/\r$/, "", $0);
          if (NR == 1) sub(/^\xef\xbb\xbf/, "", $0);
          line = $0;
          gsub(/^[ \t]+|[ \t]+$/, "", line);
          if (line == "") next;
          if (substr(line, 1, 1) == "#") { cmt++; next; }
          if (substr(line, 1, 1) == ";" || (substr(line, 1, 1) == "[" && substr(line, length(line), 1) == "]")) next;
          eq = index(line, "=");
          if (eq > 0) {
            id = substr(line, 1, eq - 1);
            ts = substr(line, eq + 1);
            gsub(/^[ \t]+|[ \t]+$/, "", id);
            gsub(/^[ \t]+|[ \t]+$/, "", ts);
            if (id ~ /^[0-9]+$/ && ts ~ /^[0-9]+(\.[0-9]+)?$/) {
              val = int(ts + 0);
              if (val > 2147483647) { ovf++; val = 2147483647; }
              if (!(id in seen) || val > seen[id]) seen[id] = val;
            }
          }
        }
        END {
          for (k in seen) { valid++; printf "ENTRY\t%s\t%d\n", k, seen[k] > out; }
          printf "%d %d %d\n", valid, cmt, ovf;
        }
      ' out="$union_tmp.room.$i" "$bfile")"
      read -r cnt cmts ovf <<< "$stats"
      if [[ -f "$union_tmp.room.$i" ]]; then
        cat "$union_tmp.room.$i" >> "$union_tmp"
        rm -f "$union_tmp.room.$i"
      fi
    fi
    room_valid_counts+=("$cnt")
    total_comments=$((total_comments + cmts))
    total_overflow=$((total_overflow + ovf))

    if ((cmts > 0)); then
      rerror "[CRITICAL] ${rname}: banned_clients.ini 含 ${cmts} 行 # 注释（BUG-015 会导致游戏服崩溃）"
      INSPECT_ISSUES_CRIT=$((INSPECT_ISSUES_CRIT + 1))
      BANS_NEED_ATTENTION=1
    fi
    if ((ovf > 0)); then
      rerror "[CRITICAL] ${rname}: banned_clients.ini 含 ${ovf} 条时间戳 > 2147483647（int32 溢出失效）"
      INSPECT_ISSUES_CRIT=$((INSPECT_ISSUES_CRIT + 1))
      BANS_NEED_ATTENTION=1
    fi

    if [[ ! -f "${sdir}/maps.txt" && -f "${sdir}/maps.ini" ]]; then
      warn "[WARN] ${rname}: 仅有旧版 maps.ini 而缺少 maps.txt（WARNO 服务端只认 maps.txt 裸地图代码）"
      INSPECT_ISSUES_WARN=$((INSPECT_ISSUES_WARN + 1))
    fi
    if [[ -f "${sdir}/variables.ini" ]]; then
      if grep -qiE '^[[:space:]]*InverseSpawnPoints[[:space:]]*=[[:space:]]*1([[:space:]]|$)' "${sdir}/variables.ini"; then
        warn "[WARN] ${rname}: variables.ini 设置了 InverseSpawnPoints = 1（会锁死反边跳过随机出生点，建议 0 + MustRandomizeStartingPoints=1）"
        INSPECT_ISSUES_WARN=$((INSPECT_ISSUES_WARN + 1))
      fi
      if grep -qE '^[[:space:]]*ServerName[[:space:]]*=.*[][]' "${sdir}/variables.ini"; then
        warn "[WARN] ${rname}: variables.ini 的 ServerName 含 [ 或 ]，与 RCON 语法冲突"
        INSPECT_ISSUES_WARN=$((INSPECT_ISSUES_WARN + 1))
      fi
    fi
  done

  local union_count=0
  if [[ -s "$union_tmp" ]]; then
    union_count="$(awk -F'\t' '{seen[$2]=1} END{print length(seen)}' "$union_tmp")"
  fi
  rm -f "$union_tmp"

  local diff_rooms=0
  for ((i = 0; i < ${#ROOM_SETTINGS_DIRS[@]}; i++)); do
    rname="${ROOM_SETTINGS_NAMES[$i]}"
    local rc="${room_valid_counts[$i]}"
    local missing=$((union_count - rc))
    if ((missing > 0)); then
      diff_rooms=$((diff_rooms + 1))
      BANS_NEED_ATTENTION=1
      warn "[WARN] ${rname}: 现有有效封禁 ${rc} 人，比全服并集（${union_count} 人）少 ${missing} 人"
      INSPECT_ISSUES_WARN=$((INSPECT_ISSUES_WARN + 1))
    else
      ok "[OK]   ${rname}: 现有有效封禁 ${rc} 人（与全服并集 ${union_count} 人一致）"
    fi
  done

  if ((BANS_NEED_ATTENTION == 1)); then
    info "提示：可用 'sudo bash install.sh adopt-bans --dry-run' 预览清洗坏行并把全服 ${union_count} 名封禁玩家取并集写入所有房间"
  fi
}

cmd_inspect() {
  INSPECT_ISSUES_CRIT=0
  INSPECT_ISSUES_WARN=0
  step "WARNO 纯只读全盘体检（inspect · 零写入零副作用）"

  echo "  ---- 系统与资源 ----"
  if [[ -f /etc/os-release ]]; then
    awk -F= '/^(PRETTY_NAME|ID|VERSION_ID)=/{print "  " $0}' /etc/os-release
  fi
  echo "  Kernel  : $(uname -r 2>/dev/null || echo unknown) ($(uname -m 2>/dev/null || echo unknown))"
  echo "  CPU/Mem : $(nproc 2>/dev/null || echo '?') vCPU | $(free -h 2>/dev/null | awk '/^Mem:/{print "总计 " $2 ", 可用 " $7}' || echo 'N/A')"
  echo "  Disk /  : $(df -h / 2>/dev/null | awk 'NR==2{print "已用 " $3 "/" $2 " (" $5 ")"}' || echo 'N/A')"

  echo "  ---- 端口、反代与防火墙现状 ----"
  local svc="" st=""
  for svc in docker nginx caddy 1panel cloudflared cloudflared-warno ufw fail2ban warno-agent warno-watchdog warno-web warno-auto-upgrade.timer; do
    if command -v systemctl >/dev/null 2>&1; then
      st="$(systemctl is-active "$svc" 2>/dev/null || true)"
      [[ -n "$st" && "$st" != "inactive" && "$st" != "unknown" ]] && echo "  服务 ${svc}: ${st}"
    fi
  done
  if command -v ss >/dev/null 2>&1; then
    local ports=""
    ports="$(ss -lntp 2>/dev/null | grep -E ':(80|443|8765|8766|27960|27725)\b' || true)"
    if [[ -n "$ports" ]]; then
      echo "  关键端口监听："
      printf '%s\n' "$ports" | sed 's/^/    /'
      if printf '%s\n' "$ports" | grep -qE '(0\.0\.0\.0|\*|\[::\]):27725\b'; then
        rerror "[CRITICAL] 检测到 RCON 端口 27725 绑定在全网地址，请立即排查防火墙与容器映射！"
        INSPECT_ISSUES_CRIT=$((INSPECT_ISSUES_CRIT + 1))
      fi
    else
      echo "  关键端口（80/443/8765/27960/27725）当前均未监听"
    fi
  fi

  echo "  ---- 已有控制台二进制与配置 ----"
  if [[ -x "$BIN_PATH" ]]; then
    ok "已安装 ${BIN_PATH} ($("$BIN_PATH" --version 2>/dev/null || echo unknown))"
  else
    info "尚未安装 ${BIN_PATH}"
  fi
  [[ -f "$WEB_CONFIG" ]] && info "已存在 ${WEB_CONFIG}（后续接入绝不覆盖）" || info "尚无 ${WEB_CONFIG}"
  [[ -f "$WEB_DB" ]] && info "已存在 ${WEB_DB}（保留全部既有账号/日志）" || info "尚无 ${WEB_DB}"

  local probe_bin=""
  if [[ -n "$LOCAL_BIN" && -x "$LOCAL_BIN" ]]; then
    probe_bin="$LOCAL_BIN"
  elif [[ -x "$BIN_PATH" ]]; then
    probe_bin="$BIN_PATH"
  fi
  if [[ -n "$probe_bin" && -z "$ROOMS_DIR_OVERRIDE" ]]; then
    step "附带执行只读深度探测：${probe_bin} probe --full"
    "$probe_bin" probe --full || warn "warno probe --full 返回非零，请核对上方输出"
  fi

  audit_rooms_seamless

  echo
  if ((INSPECT_ISSUES_CRIT > 0)); then
    rerror "只读体检汇总：发现 ${INSPECT_ISSUES_CRIT} 项 CRITICAL 严重隐患，${INSPECT_ISSUES_WARN} 项 WARN 建议项（未对系统做任何修改）"
  else
    ok "只读体检汇总：0 项 CRITICAL，${INSPECT_ISSUES_WARN} 项 WARN 建议项（未对系统做任何修改）"
  fi
  return 0
}

cmd_adopt_bans() {
  local skip_confirm="${1:-0}"
  step "adopt-bans 老服封禁名单无缝衔接（清洗坏行 + 全房真并集写入）"
  if [[ -n "$IMPORT_BANS_FILE" && ! -f "$IMPORT_BANS_FILE" ]]; then
    die "--import-bans 指定的文件不存在: ${IMPORT_BANS_FILE}"
  fi

  discover_room_settings_dirs
  if ((${#ROOM_SETTINGS_DIRS[@]} == 0)); then
    die "未发现任何 WARNO 房间 settings 目录（请确认 Docker 容器已挂载 settings，或用 --rooms-dir <目录> 指定）"
  fi

  local tmp_dir="" merged_file="" ext_count=0 total_union=0 i=0 sdir="" rname="" bfile=""
  tmp_dir="$(mktemp -d "${TMPDIR:-/tmp}/.warno_adopt_bans.XXXXXX")"
  merged_file="${tmp_dir}/merged_banned_clients.ini"

  local -a awk_inputs=()
  for ((i = 0; i < ${#ROOM_SETTINGS_DIRS[@]}; i++)); do
    bfile="${ROOM_SETTINGS_DIRS[$i]}/banned_clients.ini"
    if [[ -f "$bfile" ]]; then
      awk_inputs+=("$bfile")
    fi
  done
  if [[ -n "$IMPORT_BANS_FILE" ]]; then
    awk_inputs+=("$IMPORT_BANS_FILE")
  fi

  local parse_summary=""
  if ((${#awk_inputs[@]} > 0)); then
    parse_summary="$(awk '
      BEGIN { cmt=0; ovf=0; raw_rows=0; }
      {
        gsub(/\r$/, "", $0);
        if (FNR == 1) sub(/^\xef\xbb\xbf/, "", $0);
        line = $0;
        gsub(/^[ \t]+|[ \t]+$/, "", line);
        if (line == "") next;
        if (substr(line, 1, 1) == "#") { cmt++; next; }
        if (substr(line, 1, 1) == ";" || (substr(line, 1, 1) == "[" && substr(line, length(line), 1) == "]")) next;
        id = ""; val = 0;
        eq = index(line, "=");
        if (eq > 0) {
          id = substr(line, 1, eq - 1);
          ts = substr(line, eq + 1);
          gsub(/^[ \t]+|[ \t]+$/, "", id);
          gsub(/^[ \t]+|[ \t]+$/, "", ts);
          if (id ~ /^[0-9]+$/ && ts ~ /^[0-9]+(\.[0-9]+)?$/) {
            val = int(ts + 0);
          } else {
            next;
          }
        } else if (line ~ /^[0-9]+$/) {
          id = line;
          val = 2147483647;
        } else {
          next;
        }
        if (val <= 0) next;
        if (val > 2147483647) { ovf++; val = 2147483647; }
        raw_rows++;
        if (!(id in max_ts) || val > max_ts[id]) max_ts[id] = val;
      }
      END {
        n = 0;
        for (k in max_ts) {
          n++;
          printf "%s = %d\n", k, max_ts[k] > raw_out;
        }
        printf "%d %d %d %d\n", n, cmt, ovf, raw_rows;
      }
    ' raw_out="${tmp_dir}/unsorted.txt" "${awk_inputs[@]}")"
  else
    parse_summary="0 0 0 0"
  fi

  local cmt_cleaned=0 ovf_clamped=0 raw_rows=0
  read -r total_union cmt_cleaned ovf_clamped raw_rows <<< "$parse_summary"

  {
    printf '[bans]\n'
    if [[ -s "${tmp_dir}/unsorted.txt" ]]; then
      LC_ALL=C sort -t' ' -k1,1n "${tmp_dir}/unsorted.txt"
    fi
  } > "$merged_file"

  echo "发现目标房间数 : ${#ROOM_SETTINGS_DIRS[@]} 个"
  [[ -n "$IMPORT_BANS_FILE" ]] && echo "外部导入名单   : ${IMPORT_BANS_FILE}"
  echo "合并去重总人数 : ${total_union} 人（将清洗 # 注释 ${cmt_cleaned} 行、钳制超限时间戳 ${ovf_clamped} 条至 <= 2147483647）"
  for ((i = 0; i < ${#ROOM_SETTINGS_DIRS[@]}; i++)); do
    echo "  - ${ROOM_SETTINGS_NAMES[$i]}  (${ROOM_SETTINGS_DIRS[$i]}/banned_clients.ini)"
  done

  if [[ $DRY_RUN -eq 1 ]]; then
    info "[dry-run] 预览完毕，未写入任何房间文件（合并结果共 ${total_union} 人）"
    rm -rf -- "$tmp_dir"
    return 0
  fi

  if [[ "$skip_confirm" != "1" ]]; then
    confirm_or_abort "确认先备份各房原 banned_clients.ini 到 settings/backup/，再将清洗后的 ${total_union} 名封禁真并集原子写入全部 ${#ROOM_SETTINGS_DIRS[@]} 个房间？"
  fi

  local ts="" bdir="" atomic_dst=""
  ts="$(date +%Y%m%d-%H%M%S)"
  for ((i = 0; i < ${#ROOM_SETTINGS_DIRS[@]}; i++)); do
    sdir="${ROOM_SETTINGS_DIRS[$i]}"
    rname="${ROOM_SETTINGS_NAMES[$i]}"
    bfile="${sdir}/banned_clients.ini"
    bdir="${sdir}/backup"
    mkdir -p "$bdir" || { rm -rf -- "$tmp_dir"; die "创建备份目录失败: ${bdir}"; }
    if [[ -f "$bfile" ]]; then
      cp -p "$bfile" "${bdir}/banned_clients.ini.bak-${ts}-adopt" || { rm -rf -- "$tmp_dir"; die "备份原封禁文件失败: ${bfile}"; }
    fi
    atomic_dst="${sdir}/.banned_clients.ini.tmp.$$"
    cp "$merged_file" "$atomic_dst" || { rm -rf -- "$tmp_dir"; die "写入临时封禁文件失败: ${atomic_dst}"; }
    mv -f "$atomic_dst" "$bfile" || { rm -rf -- "$tmp_dir"; die "原子替换封禁文件失败: ${bfile}"; }
    # 立即自检：严禁出现 # 注释或 > 2147483647 时间戳
    if grep -q '^[[:space:]]*#' "$bfile"; then
      rm -rf -- "$tmp_dir"
      die "安全自检失败：${bfile} 中检测到非法 # 注释"
    fi
    ok "已原子写入 ${rname}: ${total_union} 名封禁（原文件已留档至 ${bdir}/）"
  done

  rm -rf -- "$tmp_dir"
  ok "全部 ${#ROOM_SETTINGS_DIRS[@]} 个房间封禁名单已无缝清洗对齐（0 注释、0 溢出）！"
  info "若 warno-web 正在运行，后台会在 5 秒~5 分钟内自动同步进网页端封禁列表，无需重启游戏容器。"
}

cmd_attach() {
  step "attach 已有老服无损接入计划"
  cat <<EOF
将执行：
  1. 获取/暂存并校验 warno 二进制（不先改动系统），强制只读运行 warno probe --full 与房间无缝体检
  2. 展示体检结果并要求人工输入随机 4 位确认码
  3. 确认后先在各老房间 settings/backup/ 自动留存接入前原始配置基线（原文件零改动）
  4. 原子安装 ${BIN_PATH}，同步安装脚本
  5. 创建/修正目录与所有者，生成 Agent Token（已有 ${AGENT_ENV_FILE} 则保留不覆盖）
  6. warno install-service 生成/更新三件套 systemd 单元并启动
  7. 仅当 ${WEB_CONFIG} 不存在时写入本机对接配置；已有配置绝不覆盖
  8. 仅在数据库无管理员时交互执行 warno init-admin
  9. 若检测到各房封禁差异/坏行或指定了 --import-bans，询问是否执行 adopt-bans 清洗并全房对齐（默认不改）
 10. 可选开启每日凌晨 4 点自动安全升级定时器 + doctor 只读终检
绝不碰：默认绝不改写任何已有房间 variables.ini / maps.txt / banned_clients.ini / params_for_ai.json
       任何已有 ${WEB_CONFIG} 与已启用的管理员账号数据
EOF

  if [[ $DRY_RUN -eq 1 ]]; then
    print_dry_binary_plan
    info "[dry-run] 将运行只读 warno probe --full + 房间封禁/配置体检；展示结果后要求输入随机 4 位确认码"
    info "[dry-run] 确认后将自动留存各房原始基线备份至 settings/backup/，部署三件套并运行 doctor"
    return 0
  fi

  need_root
  stage_warno_binary 1
  run_probe_readonly
  audit_rooms_seamless
  confirm_or_abort "请人工核对以上只读体检结果。确认继续接入，且承诺先在各房 settings/backup/ 留存原始基线、不覆盖任何房间配置？"

  backup_rooms_pre_attach
  ensure_warno_binary
  setup_local_console

  if [[ -n "$IMPORT_BANS_FILE" || "$BANS_NEED_ATTENTION" == "1" ]]; then
    echo
    info "体检发现老房间存在封禁差异/坏行，或你指定了外部封禁文件。"
    if ask_yes_no "是否现在执行 adopt-bans（先备份再清洗 # 注释/超限时间戳，并将封禁真并集写入全部房间）？" n; then
      cmd_adopt_bans 1
    else
      info "已保留各房原有 banned_clients.ini 原状；稍后可随时运行: sudo bash ${INSTALLER_SELF} adopt-bans --dry-run"
    fi
  fi

  maybe_enable_auto_upgrade
  step "doctor 只读终检"
  if ! doctor_report; then
    die "终检存在失败项，请按上方提示修复后重新执行: sudo bash ${INSTALLER_SELF} doctor"
  fi
  echo
  ok "老服无缝接入完成！接下来建议做两件可选小事："
  info "  1) 登录网页超管后台 →【系统管理 → 数据与程序更新】点一次【一键 SHA-256 增量热更】，拉齐 3,484 项中文名/师徽/卡图"
  info "  2) （可选）多房服主可在 /etc/warno-web.env 写入 STEAM_API_KEY=...（chmod 600）给 Steam 头像开启 100 人批量极速模式（不配也能用默认免 Key 模式出图）"
}

cmd_node() {
  step "node 远程从节点部署计划"
  cat <<EOF
将执行：
  1. 获取/暂存并校验 warno 二进制（不先改动系统），强制只读运行 warno probe --full
  2. 展示体检结果并等待你人工确认
  3. 确认后原子安装 ${BIN_PATH}，同步安装脚本
  4. 仅创建 ${AGENT_META_DIR} / ${AGENT_CERT_DIR}，生成 48 位随机 Agent Token（已有则保留）
  5. warno install-service 仅生成 agent + watchdog 单元并启动（不安装 Web）
  6. 可选开启每日凌晨 4 点自动安全升级定时器
  7. 打印主控机 config.json 占位模板与查看 Token/证书指纹的命令（绝不打印明文敏感值）
绝不碰：任何现有 Docker 游戏容器与房间配置；绝不安装 Web / Nginx
EOF

  if [[ $DRY_RUN -eq 1 ]]; then
    print_dry_binary_plan
    info "[dry-run] 将运行只读 warno probe --full；展示结果后要求人工确认"
    info "[dry-run] 确认后仅安装 agent + watchdog 并启动，可选开启定时器，最后打印占位对接模板"
    return 0
  fi

  need_root
  stage_warno_binary 1
  run_probe_readonly
  confirm_or_abort "请人工核对以上只读体检结果。确认继续仅安装从节点 agent + watchdog？"

  ensure_warno_binary
  setup_node_console
  maybe_enable_auto_upgrade
  info "从节点部署完成。验证服务状态：systemctl status warno-agent warno-watchdog --no-pager"
}

cmd_upgrade() {
  need_root
  self_update_installer_if_needed
  if [[ $DRY_RUN -eq 0 ]] && command -v flock >/dev/null 2>&1; then
    install -d -m 0755 "$(dirname -- "$UPGRADE_LOCK_FILE")" 2>/dev/null || true
    exec 9>"$UPGRADE_LOCK_FILE"
    if ! flock -n 9; then
      install -d -m 0755 "$(dirname -- "$UPGRADE_LOG_FILE")" 2>/dev/null || true
      printf '[WARNO_UPGRADE_FAIL] 另一升级任务正在进行中\n' >> "$UPGRADE_LOG_FILE" 2>/dev/null || true
      chmod 0644 "$UPGRADE_LOG_FILE" 2>/dev/null || true
      die "另一升级任务正在进行中（锁文件 ${UPGRADE_LOCK_FILE} 被占用），请稍后再试"
    fi
  fi
  [[ -x "$BIN_PATH" ]] || die "未找到已安装的 ${BIN_PATH}，请先执行 fresh / attach / node 安装"
  local current_raw="" current_ver=""
  current_raw="$("$BIN_PATH" --version 2>/dev/null || true)"
  current_ver="$(extract_version "$current_raw")"
  [[ -n "$current_ver" ]] || die "无法解析当前 warno 版本（--version 输出: ${current_raw:-空}）"

  local target_tag="" target_ver="" offline_explicit=0
  if [[ -n "$LOCAL_BIN" ]]; then
    [[ -f "$LOCAL_BIN" ]] || die "--bin 指定的本地离线二进制不存在: $LOCAL_BIN"
    offline_explicit=1
    target_ver=""
    if [[ -x "$LOCAL_BIN" ]]; then
      target_ver="$(extract_version "$("$LOCAL_BIN" --version 2>/dev/null || true)")"
    fi
    if [[ -z "$target_ver" ]]; then
      if [[ $DRY_RUN -eq 1 ]]; then
        info "[dry-run] 离线二进制当前不可直接执行，实际升级时会先复制到临时文件 chmod 0755 再校验版本"
      else
        stage_warno_binary 0
        target_ver="$(extract_version "$("$STAGED_BIN" --version 2>/dev/null || true)")"
        [[ -n "$target_ver" ]] || die "无法解析离线二进制版本"
      fi
    fi
    target_tag="v${target_ver:-unknown}"
  else
    if [[ "$TARGET_VERSION" == "latest" ]]; then
      target_tag="$(fetch_latest_tag || true)"
      if [[ -z "$target_tag" ]]; then
        if [[ $DRY_RUN -eq 0 ]]; then
          install -d -m 0755 "$(dirname -- "$UPGRADE_LOG_FILE")" 2>/dev/null || true
          {
            printf '\n========== WARNO 升级日志 %s ==========\n' "$(date '+%Y-%m-%d %H:%M:%S')"
            printf '[错误] 查询 GitHub Releases 最新版本失败（可能是网络超时或 API 限流）\n'
            printf '[WARNO_UPGRADE_FAIL] 查询 GitHub Releases 最新版本失败\n'
          } >> "$UPGRADE_LOG_FILE" 2>/dev/null || true
          chmod 0644 "$UPGRADE_LOG_FILE" 2>/dev/null || true
        fi
        die "查询 GitHub Releases 最新版本失败（可能是网络或 API 限流）；请稍后重试或使用 --bin 离线升级"
      fi
    else
      target_tag="$TARGET_VERSION"
      [[ "$target_tag" == v* ]] || target_tag="v${target_tag}"
    fi
    target_ver="${target_tag#v}"
  fi

  info "当前版本: ${current_ver}；目标版本: ${target_ver:-未知}（${target_tag}）"

  if [[ -n "$target_ver" && "$current_ver" == "$target_ver" && $FORCE -eq 0 ]]; then
    ok "当前已是最新版（${current_ver}），无需升级"
    return 0
  fi

  if [[ $DRY_RUN -eq 1 ]]; then
    local min_free_mb="${WARNO_MIN_FREE_MB:-100}"
    [[ "$min_free_mb" =~ ^[0-9]+$ ]] || min_free_mb=100
    info "[dry-run] 将检查磁盘剩余空间 >= ${min_free_mb} MB"
    info "[dry-run] 将从 ${target_tag} 获取 warno（离线 --bin 或 GitHub Release + SHA256SUMS.txt 强校验）并校验新二进制 --version"
    info "[dry-run] 将备份旧二进制到 /usr/local/bin/warno.bak-<YYYYMMDD-HHMMSS>，再写临时文件并 mv -f 原子替换"
    info "[dry-run] 将仅检测并重启当前 active 的 warno-agent / warno-watchdog / warno-web，绝不重启 Docker 游戏容器"
    info "[dry-run] 将等待最多 10 秒验证 active 与 warno-web /api/health=200；失败则自动还原备份并红色告警退出 1"
    info "[dry-run] 将输出同步写入 ${UPGRADE_LOG_FILE}（0644，供网页端只读查看）"
    info "[dry-run] 将保底保留最新 1 份 .bak-*、最多保留最近 5 份且清理超过 7 天的备份与 24 小时临时残留"
    return 0
  fi

  if [[ $ASSUME_YES -ne 1 ]]; then
    confirm_or_abort "将升级 ${BIN_PATH}: ${current_ver} -> ${target_ver:-$target_tag}（SHA-256 校验；只重启控制台服务，不重启游戏容器；失败自动回滚）。是否继续？"
  fi

  install -d -m 0755 "$(dirname -- "$UPGRADE_LOG_FILE")" 2>/dev/null || warn "创建升级日志目录失败: $(dirname -- "$UPGRADE_LOG_FILE")"
  if [[ -f "$UPGRADE_LOG_FILE" ]]; then
    local log_lines=""
    log_lines="$(wc -l < "$UPGRADE_LOG_FILE" 2>/dev/null || echo 0)"
    if [[ "$log_lines" =~ ^[0-9]+$ ]] && ((log_lines > 200)); then
      local tmp_log="${UPGRADE_LOG_FILE}.trim.$$"
      if tail -n 150 "$UPGRADE_LOG_FILE" > "$tmp_log" 2>/dev/null; then
        mv -f -- "$tmp_log" "$UPGRADE_LOG_FILE" 2>/dev/null || rm -f -- "$tmp_log" 2>/dev/null || true
      else
        rm -f -- "$tmp_log" 2>/dev/null || true
      fi
    fi
  fi
  {
    printf '\n========== WARNO 升级日志 %s ==========\n' "$(date '+%Y-%m-%d %H:%M:%S')"
    printf '升级前版本: %s；目标版本: %s（%s）\n' "$current_ver" "${target_ver:-未知}" "$target_tag"
  } >> "$UPGRADE_LOG_FILE" 2>/dev/null || warn "写入升级日志失败: ${UPGRADE_LOG_FILE}"
  chmod 0644 "$UPGRADE_LOG_FILE" 2>/dev/null || true

  cmd_upgrade_apply "$current_ver" "$target_tag" "$target_ver" "$offline_explicit" 2>&1 | tee -a "$UPGRADE_LOG_FILE"
  local rc="${PIPESTATUS[0]}"
  return "$rc"
}

MIGRATED_UNIT_BACKUPS=()

config_has_local_agent_url() {
  local cfg="$1"
  [[ -f "$cfg" ]] || return 1
  grep -qiE '"agent_url"[[:space:]]*:[[:space:]]*"https?://(127\.0\.0\.1|localhost|\[::1\]):' "$cfg" 2>/dev/null
}

agent_port_has_external_clients() {
  local port="$1"
  # 无法可靠检测时默认保守返回 0（视为可能有外部连接，绝不擅自改 --bind）
  command -v ss >/dev/null 2>&1 || return 0
  local ss_out="" peers="" peer=""
  if ! ss_out="$(ss -Htn state established "( sport = :${port} )" 2>/dev/null)"; then
    return 0
  fi
  peers="$(printf '%s\n' "$ss_out" | awk '{print $NF}')"
  while IFS= read -r peer; do
    [[ -n "$peer" ]] || continue
    case "$peer" in
      127.0.0.1:*|\[::1\]:*|\[::ffff:127.0.0.1\]:*|::ffff:127.0.0.1:*)
        continue
        ;;
      *)
        return 0
        ;;
    esac
  done <<< "$peers"
  return 1
}

migrate_legacy_units_and_hygiene() {
  MIGRATED_UNIT_BACKUPS=()
  if [[ $DRY_RUN -eq 1 ]]; then
    info "[dry-run] 将检查并执行保守升级迁移（warno-cleanup.timer / watchdog 启动顺序 / 纯单机 5 道锁 --bind 127.0.0.1）"
    return 0
  fi
  command -v systemctl >/dev/null 2>&1 || return 0

  # 1) 确保每日自动清理定时器已激活
  if ! systemctl is-enabled --quiet warno-cleanup.timer 2>/dev/null \
    || ! systemctl is-active --quiet warno-cleanup.timer 2>/dev/null; then
    install_cleanup_timer
  fi

  local need_reload=0 ts=""
  ts="$(date +%Y%m%d-%H%M%S)-$$"
  local wd_unit="/etc/systemd/system/warno-watchdog.service"
  local ag_unit="/etc/systemd/system/warno-agent.service"
  local web_unit="/etc/systemd/system/warno-web.service"

  # 2) 为旧版 warno-watchdog.service 补齐 After=warno-agent.service（消除重启瞬间 1 轮假告警；含续行符时保守跳过）
  if [[ -f "$wd_unit" && ! -L "$wd_unit" && -f "$ag_unit" ]]; then
    local wd_after_line=""
    wd_after_line="$(grep -m 1 '^After=' "$wd_unit" 2>/dev/null || true)"
    if [[ -n "$wd_after_line" && "$wd_after_line" != *\\ ]] \
      && ! printf '%s\n' "$wd_after_line" | grep -q 'warno-agent\.service'; then
      local wd_bak="${wd_unit}.bak-${ts}"
      local wd_tmp="${wd_unit}.tmp.$$"
      if cp -a "$wd_unit" "$wd_bak" 2>/dev/null \
        && awk '
          !done && /^After=/ { print $0 " warno-agent.service"; done=1; next }
          { print }
        ' "$wd_unit" > "$wd_tmp" \
        && [[ -s "$wd_tmp" ]] \
        && chmod --reference="$wd_unit" "$wd_tmp" 2>/dev/null \
        && mv -f "$wd_tmp" "$wd_unit"; then
        MIGRATED_UNIT_BACKUPS+=("${wd_unit}|${wd_bak}")
        need_reload=1
        ok "升级迁移：已为 warno-watchdog.service 补齐 After=warno-agent.service（备份: ${wd_bak}）"
      else
        rm -f "$wd_tmp" 2>/dev/null || true
        warn "升级迁移：更新 warno-watchdog.service 失败，已跳过"
      fi
    fi
  fi

  # 3) 5 道安全锁：仅对“纯单机且未手工指定 --bind/-b（含 drop-in）且无续行且无外网活跃连接”的老服收紧 warno-agent 为 --bind 127.0.0.1
  if [[ -f "$ag_unit" && ! -L "$ag_unit" && -f "$web_unit" ]] \
    && systemctl is-enabled --quiet warno-web.service 2>/dev/null \
    && config_has_local_agent_url "$WEB_CONFIG"; then
    local exec_count=0 exec_line="" effective_ag=""
    exec_count="$(grep -c '^ExecStart=' "$ag_unit" 2>/dev/null || echo 0)"
    exec_line="$(grep -m 1 '^ExecStart=' "$ag_unit" 2>/dev/null || true)"
    effective_ag="$(systemctl cat warno-agent.service 2>/dev/null || cat "$ag_unit" 2>/dev/null || true)"
    if ((exec_count == 1)) \
      && [[ -n "$exec_line" && "$exec_line" != *\\ ]] \
      && printf '%s\n' "$exec_line" | grep -qE '[[:space:]](agent|serve)([[:space:]]|$)' \
      && ! printf '%s\n' "$effective_ag" | grep -qE '(^|[[:space:]])(--bind|-b)([[:space:]=]|$)'; then
      local cur_agent_port="${AGENT_PORT:-27960}"
      if [[ -f "$AGENT_ENV_FILE" ]]; then
        local env_p=""
        env_p="$(awk -F= '$1=="WARNO_AGENT_PORT" {gsub(/"/, "", $2); print $2; exit}' "$AGENT_ENV_FILE" 2>/dev/null || true)"
        [[ "$env_p" =~ ^[0-9]+$ ]] && cur_agent_port="$env_p"
      fi
      local exec_p=""
      exec_p="$(printf '%s\n' "$exec_line" | sed -nE 's/.*[[:space:]]--port([[:space:]]+|=)"?([0-9]+)"?([[:space:]]|$).*/\2/p' | head -n 1 || true)"
      [[ "$exec_p" =~ ^[0-9]+$ ]] && cur_agent_port="$exec_p"
      if agent_port_has_external_clients "$cur_agent_port"; then
        info "升级迁移：检测到端口 ${cur_agent_port} 存在外部连接（或无法确认），保留 warno-agent 现有监听地址不改动"
      else
        local ag_bak="${ag_unit}.bak-${ts}"
        local ag_tmp="${ag_unit}.tmp.$$"
        if cp -a "$ag_unit" "$ag_bak" 2>/dev/null \
          && awk '
            !done && /^ExecStart=/ { print $0 " --bind 127.0.0.1"; done=1; next }
            { print }
          ' "$ag_unit" > "$ag_tmp" \
          && [[ -s "$ag_tmp" ]] \
          && chmod --reference="$ag_unit" "$ag_tmp" 2>/dev/null \
          && mv -f "$ag_tmp" "$ag_unit"; then
          MIGRATED_UNIT_BACKUPS+=("${ag_unit}|${ag_bak}")
          need_reload=1
          ok "升级迁移：已通过 5 道安全锁将纯单机 warno-agent.service 收紧为 --bind 127.0.0.1（备份: ${ag_bak}）"
        else
          rm -f "$ag_tmp" 2>/dev/null || true
          warn "升级迁移：更新 warno-agent.service 失败，已跳过"
        fi
      fi
    fi
  fi

  if [[ $need_reload -eq 1 ]]; then
    systemctl daemon-reload 2>/dev/null || warn "systemctl daemon-reload 返回非零"
  fi
}

rollback_migrated_units() {
  if ((${#MIGRATED_UNIT_BACKUPS[@]} == 0)); then
    return 0
  fi
  local entry target bak tmp rc=0
  for entry in "${MIGRATED_UNIT_BACKUPS[@]}"; do
    target="${entry%%|*}"
    bak="${entry#*|}"
    if [[ -z "$target" || -z "$bak" || ! -f "$bak" ]]; then
      rerror "回滚 systemd 单元失败：缺少备份文件 ${bak:-<空>}"
      rc=1
      continue
    fi
    tmp="${target}.rollback.$$"
    if cp -a "$bak" "$tmp" && mv -f "$tmp" "$target" && cmp -s "$bak" "$target"; then
      info "已原子回滚 systemd 单元: ${target} <- ${bak}"
    else
      rm -f "$tmp" 2>/dev/null || true
      rerror "原子回滚 systemd 单元失败: ${target} <- ${bak}"
      rc=1
    fi
  done
  if command -v systemctl >/dev/null 2>&1; then
    systemctl daemon-reload 2>/dev/null || { rerror "回滚后 systemctl daemon-reload 失败"; rc=1; }
  fi
  return "$rc"
}

cmd_upgrade_apply() {
  local current_ver="$1" target_tag="$2" target_ver="$3" offline_explicit="$4"
  check_upgrade_disk_space
  if [[ "$offline_explicit" -eq 0 ]]; then
    ALLOW_AUTO_OFFLINE=0
    TARGET_VERSION="$target_tag"
  fi
  ensure_warno_binary
  local backup="$LAST_BACKUP"
  if [[ -z "$backup" || ! -f "$backup" ]]; then
    rerror "升级中止：未找到本次升级生成的旧二进制备份，无法保证自动回滚；当前二进制可能已被替换，请立即检查 ${BIN_PATH}"
    printf '[WARNO_UPGRADE_FAIL] %s -> %s\n' "$current_ver" "${target_ver:-$target_tag}"
    return 1
  fi
  install_web_upgrade_trigger
  migrate_legacy_units_and_hygiene
  if id -u warno-web >/dev/null 2>&1 && [[ -d "$WEB_DIR" ]]; then
    chown warno-web:warno-web "$WEB_DATA" "${WEB_DIR}/meta" 2>/dev/null || true
    [[ -d "$WEB_DATA" ]] && chmod 0700 "$WEB_DATA" 2>/dev/null || true
    local own_target
    for own_target in "$WEB_DATA" "${WEB_DIR}/meta"; do
      [[ -d "$own_target" && ! -L "$own_target" ]] || continue
      find "$own_target" -xdev -mindepth 1 ! -type l -exec chown -h warno-web:warno-web {} + 2>/dev/null || true
    done
  fi

  detect_active_console_services
  local -a svcs=("${CONSOLE_SERVICES[@]}")
  if ((${#svcs[@]} > 0)); then
    info "检测到运行中的控制台服务: ${svcs[*]}"
  else
    info "未检测到运行中的控制台服务，本次仅替换二进制"
  fi

  if restart_and_verify_console_services "${svcs[@]}"; then
    prune_backups_and_temp
    ok "升级成功：${current_ver} -> ${target_ver:-$target_tag}（仅重启控制台服务，未触碰任何 Docker 游戏容器；已保留最新 .bak 保底并清理过期备份/临时残留）"
    printf '[WARNO_UPGRADE_OK] %s -> %s\n' "$current_ver" "${target_ver:-$target_tag}"
    return 0
  fi

  rerror "升级后服务验证失败，立即自动回滚到备份 ${backup} ..."
  local unit_rollback_ok=1
  if ! rollback_migrated_units; then
    unit_rollback_ok=0
    rerror "自动回滚警告：部分已迁移的 systemd 单元回滚失败，请立即核对 /etc/systemd/system/warno-*.service.bak-* 备份"
  fi
  if restore_backup_atomic "$backup"; then
    if restart_and_verify_console_services "${svcs[@]}"; then
      if [[ $unit_rollback_ok -eq 1 ]]; then
        rerror "自动回滚成功：已恢复旧版 warno 并重新拉起原有控制台服务。请查看 journalctl -u warno-web -u warno-agent -u warno-watchdog -n 100 --no-pager 排查升级失败原因"
      else
        rerror "自动回滚部分失败：旧版 warno 已恢复并拉起服务，但部分已迁移的 systemd 单元未能回滚！请立即人工检查 /etc/systemd/system/warno-*.service 及 .bak-* 备份"
      fi
    else
      rerror "自动回滚已恢复旧二进制，但部分服务仍未恢复 active！请立即人工检查: systemctl status warno-agent warno-watchdog warno-web --no-pager"
    fi
  else
    rerror "自动回滚失败：无法恢复备份 ${backup}！请立即人工执行 cp -a ${backup} ${BIN_PATH} 并检查服务状态"
  fi
  printf '[WARNO_UPGRADE_FAIL] %s -> %s\n' "$current_ver" "${target_ver:-$target_tag}"
  return 1
}

cmd_rollback() {
  need_root
  local latest=""
  latest="$(latest_binary_backup || true)"
  [[ -n "$latest" && -f "$latest" ]] || die "未找到任何备份文件（/usr/local/bin/warno.bak-*），无法回滚"
  local current_ver="unknown" backup_ver="unknown"
  if [[ -x "$BIN_PATH" ]]; then
    current_ver="$(extract_version "$("$BIN_PATH" --version 2>/dev/null || true)")"
  fi
  if [[ -x "$latest" ]]; then
    backup_ver="$(extract_version "$("$latest" --version 2>/dev/null || true)")"
  fi
  info "当前二进制版本: ${current_ver:-未知}"
  info "最近备份: ${latest}（版本: ${backup_ver:-未知}）"

  if [[ $DRY_RUN -eq 1 ]]; then
    info "[dry-run] 将校验备份可执行后写 /.warno.rollback.$$ 并 mv -f 原子恢复 ${BIN_PATH}"
    info "[dry-run] 将只重启当前 active 的 warno-agent / warno-watchdog / warno-web 并做 active 与 /api/health 校验"
    return 0
  fi

  confirm_or_abort "确认将 ${BIN_PATH} 回滚到 ${latest} 并重启本机在跑的控制台服务？绝不触碰任何 Docker 游戏容器。"

  if ! restore_backup_atomic "$latest"; then
    die "回滚失败：无法恢复备份 ${latest} 到 ${BIN_PATH}"
  fi
  ok "已原子恢复 ${BIN_PATH} 至备份 ${latest}"

  detect_active_console_services
  local -a svcs=("${CONSOLE_SERVICES[@]}")
  if ((${#svcs[@]} > 0)); then
    info "检测到运行中的控制台服务: ${svcs[*]}"
  else
    info "未检测到运行中的控制台服务，仅恢复二进制"
  fi
  if restart_and_verify_console_services "${svcs[@]}"; then
    ok "回滚完成：warno 已恢复至 ${backup_ver:-未知} 版本，控制台服务已恢复"
    return 0
  fi
  rerror "已恢复旧二进制，但控制台服务验证失败！请立即人工检查: systemctl status warno-agent warno-watchdog warno-web --no-pager"
  exit 1
}

d_ok() {
  printf '%s[通过]%s %s\n' "$C_GREEN" "$C_RESET" "$*"
}
d_warn() {
  DOCTOR_WARNS=$((DOCTOR_WARNS + 1))
  printf '%s[警告]%s %s\n' "$C_YELLOW" "$C_RESET" "$*"
}
d_fail() {
  DOCTOR_FAILS=$((DOCTOR_FAILS + 1))
  printf '%s[失败]%s %s\n' "$C_RED$C_BOLD" "$*" "$C_RESET"
}

doctor_report() {
  DOCTOR_FAILS=0
  DOCTOR_WARNS=0
  step "WARNO Doctor 只读体检（零副作用）"

  local has_web_role=0
  if systemctl cat warno-web.service >/dev/null 2>&1; then
    has_web_role=1
  fi

  if [[ -x "$BIN_PATH" ]]; then
    local ver=""
    ver="$("$BIN_PATH" --version 2>/dev/null | head -n 1 || true)"
    d_ok "二进制存在: ${BIN_PATH}（${ver:-版本未知}）"
    echo "  ---- 调用 warno doctor ----"
    if [[ $has_web_role -eq 1 ]]; then
      "$BIN_PATH" doctor \
        --db "$WEB_DB" \
        --cert "$AGENT_CERT_FILE" \
        --web-port "${WEB_PORT:-8765}" \
        --agent-port "$AGENT_PORT" \
        2>&1 | sed 's/^/  /' || d_warn "warno doctor 返回非零，请查看上方输出"
    else
      "$BIN_PATH" doctor \
        --cert "$AGENT_CERT_FILE" \
        --web-port "${WEB_PORT:-8765}" \
        --agent-port "$AGENT_PORT" \
        2>&1 | sed 's/^/  /' || d_warn "warno doctor 返回非零，请查看上方输出"
    fi
  else
    d_fail "未找到可执行的 ${BIN_PATH}，请先运行 fresh / attach / node 安装"
  fi

  echo "  ---- systemd 服务状态 ----"
  local svc
  for svc in warno-agent warno-watchdog warno-web; do
    if systemctl is-active --quiet "$svc" 2>/dev/null; then
      d_ok "${svc}.service 处于 active 状态"
    elif systemctl cat "${svc}.service" >/dev/null 2>&1; then
      d_fail "${svc}.service 已安装但未处于 active 状态（systemctl status ${svc} 查看）"
    else
      d_warn "${svc}.service 尚未安装（仅从节点部署时 warno-web 未安装属正常）"
    fi
  done
  if systemctl is-enabled --quiet warno-auto-upgrade.timer 2>/dev/null; then
    d_ok "warno-auto-upgrade.timer 已启用（每日 04:00 左右自动安全升级）"
  else
    d_warn "warno-auto-upgrade.timer 未启用（可选：sudo bash ${INSTALLER_SELF} auto-upgrade enable）"
  fi
  if systemctl is-enabled --quiet warno-cleanup.timer 2>/dev/null \
    && systemctl is-active --quiet warno-cleanup.timer 2>/dev/null; then
    d_ok "warno-cleanup.timer 已启用且处于 active 状态（每日自动清理过期备份与临时残留）"
  else
    d_warn "warno-cleanup.timer 未启用或未处于 active 状态（可选：重新执行安装激活，或手动 sudo bash ${INSTALLER_SELF} cleanup-backups）"
  fi
  if [[ $has_web_role -eq 1 ]]; then
    local trigger_unit
    for trigger_unit in warno-upgrade.path warno-upgrade-force.path; do
      if systemctl is-enabled --quiet "$trigger_unit" 2>/dev/null \
        && systemctl is-active --quiet "$trigger_unit" 2>/dev/null; then
        d_ok "${trigger_unit} 已启用且处于 active 状态"
      else
        d_warn "${trigger_unit} 未启用或未处于 active 状态（修复：sudo bash ${INSTALLER_SELF} upgrade --force）"
      fi
    done
    if [[ -d "$UPGRADE_TRIGGER_DIR" ]]; then
      local trig_mode="" trig_owner="" trig_group=""
      trig_mode="$(stat -c '%a' "$UPGRADE_TRIGGER_DIR" 2>/dev/null || echo unknown)"
      trig_owner="$(stat -c '%U' "$UPGRADE_TRIGGER_DIR" 2>/dev/null || echo unknown)"
      trig_group="$(stat -c '%G' "$UPGRADE_TRIGGER_DIR" 2>/dev/null || echo unknown)"
      if [[ "$trig_mode" == "700" && "$trig_owner" == "warno-web" && "$trig_group" == "warno-web" ]]; then
        d_ok "${UPGRADE_TRIGGER_DIR} 目录存在，权限 0700，属主 warno-web:warno-web"
      else
        d_warn "${UPGRADE_TRIGGER_DIR} 权限/属主异常（当前 ${trig_mode} ${trig_owner}:${trig_group}，应为 0700 warno-web:warno-web；修复：sudo bash ${INSTALLER_SELF} upgrade --force）"
      fi
    else
      d_warn "未找到升级触发目录 ${UPGRADE_TRIGGER_DIR}（修复：sudo bash ${INSTALLER_SELF} upgrade --force）"
    fi
    if [[ -e /etc/sudoers.d/warno-web-upgrade ]]; then
      d_warn "检测到已废弃的 /etc/sudoers.d/warno-web-upgrade，可安全清理: sudo rm -f /etc/sudoers.d/warno-web-upgrade"
    fi
  else
    local node_upgrade_unit
    for node_upgrade_unit in warno-upgrade.service warno-upgrade-force.service; do
      if systemctl cat "$node_upgrade_unit" >/dev/null 2>&1 \
        || [[ -f "/etc/systemd/system/${node_upgrade_unit}" ]]; then
        d_ok "${node_upgrade_unit} 已安装"
      else
        d_warn "${node_upgrade_unit} 尚未安装（修复：sudo bash ${INSTALLER_SELF} upgrade --force）"
      fi
    done
  fi

  echo "  ---- /opt/warno-web 权限边界 ----"
  if [[ $has_web_role -eq 0 ]]; then
    d_ok "仅从节点模式（未安装 warno-web），跳过 ${WEB_DIR} 权限检查"
  elif [[ -d "$WEB_DIR" ]]; then
    local mode="unknown" cfg_mode="unknown" data_mode="unknown"
    mode="$(stat -c '%a' "$WEB_DIR" 2>/dev/null || echo unknown)"
    if [[ "$mode" == "751" ]]; then
      d_ok "${WEB_DIR} 权限为 0751（Nginx 可穿越读取 /images/，其他用户不可列目录）"
    else
      d_fail "${WEB_DIR} 当前权限为 ${mode}（应为 0751：chmod 0751 ${WEB_DIR}）"
    fi
    if [[ -f "$WEB_CONFIG" ]]; then
      cfg_mode="$(stat -c '%a' "$WEB_CONFIG" 2>/dev/null || echo unknown)"
      if [[ "$cfg_mode" == "600" ]]; then
        d_ok "${WEB_CONFIG} 权限为 0600"
      else
        d_fail "${WEB_CONFIG} 当前权限为 ${cfg_mode}（应为 0600，属主 warno-web:warno-web）"
      fi
    else
      d_warn "未找到 ${WEB_CONFIG}（仅从节点部署时属正常）"
    fi
    if [[ -d "$WEB_DATA" ]]; then
      data_mode="$(stat -c '%a' "$WEB_DATA" 2>/dev/null || echo unknown)"
      if [[ "$data_mode" == "700" ]]; then
        d_ok "${WEB_DATA} 权限为 0700"
      else
        d_fail "${WEB_DATA} 当前权限为 ${data_mode}（应为 0700）"
      fi
    else
      d_warn "未找到 ${WEB_DATA}"
    fi
    if [[ -e "${WEB_DIR}/web/static" ]]; then
      d_warn "检测到旧目录 ${WEB_DIR}/web/static；Rust 2.0 前端已内嵌二进制，Nginx 不应再 root 到该目录"
    fi
    if command -v ufw >/dev/null 2>&1 && config_has_local_agent_url "$WEB_CONFIG"; then
      local ufw_out="" doc_agent_port="${AGENT_PORT:-27960}"
      if [[ -f "$AGENT_ENV_FILE" ]]; then
        local env_p=""
        env_p="$(awk -F= '$1=="WARNO_AGENT_PORT" {gsub(/"/, "", $2); print $2; exit}' "$AGENT_ENV_FILE" 2>/dev/null || true)"
        [[ "$env_p" =~ ^[0-9]+$ ]] && doc_agent_port="$env_p"
      fi
      ufw_out="$(ufw status 2>/dev/null || true)"
      if printf '%s\n' "$ufw_out" | grep -qi '^Status:[[:space:]]*active' \
        && printf '%s\n' "$ufw_out" | sed 's/#.*//' | grep -qiE "^[[:space:]]*${doc_agent_port}/tcp([[:space:]]|\(v6\)).*ALLOW[[:space:]]+(IN[[:space:]]+)?Anywhere"; then
        d_warn "单机模式检测到 UFW 对全网放行 ${doc_agent_port}/tcp（如无外部主控远程连接本机，建议执行: sudo ufw delete allow ${doc_agent_port}/tcp）"
      fi
    fi
  else
    d_warn "未找到 ${WEB_DIR}（仅从节点部署时属正常）"
  fi

  echo "  ---- Web /api/health ----"
  if [[ $has_web_role -eq 1 ]]; then
    local health_code="" web_port
    web_port="$(detect_web_port)"
    health_code="$(curl -sS -o /dev/null -w '%{http_code}' --max-time 3 \
      "http://127.0.0.1:${web_port}/api/health" 2>/dev/null || true)"
    if [[ "$health_code" == "200" ]]; then
      d_ok "http://127.0.0.1:${web_port}/api/health 返回 HTTP 200"
    else
      d_fail "http://127.0.0.1:${web_port}/api/health 返回 ${health_code:-无响应}（应为 200）"
    fi
  else
    d_ok "仅从节点模式（未安装 warno-web），跳过 /api/health 检查"
  fi

  echo "  ---- 证书检查 ----"
  if [[ -s "$AGENT_CERT_FILE" && -s "$AGENT_KEY_FILE" ]]; then
    if command -v openssl >/dev/null 2>&1; then
      if openssl x509 -in "$AGENT_CERT_FILE" -noout -checkend 0 >/dev/null 2>&1; then
        d_ok "Agent 自签证书存在且未过期: ${AGENT_CERT_FILE}"
      else
        d_fail "Agent 证书已过期或无法解析: ${AGENT_CERT_FILE}"
      fi
    else
      d_ok "Agent 证书文件存在: ${AGENT_CERT_FILE}（未安装 openssl，跳过有效期检查）"
    fi
    if [[ -e "$AGENT_ENV_FILE" ]]; then
      local env_mode=""
      env_mode="$(stat -c '%a' "$AGENT_ENV_FILE" 2>/dev/null || echo unknown)"
      if [[ "$env_mode" == "600" ]]; then
        d_ok "${AGENT_ENV_FILE} 权限为 0600"
      else
        d_fail "${AGENT_ENV_FILE} 当前权限为 ${env_mode}（应为 0600）"
      fi
    else
      d_fail "未找到 ${AGENT_ENV_FILE}"
    fi
  else
    d_warn "未找到 Agent 自签证书/私钥（${AGENT_CERT_FILE}），若尚未安装可忽略"
  fi

  echo "  ---- 磁盘 / 内存 ----"
  local disk_pct="" mem_avail=""
  disk_pct="$(df -P / 2>/dev/null | awk 'NR==2 {gsub(/%/, "", $5); print $5}')"
  if [[ "$disk_pct" =~ ^[0-9]+$ ]]; then
    if ((disk_pct >= 95)); then
      d_fail "根分区已使用 ${disk_pct}%（>=95%），请立即清理日志/镜像/备份"
    elif ((disk_pct >= 85)); then
      d_warn "根分区已使用 ${disk_pct}%（>=85%），建议尽快清理"
    else
      d_ok "根分区使用率 ${disk_pct}%"
    fi
  else
    d_warn "无法读取根分区磁盘使用率"
  fi
  mem_avail="$(free -m 2>/dev/null | awk '/^Mem:/ {if (NF >= 7) print $7; else print $4}')"
  if [[ "$mem_avail" =~ ^[0-9]+$ ]]; then
    if ((mem_avail < 64)); then
      d_fail "可用内存仅 ${mem_avail} MB，运行风险高"
    elif ((mem_avail < 128)); then
      d_warn "可用内存 ${mem_avail} MB 偏低，请确认无异常进程"
    else
      d_ok "可用内存 ${mem_avail} MB"
    fi
  else
    d_warn "无法读取可用内存"
  fi

  echo "  ---- 日志轮转 ----"
  if compgen -G "/etc/logrotate.d/warno*" >/dev/null 2>&1; then
    d_ok "发现 WARNO 专属日志轮转配置（/etc/logrotate.d/warno*）"
  else
    d_warn "未发现 /etc/logrotate.d/warno* 日志轮转配置（建议配置以防 watchdog.log / audit.log 持续增长）"
  fi
  if [[ -f /etc/docker/daemon.json ]] && grep -q 'max-size' /etc/docker/daemon.json 2>/dev/null; then
    d_ok "Docker 日志已配置 max-size 上限"
  else
    d_warn "未检测到 Docker json-file max-size 上限（建议在 /etc/docker/daemon.json 配置 50m × 3）"
  fi
  if { grep -qsE 'SystemMaxUse|MaxRetentionSec' /etc/systemd/journald.conf 2>/dev/null; } \
    || { grep -RqsE 'SystemMaxUse|MaxRetentionSec' /etc/systemd/journald.conf.d 2>/dev/null; }; then
    d_ok "systemd-journald 已配置容量/保留上限"
  else
    d_warn "未检测到 journald 容量上限（建议 SystemMaxUse=1G 或 MaxRetentionSec=30day）"
  fi

  echo
  if ((DOCTOR_FAILS > 0)); then
    rerror "体检完成：失败 ${DOCTOR_FAILS} 项，警告 ${DOCTOR_WARNS} 项"
    return 1
  fi
  ok "体检完成：0 项失败，${DOCTOR_WARNS} 项警告"
  return 0
}

cmd_doctor() {
  if [[ $DRY_RUN -eq 1 ]]; then
    local dry_web_port
    dry_web_port="$(detect_web_port)"
    info "[dry-run] 将执行只读体检（不写入任何文件）："
    info "[dry-run] 1) ${BIN_PATH} doctor --db ${WEB_DB} --cert ${AGENT_CERT_FILE} --web-port ${dry_web_port} --agent-port ${AGENT_PORT}"
    info "[dry-run] 2) 检查 systemd 状态（warno-agent / warno-watchdog / warno-web / warno-auto-upgrade.timer / warno-cleanup.timer）"
    info "[dry-run] 3) 检查 ${WEB_DIR} 权限（0751）、config.json（0600）、data（0700）"
    info "[dry-run] 4) 检查 http://127.0.0.1:${dry_web_port}/api/health = 200"
    info "[dry-run] 5) 检查 Agent 证书有效期、磁盘/内存、日志轮转"
    return 0
  fi
  if [[ ${EUID:-$(id -u)} -ne 0 ]]; then
    warn "当前非 root，部分只读检查可能信息不完整；建议: sudo bash $0 doctor"
  fi
  doctor_report
}

cmd_cleanup_backups() {
  if [[ $DRY_RUN -eq 1 ]]; then
    info "[dry-run] cleanup-backups 预览：仅打印将清理的过期备份与临时残留，绝不删除任何文件"
  else
    info "开始清理过期备份与临时残留（保留策略：二进制备份最新 1 份保底 / 最多 5 份 / 7 天；临时残留 24 小时）"
  fi
  prune_backups_and_temp
  if [[ $DRY_RUN -eq 1 ]]; then
    info "[dry-run] 预览完成，未删除任何文件"
  else
    ok "备份与临时残留清理完成"
  fi
}

main() {
  ORIG_ARGS=("$@")
  parse_args "$@"
  case "$ACTION" in
    inspect) cmd_inspect ;;
    fresh) cmd_fresh ;;
    attach) cmd_attach ;;
    adopt-bans) cmd_adopt_bans 0 ;;
    node) cmd_node ;;
    upgrade) cmd_upgrade ;;
    rollback) cmd_rollback ;;
    auto-upgrade) cmd_auto_upgrade ;;
    cleanup-backups) cmd_cleanup_backups ;;
    doctor) cmd_doctor ;;
  esac
}

main "$@"
