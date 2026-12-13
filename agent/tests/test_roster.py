import os
import sys
import unittest

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
import warno_agent as A


class TestRoster(unittest.TestCase):
    def test_log_online_from_events(self):
        st = A.State('warno-server1')
        A.parse_line(st, 'Client added in session (EugNetId : 1, UserSessionId : 1, socket : 1, IP : 1.2.3.4:1)')
        A.parse_line(st, 'Client added in session (EugNetId : 2, UserSessionId : 1, socket : 1, IP : 1.2.3.4:2)')
        A.parse_line(st, 'Disconnecting client 2 with IP 1.2.3.4:2 (reason : 42)')
        self.assertEqual(A.log_online(st), {'1'})

    def test_reconcile_match(self):
        st = A.State('warno-server1')
        A.parse_line(st, 'Client added in session (EugNetId : 1, UserSessionId : 1, socket : 1, IP : 1.2.3.4:1)')
        st.rcon_online = [('1', 'a')]
        self.assertEqual(A.reconcile(st), [])
        self.assertEqual(st.roster_mismatches, 0)

    def test_reconcile_mismatch_audited(self):
        # BUG-032：单轮时间差忽略，同一玩家连续两轮对不上才计数并写审计
        st = A.State('warno-server1')
        A.parse_line(st, 'Client added in session (EugNetId : 1, UserSessionId : 1, socket : 1, IP : 1.2.3.4:1)')
        st.rcon_online = []
        self.assertEqual(A.reconcile(st), [])
        self.assertEqual(st.roster_mismatches, 0)
        mm = A.reconcile(st)
        self.assertEqual(mm, ['1'])
        self.assertEqual(st.roster_mismatches, 1)

    def test_reconcile_single_round_transient_ignored(self):
        # 第一轮对不上，第二轮恢复一致 -> 不计数
        st = A.State('warno-server1')
        A.parse_line(st, 'Client added in session (EugNetId : 1, UserSessionId : 1, socket : 1, IP : 1.2.3.4:1)')
        st.rcon_online = []
        self.assertEqual(A.reconcile(st), [])
        st.rcon_online = [('1', 'a')]
        self.assertEqual(A.reconcile(st), [])
        self.assertEqual(st.roster_mismatches, 0)

    def test_reconcile_none_rcon_noop(self):
        st = A.State('warno-server1')
        st.rcon_online = None
        self.assertEqual(A.reconcile(st), [])

    def test_poll_constants_reduced(self):
        self.assertGreaterEqual(A.RCON_POLL_BUSY, 60.0)
        self.assertGreaterEqual(A.RCON_POLL_IDLE, 60.0)

    def test_roster_source_log_uses_events(self):
        old = A.ROSTER_SOURCE
        try:
            A.ROSTER_SOURCE = 'log'
            st = A.State('warno-server1')
            A.parse_line(st, 'Client added in session (EugNetId : 7, UserSessionId : 1, socket : 1, IP : 1.2.3.4:7)')
            st.rcon_online = []  # rcon 说空，但日志说有人 → log 源应信日志
            on, src = st.online_view()
            self.assertEqual(src, 'log')
            self.assertEqual([p['id'] for p in on], ['7'])
        finally:
            A.ROSTER_SOURCE = old


class TestSeed(unittest.TestCase):
    def test_seed_syncs_snapshot_once(self):
        st = A.State('warno-server1')
        A.parse_line(st, 'Client added in session (EugNetId : 1, UserSessionId : 1, socket : 1, IP : 1.2.3.4:1)')
        st.rcon_online = [('2', 'b')]   # 长局：日志窗口只有1，RCON 权威是2
        self.assertTrue(A.seed_roster(st))
        self.assertEqual(A.log_online(st), {'2'})
        self.assertFalse(st.players['1']['online'])
        self.assertEqual(st.players['2']['name'], 'b')
        self.assertTrue(st.roster_seeded)
        self.assertFalse(A.seed_roster(st))   # 只跑一次

    def test_seed_no_rcon_noop(self):
        st = A.State('warno-server1')
        st.rcon_online = None
        self.assertFalse(A.seed_roster(st))
        self.assertFalse(st.roster_seeded)

    def test_seed_then_reconcile_clean(self):
        st = A.State('warno-server1')
        A.parse_line(st, 'Client added in session (EugNetId : 1, UserSessionId : 1, socket : 1, IP : 1.2.3.4:1)')
        st.rcon_online = [('2', 'b')]
        A.seed_roster(st)
        self.assertEqual(A.reconcile(st), [])
        self.assertEqual(st.roster_mismatches, 0)


class TestRosterSourceSetting(unittest.TestCase):
    """名单来源由环境变量 WARNO_ROSTER_SOURCE 决定，服务器上不用改程序文件。"""
    def pick(self, value):
        env = dict(os.environ)
        env.pop('WARNO_ROSTER_SOURCE', None)
        if value is not None:
            env['WARNO_ROSTER_SOURCE'] = value
        return A.roster_source_from_env(env)

    def test_default_is_hybrid(self):
        self.assertEqual(self.pick(None), 'hybrid')

    def test_log_accepted(self):
        self.assertEqual(self.pick('log'), 'log')
        self.assertEqual(self.pick(' LOG '), 'log')

    def test_rcon_explicit(self):
        self.assertEqual(self.pick('rcon'), 'rcon')

    def test_hybrid_explicit(self):
        self.assertEqual(self.pick('hybrid'), 'hybrid')

    def test_garbage_falls_back_to_hybrid(self):
        for bad in ('logs', '', '1', 'true'):
            self.assertEqual(self.pick(bad), 'hybrid', bad)

    def test_module_constant_matches_environment(self):
        self.assertEqual(A.ROSTER_SOURCE, A.roster_source_from_env(dict(os.environ)))


if __name__ == '__main__':
    unittest.main()