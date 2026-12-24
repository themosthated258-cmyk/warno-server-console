# -*- coding: utf-8 -*-
"""网页版服务端核心 v2（纯 Python 标准库 + SQLite）。

核心职责：
  1. 房间状态与增量事件存储（Store）：修复 BUG-034 全部 4 处协议问题
     （ping/snapshot 统一带 kind、Last-Event-ID 优先于 ?since=、全量状态 diff、X-Accel-Buffering: no）。
  2. 认证与细粒度权限（AuthDB）：scrypt 密码、HttpOnly 会话 Cookie、登录防爆破、
     超级管理员 / 管理员 / 协管员 / 观察员 + 8 项细粒度权限 + 房间级隔离。
  3. 6 大核心运维接口 + 实时推卡组 + 卡组保安保存自动全房复扫，
     所有 RCON 指令按操作账号归属落库（密码自动脱敏），严守 BUG-022 绝不写 variables.ini。
  4. 出站流量实时计量（TrafficMeter），守护 VPS1 1 TB 月流量额度。

运行：
  python web/warno_web.py --demo           （演示模式，本机只读或配 --db 启用完整登录/操作）
  python web/warno_web.py --config ...     （对接 config.json 真实采集器）
"""

import argparse
import base64
import hashlib
import http.cookies
import ipaddress
import json
import os
import re
import secrets
import shutil
import sys
import threading
import time
from collections import deque
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, unquote, urlsplit

VERSION = "0.3.5"
MIN_AGENT_VERSION = "0.1.0"
# BUG-042：地图轮换池要读服务器真实 maps.ini，需要采集器 v0.2.4+（旧的自动退回日志值）
REC_AGENT_VERSION = "0.2.4"
PROTOCOL = 1          # 浏览器和这个服务约定好的协议版本；对不上时网页会提示刷新
HEARTBEAT_S = 15      # 推送连接多久发一次心跳（防运营商把空闲连接掐掉）
SEND_TIMEOUT_S = 30   # 往浏览器写数据最多等多久
IDLE_TIMEOUT_S = 60   # 普通连接多久没请求就断开（BUG-029 的教训）
RING_SIZE = 5000      # 最多保留多少条事件
MAX_BODY_BYTES = 256 * 1024  # JSON 请求体上限 256 KB
MAX_SYNC_BODY_BYTES = 16 * 1024 * 1024  # 数据同步单批上限 16 MB
COOKIE_NAME = "warno_sid"
_SYNC_TX_RE = re.compile(r"^[A-Za-z0-9_-]{8,64}$")
_SYNC_PATH_RE = re.compile(
    r"^(?:meta/[A-Za-z0-9_.-]+\.json|data/maps_pool\.json|images/(?:units|divisions)/[A-Za-z0-9_.-]+\.webp)$"
)

_ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
if _ROOT not in sys.path:
    sys.path.insert(0, _ROOT)

from web import auth_db as _auth
from web import ops_bridge as _ops_bridge
from web.deck_engine import DeckEngine
from web.traffic import TrafficMeter

# 允许随永久配置保存同步下发 RCON setsvar 的安全键集合
SAFE_RCON_VARIABLE_KEYS = frozenset({
    "ServerName", "NbMaxPlayer", "NbMinPlayer", "GameType", "CombatRule",
    "InitMoney", "IncomeRate", "Upkeep", "TimeLimit", "ScoreLimit",
    "WarmupCountdown", "LoadingTimeMax", "DeploiementTimeMax",
    "DebriefingTimeMax", "AllowObservers", "ObserverDelay",
    "MapRotationType", "InverseSpawnPoints", "MustRandomizeStartingPoints", "Password",
})

_RCON_PASSWORD_CMD_RE = re.compile(r"(?i)^(\s*setsvar\s+password)(?:\s+(.+?))?\s*$")


def _redact_rcon_password_command(cmd):
    """审计日志脱敏：把 setsvar Password ... 的密码值替换为 <redacted>。"""
    s = str(cmd or "")
    m = _RCON_PASSWORD_CMD_RE.match(s)
    if not m:
        return s
    head = m.group(1).strip()
    if m.group(2) and m.group(2).strip():
        return "%s <redacted>" % head
    return head


def _mask_variable_entries_for_audit(entries):
    """审计详情中把 Password 的 value 脱敏为 <redacted>。"""
    out = []
    if not isinstance(entries, list):
        return out
    for e in entries:
        if not isinstance(e, dict):
            continue
        k = str(e.get("key") or "")
        v = e.get("value")
        if k.lower() == "password":
            v = "<redacted>"
        out.append({"key": k, "value": v})
    return out


# ---------------------------------------------------------------- 数据整理
def _int(value, default=0):
    try:
        return int(value)
    except (TypeError, ValueError):
        return default


def _ver_tuple(ver):
    if not ver:
        return (0, 0, 0)
    nums = [int(x) for x in re.findall(r"\d+", str(ver))[:3]]
    while len(nums) < 3:
        nums.append(0)
    return tuple(nums)


def _agent_version_warning(agent_version):
    v = str(agent_version or "").strip()
    if not v:
        return ""
    vt = _ver_tuple(v)
    if vt < _ver_tuple(MIN_AGENT_VERSION):
        return "采集器版本过旧（v%s < 最低要求 v%s），请尽快升级" % (v, MIN_AGENT_VERSION)
    if vt < _ver_tuple(REC_AGENT_VERSION):
        return "采集器版本偏旧（v%s，推荐升级至 v%s+）" % (v, REC_AGENT_VERSION)
    return ""


def _strip_password_plain_deep(obj):
    if isinstance(obj, dict):
        return {
            k: _strip_password_plain_deep(v)
            for k, v in obj.items()
            if str(k) != "password_plain"
        }
    if isinstance(obj, list):
        return [_strip_password_plain_deep(x) for x in obj]
    return obj


def _extract_password_plain(room):
    """从房间状态中提取 (是否包含 password_plain 字段, 明文值)。"""
    if not isinstance(room, dict):
        return False, ""
    if "password_plain" in room:
        v = room.get("password_plain")
        return True, "" if v is None else str(v).strip()
    srv = room.get("server")
    if isinstance(srv, dict) and "password_plain" in srv:
        v = srv.get("password_plain")
        return True, "" if v is None else str(v).strip()
    return False, ""


def _project_room(room):
    """公开输出投影：剥离 password_plain，仅保留 password_set 与脱敏 Password 占位。"""
    if not isinstance(room, dict):
        return room
    raw_plain = str(room.get("password_plain") or "").strip()
    out = _strip_password_plain_deep(room)
    settings = out.get("settings")
    pw_set = bool(out.get("password_set")) or bool(raw_plain)
    if isinstance(settings, dict):
        for pk in ("Password", "password"):
            if str(settings.get(pk) or "").strip() not in ("", "已设置"):
                pw_set = True
                break
        safe = {}
        for k, v in settings.items():
            if str(k).strip().lower() in ("password", "password_plain"):
                continue
            safe[str(k)] = v
        safe["Password"] = "已设置" if pw_set else ""
        out["settings"] = safe
        out["password_set"] = pw_set
    elif ("password_set" in room) or raw_plain:
        out["password_set"] = pw_set
    server = room.get("server")
    if not isinstance(server, dict):
        server = room
    out["maps_file"] = str(server.get("maps_file") or "")
    return out


def public_room(raw, site, site_name=None):
    """把采集器的房间详情整理成给浏览器看的那一份。

    只留界面要用的字段。玩家的 IP、卡组代码、房间密码都不带。
    """
    raw = raw or {}
    server = raw.get("server") or {}
    settings = server.get("settings") or {}
    container = str(raw.get("container") or "")
    players = []
    online_list = raw.get("online_players")
    if isinstance(online_list, list):
        # 采集器返回 online_players 时已按 RCON / 实时日志筛选过在线名单，
        # 绝不再拿日志侧 p["online"] 二次过滤，避免误杀 RCON 查到的在线玩家。
        source = online_list
        filter_online = False
    else:
        source = raw.get("players") or []
        filter_online = True
    for p in source:
        if not isinstance(p, dict):
            continue
        if filter_online and not p.get("online", True):
            continue
        name = str(p.get("name") or "")
        orig = str(p.get("original_name") or "")
        steam = str(p.get("steam_id") or p.get("steam64") or "")
        players.append({
            "id": str(p.get("id") or ""),
            "name": name,
            "original_name": orig,
            "steam_id": steam,
            "level": p.get("level"),
            "elo": p.get("elo"),
            "division": p.get("division"),
            "coalition": p.get("coalition"),
            "ready": bool(p.get("ready")),
            "hits": p.get("hits"),
        })
    # BUG-037：把房间实时参数（variables.ini + RCON 实时值）下发给前端，
    # 房密一律不外泄明文，只给布尔 password_set 与「已设置」占位。
    password_plain = str(server.get("password_plain") or raw.get("password_plain") or "").strip()
    password_set = (
        bool(server.get("password_set"))
        or bool(password_plain)
        or bool(str(settings.get("Password") or "").strip())
    )
    safe_settings = {}
    for k, v in (settings or {}).items():
        if str(k).strip().lower() in ("password", "password_plain"):
            continue
        safe_settings[str(k)] = v
    safe_settings["Password"] = "已设置" if password_set else ""
    # BUG-042：把服务器真实 maps.ini 轮换池下发给前端。之前前端自己维护
    # 一份永远从 [] 开始的 rotationPool，界面上永远显示 0 张。
    rotation = []
    raw_rotation = server.get("rotation")
    if isinstance(raw_rotation, list):
        for code in raw_rotation:
            if isinstance(code, str) and code and code not in rotation:
                rotation.append(code)
    return {
        "id": "%s/%s" % (site, container),
        "site": site_name or site,
        "container": container,
        "name": str(settings.get("ServerName") or ""),
        "map": str(server.get("map") or ""),
        "phase": str(server.get("game_phase_label") or ""),
        "phase_key": server.get("game_phase"),
        "running": bool(raw.get("container_running")),
        "log_ok": bool(raw.get("log_ok")),
        "players_max": _int(settings.get("NbMaxPlayer"), 0),
        "players_online": len(players),
        "source": raw.get("online_source") or "",
        "checked_at": raw.get("rcon_at"),
        "updated_at": time.time(),
        "players": players,
        "settings": safe_settings,
        "password_set": password_set,
        "boot_count": _int(server.get("boot_count"), 0),
        "rotation": rotation,
        "rotation_source": str(server.get("rotation_source") or "log"),
        "rotation_at": server.get("rotation_at"),
        "maps_ini_ok": bool(server.get("maps_ini_ok")),
        "maps_ini_error": str(server.get("maps_ini_error") or ""),
        "maps_file": str(server.get("maps_file") or ""),
    }


def public_player(p):
    return {k: p.get(k) for k in ("id", "name", "original_name", "steam_id", "level", "elo", "division", "coalition", "ready", "hits")}


def _allow_room(room_name, allowed_rooms):
    """判断某个房间是否在授权范围内。

    room_name 可能是裸容器名（warno-server1），也可能是全局唯一 room_id（VPS1/warno-server1）。
    旧数据里的裸名授权继续生效：授权 warno-server1 时两个节点的同名房间都放行；
    要精确到节点，请授权完整的 site/container。
    """
    if allowed_rooms is None or "*" in allowed_rooms:
        return True
    rm = str(room_name or "")
    if rm in allowed_rooms:
        return True
    if "/" in rm:
        return rm.split("/", 1)[1] in allowed_rooms
    return False


# ---------------------------------------------------------------- 事件记录
class Store(object):
    """保存最新一份房间数据，以及带序号的变更记录。线程安全。"""

    def __init__(self, ring_size=RING_SIZE, rich_events=False, auth_db=None, expected_sites=None):
        self.ring_size = ring_size
        self.rich_events = bool(rich_events)
        self.auth_db = auth_db
        self.expected_sites = {str(s) for s in expected_sites if s} if expected_sites else None
        self.events = deque(maxlen=ring_size)
        self.seq = 0
        self.sites = {}        # 服务器名 -> {容器名: 房间}
        self.status = {}       # 服务器名 -> 取数情况
        self.updated_at = None
        self.data_version = "v1"
        self.room_passwords = {}  # room_id -> 明文房间密码（仅认证会话可见）
        self.original_names = {}  # pid -> 首次见到的原始昵称
        self.steam_ids = {}       # pid -> Steam64
        self.rcon_recent = {}     # 房间 -> deque(maxlen=120)，最近原始 RCON 指令
        self._rcon_seq = 0
        self._sites_sig = None
        self.cond = threading.Condition()

    def _sites_ready_for_bare_migration_locked(self, sites_map):
        if not self.expected_sites:
            return True
        return self.expected_sites.issubset(set(sites_map.keys()))

    def _canonical_room_key_locked(self, room, sites_map=None):
        """把 room key 规范化为 canonical room_id（始终优先保留 site/container）。

        - 显式带 site/ 的键绝不降级成裸容器名（避免多节点启动竞态下把 VPS1/xxx 剥成 xxx）。
        - 裸容器名仅在所有预期站点均已就位且能唯一映射到单个 site/container 时升级。
        """
        rm = str(room or "").strip()
        if not rm:
            return ""
        if "/" in rm:
            return rm
        sites_map = self.sites if sites_map is None else sites_map
        if len(sites_map) > 1 and self._sites_ready_for_bare_migration_locked(sites_map):
            cands = [
                "%s/%s" % (s, rm)
                for s, rooms in sites_map.items()
                if rm in rooms
            ]
            if len(cands) == 1:
                return cands[0]
        return rm

    def canonical_room_key(self, room):
        with self.cond:
            return self._canonical_room_key_locked(room)

    def _room_password_candidate_keys_locked(self, site, container, sites_map=None):
        sites_map = self.sites if sites_map is None else sites_map
        rid = "%s/%s" % (site, container)
        canonical = self._canonical_room_key_locked(rid, sites_map)
        keys = []
        for k in (canonical, rid, str(container)):
            if k and k not in keys:
                keys.append(k)
        return canonical, keys

    def _write_room_password_locked(self, canonical, password):
        pw = "" if password is None else str(password).strip()
        if pw:
            self.room_passwords[canonical] = pw
        else:
            self.room_passwords.pop(canonical, None)
        if self.auth_db is not None:
            try:
                self.auth_db.set_room_kv(canonical, "Password", pw)
            except Exception:
                pass

    def _sync_room_password_locked(self, site, container, password_plain, sites_map=None):
        """同步某房间最新明文密码，返回 (changed, canonical_key, password)。"""
        pw = "" if password_plain is None else str(password_plain).strip()
        canonical, keys = self._room_password_candidate_keys_locked(
            site, container, sites_map=sites_map
        )
        cur_pw = ""
        found_keys = []
        for k in keys:
            if k in self.room_passwords:
                if not found_keys:
                    cur_pw = str(self.room_passwords.get(k) or "")
                found_keys.append(k)
        key_changed = False
        if pw:
            if canonical not in self.room_passwords:
                key_changed = True
            if any(k != canonical for k in found_keys):
                key_changed = True
        elif found_keys:
            key_changed = True
        value_changed = (cur_pw != pw)
        if not value_changed and not key_changed:
            return False, canonical, pw
        for k in keys:
            if k == canonical:
                continue
            if k in self.room_passwords:
                self.room_passwords.pop(k, None)
                if self.auth_db is not None:
                    try:
                        self.auth_db.set_room_kv(k, "Password", "")
                    except Exception:
                        pass
        self._write_room_password_locked(canonical, pw)
        return True, canonical, pw

    def _migrate_legacy_room_keys_locked(self, sites_map=None, scan_db=False):
        """把可唯一映射的历史裸容器名 key 迁移到 canonical key 并清理旧 key。"""
        sites_map = self.sites if sites_map is None else sites_map
        if not sites_map or not self._sites_ready_for_bare_migration_locked(sites_map):
            return
        if scan_db and self.auth_db is not None:
            try:
                db_map = self.auth_db.get_all_room_kv("Password") or {}
            except Exception:
                db_map = {}
            for k, v in db_map.items():
                if v and k not in self.room_passwords:
                    self.room_passwords[k] = v
        for old_key in list(self.room_passwords.keys()):
            new_key = self._canonical_room_key_locked(old_key, sites_map)
            if not new_key or new_key == old_key:
                continue
            old_val = self.room_passwords.get(old_key)
            if old_val and new_key not in self.room_passwords:
                self.room_passwords[new_key] = old_val
                if self.auth_db is not None:
                    try:
                        self.auth_db.set_room_kv(new_key, "Password", old_val)
                    except Exception:
                        pass
            self.room_passwords.pop(old_key, None)
            if self.auth_db is not None:
                try:
                    self.auth_db.set_room_kv(old_key, "Password", "")
                except Exception:
                    pass

    def migrate_legacy_room_keys(self, sites_map=None, scan_db=True):
        with self.cond:
            self._migrate_legacy_room_keys_locked(sites_map, scan_db=scan_db)

    def set_room_password(self, room, password):
        with self.cond:
            rm = self._canonical_room_key_locked(room)
            pw = "" if password is None else str(password).strip()
            if pw:
                self.room_passwords[rm] = pw
            else:
                self.room_passwords.pop(rm, None)

    def get_room_passwords(self, allowed_rooms=None):
        with self.cond:
            return {
                k: v for k, v in self.room_passwords.items()
                if _allow_room(k, allowed_rooms)
            }

    def emit_custom(self, kind, **fields):
        """手动广播一条服务端事件（如 data_version / guard_update）。"""
        with self.cond:
            self.seq += 1
            ev = {"seq": self.seq, "kind": kind, "at": round(time.time(), 3)}
            ev.update(fields)
            self.events.append(ev)
            self.cond.notify_all()
            return ev

    def record_rcon(self, room, username, source, command, reply="", ok=True):
        """记录一条原始 RCON 指令到内存环形缓存，并广播 rcon_log 实时事件。"""
        rm = str(room or "")
        if not rm:
            return None
        with self.cond:
            self._rcon_seq += 1
            item = {
                "id": self._rcon_seq,
                "at": round(time.time(), 3),
                "room": rm,
                "username": str(username or ""),
                "source": str(source or "action"),
                "command": str(command or "")[:500],
                "reply": str(reply or "")[:1000],
                "ok": bool(ok),
            }
            dq = self.rcon_recent.setdefault(rm, deque(maxlen=120))
            dq.append(item)
            if self.rich_events:
                self.seq += 1
                ev = {
                    "seq": self.seq,
                    "kind": "rcon_log",
                    "at": item["at"],
                    "room": rm,
                    "username": item["username"],
                    "source": item["source"],
                    "command": item["command"],
                    "reply": item["reply"],
                    "ok": item["ok"],
                }
                self.events.append(ev)
                self.cond.notify_all()
            return item

    def clear_password_after_boot(self, site, container, password_plain=None):
        """重启后与采集器最新上报的 password_plain 同步（无默认密码则清空）。"""
        with self.cond:
            changed, canonical, pw = self._sync_room_password_locked(
                site, container, "" if password_plain is None else password_plain
            )
        if changed and self.rich_events:
            self.emit_custom("room_password", room=canonical, password=pw)
        return changed

    def apply_site(self, site, rooms, st_obj=None):
        """只刷新一个站点的房间（独立轮询线程用），其他站点原样保留。"""
        with self.cond:
            merged = {k: list(v.values()) for k, v in self.sites.items()}
            status = dict(self.status)
        if rooms is not None:
            merged[site] = rooms
        else:
            merged.pop(site, None)
        if st_obj is not None:
            status[site] = st_obj
        return self.apply(merged, status)

    def get_recent_rcon(self, room, limit=80):
        limit = max(1, min(int(limit or 80), 200))
        with self.cond:
            dq = self.rcon_recent.get(str(room or ""))
            if not dq:
                return []
            return list(reversed(dq))[:limit]

    def apply(self, sites, status=None):
        """用新取到的数据更新，返回这次产生的新事件。

        第一次见到某个房间时不记进出事件（免得一打开就刷一屏）。
        """
        with self.cond:
            had_sites = bool(self.sites)
            old_status = dict(self.status)
            new = {}
            observed = []
            for site, rooms in (sites or {}).items():
                bucket = new.setdefault(site, {})
                for room in rooms:
                    bucket[room["container"]] = room
                    for p in room.get("players") or []:
                        if isinstance(p, dict) and p.get("id"):
                            observed.append(p)
            if observed:
                if self.auth_db is not None:
                    try:
                        self.auth_db.observe_players(observed)
                        profs = self.auth_db.get_player_profiles([p["id"] for p in observed])
                        for pid, prof in profs.items():
                            if prof.get("original_name") and pid not in self.original_names:
                                self.original_names[pid] = prof["original_name"]
                            if prof.get("steam_id") and not self.steam_ids.get(pid):
                                self.steam_ids[pid] = prof["steam_id"]
                    except Exception:
                        pass
                for p in observed:
                    pid = str(p.get("id") or "")
                    if not pid:
                        continue
                    orig = str(p.get("original_name") or "").strip()
                    nm = str(p.get("name") or "").strip()
                    steam = str(p.get("steam_id") or p.get("steam64") or "").strip()
                    if pid not in self.original_names:
                        if orig:
                            self.original_names[pid] = orig
                        elif nm:
                            self.original_names[pid] = nm
                    if steam and not self.steam_ids.get(pid):
                        self.steam_ids[pid] = steam
                    p["original_name"] = self.original_names.get(pid) or orig or nm
                    p["steam_id"] = steam or self.steam_ids.get(pid) or ""
            if status is not None:
                self.status = dict(status)
            out = []

            def emit(kind, **fields):
                self.seq += 1
                event = {"seq": self.seq, "kind": kind, "at": round(time.time(), 3)}
                event.update(fields)
                # 房间事件额外带全局唯一 room_id，权限过滤与前端展示据此精确区分节点
                if event.get("site") and event.get("room"):
                    event["room_id"] = "%s/%s" % (event["site"], event["room"])
                self.events.append(event)
                out.append(event)

            new_sig = tuple(sorted(
                (s, tuple(sorted(rooms.keys()))) for s, rooms in new.items()
            ))
            if new_sig != getattr(self, "_sites_sig", None):
                self._sites_sig = new_sig
                self._migrate_legacy_room_keys_locked(
                    new, scan_db=(self.auth_db is not None)
                )

            for site in sorted(set(self.sites) | set(new)):
                old_rooms = self.sites.get(site, {})
                new_rooms = new.get(site, {})

                # 新出现的房间（初始化后动态新增）
                if self.rich_events and had_sites:
                    for container in sorted(new_rooms):
                        if container not in old_rooms:
                            emit("room_upsert", site=site, room=container,
                                 room_data=_project_room(new_rooms[container]))

                # 首次收到/动态新增的房间：若带 password_plain 也同步房密
                for container in sorted(new_rooms):
                    if container in old_rooms:
                        continue
                    cur = new_rooms[container]
                    has_plain, plain_val = _extract_password_plain(cur)
                    if not has_plain:
                        continue
                    changed, pkey, ppw = self._sync_room_password_locked(
                        site, container, plain_val, sites_map=new
                    )
                    if changed:
                        emit("room_password", site=site, room=container,
                             password=ppw)

                for container in sorted(old_rooms):
                    old = old_rooms[container]
                    cur = new_rooms.get(container)
                    if cur is None:
                        for p in old["players"]:
                            emit("leave", site=site, room=container, player=public_player(p),
                                 reason="房间消失")
                        if self.rich_events:
                            emit("room_remove", site=site, room=container)
                        continue
                    if old["map"] != cur["map"]:
                        emit("map", site=site, room=container, frm=old["map"], to=cur["map"])
                    # 采集器上报的 password_plain 全通道同步；重启后按最新上报值同步
                    boot_grew = (
                        _int(old.get("boot_count"), 0) < _int(cur.get("boot_count"), 0)
                    )
                    has_plain, plain_val = _extract_password_plain(cur)
                    if boot_grew:
                        changed, pkey, ppw = self._sync_room_password_locked(
                            site, container,
                            plain_val if has_plain else "",
                            sites_map=new,
                        )
                        if changed:
                            emit("room_password", site=site, room=container,
                                 password=ppw)
                    elif has_plain:
                        changed, pkey, ppw = self._sync_room_password_locked(
                            site, container, plain_val, sites_map=new
                        )
                        if changed:
                            emit("room_password", site=site, room=container,
                                 password=ppw)
                    if old["phase"] != cur["phase"]:
                        emit("phase", site=site, room=container, frm=old["phase"], to=cur["phase"])
                    if self.rich_events and (
                        old.get("running") != cur.get("running")
                        or old.get("log_ok") != cur.get("log_ok")
                    ):
                        emit("room_status", site=site, room=container,
                             running=bool(cur.get("running")), log_ok=bool(cur.get("log_ok")))

                    before = {p["id"] or p["name"]: p for p in old["players"]}
                    after = {p["id"] or p["name"]: p for p in cur["players"]}
                    for key in before:
                        if key not in after:
                            emit("leave", site=site, room=container, player=public_player(before[key]))
                    for key in after:
                        if key not in before:
                            emit("join", site=site, room=container, player=public_player(after[key]))
                        elif self.rich_events:
                            bp, ap = before[key], after[key]
                            if (bp.get("name") != ap.get("name")
                                    or bp.get("original_name") != ap.get("original_name")
                                    or bp.get("steam_id") != ap.get("steam_id")
                                    or bp.get("ready") != ap.get("ready")
                                    or bp.get("division") != ap.get("division")
                                    or bp.get("coalition") != ap.get("coalition")
                                    or bp.get("hits") != ap.get("hits")):
                                emit("player_update", site=site, room=container,
                                     player=public_player(ap))

            if self.rich_events and status is not None:
                for sname in sorted(set(old_status) | set(self.status)):
                    o_st = old_status.get(sname) or {}
                    n_st = self.status.get(sname) or {}
                    if o_st and (
                        o_st.get("ok") != n_st.get("ok")
                        or o_st.get("version_warning") != n_st.get("version_warning")
                        or o_st.get("agent_version") != n_st.get("agent_version")
                    ):
                        emit("site_status", site=sname, status=dict(n_st))

            self.sites = new
            self.updated_at = time.time()
            self.cond.notify_all()
            return out

    def snapshot(self, allowed_rooms=None):
        with self.cond:
            filtered_sites = {}
            for name, rooms in self.sites.items():
                filtered_sites[name] = [
                    _project_room(rooms[c]) for c in sorted(rooms)
                    if _allow_room("%s/%s" % (name, c), allowed_rooms)
                ]
            return {
                "seq": self.seq,
                "sites": filtered_sites,
                "status": {name: dict(s) for name, s in self.status.items()},
                "updated_at": self.updated_at,
                "data_version": self.data_version,
            }

    def events_after_with_seq(self, since, allowed_rooms=None):
        """原子返回 (序号大于 since 的事件, 是否完整, 加锁时的最新 seq)。"""
        with self.cond:
            cur_seq = self.seq
            if since > cur_seq:
                # 服务端重启后 seq 重新归零，客户端游标大于当前 seq 时必须下发全量快照自愈
                return [], False, cur_seq
            if cur_seq and len(self.events) >= self.ring_size > 0 and self.events:
                oldest = self.events[0]["seq"]
                complete = since >= oldest - 1
            else:
                complete = True
            evs = [
                e for e in self.events
                if e["seq"] > since
                and (not (e.get("room_id") or e.get("room"))
                     or _allow_room(e.get("room_id") or e.get("room"), allowed_rooms))
            ]
            return evs, complete, cur_seq

    def events_after(self, since, allowed_rooms=None):
        """返回序号大于 since 的事件，以及「这些事件是否还完整保留着」。"""
        evs, complete, _ = self.events_after_with_seq(since, allowed_rooms=allowed_rooms)
        return evs, complete

    def wait_for(self, since, timeout):
        """等到有比 since 更新的事件为止；超时返回 None。"""
        with self.cond:
            if self.seq <= since:
                self.cond.wait(timeout)
            return self.seq if self.seq > since else None


# ---------------------------------------------------------------- 网页服务
_MIME = {
    ".html": "text/html; charset=utf-8",
    ".js": "application/javascript; charset=utf-8",
    ".mjs": "application/javascript; charset=utf-8",
    ".css": "text/css; charset=utf-8",
    ".json": "application/json; charset=utf-8",
    ".svg": "image/svg+xml",
    ".png": "image/png",
    ".webp": "image/webp",
    ".ico": "image/x-icon",
    ".woff2": "font/woff2",
}


class Handler(BaseHTTPRequestHandler):
    server_version = "WarnoWeb/" + VERSION
    protocol_version = "HTTP/1.1"   # v0.3.4：开启 Keep-Alive，所有响应必须带精确 Content-Length
    timeout = IDLE_TIMEOUT_S
    store = None
    static_dir = None
    images_dir = None
    data_root = None
    maps = {}
    maps_list = []
    image_base_url = ""     # 卡图 CDN 前缀（如 https://cdn.xxx），留空走相对路径
    poke_hook = None        # 写操作后立刻唤醒对应站点轮询线程的回调
    auth_db = None          # AuthDB 实例；为 None 时保持本地只读模式
    ops = None              # BaseOpsBackend 实例
    deck_engine = None      # DeckEngine 实例
    traffic = None          # TrafficMeter 实例
    cookie_secure = False
    trust_proxy = "cloudflare"  # cloudflare / nginx / none
    max_sse_total = 128
    max_sse_per_user = 8
    _sse_lock = threading.Lock()
    _sse_total = 0
    _sse_by_user = {}

    def log_message(self, fmt, *args):
        pass

    def _client_ip(self):
        # 仅来自本机回环且按 --trust-proxy 指定模式时才读取透传头，并严格校验 IP 合法性
        peer = self.address_string()
        if peer in ("127.0.0.1", "::1"):
            mode = (self.trust_proxy or "cloudflare").lower()
            hdr_name = "CF-Connecting-IP" if mode == "cloudflare" else ("X-Real-IP" if mode == "nginx" else "")
            if hdr_name:
                raw = (self.headers.get(hdr_name) or "").strip()[:64]
                if raw:
                    try:
                        return str(ipaddress.ip_address(raw))
                    except ValueError:
                        pass
        return peer

    def _cookie_token(self):
        raw = self.headers.get("Cookie")
        if not raw:
            return None
        try:
            jar = http.cookies.SimpleCookie()
            jar.load(raw)
            morsel = jar.get(COOKIE_NAME)
            return morsel.value if morsel else None
        except Exception:
            return None

    def _current_user(self):
        if self.auth_db is None:
            return None
        return self.auth_db.verify_session(self._cookie_token())

    def _normalize_room_segs(self, segs):
        """把 /api/rooms/<site>/<container>/<action> 两段式合并成 room_id。

        首段是已知节点名（且第二段不是 deck）时合并为 site/container；
        单段式（含 URL 编码的 VPS1%2Fwarno-server1）与旧裸名都不受影响。
        """
        if len(segs) >= 3 and segs[1] != "deck":
            try:
                sites = set(self.store.sites.keys())
            except Exception:
                sites = set()
            if segs[0] in sites:
                return ["%s/%s" % (segs[0], segs[1])] + segs[2:]
        return segs

    def _filter_events_for_user(self, events, user):
        """按用户权限过滤事件：rcon_log 只给对该房间有 rcon 权限的账号。"""
        out = []
        for e in (events or []):
            if e.get("kind") == "rcon_log":
                if self.auth_db is not None:
                    if not self.auth_db.can(user, "rcon", room=e.get("room")):
                        continue
            out.append(e)
        return out

    def _poke_room(self, room):
        """BUG-038：写操作成功后立刻唤醒该房间所属站点的轮询线程，让结果秒上屏。"""
        fn = getattr(self, "poke_hook", None)
        if fn is None:
            return
        try:
            fn(room)
        except Exception:
            pass

    def _record_bytes(self, n, category="api", user=None):
        if self.traffic is not None:
            uname = user["username"] if isinstance(user, dict) else "anonymous"
            self.traffic.record(n, category=category, username=uname)

    def _send(self, status, body, content_type, extra=None, category="api", user=None):
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        if not (extra and "Cache-Control" in extra):
            self.send_header("Cache-Control", "no-store")
        self.send_header("X-Content-Type-Options", "nosniff")
        for k, v in (extra or {}).items():
            self.send_header(k, v)
        self.end_headers()
        self.wfile.write(body)
        self._record_bytes(len(body), category=category, user=user)

    def _json(self, obj, status=200, extra=None, user=None):
        raw = json.dumps(obj, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
        self._send(status, raw, "application/json; charset=utf-8", extra=extra, category="api", user=user)

    def _read_json(self, max_bytes=MAX_BODY_BYTES):
        try:
            length = int(self.headers.get("Content-Length") or 0)
        except ValueError:
            return None, ("Content-Length 非法", 400)
        if length < 0 or length > max_bytes:
            return None, ("请求体过大（上限 %d 字节）" % max_bytes, 413)
        if length == 0:
            return {}, None
        raw = self.rfile.read(length)
        try:
            data = json.loads(raw.decode("utf-8"))
        except Exception as e:
            return None, ("请求体不是合法 JSON: %s" % e, 400)
        if not isinstance(data, dict):
            return None, ("请求体必须是 JSON 对象", 400)
        return data, None

    def _require_auth(self, perm=None, room=None):
        """校验登录与权限。返回 (user, error_sent: bool)。"""
        if self.auth_db is None:
            # 未启用 auth_db 的纯本机模式只允许读，写接口拒绝
            if perm and perm != "view":
                self._json({"ok": False, "error": "当前为本机只读模式，未启用认证与写接口"}, 403)
                return None, True
            return None, False
        user = self._current_user()
        if user is None:
            self._json({"ok": False, "error": "请先登录"}, 401)
            return None, True
        if perm and not self.auth_db.can(user, perm, room=room):
            self._json({"ok": False, "error": "权限不足或无该房间访问权限"}, 403, user=user)
            return None, True
        return user, False

    def _set_cookie_header(self, token, clear=False):
        parts = ["%s=%s" % (COOKIE_NAME, "" if clear else token),
                 "Path=/", "HttpOnly", "SameSite=Lax"]
        if self.cookie_secure:
            parts.append("Secure")
        if clear:
            parts.append("Max-Age=0")
        else:
            ttl = self.auth_db.session_ttl_s if self.auth_db else 86400
            parts.append("Max-Age=%d" % ttl)
        return "; ".join(parts)

    def do_GET(self):
        try:
            self._route_get()
        except (BrokenPipeError, ConnectionResetError, ConnectionAbortedError, OSError):
            self.close_connection = True

    def do_POST(self):
        try:
            self._route_post()
        except (BrokenPipeError, ConnectionResetError, ConnectionAbortedError, OSError):
            self.close_connection = True

    def do_PATCH(self):
        try:
            self._route_patch()
        except (BrokenPipeError, ConnectionResetError, ConnectionAbortedError, OSError):
            self.close_connection = True

    def do_DELETE(self):
        try:
            self._route_delete()
        except (BrokenPipeError, ConnectionResetError, ConnectionAbortedError, OSError):
            self.close_connection = True

    # ---------------- GET 路由 ----------------
    def _route_get(self):
        parts = urlsplit(self.path)
        path = parts.path
        query = parse_qs(parts.query)

        if path == "/api/health":
            # 最小健康探针：不泄露内部细节
            return self._json({"ok": True, "version": VERSION})

        if path == "/api/auth/me":
            if self.auth_db is None:
                return self._json({"ok": True, "auth_enabled": False, "user": None})
            user = self._current_user()
            return self._json({
                "ok": True,
                "auth_enabled": True,
                "user": user,
                "role_labels": _auth.ROLE_LABELS,
                "permission_labels": _auth.PERMISSION_LABELS,
                "role_defaults": _auth.ROLE_DEFAULT_PERMS,
            }, user=user)

        if path == "/api/hello":
            user, err = self._require_auth("view")
            if err:
                return
            rooms_scope = user["allowed_rooms"] if user else None
            snap = self.store.snapshot(allowed_rooms=rooms_scope)
            return self._json({
                "ok": True, "protocol": PROTOCOL, "version": VERSION,
                "seq": snap["seq"], "snapshot": snap, "maps": self.maps,
                "room_passwords": self.store.get_room_passwords(allowed_rooms=rooms_scope),
                "image_base_url": getattr(self, "image_base_url", "") or "",
                "user": user,
            }, user=user)

        if path == "/api/poll":
            user, err = self._require_auth("view")
            if err:
                return
            rooms_scope = user["allowed_rooms"] if user else None
            since = _int((query.get("since") or ["0"])[0])
            events, complete, locked_seq = self.store.events_after_with_seq(since, allowed_rooms=rooms_scope)
            events = self._filter_events_for_user(events, user)
            if complete:
                return self._json({"ok": True, "events": events, "last_seq": locked_seq}, user=user)
            snap = self.store.snapshot(allowed_rooms=rooms_scope)
            resp = {"ok": True, "snapshot": snap, "last_seq": snap["seq"]}
            if user is not None:
                resp["room_passwords"] = self.store.get_room_passwords(
                    allowed_rooms=rooms_scope
                )
            return self._json(resp, user=user)

        if path == "/api/events":
            user, err = self._require_auth("view")
            if err:
                return
            # BUG-034 修复 #3：Last-Event-ID 请求头严格优先于 ?since= 参数
            header = (self.headers.get("Last-Event-ID") or "").strip()
            if header:
                since = _int(header, 0)
            else:
                since = _int((query.get("since") or ["0"])[0], 0)
            rooms_scope = user["allowed_rooms"] if user else None
            return self._sse(since, allowed_rooms=rooms_scope, user=user)

        # ---- 超级管理员查询接口 ----
        if path == "/api/admin/users":
            user, err = self._require_auth("superadmin")
            if err:
                return
            return self._json({"ok": True, "users": self.auth_db.list_users()}, user=user)

        if path == "/api/admin/audit":
            user, err = self._require_auth("superadmin")
            if err:
                return
            rows = self.auth_db.query_audit(
                username=(query.get("username") or [None])[0],
                action=(query.get("action") or [None])[0],
                room=(query.get("room") or [None])[0],
                limit=_int((query.get("limit") or ["100"])[0], 100),
                offset=_int((query.get("offset") or ["0"])[0], 0),
            )
            return self._json({"ok": True, "items": rows}, user=user)

        if path == "/api/admin/rcon-history":
            user, err = self._require_auth("superadmin")
            if err:
                return
            rows = self.auth_db.query_rcon_history(
                username=(query.get("username") or [None])[0],
                room=(query.get("room") or [None])[0],
                source=(query.get("source") or [None])[0],
                limit=_int((query.get("limit") or ["100"])[0], 100),
                offset=_int((query.get("offset") or ["0"])[0], 0),
            )
            return self._json({"ok": True, "items": rows}, user=user)

        if path == "/api/admin/traffic":
            user, err = self._require_auth("superadmin")
            if err:
                return
            snap = self.traffic.snapshot() if self.traffic else {}
            return self._json({"ok": True, "traffic": snap}, user=user)

        if path == "/api/admin/snapshots":
            user, err = self._require_auth("superadmin")
            if err:
                return
            items = self.auth_db.list_snapshots(
                scope=(query.get("scope") or [None])[0],
                room=(query.get("room") or [None])[0],
                limit=_int((query.get("limit") or ["50"])[0], 50),
            )
            return self._json({"ok": True, "items": items}, user=user)

        if path == "/api/admin/data-manifest":
            user, err = self._require_auth("superadmin")
            if err:
                return
            root = self.data_root or _ROOT
            mpath = os.path.join(root, "meta", "data_manifest.json")
            manifest = {}
            if os.path.isfile(mpath):
                try:
                    with open(mpath, "r", encoding="utf-8") as f:
                        manifest = json.load(f)
                except Exception:
                    manifest = {}
            return self._json({
                "ok": True,
                "data_version": self.store.data_version,
                "manifest": manifest,
            }, user=user)

        # ---- 卡组元数据读接口（供卡组查看器、卡组保安搜索与实时编辑器） ----
        if path == "/api/meta/maps":
            user, err = self._require_auth("view")
            if err:
                return
            return self._json({"ok": True, "maps": self.maps_list}, user=user)

        if path == "/api/meta/units":
            user, err = self._require_auth("view")
            if err:
                return
            eng = self.deck_engine
            units = eng.list_all_units() if eng else []
            return self._json({"ok": True, "units": units}, user=user)

        if path == "/api/deck/divisions":
            user, err = self._require_auth("view")
            if err:
                return
            eng = self.deck_engine
            return self._json({"ok": True, "divisions": eng.list_playable_divisions() if eng else []}, user=user)

        if path.startswith("/api/deck/divisions/"):
            did_s = unquote(path[len("/api/deck/divisions/"):]).strip("/")
            user, err = self._require_auth("view")
            if err:
                return
            if not did_s.isdigit():
                return self._json({"ok": False, "error": "师 ID 必须是数字"}, 400, user=user)
            cat = self.deck_engine.get_division_catalog(int(did_s)) if self.deck_engine else None
            if cat is None:
                return self._json({"ok": False, "error": "未找到该师数据"}, 404, user=user)
            return self._json({"ok": True, "division": cat}, user=user)

        # ---- 房间级读接口 ----
        if path.startswith("/api/rooms/"):
            segs = [unquote(s) for s in path[len("/api/rooms/"):].split("/") if s]
            segs = self._normalize_room_segs(segs)
            if len(segs) == 2 and segs[1] == "rcon-history":
                room = segs[0]
                user, err = self._require_auth("rcon", room=room)
                if err:
                    return
                limit = max(1, min(_int((query.get("limit") or ["80"])[0], 80), 200))
                if self.auth_db is not None:
                    items = self.auth_db.query_rcon_history(room=room, limit=limit)
                else:
                    items = self.store.get_recent_rcon(room, limit=limit)
                return self._json({"ok": True, "room": room, "items": items}, user=user)

            if len(segs) == 2 and segs[1] == "bans":
                room = segs[0]
                user, err = self._require_auth("ban", room=room)
                if err:
                    return
                if self.ops is None:
                    return self._json({"ok": False, "error": "操作后端未挂载"}, 503, user=user)
                try:
                    res = self.ops.get_bans(room)
                except KeyError as e:
                    return self._json({"ok": False, "error": str(e)}, 404, user=user)
                except (OSError, RuntimeError, TimeoutError):
                    return self._json({"ok": False, "error": "采集器暂时离线或响应超时，请稍后重试"}, 502, user=user)
                bans_map = res.get("bans") if isinstance(res, dict) else None
                if isinstance(res, dict) and isinstance(bans_map, dict):
                    pids = [str(k) for k in bans_map.keys()]
                    records = self.auth_db.get_ban_records(pids) if self.auth_db else {}
                    profs = self.auth_db.get_player_profiles(pids) if self.auth_db else {}
                    details = {}
                    for pid, end_ts in bans_map.items():
                        spid = str(pid)
                        rec = records.get(spid) or {}
                        prof = profs.get(spid) or {}
                        orig = rec.get("original_name") or prof.get("original_name") or self.store.original_names.get(spid, "")
                        last = rec.get("last_name") or prof.get("last_name") or orig
                        steam = rec.get("steam_id") or prof.get("steam_id") or self.store.steam_ids.get(spid, "")
                        details[spid] = {
                            "expires_at": str(end_ts),
                            "original_name": orig,
                            "last_name": last,
                            "steam_id": steam,
                            "reason": rec.get("reason") or "",
                            "banned_by": rec.get("banned_by") or "",
                            "banned_at": rec.get("banned_at") or 0,
                            "scope": rec.get("scope") or "room",
                        }
                    res = dict(res, details=details)
                return self._json(res, user=user)

            if len(segs) == 2 and segs[1] == "guard":
                room = segs[0]
                user, err = self._require_auth("view", room=room)
                if err:
                    return
                if self.ops is None:
                    return self._json({"ok": False, "error": "操作后端未挂载"}, 503, user=user)
                try:
                    return self._json(self.ops.get_guard(room), user=user)
                except KeyError as e:
                    return self._json({"ok": False, "error": str(e)}, 404, user=user)
                except (OSError, RuntimeError, TimeoutError):
                    return self._json({"ok": False, "error": "采集器暂时离线或响应超时，请稍后重试"}, 502, user=user)

            if len(segs) == 2 and segs[1] == "rotation":
                # BUG-042：打开页面/保存冲突时直接向采集器要真实 maps.ini。
                # 只读接口用 view 权限（与地图页签可见性一致），保存才要 room_ops。
                room = segs[0]
                user, err = self._require_auth("view", room=room)
                if err:
                    return
                if self.ops is None:
                    return self._json({"ok": False, "error": "操作后端未挂载"}, 503, user=user)
                try:
                    res = self.ops.get_rotation(room)
                except KeyError as e:
                    return self._json({"ok": False, "error": str(e)}, 404, user=user)
                except (OSError, RuntimeError, TimeoutError):
                    return self._json({"ok": False, "error": "采集器暂时离线或响应超时，请稍后重试"}, 502, user=user)
                return self._json(res, user=user)

            if len(segs) == 2 and segs[1] == "variables":
                # 只读永久参数：config_edit 或 room_ops 均可查看（且满足房间白名单）
                room = segs[0]
                user, err = self._require_auth()
                if err:
                    return
                can_edit = True
                if self.auth_db is not None:
                    can_edit = bool(self.auth_db.can(user, "config_edit", room=room))
                    can_view = can_edit or bool(self.auth_db.can(user, "room_ops", room=room))
                    if not can_view:
                        return self._json({"ok": False, "error": "权限不足或无该房间访问权限"}, 403, user=user)
                if self.ops is None:
                    return self._json({"ok": False, "error": "操作后端未挂载"}, 503, user=user)
                try:
                    res = self.ops.get_variables(room)
                except KeyError as e:
                    return self._json({"ok": False, "error": str(e)}, 404, user=user)
                except (OSError, RuntimeError, TimeoutError):
                    return self._json({"ok": False, "error": "采集器暂时离线或响应超时，请稍后重试"}, 502, user=user)
                if not isinstance(res, dict):
                    res = {"ok": False, "error": "操作后端返回异常"}
                else:
                    res = dict(res)
                res["can_edit"] = can_edit
                res["known_vars"] = list(_ops_bridge.KNOWN_SERVER_VARS)
                if not can_edit:
                    new_entries = []
                    for e in (res.get("entries") or []):
                        if isinstance(e, dict):
                            e = dict(e)
                            if str(e.get("key") or "").lower() == "password":
                                e["value"] = ""
                        new_entries.append(e)
                    res["entries"] = new_entries
                    res["masked"] = True
                return self._json(res, 200 if res.get("ok") else 400, user=user)

            if len(segs) == 3 and segs[1] == "deck":
                room, pid = segs[0], segs[2]
                user, err = self._require_auth("view", room=room)
                if err:
                    return
                if self.ops is None:
                    return self._json({"ok": False, "error": "操作后端未挂载"}, 503, user=user)
                try:
                    res = self.ops.get_player_deck(room, pid)
                except KeyError as e:
                    return self._json({"ok": False, "error": str(e)}, 404, user=user)
                except (OSError, RuntimeError, TimeoutError):
                    return self._json({"ok": False, "error": "采集器暂时离线或响应超时，请稍后重试"}, 502, user=user)
                return self._json(res, 200 if res.get("ok") else 404, user=user)

        if path.startswith("/api/"):
            return self._json({"ok": False, "error": "未知接口"}, 404)
        if path.startswith("/images/") and self.images_dir:
            return self._serve_file_from(self.images_dir, path[len("/images/"):], force_img=True)
        self._static(path)

    # ---------------- POST 路由 ----------------
    def _route_post(self):
        parts = urlsplit(self.path)
        path = parts.path

        if path == "/api/auth/login":
            if self.auth_db is None:
                return self._json({"ok": False, "error": "未启用认证模块"}, 400)
            body, err = self._read_json()
            if err:
                return self._json({"ok": False, "error": err[0]}, err[1])
            res = self.auth_db.authenticate(
                body.get("username"), body.get("password"),
                ip=self._client_ip(),
                user_agent=self.headers.get("User-Agent") or "",
            )
            if not res.get("ok"):
                extra = {"Retry-After": str(res["retry_after"])} if res.get("retry_after") else None
                return self._json({"ok": False, "error": res.get("error", "登录失败")},
                                  res.get("status", 401), extra=extra)
            return self._json(
                {"ok": True, "user": res["user"]}, 200,
                extra={"Set-Cookie": self._set_cookie_header(res["token"])},
                user=res["user"],
            )

        if path == "/api/auth/logout":
            tok = self._cookie_token()
            if self.auth_db and tok:
                self.auth_db.revoke_session(tok)
            return self._json({"ok": True}, 200,
                              extra={"Set-Cookie": self._set_cookie_header("", clear=True)})

        if path == "/api/auth/change-password":
            if self.auth_db is None:
                return self._json({"ok": False, "error": "未启用认证模块"}, 400)
            user, err = self._require_auth()
            if err:
                return
            ip = self._client_ip()
            cp_lim = getattr(self.auth_db, "cp_limiter", self.auth_db.limiter)
            allowed, retry = cp_lim.check(ip, user["username"])
            if not allowed:
                return self._json(
                    {"ok": False, "error": "密码校验失败次数过多，请 %d 秒后再试" % retry},
                    429,
                    extra={"Retry-After": str(retry)},
                    user=user,
                )
            body, jerr = self._read_json()
            if jerr:
                return self._json({"ok": False, "error": jerr[0]}, jerr[1], user=user)
            try:
                revoked = self.auth_db.change_own_password(
                    user["username"],
                    body.get("old_password"),
                    body.get("new_password"),
                    keep_token=self._cookie_token(),
                )
            except PermissionError as e:
                cp_lim.record_failure(ip, user["username"])
                self.auth_db.log_audit(
                    user["username"], user["role"], ip,
                    "change_password", target=user["username"],
                    ok=False, result=str(e),
                )
                return self._json({"ok": False, "error": str(e)}, 400, user=user)
            except ValueError as e:
                self.auth_db.log_audit(
                    user["username"], user["role"], ip,
                    "change_password", target=user["username"],
                    ok=False, result=str(e),
                )
                return self._json({"ok": False, "error": str(e)}, 400, user=user)
            cp_lim.record_success(ip, user["username"])
            self.auth_db.log_audit(
                user["username"], user["role"], ip,
                "change_password", target=user["username"],
                detail={"revoked_other_sessions": revoked},
                ok=True, result="自助改密成功",
            )
            return self._json({"ok": True, "revoked_other_sessions": revoked}, 200, user=user)

        # ---- 超级管理员创建账号 ----
        if path == "/api/admin/users":
            user, err = self._require_auth("superadmin")
            if err:
                return
            body, jerr = self._read_json()
            if jerr:
                return self._json({"ok": False, "error": jerr[0]}, jerr[1], user=user)
            pre_snap = self.auth_db.export_users_snapshot()
            try:
                created = self.auth_db.create_user(
                    username=body.get("username"),
                    password=body.get("password"),
                    role=body.get("role") or "viewer",
                    display_name=body.get("display_name") or "",
                    permissions=body.get("permissions"),
                    allowed_rooms=body.get("allowed_rooms"),
                    created_by=user["username"],
                    enabled=body.get("enabled", True),
                )
            except ValueError as e:
                return self._json({"ok": False, "error": str(e)}, 400, user=user)
            try:
                self.auth_db.save_snapshot(
                    "users", pre_snap,
                    label="新建账号 %s 前自动快照" % created["username"],
                    created_by=user["username"], auto=True,
                )
            except Exception:
                pass
            self.auth_db.log_audit(
                user["username"], user["role"], self._client_ip(),
                "user_create", target=created["username"],
                detail={"role": created["role"], "permissions": created["permissions"],
                        "allowed_rooms": created["allowed_rooms"]},
            )
            return self._json({"ok": True, "user": created}, 201, user=user)

        if path == "/api/admin/snapshots":
            user, err = self._require_auth("superadmin")
            if err:
                return
            body, jerr = self._read_json()
            if jerr:
                return self._json({"ok": False, "error": jerr[0]}, jerr[1], user=user)
            scope = str(body.get("scope") or "").strip().lower()
            room = str(body.get("room") or "").strip()
            label = str(body.get("label") or "").strip() or "手动快照"
            try:
                if scope == "users":
                    payload = self.auth_db.export_users_snapshot()
                elif scope == "guard":
                    if not room:
                        return self._json({"ok": False, "error": "guard 快照必须指定房间"}, 400, user=user)
                    if self.ops is None:
                        return self._json({"ok": False, "error": "操作后端未挂载"}, 503, user=user)
                    g = self.ops.get_guard(room)
                    payload = {"enabled": bool(g.get("enabled")), "banned": list(g.get("banned") or [])}
                elif scope == "rotation":
                    if not room:
                        return self._json({"ok": False, "error": "rotation 快照必须指定房间"}, 400, user=user)
                    if self.ops is None:
                        return self._json({"ok": False, "error": "操作后端未挂载"}, 503, user=user)
                    rot = self.ops.get_rotation(room)
                    payload = {"maps": list(rot.get("maps") or [])}
                elif scope == "variables":
                    if not room:
                        return self._json({"ok": False, "error": "variables 快照必须指定房间"}, 400, user=user)
                    if self.ops is None:
                        return self._json({"ok": False, "error": "操作后端未挂载"}, 503, user=user)
                    cur_v = self.ops.get_variables(room)
                    if not isinstance(cur_v, dict) or not cur_v.get("ok"):
                        return self._json({"ok": False, "error": "读取 variables.ini 失败，无法创建快照"}, 400, user=user)
                    payload = {"entries": [
                        {"key": e.get("key"), "value": e.get("value")}
                        for e in (cur_v.get("entries") or []) if isinstance(e, dict)
                    ]}
                else:
                    return self._json({"ok": False, "error": "仅支持 guard / rotation / users / variables 四类快照"}, 400, user=user)
                snap = self.auth_db.save_snapshot(
                    scope, payload, room=room, label=label,
                    created_by=user["username"], auto=False,
                )
            except KeyError as e:
                return self._json({"ok": False, "error": str(e)}, 404, user=user)
            except (OSError, RuntimeError, TimeoutError):
                return self._json({"ok": False, "error": "采集器暂时离线，无法抓取房间配置快照"}, 502, user=user)
            except ValueError as e:
                return self._json({"ok": False, "error": str(e)}, 400, user=user)
            self.auth_db.log_audit(
                user["username"], user["role"], self._client_ip(),
                "snapshot_create", room=room, target=str(snap["id"]),
                detail={"scope": scope, "label": label, "summary": snap["summary"]},
            )
            return self._json({"ok": True, "snapshot": snap}, 201, user=user)

        if path.startswith("/api/admin/snapshots/") and path.endswith("/rollback"):
            user, err = self._require_auth("superadmin")
            if err:
                return
            sid_s = path[len("/api/admin/snapshots/"):-len("/rollback")].strip("/")
            if not sid_s.isdigit():
                return self._json({"ok": False, "error": "无效的快照 ID"}, 400, user=user)
            snap = self.auth_db.get_snapshot(int(sid_s))
            if snap is None:
                return self._json({"ok": False, "error": "快照不存在"}, 404, user=user)
            scope = snap["scope"]
            room = snap["room"]
            payload = snap.get("payload") or {}
            ip = self._client_ip()
            try:
                if scope == "users":
                    self.auth_db.save_snapshot(
                        "users", self.auth_db.export_users_snapshot(),
                        label="回滚 #%d 前自动备份" % snap["id"],
                        created_by=user["username"], auto=True,
                    )
                    res_detail = self.auth_db.apply_users_snapshot(
                        payload.get("users"), actor_username=user["username"],
                    )
                elif scope == "guard":
                    if self.ops is None:
                        return self._json({"ok": False, "error": "操作后端未挂载"}, 503, user=user)
                    cur_g = self.ops.get_guard(room)
                    self.auth_db.save_snapshot(
                        "guard",
                        {"enabled": bool(cur_g.get("enabled")), "banned": list(cur_g.get("banned") or [])},
                        room=room, label="回滚 #%d 前自动备份" % snap["id"],
                        created_by=user["username"], auto=True,
                    )
                    def _rb_rcon_log(rm, cmd, rep, ok):
                        if self.auth_db:
                            self.auth_db.log_rcon(user["username"], user["role"], ip, rm, cmd,
                                                  reply=rep, source="guard", ok=ok)
                        self.store.record_rcon(rm, user["username"], "guard", cmd, reply=rep, ok=ok)
                    res_detail = self.ops.update_guard_and_rescan(
                        room, bool(payload.get("enabled")), list(payload.get("banned") or []),
                        rcon_logger=_rb_rcon_log,
                    )
                    if not res_detail.get("ok"):
                        return self._json({"ok": False, "error": res_detail.get("error") or "回滚保安失败"}, 400, user=user)
                    if self.store.rich_events:
                        self.store.emit_custom("guard_update", room=room,
                                               enabled=res_detail["enabled"], banned=res_detail["banned"])
                elif scope == "rotation":
                    if self.ops is None:
                        return self._json({"ok": False, "error": "操作后端未挂载"}, 503, user=user)
                    maps_target = list(payload.get("maps") or [])
                    if not maps_target:
                        return self._json({"ok": False, "error": "该轮换池快照为空，无法直接写入空池"}, 400, user=user)
                    try:
                        cur_rot = self.ops.get_rotation(room)
                        if cur_rot.get("maps"):
                            self.auth_db.save_snapshot(
                                "rotation", {"maps": list(cur_rot.get("maps") or [])},
                                room=room, label="回滚 #%d 前自动备份" % snap["id"],
                                created_by=user["username"], auto=True,
                            )
                    except Exception:
                        pass
                    # 回滚是用户显式选择的历史版本，允许缩小轮换池
                    res_detail = self.ops.set_rotation(room, maps_target, confirm_drop=True)
                    if not res_detail.get("ok"):
                        return self._json({"ok": False, "error": res_detail.get("error") or "回滚轮换池失败"}, 400, user=user)
                elif scope == "variables":
                    if self.ops is None:
                        return self._json({"ok": False, "error": "操作后端未挂载"}, 503, user=user)
                    entries_target = list(payload.get("entries") or [])
                    if not entries_target:
                        return self._json({"ok": False, "error": "该永久配置快照为空，无法回滚"}, 400, user=user)
                    # 回滚前自动备份当前 variables.ini 到快照
                    try:
                        cur_v = self.ops.get_variables(room)
                        if isinstance(cur_v, dict) and cur_v.get("ok") and (
                                cur_v.get("exists", True) or cur_v.get("entries")):
                            self.auth_db.save_snapshot(
                                "variables",
                                {"entries": list(cur_v.get("entries") or [])},
                                room=room, label="回滚 #%d 前自动备份" % snap["id"],
                                created_by=user["username"], auto=True,
                            )
                    except Exception:
                        pass
                    res_detail = self.ops.set_variables(room, entries_target)
                    if not res_detail.get("ok"):
                        code = 409 if res_detail.get("code") == "conflict" else 400
                        return self._json({"ok": False, "error": res_detail.get("error") or "回滚永久配置失败"}, code, user=user)
                else:
                    return self._json({"ok": False, "error": "不支持回滚的快照类型"}, 400, user=user)
            except KeyError as e:
                return self._json({"ok": False, "error": str(e)}, 404, user=user)
            except ValueError as e:
                return self._json({"ok": False, "error": str(e)}, 400, user=user)
            except (OSError, RuntimeError, TimeoutError):
                return self._json({"ok": False, "error": "采集器暂时离线，回滚失败"}, 502, user=user)
            self.auth_db.log_audit(
                user["username"], user["role"], ip,
                "snapshot_rollback", room=room, target=str(snap["id"]),
                detail={"scope": scope, "label": snap["label"], "summary": snap["summary"]},
            )
            return self._json({"ok": True, "rolled_back": snap["id"], "scope": scope, "room": room, "result": res_detail}, user=user)

        if path == "/api/admin/data-sync":
            return self._handle_data_sync()

        # ---- 卡组解析与规则校验编码接口 ----
        if path == "/api/deck/decode":
            user, err = self._require_auth("view")
            if err:
                return
            body, jerr = self._read_json()
            if jerr:
                return self._json({"ok": False, "error": jerr[0]}, jerr[1], user=user)
            if self.deck_engine is None:
                return self._json({"ok": False, "error": "卡组引擎未加载"}, 503, user=user)
            res = self.deck_engine.decode_deck(body.get("code") or "", body.get("banned_ids"))
            return self._json(res, 200 if res.get("ok") else 400, user=user)

        if path == "/api/deck/validate":
            user, err = self._require_auth("deck_edit")
            if err:
                return
            body, jerr = self._read_json()
            if jerr:
                return self._json({"ok": False, "error": jerr[0]}, jerr[1], user=user)
            if self.deck_engine is None:
                return self._json({"ok": False, "error": "卡组引擎未加载"}, 503, user=user)
            res = self.deck_engine.validate_and_encode(
                body.get("division"), body.get("cards"),
                version=body.get("version", 3), modded=body.get("modded", 0),
                tail=body.get("tail", "000010"),
            )
            return self._json(res, 200 if res.get("ok") else 400, user=user)

        # ---- 房间操作接口 ----
        if path.startswith("/api/rooms/"):
            segs = [unquote(s) for s in path[len("/api/rooms/"):].split("/") if s]
            segs = self._normalize_room_segs(segs)
            if len(segs) == 2:
                return self._handle_room_post(segs[0], segs[1])

        return self._json({"ok": False, "error": "未知接口"}, 404)

    def _handle_room_post(self, room, action):
        perm_map = {
            "kick": "moderate",
            "switch-side": "moderate",
            "rename": "moderate",
            "ban": "ban",
            "unban": "ban",
            "ban-sync": "ban",
            "map": "room_ops",
            "rotation": "room_ops",
            "variables": "config_edit",
            "setting": "room_ops",
            "restart": "room_ops",
            "guard": "guard",
            "deck-push": "deck_edit",
            "rcon": "rcon",
        }
        need_perm = perm_map.get(action)
        if not need_perm:
            return self._json({"ok": False, "error": "未知房间操作"}, 404)

        user, err = self._require_auth(need_perm, room=room)
        if err:
            return
        if self.ops is None:
            return self._json({"ok": False, "error": "操作后端未挂载"}, 503, user=user)
        body, jerr = self._read_json()
        if jerr:
            return self._json({"ok": False, "error": jerr[0]}, jerr[1], user=user)

        ip = self._client_ip()
        uname = user["username"] if user else "local"
        urole = user["role"] if user else ""

        def _audit(act, target="", detail=None, ok=True, result=""):
            if self.auth_db:
                self.auth_db.log_audit(uname, urole, ip, act, room=room,
                                       target=target, detail=detail, ok=ok, result=result)

        def _rcon_log(rm, cmd, rep, ok, source="action"):
            if self.auth_db:
                self.auth_db.log_rcon(uname, urole, ip, rm, cmd, reply=rep,
                                      source=source, ok=ok)
            self.store.record_rcon(rm, uname, source, cmd, reply=rep, ok=ok)

        try:
            if action == "kick":
                pid = str(body.get("player_id") or "")
                res = self.ops.kick(room, pid)
                _rcon_log(room, res["command"], res["reply"], res["ok"])
                _audit("kick", target=pid, detail=res, ok=res["ok"], result=res["reply"])
                self._poke_room(room)
                return self._json(res, 200 if res["ok"] else 502, user=user)

            if action == "switch-side":
                pid = str(body.get("player_id") or "")
                res = self.ops.switch_side(room, pid, body.get("alliance"))
                _rcon_log(room, res["command"], res["reply"], res["ok"])
                _audit("switch_side", target=pid, detail=res, ok=res["ok"], result=res["reply"])
                self._poke_room(room)
                return self._json(res, 200 if res["ok"] else 502, user=user)

            if action == "rename":
                pid = str(body.get("player_id") or "")
                res = self.ops.rename(room, pid, body.get("name"))
                _rcon_log(room, res["command"], res["reply"], res["ok"])
                _audit("rename", target=pid, detail=res, ok=res["ok"], result=res["reply"])
                self._poke_room(room)
                return self._json(res, 200 if res["ok"] else 502, user=user)

            if action == "ban":
                raw_ids = body.get("player_ids")
                if raw_ids is not None and not isinstance(raw_ids, list):
                    return self._json({"ok": False, "error": "player_ids 必须是数组"}, 400, user=user)
                if isinstance(raw_ids, list) and raw_ids:
                    pids = [str(x).strip() for x in raw_ids if str(x).strip()]
                else:
                    pid = str(body.get("player_id") or "").strip()
                    pids = [pid] if pid else []
                hours = body.get("hours")
                raw_rooms = body.get("rooms")
                if raw_rooms is None:
                    persist_rooms = [room]
                elif isinstance(raw_rooms, list) and raw_rooms and all(isinstance(x, str) and x.strip() for x in raw_rooms):
                    persist_rooms = [x.strip() for x in raw_rooms]
                else:
                    return self._json({"ok": False, "error": "rooms 必须是非空字符串数组"}, 400, user=user)
                merge_all = bool(body.get("merge_all", False))
                reason = str(body.get("reason") or "").strip()[:200]
                scope = "global" if (merge_all or len(persist_rooms) > 1 or body.get("scope") == "global") else "room"
                if self.auth_db:
                    for rm in persist_rooms:
                        if not self.auth_db.can(user, "ban", room=rm):
                            return self._json({"ok": False, "error": "无权封禁房间: %s" % rm}, 403, user=user)
                # 封禁执行前先抓在线玩家快照，避免 RCON ban 踢出后再查丢失原名/SteamID
                snaps = {}
                if self.auth_db:
                    try:
                        for p_raw in self.ops.list_online_players_raw(room):
                            spid = str(p_raw.get("id") or "")
                            if spid in pids:
                                snaps[spid] = p_raw
                    except Exception:
                        pass
                res = self.ops.ban(room, pids, hours, persist_rooms=persist_rooms, merge_all=merge_all)
                for rr in (res.get("rcon_results") or []):
                    _rcon_log(rr["room"], rr["command"], rr["reply"], rr["ok"])
                if self.auth_db and (res.get("ok") or (res.get("persist") or {}).get("ok")):
                    end_ts = (res.get("persist") or {}).get("end_timestamp") or 0
                    self.auth_db.record_ban(
                        pids, reason=reason, banned_by=uname,
                        expires_at=end_ts, rooms=persist_rooms, scope=scope, snapshots=snaps,
                    )
                _audit("ban", target=",".join(pids),
                       detail={"hours": hours, "rooms": persist_rooms, "reason": reason,
                               "merge_all": merge_all, "count": len(pids)},
                       ok=res["ok"], result=res["reply"])
                self._poke_room(room)
                return self._json(res, 200 if res["ok"] else 502, user=user)

            if action == "unban":
                raw_ids = body.get("player_ids")
                if raw_ids is not None and not isinstance(raw_ids, list):
                    return self._json({"ok": False, "error": "player_ids 必须是数组"}, 400, user=user)
                if isinstance(raw_ids, list) and raw_ids:
                    pids = [str(x).strip() for x in raw_ids if str(x).strip()]
                else:
                    pid = str(body.get("player_id") or "").strip()
                    pids = [pid] if pid else []
                raw_rooms = body.get("rooms")
                if raw_rooms is None:
                    persist_rooms = [room]
                elif isinstance(raw_rooms, list) and raw_rooms and all(isinstance(x, str) and x.strip() for x in raw_rooms):
                    persist_rooms = [x.strip() for x in raw_rooms]
                else:
                    return self._json({"ok": False, "error": "rooms 必须是非空字符串数组"}, 400, user=user)
                merge_all = bool(body.get("merge_all", False))
                if self.auth_db:
                    for rm in persist_rooms:
                        if not self.auth_db.can(user, "ban", room=rm):
                            return self._json({"ok": False, "error": "无权解封房间: %s" % rm}, 403, user=user)
                res = self.ops.unban(room, pids, persist_rooms=persist_rooms, merge_all=merge_all)
                for rr in (res.get("rcon_results") or []):
                    _rcon_log(rr["room"], rr["command"], rr["reply"], rr["ok"])
                if self.auth_db and (res.get("ok") or (res.get("persist") or {}).get("ok")):
                    self.auth_db.remove_ban_records(pids, rooms=None if merge_all else persist_rooms)
                _audit("unban", target=",".join(pids),
                       detail={"rooms": persist_rooms, "merge_all": merge_all, "count": len(pids)},
                       ok=res["ok"], result=res["reply"])
                self._poke_room(room)
                return self._json(res, 200 if res["ok"] else 502, user=user)

            if action == "ban-sync":
                target_rooms = body.get("rooms") or [room]
                if not isinstance(target_rooms, list) or not target_rooms or not all(isinstance(x, str) and x.strip() for x in target_rooms):
                    return self._json({"ok": False, "error": "rooms 必须是非空字符串数组"}, 400, user=user)
                target_rooms = [x.strip() for x in target_rooms]
                if self.auth_db:
                    for rm in target_rooms:
                        if not self.auth_db.can(user, "ban", room=rm):
                            return self._json({"ok": False, "error": "无权操作房间封禁: %s" % rm}, 403, user=user)
                raw_add = body.get("add_ids")
                raw_rem = body.get("remove_ids")
                if (raw_add is not None and not isinstance(raw_add, list)) or (raw_rem is not None and not isinstance(raw_rem, list)):
                    return self._json({"ok": False, "error": "add_ids/remove_ids 必须是数组"}, 400, user=user)
                add_ids = [str(x).strip() for x in (raw_add or []) if str(x).strip()]
                remove_ids = [str(x).strip() for x in (raw_rem or []) if str(x).strip()]
                hours = body.get("hours", 24)
                merge_all = bool(body.get("merge_all", True))
                reason = str(body.get("reason") or "").strip()[:200]
                res = self.ops.sync_bans(
                    room, rooms=target_rooms, add_ids=add_ids,
                    hours=hours, remove_ids=remove_ids, merge_all=merge_all,
                )
                for rr in (res.get("rcon_results") or []):
                    _rcon_log(rr["room"], rr["command"], rr["reply"], rr["ok"])
                if self.auth_db and res.get("ok"):
                    if add_ids:
                        end_ts = (res.get("persist") or {}).get("end_timestamp") or 0
                        self.auth_db.record_ban(
                            add_ids, reason=reason, banned_by=uname,
                            expires_at=end_ts, rooms=target_rooms,
                            scope="global" if (merge_all or len(target_rooms) > 1) else "room",
                        )
                    if remove_ids:
                        self.auth_db.remove_ban_records(remove_ids, rooms=None if merge_all else target_rooms)
                _audit("ban_sync", target=",".join(target_rooms),
                       detail={"rooms": target_rooms, "add_ids": add_ids,
                               "remove_ids": remove_ids, "merge_all": merge_all,
                               "persist": res.get("persist")},
                       ok=bool(res.get("ok")))
                self._poke_room(room)
                return self._json(res, 200 if res.get("ok") else 502, user=user)

            if action == "map":
                mcode = body.get("map")
                res = self.ops.change_map(room, mcode)
                _rcon_log(room, res["command"], res["reply"], res["ok"])
                _audit("change_map", target=str(mcode or ""), detail=res,
                       ok=res["ok"], result=res["reply"])
                self._poke_room(room)
                return self._json(res, 200 if res["ok"] else 502, user=user)

            if action == "rotation":
                maps = body.get("maps")
                if not isinstance(maps, list) or not maps:
                    return self._json({"ok": False, "error": "地图轮换池必须是非空数组"}, 400, user=user)
                # BUG-042：expect = 前端打开页面时看到的那份轮换池。
                # 采集器写入前会和服务器 maps.ini 比对，不一致就 409，
                # 防止把别人刚改好的配置用旧页面覆盖掉。
                expect = body.get("expect")
                if expect is not None:
                    if not isinstance(expect, list) or not all(isinstance(x, str) for x in expect):
                        return self._json({"ok": False, "error": "expect 必须是地图代号数组"}, 400, user=user)
                confirm_drop = bool(body.get("confirm_drop"))
                prev_maps = []
                if self.auth_db:
                    try:
                        prev_maps = list((self.ops.get_rotation(room) or {}).get("maps") or [])
                    except Exception:
                        prev_maps = []
                try:
                    res = self.ops.set_rotation(room, maps, expect=expect,
                                                confirm_drop=confirm_drop)
                except KeyError as e:
                    return self._json({"ok": False, "error": str(e)}, 404, user=user)
                except ValueError as e:
                    return self._json({"ok": False, "error": str(e)}, 400, user=user)
                except (OSError, RuntimeError, TimeoutError):
                    return self._json({"ok": False, "error": "采集器暂时离线或响应超时，轮换池未修改"}, 502, user=user)
                if not isinstance(res, dict):
                    res = {"ok": False, "error": "操作后端返回异常"}
                if self.auth_db and res.get("ok") and prev_maps:
                    try:
                        self.auth_db.save_snapshot(
                            "rotation", {"maps": prev_maps},
                            room=room, label="修改轮换池前自动快照",
                            created_by=uname, auto=True,
                        )
                    except Exception:
                        pass
                _audit("set_rotation",
                       detail={"count": len(maps), "expect": expect,
                               "confirm_drop": confirm_drop,
                               "dropped": res.get("dropped")},
                       ok=bool(res.get("ok")), result=str(res.get("note") or res.get("error") or ""))
                self._poke_room(room)
                status = 200 if res.get("ok") else (
                    409 if res.get("code") in ("conflict", "would_drop", "read_failed") else 400)
                return self._json(res, status, user=user)

            if action == "variables":
                entries = body.get("entries")
                # 本地先校验一遍，避免非法请求写入前自动快照
                try:
                    clean_entries, _auto_keys, _unknown, _warn = \
                        _ops_bridge.validate_variable_entries(entries)
                except ValueError as e:
                    return self._json({"ok": False, "error": str(e)}, 400, user=user)
                expected_sha = body.get("expected_sha256")
                if expected_sha is not None and not isinstance(expected_sha, str):
                    return self._json({"ok": False, "error": "expected_sha256 必须是字符串"}, 400, user=user)
                also_apply = bool(body.get("also_apply_rcon"))

                # 写盘前先抓取当前 variables.ini（仅在真正写盘成功后再落自动快照，避免 409 冲突刷垃圾快照）
                old_entries = []
                old_exists = False
                try:
                    cur_v = self.ops.get_variables(room)
                    if isinstance(cur_v, dict) and cur_v.get("ok"):
                        old_entries = list(cur_v.get("entries") or [])
                        old_exists = bool(cur_v.get("exists", True)) or bool(old_entries)
                except Exception:
                    old_entries = []
                    old_exists = False

                try:
                    res = self.ops.set_variables(room, entries, expected_sha256=expected_sha)
                except ValueError as e:
                    return self._json({"ok": False, "error": str(e)}, 400, user=user)
                except KeyError as e:
                    return self._json({"ok": False, "error": str(e)}, 404, user=user)
                except (OSError, RuntimeError, TimeoutError):
                    return self._json({"ok": False, "error": "采集器暂时离线或响应超时，永久配置未修改"}, 502, user=user)
                if not isinstance(res, dict):
                    res = {"ok": False, "error": "操作后端返回异常"}
                else:
                    res = dict(res)

                if not res.get("ok"):
                    status = 409 if res.get("code") == "conflict" else 400
                    _audit("variables_save",
                           detail={"entries": _mask_variable_entries_for_audit(entries),
                                   "expected_sha256": expected_sha,
                                   "also_apply_rcon": also_apply},
                           ok=False, result=str(res.get("error") or ""))
                    return self._json(res, status, user=user)

                if self.auth_db and old_exists:
                    try:
                        self.auth_db.save_snapshot(
                            "variables", {"entries": old_entries},
                            room=room, label="修改永久配置前自动快照",
                            created_by=uname, auto=True,
                        )
                    except Exception:
                        pass

                rcon_applied = []
                if also_apply:
                    old_map = {}
                    for e in old_entries:
                        if isinstance(e, dict) and e.get("key"):
                            old_map[str(e["key"])] = _ops_bridge.normalize_variable_value(
                                "" if e.get("value") is None else e.get("value"))
                    for e in clean_entries:
                        k = e["key"]
                        v = e["value"]
                        if k not in SAFE_RCON_VARIABLE_KEYS:
                            continue
                        norm_v = _ops_bridge.normalize_variable_value(v)
                        if k in old_map and old_map[k] == norm_v:
                            continue
                        try:
                            r = self.ops.apply_setting(room, k, norm_v)
                        except (ValueError, TypeError) as ex:
                            r = {"ok": False, "command": "", "reply": str(ex)}
                        except (OSError, RuntimeError, TimeoutError) as ex:
                            r = {"ok": False, "command": "", "reply": str(ex) or "RCON 失败"}
                        _rcon_log(room, r.get("command") or "", r.get("reply") or "",
                                  bool(r.get("ok")), source="variables")
                        rcon_applied.append({
                            "key": k,
                            "ok": bool(r.get("ok")),
                            "reply": str(r.get("reply") or ""),
                        })
                    res["rcon_applied"] = rcon_applied
                    res["rcon_applied_keys"] = [x["key"] for x in rcon_applied]
                    # Password 通过 RCON 成功生效时，联动同步房密缓存、SQLite 与 SSE
                    pw_entry = None
                    for e in clean_entries:
                        if str(e.get("key") or "").lower() == "password":
                            pw_entry = e
                            break
                    if pw_entry is not None:
                        norm_pw = _ops_bridge.normalize_variable_value(pw_entry["value"])
                        applied_entry = None
                        for x in rcon_applied:
                            if str(x.get("key") or "").lower() == "password":
                                applied_entry = x
                                break
                        should_sync = False
                        if applied_entry is not None:
                            should_sync = bool(applied_entry.get("ok"))
                        else:
                            # 与旧值相同被跳过也算已生效
                            should_sync = (
                                old_map.get(pw_entry["key"]) == norm_pw
                            )
                        if should_sync:
                            rid = self.store.canonical_room_key(room)
                            self.store.set_room_password(rid, norm_pw)
                            if self.auth_db:
                                try:
                                    self.auth_db.set_room_kv(rid, "Password", norm_pw)
                                except Exception:
                                    pass
                            if self.store.rich_events:
                                self.store.emit_custom(
                                    "room_password", room=rid, password=norm_pw
                                )
                            res["room_password"] = norm_pw

                _audit("variables_save",
                       detail={
                           "entries": _mask_variable_entries_for_audit(entries),
                           "count": res.get("count"),
                           "expected_sha256": expected_sha,
                           "sha256": res.get("sha256"),
                           "auto_quoted_keys": res.get("auto_quoted_keys") or [],
                           "unknown_keys": res.get("unknown_keys") or [],
                           "warnings": res.get("warnings") or [],
                           "backup": res.get("backup") or "",
                           "also_apply_rcon": also_apply,
                           "rcon_applied": rcon_applied,
                       },
                       ok=True, result=str(res.get("note") or ""))
                self._poke_room(room)
                return self._json(res, 200, user=user)

            if action == "setting":
                key = body.get("key")
                val = body.get("value")
                res = self.ops.apply_setting(room, key, val)
                _rcon_log(room, res["command"], res["reply"], res["ok"])
                is_password = str(key or "").strip().lower() == "password"
                if is_password:
                    audit_val = "<redacted>" if str(val or "").strip() else "<cleared>"
                    audit_cmd = _redact_rcon_password_command(res.get("command") or "")
                else:
                    audit_val = val
                    audit_cmd = res.get("command")
                _audit("room_setting", target=str(key or ""),
                       detail={"key": key, "value": audit_val, "command": audit_cmd},
                       ok=res["ok"], result=res["reply"])
                if res["ok"] and is_password:
                    pw_clean = "" if val is None else str(val).strip()
                    rid = self.store.canonical_room_key(room)
                    self.store.set_room_password(rid, pw_clean)
                    if self.auth_db:
                        self.auth_db.set_room_kv(rid, "Password", pw_clean)
                    res["room_password"] = pw_clean
                    if self.store.rich_events:
                        self.store.emit_custom("room_password", room=rid, password=pw_clean)
                self._poke_room(room)
                return self._json(res, 200 if res["ok"] else 502, user=user)

            if action == "restart":
                res = self.ops.restart_rooms([room])
                _audit("restart", detail=res, ok=bool(res.get("ok")))
                # BUG-037：重启后游戏服按 variables.ini 重新初始化，网页侧的房密缓存必须一起清掉
                if res.get("ok"):
                    rid = self.store.canonical_room_key(room)
                    self.store.set_room_password(rid, "")
                    if rid != room:
                        self.store.set_room_password(room, "")
                    if self.auth_db:
                        for rm_key in {rid, room}:
                            try:
                                self.auth_db.set_room_kv(rm_key, "Password", "")
                            except Exception:
                                pass
                    if self.store.rich_events:
                        self.store.emit_custom("room_password", room=rid, password="")
                self._poke_room(room)
                return self._json(res, 200 if res.get("ok") else 502, user=user)

            if action == "guard":
                prev_guard = None
                if self.auth_db:
                    try:
                        prev_g = self.ops.get_guard(room)
                        prev_guard = {"enabled": bool(prev_g.get("enabled")), "banned": list(prev_g.get("banned") or [])}
                    except Exception:
                        prev_guard = None
                res = self.ops.update_guard_and_rescan(
                    room, body.get("enabled"), body.get("banned"),
                    rcon_logger=lambda rm, cmd, rep, ok: _rcon_log(rm, cmd, rep, ok, source="guard"),
                )
                if self.auth_db and res.get("ok") and prev_guard is not None:
                    try:
                        self.auth_db.save_snapshot(
                            "guard", prev_guard,
                            room=room, label="修改卡组保安前自动快照",
                            created_by=uname, auto=True,
                        )
                    except Exception:
                        pass
                _audit("guard_update", detail={"enabled": body.get("enabled"),
                                               "banned_count": len(body.get("banned") or []),
                                               "pushed": len((res.get("rescan") or {}).get("pushed") or [])},
                       ok=bool(res.get("ok")))
                if res.get("ok") and self.store.rich_events:
                    self.store.emit_custom("guard_update", room=room,
                                           enabled=res["enabled"], banned=res["banned"])
                self._poke_room(room)
                return self._json(res, 200 if res.get("ok") else 400, user=user)

            if action == "deck-push":
                pid = str(body.get("player_id") or "")
                code = body.get("deck_code")
                res = self.ops.push_deck(room, pid, code)
                _rcon_log(room, res["command"], res["reply"], res["ok"], source="deck_edit")
                _audit("deck_push", target=pid, detail={"deck_len": len(str(code or ""))},
                       ok=res["ok"], result=res["reply"])
                self._poke_room(room)
                return self._json(res, 200 if res["ok"] else 502, user=user)

            if action == "rcon":
                cmd = body.get("command")
                res = self.ops.raw_rcon(room, cmd)
                _rcon_log(room, res["command"], res["reply"], res["ok"], source="console")
                _audit("rcon", detail={"command": _redact_rcon_password_command(res["command"])},
                       ok=res["ok"], result=res["reply"])
                if res["ok"]:
                    m = re.match(r"(?i)^setsvar\s+password(?:\s+(.*))?$", res["command"].strip())
                    if m:
                        pw_raw = (m.group(1) or "").strip()
                        if len(pw_raw) >= 2 and pw_raw.startswith("[") and pw_raw.endswith("]"):
                            pw_raw = pw_raw[1:-1]
                        rid = self.store.canonical_room_key(room)
                        self.store.set_room_password(rid, pw_raw)
                        if self.auth_db:
                            self.auth_db.set_room_kv(rid, "Password", pw_raw)
                        res["room_password"] = pw_raw
                        if self.store.rich_events:
                            self.store.emit_custom("room_password", room=rid, password=pw_raw)
                self._poke_room(room)
                return self._json(res, 200 if res["ok"] else 502, user=user)

        except (ValueError, TypeError) as e:
            return self._json({"ok": False, "error": str(e)}, 400, user=user)
        except KeyError as e:
            return self._json({"ok": False, "error": str(e)}, 404, user=user)
        except (OSError, RuntimeError, TimeoutError):
            return self._json({"ok": False, "error": "采集器暂时离线或响应超时，请稍后重试"}, 502, user=user)

    def _handle_data_sync(self):
        """超级管理员原子热更新游戏数据（meta/*.json、maps_pool.json、images/*.webp）。"""
        user, err = self._require_auth("superadmin")
        if err:
            return
        body, jerr = self._read_json(max_bytes=MAX_SYNC_BODY_BYTES)
        if jerr:
            return self._json({"ok": False, "error": jerr[0]}, jerr[1], user=user)

        action = str(body.get("action") or "")
        root = os.path.realpath(self.data_root or _ROOT)
        img_dir = os.path.realpath(self.images_dir or os.path.join(_ROOT, "web", "images"))
        staging_root = os.path.join(root, "data", ".sync_staging")

        if action == "begin":
            tx_id = secrets.token_urlsafe(12)
            tx_dir = os.path.join(staging_root, tx_id)
            os.makedirs(tx_dir, exist_ok=True)
            return self._json({"ok": True, "tx_id": tx_id}, user=user)

        tx_id = str(body.get("tx_id") or "")
        if not _SYNC_TX_RE.match(tx_id):
            return self._json({"ok": False, "error": "无效的同步事务 ID"}, 400, user=user)
        tx_dir = os.path.realpath(os.path.join(staging_root, tx_id))
        if not tx_dir.startswith(os.path.realpath(staging_root) + os.sep) or not os.path.isdir(tx_dir):
            return self._json({"ok": False, "error": "同步事务不存在或已过期"}, 404, user=user)

        if action == "upload":
            files = body.get("files")
            if not isinstance(files, list) or not files:
                return self._json({"ok": False, "error": "files 必须是非空数组"}, 400, user=user)
            written = 0
            for item in files:
                if not isinstance(item, dict):
                    return self._json({"ok": False, "error": "文件项格式错误"}, 400, user=user)
                rel = str(item.get("path") or "").replace("\\", "/").lstrip("/")
                expected_sha = str(item.get("sha256") or "").lower()
                b64 = item.get("content_b64")
                if not _SYNC_PATH_RE.match(rel) or ".." in rel.split("/"):
                    return self._json({"ok": False, "error": "不允许的文件路径: %s" % rel}, 400, user=user)
                if not re.match(r"^[0-9a-f]{64}$", expected_sha) or not isinstance(b64, str):
                    return self._json({"ok": False, "error": "缺少合法的 SHA-256 或 Base64 内容"}, 400, user=user)
                try:
                    raw = base64.b64decode(b64, validate=True)
                except Exception:
                    return self._json({"ok": False, "error": "Base64 解码失败: %s" % rel}, 400, user=user)
                actual_sha = hashlib.sha256(raw).hexdigest()
                if actual_sha != expected_sha:
                    return self._json({
                        "ok": False,
                        "error": "SHA-256 校验失败: %s" % rel,
                    }, 400, user=user)
                dst = os.path.realpath(os.path.join(tx_dir, rel))
                if not dst.startswith(tx_dir + os.sep):
                    return self._json({"ok": False, "error": "路径越界"}, 400, user=user)
                os.makedirs(os.path.dirname(dst), exist_ok=True)
                with open(dst, "wb") as f:
                    f.write(raw)
                written += 1
            return self._json({"ok": True, "written": written}, user=user)

        if action == "commit":
            data_version = str(body.get("data_version") or ("sync-%d" % int(time.time())))[:64]
            full = bool(body.get("full"))
            manifest = body.get("manifest") if isinstance(body.get("manifest"), dict) else None

            # 1. 备份旧数据到 data/.sync_backups/bak-<ts>（保留最近 3 份）
            backups_root = os.path.join(root, "data", ".sync_backups")
            bak_dir = os.path.join(backups_root, "bak-%d" % int(time.time()))
            os.makedirs(bak_dir, exist_ok=True)
            meta_dir = os.path.join(root, "meta")
            maps_pool = os.path.join(root, "data", "maps_pool.json")
            if os.path.isdir(meta_dir):
                shutil.copytree(meta_dir, os.path.join(bak_dir, "meta"), dirs_exist_ok=True)
            if os.path.isfile(maps_pool):
                os.makedirs(os.path.join(bak_dir, "data"), exist_ok=True)
                shutil.copy2(maps_pool, os.path.join(bak_dir, "data", "maps_pool.json"))
            if os.path.isdir(img_dir):
                shutil.copytree(img_dir, os.path.join(bak_dir, "images"), dirs_exist_ok=True)
            try:
                old_baks = sorted(
                    d for d in os.listdir(backups_root)
                    if d.startswith("bak-") and os.path.isdir(os.path.join(backups_root, d))
                )
                for ob in old_baks[:-3]:
                    shutil.rmtree(os.path.join(backups_root, ob), ignore_errors=True)
            except OSError:
                pass

            # 2. 将暂存文件原子替换到位
            applied = 0
            for dirpath, _, filenames in os.walk(tx_dir):
                for fn in filenames:
                    src = os.path.join(dirpath, fn)
                    rel = os.path.relpath(src, tx_dir).replace("\\", "/")
                    if rel.startswith("images/"):
                        target = os.path.join(img_dir, rel[len("images/"):])
                    else:
                        target = os.path.join(root, rel)
                    os.makedirs(os.path.dirname(target), exist_ok=True)
                    tmp_target = target + ".tmp.%d" % os.getpid()
                    shutil.copy2(src, tmp_target)
                    os.replace(tmp_target, target)
                    applied += 1

            # 全量替换模式：清理不在新清单中的旧图
            if full and manifest and isinstance(manifest.get("files"), dict):
                keep_rels = set(manifest["files"].keys())
                for sub in ("units", "divisions"):
                    sub_dir = os.path.join(img_dir, sub)
                    if not os.path.isdir(sub_dir):
                        continue
                    for fn in os.listdir(sub_dir):
                        rel = "images/%s/%s" % (sub, fn)
                        if rel not in keep_rels:
                            try:
                                os.remove(os.path.join(sub_dir, fn))
                            except OSError:
                                pass

            shutil.rmtree(tx_dir, ignore_errors=True)

            # 3. 热重载后端引擎与地图缓存，并向所有浏览器广播 data_version
            if self.deck_engine is not None:
                self.deck_engine.reload()
            if self.ops is not None and hasattr(self.ops, "reload_meta"):
                self.ops.reload_meta()
            new_maps_list = load_maps_list(maps_pool)
            type(self).maps_list = new_maps_list
            type(self).maps = {m["code"]: m["zh"] for m in new_maps_list}
            self.store.data_version = data_version
            self.store.emit_custom("data_version", data_version=data_version)
            if self.auth_db:
                self.auth_db.log_audit(
                    user["username"], user["role"], self._client_ip(),
                    "data_sync", target=data_version,
                    detail={"applied": applied, "full": full, "backup": os.path.basename(bak_dir)},
                )
            return self._json({
                "ok": True,
                "data_version": data_version,
                "applied": applied,
                "backup": os.path.basename(bak_dir),
            }, user=user)

        return self._json({"ok": False, "error": "未知同步动作: %s" % action}, 400, user=user)

    # ---------------- PATCH / DELETE 路由（超级管理员账号管理） ----------------
    def _route_patch(self):
        parts = urlsplit(self.path)
        path = parts.path
        if path.startswith("/api/admin/users/"):
            target = unquote(path[len("/api/admin/users/"):]).strip("/")
            user, err = self._require_auth("superadmin")
            if err:
                return
            body, jerr = self._read_json()
            if jerr:
                return self._json({"ok": False, "error": jerr[0]}, jerr[1], user=user)
            pre_snap = self.auth_db.export_users_snapshot()
            try:
                updated = self.auth_db.update_user(
                    target,
                    display_name=body.get("display_name"),
                    role=body.get("role"),
                    permissions=body.get("permissions"),
                    allowed_rooms=body.get("allowed_rooms"),
                    enabled=body.get("enabled"),
                    password=body.get("password"),
                )
            except KeyError as e:
                return self._json({"ok": False, "error": str(e)}, 404, user=user)
            except ValueError as e:
                return self._json({"ok": False, "error": str(e)}, 400, user=user)
            try:
                self.auth_db.save_snapshot(
                    "users", pre_snap,
                    label="编辑账号 %s 前自动快照" % target,
                    created_by=user["username"], auto=True,
                )
            except Exception:
                pass
            self.auth_db.log_audit(
                user["username"], user["role"], self._client_ip(),
                "user_update", target=target,
                detail={"role": updated["role"], "permissions": updated["permissions"],
                        "allowed_rooms": updated["allowed_rooms"], "enabled": updated["enabled"],
                        "password_changed": body.get("password") is not None},
            )
            return self._json({"ok": True, "user": updated}, user=user)
        return self._json({"ok": False, "error": "未知接口"}, 404)

    def _route_delete(self):
        parts = urlsplit(self.path)
        path = parts.path
        if path.startswith("/api/admin/users/"):
            target = unquote(path[len("/api/admin/users/"):]).strip("/")
            user, err = self._require_auth("superadmin")
            if err:
                return
            pre_snap = self.auth_db.export_users_snapshot()
            try:
                self.auth_db.delete_user(target)
            except KeyError as e:
                return self._json({"ok": False, "error": str(e)}, 404, user=user)
            except ValueError as e:
                return self._json({"ok": False, "error": str(e)}, 400, user=user)
            try:
                self.auth_db.save_snapshot(
                    "users", pre_snap,
                    label="删除账号 %s 前自动快照" % target,
                    created_by=user["username"], auto=True,
                )
            except Exception:
                pass
            self.auth_db.log_audit(
                user["username"], user["role"], self._client_ip(),
                "user_delete", target=target,
            )
            return self._json({"ok": True, "deleted": target}, user=user)
        return self._json({"ok": False, "error": "未知接口"}, 404)

    # ---------------- SSE 实时推送（已修复 BUG-034 + 并发上限 + 会话实时吊销检测） ----------------
    def _sse(self, since, allowed_rooms=None, user=None):
        cls = type(self)
        ukey = user["username"] if isinstance(user, dict) else "anonymous"
        over_limit = False
        with cls._sse_lock:
            if cls._sse_total >= cls.max_sse_total or cls._sse_by_user.get(ukey, 0) >= cls.max_sse_per_user:
                over_limit = True
            else:
                cls._sse_total += 1
                cls._sse_by_user[ukey] = cls._sse_by_user.get(ukey, 0) + 1
        if over_limit:
            return self._json({"ok": False, "error": "实时连接数已达上限，请关闭多余标签页后重试"}, 429, user=user)

        raw_token = self._cookie_token() if self.auth_db is not None else None
        try:
            self.close_connection = True
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream; charset=utf-8")
            self.send_header("Cache-Control", "no-store")
            self.send_header("Connection", "close")
            self.send_header("X-Accel-Buffering", "no")  # 禁止 Nginx 缓存 SSE 流
            self.end_headers()
            self.connection.settimeout(SEND_TIMEOUT_S)

            def _write_sse(payload_bytes):
                self.wfile.write(payload_bytes)
                self._record_bytes(len(payload_bytes), category="sse", user=user)

            _write_sse(b": connected\n\n")
            cur = since
            while True:
                if self.auth_db is not None:
                    try:
                        fresh = self.auth_db.verify_session(raw_token, touch=False)
                    except Exception:
                        return
                    if fresh is None or not self.auth_db.can(fresh, "view"):
                        _write_sse(b'event: auth_revoked\ndata: {"kind":"auth_revoked"}\n\n')
                        self.wfile.flush()
                        return
                    user = fresh
                    allowed_rooms = fresh["allowed_rooms"]

                events, complete, locked_seq = self.store.events_after_with_seq(cur, allowed_rooms=allowed_rooms)
                if not complete:
                    # BUG-034 修复 #2：snapshot 事件带 kind + seq + snapshot 包装，与前端一致
                    snap = self.store.snapshot(allowed_rooms=allowed_rooms)
                    wrapper = {"kind": "snapshot", "seq": snap["seq"], "snapshot": snap}
                    if user is not None:
                        wrapper["room_passwords"] = self.store.get_room_passwords(
                            allowed_rooms=allowed_rooms
                        )
                    _write_sse(("id: %d\nevent: snapshot\ndata: %s\n\n" % (
                        snap["seq"], json.dumps(wrapper, ensure_ascii=False, separators=(",", ":"))
                    )).encode("utf-8"))
                    cur = snap["seq"]
                else:
                    filtered = self._filter_events_for_user(events, user)
                    for e in filtered:
                        _write_sse(("id: %d\nevent: %s\ndata: %s\n\n" % (
                            e["seq"], e["kind"],
                            json.dumps(e, ensure_ascii=False, separators=(",", ":"))
                        )).encode("utf-8"))
                        cur = e["seq"]
                    # 使用加锁时读到的 locked_seq 推进游标，绝不跳过窗口期新事件
                    if locked_seq > cur:
                        cur = locked_seq
                self.wfile.flush()
                if self.store.wait_for(cur, HEARTBEAT_S) is None:
                    # BUG-034 修复 #1：ping 事件带 "kind":"ping"，前端可准确过滤不污染动态栏
                    _write_sse(('event: ping\ndata: {"kind":"ping","t":%d}\n\n' % int(time.time())).encode("utf-8"))
                    self.wfile.flush()
        finally:
            self.close_connection = True   # SSE 结束不复用连接，避免脏流污染后续请求
            with cls._sse_lock:
                cls._sse_total = max(0, cls._sse_total - 1)
                left = cls._sse_by_user.get(ukey, 1) - 1
                if left <= 0:
                    cls._sse_by_user.pop(ukey, None)
                else:
                    cls._sse_by_user[ukey] = left

    def _serve_file_from(self, base_dir, rel_path, force_img=False):
        root = os.path.realpath(base_dir)
        rel = unquote(rel_path).lstrip("/")
        if not rel:
            return self._send(404, b"not found", "text/plain; charset=utf-8", category="static")
        full = os.path.realpath(os.path.join(root, rel))
        if not full.startswith(root + os.sep) or not os.path.isfile(full):
            return self._send(404, b"not found", "text/plain; charset=utf-8", category="static")
        ext = os.path.splitext(full)[1].lower()
        ctype = _MIME.get(ext, "application/octet-stream")
        norm_rel = os.path.relpath(full, root).replace(os.sep, "/")
        is_img = force_img or ext in (".webp", ".png", ".svg", ".ico", ".jpg", ".jpeg")
        is_immutable = is_img or norm_rel.startswith("assets/")
        cat = "images" if is_img else "static"
        extra = {}
        try:
            st_info = os.stat(full)
            etag = '"%x-%x"' % (st_info.st_size, getattr(st_info, "st_mtime_ns", int(st_info.st_mtime * 1e9)))
        except OSError:
            etag = ""
        extra["Cache-Control"] = "public, max-age=31536000, immutable" if is_immutable else "no-cache"
        # 卡图要能被 cdn. 子域名（另一 Origin）直接跨域加载
        if force_img or ext in (".webp", ".png", ".svg", ".jpg", ".jpeg"):
            extra["Access-Control-Allow-Origin"] = "*"
            extra["Timing-Allow-Origin"] = "*"
        if etag:
            extra["ETag"] = etag
            inm = (self.headers.get("If-None-Match") or "").strip()
            if inm and (inm == etag or inm == ("W/" + etag)):
                self.send_response(304)
                self.send_header("Content-Length", "0")
                for k, v in extra.items():
                    self.send_header(k, v)
                self.send_header("X-Content-Type-Options", "nosniff")
                self.end_headers()
                return
        with open(full, "rb") as f:
            body = f.read()
        self._send(200, body, ctype, extra=extra, category=cat)

    def _static(self, path):
        rel = unquote(path)
        if rel in ("/", ""):
            rel = "/index.html"
        self._serve_file_from(self.static_dir, rel)


class Server(ThreadingHTTPServer):
    daemon_threads = True
    allow_reuse_address = True

    def handle_error(self, request, client_address):
        # BUG-033 同类静默：客户端主动重置/断开连接不刷屏 Traceback
        exc = sys.exc_info()[1]
        if isinstance(exc, (BrokenPipeError, ConnectionResetError, ConnectionAbortedError)):
            return
        super().handle_error(request, client_address)


def serve(store, port, static_dir, maps=None, host="127.0.0.1",
          auth_db=None, ops=None, traffic=None, cookie_secure=False,
          deck_engine=None, images_dir=None, maps_list=None, data_root=None,
          trust_proxy="cloudflare", image_base_url="", poke_hook=None):
    """启动网页服务，返回 (服务对象, 后台线程)。"""
    if auth_db is not None:
        if getattr(store, "auth_db", None) is None:
            store.auth_db = auth_db
        try:
            for rm, pw in auth_db.get_all_room_kv("Password").items():
                store.set_room_password(rm, pw)
            if hasattr(store, "migrate_legacy_room_keys"):
                store.migrate_legacy_room_keys(scan_db=True)
        except Exception:
            pass
    img_dir = images_dir if images_dir is not None else os.path.join(
        os.path.dirname(os.path.abspath(__file__)), "images"
    )
    handler = type("BoundHandler", (Handler,), {
        "store": store,
        "static_dir": static_dir,
        "images_dir": img_dir,
        "data_root": data_root or _ROOT,
        "maps": maps or {},
        "maps_list": maps_list if maps_list is not None else load_maps_list(),
        "auth_db": auth_db,
        "ops": ops,
        "deck_engine": deck_engine if deck_engine is not None else DeckEngine(),
        "traffic": traffic if traffic is not None else TrafficMeter(),
        "cookie_secure": bool(cookie_secure),
        "trust_proxy": trust_proxy,
        "image_base_url": (image_base_url or "").rstrip("/"),
        "poke_hook": poke_hook,
        "_sse_lock": threading.Lock(),
        "_sse_total": 0,
        "_sse_by_user": {},
    })
    httpd = Server((host, port), handler)
    thread = threading.Thread(target=httpd.serve_forever, kwargs={"poll_interval": 0.2}, daemon=True)
    thread.start()
    return httpd, thread


def _parse_maps_pool(path):
    """读取 {"maps": [...]} 结构的地图池，失败返回 None。"""
    try:
        with open(path, "r", encoding="utf-8") as f:
            data = json.load(f)
    except (OSError, ValueError):
        return None
    out = []
    for m in (data.get("maps") or []):
        if isinstance(m, dict) and m.get("code"):
            out.append({
                "code": m["code"],
                "name": m.get("name") or m["code"],
                "zh": m.get("zh") or m.get("name") or m["code"],
                "mode": m.get("mode") or "",
            })
    return out or None


def _parse_maps_json(path):
    """读取 meta/maps.json（官方地图列表数组），失败返回 None。"""
    try:
        with open(path, "r", encoding="utf-8") as f:
            data = json.load(f)
    except (OSError, ValueError):
        return None
    if isinstance(data, dict):
        data = data.get("maps") or []
    if not isinstance(data, list):
        return None
    out = []
    for m in data:
        if isinstance(m, dict) and m.get("code"):
            out.append({
                "code": m["code"],
                "name": m.get("name") or m["code"],
                "zh": m.get("zh") or m.get("name") or m["code"],
                "mode": m.get("mode") or "",
            })
    return out or None


def load_maps_list(path=None):
    """返回完整地图列表 [{code, name, zh, mode}, ...]（供换图与轮换池页面搜索）。

    BUG-035：data/ 属于运行目录（不入库、不随部署包分发），线上漏传就整页「无匹配地图」。
    这里做多级回退：显式路径或 data/maps_pool.json → meta/maps_pool.json → meta/maps.json。
    """
    candidates = []
    if path:
        candidates.append(("pool", path))
    candidates.append(("pool", os.path.join(_ROOT, "data", "maps_pool.json")))
    candidates.append(("pool", os.path.join(_ROOT, "meta", "maps_pool.json")))
    candidates.append(("json", os.path.join(_ROOT, "meta", "maps.json")))
    for kind, p in candidates:
        out = _parse_maps_pool(p) if kind == "pool" else _parse_maps_json(p)
        if out:
            return out
    return []


def load_maps(path=None):
    """地图代码 -> 中文名（网页上显示用）。没有这个文件就返回空。"""
    return {m["code"]: m["zh"] for m in load_maps_list(path)}


# ---------------------------------------------------------------- 取数（过渡做法）
class ConfigSource(object):
    """按 config.json 里的服务器配置，向每台采集器的读接口取房间数据。"""

    def __init__(self, config_path, deck_engine=None):
        from agent_client import AgentClient
        with open(config_path, "r", encoding="utf-8") as f:
            cfg = json.load(f)
        self.deck_engine = deck_engine
        self.clients = []
        self._room_lock = threading.Lock()
        self._room_clients = {}   # room_id(site/container) -> AgentClient
        self._bare_clients = {}   # 裸容器名 -> AgentClient（仅该裸名在全局唯一时才填）
        self._bare_conflict = set()  # 多节点重名的裸容器名，必须用 room_id 精确指定
        self._last_rooms = {}   # (site, container) -> 上一次成功的 public_room，防单房瞬断丢人
        self._poke_events = {}  # 站点名 -> Event，写操作后立刻唤醒该站点的独立轮询线程
        used_names = {}
        for group in cfg.get("groups", []):
            g_name = group.get("name") or group.get("id") or "服务器"
            srvs = group.get("servers", [])
            for idx, srv in enumerate(srvs):
                base_name = srv.get("name") or (g_name if len(srvs) == 1 else "%s-%s" % (g_name, srv.get("id") or (idx + 1)))
                cnt = used_names.get(base_name, 0) + 1
                used_names[base_name] = cnt
                site_name = base_name if cnt == 1 else "%s#%d" % (base_name, cnt)
                self.clients.append((site_name, AgentClient(
                    srv.get("agent_url") or "", srv.get("agent_token") or "",
                    timeout=6.0, fingerprint=srv.get("agent_fingerprint") or "")))
        for site_name, _ in self.clients:
            self._poke_events[site_name] = threading.Event()

    # ---------------- BUG-038：每站点独立轮询 + 写后秒刷 ----------------
    def site_names(self):
        return [n for n, _ in self.clients]

    def poke_event(self, site_name):
        return self._poke_events.get(site_name)

    def poke_site(self, site_name):
        ev = self._poke_events.get(site_name)
        if ev is not None:
            ev.set()

    def poke_room(self, room_id):
        """写操作成功后按 room_id 找到所属站点，立刻唤醒它的轮询线程。"""
        rm = str(room_id or "")
        if not rm:
            return
        if "/" in rm:
            self.poke_site(rm.split("/", 1)[0])
            return
        with self._room_lock:
            c = self._room_clients.get(rm) or self._bare_clients.get(rm)
        if c is None:
            return
        for n, cl in self.clients:
            if cl is c:
                self.poke_site(n)
                return

    def fetch_one(self, name):
        """只取一个站点的数据（独立轮询线程用），并维护该站点的房间路由。"""
        client = dict(self.clients).get(name)
        if client is None:
            return None, {"ok": False, "error": "未知节点", "latency_ms": None, "at": time.time()}
        eng = getattr(self, "deck_engine", None)
        with self._room_lock:
            site_prev = {c: rm for (s, c), rm in self._last_rooms.items() if s == name}
        rooms, st_obj = self.fetch_site(name, client, deck_engine=eng, prev_rooms=site_prev)
        if rooms is not None:
            with self._room_lock:
                live = set()
                prefix = name + "/"
                for rm in rooms:
                    cn = rm.get("container")
                    if cn:
                        self._room_clients["%s%s" % (prefix, cn)] = client
                        live.add(cn)
                        self._last_rooms[(name, cn)] = rm
                for k in [k for k in self._room_clients if k.startswith(prefix)
                          and k.split("/", 1)[1] not in live]:
                    self._room_clients.pop(k, None)
                for k in [k for k in self._last_rooms if k[0] == name and k[1] not in live]:
                    self._last_rooms.pop(k, None)
                self._rebuild_bare_map(self._room_clients)
        return rooms, st_obj

    def client_for_room(self, room):
        """按 room_id(site/container) 精确路由到节点采集器；裸名仅在全局唯一时兼容。"""
        rm = str(room or "")
        lock = getattr(self, "_room_lock", None)
        clients_map = getattr(self, "_room_clients", None)
        if lock is not None and clients_map is not None:
            with lock:
                c = clients_map.get(rm)
                if c is None and "/" not in rm:
                    bare = getattr(self, "_bare_clients", None) or {}
                    conflict = getattr(self, "_bare_conflict", None) or set()
                    if rm in bare and rm not in conflict:
                        c = bare[rm]
            if c is not None:
                return c
        return self.clients[0][1] if len(self.clients) == 1 else None

    def _rebuild_bare_map(self, clients_map):
        """重算裸容器名兼容映射：同名的跨节点房间一律标记为冲突，禁止再走裸名。"""
        bare, conflict = {}, set()
        for rid, c in clients_map.items():
            if "/" not in rid:
                continue
            b = rid.split("/", 1)[1]
            if b in bare and bare[b] is not c:
                conflict.add(b)
            bare[b] = c
        for b in conflict:
            bare.pop(b, None)
        self._bare_clients = bare
        self._bare_conflict = conflict

    def fetch(self):
        sites, status = {}, {}
        out_lock = threading.Lock()
        eng = getattr(self, "deck_engine", None)
        lock = getattr(self, "_room_lock", None)
        clients_map = getattr(self, "_room_clients", None)

        def work(name, client):
            try:
                prev_map = getattr(self, "_last_rooms", None)
                site_prev = {}
                if isinstance(prev_map, dict):
                    with lock if lock is not None else out_lock:
                        site_prev = {c: rm for (s, c), rm in prev_map.items() if s == name}
                if eng is not None:
                    rooms, st_obj = self.fetch_site(
                        name, client, deck_engine=eng, prev_rooms=site_prev
                    )
                else:
                    rooms, st_obj = self.fetch_site(
                        name, client, prev_rooms=site_prev
                    )
                with out_lock:
                    status[name] = st_obj
                    if rooms is not None:
                        sites[name] = rooms
                if rooms is not None and lock is not None and clients_map is not None:
                    with lock:
                        live_set = set()
                        for rm in rooms:
                            c_name = rm.get("container")
                            if c_name:
                                rid = "%s/%s" % (name, c_name)
                                clients_map[rid] = client
                                live_set.add(c_name)
                                if isinstance(prev_map, dict):
                                    prev_map[(name, c_name)] = rm
                        if isinstance(prev_map, dict):
                            for k in [k for k in prev_map if k[0] == name and k[1] not in live_set]:
                                prev_map.pop(k, None)
            except Exception:
                with out_lock:
                    sites.pop(name, None)
                    status[name] = {"ok": False, "error": "连不上这台服务器的采集器",
                                    "latency_ms": None, "at": time.time()}

        threads = [threading.Thread(target=work, args=(name, client), daemon=True)
                   for name, client in self.clients]
        for t in threads:
            t.start()
        for t in threads:
            t.join()
        # 取数完成后按 site/container 精确重建路由表，并重算裸名兼容映射
        if lock is not None and clients_map is not None:
            client_by_site = dict(self.clients)
            with lock:
                for sname, rms in (sites or {}).items():
                    c = client_by_site.get(sname)
                    if c is None:
                        continue
                    prefix = sname + "/"
                    for k in [k for k in clients_map if k.startswith(prefix)]:
                        clients_map.pop(k, None)
                    for rm in rms:
                        cn = rm.get("container")
                        if cn:
                            clients_map["%s/%s" % (sname, cn)] = c
                self._rebuild_bare_map(clients_map)
        return sites, status

    @staticmethod
    def _build_rooms(name, details, guard_cfg, deck_engine=None, prev_rooms=None):
        """把采集器返回的房间详情整理成 public_room 列表（含卡组解码补全）。"""
        prev_rooms = prev_rooms or {}
        rooms = []
        agent_version = ""
        for container in sorted(details.keys()):
            detail = details.get(container)
            if not isinstance(detail, dict) or detail.get("ok") is False:
                # 容器仍在列表里但单次取详情失败：保留上次缓存，不把人清零
                if container in prev_rooms:
                    rooms.append(prev_rooms[container])
                continue
            if not agent_version and detail.get("agent_version"):
                agent_version = str(detail.get("agent_version"))
            if deck_engine is not None:
                g = guard_cfg.get(container) or {}
                banned_ids = {
                    int(b["id"]) for b in (g.get("banned") or [])
                    if isinstance(b, dict) and isinstance(b.get("id"), int)
                } if g.get("enabled") else set()
                for p in (detail.get("online_players") or []):
                    if not isinstance(p, dict):
                        continue
                    code = (p.get("deck") or "").strip()
                    if not code:
                        continue
                    need_meta = (p.get("division") is None) or (p.get("coalition") is None)
                    if not banned_ids and not need_meta:
                        continue
                    dec = deck_engine.decode_deck(code, banned_ids=banned_ids or None)
                    if dec.get("ok"):
                        if banned_ids:
                            p["hits"] = int(dec.get("hits") or 0)
                        if p.get("division") is None and dec.get("division") is not None:
                            p["division"] = dec.get("division")
                        if (
                            p.get("coalition") is None
                            and not dec.get("modded")
                            and dec.get("coal") in (0, 1)
                        ):
                            p["coalition"] = dec.get("coal")
            pub = public_room(detail, name, name)
            server = detail.get("server")
            if isinstance(server, dict) and "password_plain" in server:
                pub["password_plain"] = (
                    "" if server.get("password_plain") is None
                    else str(server.get("password_plain")).strip()
                )
            elif "password_plain" in detail:
                pub["password_plain"] = (
                    "" if detail.get("password_plain") is None
                    else str(detail.get("password_plain")).strip()
                )
            rooms.append(pub)
        return rooms, agent_version

    @staticmethod
    def fetch_site(name, client, deck_engine=None, prev_rooms=None):
        t0 = time.monotonic()
        prev_rooms = prev_rooms or {}
        try:
            details, guard_cfg, agent_version = {}, {}, ""
            # BUG-038：优先走批量 /states（1 次请求拿全节点），旧采集器 404 时自动退回逐房
            try:
                batch = client.states()
                if (isinstance(batch, dict) and batch.get("ok")
                        and isinstance(batch.get("containers"), dict)):
                    details = dict(batch["containers"])
                    guard_cfg = ((batch.get("deckguard") or {}).get("config")) or {}
                    agent_version = str(batch.get("agent_version") or "")
            except Exception:
                details = {}
            if not details:
                containers = client._get("/servers").get("containers") or []
                if deck_engine is not None:
                    try:
                        guard_cfg = (client.deckguard() or {}).get("config") or {}
                    except Exception:
                        guard_cfg = {}
                for container in sorted(containers):
                    try:
                        details[container] = client.room(container)
                    except Exception:
                        details[container] = {"ok": False}
            rooms, av = ConfigSource._build_rooms(
                name, details, guard_cfg, deck_engine=deck_engine, prev_rooms=prev_rooms
            )
            if not agent_version:
                agent_version = av
            now_ts = time.time()
            return rooms, {
                "ok": True,
                "error": "",
                "rooms": len(rooms),
                "latency_ms": int((time.monotonic() - t0) * 1000),
                "at": now_ts,
                "last_ok_at": now_ts,
                "agent_version": agent_version,
                "version_warning": _agent_version_warning(agent_version),
            }
        except Exception:
            return None, {
                "ok": False,
                "error": "连不上这台服务器的采集器",
                "latency_ms": None,
                "at": time.time(),
            }


class DemoSource(object):
    """假数据：不连服务器也能看北约/华约双列审核、实时推送、8 排卡组与单卡编辑效果。"""

    def __init__(self, ops=None, deck_engine=None):
        self.n = 0
        self.ops = ops
        self.deck_engine = deck_engine
        self.demo_decks = self._build_demo_decks(deck_engine)

    @staticmethod
    def _build_demo_decks(deck_engine):
        if deck_engine is None:
            return []
        all_divs = deck_engine.list_playable_divisions()
        nato = [d for d in all_divs if d.get("coal") == 0][:3]
        pact = [d for d in all_divs if d.get("coal") == 1][:3]
        paired = []
        for i in range(max(len(nato), len(pact))):
            if i < len(nato):
                paired.append(nato[i])
            if i < len(pact):
                paired.append(pact[i])
        out = []
        for idx, dv in enumerate(paired):
            cat = deck_engine.get_division_catalog(dv["id"])
            if not cat:
                continue
            cards = []
            used_cats = {}
            for u in cat["units"]:
                c = u["cat"]
                if not c or used_cats.get(c, 0) >= 2:
                    continue
                vc = u["vet_counts"]
                pref = (len(cards) + idx) % 4
                xp = next((x for x in (pref, 1, 2, 0, 3) if vc[x] > 0), None)
                if xp is None:
                    continue
                tid = 0
                trans = u.get("transports")
                if isinstance(trans, list) and trans:
                    non_zero = [t for t in trans if t != 0]
                    tid = non_zero[0] if non_zero else trans[0]
                cards.append({"uid": u["uid"], "tid": tid, "xp": xp})
                used_cats[c] = used_cats.get(c, 0) + 1
                if len(cards) >= 10:
                    break
            res = deck_engine.validate_and_encode(dv["id"], cards)
            if res.get("ok"):
                out.append((dv["id"], dv["coal"], res["deck_code"]))
        return out

    def fetch(self):
        self.n += 1
        roster = [
            ("10001", "Vanguard_Alpha", "76561198000010001", 32, 1685, True),
            ("10002", "Kestrel_CN", "76561198000010002", 24, 1510, True),
            ("10003", "IronWolf_88", "76561198000010003", 19, 1390, False),
            ("10004", "RedBanner_SU", "76561198000010004", 41, 1740, True),
            ("10005", "VolgaStorm", "76561198000010005", 28, 1545, False),
            ("10006", "Bastion_DDR", "76561198000010006", 16, 1425, True),
        ]
        # 周期轻微变化 1 名玩家状态以便演示实时 SSE，但默认保持 3v3 双列对比饱满
        active = roster if (self.n // 12) % 2 == 0 else roster[:5]
        guard_cfg = self.ops.get_guard("warno-server1") if self.ops is not None else {}
        banned_ids = {b["id"] for b in (guard_cfg.get("banned") or []) if isinstance(b, dict)}
        removed_r1 = set(getattr(self.ops, "removed_players", {}).get("warno-server1") or set()) if self.ops else set()
        renamed = dict(getattr(self.ops, "renamed_players", {}) or {}) if self.ops else {}
        side_ov = dict(getattr(self.ops, "side_overrides", {}) or {}) if self.ops else {}

        players = []
        raw_players = []
        for i, (pid, pname, steam_id, lv, elo, rdy) in enumerate(active):
            if pid in removed_r1:
                continue
            if self.demo_decks:
                # 偶数位北约，奇数位华约
                want_coal = i % 2
                pool = [d for d in self.demo_decks if d[1] == want_coal] or self.demo_decks
                did, coal, code = pool[(i // 2) % len(pool)]
            else:
                did, coal, code = (408, i % 2, "")
            if pid in side_ov:
                coal = side_ov[pid]
            if self.ops is not None:
                for ex in self.ops.list_online_players_raw("warno-server1"):
                    if str(ex.get("id")) == pid and ex.get("deck"):
                        code = ex["deck"]
                        break
            hits = 0
            if self.deck_engine and code and banned_ids:
                dec = self.deck_engine.decode_deck(code, banned_ids=banned_ids)
                if dec.get("ok"):
                    hits = int(dec.get("hits") or 0)
                    did = dec.get("division", did)
            cur_name = renamed.get(pid, pname)
            p = {
                "id": pid, "name": cur_name, "original_name": pname, "steam_id": steam_id,
                "level": lv, "elo": elo, "division": did, "coalition": coal,
                "ready": rdy, "hits": hits,
            }
            players.append(p)
            raw_players.append(dict(p, deck=code))
        if self.ops is not None:
            self.ops.set_room_players("warno-server1", raw_players)
        maps = ["_4x2_DarkStream_10vs10_CONQ", "_2x2_Hesse_2vs2_CONQ", "_2x3_Death_Row_2vs2_CONQ"]
        rooms = []
        for c in range(1, 4):
            rm_name = "warno-server%d" % c
            removed_rm = set(getattr(self.ops, "removed_players", {}).get(rm_name) or set()) if self.ops else set()
            r_players = players if c == 1 else ([x for x in players[:4] if x["id"] not in removed_rm] if c == 2 else [])
            rooms.append({
                "id": "demo/" + rm_name, "site": "演示", "container": rm_name,
                "name": "WARNO 战术房 #%d" % c, "map": maps[(self.n // 20 + c) % len(maps)],
                "phase": "等待玩家" if c != 2 else "对局进行中",
                "phase_key": "lobby" if c != 2 else "playing",
                "running": True, "log_ok": True, "players_max": 20,
                "players_online": len(r_players),
                "source": "log",
                "checked_at": time.time(), "updated_at": time.time(),
                "players": r_players,
                "rotation": list(self.ops.rotations.get(rm_name, [])) if self.ops else [],
                "rotation_source": "demo",
                "maps_file": "maps.txt",
                "maps_ini_ok": True,
                "maps_ini_error": "",
            })
        if self.ops is not None:
            self.ops.set_room_players("warno-server2", raw_players[:4])
        return {"演示": rooms}, {"演示": {"ok": True, "error": "", "rooms": 3,
                                        "latency_ms": 12, "at": time.time()}}


def run_poller(store, source, interval):
    """后台循环：定时取数并更新。取数失败不影响已经显示的内容。"""
    while True:
        try:
            sites, status = source.fetch()
            with store.cond:
                for name, s in status.items():
                    if not s.get("ok"):
                        sites.pop(name, None)
                        old = store.sites.get(name, {})
                        if old:
                            sites[name] = [old[c] for c in sorted(old)]
                        prev_st = store.status.get(name) or {}
                        if prev_st.get("last_ok_at") and not s.get("last_ok_at"):
                            s["last_ok_at"] = prev_st["last_ok_at"]
                        if prev_st.get("agent_version") and not s.get("agent_version"):
                            s["agent_version"] = prev_st["agent_version"]
                        if prev_st.get("version_warning") and not s.get("version_warning"):
                            s["version_warning"] = prev_st["version_warning"]
            store.apply(sites, status)
        except Exception as e:
            sys.stderr.write("[取数] 出错：%s\n" % e)
        time.sleep(interval)


def run_poller_sites(store, source, interval):
    """BUG-038：每个站点一个独立轮询线程。

    VPS1 绝不等待跨国 VPS3 返回；写操作后 poke_site() 会立刻唤醒对应线程，
    把操作上屏从「等下一个 3 秒周期」压到一次单程网络时间。
    """
    threads = []
    for name in source.site_names():
        ev = source.poke_event(name)

        def work(n=name, e=ev):
            while True:
                try:
                    rooms, st_obj = source.fetch_one(n)
                    if rooms is None:
                        # 取数失败：保留上一帧数据，只更新状态，绝不把人清零
                        with store.cond:
                            old = store.sites.get(n) or {}
                            prev_st = store.status.get(n) or {}
                        if st_obj is not None and prev_st:
                            if prev_st.get("last_ok_at") and not st_obj.get("last_ok_at"):
                                st_obj["last_ok_at"] = prev_st["last_ok_at"]
                            if prev_st.get("agent_version") and not st_obj.get("agent_version"):
                                st_obj["agent_version"] = prev_st["agent_version"]
                            if prev_st.get("version_warning") and not st_obj.get("version_warning"):
                                st_obj["version_warning"] = prev_st["version_warning"]
                        if not old:
                            with store.cond:
                                if st_obj is not None:
                                    store.status[n] = st_obj
                            e.wait(interval)
                            e.clear()
                            continue
                        rooms = [old[c] for c in sorted(old)]
                    store.apply_site(n, rooms, st_obj)
                except Exception as ex:
                    sys.stderr.write("[取数] %s 出错：%s\n" % (n, ex))
                e.wait(interval)
                e.clear()

        t = threading.Thread(target=work, daemon=True)
        t.start()
        threads.append(t)
    return threads


def main(argv=None):
    ap = argparse.ArgumentParser(description="WARNO 控制器网页版服务端 v2")
    ap.add_argument("--config", default=os.path.join(_ROOT, "config.json"))
    ap.add_argument("--port", type=int, default=8765)
    ap.add_argument("--bind", default="127.0.0.1")
    ap.add_argument("--interval", type=float, default=0.5, help="隔几秒取一次数（BUG-038 提速后默认 0.5）")
    ap.add_argument("--demo", action="store_true", help="用假数据，不连服务器")
    ap.add_argument("--db", default="", help="启用 SQLite 认证与审计数据库路径（留空则本机免登录只读）")
    ap.add_argument("--secure-cookie", action="store_true", help="HTTPS 反代模式下开启 Secure Cookie")
    ap.add_argument("--trust-proxy", choices=("cloudflare", "nginx", "none"), default="cloudflare",
                    help="回环代理透传 IP 模式（默认 cloudflare 读取 CF-Connecting-IP）")
    ap.add_argument("--open", action="store_true", help="启动后自动打开浏览器")
    ap.add_argument("--image-base-url", default="",
                    help="卡图 CDN 前缀（如 https://cdn.example.com），留空走相对路径")
    a = ap.parse_args(argv)

    auth_db = _auth.AuthDB(a.db) if a.db else None
    deck_engine = DeckEngine()
    if a.demo:
        from web.ops_bridge import DemoOpsBackend
        ops = DemoOpsBackend()
        source = DemoSource(ops=ops, deck_engine=deck_engine)
        store = Store(rich_events=True, auth_db=auth_db)
    else:
        from web.ops_bridge import AgentClientOpsBackend
        source = ConfigSource(a.config, deck_engine=deck_engine)
        ops = AgentClientOpsBackend(source.client_for_room)
        store = Store(rich_events=True, auth_db=auth_db, expected_sites=source.site_names())
    static_dir = os.path.join(os.path.dirname(os.path.abspath(__file__)), "static")
    poke_hook = None
    if not a.demo:
        poke_hook = source.poke_room
    httpd, _ = serve(
        store, a.port, static_dir, maps=load_maps(), host=a.bind,
        auth_db=auth_db, ops=ops, cookie_secure=a.secure_cookie,
        deck_engine=deck_engine, trust_proxy=a.trust_proxy,
        image_base_url=a.image_base_url, poke_hook=poke_hook,
    )
    if a.demo:
        # 演示模式只有一个假站点，沿用原来的单线程轮询
        threading.Thread(target=run_poller, args=(store, source, a.interval), daemon=True).start()
    else:
        run_poller_sites(store, source, a.interval)
    url = "http://%s:%d/" % (a.bind, httpd.server_address[1])
    print("网页版服务端 v%s 已启动：%s   按 Ctrl+C 停止" % (VERSION, url))
    if a.open:
        import webbrowser
        webbrowser.open(url)
    try:
        while True:
            time.sleep(3600)
    except KeyboardInterrupt:
        pass
    finally:
        httpd.shutdown()
        httpd.server_close()
        if auth_db:
            auth_db.close()


if __name__ == "__main__":
    main()
