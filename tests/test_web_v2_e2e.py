# -*- coding: utf-8 -*-
"""网页版服务端 v2 真实 HTTP / SSE 端到端集成与越权安全测试。

覆盖：
  1. BUG-034 全部 4 处 SSE/Store 修复（真实 socket 连线验证）。
  2. 登录态 Cookie（HttpOnly）、未登录拦截（401）、权限与房间级越权隔离（403）、禁用即吊销会话。
  3. 6 大核心运维接口 + 卡组保安自动全房复扫 + 实时推卡组 + RCON 密码脱敏与账号归属审计 + 流量计量。
"""

import http.client
import json
import os
import socket
import sys
import tempfile
import time
import unittest

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
if ROOT not in sys.path:
    sys.path.insert(0, ROOT)

import guardcore
from web import auth_db as A
from web import ops_bridge as O
from web import traffic as T
from web import warno_web as W


def _free_port():
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    port = s.getsockname()[1]
    s.close()
    return port


def _make_deck(div=408, cards=None):
    if cards is None:
        cards = [{"xp": 1, "uid": 93, "tid": 0}, {"xp": 2, "uid": 100, "tid": 0}]
    return guardcore.serialize_deck({
        "version": 3, "modded": 0, "division": div,
        "cards": cards, "xpW": 2, "unitW": 11, "tail": "000010",
    })


def _pub_room(container, players=(), running=True, log_ok=True, map_code="_4x2_DarkStream_10vs10_CONQ"):
    return {
        "id": "VPS1/" + container,
        "site": "VPS1",
        "container": container,
        "name": "Hanover " + container,
        "map": map_code,
        "phase": "等待玩家",
        "phase_key": "lobby",
        "running": running,
        "log_ok": log_ok,
        "players_max": 20,
        "players_online": len(players),
        "source": "log",
        "checked_at": 1000.0,
        "updated_at": 1000.0,
        "players": list(players),
    }


def _pub_player(pid, name, ready=False, division=408):
    return {"id": pid, "name": name, "level": 30, "elo": 1500,
            "division": division, "coalition": 1, "ready": ready}


class _Client(object):
    """极简带 Cookie 记忆的 HTTP 测试客户端。"""

    def __init__(self, port):
        self.port = port
        self.cookie = ""

    def req(self, method, path, body=None, headers=None):
        c = http.client.HTTPConnection("127.0.0.1", self.port, timeout=5)
        h = dict(headers or {})
        if self.cookie:
            h["Cookie"] = self.cookie
        raw = None
        if body is not None:
            raw = json.dumps(body, ensure_ascii=False).encode("utf-8")
            h["Content-Type"] = "application/json; charset=utf-8"
        c.request(method, path, body=raw, headers=h)
        r = c.getresponse()
        data = r.read()
        sc = r.getheader("Set-Cookie")
        if sc:
            self.cookie = sc.split(";", 1)[0]
        status = r.status
        rh = dict(r.getheaders())
        c.close()
        try:
            obj = json.loads(data.decode("utf-8"))
        except Exception:
            obj = data.decode("utf-8", "replace")
        return status, rh, obj


class TestWebV2EndToEnd(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.static = os.path.join(self.tmp.name, "static")
        os.makedirs(self.static, exist_ok=True)
        with open(os.path.join(self.static, "index.html"), "w", encoding="utf-8") as f:
            f.write("<html>WARNO v2</html>")

        self.db = A.AuthDB(os.path.join(self.tmp.name, "web.db"))
        self.db.ensure_user("2779304136", "OwnerSecret#1", role="superadmin", display_name="主管理员")
        self.db.ensure_user("273200529", "PartnerSecret#1", role="superadmin", display_name="合伙人")

        self.bad_deck = _make_deck(div=408, cards=[
            {"xp": 1, "uid": 93, "tid": 0},
            {"xp": 2, "uid": 100, "tid": 0},
        ])
        self.ops = O.DemoOpsBackend(initial_players={
            "warno-server1": [{"id": "1001", "name": "alice", "division": 408, "coalition": 1, "deck": self.bad_deck}],
            "warno-server2": [{"id": "2001", "name": "bob", "division": 408, "coalition": 1, "deck": self.bad_deck}],
        })
        # 确保单测不受本地 meta 差异影响，注入最小确定性元表
        self.ops.div_meta = {408: {"playable": True, "coal": 1}}
        self.ops.unit_names = {93: "BMP-2", 100: "T-80BV"}

        self.store = W.Store(rich_events=True)
        self.store.apply({
            "VPS1": [
                _pub_room("warno-server1", [_pub_player("1001", "alice")]),
                _pub_room("warno-server2", [_pub_player("2001", "bob")]),
            ]
        }, status={"VPS1": {"ok": True, "error": "", "rooms": 2, "latency_ms": 10, "at": 1000.0}})

        self.traffic = T.TrafficMeter()
        self.port = _free_port()
        self.httpd, _ = W.serve(
            self.store, self.port, static_dir=self.static,
            auth_db=self.db, ops=self.ops, traffic=self.traffic,
        )

    def tearDown(self):
        self.httpd.shutdown()
        self.httpd.server_close()
        self.db.close()
        self.tmp.cleanup()

    def test_auth_rbac_room_isolation_and_revocation(self):
        anon = _Client(self.port)
        # 未登录访问受保护接口必须 401
        for path in ("/api/hello", "/api/poll?since=0", "/api/admin/users"):
            st, _, _ = anon.req("GET", path)
            self.assertEqual(st, 401, path)
        st, _, _ = anon.req("POST", "/api/rooms/warno-server1/kick", {"player_id": "1001"})
        self.assertEqual(st, 401)
        # 最小 /api/health 仍可达且不泄露敏感字段
        st, _, h = anon.req("GET", "/api/health")
        self.assertEqual(st, 200)
        self.assertTrue(h["ok"])
        self.assertNotIn("containers", h)

        # 主管理员 2779304136 登录
        owner = _Client(self.port)
        st, hdrs, res = owner.req("POST", "/api/auth/login",
                                  {"username": "2779304136", "password": "OwnerSecret#1"})
        self.assertEqual(st, 200)
        self.assertEqual(res["user"]["role_label"], "超级管理员")
        self.assertIn("HttpOnly", hdrs.get("Set-Cookie", ""))

        # 创建一个仅限 warno-server1 的协管员
        st, _, created = owner.req("POST", "/api/admin/users", {
            "username": "helper1",
            "password": "HelperPass#1",
            "role": "moderator",
            "display_name": "一号房协管",
            "permissions": ["moderate", "guard"],
            "allowed_rooms": ["warno-server1"],
        })
        self.assertEqual(st, 201)
        self.assertEqual(created["user"]["role_label"], "协管员")

        # 协管员登录并测试严格越权隔离
        helper = _Client(self.port)
        st, _, _ = helper.req("POST", "/api/auth/login",
                              {"username": "helper1", "password": "HelperPass#1"})
        self.assertEqual(st, 200)

        # 看板快照只含 warno-server1，绝对看不到 warno-server2
        st, _, hello = helper.req("GET", "/api/hello")
        self.assertEqual(st, 200)
        containers = [r["container"] for r in hello["snapshot"]["sites"]["VPS1"]]
        self.assertEqual(containers, ["warno-server1"])

        # 允许在 1 号房踢人
        st, _, kick_ok = helper.req("POST", "/api/rooms/warno-server1/kick", {"player_id": "1001"})
        self.assertEqual(st, 200)
        self.assertTrue(kick_ok["ok"])

        # 越权：2 号房踢人 -> 403；1 号房封禁 -> 403；RCON -> 403；账号管理 -> 403
        self.assertEqual(helper.req("POST", "/api/rooms/warno-server2/kick", {"player_id": "2001"})[0], 403)
        self.assertEqual(helper.req("POST", "/api/rooms/warno-server1/ban", {"player_id": "1001", "hours": 1})[0], 403)
        self.assertEqual(helper.req("POST", "/api/rooms/warno-server1/rcon", {"command": "kick 1001"})[0], 403)
        self.assertEqual(helper.req("GET", "/api/admin/users")[0], 403)

        # 主管理员禁用 helper1 -> 其现有 Cookie 立刻失效（401）
        st, _, _ = owner.req("PATCH", "/api/admin/users/helper1", {"enabled": False})
        self.assertEqual(st, 200)
        self.assertEqual(helper.req("GET", "/api/hello")[0], 401)

    def test_ops_guard_autorescan_deckpush_audit_and_traffic(self):
        owner = _Client(self.port)
        owner.req("POST", "/api/auth/login",
                  {"username": "2779304136", "password": "OwnerSecret#1"})

        # 1. 游戏设置设密码：只发 RCON 不写 ini，且 RCON 历史与审计自动脱敏
        st, _, res = owner.req("POST", "/api/rooms/warno-server1/setting",
                               {"key": "Password", "value": "RoomPass999"})
        self.assertEqual(st, 200)
        self.assertFalse(res["persisted"])

        # 2. 开启卡组保安并禁用 93 (BMP-2) -> 自动全房复扫并把合规卡组推给 alice (1001)
        st, _, gres = owner.req("POST", "/api/rooms/warno-server1/guard", {
            "enabled": True,
            "banned": [{"id": 93, "name": "BMP-2"}],
        })
        self.assertEqual(st, 200)
        self.assertEqual(len(gres["rescan"]["pushed"]), 1)
        self.assertEqual(gres["rescan"]["pushed"][0]["player_id"], "1001")

        # 3. 实时卡组编辑推送
        edited = _make_deck(div=408, cards=[{"xp": 3, "uid": 100, "tid": 0}])
        st, _, dres = owner.req("POST", "/api/rooms/warno-server1/deck-push",
                                {"player_id": "1001", "deck_code": edited})
        self.assertEqual(st, 200)
        self.assertTrue(dres["ok"])

        # 4. 读取玩家当前卡组接口返回已更新的新卡组
        st, _, got = owner.req("GET", "/api/rooms/warno-server1/deck/1001")
        self.assertEqual(st, 200)
        self.assertEqual(got["deck_code"], edited)
        self.assertEqual(got["parsed"]["cards"][0]["xp"], 3)

        # 5. 检查 RCON 历史：归属账号=2779304136、房密明文可见、包含 guard 与 deck_edit 来源
        st, _, hist = owner.req("GET", "/api/admin/rcon-history?username=2779304136")
        self.assertEqual(st, 200)
        cmds = [it["command"] for it in hist["items"]]
        sources = {it["source"] for it in hist["items"]}
        self.assertIn("setsvar Password RoomPass999", cmds)
        self.assertTrue({"action", "guard", "deck_edit"}.issubset(sources))
        st, _, hello_res = owner.req("GET", "/api/hello")
        self.assertEqual(st, 200)
        self.assertEqual(hello_res["room_passwords"].get("warno-server1"), "RoomPass999")

        # 6. 检查流量计量已真实累计
        st, _, traf = owner.req("GET", "/api/admin/traffic")
        self.assertEqual(st, 200)
        self.assertGreater(traf["traffic"]["total_bytes"], 0)
        self.assertIn("2779304136", traf["traffic"]["by_user"])

    def test_bug034_all_four_sse_fixes_over_real_socket(self):
        # 1. Last-Event-ID 必须优先于 ?since=0（同时传两者时，只收 seq>1 的事件）
        owner = _Client(self.port)
        owner.req("POST", "/api/auth/login",
                  {"username": "2779304136", "password": "OwnerSecret#1"})
        # 产生 2 条事件（seq=1 player_update ready=True，seq=2 room_status log_ok=False）
        self.store.apply({
            "VPS1": [
                _pub_room("warno-server1", [_pub_player("1001", "alice", ready=True)]),
                _pub_room("warno-server2", [_pub_player("2001", "bob")]),
            ]
        })
        self.store.apply({
            "VPS1": [
                _pub_room("warno-server1", [_pub_player("1001", "alice", ready=True)], log_ok=False),
                _pub_room("warno-server2", [_pub_player("2001", "bob")]),
            ]
        })
        self.assertEqual(self.store.seq, 2)

        s = socket.create_connection(("127.0.0.1", self.port), timeout=3)
        req = (
            "GET /api/events?since=0 HTTP/1.1\r\n"
            "Host: 127.0.0.1\r\n"
            "Cookie: %s\r\n"
            "Last-Event-ID: 1\r\n\r\n" % owner.cookie
        ).encode()
        s.sendall(req)
        buf = b""
        while b"data:" not in buf:
            chunk = s.recv(4096)
            if not chunk:
                break
            buf += chunk
        s.close()
        text = buf.decode("utf-8", "replace")
        self.assertIn("x-accel-buffering: no", text.lower())
        self.assertIn("event: room_status", text)
        self.assertNotIn("event: player_update", text)

        # 2. ping 事件 data JSON 必须包含 "kind":"ping"
        old_hb = W.HEARTBEAT_S
        W.HEARTBEAT_S = 0.2
        try:
            s = socket.create_connection(("127.0.0.1", self.port), timeout=3)
            s.sendall((
                "GET /api/events?since=2 HTTP/1.1\r\n"
                "Host: 127.0.0.1\r\n"
                "Cookie: %s\r\n\r\n" % owner.cookie
            ).encode())
            buf = b""
            end = time.monotonic() + 2
            while time.monotonic() < end and b"event: ping" not in buf:
                buf += s.recv(4096)
            s.close()
        finally:
            W.HEARTBEAT_S = old_hb
        ping_line = [ln for ln in buf.decode("utf-8", "replace").splitlines() if ln.startswith("data:")][-1]
        ping_obj = json.loads(ping_line[len("data:"):].strip())
        self.assertEqual(ping_obj.get("kind"), "ping")

        # 3. snapshot 事件 data JSON 必须包含 {"kind":"snapshot", "seq":..., "snapshot":{...}}
        tiny = W.Store(ring_size=1, rich_events=True)
        tiny.apply({"VPS1": [_pub_room("warno-server1", [_pub_player("1", "a")])]})
        tiny.apply({"VPS1": [_pub_room("warno-server1", [_pub_player("1", "a"), _pub_player("2", "b")])]})
        tiny.apply({"VPS1": [_pub_room("warno-server1", [_pub_player("1", "a"), _pub_player("2", "b"), _pub_player("3", "c")])]})
        p2 = _free_port()
        h2, _ = W.serve(tiny, p2, static_dir=self.static)
        try:
            s = socket.create_connection(("127.0.0.1", p2), timeout=3)
            s.sendall(b"GET /api/events?since=0 HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
            buf = b""
            while b"data:" not in buf:
                buf += s.recv(4096)
            s.close()
        finally:
            h2.shutdown()
            h2.server_close()
        snap_line = [ln for ln in buf.decode("utf-8", "replace").splitlines() if ln.startswith("data:")][0]
        snap_obj = json.loads(snap_line[len("data:"):].strip())
        self.assertEqual(snap_obj.get("kind"), "snapshot")
        self.assertEqual(snap_obj.get("seq"), 2)
        self.assertIn("sites", snap_obj.get("snapshot", {}))

    def test_room_rcon_history_and_live_rcon_log_permission_filter(self):
        owner = _Client(self.port)
        owner.req("POST", "/api/auth/login",
                  {"username": "2779304136", "password": "OwnerSecret#1"})

        # 1. 依次触发 4 个一键操作，原始 RCON 指令必须全量落库
        st, _, _ = owner.req("POST", "/api/rooms/warno-server1/kick", {"player_id": "1001"})
        self.assertEqual(st, 200)
        st, _, _ = owner.req("POST", "/api/rooms/warno-server1/switch-side",
                             {"player_id": "1001", "alliance": 1})
        self.assertEqual(st, 200)
        st, _, _ = owner.req("POST", "/api/rooms/warno-server1/map",
                             {"map": "_2x2_Hesse_2vs2_CONQ"})
        self.assertEqual(st, 200)
        st, _, _ = owner.req("POST", "/api/rooms/warno-server1/setting",
                             {"key": "WarmupCountdown", "value": 15})
        self.assertEqual(st, 200)

        # 2. 房间级 RCON 历史接口返回完整原始指令，且来源为 action
        st, _, hist = owner.req("GET", "/api/rooms/warno-server1/rcon-history?limit=20")
        self.assertEqual(st, 200)
        cmds = [it["command"] for it in hist["items"]]
        self.assertIn("kick 1001", cmds)
        self.assertIn("setpvar 1001 PlayerAlliance 1", cmds)
        self.assertIn("setsvar Map _2x2_Hesse_2vs2_CONQ", cmds)
        self.assertIn("setsvar WarmupCountdown 15", cmds)
        self.assertTrue(
            all(it["source"] == "action" for it in hist["items"]),
            "一键操作来源必须都是 action",
        )

        # 3. 仅带 view 权限的观察员：历史接口 403，且实时事件里绝不能出现 rcon_log
        st, _, _ = owner.req("POST", "/api/admin/users", {
            "username": "viewer_rcon_test",
            "password": "ViewerRcon#1",
            "role": "viewer",
            "permissions": ["view"],
            "allowed_rooms": ["*"],
        })
        self.assertEqual(st, 201)
        viewer = _Client(self.port)
        st, _, _ = viewer.req("POST", "/api/auth/login",
                              {"username": "viewer_rcon_test", "password": "ViewerRcon#1"})
        self.assertEqual(st, 200)

        st, _, _ = viewer.req("GET", "/api/rooms/warno-server1/rcon-history")
        self.assertEqual(st, 403)

        st, _, vpoll = viewer.req("GET", "/api/poll?since=0")
        self.assertEqual(st, 200)
        self.assertFalse(
            any(e.get("kind") == "rcon_log" for e in vpoll.get("events") or []),
            "观察员绝不能收到 rcon_log 实时事件",
        )

        # 4. 超管轮询必须收到带 command / source / reply 的 rcon_log 事件
        st, _, opoll = owner.req("GET", "/api/poll?since=0")
        self.assertEqual(st, 200)
        rcon_evs = [e for e in (opoll.get("events") or []) if e.get("kind") == "rcon_log"]
        self.assertTrue(rcon_evs, "超管必须收到 rcon_log 实时事件")
        for e in rcon_evs:
            self.assertTrue(e.get("command"))
            self.assertTrue(e.get("source"))
            self.assertIn("reply", e)

    def test_meta_endpoints_and_atomic_data_sync(self):
        import base64
        import hashlib
        import shutil
        from web.deck_engine import DeckEngine

        sync_root = os.path.join(self.tmp.name, "sync_root")
        meta_dir = os.path.join(sync_root, "meta")
        data_dir = os.path.join(sync_root, "data")
        img_dir = os.path.join(sync_root, "web", "images")
        os.makedirs(meta_dir, exist_ok=True)
        os.makedirs(data_dir, exist_ok=True)
        os.makedirs(os.path.join(img_dir, "units"), exist_ok=True)

        # 复制真实 meta 作为初始态，避免影响仓库真实目录
        real_meta = os.path.join(ROOT, "meta")
        for fn in os.listdir(real_meta):
            if fn.endswith(".json"):
                shutil.copy2(os.path.join(real_meta, fn), os.path.join(meta_dir, fn))
        with open(os.path.join(data_dir, "maps_pool.json"), "w", encoding="utf-8") as f:
            json.dump({"version": 1, "maps": [{"code": "_test_map", "name": "TEST", "zh": "测试图", "mode": "CONQ"}]}, f)

        store2 = W.Store(rich_events=True)
        eng2 = DeckEngine(meta_dir=meta_dir)
        port2 = _free_port()
        h2, _ = W.serve(
            store2, port2, static_dir=self.static,
            auth_db=self.db, ops=self.ops, deck_engine=eng2,
            images_dir=img_dir, data_root=sync_root,
            maps_list=W.load_maps_list(os.path.join(data_dir, "maps_pool.json")),
        )
        try:
            owner = _Client(port2)
            owner.req("POST", "/api/auth/login", {"username": "2779304136", "password": "OwnerSecret#1"})
            owner.req("POST", "/api/admin/users", {
                "username": "viewer_sync",
                "password": "ViewerPass#1",
                "role": "viewer",
                "permissions": ["view"],
                "allowed_rooms": ["*"],
            })
            viewer = _Client(port2)
            viewer.req("POST", "/api/auth/login", {"username": "viewer_sync", "password": "ViewerPass#1"})

            # 1. /api/meta/units 与 /api/meta/maps 可读
            st, _, ures = owner.req("GET", "/api/meta/units")
            self.assertEqual(st, 200)
            self.assertGreater(len(ures["units"]), 100)
            st, _, mres = owner.req("GET", "/api/meta/maps")
            self.assertEqual(st, 200)
            self.assertEqual(mres["maps"][0]["zh"], "测试图")

            # 2. 非超管调用 data-sync 必须 403
            st, _, _ = viewer.req("POST", "/api/admin/data-sync", {"action": "begin"})
            self.assertEqual(st, 403)

            # 3. begin -> upload 校验 SHA-256（错误哈希被拒绝）-> 正确哈希上传 -> commit
            st, _, bres = owner.req("POST", "/api/admin/data-sync", {"action": "begin"})
            self.assertEqual(st, 200)
            tx_id = bres["tx_id"]

            new_maps = json.dumps({"version": 2, "maps": [{"code": "_new_map", "name": "NEW", "zh": "新图", "mode": "CONQ"}]}, ensure_ascii=False).encode("utf-8")
            bad_st, _, _ = owner.req("POST", "/api/admin/data-sync", {
                "action": "upload",
                "tx_id": tx_id,
                "files": [{
                    "path": "data/maps_pool.json",
                    "sha256": "0" * 64,
                    "content_b64": base64.b64encode(new_maps).decode("ascii"),
                }],
            })
            self.assertEqual(bad_st, 400)

            good_sha = hashlib.sha256(new_maps).hexdigest()
            fake_webp = b"RIFF\x00\x00\x00\x00WEBP"
            webp_sha = hashlib.sha256(fake_webp).hexdigest()
            st, _, ures2 = owner.req("POST", "/api/admin/data-sync", {
                "action": "upload",
                "tx_id": tx_id,
                "files": [
                    {
                        "path": "data/maps_pool.json",
                        "sha256": good_sha,
                        "content_b64": base64.b64encode(new_maps).decode("ascii"),
                    },
                    {
                        "path": "images/units/99999.webp",
                        "sha256": webp_sha,
                        "content_b64": base64.b64encode(fake_webp).decode("ascii"),
                    },
                ],
            })
            self.assertEqual(st, 200)
            self.assertEqual(ures2["written"], 2)

            st, _, cres = owner.req("POST", "/api/admin/data-sync", {
                "action": "commit",
                "tx_id": tx_id,
                "data_version": "r999999-test1234",
                "full": False,
            })
            self.assertEqual(st, 200)
            self.assertEqual(cres["data_version"], "r999999-test1234")
            self.assertEqual(store2.data_version, "r999999-test1234")
            self.assertTrue(os.path.isfile(os.path.join(img_dir, "units", "99999.webp")))

            # 热重载后 /api/meta/maps 立即返回新地图
            st, _, mres2 = owner.req("GET", "/api/meta/maps")
            self.assertEqual(st, 200)
            self.assertEqual(mres2["maps"][0]["zh"], "新图")

            # SSE 事件队列已广播 data_version
            evs, _ = store2.events_after(0)
            self.assertTrue(any(e["kind"] == "data_version" and e["data_version"] == "r999999-test1234" for e in evs))
        finally:
            h2.shutdown()
            h2.server_close()

    def test_parity_steam_original_name_ban_sync_and_details(self):
        owner = _Client(self.port)
        owner.req("POST", "/api/auth/login",
                  {"username": "2779304136", "password": "OwnerSecret#1"})

        # 1. 注入带 steam_id 与 original_name 的在线玩家，验证 /api/hello 透传与原名锁定
        self.store.apply({
            "VPS1": [
                _pub_room("warno-server1", [
                    {"id": "5001", "name": "InitName", "steam_id": "76561198000050001",
                     "level": 30, "elo": 1600, "division": 408, "coalition": 0, "ready": True, "hits": 0},
                ]),
                _pub_room("warno-server2", []),
            ]
        })
        # 模拟改名后再次上报（采集器未带 original_name 时后端也必须保持原名）
        self.store.apply({
            "VPS1": [
                _pub_room("warno-server1", [
                    {"id": "5001", "name": "NewAlias", "steam_id": "",
                     "level": 30, "elo": 1600, "division": 408, "coalition": 0, "ready": True, "hits": 0},
                ]),
                _pub_room("warno-server2", []),
            ]
        })
        st, _, hello = owner.req("GET", "/api/hello")
        self.assertEqual(st, 200)
        p5001 = hello["snapshot"]["sites"]["VPS1"][0]["players"][0]
        self.assertEqual(p5001["name"], "NewAlias")
        self.assertEqual(p5001["original_name"], "InitName")
        self.assertEqual(p5001["steam_id"], "76561198000050001")

        # 2. 单独封禁仅发 1 房，不串到 2 房；全服封禁发全房 RCON 且写入 ban_records
        st, _, b1 = owner.req("POST", "/api/rooms/warno-server1/ban", {
            "player_id": "5001",
            "hours": 48,
            "rooms": ["warno-server1", "warno-server2"],
            "reason": "测试多房封禁",
            "scope": "global",
            "merge_all": False,
        })
        self.assertEqual(st, 200)
        self.assertEqual(len(b1["rcon_results"]), 2)

        # 读取封禁名单带出原名、SteamID、理由、操作人
        st, _, bans_res = owner.req("GET", "/api/rooms/warno-server1/bans")
        self.assertEqual(st, 200)
        self.assertIn("5001", bans_res["bans"])
        det = bans_res["details"]["5001"]
        self.assertEqual(det["original_name"], "InitName")
        self.assertEqual(det["steam_id"], "76561198000050001")
        self.assertEqual(det["reason"], "测试多房封禁")
        self.assertEqual(det["banned_by"], "2779304136")

        # 3. 构造各房脏封禁（含过期、int32 溢出与差异），验证 /ban-sync 清洗合并全量重写
        self.ops.bans["warno-server1"]["8001"] = "1000000000"       # 已过期
        self.ops.bans["warno-server2"]["8002"] = "9999999999"       # int32 溢出
        st, _, sres = owner.req("POST", "/api/rooms/warno-server1/ban-sync", {
            "rooms": ["warno-server1", "warno-server2"],
            "merge_all": True,
        })
        self.assertEqual(st, 200)
        p = sres["persist"]
        self.assertEqual(p["expired_pruned"], 1)
        self.assertEqual(p["clamped_overflow"], 1)
        self.assertNotIn("8001", self.ops.bans["warno-server1"])
        self.assertEqual(self.ops.bans["warno-server1"]["8002"], "2147483647")
        self.assertEqual(self.ops.bans["warno-server2"]["5001"], self.ops.bans["warno-server1"]["5001"])

        # 4. 房密写入 SQLite 后，新起 Store + serve() 重启仍可预热明文房密
        st, _, _ = owner.req("POST", "/api/rooms/warno-server1/setting", {
            "key": "Password", "value": "PersistPw88"
        })
        self.assertEqual(st, 200)
        store3 = W.Store(rich_events=True)
        port3 = _free_port()
        h3, _ = W.serve(store3, port3, static_dir=self.static, auth_db=self.db, ops=self.ops)
        try:
            self.assertEqual(store3.get_room_passwords().get("warno-server1"), "PersistPw88")
        finally:
            h3.shutdown()
            h3.server_close()

    def test_agent_original_name_and_op_ban_sync_isolation(self):
        import agent.warno_agent as ag
        st = ag.State("warno-server1")
        ag.parse_line(st, 'Client 101 variable PlayerName set to "FirstNick"')
        ag.parse_line(st, 'Client 101 variable PlayerName set to "ChangedNick"')
        p = st.player("101")
        self.assertEqual(p["original_name"], "FirstNick")
        self.assertEqual(p["name"], "ChangedNick")

        # 测试 op_ban_sync 注释剥离 + 过期清理 + int32 钳制 + 单房隔离
        base = os.path.join(self.tmp.name, "agent_ban_test")
        for rm in ("warno-server1", "warno-server2"):
            os.makedirs(os.path.join(base, rm, "settings"), exist_ok=True)
        f1 = os.path.join(base, "warno-server1", "settings", "banned_clients.ini")
        f2 = os.path.join(base, "warno-server2", "settings", "banned_clients.ini")
        with open(f1, "w", encoding="utf-8-sig") as f:
            f.write("[bans]\n# bad comment\n\t111 = 1000\n\t222 = 9999999999\n")
        with open(f2, "w", encoding="utf-8-sig") as f:
            f.write("[bans]\n\t333 = 2000000000\n")

        old_dir = ag.settings_dir
        ag.settings_dir = lambda rm: os.path.join(base, rm, "settings")
        try:
            # merge_all=False 时仅各自清洗，不串房
            res_iso = ag.op_ban_sync(["warno-server1", "warno-server2"], merge_all=False)
            self.assertTrue(res_iso["ok"])
            self.assertEqual(res_iso["expired_pruned"], 1)
            self.assertEqual(res_iso["clamped_overflow"], 1)
            self.assertEqual(res_iso["comments_stripped"], 1)
            with open(f1, "r", encoding="utf-8-sig") as f:
                c1 = f.read()
            self.assertNotIn("#", c1)
            self.assertIn("222 = 2147483647", c1)
            self.assertNotIn("333", c1)

            # merge_all=True 时全服合并对齐
            res_all = ag.op_ban_sync(["warno-server1", "warno-server2"], merge_all=True)
            self.assertTrue(res_all["ok"])
            self.assertEqual(res_all["total_bans"], 2)
            with open(f1, "r", encoding="utf-8-sig") as f:
                m1 = f.read()
            with open(f2, "r", encoding="utf-8-sig") as f:
                m2 = f.read()
            self.assertEqual(m1, m2)
            self.assertIn("222 = 2147483647", m1)
            self.assertIn("333 = 2000000000", m1)
        finally:
            ag.settings_dir = old_dir

    def test_self_service_change_password_e2e(self):
        # 1. 创建普通观察员账号并用两台设备同时登录
        self.db.create_user("viewer1", "InitPass#1", role="viewer")
        dev1 = _Client(self.port)
        dev2 = _Client(self.port)
        st1, _, _ = dev1.req("POST", "/api/auth/login", {"username": "viewer1", "password": "InitPass#1"})
        st2, _, _ = dev2.req("POST", "/api/auth/login", {"username": "viewer1", "password": "InitPass#1"})
        self.assertEqual((st1, st2), (200, 200))

        # 2. 旧密码错误返回 400（绝不返回 401 以免误踢当前登录态）
        st_bad, _, body_bad = dev1.req("POST", "/api/auth/change-password", {
            "old_password": "WrongPassword",
            "new_password": "NewPass#999",
        })
        self.assertEqual(st_bad, 400)
        self.assertFalse(body_bad["ok"])

        # 3. 正确改密：当前设备继续有效，另一台设备会话被吊销
        st_ok, _, body_ok = dev1.req("POST", "/api/auth/change-password", {
            "old_password": "InitPass#1",
            "new_password": "NewPass#999",
        })
        self.assertEqual(st_ok, 200)
        self.assertTrue(body_ok["ok"])
        self.assertEqual(body_ok["revoked_other_sessions"], 1)

        st_d1, _, _ = dev1.req("GET", "/api/hello")
        st_d2, _, _ = dev2.req("GET", "/api/hello")
        self.assertEqual(st_d1, 200)
        self.assertEqual(st_d2, 401)

        # 4. 审计日志有记录且绝不泄露明文密码
        logs = self.db.query_audit(username="viewer1", limit=10)
        cp_logs = [x for x in logs if x["action"] == "change_password" and x["ok"]]
        self.assertTrue(cp_logs)
        raw_dump = json.dumps(logs, ensure_ascii=False)
        self.assertNotIn("InitPass#1", raw_dump)
        self.assertNotIn("NewPass#999", raw_dump)

    def test_agent_hybrid_roster_self_heal_and_coalition_fusion(self):
        import importlib.util
        agent_path = os.path.join(ROOT, "agent", "warno_agent.py")
        spec = importlib.util.spec_from_file_location("warno_agent_sync_test", agent_path)
        ag = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(ag)

        # 1. 默认 ROSTER_SOURCE 应为 hybrid（0.2s 日志实时 + RCON 自愈）
        self.assertEqual(ag.roster_source_from_env({}), "hybrid")
        self.assertEqual(ag.roster_source_from_env({"WARNO_ROSTER_SOURCE": "rcon"}), "rcon")
        self.assertEqual(ag.roster_source_from_env({"WARNO_ROSTER_SOURCE": "log"}), "log")

        st = ag.State("warno-server1")
        st.rcon_online = [("100", "SeededOne")]
        ag.seed_roster(st)
        on, src = st.online_view()
        self.assertEqual(src, "hybrid")
        self.assertEqual([p["id"] for p in on], ["100"])

        # 2. 日志实时进出无需等待 60s RCON 轮询即可立刻生效，且离房重置 ready
        ag.parse_line(st, 'Client added in session (EugNetId : 200, UserSessionId : 1, IP : 1.2.3.4:5555)')
        ag.parse_line(st, 'Client 200 variable PlayerReady set to "1"')
        on2, _ = st.online_view()
        self.assertEqual(sorted(p["id"] for p in on2), ["100", "200"])
        self.assertTrue(st.player("200")["ready"])

        ag.parse_line(st, 'Disconnecting client 200 with IP 1.2.3.4:5555 (reason : 21)')
        on3, _ = st.online_view()
        self.assertEqual([p["id"] for p in on3], ["100"])
        self.assertFalse(st.player("200")["ready"])

        # 3. BUG-032 + 自动纠偏：RCON 与日志连续两轮不一致才自愈（幽灵清离线、漏进补在线）
        st.rcon_online = [("300", "MissedByLog")]  # 100 已成幽灵，300 日志漏了 join
        self.assertEqual(ag.reconcile(st), [])     # 第 1 轮防抖：不动
        self.assertEqual(st.roster_mismatches, 0)
        healed = ag.reconcile(st)                  # 第 2 轮确认：计入漂移并自动纠偏
        self.assertEqual(healed, ["100", "300"])
        self.assertEqual(st.roster_mismatches, 1)
        on4, _ = st.online_view()
        self.assertEqual([(p["id"], p["name"], p["online"]) for p in on4],
                         [("300", "MissedByLog", True)])

        # 4. 阵营融合：师属基准 + 管理员跳边(PlayerAlliance)立即切边 + 新卡组覆盖旧值
        old_div_meta = ag.DIV_META
        ag.DIV_META = {
            10: {"playable": True, "coal": 0},   # NATO
            408: {"playable": True, "coal": 1},  # PACT
        }
        try:
            nato_deck = _make_deck(div=10, cards=[{"xp": 1, "uid": 100, "tid": 0}])
            pact_deck = _make_deck(div=408, cards=[{"xp": 1, "uid": 100, "tid": 0}])

            # t=100 选北约师 → 阵营=0
            ag.parse_line(st, 'Client 300 variable PlayerDeckContent set to "%s"' % nato_deck,
                          ts="2026-12-13T10:00:00Z")
            self.assertEqual(st.player("300")["coalition"], 0)
            self.assertEqual(st.player("300")["division"], 10)

            # t=105 管理员点跳边到华约（玩家还没换卡组）→ 立刻变 1
            ag.parse_line(st, 'Client 300 variable PlayerAlliance set to "1"',
                          ts="2026-12-13T10:00:05Z")
            self.assertEqual(st.player("300")["coalition"], 1)

            # t=110 玩家切回北约师卡组（游戏不打 PlayerAlliance=0）→ 新卡组覆盖旧 alliance，变 0
            ag.parse_line(st, 'Client 300 variable PlayerDeckContent set to "%s"' % nato_deck,
                          ts="2026-12-13T10:00:10Z")
            self.assertEqual(st.player("300")["coalition"], 0)

            # t=102 乱序/更早的 PlayerAlliance=1 不能覆盖 t=110 的新卡组
            ag.parse_line(st, 'Client 300 variable PlayerAlliance set to "1"',
                          ts="2026-12-13T10:00:02Z")
            self.assertEqual(st.player("300")["coalition"], 0)

            # t=120 换华约师卡组 → 变 1
            ag.parse_line(st, 'Client 300 variable PlayerDeckContent set to "%s"' % pact_deck,
                          ts="2026-12-13T10:00:20Z")
            self.assertEqual(st.player("300")["coalition"], 1)
            self.assertEqual(st.player("300")["division"], 408)
        finally:
            ag.DIV_META = old_div_meta

    def test_health_hardening_seq_reset_sse_revoke_ban_snap_and_cross_node_merge(self):
        # 1. 服务端重启（since > store.seq）必须返回 complete=False 触发全量快照自愈
        evs, complete = self.store.events_after(999999)
        self.assertFalse(complete)
        self.assertEqual(evs, [])

        # 2. 封禁前先抓在线玩家快照：ban 踢出后 ban_records 仍应保留原名与 steam_id
        owner = _Client(self.port)
        owner.req("POST", "/api/auth/login", {"username": "2779304136", "password": "OwnerSecret#1"})
        self.ops.set_room_players("warno-server1", [
            {"id": "5555", "name": "TempNick", "original_name": "TrueOrigin", "steam64": "76561198000055555",
             "division": 408, "coalition": 1, "deck": self.bad_deck},
        ])
        st_ban, _, body_ban = owner.req("POST", "/api/rooms/warno-server1/ban", {
            "player_id": "5555", "hours": 12, "rooms": ["warno-server1"], "reason": "恶意TK",
        })
        self.assertEqual(st_ban, 200)
        self.assertTrue(body_ban["ok"])
        recs = self.db.get_ban_records(["5555"])
        self.assertEqual(recs["5555"]["original_name"], "TrueOrigin")
        self.assertEqual(recs["5555"]["steam_id"], "76561198000055555")

        # 3. 改密连续输错 5 次触发 429 防爆破锁定
        self.db.create_user("cp_user", "GoodPass#1", role="viewer")
        cu = _Client(self.port)
        cu.req("POST", "/api/auth/login", {"username": "cp_user", "password": "GoodPass#1"})
        for _ in range(5):
            st_try, _, _ = cu.req("POST", "/api/auth/change-password", {
                "old_password": "BadPassword", "new_password": "NewPass#123",
            })
            self.assertEqual(st_try, 400)
        st_lock, _, _ = cu.req("POST", "/api/auth/change-password", {
            "old_password": "GoodPass#1", "new_password": "NewPass#123",
        })
        self.assertEqual(st_lock, 429)

        # 4. SSE 长连接中途会话被吊销后立即推 auth_revoked 并断开
        self.db.create_user("sse_drop", "DropPass#1", role="viewer")
        sd = _Client(self.port)
        st_sd, _, _ = sd.req("POST", "/api/auth/login", {"username": "sse_drop", "password": "DropPass#1"})
        self.assertEqual(st_sd, 200)
        old_hb = W.HEARTBEAT_S
        W.HEARTBEAT_S = 0.2
        try:
            s = socket.create_connection(("127.0.0.1", self.port), timeout=3)
            s.sendall((
                "GET /api/events?since=%d HTTP/1.1\r\nHost: 127.0.0.1\r\nCookie: %s\r\n\r\n"
                % (self.store.seq, sd.cookie)
            ).encode())
            buf = b""
            # 等待握手后立刻吊销账号会话
            while b": connected" not in buf:
                chunk = s.recv(4096)
                if not chunk:
                    break
                buf += chunk
            self.db.revoke_user_sessions("sse_drop")
            # 触发一个新事件唤醒 SSE
            self.store.emit_custom("guard_update", room="warno-server1", enabled=False, banned=[])
            end = time.monotonic() + 2.0
            while time.monotonic() < end and b"auth_revoked" not in buf:
                chunk = s.recv(4096)
                if not chunk:
                    break
                buf += chunk
            s.close()
        finally:
            W.HEARTBEAT_S = old_hb
        self.assertIn(b"event: auth_revoked", buf)

        # 5. 多节点 AgentClientOpsBackend 跨机全服合并封禁
        future_ts = int(time.time()) + 72000

        class _MockNode(object):
            def __init__(self, initial):
                self.data = dict(initial)

            def bans(self, rm):
                return {"ok": True, "bans": dict(self.data)}

            def ban_sync(self, rms, add_ids=None, hours=24, remove_ids=None, merge_all=True):
                end = int(time.time()) + int(hours * 3600)
                for pid in (add_ids or []):
                    self.data[str(pid)] = str(max(int(self.data.get(str(pid), 0)), end))
                for pid in (remove_ids or []):
                    self.data.pop(str(pid), None)
                return {"ok": True, "total_bans": len(self.data), "results": {r: "ok" for r in rms}}

        n1 = _MockNode({"111": str(future_ts)})
        n3 = _MockNode({"333": str(future_ts)})
        backend = O.AgentClientOpsBackend(lambda rm: n1 if rm == "vps1-r1" else n3)
        res = backend.ban_sync_persist(["vps1-r1", "vps3-r1"], merge_all=True)
        self.assertTrue(res["ok"])
        self.assertIn("333", n1.data)
        self.assertIn("111", n3.data)

    def test_phase3_snapshots_rollback_agent_version_cf_ip_and_etag(self):
        owner = _Client(self.port)
        st, _, _ = owner.req("POST", "/api/auth/login",
                             {"username": "2779304136", "password": "OwnerSecret#1"})
        self.assertEqual(st, 200)

        # 1. 保安修改自动拍快照 + 一键回滚
        st, _, _ = owner.req("POST", "/api/rooms/warno-server1/guard", {
            "enabled": True, "banned": [{"id": 93, "name": "BMP-2"}],
        })
        self.assertEqual(st, 200)
        st, _, _ = owner.req("POST", "/api/rooms/warno-server1/guard", {
            "enabled": False, "banned": [],
        })
        self.assertEqual(st, 200)
        st, _, snaps = owner.req("GET", "/api/admin/snapshots?scope=guard")
        self.assertEqual(st, 200)
        # 找到保留着 BMP-2 的自动快照并回滚
        hit_snap = next(s for s in snaps["items"] if s["payload"].get("enabled") is True)
        st, _, rb = owner.req("POST", "/api/admin/snapshots/%d/rollback" % hit_snap["id"], {})
        self.assertEqual(st, 200)
        self.assertTrue(rb["ok"])
        g_after = self.ops.get_guard("warno-server1")
        self.assertTrue(g_after["enabled"])
        self.assertEqual([b["id"] for b in g_after["banned"]], [93])

        # 2. 地图轮换池手动快照 + 修改 + 一键回滚
        st, _, _ = owner.req("POST", "/api/rooms/warno-server1/rotation", {
            "maps": ["_2x2_Hesse_2vs2_CONQ"],
        })
        self.assertEqual(st, 200)
        st, _, msnap = owner.req("POST", "/api/admin/snapshots", {
            "scope": "rotation", "room": "warno-server1", "label": "周末赛事基线",
        })
        self.assertEqual(st, 201)
        st, _, _ = owner.req("POST", "/api/rooms/warno-server1/rotation", {
            "maps": ["_4x2_DarkStream_10vs10_CONQ"],
        })
        self.assertEqual(st, 200)
        st, _, _ = owner.req("POST", "/api/admin/snapshots/%d/rollback" % msnap["snapshot"]["id"], {})
        self.assertEqual(st, 200)
        self.assertEqual(self.ops.get_rotation("warno-server1")["maps"], ["_2x2_Hesse_2vs2_CONQ"])

        # 3. 账号权限快照 + 改权限 + 一键回滚（且绝不泄露密码哈希）
        st, _, _ = owner.req("POST", "/api/admin/users", {
            "username": "rb_mod", "password": "ModPass#123", "role": "moderator",
            "permissions": ["view", "moderate"], "allowed_rooms": ["warno-server1"],
        })
        self.assertEqual(st, 201)
        st, _, usnap = owner.req("POST", "/api/admin/snapshots", {
            "scope": "users", "label": "协管权限基线",
        })
        self.assertEqual(st, 201)
        self.assertNotIn("pw_hash", json.dumps(usnap))
        # 修改 rb_mod 权限并新建一个额外账号
        st, _, _ = owner.req("PATCH", "/api/admin/users/rb_mod", {
            "role": "viewer", "permissions": ["view"],
        })
        self.assertEqual(st, 200)
        st, _, _ = owner.req("POST", "/api/admin/users", {
            "username": "extra_u", "password": "ExtraPass#1", "role": "viewer",
            "permissions": ["view"], "allowed_rooms": ["*"],
        })
        self.assertEqual(st, 201)
        # 回滚到 usnap：rb_mod 恢复 moderator，extra_u 被自动停用，当前超管仍启用
        st, _, _ = owner.req("POST", "/api/admin/snapshots/%d/rollback" % usnap["snapshot"]["id"], {})
        self.assertEqual(st, 200)
        self.assertEqual(self.db.get_user("rb_mod")["role"], "moderator")
        self.assertFalse(self.db.get_user("extra_u")["enabled"])
        self.assertTrue(self.db.get_user("2779304136")["enabled"])

        # 4. 采集器版本握手告警逻辑（0.2.4 起支持地图池映射，旧版本提示升级）
        self.assertEqual(W._agent_version_warning(W.REC_AGENT_VERSION), "")
        self.assertIn("推荐升级", W._agent_version_warning("0.2.1"))
        self.assertIn("推荐升级", W._agent_version_warning("0.1.5"))
        self.assertIn("过旧", W._agent_version_warning("0.0.9"))

        # 5. Cloudflare CF-Connecting-IP 真实 IP 提取（本机回环信任）+ 静态资源 ETag 304
        conn = http.client.HTTPConnection("127.0.0.1", self.port, timeout=3)
        conn.request("POST", "/api/rooms/warno-server1/kick",
                     body=json.dumps({"player_id": "1001"}).encode("utf-8"),
                     headers={"Cookie": owner.cookie, "Content-Type": "application/json",
                              "CF-Connecting-IP": "203.0.113.77"})
        resp = conn.getresponse()
        resp.read()
        self.assertEqual(resp.status, 200)
        audit_rows = self.db.query_audit(action="kick", limit=5)
        self.assertEqual(audit_rows[0]["ip"], "203.0.113.77")

        # 静态 assets 强缓存 + ETag + 304
        os.makedirs(os.path.join(self.static, "assets"), exist_ok=True)
        with open(os.path.join(self.static, "assets", "app.js"), "wb") as f:
            f.write(b"console.log('v3');")
        conn.request("GET", "/assets/app.js")
        r1 = conn.getresponse()
        r1.read()
        self.assertEqual(r1.status, 200)
        etag = r1.getheader("ETag")
        self.assertTrue(etag)
        self.assertIn("immutable", r1.getheader("Cache-Control") or "")
        conn.request("GET", "/assets/app.js", headers={"If-None-Match": etag})
        r2 = conn.getresponse()
        b2 = r2.read()
        self.assertEqual(r2.status, 304)
        self.assertEqual(b2, b"")
        conn.close()

    def test_bug042_rotation_get_and_stale_expect_conflict(self):
        """网页端必须能读到服务器真实轮换池，且旧页面不能覆盖新配置。"""
        owner = _Client(self.port)
        st, _, _ = owner.req("POST", "/api/auth/login",
                             {"username": "2779304136", "password": "OwnerSecret#1"})
        self.assertEqual(st, 200)

        # 未登录不能读轮换池
        anon = _Client(self.port)
        st, _, _ = anon.req("GET", "/api/rooms/warno-server1/rotation")
        self.assertEqual(st, 401)
        # 只读账号能看轮换池（地图页签可见），但没有写入权限
        st, _, _ = owner.req("POST", "/api/admin/users", {
            "username": "rot_viewer", "password": "ViewerPass#1", "role": "viewer",
            "permissions": ["view"], "allowed_rooms": ["*"],
        })
        self.assertEqual(st, 201)
        viewer = _Client(self.port)
        st, _, _ = viewer.req("POST", "/api/auth/login",
                              {"username": "rot_viewer", "password": "ViewerPass#1"})
        self.assertEqual(st, 200)

        st, _, _ = owner.req("POST", "/api/rooms/warno-server1/rotation",
                             {"maps": ["_2x2_Hesse_2vs2_CONQ"], "expect": []})
        self.assertEqual(st, 200)
        st, _, got = owner.req("GET", "/api/rooms/warno-server1/rotation")
        self.assertEqual(st, 200)
        self.assertEqual(got["maps"], ["_2x2_Hesse_2vs2_CONQ"])
        self.assertEqual(got["source"], "demo")
        st, _, vgot = viewer.req("GET", "/api/rooms/warno-server1/rotation")
        self.assertEqual(st, 200)
        self.assertEqual(vgot["maps"], ["_2x2_Hesse_2vs2_CONQ"])
        st, _, _ = viewer.req("POST", "/api/rooms/warno-server1/rotation",
                              {"maps": ["_2x2_Hesse_2vs2_CONQ"], "expect": ["_2x2_Hesse_2vs2_CONQ"]})
        self.assertEqual(st, 403)

        # 打开页面时看到空池，之后别人改成了 Hesse：保存必须 409，不许覆盖
        st, _, stale = owner.req("POST", "/api/rooms/warno-server1/rotation",
                                 {"maps": ["_4x2_DarkStream_10vs10_CONQ"], "expect": []})
        self.assertEqual(st, 409)
        self.assertEqual(stale["code"], "conflict")
        self.assertEqual(stale["current"], ["_2x2_Hesse_2vs2_CONQ"])
        self.assertEqual(self.ops.get_rotation("warno-server1")["maps"],
                         ["_2x2_Hesse_2vs2_CONQ"])

        # expect 正确但会缩池：先 409 would_drop，二次确认后才写入
        st, _, drop = owner.req("POST", "/api/rooms/warno-server1/rotation", {
            "maps": ["_4x2_DarkStream_10vs10_CONQ"],
            "expect": ["_2x2_Hesse_2vs2_CONQ"],
        })
        self.assertEqual(st, 409)
        self.assertEqual(drop["code"], "would_drop")
        self.assertEqual(drop["dropped"], ["_2x2_Hesse_2vs2_CONQ"])
        st, _, saved = owner.req("POST", "/api/rooms/warno-server1/rotation", {
            "maps": ["_4x2_DarkStream_10vs10_CONQ"],
            "expect": ["_2x2_Hesse_2vs2_CONQ"],
            "confirm_drop": True,
        })
        self.assertEqual(st, 200)
        self.assertTrue(saved["ok"])
        self.assertEqual(self.ops.get_rotation("warno-server1")["maps"],
                         ["_4x2_DarkStream_10vs10_CONQ"])

        # 读取失败/离线走 502 而不是把连接弄断
        def _offline(rm):
            raise RuntimeError("采集器离线")
        broken = O.AgentClientOpsBackend(_offline)
        self.httpd.RequestHandlerClass.ops = broken
        try:
            st, _, err = owner.req("POST", "/api/rooms/warno-server1/rotation",
                                   {"maps": ["_2x2_Hesse_2vs2_CONQ"]})
            self.assertEqual(st, 502)
            self.assertFalse(err["ok"])
        finally:
            self.httpd.RequestHandlerClass.ops = self.ops

    def test_poll_snapshot_room_passwords_and_role_visibility(self):
        self.store.set_room_password("warno-server1", "P1")
        self.store.set_room_password("warno-server2", "P2")
        users = [
            ("b1_v", "viewer", ["warno-server1"], "Viewer#1"),
            ("b1_m", "moderator", ["warno-server1"], "Moder#12"),
            ("b1_a", "admin", ["warno-server1", "warno-server2"], "Admin#123"),
        ]
        for username, role, allowed, pw in users:
            self.db.create_user(username, pw, role=role, allowed_rooms=allowed)

        clients = {}
        for username, role, allowed, pw in users:
            c = _Client(self.port)
            st, _, _ = c.req("POST", "/api/auth/login",
                             {"username": username, "password": pw})
            self.assertEqual(st, 200, username)
            clients[username] = c
        owner = _Client(self.port)
        st, _, _ = owner.req("POST", "/api/auth/login",
                             {"username": "2779304136", "password": "OwnerSecret#1"})
        self.assertEqual(st, 200)
        anon = _Client(self.port)
        self.assertEqual(anon.req("GET", "/api/hello")[0], 401)
        self.assertEqual(anon.req("GET", "/api/poll?since=999999")[0], 401)

        expect = {
            "b1_v": {"warno-server1": "P1"},
            "b1_m": {"warno-server1": "P1"},
            "b1_a": {"warno-server1": "P1", "warno-server2": "P2"},
        }
        for uname, expected in expect.items():
            st, _, hello = clients[uname].req("GET", "/api/hello")
            self.assertEqual(st, 200)
            self.assertEqual(hello.get("room_passwords"), expected, uname)
            st, _, poll = clients[uname].req("GET", "/api/poll?since=999999")
            self.assertEqual(st, 200)
            self.assertIn("snapshot", poll)
            self.assertEqual(poll.get("room_passwords"), expected, uname)
        st, _, hello_owner = owner.req("GET", "/api/hello")
        self.assertEqual(st, 200)
        self.assertEqual(hello_owner.get("room_passwords"),
                         {"warno-server1": "P1", "warno-server2": "P2"})

        # 房密变更 SSE 事件：所有已登录角色按 allowed_rooms 过滤可见
        st, _, _ = owner.req("POST", "/api/rooms/warno-server1/setting",
                             {"key": "Password", "value": "P1New"})
        self.assertEqual(st, 200)
        st, _, _ = owner.req("POST", "/api/rooms/warno-server2/setting",
                             {"key": "Password", "value": "P2New"})
        self.assertEqual(st, 200)
        st, _, vpoll = clients["b1_v"].req("GET", "/api/poll?since=0")
        self.assertEqual(st, 200)
        pw_events = [e for e in vpoll.get("events") or [] if e.get("kind") == "room_password"]
        self.assertTrue(any(
            e.get("password") == "P1New" and
            (e.get("room_id") == "VPS1/warno-server1" or e.get("room") == "warno-server1")
            for e in pw_events
        ), pw_events)
        self.assertFalse(any(e.get("password") == "P2New" for e in pw_events))


if __name__ == "__main__":
    unittest.main()
