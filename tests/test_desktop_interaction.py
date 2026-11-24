import os
import unittest

os.environ.setdefault('QT_QPA_PLATFORM', 'offscreen')

from PySide6.QtCore import QEvent, QPoint, QPointF, Qt
from PySide6.QtGui import QMouseEvent
from PySide6.QtWidgets import QApplication, QMessageBox, QPushButton
from tests.qt_fakes import FakeApi, FakeRunner, make_settings_page, player, snapshot


class TestDesktopInteraction(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.app = QApplication.instance() or QApplication([])

    def test_apply_button_shows_busy_text_and_restores(self):
        page = make_settings_page()
        page.runner = FakeRunner()
        self.addCleanup(page.close)
        page.apply_one('InitMoney')
        self.assertEqual(page.apply_buttons['InitMoney'].text(), '应用中…')
        page.on_applied('InitMoney', {'ok': True, 'runtime_ok': True, 'persist_ok': True})
        self.assertEqual(page.apply_buttons['InitMoney'].text(), '应用')
        self.assertIn('已立即生效', page.cards['InitMoney'].status.text())
        page._fade_status('InitMoney')
        self.assertEqual(page.cards['InitMoney'].status.text(), '')

    def test_new_player_row_flashes_then_clears(self):
        from desktop.players import PlayersPage
        from tests.qt_fakes import InlineRunner
        page = PlayersPage(FakeApi(), InlineRunner(), '1')
        self.addCleanup(page.close)
        page.apply_snapshot(snapshot([player('1')]))
        page.apply_snapshot(snapshot([player('1'), player('2')]))
        items = page.player_items['2']
        name_item = items[page.COL_NAME]
        self.assertTrue(name_item.background().color().alpha() > 0)
        page._clear_flash('2')
        self.assertEqual(name_item.background().color().alpha(), 0)

    def test_confirm_box_defaults_to_cancel(self):
        from desktop.widgets import confirm_box
        box = confirm_box(None, '重启确认', '确定重启？')
        self.assertEqual(box.defaultButton(), box.button(QMessageBox.Cancel))
        self.assertIn('确定', box.text())

    def test_dashboard_double_click_enters_room(self):
        from desktop.dashboard import Dashboard
        entered = []
        dash = Dashboard(on_enter=lambda *args: entered.append(args))
        self.addCleanup(dash.close)
        dash.apply_data({'sites': [{'id': 's1', 'name': '站', 'has_agent': True,
                                    'rooms': [{'room': '1', 'name': '房1', 'online': 0,
                                               'max': 20, 'phase': '等待玩家'}]}]})
        card = dash.room_cards[('s1', '1')]
        event = QMouseEvent(QEvent.MouseButtonDblClick, QPointF(10, 10), QPointF(10, 10),
                            Qt.LeftButton, Qt.LeftButton, Qt.NoModifier)
        self.app.sendEvent(card, event)
        self.assertEqual(entered, [('s1', '1', 'players')])

    def test_buttons_get_pointing_hand_cursor(self):
        from desktop import theme as th
        button = QPushButton('测试')
        th.tone(button, 'primary')
        self.assertEqual(button.cursor().shape(), Qt.PointingHandCursor)


if __name__ == '__main__':
    unittest.main()