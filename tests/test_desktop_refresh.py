import os
import unittest
from pathlib import Path

os.environ.setdefault('QT_QPA_PLATFORM', 'offscreen')

from desktop.dashboard import Dashboard
from desktop.main_window import MainWindow
from desktop.room import RoomPage
from desktop.state import History
from PySide6.QtWidgets import QApplication
from tests.qt_fakes import FakeApi, InlineRunner, memory_state, room


def site_data(*rooms):
    return {'sites': [{'id': 's1', 'name': '站一', 'has_agent': True,
                       'rooms': list(rooms)}]}


class TestDesktopRefresh(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.app = QApplication.instance() or QApplication([])

    def test_dashboard_polls_every_500ms(self):
        # 仪表盘每 2 秒才刷一次，是「人数变化上屏慢」里最大的一段等待；读的是本机内存，刷勤没有代价
        window = MainWindow(api=FakeApi(sites={'ok': True, 'sites': [], 'groups': []},
                                        dashboard={'ok': True, 'sites': []}),
                            runner=InlineRunner(), state=memory_state())
        self.addCleanup(window.close)
        self.assertLessEqual(window.timer.interval(), 500)

    def test_room_players_poll_every_500ms(self):
        page = RoomPage(FakeApi(set_site={'ok': True}, maps_pool={'ok': True, 'maps': []}),
                        InlineRunner(), 'site1', '1', on_back=lambda: None,
                        history=History(Path(os.devnull), enabled=False))
        self.addCleanup(page.close)
        self.assertEqual(page.timer.interval(), 500)

    def test_cards_reused_and_updated_not_rebuilt(self):
        dash = Dashboard(on_enter=lambda *args: None)
        self.addCleanup(dash.close)
        dash.apply_data(site_data(room('1', online=2)))
        key = ('s1', '1')
        card = dash.room_cards[key]
        self.assertIn('2 / 20', card.count_label.text())
        dash.apply_data(site_data(room('1', online=5)))
        self.assertIs(dash.room_cards[key], card)
        self.assertIn('5 / 20', card.count_label.text())

    def test_vanished_room_card_removed(self):
        dash = Dashboard(on_enter=lambda *args: None)
        self.addCleanup(dash.close)
        dash.apply_data(site_data(room('1'), room('2')))
        self.assertEqual(len(dash.room_cards), 2)
        dash.apply_data(site_data(room('1')))
        self.assertEqual(list(dash.room_cards), [('s1', '1')])

    def test_alert_room_moves_to_front(self):
        dash = Dashboard(on_enter=lambda *args: None)
        self.addCleanup(dash.close)
        dash.apply_data(site_data(room('1'), room('2')))
        dash.apply_data(site_data(room('1'), room('2', alerts=1)))
        self.assertEqual(dash.grid.indexOf(dash.room_cards[('s1', '2')]), 0)
        self.assertEqual(dash.grid.indexOf(dash.room_cards[('s1', '1')]), 1)

    def test_quiet_refresh_keeps_button_and_status_calm(self):
        from tests.qt_fakes import make_players_page
        page = make_players_page(players=[])
        self.addCleanup(page.close)
        page.refresh(quiet=True)
        self.assertTrue(page.refresh_button.isEnabled())
        self.assertNotIn('正在刷新', page.status.text())
        self.assertIn('没有在线玩家', page.status.text())


if __name__ == '__main__':
    unittest.main()