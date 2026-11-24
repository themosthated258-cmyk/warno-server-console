# -*- coding: utf-8 -*-
"""BUG-024 回归：玩家换房后不能被旧房间的快照「拉回」。

采集器的在线名单是 60 秒一次的 RCON 快照。玩家 A 房出 → B 房进之后，
A 房那份旧快照里还有他；合并名单时必须按房间看进/出时间，
且结果与两个房间的处理顺序无关。
"""
import os
import unittest

os.environ.setdefault('QT_QPA_PLATFORM', 'offscreen')

from tests.fakes_v2 import bare_controller

JOIN = 'Client added in session (EugNetId : %s, UserSessionId : 1)'
LEAVE = 'Disconnecting client %s with IP 1.2.3.4'
SNAP = 1000.0          # 两份快照都拍在换房之前


class TestRosterAcrossRooms(unittest.TestCase):
    def ctl(self):
        c, _ = bare_controller(agent=True)
        c.cursors = {}
        c._apply_deck = lambda *a, **k: None
        c._banned_ids = lambda *a, **k: set()
        return c

    def state(self, ids, at=SNAP):
        return {'online_source': 'rcon', 'rcon_at': at,
                'online_players': [{'id': i} for i in ids]}

    def ev(self, at, line, pid):
        return [{'at': at, 'line': line % pid}]

    def in_room(self, c, rk):
        return sorted(pid for pid, p in c.cache['s']['players'].items()
                      if p.get('online') and p.get('room') == rk)

    def switch(self, c, old_first, with_leave=True):
        """人原本在 6 号房（快照里有他），然后 6 出、3 进。"""
        c._ingest_room('s', '6', {}, self.state(['1']), [])
        old_lines = self.ev(1010.0, LEAVE, '1') if with_leave else []
        new_lines = self.ev(1011.0, JOIN, '1')
        old_state, new_state = self.state(['1']), self.state([])
        if old_first:
            c._ingest_room('s', '6', {}, old_state, old_lines)
            c._ingest_room('s', '3', {}, new_state, new_lines)
        else:
            c._ingest_room('s', '3', {}, new_state, new_lines)
            c._ingest_room('s', '6', {}, old_state, old_lines)

    def test_switch_room_is_not_pulled_back(self):
        for old_first in (True, False):
            with self.subTest(old_room_processed_first=old_first):
                c = self.ctl()
                self.switch(c, old_first)
                self.assertEqual(self.in_room(c, '3'), ['1'])
                self.assertEqual(self.in_room(c, '6'), [])

    def test_old_snapshot_keeps_arriving_every_poll(self):
        c = self.ctl()
        self.switch(c, old_first=True)
        for _ in range(5):        # 60 秒内每轮都会再拿到 6 号房那份旧快照
            c._ingest_room('s', '6', {}, self.state(['1']), [])
            c._ingest_room('s', '3', {}, self.state([]), [])
        self.assertEqual(self.in_room(c, '3'), ['1'])
        self.assertEqual(self.in_room(c, '6'), [])

    def test_missing_leave_event_still_leaves_old_room(self):
        # 日志漏了 6 号房那行离房：只要他进了 3 号房，6 号房旧快照就不算数
        for old_first in (True, False):
            with self.subTest(old_room_processed_first=old_first):
                c = self.ctl()
                self.switch(c, old_first, with_leave=False)
                self.assertEqual(self.in_room(c, '3'), ['1'])
                self.assertEqual(self.in_room(c, '6'), [])

    def test_late_leave_from_old_room_does_not_hide_player(self):
        c = self.ctl()
        c._ingest_room('s', '3', {}, self.state([]), self.ev(1011.0, JOIN, '1'))
        c._ingest_room('s', '6', {}, self.state(['1']), self.ev(1010.0, LEAVE, '1'))
        self.assertEqual(self.in_room(c, '3'), ['1'])

    def test_comes_back_to_old_room(self):
        c = self.ctl()
        c._ingest_room('s', '6', {}, self.state(['1']), self.ev(1005.0, LEAVE, '1'))
        c._ingest_room('s', '3', {}, self.state([]), self.ev(1006.0, JOIN, '1'))
        c._ingest_room('s', '3', {}, self.state([]), self.ev(1008.0, LEAVE, '1'))
        c._ingest_room('s', '6', {}, self.state(['1']), self.ev(1009.0, JOIN, '1'))
        self.assertEqual(self.in_room(c, '6'), ['1'])
        self.assertEqual(self.in_room(c, '3'), [])

    def test_rejoin_same_room_after_snapshot(self):
        c = self.ctl()
        c._ingest_room('s', '6', {}, self.state(['1']), [])
        c._ingest_room('s', '6', {}, self.state(['1']), self.ev(1001.0, LEAVE, '1'))
        c._ingest_room('s', '6', {}, self.state(['1']), self.ev(1002.0, JOIN, '1'))
        self.assertEqual(self.in_room(c, '6'), ['1'])

    def test_left_room_stays_empty_after_fresh_snapshot(self):
        c = self.ctl()
        self.switch(c, old_first=True)
        c._ingest_room('s', '6', {}, self.state([], at=1060.0), [])
        c._ingest_room('s', '3', {}, self.state(['1'], at=1061.0), [])
        self.assertEqual(self.in_room(c, '3'), ['1'])
        self.assertEqual(self.in_room(c, '6'), [])


if __name__ == '__main__':
    unittest.main()
