import os
import sys
import tempfile
import threading
import types
import unittest
from unittest import mock

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
import warno_agent as A


class TestEmptyRestart(unittest.TestCase):
    def st(self):
        st = A.State('warno-server1')
        st.dirty = True
        st.rcon_online = []
        return st

    def test_not_dirty_no_restart(self):
        st = self.st(); st.dirty = False
        self.assertFalse(A.check_empty_restart(st, 1000, 999, lambda r: None))

    def test_dirty_but_players_no_restart(self):
        st = self.st(); st.rcon_online = [('1', 'x')]
        self.assertFalse(A.check_empty_restart(st, 1000, 999, lambda r: None))

    def test_dirty_empty_under_5min_no_restart(self):
        st = self.st()
        self.assertFalse(A.check_empty_restart(st, 1000, 999, lambda r: None))
        self.assertFalse(A.check_empty_restart(st, 1299, 999, lambda r: None))

    def test_dirty_empty_5min_restart(self):
        st = self.st(); calls = []
        self.assertFalse(A.check_empty_restart(st, 1000, 999, lambda r: calls.append(r)))
        self.assertTrue(A.check_empty_restart(st, 1300, 999, lambda r: calls.append(r)))
        self.assertEqual(calls, ['warno-server1'])
        self.assertFalse(st.dirty)

    def test_young_container_no_restart(self):
        st = self.st()
        A.check_empty_restart(st, 1000, 999, lambda r: None)
        self.assertFalse(A.check_empty_restart(st, 1300, 30, lambda r: None))

    def test_players_reset_timer(self):
        st = self.st()
        A.check_empty_restart(st, 1000, 999, lambda r: None)
        st.rcon_online = [('1', 'x')]
        A.check_empty_restart(st, 1100, 999, lambda r: None)
        st.rcon_online = []
        self.assertFalse(A.check_empty_restart(st, 1300, 999, lambda r: None))

    def test_rcon_online_none_never_restarts(self):
        # BUG-025：名单未知 ≠ 空房。RCON 还没成功过、或失联时，绝不重启。
        st = self.st(); st.rcon_online = None
        calls = []
        self.assertFalse(A.check_empty_restart(st, 1000, 999, calls.append))
        self.assertFalse(A.check_empty_restart(st, 1300, 999, calls.append))
        self.assertIsNone(st.empty_since)
        self.assertEqual(calls, [])

    def test_roster_lost_resets_empty_timer(self):
        # 计时中途名单变未知 → 计时清零；名单恢复为空后重新数满 5 分钟才重启。
        st = self.st(); calls = []
        A.check_empty_restart(st, 1000, 999, calls.append)
        st.rcon_online = None
        self.assertFalse(A.check_empty_restart(st, 1300, 999, calls.append))
        self.assertIsNone(st.empty_since)
        st.rcon_online = []
        self.assertFalse(A.check_empty_restart(st, 1400, 999, calls.append))
        self.assertFalse(A.check_empty_restart(st, 1699, 999, calls.append))
        self.assertTrue(A.check_empty_restart(st, 1700, 999, calls.append))
        self.assertEqual(calls, ['warno-server1'])

    def test_disabled_never_restarts_even_when_dirty(self):
        st = types.SimpleNamespace(dirty=True, empty_since=100.0,
                                   rcon_online=[], container='warno-server1',
                                   lock=threading.RLock())
        calls = []
        with mock.patch.object(A, 'EMPTY_RESTART_ENABLED', False):
            restarted = A.check_empty_restart(st, 401.0, 120.0, calls.append)
        self.assertFalse(restarted)
        self.assertEqual(calls, [])
        self.assertIsNone(st.empty_since)

    def test_empty_restart_config_roundtrip(self):
        with tempfile.TemporaryDirectory() as td, \
                mock.patch.object(A, 'EMPTY_RESTART_PATH', td + '/empty.json'):
            self.assertTrue(A.load_empty_restart_cfg())
            self.assertEqual(A.save_empty_restart_cfg(False), (True, ''))
            self.assertFalse(A.load_empty_restart_cfg())


if __name__ == '__main__':
    unittest.main()