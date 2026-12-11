import os
import time
import unittest

os.environ.setdefault('QT_QPA_PLATFORM', 'offscreen')

from desktop.dialogs import BanDialog, BanListDialog
from desktop.players import PlayersPage
from PySide6.QtCore import QEvent, QPoint, Qt
from PySide6.QtWidgets import QApplication
from tests.qt_fakes import (
    FakeApi, InlineRunner, make_players_page, player, room, snapshot)


class TestDesktopPlayers(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.app = QApplication.instance() or QApplication([])

    def test_refresh_preserves_checked_ids_and_scroll(self):
        players = [player(str(n)) for n in range(1, 31)]
        page = make_players_page(players=players)
        self.addCleanup(page.runner.shutdown)
        page.resize(1000, 420)
        page.show()
        QApplication.processEvents()
        page.check('1')
        page.table.verticalScrollBar().setValue(1)
        self.assertEqual(page.table.verticalScrollBar().value(), 1)
        page.apply_snapshot(snapshot(players=[player('1', name='新名')] + players[1:]))
        self.assertEqual(page.selected_ids(), ['1'])
        self.assertEqual(page.table.verticalScrollBar().value(), 1)
        self.assertEqual(page.player_items['1'][PlayersPage.COL_NAME].text(), '新名')

    def test_refresh_removes_only_missing_rows(self):
        page = make_players_page(players=[player('1'), player('2')])
        original = page.player_items['1'][1]
        page.apply_snapshot(snapshot(players=[player('1')]))
        self.assertNotIn('2', page.player_items)
        self.assertIs(page.player_items['1'][1], original)
        self.assertEqual(page.table.rowCount(), 1)

    def test_check_column_is_a_glyph_and_toggles_on_click(self):
        page = make_players_page(players=[player('1')])
        self.assertEqual(page.player_items['1'][PlayersPage.COL_CHECK].text(),
                         PlayersPage.CHECK_EMPTY)
        page.table.cellClicked.emit(0, PlayersPage.COL_CHECK)
        self.assertEqual(page.selected_ids(), ['1'])
        self.assertEqual(page.player_items['1'][PlayersPage.COL_CHECK].text(),
                         PlayersPage.CHECK_MARK)
        page.table.cellClicked.emit(0, PlayersPage.COL_CHECK)
        self.assertEqual(page.selected_ids(), [])

    def test_double_click_on_a_row_opens_the_deck(self):
        calls = []
        page = PlayersPage(FakeApi(), InlineRunner(), '1',
                           on_view_deck=lambda pid: calls.append(pid))
        self.addCleanup(page.close)
        page.apply_snapshot(snapshot([player('7')]))
        page.table.doubleClicked.emit(page.table.model().index(0, PlayersPage.COL_DECK))
        self.assertEqual(calls, ['7'])

    def test_team_view_has_twenty_slots(self):
        page = make_players_page(players=[])
        page.set_view('teams')
        self.assertEqual(page.team_slots.count(), 20)
        self.assertEqual(page.team_slots[0].text(), '空槽 · 可进')
        page.apply_snapshot(snapshot(players=[player('7', coal='0')]))
        self.assertIn('玩家7', page.team_slots[0].text())

    def test_search_matches_id_name_and_steam(self):
        page = make_players_page(players=[player('1'), player('2', name='Karl')])
        page.search.setText('karl')
        self.assertEqual(set(page.player_items), {'2'})
        page.search.setText(player('1')['steam_id'])
        self.assertEqual(set(page.player_items), {'1'})

    def test_unban_scope_is_explicit(self):
        dlg = BanDialog(mode='unban')
        dlg.scope.setCurrentText('本房间')
        self.assertEqual(dlg.params()['rooms_scope'], 'room')
        dlg.scope.setCurrentText('该站点全部房间')
        self.assertEqual(dlg.params()['rooms_scope'], 'all')

    def test_ban_duration_units(self):
        dlg = BanDialog()
        dlg.duration.setValue(2)
        for unit, hours in (('时', 2), ('天', 48), ('月', 1440), ('年', 17520), ('永久', 999999)):
            dlg.unit.setCurrentText(unit)
            self.assertEqual(dlg.hours_value(), hours)

    def test_batch_action_uses_each_selected_id_and_restores_buttons(self):
        api = FakeApi(action={'ok': True})
        page = make_players_page(players=[player('1'), player('2')], api=api)
        page.check('1')
        page.check('2')
        page.perform_action('kick', {}, ['1', '2'])
        actions = [call for call in api.calls if call[0] == 'action']
        self.assertEqual(len(actions), 2)
        self.assertEqual(actions[0][1], 'kick')
        self.assertEqual(actions[0][2]['pid'], '1')
        self.assertIn('成功 2', page.status.text())
        self.assertTrue(page.action_buttons[0].isEnabled())

    def test_offline_id_action_is_always_available(self):
        api = FakeApi(action={'ok': True})
        page = make_players_page(players=[], api=api)
        page.offline_id.setText('765611')
        page.perform_offline('ban', {'hours': 24, 'rooms_scope': 'all'})
        call = [c for c in api.calls if c[0] == 'action'][-1]
        self.assertEqual(call[2]['ids'], ['765611'])
        self.assertEqual(call[2]['rooms_scope'], 'all')
        self.assertTrue(page.offline_id.isEnabled())

    def test_ban_list_refresh_and_unban_scope(self):
        expiry = int(time.time()) + 3600
        api = FakeApi(ban_list={'ok': True, 'bans': {'7': expiry}},
                      action={'ok': True})
        dialog = BanListDialog(api, InlineRunner(), '1')
        dialog.refresh()
        self.assertEqual(dialog.table.rowCount(), 1)
        self.assertEqual(dialog.table.item(0, 0).text(), '7')
        dialog.table.selectRow(0)
        dialog.unban_selected(scope='room')
        action = [c for c in api.calls if c[0] == 'action'][-1]
        self.assertEqual(action[1], 'unban')
        self.assertEqual(action[2]['rooms_scope'], 'room')

    def test_team_view_right_click_has_the_same_actions_as_the_table(self):
        seen = {}

        class Page(PlayersPage):
            def _exec_menu(self, menu, global_position, handlers):
                seen['texts'] = [action.text() for action in menu.actions()
                                 if not action.isSeparator()]
                kick = next(action for action in menu.actions() if action.text() == '踢出')
                handlers[kick]()

        page = Page(FakeApi(), InlineRunner(), '1')
        self.addCleanup(page.close)
        page.apply_snapshot(snapshot([player('7')]))
        slot = page.team_slots[0]
        slot.setProperty('pid', '7')
        page.team_context_menu(slot, QPoint(1, 1))
        for text in ('踢出', '封禁', '解封', '改名', '改卡组', '推送合规卡组',
                     '跳边北约', '跳边华约', '查看卡组', '复制玩家名称',
                     '复制玩家 ID', '复制 SteamID', '复制卡组码'):
            self.assertIn(text, seen['texts'])
        self.assertIn(('action', 'kick', {'room': '1', 'pid': '7'}), page.api.calls)

    def test_stopped_container_explains_an_empty_player_list(self):
        page = make_players_page()
        page.apply_snapshot(snapshot([], rooms=[room('1', running=False)]))
        self.assertIn('容器未运行', page.status.text())

    def test_snapshot_arriving_after_close_is_ignored(self):
        page = make_players_page(players=[player('1')])
        self.addCleanup(page.runner.shutdown)
        page.show()
        QApplication.processEvents()
        page.deleteLater()
        QApplication.sendPostedEvents(None, QEvent.DeferredDelete)
        QApplication.processEvents()
        page.apply_snapshot(snapshot(players=[player('2')]))
        self.assertIsNone(page.current_pid())

    def test_leaving_player_after_header_sort_keeps_other_rows(self):
        """点表头排序后有人离开：只能删走掉的那一行，别人的行不能被误删。"""
        players = [player('1'), player('2'), player('3')]
        page = make_players_page(players=players)
        page.table.sortItems(PlayersPage.COL_ID, Qt.DescendingOrder)   # 相当于点了一下表头
        page.apply_snapshot(snapshot(players=[players[1], player('3', name='新名3')]))
        self.assertEqual(sorted(page.player_items), ['2', '3'])
        self.assertEqual(page.table.rowCount(), 2)
        self.assertEqual(page.player_items['3'][PlayersPage.COL_NAME].text(), '新名3')
        self.assertEqual(page.table.item(page.row_by_id['3'], PlayersPage.COL_ID).text(), '3')


if __name__ == '__main__':
    unittest.main()
