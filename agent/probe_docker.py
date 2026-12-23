#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""独立只读体检探针：检查 WARNO 容器的 RCON 暴露面与配置落盘状态。

纯 Python 3 标准库实现，只读无副作用：
  python3 agent/probe_docker.py            可读的报告
  python3 agent/probe_docker.py --json     机器可读 JSON

设计约束：
  * 不写任何文件、不改任何容器/防火墙配置；
  * RCON 只发起一次只读 `display_all_clients` 连通测试；
  * 绝不打印、记录或回传 RCON 密码。
"""
import argparse
import json
import os
import re
import subprocess
import sys
import time

try:
    import warno_agent as ag
except ImportError:  # 允许从仓库根目录以模块方式导入
    from agent import warno_agent as ag

PROBE_VERSION = "0.1.0"
DEFAULT_IMAGE_FILTER = "eugensystems/warno"
RCON_PROBE_COMMAND = "display_all_clients"

LEVEL_CRITICAL = "CRITICAL"
LEVEL_WARN = "WARN"
LEVEL_OK = "OK"


# ============================================================
#  只读系统探测
# ============================================================
def docker_inspect(container):
    """只读 docker inspect，返回 dict；失败返回 {}。"""
    try:
        out = subprocess.run(
            ["docker", "inspect", container],
            capture_output=True, text=True, timeout=20)
        if out.returncode != 0:
            return {}
        parsed = json.loads(out.stdout or "{}")
    except Exception:
        return {}
    if isinstance(parsed, list) and parsed:
        return parsed[0] if isinstance(parsed[0], dict) else {}
    if isinstance(parsed, dict):
        return parsed
    return {}


def docker_log_readable(container):
    """用 `docker logs --tail 1` 测试日志是否可读（只读）。"""
    try:
        out = subprocess.run(
            ["docker", "logs", "--tail", "1", container],
            capture_output=True, text=True, timeout=15)
        return out.returncode == 0
    except Exception:
        return False


def ufw_status():
    """读取 `ufw status verbose` 文本；不可用/未安装返回空串。"""
    try:
        out = subprocess.run(
            ["ufw", "status", "verbose"],
            capture_output=True, text=True, timeout=10)
        return (out.stdout or "") + (out.stderr or "")
    except Exception:
        return ""


def parse_ufw_status(text):
    """解析 ufw status verbose 文本。

    返回 (active, default_deny, allowed_ports_set)。
    allowed_ports 收集规则里显式 ALLOW 的端口（支持 `80/tcp`、`27725`、
    `27725:27735/tcp` 这类范围形式）。
    """
    text = text or ""
    active = False
    for line in text.splitlines():
        if re.search(r"Status:\s*active\b", line, re.I):
            active = True
            break
    default_deny = True
    m_def = re.search(r"Default:\s*([^\n]+)", text)
    if m_def:
        desc = m_def.group(1).lower()
        if re.search(r"incoming", desc):
            if re.search(r"\ballow\b", desc) and not re.search(r"\b(deny|reject)\b", desc):
                default_deny = False
            else:
                default_deny = bool(re.search(r"\b(deny|reject)\b", desc))
    allowed = set()
    for line in text.splitlines():
        s = line.strip()
        if not s or s.startswith("To") or s.startswith("--") or s.startswith("Status:"):
            continue
        if s.lower().startswith("default:"):
            continue
        m = re.match(r"^(\S+)(?:\s+\(v6\))?\s+ALLOW\b", s, re.I)
        if not m:
            continue
        target = m.group(1)
        port_part = target.split("/", 1)[0]
        if ":" in port_part:
            a, b = port_part.split(":", 1)
            if a.isdigit() and b.isdigit():
                try:
                    # 范围可能很大，只记录端点与实际检查时按范围判断
                    allowed.add((int(a), int(b)))
                except Exception:
                    pass
        elif port_part.isdigit():
            allowed.add(int(port_part))
    return active, default_deny, allowed


def _port_allowed(allowed, port):
    if port is None:
        return False
    try:
        p = int(port)
    except Exception:
        return False
    for item in allowed:
        if isinstance(item, int):
            if item == p:
                return True
        elif isinstance(item, tuple) and len(item) == 2:
            if item[0] <= p <= item[1]:
                return True
    return False


# ============================================================
#  RCON 公网暴露面判定
# ============================================================
def assess_rcon_exposure(info, rcon_port, ufw_text=""):
    """评估 RCON 端口公网暴露风险，返回 {level, reason, fix_hint}。

    规则：
      * bridge：若端口发布了 0.0.0.0 / :: / 空 HostIp 绑定 → CRITICAL
        （Docker iptables 会绕过 UFW）；仅 127.0.0.1/::1 或未发布 → OK；
        绑定到其它具体地址 → WARN。
      * host：检查 UFW；未启用 → CRITICAL；显式 ALLOW 该端口或默认不拒绝 → WARN；
        UFW active + 默认拒绝 + 未放行该端口 → OK。
    """
    info = info or {}
    host_cfg = info.get("HostConfig") or {}
    net_mode = str(host_cfg.get("NetworkMode") or "bridge").strip().lower()

    if rcon_port is None:
        return {
            "level": LEVEL_OK,
            "reason": "未配置 RCON 端口，无公网暴露面",
            "fix_hint": "",
        }

    deny_hint = (
        "UFW 只是主机防火墙，Docker 端口映射会绕过它；请把映射改为 "
        "-p 127.0.0.1:%d:%d，或直接移除 -p 映射让采集器直连容器内网 IP。"
        % (int(rcon_port), int(rcon_port))
    )

    if net_mode == "host":
        active, default_deny, allowed = parse_ufw_status(ufw_text)
        base_fix = (
            "立即执行 `ufw deny %d/tcp` 并确认云厂商安全组/轻量防火墙关闭 "
            "%d/tcp；采集器与 RCON 同机可走 127.0.0.1。" % (int(rcon_port), int(rcon_port))
        )
        if not active:
            return {
                "level": LEVEL_CRITICAL,
                "reason": (
                    "容器使用 host 网络且 UFW 未启用，%d/tcp 直接暴露公网，"
                    "云安全组若放行即可被任意扫描连接" % int(rcon_port)
                ),
                "fix_hint": "启用 UFW（ufw default deny incoming && ufw enable）并执行 `ufw deny %d/tcp`；%s"
                            % (int(rcon_port), base_fix),
            }
        if _port_allowed(allowed, rcon_port):
            return {
                "level": LEVEL_WARN,
                "reason": "容器使用 host 网络，UFW 显式 ALLOW 了 %d/tcp（公网可达）"
                          % int(rcon_port),
                "fix_hint": "删除放行规则并显式拒绝：`ufw delete allow %d/tcp && ufw deny %d/tcp`；%s"
                            % (int(rcon_port), int(rcon_port), base_fix),
            }
        if not default_deny:
            return {
                "level": LEVEL_WARN,
                "reason": "容器使用 host 网络，UFW 默认入站不是拒绝策略，%d/tcp 可能暴露"
                          % int(rcon_port),
                "fix_hint": "设置 `ufw default deny incoming` 并执行 `ufw deny %d/tcp`；%s"
                            % (int(rcon_port), base_fix),
            }
        return {
            "level": LEVEL_OK,
            "reason": "容器使用 host 网络，但 UFW 已启用、默认拒绝且未放行 %d/tcp"
                      % int(rcon_port),
            "fix_hint": "保持现状；同时确认云安全组未放行 %d/tcp。" % int(rcon_port),
        }

    # bridge / 自定义容器网络
    ports = (info.get("NetworkSettings") or {}).get("Ports") or {}
    key = "%d/tcp" % int(rcon_port)
    bindings = ports.get(key)
    if not bindings:
        # 兼容 Ports 里 key 未带 /tcp 的情况（极少见）
        bindings = ports.get(str(int(rcon_port)))
    if not bindings:
        return {
            "level": LEVEL_OK,
            "reason": "RCON 端口 %d/tcp 未发布到宿主机（仅容器内网可达）" % int(rcon_port),
            "fix_hint": "",
        }
    if not isinstance(bindings, list):
        bindings = [bindings]
    risky_ips = []
    other_ips = []
    for b in bindings:
        if not isinstance(b, dict):
            continue
        hip = str(b.get("HostIp") or "").strip()
        if hip in ("", "0.0.0.0", "::", "[::]"):
            risky_ips.append(hip or "(空)")
        elif hip in ("127.0.0.1", "::1", "[::1]", "localhost"):
            continue
        else:
            other_ips.append(hip)
    if risky_ips:
        return {
            "level": LEVEL_CRITICAL,
            "reason": (
                "bridge 模式把 RCON 端口 %d/tcp 发布到了 %s（公网所有网卡），"
                "Docker iptables 会绕过 UFW，等于公网裸奔"
                % (int(rcon_port), "/".join(sorted(set(risky_ips))))
            ),
            "fix_hint": deny_hint,
        }
    if other_ips:
        return {
            "level": LEVEL_WARN,
            "reason": (
                "RCON 端口 %d/tcp 绑定到非回环地址 %s，若该地址为公网/可达网卡则暴露"
                % (int(rcon_port), "/".join(sorted(set(other_ips))))
            ),
            "fix_hint": "改为只监听 127.0.0.1：`-p 127.0.0.1:%d:%d`，或移除端口发布；"
                        "并确认云安全组关闭 %d/tcp。"
                        % (int(rcon_port), int(rcon_port), int(rcon_port)),
        }
    return {
        "level": LEVEL_OK,
        "reason": "RCON 端口 %d/tcp 仅绑定 127.0.0.1（或回环地址），未暴露公网"
                  % int(rcon_port),
        "fix_hint": "",
    }


# ============================================================
#  单容器体检
# ============================================================
def _read_settings_ini(container):
    fn = getattr(ag, "read_settings_ini", None)
    if callable(fn):
        return fn(container)
    return ag.read_variables_ini(container)


def _count_bans(container):
    try:
        res = ag.op_bans(container)
    except Exception:
        return 0
    if not isinstance(res, dict) or not res.get("ok"):
        return 0
    bans = res.get("bans")
    try:
        return len(bans) if bans is not None else 0
    except Exception:
        return 0


def _scan_bans(container):
    """返回 (bans_count, bans_path)。"""
    path = ""
    count = 0
    try:
        res = ag.op_bans(container)
    except Exception:
        res = None
    if isinstance(res, dict) and res.get("ok"):
        bans = res.get("bans")
        try:
            count = len(bans) if bans is not None else 0
        except Exception:
            count = 0
        path = str(res.get("path") or "")
    if not path:
        try:
            d = ag.settings_dir(container)
            if d:
                path = os.path.join(d, "banned_clients.ini")
        except Exception:
            path = ""
    return count, path


def _scan_admins(container, sdir):
    """返回 (admins_exists, admins_count, admins_path)。"""
    path = os.path.join(sdir, "admins.ini") if sdir else ""
    if not path:
        return False, 0, ""
    try:
        exists = os.path.isfile(path)
    except Exception:
        exists = False
    count = 0
    if exists:
        try:
            with open(path, "r", encoding="utf-8-sig", errors="replace") as f:
                for line in f:
                    s = line.strip()
                    if not s or s.startswith(("#", ";")) or "=" not in s:
                        continue
                    key = s.split("=", 1)[0].strip()
                    if key:
                        count += 1
        except Exception:
            count = 0
    return exists, count, path


def _mask_variables_entries(raw_ini):
    """把 read_variables_ini 结果转成有序条目列表，Password 值脱敏。"""
    entries = []
    if isinstance(raw_ini, dict):
        for k, v in raw_ini.items():
            val = "" if v is None else str(v)
            if str(k).lower() == "password":
                val = "<已设置>" if val else "<空>"
            entries.append({"key": str(k), "value": val})
    return entries


def probe_rcon(container):
    """只做一次只读 RCON 连通测试；返回 (rcon_dict, rcon_port)。"""
    try:
        cfg = ag.rcon_config(container)
    except Exception:
        cfg = None
    if not cfg:
        return {
            "configured": False,
            "host": "",
            "port": None,
            "reachable": False,
            "error": "未配置 RCON（端口/密码）",
        }, None
    try:
        port, password, host = cfg
    except Exception:
        return {
            "configured": False,
            "host": "",
            "port": None,
            "reachable": False,
            "error": "RCON 配置无法解析",
        }, None
    host = host or "127.0.0.1"
    out = {
        "configured": True,
        "host": host,
        "port": port,
        "reachable": False,
        "error": "",
    }
    try:
        resp = ag.rcon_command(port, password, RCON_PROBE_COMMAND,
                               timeout=3.0, host=host)
    except Exception as e:
        resp = None
        out["error"] = "RCON 探测异常: %s" % type(e).__name__
    if resp is None:
        if not out["error"]:
            out["error"] = "RCON 无响应或认证失败（仅只读探测一次）"
    else:
        out["reachable"] = True
    return out, port


def probe_container(name, ufw_text=None, full=False):
    """体检单个容器（只读），返回报告 dict。"""
    info = docker_inspect(name) or {}
    config = info.get("Config") or {}
    state = info.get("State") or {}
    host_cfg = info.get("HostConfig") or {}
    log_cfg = host_cfg.get("LogConfig") or {}

    image = str(config.get("Image") or info.get("Image") or "")
    running = bool(state.get("Running", False))
    network_mode = str(host_cfg.get("NetworkMode") or info.get("HostConfig", {}).get("NetworkMode") or "")
    log_driver = str(log_cfg.get("Type") or "json-file")
    log_readable = bool(docker_log_readable(name)) if running else False

    rcon, rcon_port = probe_rcon(name)
    if ufw_text is None:
        ufw_text = ufw_status() if str(network_mode).lower() == "host" else ""
    exposure = assess_rcon_exposure(info, rcon_port, ufw_text=ufw_text)

    sdir = ag.settings_dir(name)
    if sdir:
        settings_writable = bool(os.path.isdir(sdir) and os.access(sdir, os.W_OK))
    else:
        settings_writable = False
    _mpath, maps_fname, _fmt = ag._resolve_maps_file(name)
    maps_file = maps_fname or ""
    maps_codes = []
    try:
        codes, _err = ag.read_maps_ini(name)
        maps_codes = [str(c) for c in (codes or [])]
        maps_count = len(codes or [])
    except Exception:
        maps_count = 0
    bans_count, bans_path = _scan_bans(name)
    admins_exists, admins_count, admins_path = _scan_admins(name, sdir or "")
    try:
        ini = _read_settings_ini(name) or {}
        server_name = str(ini.get("ServerName") or "")
    except Exception:
        ini = {}
        server_name = ""
    variables_entries = _mask_variables_entries(ini)
    maps_preview = maps_codes[:20]

    return {
        "container": name,
        "image": image,
        "running": running,
        "network_mode": network_mode,
        "log_driver": log_driver,
        "log_readable": log_readable,
        "rcon": rcon,
        "rcon_public_exposure": exposure,
        "settings_dir": sdir or "",
        "settings_writable": settings_writable,
        "maps_file": maps_file,
        "maps_count": maps_count,
        "maps_preview": maps_preview,
        "bans_count": bans_count,
        "bans_path": bans_path,
        "admins_exists": admins_exists,
        "admins_count": admins_count,
        "admins_path": admins_path,
        "variables_entries": variables_entries,
        "server_name": server_name,
    }


# ============================================================
#  容器发现与报告
# ============================================================
def find_containers(image_filter, explicit=None):
    """优先使用显式 --container，否则复用 warno_agent.discover_containers。"""
    if explicit:
        names = []
        for item in explicit:
            for part in str(item).split(","):
                n = part.strip()
                if n and n not in names:
                    names.append(n)
        return names
    try:
        found = ag.discover_containers(image_filter)
    except Exception:
        found = []
    return list(found or [])


def run_probe(image_filter=DEFAULT_IMAGE_FILTER, containers=None, full=False):
    names = find_containers(image_filter, containers)
    reports = [probe_container(n, full=full) for n in names]
    levels = [r["rcon_public_exposure"]["level"] for r in reports]
    summary = {
        "containers": len(reports),
        "critical": levels.count(LEVEL_CRITICAL),
        "warn": levels.count(LEVEL_WARN),
        "ok": levels.count(LEVEL_OK),
    }
    return {
        "ok": True,
        "probe_version": PROBE_VERSION,
        "agent_version": getattr(ag, "VERSION", ""),
        "generated_at": time.strftime("%Y-%m-%d %H:%M:%S"),
        "image_filter": image_filter,
        "summary": summary,
        "containers": reports,
    }


def _level_label(level):
    if level == LEVEL_CRITICAL:
        return "[CRITICAL]"
    if level == LEVEL_WARN:
        return "[WARN]"
    return "[OK]"


def format_report(result, full=False):
    lines = []
    lines.append("WARNO 容器只读体检报告 (probe %s / agent %s)"
                 % (result.get("probe_version", ""), result.get("agent_version", "")))
    lines.append("时间: %s  镜像过滤: %s" % (result.get("generated_at", ""),
                                         result.get("image_filter", "")))
    s = result.get("summary") or {}
    lines.append("共 %d 个容器：CRITICAL %d / WARN %d / OK %d"
                 % (s.get("containers", 0), s.get("critical", 0),
                    s.get("warn", 0), s.get("ok", 0)))
    for r in result.get("containers") or []:
        exp = r.get("rcon_public_exposure") or {}
        lv = exp.get("level", LEVEL_OK)
        lines.append("")
        lines.append("%s %s" % (_level_label(lv), r.get("container", "")))
        lines.append("  镜像: %s | 运行中: %s | 网络: %s | 日志驱动: %s (可读: %s)"
                     % (r.get("image", ""), "是" if r.get("running") else "否",
                        r.get("network_mode", ""), r.get("log_driver", ""),
                        "是" if r.get("log_readable") else "否"))
        rc = r.get("rcon") or {}
        if rc.get("configured"):
            lines.append("  RCON: %s:%s | 可达: %s%s"
                         % (rc.get("host", ""), rc.get("port", ""),
                            "是" if rc.get("reachable") else "否",
                            (" | " + rc.get("error", "")) if rc.get("error") else ""))
        else:
            lines.append("  RCON: 未配置")
        lines.append("  暴露面: %s - %s" % (lv, exp.get("reason", "")))
        if exp.get("fix_hint"):
            lines.append("  修复建议: %s" % exp.get("fix_hint"))
        lines.append("  settings: %s (可写: %s) | 地图池: %s (%d 张) | 封禁: %d | 房名: %s"
                     % (r.get("settings_dir") or "(未找到)",
                        "是" if r.get("settings_writable") else "否",
                        r.get("maps_file") or "(无)", r.get("maps_count", 0),
                        r.get("bans_count", 0), r.get("server_name") or "(空)"))
        if full:
            ve = r.get("variables_entries") or []
            if ve:
                lines.append("  永久参数 variables.ini (%d 项):" % len(ve))
                for e in ve:
                    lines.append("    %s = %s" % (e.get("key", ""), e.get("value", "")))
            else:
                lines.append("  永久参数 variables.ini: (无)")
            mp = r.get("maps_preview") or []
            lines.append("  地图列表预览: %s"
                         % (", ".join(mp) if mp else "(无)"))
            lines.append("  封禁文件: %s (%d 条)"
                         % (r.get("bans_path") or "(无)", r.get("bans_count", 0)))
            if r.get("admins_exists"):
                lines.append("  管理员名单: 存在 (%d 条) | %s"
                             % (r.get("admins_count", 0), r.get("admins_path") or ""))
            else:
                lines.append("  管理员名单: 不存在 | %s"
                             % (r.get("admins_path") or "(无)"))
    return "\n".join(lines)


def main(argv=None):
    parser = argparse.ArgumentParser(
        description="WARNO 容器只读体检探针（RCON 暴露面 / settings / 地图池 / 封禁）")
    parser.add_argument("--json", action="store_true", help="输出机器可读 JSON")
    parser.add_argument("--image", default=DEFAULT_IMAGE_FILTER,
                        help="容器镜像过滤子串（默认 eugensystems/warno）")
    parser.add_argument("--container", action="append", default=None,
                        help="指定容器名（可重复或逗号分隔），覆盖自动发现")
    parser.add_argument("--full", action="store_true",
                        help="完整预检模式：额外展示 variables.ini / maps 预览 / bans / admins")
    args = parser.parse_args(argv)
    result = run_probe(image_filter=args.image, containers=args.container, full=args.full)
    if args.json:
        sys.stdout.write(json.dumps(result, ensure_ascii=False, indent=2) + "\n")
    else:
        sys.stdout.write(format_report(result, full=args.full) + "\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
