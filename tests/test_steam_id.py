# -*- coding: utf-8 -*-
import os
import sys
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.dirname(HERE))

from tests.fakes_v2 import make_controller


class TestSteamId(unittest.TestCase):
    def setUp(self):
        self.c = make_controller()
        self.addCleanup(self.c._test_tmp.cleanup)

    def test_steam64_from_agent_flows_to_snapshot(self):
        state = {'online_players': [
            {'id': '7', 'name': 'Crunchy', 'steam64': '76561198000000007'}]}
        self.c._ingest_room('s', '1', {}, state, [])
        snap = self.c.snapshot()
        row = next(p for p in snap['players'] if p['id'] == '7')
        self.assertEqual(row['steam_id'], '76561198000000007')

    def test_missing_steam64_stays_none(self):
        state = {'online_players': [{'id': '8', 'name': '无Steam'}]}
        self.c._ingest_room('s', '1', {}, state, [])
        snap = self.c.snapshot()
        row = next(p for p in snap['players'] if p['id'] == '8')
        self.assertIsNone(row['steam_id'])


if __name__ == '__main__':
    unittest.main()