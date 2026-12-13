# -*- coding: utf-8 -*-
"""BUG-036：读玩家卡组必须能回退到 recent_players/players，不能误报 404。"""

import os
import sys
import unittest

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
if ROOT not in sys.path:
    sys.path.insert(0, ROOT)

import guardcore
from web import ops_bridge as OB

DECK = guardcore.serialize_deck({
    "version": 3, "modded": 0, "division": 391,
    "cards": [{"xp": 0, "uid": 200, "tid": 0}],
    "xpW": 0, "unitW": 12, "tail": "000010",
})


class FakeAgentClient(object):
    def __init__(self, online=None, recent=None, players=None, full_error=False):
        self.online = list(online or [])
        self.recent = recent
        self.players = players
        self.full_error = full_error
        self.calls = []

    def room(self, container, full=False):
        self.calls.append((container, full))
        if full:
            if self.full_error:
                raise RuntimeError("采集器超时")
            detail = {"online_players": self.online}
            if self.recent is not None:
                detail["recent_players"] = self.recent
            if self.players is not None:
                detail["players"] = self.players
            return detail
        return {"online_players": self.online}


class TestGetPlayerDeckFallback(unittest.TestCase):
    def backend(self, client):
        return OB.AgentClientOpsBackend(lambda room: client)

    def test_online_player_returns_online_true(self):
        player = {"id": "1001", "name": "在线玩家", "division": 391,
                  "coalition": 1, "deck": DECK}
        client = FakeAgentClient(online=[player])
        res = self.backend(client).get_player_deck("VPS1/warno-server1", "1001")
        self.assertTrue(res["ok"])
        self.assertTrue(res["online"])
        self.assertEqual(res["deck_code"], DECK)
        self.assertEqual(res["division"], 391)
        self.assertIsNotNone(res["parsed"])
        self.assertIn(("warno-server1", False), client.calls)

    def test_offline_player_found_in_recent_players(self):
        player = {"id": "1001", "name": "刚离线玩家", "division": 391,
                  "coalition": 0, "deck": DECK}
        client = FakeAgentClient(online=[], recent=[player])
        res = self.backend(client).get_player_deck("VPS1/warno-server1", "1001")
        self.assertTrue(res["ok"], res.get("error"))
        self.assertFalse(res["online"])
        self.assertEqual(res["deck_code"], DECK)
        self.assertEqual(res["name"], "刚离线玩家")
        self.assertEqual(res["parsed"]["division"], 391)
        self.assertIn(("warno-server1", True), client.calls)

    def test_offline_player_found_in_players_fallback(self):
        player = {"id": "1001", "name": "缓存玩家", "division": 391,
                  "coalition": None, "deck": DECK}
        client = FakeAgentClient(online=[], players=[player])
        res = self.backend(client).get_player_deck("VPS1/warno-server1", "1001")
        self.assertTrue(res["ok"], res.get("error"))
        self.assertFalse(res["online"])
        self.assertEqual(res["deck_code"], DECK)

    def test_recent_players_exception_degrades_to_empty_list(self):
        client = FakeAgentClient(online=[], full_error=True)
        backend = self.backend(client)
        self.assertEqual(backend.list_recent_players_raw("VPS1/warno-server1"), [])
        res = backend.get_player_deck("VPS1/warno-server1", "1001")
        self.assertFalse(res["ok"])
        self.assertIn("不在线或不存在", res["error"])

    def test_missing_player_still_reports_not_found(self):
        client = FakeAgentClient(online=[], recent=[], players=[])
        res = self.backend(client).get_player_deck("VPS1/warno-server1", "1001")
        self.assertFalse(res["ok"])
        self.assertEqual(res["error"], "该玩家当前不在线或不存在")

    def test_base_backend_recent_defaults_to_empty(self):
        class Bare(OB.BaseOpsBackend):
            def list_online_players_raw(self, room):
                return []

        self.assertEqual(Bare().list_recent_players_raw("warno-server1"), [])


if __name__ == "__main__":
    unittest.main()
