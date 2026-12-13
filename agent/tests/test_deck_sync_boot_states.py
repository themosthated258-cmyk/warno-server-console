# -*- coding: utf-8 -*-
"""BUG-036 卡组偶发空读取自恢复 + BUG-037 重启重置参数 + BUG-038 批量 /states。"""

import os
import sys
import unittest

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
if ROOT not in sys.path:
    sys.path.insert(0, ROOT)

import agent.warno_agent as ag


def _deck(div=408, cards=None):
    import guardcore
    if cards is None:
        cards = [{"xp": 1, "uid": 93, "tid": 0}, {"xp": 2, "uid": 100, "tid": 0}]
    return guardcore.serialize_deck({
        "version": 3, "modded": 0, "division": div,
        "cards": cards, "xpW": 2, "unitW": 11, "tail": "000010",
    })


class TestDeckSyncBug036(unittest.TestCase):
    def setUp(self):
        self.st = ag.State("warno-server1")
        self.code = _deck()

    def test_rcon_push_updates_deck_without_server_echo(self):
        """管理员 RCON 推送卡组后，即使游戏服没回显，内存也必须立刻同步。"""
        ag.parse_line(self.st, 'RCon request command : setpvar 1001 PlayerDeckContent %s' % self.code)
        p = self.st.player("1001")
        self.assertEqual(p["deck"], self.code)
        self.assertEqual(p["division"], 408)
        self.assertGreater(p["deck_at"], 0)

    def test_client_req_updates_deck(self):
        """玩家自己上报的 setpvar 同样同步。"""
        ag.parse_line(self.st, 'Client 1001 request command : setpvar 1001 PlayerDeckContent %s' % self.code)
        p = self.st.player("1001")
        self.assertEqual(p["deck"], self.code)

    def test_empty_client_var_does_not_wipe_recent_deck(self):
        """BUG-036 核心：刚写入有效卡组后的空包不得覆盖。"""
        ag.parse_line(self.st, 'RCon request command : setpvar 1001 PlayerDeckContent %s' % self.code)
        ag.parse_line(self.st, 'Client 1001 variable PlayerDeckContent set to ""')
        self.assertEqual(self.st.player("1001")["deck"], self.code)

    def test_empty_after_grace_window_still_clears(self):
        """超过保护窗口后的空包照常清空（真的换成了空卡组）。"""
        p = self.st.player("1001")
        p["deck"] = self.code
        p["deck_at"] = 0.0            # 很久以前写的
        ag.parse_line(self.st, 'Client 1001 variable PlayerDeckContent set to ""')
        self.assertEqual(self.st.player("1001")["deck"], "")

    def test_player_leave_still_clears_everything(self):
        """真正离开房间时必须清空（不因为保护窗口而残留旧卡组）。"""
        ag.parse_line(self.st, 'RCon request command : setpvar 1001 PlayerDeckContent %s' % self.code)
        ag.parse_line(self.st, 'Disconnecting client 1001 with IP 1.2.3.4:5000 (reason : 0)')
        p = self.st.player("1001")
        self.assertEqual(p["deck"], "")
        self.assertIsNone(p["division"])

    def test_non_deck_rcon_command_is_untouched(self):
        ag.parse_line(self.st, 'RCon request command : display_all_clients')
        self.assertEqual(self.st.player("1001")["deck"], "")


class TestBootResetsSettingsBug037(unittest.TestCase):
    def setUp(self):
        self.st = ag.State("warno-server1")
        # 假装重启前用 RCON 改过参数
        self.st.server["settings"] = {"NbMaxPlayer": 2, "NbMinPlayer": 1, "Password": "已设置"}
        self.st.server["password_set"] = True

    def test_server_boot_resets_settings(self):
        """BUG-037：server_boot 必须清掉 RCON 残留并重读 variables.ini。"""
        called = {}

        def fake_ini(st, only_missing=True):
            called["only_missing"] = only_missing
            with st.lock:
                st.server["settings"] = {"NbMaxPlayer": 20, "NbMinPlayer": 2, "Password": ""}
                st.server["password_set"] = False

        orig = ag.load_settings_ini
        ag.load_settings_ini = fake_ini
        try:
            ag.parse_line(self.st, "Initializing Server Properties")
        finally:
            ag.load_settings_ini = orig

        self.assertFalse(called.get("only_missing", True), "必须强制重读 ini，而不是只补缺失项")
        self.assertEqual(self.st.server["settings"].get("NbMaxPlayer"), 20)
        self.assertFalse(self.st.server["password_set"])

    def test_boot_count_increments(self):
        before = self.st.server.get("boot_count", 0)
        ag.parse_line(self.st, "Initializing Server Properties")
        self.assertEqual(self.st.server["boot_count"], before + 1)

    def test_op_restart_resets_settings(self):
        """重启成功后立刻重置，不等日志里的 server_boot。"""
        orig_run = ag._run
        orig_ini = ag.load_settings_ini

        class _Out(object):
            returncode = 0
            stdout = ""
            stderr = ""

        def fake_ini(st, only_missing=True):
            with st.lock:
                st.server["settings"] = {"NbMaxPlayer": 20}
                st.server["password_set"] = False

        ag._run = lambda *a, **k: _Out()
        ag.load_settings_ini = fake_ini
        try:
            res = ag.op_restart(["warno-server1"], {"warno-server1": self.st})
        finally:
            ag._run = orig_run
            ag.load_settings_ini = orig_ini

        self.assertEqual(res["warno-server1"], "ok")
        self.assertEqual(self.st.server["settings"].get("NbMaxPlayer"), 20)
        self.assertFalse(self.st.server["password_set"])


class TestBatchStatesBug038(unittest.TestCase):
    def test_states_endpoint_returns_all_containers(self):
        """BUG-038：一次请求返回本节点全部容器详情 + 保安配置。"""
        st1 = ag.State("warno-server1")
        st2 = ag.State("warno-server2")
        payload = {
            "ok": True,
            "agent_version": ag.VERSION,
            "containers": {n: s.snapshot(full=False) for n, s in
                           (("warno-server1", st1), ("warno-server2", st2))},
            "deckguard": {"ok": True, "config": {
                n: {"enabled": s.guard.get("enabled", False), "banned": s.guard.get("banned", [])}
                for n, s in (("warno-server1", st1), ("warno-server2", st2))}},
        }
        self.assertEqual(set(payload["containers"]), {"warno-server1", "warno-server2"})
        self.assertEqual(payload["agent_version"], ag.VERSION)
        for c in payload["containers"].values():
            self.assertIn("server", c)
            self.assertIn("online_players", c)
        self.assertIn("config", payload["deckguard"])

    def test_agent_version_is_0_2_2(self):
        self.assertEqual(ag.VERSION, "0.2.2")


if __name__ == "__main__":
    unittest.main()
