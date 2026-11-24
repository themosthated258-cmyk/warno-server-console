# -*- coding: utf-8 -*-
import os
import sys
import unittest

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
import backend as B


class StubAgent(object):
    def __init__(self, reply=None):
        self.calls = []
        self.reply = reply

    def rcon(self, room, cmd):
        self.calls.append((room, cmd))
        if self.reply is None:
            return {"ok": True, "reply": "Ok."}
        return self.reply


class TestAgentRcon(unittest.TestCase):
    def test_wrappers_go_through_agent(self):
        a = StubAgent()
        r = B._AgentRcon(a, "warno-server1")
        self.assertEqual(r.kick("7"), "Ok.")
        self.assertEqual(r.ban("7", 24), "Ok.")
        self.assertEqual(r.unban("7"), "Ok.")
        self.assertEqual(r.set_player("7", "PlayerDeckContent", "x"), "Ok.")
        self.assertEqual(r.ping(), "Ok.")
        self.assertEqual(a.calls[0], ("warno-server1", "kick 7"))
        self.assertEqual(a.calls[1], ("warno-server1", "ban 7 24"))
        self.assertEqual(a.calls[4], ("warno-server1", "display_all_clients"))

    def test_agent_reject_raises(self):
        a = StubAgent({"ok": False, "error": "container 未知"})
        with self.assertRaises(RuntimeError):
            B._AgentRcon(a, "nope").command("display_all_clients")

    def test_rcon_for_prefers_agent(self):
        ctl = B.Controller.__new__(B.Controller)
        ctl.site_list = [{"id": "s1", "agent_url": "https://x", "mode": "agent"}]
        ctl._room_agent = {}
        ctl._rcon = {}
        ctl.lock = __import__("threading").RLock()
        stub = StubAgent()
        ctl._room_agent[("s1", "r1")] = stub
        old = B.use_agent
        B.use_agent = lambda s: True
        try:
            rc = ctl._rcon_for("s1", "r1", "warno-server1")
            self.assertIsInstance(rc, B._AgentRcon)
            self.assertEqual(rc.command("kick 1"), "Ok.")
            self.assertIsNone(ctl._rcon.get(("s1", "r1")))
        finally:
            B.use_agent = old


if __name__ == "__main__":
    unittest.main()