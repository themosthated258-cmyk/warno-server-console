import os
import tempfile
import unittest
from pathlib import Path

os.environ.setdefault('QT_QPA_PLATFORM', 'offscreen')

from desktop.console import ConsolePage
from desktop.dialogs import HistoryDialog
from desktop.state import History
from PySide6.QtCore import Qt
from PySide6.QtTest import QTest
from PySide6.QtWidgets import QApplication
from tests.qt_fakes import FakeApi, InlineRunner


class TestDesktopConsole(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.app = QApplication.instance() or QApplication([])

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.history_path = Path(self.tmp.name) / 'history.txt'

    def make_console(self, reply='Ok.', api=None):
        history = History(self.history_path, enabled=True, max_items=200)
        api = api or FakeApi(rcon_exec={'ok': True, 'reply': reply},
                             maps_pool={'ok': True, 'maps': [
                                 {'code': '_2x2_Hesse_1vs1_CONQ_DUEL', 'zh': '黑森州'}]})
        page = ConsolePage(api, InlineRunner(), '1', history=history)
        self.addCleanup(page.runner.shutdown)
        return page

    def test_console_appends_command_and_server_reply(self):
        page = self.make_console(reply='Ok.\nPlayer list')
        page.input.setText('display_all_clients')
        page.send()
        self.assertIn('> display_all_clients', page.output.toPlainText())
        self.assertIn('Ok.\nPlayer list', page.output.toPlainText())
        self.assertTrue(page.send_button.isEnabled())

    def test_single_refresh_button_no_duplicate(self):
        page = self.make_console()
        texts = [button.text() for button in page.quick_buttons]
        self.assertNotIn('display_all_clients', texts)
        self.assertEqual(texts.count('刷新玩家'), 1)
        page.refresh_players()
        self.assertIn('> display_all_clients', page.output.toPlainText())

    def test_history_up_down_and_max_items(self):
        history = History(self.history_path, enabled=True, max_items=2)
        history.remember('one')
        history.remember('two')
        history.remember('three')
        self.assertEqual(history.items, ['two', 'three'])
        self.assertEqual(history.previous(), 'three')
        self.assertEqual(history.previous(), 'two')
        self.assertIsNone(history.previous())

    def test_keyboard_history_and_return_send(self):
        page = self.make_console()
        page.input.setText('one')
        page.send()
        page.input.setText('two')
        page.send()
        QTest.keyClick(page.input, Qt.Key_Up)
        self.assertEqual(page.input.text(), 'two')
        QTest.keyClick(page.input, Qt.Key_Up)
        self.assertEqual(page.input.text(), 'one')
        QTest.keyClick(page.input, Qt.Key_Down)
        self.assertEqual(page.input.text(), 'two')
        QTest.keyClick(page.input, Qt.Key_Return)
        self.assertEqual(page.output.toPlainText().count('> two'), 2)

    def test_rejects_multiline_and_overlong_commands(self):
        page = self.make_console()
        page.input.setText('bad\ncommand')
        page.send()
        self.assertIn('换行', page.output.toPlainText())
        page.input.setText('x' * 401)
        page.send()
        self.assertIn('400', page.output.toPlainText())

    def test_clear_only_clears_display(self):
        page = self.make_console()
        page.input.setText('one')
        page.send()
        page.clear_display()
        self.assertEqual(page.output.toPlainText(), '')
        self.assertEqual(page.history.items, ['one'])

    def test_history_settings_persist_and_clear(self):
        history = History(self.history_path)
        dialog = HistoryDialog(history)
        dialog.enabled.setChecked(True)
        dialog.maximum.setValue(20)
        dialog.save()
        reloaded = History(self.history_path)
        self.assertTrue(reloaded.enabled)
        self.assertEqual(reloaded.max_items, 20)
        dialog.clear_history()
        self.assertEqual(history.items, [])
        self.assertFalse(self.history_path.exists())

    def test_map_completer_uses_pool_codes(self):
        page = self.make_console()
        self.assertIn('_2x2_Hesse_1vs1_CONQ_DUEL', page.map_codes)
        self.assertEqual(page.completer.caseSensitivity(), Qt.CaseInsensitive)

    def test_failure_reply_is_visible_and_button_recovers(self):
        page = self.make_console(api=FakeApi(
            rcon_exec={'ok': False, 'error': 'RCON 超时'},
            maps_pool={'ok': True, 'maps': []}))
        page.input.setText('display_all_clients')
        page.send()
        self.assertIn('RCON 超时', page.output.toPlainText())
        self.assertTrue(page.send_button.isEnabled())


if __name__ == '__main__':
    unittest.main()
