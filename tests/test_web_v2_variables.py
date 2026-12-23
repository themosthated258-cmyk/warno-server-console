# -*- coding: utf-8 -*-
"""网页版 v2 永久参数 (variables.ini) 集成测试。

覆盖：config_edit RBAC、GET/POST /api/rooms/<room>/variables、自动快照与一键回滚、
also_apply_rcon、Password 脱敏审计、AgentClient 409 conflict 透传。
"""
import http.client
import json
import os
import socket
import sys
import tempfile
import unittest

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
if ROOT not in sys.path:
    sys.path.insert(0, ROOT)

from web import auth_db as A
from web import ops_bridge as O
from web import traffic as T
from web import warno_web as W
import agent_client


def _free_port():
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    port = s.getsockname()[1]
    s.close()
    return port


def _pub_room(container):
    return {
        "id": "VPS1/" + container,
        "site": "VPS1",
        "container": container,
        "name": "TestRoom " + container,
        "map": "_4x2_DarkStream_10vs10_CONQ",
        "phase": "等待玩家",
        "phase_key": "lobby",
        "running": True,
        "log_ok": True,
        "players_max": 20,
        "players_online": 0,
        "source": "log",
        "checked_at": 1000.0,
        "updated_at": 1000.0,
        "players": [],
    }


class _Client(object):
    def __init__(self, port):
        self.port = port
        self.cookie = ""

    def req(self, method, path, body=None):
        c = http.client.HTTPConnection("127.0.0.1", self.port, timeout=5)
        h = {}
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
        c.close()
        try:
            obj = json.loads(data.decode("utf-8"))
        except Exception:
            obj = data.decode("utf-8", "replace")
        return status, obj

    def login(self, username, password):
        return self.req("POST", "/api/auth/login",
                        {"username": username, "password": password})


class TestWebV2Variables(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.static = os.path.join(self.tmp.name, "static")
        os.makedirs(self.static, exist_ok=True)
        with open(os.path.join(self.static, "index.html"), "w", encoding="utf-8") as f:
            f.write("<html>WARNO v2</html>")
        self.db = A.AuthDB(os.path.join(self.tmp.name, "web.db"))
        self.db.ensure_user("owneradmin", "OwnerSecret#1", role="superadmin", display_name="主管理员")
        # admin 默认不含 config_edit
        self.db.create_user("admindefault", "AdminPass#1", role="admin",
                            allowed_rooms=["warno-server1"])
        # 显式勾选 config_edit 后应可写
        self.db.create_user("configadmin", "ConfigPass#1", role="admin",
                            permissions=["view", "room_ops", "config_edit"],
                            allowed_rooms=["warno-server1"])
        self.ops = O.DemoOpsBackend()
        self.store = W.Store(rich_events=True)
        self.store.apply({"VPS1": [_pub_room("warno-server1")]},
                         status={"VPS1": {"ok": True, "error": "", "rooms": 1,
                                          "latency_ms": 10, "at": 1000.0}})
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

    def _super(self):
        c = _Client(self.port)
        st, _ = c.login("owneradmin", "OwnerSecret#1")
        self.assertEqual(st, 200)
        return c

    def test_config_edit_rbac_defaults(self):
        self.assertIn("config_edit", A.ALL_PERMISSIONS)
        self.assertEqual(A.PERMISSION_LABELS["config_edit"], "永久配置 (variables.ini)")
        self.assertIn("config_edit", A.ROLE_DEFAULT_PERMS["superadmin"])
        for role in ("admin", "moderator", "viewer"):
            self.assertNotIn("config_edit", A.ROLE_DEFAULT_PERMS[role])
        super_u = self.db.get_user("owneradmin")
        self.assertTrue(self.db.can(super_u, "config_edit"))
        admin_u = self.db.get_user("admindefault")
        self.assertFalse(self.db.can(admin_u, "config_edit"))
        cfg_u = self.db.get_user("configadmin")
        self.assertTrue(self.db.can(cfg_u, "config_edit"))

        # 默认 admin 有 room_ops：可 GET（Password 被脱敏），不可 POST
        admin = _Client(self.port)
        st, _ = admin.login("admindefault", "AdminPass#1")
        self.assertEqual(st, 200)
        self.ops._demo_variables["warno-server1"] = [
            {"key": "ServerName", "value": "Room"},
            {"key": "Password", "value": "RoomSecret#1"},
        ]
        st, got = admin.req("GET", "/api/rooms/warno-server1/variables")
        self.assertEqual(st, 200, got)
        self.assertFalse(got["can_edit"])
        self.assertTrue(got.get("masked"))
        emap = {e["key"]: e["value"] for e in got["entries"]}
        self.assertEqual(emap["Password"], "")
        self.assertNotIn("RoomSecret#1", json.dumps(got, ensure_ascii=False))
        self.assertIn("ServerName", got["known_vars"])
        st, obj = admin.req("POST", "/api/rooms/warno-server1/variables", {
            "entries": [{"key": "ServerName", "value": "Hack"}],
        })
        self.assertEqual(st, 403, obj)

        # 显式授权后 POST 成功
        cfg = _Client(self.port)
        st, _ = cfg.login("configadmin", "ConfigPass#1")
        self.assertEqual(st, 200)
        st, obj = cfg.req("POST", "/api/rooms/warno-server1/variables", {
            "entries": [{"key": "ServerName", "value": "New Room"}],
        })
        self.assertEqual(st, 200, obj)
        self.assertTrue(obj["ok"])

        # 无 room_ops 且无 config_edit 的 viewer 不可 GET
        self.db.create_user("viewer1", "ViewerPass#1", role="viewer",
                            permissions=["view"], allowed_rooms=["warno-server1"])
        viewer = _Client(self.port)
        st, _ = viewer.login("viewer1", "ViewerPass#1")
        self.assertEqual(st, 200)
        st, _ = viewer.req("GET", "/api/rooms/warno-server1/variables")
        self.assertEqual(st, 403)

    def test_get_variables_superadmin(self):
        owner = self._super()
        st, got = owner.req("GET", "/api/rooms/warno-server1/variables")
        self.assertEqual(st, 200, got)
        self.assertTrue(got["ok"])
        self.assertTrue(got["can_edit"])
        self.assertNotIn("masked", got)
        keys = {e["key"] for e in got["entries"]}
        for k in ("ServerName", "AutoFillAI", "MapRotationType", "Map"):
            self.assertIn(k, keys)

    def test_post_variables_snapshot_rollback_and_audit(self):
        owner = self._super()
        # 先创建一个手动 variables 快照作为回滚目标
        st, snap_res = owner.req("POST", "/api/admin/snapshots", {
            "scope": "variables", "room": "warno-server1", "label": "初始配置",
        })
        self.assertEqual(st, 201, snap_res)
        snap = snap_res["snapshot"]
        self.assertEqual(snap["scope"], "variables")
        self.assertIn("共 ", snap["summary"])
        self.assertIn("项永久参数", snap["summary"])
        orig_entries = list(snap["payload"]["entries"])

        # 保存新配置，带 Password，并触发自动快照
        st, obj = owner.req("POST", "/api/rooms/warno-server1/variables", {
            "entries": [
                {"key": "ServerName", "value": "Auto Balance point=ban S1"},
                {"key": "Password", "value": "TopSecret#9"},
                {"key": "CustomThing", "value": "x"},
            ],
        })
        self.assertEqual(st, 200, obj)
        self.assertTrue(obj["ok"])
        self.assertIn("ServerName", obj["auto_quoted_keys"])
        self.assertIn("CustomThing", obj["unknown_keys"])
        st, snaps = owner.req("GET", "/api/admin/snapshots?scope=variables&room=warno-server1")
        self.assertEqual(st, 200)
        self.assertTrue(any(s.get("label") == "修改永久配置前自动快照" for s in snaps["items"]))
        # 所有快照摘要绝不泄露密码
        for s in snaps["items"]:
            self.assertNotIn("TopSecret#9", s.get("summary", ""))

        # 审计日志 Password 脱敏
        audit = self.db.query_audit(action="variables_save", room="warno-server1", limit=10)
        self.assertTrue(audit)
        raw_audit = json.dumps(audit, ensure_ascii=False)
        self.assertNotIn("TopSecret#9", raw_audit)
        self.assertIn("<redacted>", raw_audit)

        # 一键回滚：恢复原配置且绝不重启房间
        st, rb = owner.req("POST", "/api/admin/snapshots/%d/rollback" % snap["id"], {})
        self.assertEqual(st, 200, rb)
        self.assertTrue(rb["ok"])
        self.assertEqual(self.ops.restarts, [])
        st, got = owner.req("GET", "/api/rooms/warno-server1/variables")
        now_entries = [{"key": e["key"], "value": e["value"]} for e in got["entries"]]
        self.assertEqual(now_entries, [{"key": e["key"], "value": e["value"]}
                                       for e in orig_entries])
        # 回滚前已自动备份当前 variables.ini 到快照
        st, snaps2 = owner.req("GET", "/api/admin/snapshots?scope=variables&room=warno-server1")
        self.assertTrue(any("回滚 #%d 前自动备份" % snap["id"] == s.get("label")
                            for s in snaps2["items"]))

    def test_post_variables_conflict_409(self):
        owner = self._super()
        st, obj = owner.req("POST", "/api/rooms/warno-server1/variables", {
            "entries": [{"key": "ServerName", "value": "X"}],
            "expected_sha256": "f" * 64,
        })
        self.assertEqual(st, 409, obj)
        self.assertEqual(obj.get("code"), "conflict")
        self.assertFalse(obj["ok"])

    def test_post_variables_also_apply_rcon(self):
        owner = self._super()
        self.ops.rcon_sent.clear()
        st, obj = owner.req("POST", "/api/rooms/warno-server1/variables", {
            "entries": [
                {"key": "ServerName", "value": "Room Changed"},
                {"key": "NbMaxPlayer", "value": "20"},  # 与默认相同，不应下发
                {"key": "MaxTeamSize", "value": "10"},   # 不在安全白名单
                {"key": "DeltaMaxTeamSize", "value": "2"},
                {"key": "CustomKey", "value": "y"},      # 未知键
                {"key": "Password", "value": "Pw#12345"},
            ],
            "also_apply_rcon": True,
        })
        self.assertEqual(st, 200, obj)
        self.assertTrue(obj["ok"])
        cmds = [c for _rm, c in self.ops.rcon_sent]
        self.assertTrue(any(c.startswith("setsvar ServerName ") for c in cmds))
        self.assertTrue(any(c.startswith("setsvar Password ") for c in cmds))
        self.assertFalse(any(c.startswith("setsvar MaxTeamSize") for c in cmds))
        self.assertFalse(any(c.startswith("setsvar DeltaMaxTeamSize") for c in cmds))
        self.assertFalse(any(c.startswith("setsvar CustomKey") for c in cmds))
        self.assertFalse(any(c.startswith("setsvar NbMaxPlayer") for c in cmds))
        applied_keys = [x["key"] for x in obj.get("rcon_applied") or []]
        self.assertIn("ServerName", applied_keys)
        self.assertIn("Password", applied_keys)
        self.assertNotIn("MaxTeamSize", applied_keys)
        self.assertEqual(self.ops.restarts, [])
        # 审计日志中仍不泄露 Password 明文
        audit = self.db.query_audit(action="variables_save", room="warno-server1", limit=10)
        self.assertNotIn("Pw#12345", json.dumps(audit, ensure_ascii=False))


class TestAgentClientBackendVariables(unittest.TestCase):
    def test_conflict_409_passthrough(self):
        class FakeClient(object):
            def __init__(self):
                self.calls = []

            def set_variables(self, room, entries, expected_sha256=None):
                self.calls.append((room, entries, expected_sha256))
                err = agent_client.AgentError("conflict")
                err.status = 409
                err.data = {"ok": False, "code": "conflict",
                            "error": "variables.ini 已被其他操作修改，请刷新后重试",
                            "current_sha256": "abc"}
                raise err

        fc = FakeClient()
        be = O.AgentClientOpsBackend(lambda room: fc, meta_dir=tempfile.gettempdir())
        res = be.set_variables("VPS1/warno-server1",
                               [{"key": "ServerName", "value": "Room"}],
                               expected_sha256="0" * 64)
        self.assertFalse(res["ok"])
        self.assertEqual(res["code"], "conflict")
        self.assertEqual(res["current_sha256"], "abc")
        self.assertEqual(fc.calls[0][0], "warno-server1")
        self.assertEqual(fc.calls[0][2], "0" * 64)


if __name__ == "__main__":
    unittest.main()
