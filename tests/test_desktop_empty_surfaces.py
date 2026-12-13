import os
import gc
import unittest
from pathlib import Path

os.environ.setdefault('QT_QPA_PLATFORM', 'offscreen')

from desktop.console import ConsolePage
from desktop.dialogs import ServerManagerDialog
from desktop.players import PlayersPage
from desktop.room import RoomPage
from desktop.state import History
from desktop.system_pages import AuditPage, SelfcheckPage
from desktop.theme import THEMES, apply_theme
from PySide6.QtTest import QTest
from PySide6.QtWidgets import (
    QApplication, QLabel, QListWidget, QPushButton, QTableWidget, QTextEdit)
from tests.qt_fakes import (
    FakeApi, FakeRunner, InlineRunner, player, room, snapshot)


class TestDesktopEmptySurfaces(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.app = QApplication.instance() or QApplication([])
        cls._widgets = []

    @classmethod
    def tearDownClass(cls):
        # 这些页面和控件互相引用，只能等垃圾回收来收；而垃圾回收可能正好发生在
        # 界面库内部操作的中途，会让后面的测试崩溃（BUG-031）。
        # 所以在这里（安全的时间点）先把它们真正销毁，再主动回收一次。
        for widget in cls._widgets:
            widget.deleteLater()
        cls.app.processEvents()
        cls._widgets = []
        gc.collect()

    def _track(self, widget):
        self._widgets.append(widget)
        self.addCleanup(widget.close)

    def rendered(self, widget, x, y):
        widget.resize(240, 160)
        widget.show()
        QTest.qWait(40)
        self._track(widget)
        return widget.grab().toImage().pixelColor(x, y).name().lower()

    def test_empty_list_uses_dark_panel(self):
        apply_theme(self.app, 'graphite')
        widget = QListWidget()
        self.assertEqual(self.rendered(widget, 120, 80), THEMES['graphite']['PANEL'].lower())

    def test_console_output_uses_dark_input(self):
        apply_theme(self.app, 'graphite')
        widget = QTextEdit()
        self.assertEqual(self.rendered(widget, 120, 80), THEMES['graphite']['INPUT'].lower())

    def test_table_corner_uses_dark_header(self):
        apply_theme(self.app, 'graphite')
        widget = QTableWidget(0, 3)
        widget.setHorizontalHeaderLabels(['一', '二', '三'])
        self.assertEqual(self.rendered(widget, 3, 3), THEMES['graphite']['HEADER'].lower())

    def test_table_vertical_header_uses_dark_header(self):
        apply_theme(self.app, 'graphite')
        widget = QTableWidget(3, 3)
        widget.setHorizontalHeaderLabels(['一', '二', '三'])
        self.assertEqual(self.rendered(widget, 3, 50), THEMES['graphite']['HEADER'].lower())

    def test_scrollbar_track_not_white(self):
        apply_theme(self.app, 'graphite')
        widget = QListWidget()
        for index in range(60):
            widget.addItem('行 %d' % index)
        widget.resize(240, 160)
        widget.show()
        QTest.qWait(40)
        self._track(widget)
        track = widget.grab().toImage().pixelColor(236, 80).name().lower()
        self.assertNotIn(track, ('#ffffff', '#f0f0f0', '#efefef', '#e8e8e8'))

    def test_server_manager_empty_hint(self):
        dialog = ServerManagerDialog(FakeApi(), FakeRunner(), {'sites': [], 'groups': []},
                                     lambda: None)
        self.addCleanup(dialog.close)
        dialog.show()
        QTest.qWait(20)
        hint = dialog.findChild(QLabel, 'emptyHint')
        self.assertIsNotNone(hint)
        self.assertTrue(hint.isVisible())
        self.assertIn('尚未添加服务器', hint.text())

    def test_server_manager_hint_hidden_with_sites(self):
        dialog = ServerManagerDialog(
            FakeApi(), FakeRunner(),
            {'sites': [{'id': 's1', 'name': '站点', 'has_agent': True}], 'groups': []},
            lambda: None)
        self.addCleanup(dialog.close)
        dialog.show()
        QTest.qWait(20)
        hint = dialog.findChild(QLabel, 'emptyHint')
        self.assertIsNotNone(hint)
        self.assertFalse(hint.isVisible())

    def test_players_empty_snapshot_explains_zero(self):
        page = PlayersPage(FakeApi(), InlineRunner(), '1')
        self._track(page)
        page.apply_snapshot(snapshot([]))
        self.assertIn('没有在线玩家', page.status.text())

    def test_console_has_empty_placeholder(self):
        page = ConsolePage(FakeApi(maps_pool={'ok': True, 'maps': []}), InlineRunner(),
                           '1', history=History(Path(os.devnull), enabled=False))
        self._track(page)
        self.assertTrue(page.output.placeholderText())

    def test_room_summary_updates_from_snapshot(self):
        data = snapshot([player('1')], rooms=[room('1', online=1, max=20,
                                                   phase='对战中', map_zh='黑森州')])
        api = FakeApi(snapshot=data, set_site={'ok': True},
                      maps_pool={'ok': True, 'maps': []})
        page = RoomPage(api, InlineRunner(), 'site1', '1', on_back=lambda: None,
                        history=History(Path(os.devnull), enabled=False))
        self._track(page)
        page.players_page.apply_snapshot(data)
        self.assertIn('1 / 20', page.summary.text())
        self.assertIn('黑森州', page.summary.text())

    def test_console_refresh_waits_for_command_before_snapshot(self):
        refreshed = []
        api = FakeApi(rcon_exec={'ok': True, 'reply': 'Client List :'},
                      maps_pool={'ok': True, 'maps': []})
        runner = FakeRunner()
        page = ConsolePage(api, runner, '1', history=History(Path(os.devnull), enabled=False),
                           on_players_refresh=lambda: refreshed.append(True))
        self._track(page)
        page.refresh_players()
        self.assertEqual(refreshed, [])
        command = next(item for item in runner.submissions if item[0] == 'console:1')
        display = next(button for button in page.findChildren(QPushButton)
                       if button.text() == '刷新玩家')
        self.assertFalse(display.isEnabled())
        command[2](command[1]())
        self.assertEqual(refreshed, [True])
        self.assertTrue(display.isEnabled())

    def test_selfcheck_has_intro_and_auto_runs_on_show(self):
        runner = FakeRunner()
        page = SelfcheckPage(FakeApi(selfcheck={'ok': True, 'items': []}), runner)
        self._track(page)
        self.assertIn('体检', page.intro.text())
        self.assertFalse(page.empty_hint.isHidden())
        page.show()
        QTest.qWait(20)
        self.assertTrue(any(item[0] == 'selfcheck' for item in runner.submissions))

    def test_selfcheck_status_in_chinese_and_hint_hidden(self):
        page = SelfcheckPage(FakeApi(selfcheck={'ok': True, 'items': [
            {'key': 'a', 'name': '采集器', 'status': 'ok', 'detail': '1 ms', 'fix': ''},
            {'key': 'b', 'name': '数据', 'status': 'warn', 'detail': '6 s', 'fix': ''},
            {'key': 'c', 'name': 'RCON', 'status': 'fail', 'detail': '断', 'fix': '重启'}]}),
            InlineRunner())
        self._track(page)
        page.run()
        self.assertEqual(page.table.item(0, 1).text(), '正常')
        self.assertEqual(page.table.item(1, 1).text(), '注意')
        self.assertEqual(page.table.item(2, 1).text(), '失败')
        self.assertEqual(page.row_status(2), 'fail')
        self.assertTrue(page.empty_hint.isHidden())

    def test_audit_empty_hint_tracks_rows(self):
        page = AuditPage(FakeApi(audit_list={'ok': True, 'items': [], 'total': 0}),
                         InlineRunner())
        self._track(page)
        self.assertFalse(page.empty_hint.isHidden())
        page.refresh()
        self.assertFalse(page.empty_hint.isHidden())
        page.api.results['audit_list'] = {'ok': True, 'items': [
            {'ts': 1, 'site': 's', 'room': '1', 'action': 'ban', 'target': 'x', 'result': {}}],
            'total': 1}
        page.refresh()
        self.assertTrue(page.empty_hint.isHidden())

    def test_dashboard_empty_hint_tracks_rooms(self):
        from desktop.dashboard import Dashboard
        dash = Dashboard(on_enter=lambda *args: None)
        self.addCleanup(dash.close)
        dash.apply_data({'sites': []})
        self.assertFalse(dash.empty_hint.isHidden())
        dash.apply_data({'sites': [{'id': 's1', 'name': '站', 'rooms': [room('1')]}]})
        self.assertTrue(dash.empty_hint.isHidden())

    def test_guard_save_button_visible_at_min_width(self):
        from desktop.guard import GuardPage
        page = GuardPage(FakeApi(guard_cfg={'ok': True, 'rooms': {'1': {'enabled': False,
                                                                        'banned': []}}}),
                         InlineRunner(), '1')
        self._track(page)
        page.resize(1080, 700)
        page.show()
        QTest.qWait(30)
        self.assertLessEqual(page.save_button.x() + page.save_button.width(), page.width())
        self.assertLessEqual(page.enabled.x() + page.enabled.width(), page.width())


if __name__ == '__main__':
    unittest.main()
