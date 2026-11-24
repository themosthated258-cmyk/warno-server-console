import os
import unittest

os.environ.setdefault('QT_QPA_PLATFORM', 'offscreen')

from desktop.players import PlayersPage, player_values
from PySide6.QtWidgets import QApplication
from tests.qt_fakes import FakeApi, InlineRunner, player, snapshot

COLUMNS = PlayersPage.COLUMNS


class TestDesktopPlayerColumns(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.app = QApplication.instance() or QApplication([])

    def test_online_ready_removed_steamid_prominent(self):
        self.assertNotIn('在线', COLUMNS)
        self.assertNotIn('准备', COLUMNS)
        self.assertEqual(COLUMNS[1:], ['游戏名称', '等级', 'Elo', 'ID', 'SteamID',
                                      '师属阵营', '师 / 卡组', '禁卡'])
        values = player_values(player('1', steam_id='76561198000000001'))
        self.assertEqual(len(values), len(COLUMNS))
        self.assertEqual(values[PlayersPage.COL_STEAM], '76561198000000001')
        self.assertEqual(values[PlayersPage.COL_ID], '1')

    def test_team_slot_click_fires_once_after_rerenders(self):
        calls = []
        page = PlayersPage(FakeApi(), InlineRunner(), '1',
                           on_view_deck=lambda pid: calls.append(pid))
        self.addCleanup(page.close)
        page.apply_snapshot(snapshot([player('1', coal='0')]))
        page._render_teams()
        page._render_teams()
        page.team_slots[0].click()
        self.assertEqual(calls, ['1'])

    def test_team_slot_has_context_menu_policy(self):
        from PySide6.QtCore import Qt
        page = PlayersPage(FakeApi(), InlineRunner(), '1')
        self.addCleanup(page.close)
        self.assertEqual(page.team_slots[0].contextMenuPolicy(), Qt.CustomContextMenu)


if __name__ == '__main__':
    unittest.main()