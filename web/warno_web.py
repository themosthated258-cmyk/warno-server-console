# -*- coding: utf-8 -*-
"""网页版服务端核心 v2（纯 Python 标准库 + SQLite）。

核心职责：
  1. 房间状态与增量事件存储（Store）：修复 BUG-034 全部 4 处协议问题
     （ping/snapshot 统一带 kind、Last-Event-ID 优先于 ?since=、全量状态 diff、X-Accel-Buffering: no）。
  2. 认证与细粒度权限（AuthDB）：scrypt 密码、HttpOnly 会话 Cookie、登录防爆破、
     超级管理员 / 管理员 / 协管员 / 观察员 + 7 项细粒度权限 + 房间级隔离。
  3. 6 大核心运维接口 + 实时推卡组 + 卡组保安保存自动全房复扫，
     所有 RCON 指令按操作账号归属落库（密码自动脱敏），严守 BUG-022 绝不写 variables.ini。
  4. 出站流量实时计量（TrafficMeter），守护 VPS1 1 TB 月流量额度。

运行：
  python web/warno_web.py --demo           （演示模式，本机只读或配 --db 启用完整登录/操作）
  python web/warno_web.py --config ...     （对接 config.json 真实采集器）
"""

import argparse
import http.cookies
import json
import os
import sys
import threading
import time
from collections import deque
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, unquote, urlsplit

VERSION = "0.2.0"
PROTOCOL = 1          # 浏览器和这个服务约定好的协议版本；对不上时网页会提示刷新
HEARTBEAT_S = 15      # 推送连接多久发一次心跳（防运营商把空闲连接掐掉）
SEND_TIMEOUT_S = 30   # 往浏览器写数据最多等多久
IDLE_TIMEOUT_S = 60   # 普通连接多久没请求就断开（BUG-029 的教训）
RING_SIZE = 5000      # 最多保留多少条事件
MAX_BODY_BYTES = 256 * 1024  # JSON 请求体上限 256 KB
COOKIE_NAME = "warno_sid"

_ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
if _ROOT not in sys.path:
    sys.path.insert(0, _ROOT)

from web import auth_db as _auth
from web.deck_engine import DeckEngine
from web.traffic import TrafficMeter


# ---------------------------------------------------------------- 数据整理
def _int(value, default=0):
    try:
        return int(value)
    except (TypeError, ValueError):
        return default


def public_room(raw, site, site_name=None):
    """把采集器的房间详情整理成给浏览器看的那一份。

    只留界面要用的字段。玩家的 IP、卡组代码、房间密码都不带。
    """
    raw = raw or {}
    server = raw.get("server") or {}
    settings = server.get("settings") or {}
    container = str(raw.get("container") or "")
    players = []
    source = raw.get("online_players")
    if not isinstance(source, list):
        source = raw.get("players") or []
    for p in source:
        if not isinstance(p, dict) or not p.get("online", True):
            continue
        players.append({
            "id": str(p.get("id") or ""),
            "name": str(p.get("name") or ""),
            "level": p.get("level"),
            "elo": p.get("elo"),
            "division": p.get("division"),
            "coalition": p.get("coalition"),
            "ready": bool(p.get("ready")),
        })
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
    }


def public_player(p):
    return {k: p.get(k) for k in ("id", "name", "level", "elo", "division", "coalition", "ready")}


def _allow_room(room_name, allowed_rooms):
    if allowed_rooms is None or "*" in allowed_rooms:
        return True
    return room_name in allowed_rooms


# ---------------------------------------------------------------- 事件记录
class Store(object):
    """保存最新一份房间数据，以及带序号的变更记录。线程安全。"""

    def __init__(self, ring_size=RING_SIZE, rich_events=False):
        self.ring_size = ring_size
        self.rich_events = bool(rich_events)
        self.events = deque(maxlen=ring_size)
        self.seq = 0
        self.sites = {}        # 服务器名 -> {容器名: 房间}
        self.status = {}       # 服务器名 -> 取数情况
        self.updated_at = None
        self.data_version = "v1"
        self.cond = threading.Condition()

    def emit_custom(self, kind, **fields):
        """手动广播一条服务端事件（如 data_version / guard_update）。"""
        with self.cond:
            self.seq += 1
            ev = {"seq": self.seq, "kind": kind, "at": round(time.time(), 3)}
            ev.update(fields)
            self.events.append(ev)
            self.cond.notify_all()
            return ev

    def apply(self, sites, status=None):
        """用新取到的数据更新，返回这次产生的新事件。

        第一次见到某个房间时不记进出事件（免得一打开就刷一屏）。
        """
        with self.cond:
            had_sites = bool(self.sites)
            old_status = dict(self.status)
            new = {}
            for site, rooms in (sites or {}).items():
                bucket = new.setdefault(site, {})
                for room in rooms:
                    bucket[room["container"]] = room
            if status is not None:
                self.status = dict(status)
            out = []

            def emit(kind, **fields):
                self.seq += 1
                event = {"seq": self.seq, "kind": kind, "at": round(time.time(), 3)}
                event.update(fields)
                self.events.append(event)
                out.append(event)

            for site in sorted(set(self.sites) | set(new)):
                old_rooms = self.sites.get(site, {})
                new_rooms = new.get(site, {})

                # 新出现的房间（初始化后动态新增）
                if self.rich_events and had_sites:
                    for container in sorted(new_rooms):
                        if container not in old_rooms:
                            emit("room_upsert", site=site, room=container,
                                 room_data=new_rooms[container])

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
                                    or bp.get("ready") != ap.get("ready")
                                    or bp.get("division") != ap.get("division")
                                    or bp.get("coalition") != ap.get("coalition")):
                                emit("player_update", site=site, room=container,
                                     player=public_player(ap))

            if self.rich_events and status is not None:
                for sname in sorted(set(old_status) | set(self.status)):
                    o_ok = (old_status.get(sname) or {}).get("ok")
                    n_st = self.status.get(sname) or {}
                    if o_ok is not None and o_ok != n_st.get("ok"):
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
                    rooms[c] for c in sorted(rooms)
                    if _allow_room(c, allowed_rooms)
                ]
            return {
                "seq": self.seq,
                "sites": filtered_sites,
                "status": {name: dict(s) for name, s in self.status.items()},
                "updated_at": self.updated_at,
                "data_version": self.data_version,
            }

    def events_after(self, since, allowed_rooms=None):
        """返回序号大于 since 的事件，以及「这些事件是否还完整保留着」。"""
        with self.cond:
            if self.seq and len(self.events) >= self.ring_size > 0 and self.events:
                oldest = self.events[0]["seq"]
                complete = since >= oldest - 1
            else:
                complete = True
            evs = [
                e for e in self.events
                if e["seq"] > since
                and (not e.get("room") or _allow_room(e["room"], allowed_rooms))
            ]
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
    timeout = IDLE_TIMEOUT_S
    store = None
    static_dir = None
    maps = {}
    auth_db = None          # AuthDB 实例；为 None 时保持本地只读模式
    ops = None              # BaseOpsBackend 实例
    deck_engine = None      # DeckEngine 实例
    traffic = None          # TrafficMeter 实例
    cookie_secure = False

    def log_message(self, fmt, *args):
        pass

    def _client_ip(self):
        # 若经本机 Nginx 反向代理，可读取 X-Real-IP（仅限来自回环地址时信任）
        peer = self.address_string()
        if peer in ("127.0.0.1", "::1"):
            real = (self.headers.get("X-Real-IP") or "").strip()
            if real:
                return real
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

    def _read_json(self):
        try:
            length = int(self.headers.get("Content-Length") or 0)
        except ValueError:
            return None, ("Content-Length 非法", 400)
        if length < 0 or length > MAX_BODY_BYTES:
            return None, ("请求体过大（上限 %d 字节）" % MAX_BODY_BYTES, 413)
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
                "user": user,
            }, user=user)

        if path == "/api/poll":
            user, err = self._require_auth("view")
            if err:
                return
            rooms_scope = user["allowed_rooms"] if user else None
            since = _int((query.get("since") or ["0"])[0])
            events, complete = self.store.events_after(since, allowed_rooms=rooms_scope)
            if complete:
                return self._json({"ok": True, "events": events, "last_seq": self.store.seq}, user=user)
            snap = self.store.snapshot(allowed_rooms=rooms_scope)
            return self._json({"ok": True, "snapshot": snap, "last_seq": snap["seq"]}, user=user)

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

        # ---- 卡组元数据读接口（供卡组查看器与实时编辑器） ----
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
            if len(segs) == 2 and segs[1] == "bans":
                room = segs[0]
                user, err = self._require_auth("ban", room=room)
                if err:
                    return
                if self.ops is None:
                    return self._json({"ok": False, "error": "操作后端未挂载"}, 503, user=user)
                return self._json(self.ops.get_bans(room), user=user)

            if len(segs) == 2 and segs[1] == "guard":
                room = segs[0]
                user, err = self._require_auth("view", room=room)
                if err:
                    return
                if self.ops is None:
                    return self._json({"ok": False, "error": "操作后端未挂载"}, 503, user=user)
                return self._json(self.ops.get_guard(room), user=user)

            if len(segs) == 3 and segs[1] == "deck":
                room, pid = segs[0], segs[2]
                user, err = self._require_auth("view", room=room)
                if err:
                    return
                if self.ops is None:
                    return self._json({"ok": False, "error": "操作后端未挂载"}, 503, user=user)
                res = self.ops.get_player_deck(room, pid)
                return self._json(res, 200 if res.get("ok") else 404, user=user)

        if path.startswith("/api/"):
            return self._json({"ok": False, "error": "未知接口"}, 404)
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

        # ---- 超级管理员创建账号 ----
        if path == "/api/admin/users":
            user, err = self._require_auth("superadmin")
            if err:
                return
            body, jerr = self._read_json()
            if jerr:
                return self._json({"ok": False, "error": jerr[0]}, jerr[1], user=user)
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
            self.auth_db.log_audit(
                user["username"], user["role"], self._client_ip(),
                "user_create", target=created["username"],
                detail={"role": created["role"], "permissions": created["permissions"],
                        "allowed_rooms": created["allowed_rooms"]},
            )
            return self._json({"ok": True, "user": created}, 201, user=user)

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
            "map": "room_ops",
            "rotation": "room_ops",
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

        try:
            if action == "kick":
                pid = str(body.get("player_id") or "")
                res = self.ops.kick(room, pid)
                _rcon_log(room, res["command"], res["reply"], res["ok"])
                _audit("kick", target=pid, detail=res, ok=res["ok"], result=res["reply"])
                return self._json(res, 200 if res["ok"] else 502, user=user)

            if action == "switch-side":
                pid = str(body.get("player_id") or "")
                res = self.ops.switch_side(room, pid, body.get("alliance"))
                _rcon_log(room, res["command"], res["reply"], res["ok"])
                _audit("switch_side", target=pid, detail=res, ok=res["ok"], result=res["reply"])
                return self._json(res, 200 if res["ok"] else 502, user=user)

            if action == "rename":
                pid = str(body.get("player_id") or "")
                res = self.ops.rename(room, pid, body.get("name"))
                _rcon_log(room, res["command"], res["reply"], res["ok"])
                _audit("rename", target=pid, detail=res, ok=res["ok"], result=res["reply"])
                return self._json(res, 200 if res["ok"] else 502, user=user)

            if action == "ban":
                pid = str(body.get("player_id") or "")
                hours = body.get("hours")
                persist_rooms = body.get("rooms") or [room]
                # 跨房封禁时校验每个目标房间的权限
                if self.auth_db:
                    for rm in persist_rooms:
                        if not self.auth_db.can(user, "ban", room=rm):
                            return self._json({"ok": False, "error": "无权封禁房间: %s" % rm}, 403, user=user)
                res = self.ops.ban(room, pid, hours, persist_rooms=persist_rooms)
                _rcon_log(room, res["command"], res["reply"], res["ok"])
                _audit("ban", target=pid, detail={"hours": hours, "rooms": persist_rooms},
                       ok=res["ok"], result=res["reply"])
                return self._json(res, 200 if res["ok"] else 502, user=user)

            if action == "unban":
                pid = str(body.get("player_id") or "")
                persist_rooms = body.get("rooms") or [room]
                if self.auth_db:
                    for rm in persist_rooms:
                        if not self.auth_db.can(user, "ban", room=rm):
                            return self._json({"ok": False, "error": "无权解封房间: %s" % rm}, 403, user=user)
                res = self.ops.unban(room, pid, persist_rooms=persist_rooms)
                _rcon_log(room, res["command"], res["reply"], res["ok"])
                _audit("unban", target=pid, detail={"rooms": persist_rooms},
                       ok=res["ok"], result=res["reply"])
                return self._json(res, 200 if res["ok"] else 502, user=user)

            if action == "map":
                mcode = body.get("map")
                res = self.ops.change_map(room, mcode)
                _rcon_log(room, res["command"], res["reply"], res["ok"])
                _audit("change_map", target=str(mcode or ""), detail=res,
                       ok=res["ok"], result=res["reply"])
                return self._json(res, 200 if res["ok"] else 502, user=user)

            if action == "rotation":
                maps = body.get("maps")
                res = self.ops.set_rotation(room, maps)
                _audit("set_rotation", detail={"count": len(maps or [])},
                       ok=bool(res.get("ok")), result=str(res.get("note") or ""))
                return self._json(res, 200 if res.get("ok") else 400, user=user)

            if action == "setting":
                key = body.get("key")
                val = body.get("value")
                res = self.ops.apply_setting(room, key, val)
                _rcon_log(room, res["command"], res["reply"], res["ok"])
                _audit("room_setting", target=str(key or ""),
                       detail={"key": key, "value": "<redacted>" if str(key or "").lower() == "password" and val else val,
                               "command": res["command"]},
                       ok=res["ok"], result=res["reply"])
                return self._json(res, 200 if res["ok"] else 502, user=user)

            if action == "restart":
                res = self.ops.restart_rooms([room])
                _audit("restart", detail=res, ok=bool(res.get("ok")))
                return self._json(res, 200 if res.get("ok") else 502, user=user)

            if action == "guard":
                res = self.ops.update_guard_and_rescan(
                    room, body.get("enabled"), body.get("banned"),
                    rcon_logger=lambda rm, cmd, rep, ok: _rcon_log(rm, cmd, rep, ok, source="guard"),
                )
                _audit("guard_update", detail={"enabled": body.get("enabled"),
                                               "banned_count": len(body.get("banned") or []),
                                               "pushed": len((res.get("rescan") or {}).get("pushed") or [])},
                       ok=bool(res.get("ok")))
                if res.get("ok") and self.store.rich_events:
                    self.store.emit_custom("guard_update", room=room,
                                           enabled=res["enabled"], banned=res["banned"])
                return self._json(res, 200 if res.get("ok") else 400, user=user)

            if action == "deck-push":
                pid = str(body.get("player_id") or "")
                code = body.get("deck_code")
                res = self.ops.push_deck(room, pid, code)
                _rcon_log(room, res["command"], res["reply"], res["ok"], source="deck_edit")
                _audit("deck_push", target=pid, detail={"deck_len": len(str(code or ""))},
                       ok=res["ok"], result=res["reply"])
                return self._json(res, 200 if res["ok"] else 502, user=user)

            if action == "rcon":
                cmd = body.get("command")
                res = self.ops.raw_rcon(room, cmd)
                _rcon_log(room, res["command"], res["reply"], res["ok"], source="console")
                _audit("rcon", detail={"command": res["command"]},
                       ok=res["ok"], result=res["reply"])
                return self._json(res, 200 if res["ok"] else 502, user=user)

        except ValueError as e:
            return self._json({"ok": False, "error": str(e)}, 400, user=user)
        except KeyError as e:
            return self._json({"ok": False, "error": str(e)}, 404, user=user)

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
            try:
                self.auth_db.delete_user(target)
            except KeyError as e:
                return self._json({"ok": False, "error": str(e)}, 404, user=user)
            except ValueError as e:
                return self._json({"ok": False, "error": str(e)}, 400, user=user)
            self.auth_db.log_audit(
                user["username"], user["role"], self._client_ip(),
                "user_delete", target=target,
            )
            return self._json({"ok": True, "deleted": target}, user=user)
        return self._json({"ok": False, "error": "未知接口"}, 404)

    # ---------------- SSE 实时推送（已修复 BUG-034 全部 4 处问题） ----------------
    def _sse(self, since, allowed_rooms=None, user=None):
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
            events, complete = self.store.events_after(cur, allowed_rooms=allowed_rooms)
            if not complete:
                # BUG-034 修复 #2：snapshot 事件带 kind + seq + snapshot 包装，与前端一致
                snap = self.store.snapshot(allowed_rooms=allowed_rooms)
                wrapper = {"kind": "snapshot", "seq": snap["seq"], "snapshot": snap}
                _write_sse(("id: %d\nevent: snapshot\ndata: %s\n\n" % (
                    snap["seq"], json.dumps(wrapper, ensure_ascii=False, separators=(",", ":"))
                )).encode("utf-8"))
                cur = snap["seq"]
            else:
                for e in events:
                    _write_sse(("id: %d\nevent: %s\ndata: %s\n\n" % (
                        e["seq"], e["kind"],
                        json.dumps(e, ensure_ascii=False, separators=(",", ":"))
                    )).encode("utf-8"))
                    cur = e["seq"]
                # 若有被房间权限过滤掉的事件，仍把游标推进到最新 seq，避免空转
                if self.store.seq > cur:
                    cur = self.store.seq
            self.wfile.flush()
            if self.store.wait_for(cur, HEARTBEAT_S) is None:
                # BUG-034 修复 #1：ping 事件带 "kind":"ping"，前端可准确过滤不污染动态栏
                _write_sse(('event: ping\ndata: {"kind":"ping","t":%d}\n\n' % int(time.time())).encode("utf-8"))
                self.wfile.flush()

    def _static(self, path):
        root = os.path.realpath(self.static_dir)
        rel = unquote(path)
        if rel in ("/", ""):
            rel = "/index.html"
        full = os.path.realpath(os.path.join(root, rel.lstrip("/")))
        if not full.startswith(root + os.sep) or not os.path.isfile(full):
            return self._send(404, b"not found", "text/plain; charset=utf-8", category="static")
        ext = os.path.splitext(full)[1].lower()
        ctype = _MIME.get(ext, "application/octet-stream")
        with open(full, "rb") as f:
            body = f.read()
        is_img = ext in (".webp", ".png", ".svg", ".ico")
        cat = "images" if is_img else "static"
        extra = {}
        # 图片与带哈希资源长期强缓存，省流量；index.html 禁缓存确保更新即时可见
        if is_img or "/assets/" in rel:
            extra["Cache-Control"] = "public, max-age=31536000, immutable"
        self._send(200, body, ctype, extra=extra, category=cat)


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
          deck_engine=None):
    """启动网页服务，返回 (服务对象, 后台线程)。"""
    handler = type("BoundHandler", (Handler,), {
        "store": store,
        "static_dir": static_dir,
        "maps": maps or {},
        "auth_db": auth_db,
        "ops": ops,
        "deck_engine": deck_engine if deck_engine is not None else DeckEngine(),
        "traffic": traffic if traffic is not None else TrafficMeter(),
        "cookie_secure": bool(cookie_secure),
    })
    httpd = Server((host, port), handler)
    thread = threading.Thread(target=httpd.serve_forever, kwargs={"poll_interval": 0.2}, daemon=True)
    thread.start()
    return httpd, thread


def load_maps(path=None):
    """地图代码 -> 中文名（网页上显示用）。没有这个文件就返回空。"""
    path = path or os.path.join(_ROOT, "data", "maps_pool.json")
    try:
        with open(path, "r", encoding="utf-8") as f:
            data = json.load(f)
        return {m["code"]: m.get("zh") or m.get("name") or m["code"]
                for m in data.get("maps", []) if m.get("code")}
    except (OSError, ValueError, KeyError, TypeError):
        return {}


# ---------------------------------------------------------------- 取数（过渡做法）
class ConfigSource(object):
    """按 config.json 里的服务器配置，向每台采集器的读接口取房间数据。"""

    def __init__(self, config_path):
        from agent_client import AgentClient
        with open(config_path, "r", encoding="utf-8") as f:
            cfg = json.load(f)
        self.clients = []
        for group in cfg.get("groups", []):
            name = group.get("name") or group.get("id") or "服务器"
            for srv in group.get("servers", []):
                self.clients.append((name, AgentClient(
                    srv.get("agent_url") or "", srv.get("agent_token") or "",
                    timeout=6.0, fingerprint=srv.get("agent_fingerprint") or "")))

    def fetch(self):
        sites, status = {}, {}

        def work(name, client):
            try:
                rooms, status[name] = self.fetch_site(name, client)
                if rooms is not None:
                    sites[name] = rooms
            except Exception:
                sites.pop(name, None)
                status[name] = {"ok": False, "error": "连不上这台服务器的采集器",
                                "latency_ms": None, "at": time.time()}

        threads = [threading.Thread(target=work, args=(name, client), daemon=True)
                   for name, client in self.clients]
        for t in threads:
            t.start()
        for t in threads:
            t.join()
        return sites, status

    @staticmethod
    def fetch_site(name, client):
        t0 = time.monotonic()
        try:
            containers = client._get("/servers").get("containers") or []
            rooms = []
            for container in sorted(containers):
                detail = client.room(container)
                if detail.get("ok") is False:
                    continue
                rooms.append(public_room(detail, name, name))
            return rooms, {"ok": True, "error": "", "rooms": len(rooms),
                           "latency_ms": int((time.monotonic() - t0) * 1000),
                           "at": time.time()}
        except Exception:
            return None, {"ok": False, "error": "连不上这台服务器的采集器",
                          "latency_ms": None, "at": time.time()}


class DemoSource(object):
    """假数据：不连服务器也能看界面和推送效果。"""

    def __init__(self):
        self.n = 0

    def fetch(self):
        self.n += 1
        names = ["alice", "bob", "carol", "dave", "erin"]
        count = 1 + (self.n // 3) % 6
        players = [{"id": str(i), "name": names[i % 5], "level": 10 + i, "elo": 1400 + 37 * i,
                    "division": 408, "coalition": 1 + i % 2, "ready": i % 2 == 0}
                   for i in range(count)]
        maps = ["_4x2_DarkStream_10vs10_CONQ", "_2x2_Hesse_1vs1_CONQ_DUEL"]
        rooms = []
        for c in range(1, 4):
            rooms.append({
                "id": "demo/warno-server%d" % c, "site": "演示", "container": "warno-server%d" % c,
                "name": "演示房间 %d" % c, "map": maps[(self.n // 8 + c) % 2], "phase": "等待玩家",
                "phase_key": "lobby", "running": True, "log_ok": True, "players_max": 20,
                "players_online": len(players) if c == 1 else 0, "source": "rcon",
                "checked_at": time.time(), "updated_at": time.time(),
                "players": players if c == 1 else [],
            })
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
            store.apply(sites, status)
        except Exception as e:
            sys.stderr.write("[取数] 出错：%s\n" % e)
        time.sleep(interval)


def main(argv=None):
    ap = argparse.ArgumentParser(description="WARNO 控制器网页版服务端 v2")
    ap.add_argument("--config", default=os.path.join(_ROOT, "config.json"))
    ap.add_argument("--port", type=int, default=8765)
    ap.add_argument("--bind", default="127.0.0.1")
    ap.add_argument("--interval", type=float, default=2.0, help="隔几秒取一次数")
    ap.add_argument("--demo", action="store_true", help="用假数据，不连服务器")
    ap.add_argument("--db", default="", help="启用 SQLite 认证与审计数据库路径（留空则本机免登录只读）")
    ap.add_argument("--secure-cookie", action="store_true", help="HTTPS 反代模式下开启 Secure Cookie")
    ap.add_argument("--open", action="store_true", help="启动后自动打开浏览器")
    a = ap.parse_args(argv)

    store = Store(rich_events=True)
    auth_db = _auth.AuthDB(a.db) if a.db else None
    ops = None
    if a.demo:
        from web.ops_bridge import DemoOpsBackend
        ops = DemoOpsBackend()
    static_dir = os.path.join(os.path.dirname(os.path.abspath(__file__)), "static")
    httpd, _ = serve(
        store, a.port, static_dir, maps=load_maps(), host=a.bind,
        auth_db=auth_db, ops=ops, cookie_secure=a.secure_cookie,
    )
    source = DemoSource() if a.demo else ConfigSource(a.config)
    threading.Thread(target=run_poller, args=(store, source, a.interval), daemon=True).start()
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
