# -*- coding: utf-8 -*-
"""BUG-042：网页端地图轮换池读取服务器真实 maps.ini + 写入覆盖保护。

覆盖三层：
  * public_room 把采集器的 rotation/metadata 安全下发给浏览器；
  * DemoOpsBackend 的 expect/confirm_drop 语义（网页单机模式）；
  * AgentClientOpsBackend 的 /maps 读取、旧采集器回退、409 结构化透传。
"""
import os
import sys
import unittest
from unittest import mock

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
if ROOT not in sys.path:
    sys.path.insert(0, ROOT)

from agent_client import AgentClient, AgentError
from web import ops_bridge as O
from web import warno_web as W


class TestPublicRoomRotation(unittest.TestCase):
    def test_rotation_and_source_are_exposed(self):
        raw = {
            "container": "warno-server1", "log_ok": True, "container_running": True,
            "server": {
                "rotation": ["_Hesse", "_DarkStream", "_Hesse", 5, ""],
                "rotation_source": "maps.ini",
                "rotation_at": 123.5,
                "maps_ini_ok": True,
                "maps_ini_error": "",
                "maps_file": "maps.ini",
            },
        }
        room = W.public_room(raw, "VPS1")
        self.assertEqual(room["rotation"], ["_Hesse", "_DarkStream"])
        self.assertEqual(room["rotation_source"], "maps.ini")
        self.assertEqual(room["rotation_at"], 123.5)
        self.assertTrue(room["maps_ini_ok"])
        self.assertEqual(room["maps_ini_error"], "")
        self.assertEqual(room["maps_file"], "maps.ini")

    def test_missing_rotation_defaults_to_empty_log_source(self):
        room = W.public_room({"container": "x", "server": {}}, "VPS1")
        self.assertEqual(room["rotation"], [])
        self.assertEqual(room["rotation_source"], "log")
        self.assertFalse(room["maps_ini_ok"])
        self.assertIsNone(room["rotation_at"])

    def test_read_error_is_visible(self):
        raw = {"container": "x", "server": {
            "rotation": ["_Old"], "rotation_source": "log",
            "maps_ini_ok": False, "maps_ini_error": "maps.ini 不存在"}}
        room = W.public_room(raw, "VPS1")
        self.assertEqual(room["rotation"], ["_Old"])
        self.assertEqual(room["rotation_source"], "log")
        self.assertFalse(room["maps_ini_ok"])
        self.assertEqual(room["maps_ini_error"], "maps.ini 不存在")


class TestDemoRotation(unittest.TestCase):
    def setUp(self):
        self.ops = O.DemoOpsBackend()

    def test_get_rotation_starts_empty(self):
        res = self.ops.get_rotation("VPS1/a")
        self.assertTrue(res["ok"])
        self.assertEqual(res["maps"], [])
        self.assertEqual(res["maps_file"], "maps.txt")
        self.assertTrue(res["maps_ini_ok"])

    def test_grow_with_matching_expect(self):
        res = self.ops.set_rotation("VPS1/a", ["_Hesse"], expect=[])
        self.assertTrue(res["ok"], res)
        self.assertEqual(self.ops.get_rotation("VPS1/a")["maps"], ["_Hesse"])

    def test_stale_expect_conflicts_without_writing(self):
        self.ops.set_rotation("VPS1/a", ["_Hesse", "_DarkStream"], expect=[])
        res = self.ops.set_rotation("VPS1/a", ["_Hesse"], expect=["_Hesse"])
        self.assertFalse(res["ok"])
        self.assertEqual(res["code"], "conflict")
        self.assertEqual(res["current"], ["_Hesse", "_DarkStream"])
        self.assertEqual(self.ops.get_rotation("VPS1/a")["maps"],
                         ["_Hesse", "_DarkStream"])

    def test_would_drop_requires_confirm(self):
        self.ops.set_rotation("VPS1/a", ["_Hesse", "_DarkStream"], expect=[])
        res = self.ops.set_rotation("VPS1/a", ["_Hesse"],
                                    expect=["_Hesse", "_DarkStream"])
        self.assertFalse(res["ok"])
        self.assertEqual(res["code"], "would_drop")
        self.assertEqual(res["dropped"], ["_DarkStream"])
        self.assertEqual(self.ops.get_rotation("VPS1/a")["maps"],
                         ["_Hesse", "_DarkStream"])

    def test_confirm_drop_writes(self):
        self.ops.set_rotation("VPS1/a", ["_Hesse", "_DarkStream"], expect=[])
        res = self.ops.set_rotation("VPS1/a", ["_Hesse"],
                                    expect=["_Hesse", "_DarkStream"],
                                    confirm_drop=True)
        self.assertTrue(res["ok"], res)
        self.assertEqual(self.ops.get_rotation("VPS1/a")["maps"], ["_Hesse"])

    def test_invalid_map_rejected(self):
        with self.assertRaises(ValueError):
            self.ops.set_rotation("VPS1/a", ["x"], expect=[])


class _FakeClient(object):
    def __init__(self, maps=None, maps_error=None, room=None, set_result=None,
                 set_error=None):
        self._maps = maps or []
        self._maps_error = maps_error
        self._room = room or {}
        self._set_result = set_result
        self._set_error = set_error
        self.set_calls = []

    def maps(self, room):
        if self._maps_error:
            raise self._maps_error
        return {"ok": True, "maps": list(self._maps), "source": "maps.ini",
                "maps_file": "maps.ini", "maps_ini_ok": True, "error": ""}

    def room(self, room, full=False):
        return self._room

    def set_maps(self, room, codes, expect=None, confirm_drop=False):
        self.set_calls.append({"room": room, "codes": list(codes),
                               "expect": expect, "confirm_drop": confirm_drop})
        if self._set_error:
            raise self._set_error
        return self._set_result or {"ok": True, "count": len(codes),
                                    "maps": list(codes), "note": "ok"}


class TestAgentBackendRotation(unittest.TestCase):
    def backend(self, client):
        return O.AgentClientOpsBackend(lambda room: client)

    def test_get_rotation_reads_maps_ini(self):
        ops = self.backend(_FakeClient(maps=["_Hesse"]))
        res = ops.get_rotation("VPS1/a")
        self.assertTrue(res["ok"])
        self.assertEqual(res["maps"], ["_Hesse"])
        self.assertEqual(res["source"], "maps.ini")
        self.assertEqual(res["maps_file"], "maps.ini")
        self.assertTrue(res["maps_ini_ok"])

    def test_get_rotation_falls_back_for_old_agent(self):
        client = _FakeClient(
            maps_error=AgentError("HTTP 404"),
            room={"server": {"rotation": ["_FromLog"],
                             "rotation_source": "log",
                             "maps_file": "maps.txt",
                             "maps_ini_ok": False,
                             "maps_ini_error": "maps.txt 不存在"}},
        )
        res = self.backend(client).get_rotation("VPS1/a")
        self.assertTrue(res["ok"])
        self.assertEqual(res["maps"], ["_FromLog"])
        self.assertEqual(res["source"], "log")
        self.assertEqual(res["maps_file"], "maps.txt")
        self.assertFalse(res["maps_ini_ok"])
        self.assertIn("404", res["warning"])

    def test_set_rotation_passes_expect_and_confirm(self):
        client = _FakeClient(set_result={"ok": True, "count": 2,
                                         "maps": ["_Aaa", "_Bbb"]})
        res = self.backend(client).set_rotation(
            "VPS1/a", ["_Aaa", "_Bbb"], expect=["_Aaa"], confirm_drop=True)
        self.assertTrue(res["ok"])
        self.assertEqual(client.set_calls[0]["room"], "a")
        self.assertEqual(client.set_calls[0]["expect"], ["_Aaa"])
        self.assertTrue(client.set_calls[0]["confirm_drop"])

    def test_set_rotation_translates_409(self):
        err = AgentError("服务器上的轮换池已经变了，请刷新后再保存")
        err.status = 409
        err.data = {"ok": False, "action": "maps", "note": "restart",
                    "result": {"ok": False, "code": "conflict",
                               "error": "服务器上的轮换池已经变了，请刷新后再保存",
                               "current": ["_Aaa", "_Bbb"]}}
        client = _FakeClient(set_error=err)
        res = self.backend(client).set_rotation("VPS1/a", ["_Aaa"], expect=["_Aaa"])
        self.assertFalse(res["ok"])
        self.assertEqual(res["code"], "conflict")
        self.assertEqual(res["current"], ["_Aaa", "_Bbb"])
        self.assertEqual(res["room"], "VPS1/a")

    def test_set_rotation_reraises_offline(self):
        client = _FakeClient(set_error=AgentError("无法连接采集器"))
        with self.assertRaises(AgentError):
            self.backend(client).set_rotation("VPS1/a", ["_Aaa"], expect=[])

    def test_set_rotation_validates_before_calling_agent(self):
        client = _FakeClient()
        with self.assertRaises(ValueError):
            self.backend(client).set_rotation("VPS1/a", [], expect=[])
        self.assertEqual(client.set_calls, [])


class TestAgentClientMapsApi(unittest.TestCase):
    def setUp(self):
        self.c = AgentClient("http://127.0.0.1:1", "t")

    def test_maps_uses_container_query(self):
        with mock.patch.object(self.c, "_get", return_value={"ok": True}) as g:
            self.c.maps("warno server1")
        self.assertEqual(g.call_args[0][0], "/maps?container=warno%20server1")

    def test_set_maps_includes_guard_fields_only_when_set(self):
        with mock.patch.object(self.c, "_post", return_value={"ok": True}) as p:
            self.c.set_maps("a", ["_Aaa"])
            self.assertEqual(p.call_args[0][0], "/maps")
            self.assertNotIn("expect", p.call_args[0][1])
            self.assertNotIn("confirm_drop", p.call_args[0][1])

            self.c.set_maps("a", ["_Aaa"], expect=[], confirm_drop=True)
            body = p.call_args[0][1]
            self.assertEqual(body["expect"], [])
            self.assertTrue(body["confirm_drop"])
            self.assertEqual(body["maps"], ["_Aaa"])


if __name__ == "__main__":
    unittest.main()
