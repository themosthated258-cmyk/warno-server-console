import json
import os
import tempfile
import unittest
from pathlib import Path

os.environ.setdefault('QT_QPA_PLATFORM', 'offscreen')

import backend
from desktop.map_pool import MapPool
from desktop.players import PlayersPage
from desktop.theme import THEMES, apply_theme
from PySide6.QtTest import QTest
from PySide6.QtWidgets import QApplication
from tests.qt_fakes import FakeApi, InlineRunner, player, snapshot


class TestRealDataRegressions(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.app = QApplication.instance() or QApplication([])

    def test_empty_local_map_pool_falls_back_to_official(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / 'maps_pool.json'
            path.write_text(json.dumps({'version': 1, 'maps': []}), encoding='utf-8')
            official = [{'code': '_A', 'name': 'Alpha', 'zh': '甲'}]
            pool = MapPool(path, official).load()
            self.assertEqual([row['code'] for row in pool.maps], ['_A'])

    def test_room_name_does_not_expose_container(self):
        with tempfile.TemporaryDirectory() as tmp:
            ctl = backend.Controller(base_dir=tmp, res_dir=str(Path(backend.__file__).parent),
                                     start_threads=False)
            try:
                rooms = ctl._summary_rooms({'warno-server6': {'server_name': None}})
                self.assertEqual(rooms['6']['name'], '房间 6')
                named = ctl._summary_rooms({'warno-server6': {'server_name': '真实服务器名'}})
                self.assertEqual(named['6']['name'], '真实服务器名')
            finally:
                ctl.stop()

    def test_players_page_filters_by_room(self):
        page = PlayersPage(FakeApi(), InlineRunner(), '9')
        self.addCleanup(page.close)
        page.apply_snapshot(snapshot([player('1', room='9'), player('2', room='1')]))
        self.assertEqual(set(page.players), {'1'})
        self.assertIn('1 名在线玩家', page.status.text())


if __name__ == '__main__':
    unittest.main()
