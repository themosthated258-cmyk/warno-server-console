import os
import threading
import time
import unittest

os.environ.setdefault('QT_QPA_PLATFORM', 'offscreen')

from desktop.console import ConsolePage
from desktop.main_window import MainWindow
from desktop.state import History
from desktop.workers import Runner
from PySide6.QtCore import QTimer
from PySide6.QtTest import QTest
from PySide6.QtWidgets import QApplication
from tests.fake_slow_api import SlowApi
from tests.qt_fakes import (
    InlineRunner, make_players_page, memory_state, player,
    snapshot)


def many_players(count, rename=False):
    return [player('player-%d' % n, name=('新名' if rename else '玩家') + str(n),
                   room='1') for n in range(count)]


class TestDesktopStability(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.app = QApplication.instance() or QApplication([])

    def test_slow_request_does_not_block_gui_event_loop(self):
        runner = Runner(max_workers=4)
        window = MainWindow(api=SlowApi(delay=3.0), runner=runner, state=memory_state())
        timer = QTimer()
        ticks = []
        timer.timeout.connect(lambda: ticks.append(time.monotonic()))
        timer.start(50)
        window.refresh_dashboard()
        # 300ms 在全量套件并行跑 Qt 测试时会被调度抖动压到 3 次；600ms 仍远小于 3s 的慢请求
        QTest.qWait(600)
        self.assertGreaterEqual(len(ticks), 4)
        timer.stop()
        self.assertTrue(runner.shutdown())
        self.assertEqual(runner.pool.activeThreadCount(), 0)
        window.close()

    def test_320_players_refresh_keeps_ui_state(self):
        page = make_players_page(players=many_players(320))
        page.check('player-1')
        page.apply_snapshot(snapshot(players=many_players(320, rename=True)))
        self.assertEqual(page.selected_ids(), ['player-1'])
        self.assertEqual(page.table.rowCount(), 320)
        name_column = page.COL_NAME
        self.assertEqual(page.player_items['player-1'][name_column].text(), '新名1')

    def test_network_failure_restores_console_button(self):
        history = History(os.devnull, enabled=False)
        page = ConsolePage(SlowApi(mode='fail'), InlineRunner(), '1', history)
        page.input.setText('display_all_clients')
        page.send()
        self.assertTrue(page.send_button.isEnabled())
        self.assertIn('模拟断网', page.output.toPlainText())

    def test_worker_shutdown_leaves_no_active_threads(self):
        runner = Runner(max_workers=2)
        gate = threading.Event()
        runner.submit('x', lambda: gate.wait(0.1), lambda _: None, lambda _: None)
        gate.set()
        self.assertTrue(runner.shutdown())
        self.assertEqual(runner.pool.activeThreadCount(), 0)
        self.assertEqual(runner.active, set())

    def test_lambda_callbacks_all_delivered_despite_sender_lifetime(self):
        runner = Runner(max_workers=4)
        got = []
        for n in range(100):
            runner.submit('k%d' % n, lambda: n,
                          lambda result: got.append(result),
                          lambda error: got.append(error))
        deadline = time.monotonic() + 10
        while len(got) < 100 and time.monotonic() < deadline:
            QTest.qWait(20)
        self.assertEqual(len(got), 100)
        self.assertTrue(runner.shutdown())


if __name__ == '__main__':
    unittest.main()