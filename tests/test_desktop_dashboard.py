import os
import unittest
from unittest import mock

os.environ.setdefault('QT_QPA_PLATFORM', 'offscreen')

import backend as B
from desktop.dashboard import sort_rooms
from desktop.dialogs import SiteDialog
from desktop.main_window import MainWindow
from PySide6.QtWidgets import QApplication
from tests.qt_fakes import FakeApi, InlineRunner, memory_state, room


class TestDesktopDashboard(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.app = QApplication.instance() or QApplication([])

    def make_window(self, api, state=None):
        window = MainWindow(api=api, runner=InlineRunner(),
                            state=state or memory_state())
        self.addCleanup(window.close)
        return window

    def test_alert_room_sorts_before_normal_room(self):
        rooms = [room('2', alerts=0), room('1', alerts=1)]
        ordered = sort_rooms(rooms)
        self.assertEqual(ordered[0]['room'], '1')

    def test_full_and_offline_rooms_sort_before_normal(self):
        rooms = [room('1', online=1, max=20),
                 room('2', online=20, max=20),
                 room('3', container_present=False)]
        self.assertEqual(sort_rooms(rooms)[0]['room'], '3')
        self.assertEqual(sort_rooms(rooms)[1]['room'], '2')

    def test_empty_config_opens_site_dialog(self):
        window = self.make_window(FakeApi(sites={'ok': True, 'sites': [], 'groups': []},
                                          dashboard={'ok': True, 'sites': []}))
        self.assertEqual(len(window.site_dialogs), 1)

    def test_empty_config_prompts_only_once_even_after_cancel(self):
        result = {'ok': True, 'sites': [], 'groups': []}
        window = self.make_window(FakeApi(sites=result, dashboard={'ok': True, 'sites': []}))
        window._sites_done(result)
        self.assertEqual(len(window.site_dialogs), 1)
        window.site_dialogs[0].close()
        window._sites_done(result)
        self.assertEqual(len(window.site_dialogs), 1)

    def test_site_dialog_minimum_height_covers_layout(self):
        dialog = SiteDialog(None, None, groups=[])
        self.addCleanup(dialog.close)
        self.assertGreaterEqual(dialog.minimumHeight(), dialog.layout().minimumSize().height())

    def test_dashboard_renders_real_data_and_enters_room(self):
        api = FakeApi(sites={'ok': True, 'sites': [
            {'id': 's', 'name': '测试', 'has_agent': True}], 'groups': []},
            dashboard={'ok': True, 'sites': [
                {'id': 's', 'name': '测试', 'has_agent': True, 'alerts': [],
                 'rooms': [room('1')], 'ts': 1}]},
            set_site={'ok': True})
        window = self.make_window(api)
        self.assertEqual(len(window.dashboard.room_cards), 1)
        window.show_room('s', '1')
        self.assertEqual(window.room_tabs.count(), 5)
        self.assertEqual([window.room_tabs.tabText(i) for i in range(5)],
                         ['玩家', '控制台', '游戏设置', '地图', '单位封禁'])
        self.assertIn(('set_site', 's'), api.calls)

    def test_dashboard_search_and_site_filter(self):
        window = self.make_window(FakeApi(
            sites={'ok': True, 'sites': [], 'groups': []},
            dashboard={'ok': True, 'sites': []}))
        window.dashboard.apply_data({'sites': [
            {'id': 'a', 'name': 'A', 'rooms': [room('1', name='前线')], 'alerts': []},
            {'id': 'b', 'name': 'B', 'rooms': [room('2', name='后勤')], 'alerts': []}]})
        window.dashboard.search.setText('前线')
        self.assertEqual(list(window.dashboard.room_cards), [('a', '1')])
        window.dashboard.search.clear()
        window.dashboard.site_filter.setCurrentIndex(2)
        self.assertEqual(list(window.dashboard.room_cards), [('b', '2')])

    def test_site_dialog_test_and_save_use_api(self):
        api = FakeApi(test_site={'ok': True, 'message': '连接成功'},
                      save_site={'ok': True, 'id': 's'})
        dialog = SiteDialog(api, InlineRunner(), groups=[{'id': 'g', 'name': '组'}])
        dialog.site_id.setText('s')
        dialog.name.setText('测试')
        dialog.host.setText('127.0.0.1')
        dialog.test_connection()
        self.assertEqual(api.last_call[0], 'test_site')
        dialog.save()
        self.assertEqual(api.last_call[0], 'save_site')
        self.assertEqual(api.last_call[1], 'g')
        self.assertFalse(dialog.isVisible())

    def test_window_state_saved_on_close(self):
        state = memory_state({'theme': 'brass', 'view': 'teams'})
        window = self.make_window(FakeApi(
            sites={'ok': True, 'sites': [], 'groups': []},
            dashboard={'ok': True, 'sites': []}), state=state)
        window.current_site = 's'
        window.current_room = '2'
        window.close()
        self.assertEqual(state.saved['theme'], 'brass')
        self.assertEqual(state.saved['site'], 's')
        self.assertEqual(state.saved['room'], '2')
        self.assertEqual(state.saved['view'], 'teams')

    def test_create_server_does_not_open_browser_or_heartbeat(self):
        ctl = mock.Mock()
        with mock.patch.object(B.threading, 'Thread', wraps=B.threading.Thread) as threads:
            srv, actual, port = B.create_server(ctl)
        try:
            self.assertIs(actual, ctl)
            self.assertGreater(port, 0)
            self.assertFalse(hasattr(B, 'webbrowser'))
            names = [call.kwargs.get('name') for call in threads.call_args_list]
            self.assertIn('local-api', names)
            self.assertNotIn('heartbeat', names)
        finally:
            srv.shutdown()
            srv.server_close()


if __name__ == '__main__':
    unittest.main()
