import os
import sys
import unittest

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
import warno_agent as A


class TestBom(unittest.TestCase):
    def test_bom_preserved(self):
        src = '﻿# comment\r\n123=456\r\n'
        bans, comments = A.parse_ban_file(src)
        self.assertEqual(bans, {'123': '456'})
        out = A.render_ban_file(bans, comments)
        self.assertTrue(out.startswith('﻿'))
        # 现行格式：BOM + [bans] + "\tID = 时间戳"；注释会让服务器起不来，故意丢弃
        self.assertIn('[bans]', out)
        self.assertIn('\t123 = 456', out)
        self.assertNotIn('# comment', out)

    def test_bom_not_doubled(self):
        src = '﻿# c\r\n1=2\r\n'
        bans, comments = A.parse_ban_file(src)
        out = A.render_ban_file(bans, comments)
        self.assertEqual(out.count('﻿'), 1)


class TestMem(unittest.TestCase):
    def test_read_rss_float(self):
        self.assertIsInstance(A.read_rss_mb(), float)

    def test_mem_selfcheck_callable(self):
        st = A.State('warno-server1')
        A.mem_selfcheck({'warno-server1': st})  # 不抛异常

    def test_mem_selfcheck_trims_offline(self):
        st = A.State('warno-server1')
        for i in range(150):
            st.players[str(i)] = {'id': str(i), 'online': False}
        st.players['999'] = {'id': '999', 'online': True}
        old = A.read_rss_mb
        try:
            A.read_rss_mb = lambda: 200.0  # 强制超阈值
            A.mem_selfcheck({'warno-server1': st})
        finally:
            A.read_rss_mb = old
        off = [p for p in st.players.values() if not p['online']]
        self.assertLessEqual(len(off), 100)
        self.assertIn('999', st.players)  # 在线不裁


class TestRestartCap(unittest.TestCase):
    def test_cap_three_per_hour(self):
        A._RESTART_HISTORY.clear()
        now = 100000.0
        self.assertTrue(A.restart_allowed(now))
        self.assertTrue(A.restart_allowed(now + 1))
        self.assertTrue(A.restart_allowed(now + 2))
        self.assertFalse(A.restart_allowed(now + 3))
        self.assertTrue(A.restart_allowed(now + 3601))  # 一小时后窗口滑出
        A._RESTART_HISTORY.clear()


if __name__ == '__main__':
    unittest.main()