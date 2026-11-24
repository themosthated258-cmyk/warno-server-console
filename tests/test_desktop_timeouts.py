import os
import unittest
from pathlib import Path

os.environ.setdefault('QT_QPA_PLATFORM', 'offscreen')

from desktop.console import ConsolePage
from desktop.state import History
from PySide6.QtWidgets import QApplication
from tests.qt_fakes import FakeApi, FakeRunner, make_settings_page


class TestDesktopTimeouts(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.app = QApplication.instance() or QApplication([])

    def test_settings_apply_timeout_unblocks_and_explains(self):
        page = make_settings_page()
        page.runner = FakeRunner()
        self.addCleanup(page.close)
        page.apply_one('InitMoney')
        self.assertFalse(page.apply_buttons['InitMoney'].isEnabled())
        page._apply_timeout('InitMoney')
        self.assertTrue(page.apply_buttons['InitMoney'].isEnabled())
        self.assertIn('超时', page.cards['InitMoney'].status.text())

    def test_settings_timeout_noop_after_success(self):
        page = make_settings_page()
        self.addCleanup(page.close)
        page.apply_one('InitMoney')
        page._apply_timeout('InitMoney')
        self.assertIn('已立即生效', page.cards['InitMoney'].status.text())

    def test_console_send_timeout_unblocks_and_explains(self):
        page = ConsolePage(FakeApi(maps_pool={'ok': True, 'maps': []}), FakeRunner(),
                           '1', history=History(Path(os.devnull), enabled=False))
        self.addCleanup(page.close)
        page.input.setText('display_all_clients')
        page.send()
        self.assertFalse(page.send_button.isEnabled())
        page._send_timeout()
        self.assertTrue(page.send_button.isEnabled())
        self.assertIn('超时', page.output.toPlainText())


if __name__ == '__main__':
    unittest.main()