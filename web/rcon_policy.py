# -*- coding: utf-8 -*-
"""RCON 指令安全白名单、参数校验与卡组保安自动全房复扫模块。

红线（不可违反）：
  1. 绝不写 variables.ini（BUG-022 铁律）：21 项游戏设置全部走 RCON setsvar。
  2. 控制台与接口发出的所有 RCON 指令必须经过白名单与注入校验（防换行/过长/未知指令）。
  3. 管理员新增禁用单位或开启卡组保安时，自动复扫该房所有当前在线玩家并立刻回推合规卡组。
"""

import re
import time
import guardcore

MAX_BAN_TS = 2147483647  # BUG-015：WARNO 到期时间戳为 int32 上限

# 允许通过网页端 / RCON 控制台发出的指令头白名单（小写）
# 严格对齐 WARNO 专用服实测真实支持的 6 条核心 RCON 命令头（游戏不认 launch_game/chat 等伪命令）
ALLOWED_RCON_HEADS = frozenset({
    "display_all_clients",
    "kick",
    "ban",
    "unban",
    "setsvar",
    "setpvar",
})

# 只读指令（只需 view 权限即可执行，不修改房间状态）
READONLY_RCON_HEADS = frozenset({"display_all_clients"})

# 允许的服务器设置键名格式
VALID_SVAR_RE = re.compile(r"^[A-Za-z][A-Za-z0-9_]{1,40}$")
VALID_PID_RE = re.compile(r"^[0-9]{1,20}$")
VALID_MAP_RE = re.compile(r"^[A-Za-z0-9_.-]{3,120}$")

# 玩家卡组代码合法字符集（Standard Base64）
VALID_DECK_RE = re.compile(r"^[A-Za-z0-9+/=]{8,4096}$")

MAX_RCON_LEN = 2048


def validate_rcon_command(cmd, allow_deck_push=True):
    """校验 RCON 指令是否合法、无注入且在白名单内。返回 (ok, clean_cmd_or_error)。"""
    if not isinstance(cmd, str):
        return False, "命令必须是字符串"
    clean = cmd.strip()
    if not clean:
        return False, "命令不能为空"
    if ("\n" in clean) or ("\r" in clean) or ("\x00" in clean):
        return False, "命令不能包含换行或空字符"
    head = clean.split(" ", 1)[0].lower()
    if head not in ALLOWED_RCON_HEADS:
        return False, "命令不在允许白名单内: %s" % head
    # 普通指令限 400 字符；setpvar PlayerDeckContent 允许到 2048 字符（大卡组码）
    limit = MAX_RCON_LEN if (allow_deck_push and head == "setpvar") else 400
    if len(clean) > limit:
        return False, "命令过长（上限 %d 字符）" % limit
    return True, clean


def build_kick_cmd(player_id):
    pid = str(player_id or "").strip()
    if not VALID_PID_RE.match(pid):
        raise ValueError("玩家 ID 不合法: %r" % (player_id,))
    return "kick %s" % pid


def build_ban_cmd(player_id, hours):
    pid = str(player_id or "").strip()
    if not VALID_PID_RE.match(pid):
        raise ValueError("玩家 ID 不合法: %r" % (player_id,))
    try:
        h = float(hours)
    except (TypeError, ValueError):
        raise ValueError("封禁时长必须是数字")
    if not (0 < h <= 1000000):
        raise ValueError("封禁时长超出范围 (0, 1000000]")
    # WARNO RCON ban 单位为小时（整数），且到期时间戳不能超过 int32 上限（BUG-015）
    max_hours = max(1, (MAX_BAN_TS - int(time.time())) // 3600)
    h_int = min(max_hours, max(1, int(round(h))))
    return "ban %s %d" % (pid, h_int)


def build_unban_cmd(player_id):
    pid = str(player_id or "").strip()
    if not VALID_PID_RE.match(pid):
        raise ValueError("玩家 ID 不合法: %r" % (player_id,))
    return "unban %s" % pid


def build_switch_side_cmd(player_id, alliance):
    pid = str(player_id or "").strip()
    if not VALID_PID_RE.match(pid):
        raise ValueError("玩家 ID 不合法: %r" % (player_id,))
    if isinstance(alliance, bool):
        raise ValueError("阵营值只能是 0（蓝方）或 1（红方）")
    try:
        a = int(alliance)
    except (TypeError, ValueError):
        raise ValueError("阵营值只能是 0（蓝方）或 1（红方）")
    if a not in (0, 1):
        raise ValueError("阵营值只能是 0（蓝方）或 1（红方）")
    return "setpvar %s PlayerAlliance %d" % (pid, a)


def build_rename_cmd(player_id, new_name):
    pid = str(player_id or "").strip()
    if not VALID_PID_RE.match(pid):
        raise ValueError("玩家 ID 不合法: %r" % (player_id,))
    name = str(new_name or "").strip()
    if not name or len(name) > 40 or any(ord(ch) < 32 for ch in name):
        raise ValueError("新名字不合法（1-40 字符，不能包含控制字符或换行）")
    inner = name[1:-1] if (len(name) >= 2 and name.startswith("[") and name.endswith("]")) else name
    if not inner.strip():
        raise ValueError("新名字不能为空")
    if "[" in inner or "]" in inner:
        raise ValueError("新名字不能包含方括号 [ 或 ]（会触发 RCON 语法截断）")
    if " " in name and not (name.startswith("[") and name.endswith("]")):
        name = "[%s]" % name
    return "setpvar %s PlayerName %s" % (pid, name)


def build_set_deck_cmd(player_id, deck_code):
    pid = str(player_id or "").strip()
    if not VALID_PID_RE.match(pid):
        raise ValueError("玩家 ID 不合法: %r" % (player_id,))
    code = str(deck_code or "").strip()
    if not VALID_DECK_RE.match(code):
        raise ValueError("卡组代码格式不合法")
    # 二次校验：必须是合法可解析的 WARNO 卡组码
    guardcore.parse_deck(code)
    return "setpvar %s PlayerDeckContent %s" % (pid, code)


def build_setsvar_cmd(key, value):
    k = str(key or "").strip()
    if not VALID_SVAR_RE.match(k):
        raise ValueError("服务器变量名不合法: %r" % (key,))
    v = "" if value is None else str(value).strip()
    if any(ord(ch) < 32 for ch in v):
        raise ValueError("变量值不能包含换行或控制字符")
    if len(v) > 350:
        raise ValueError("变量值过长（上限 350 字符）")
    if not v:
        # 例如清除密码：setsvar Password
        return "setsvar %s" % k
    inner = v[1:-1] if (len(v) >= 2 and v.startswith("[") and v.endswith("]")) else v
    if not inner.strip():
        return "setsvar %s" % k
    if "[" in inner or "]" in inner:
        raise ValueError("变量值不能包含方括号 [ 或 ]（会触发 RCON 语法截断）")
    if " " in v and not (v.startswith("[") and v.endswith("]")):
        v = "[%s]" % v
    return "setsvar %s %s" % (k, v)


def build_change_map_cmd(map_code):
    code = str(map_code or "").strip()
    if not VALID_MAP_RE.match(code):
        raise ValueError("地图代号不合法: %r" % (map_code,))
    return "setsvar Map %s" % code


def rescan_room_decks(room_name, players, guard_entry, div_meta, unit_names, send_rcon):
    """卡组保安自动全房复扫。

    当管理员开启某房卡组保安或新增禁用单位时，立刻扫描该房所有在线玩家：
    - 命中黑名单且可安全过滤（guard_decision == 'push'）→ 自动发 RCON 推送合规卡组；
    - 不可玩师 / Mod 师 / 复杂尾 / 删空 → 记录为跳过或降级，绝不误推导致客户端崩溃。

    参数:
      room_name: 房间容器名
      players: 在线玩家列表，每项至少包含 id, name, deck（可选）
      guard_entry: {"enabled": bool, "banned": [{"id": int, "name": str}, ...]}
      div_meta: divisions_meta.json 解析后的 dict[int, dict]
      unit_names: unit_names.json 解析后的 dict[int, str]
      send_rcon: callable(room_name, command) -> (ok: bool, reply: str)

    返回:
      dict: {"room": str, "scanned": int, "pushed": [...], "skipped": [...], "errors": [...]}
    """
    summary = {
        "room": room_name,
        "scanned": 0,
        "pushed": [],
        "skipped": [],
        "errors": [],
    }
    if not guard_entry or not guard_entry.get("enabled"):
        return summary
    banned_ids = {
        int(b["id"]) for b in (guard_entry.get("banned") or [])
        if isinstance(b, dict) and isinstance(b.get("id"), int)
    }
    if not banned_ids:
        return summary

    for p in (players or []):
        if not isinstance(p, dict):
            continue
        pid = str(p.get("id") or "").strip()
        code = (p.get("deck") or "").strip()
        if not pid or not code:
            continue
        summary["scanned"] += 1
        res = guardcore.guard_filter(code, banned_ids, None, unit_names)
        if not res.get("ok"):
            summary["skipped"].append({
                "player_id": pid, "name": p.get("name") or "", "reason": "skip_invalid"
            })
            continue
        # STRAT / Mod 师红线先于 noop 检查
        meta = div_meta.get(res["division"]) if div_meta else None
        if not meta or not meta.get("playable") or res.get("modded"):
            summary["skipped"].append({
                "player_id": pid, "name": p.get("name") or "", "reason": "skip_strat"
            })
            continue
        decision = guardcore.guard_decision(res, div_meta)
        if decision == "noop":
            continue
        if decision != "push":
            summary["skipped"].append({
                "player_id": pid,
                "name": p.get("name") or "",
                "reason": decision,
                "removed": res.get("removed") or [],
            })
            continue

        new_code = res["newCode"]
        cmd = "setpvar %s PlayerDeckContent %s" % (pid, new_code)
        try:
            ok, reply = send_rcon(room_name, cmd)
        except Exception as e:
            ok, reply = False, str(e)
        if ok:
            summary["pushed"].append({
                "player_id": pid,
                "name": p.get("name") or "",
                "removed": res.get("removed") or [],
                "new_code": new_code,
                "reply": reply,
            })
        else:
            summary["errors"].append({
                "player_id": pid,
                "name": p.get("name") or "",
                "error": reply or "RCON 推送失败",
            })
    return summary
