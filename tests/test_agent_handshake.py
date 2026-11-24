# -*- coding: utf-8 -*-
"""版本握手（2026-11-25）：采集器会报自己的版本号，桌面程序拿到后要明说，不能静默。

这次接手时的教训：桌面端已经是新版，服务器上的采集器还是旧的，程序没有任何提示，
出了问题只能靠人去猜两边是不是同一版。
"""
import os
import unittest

os.environ.setdefault('QT_QPA_PLATFORM', 'offscreen')

import backend as B
from tests.fakes_v2 import make_two_site_controller


def version_alerts(c, sid='vps1'):
    return [a['msg'] for a in c.cache[sid]['alerts'] if '采集器' in a['msg']]


class TestAgentHandshake(unittest.TestCase):
    def ctl(self, version):
        c = make_two_site_controller()
        self.addCleanup(c._test_tmp.cleanup)
        self.addCleanup(c.stop)
        for agent in c._test_agents.values():
            agent.summary.return_value = {'warno-server1': {
                'server_name': '房间', 'agent_version': version, 'build': 'b'}}
        return c

    def test_too_old_agent_is_reported_once(self):
        c = self.ctl('0.1.5')
        c.poll_once()
        c.poll_once()
        msgs = version_alerts(c)
        self.assertEqual(len(msgs), 1)
        self.assertIn('0.1.5', msgs[0])
        self.assertIn(B.MIN_AGENT_VERSION, msgs[0])
        self.assertEqual(c.cache['vps1']['agent_version'], '0.1.5')

    def test_previous_release_gets_upgrade_hint(self):
        # 0.1.7 能用，但有「名单未知时误重启空房」的问题
        c = self.ctl('0.1.7')
        c.poll_once()
        msgs = version_alerts(c)
        self.assertEqual(len(msgs), 1)
        self.assertIn(B.REC_AGENT_VERSION, msgs[0])
        self.assertIn('重启', msgs[0])

    def test_current_agent_is_quiet(self):
        c = self.ctl(B.REC_AGENT_VERSION)
        c.poll_once()
        self.assertEqual(version_alerts(c), [])
        self.assertEqual(version_alerts(c, 'vps3'), [])

    def test_side_site_agent_is_checked_too(self):
        c = self.ctl('0.1.5')
        c._test_agents['vps3'].summary.return_value = {'warno-server3': {
            'server_name': '房间', 'agent_version': B.REC_AGENT_VERSION, 'build': 'b'}}
        c.poll_once()
        self.assertEqual(version_alerts(c, 'vps3'), [])

    def test_unreadable_version_does_not_crash(self):
        c = self.ctl(None)
        c.poll_once()
        self.assertEqual(version_alerts(c), [])

    def test_version_compare(self):
        self.assertLess(B._ver_tuple('0.1.9'), B._ver_tuple('0.1.10'))
        self.assertEqual(B._ver_tuple('1.2'), B._ver_tuple('1.2.0'))
        self.assertGreater(B._ver_tuple('abc'), B._ver_tuple('9.9'))   # 看不懂的当最新，不乱报警


if __name__ == '__main__':
    unittest.main()
