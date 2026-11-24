# -*- coding: utf-8 -*-
"""界面层也要留痕（2026-11-25）。

主人报「点了没反应」时，运行日志里原来什么都没有：请求被丢弃、操作失败
都不记录，只能靠猜。现在这两类都写进 data\\运行日志.txt（只记名字，不记参数值）。
"""
import os
import threading
import unittest
from unittest import mock

os.environ.setdefault('QT_QPA_PLATFORM', 'offscreen')

from PySide6.QtWidgets import QApplication
from desktop.workers import Runner
from tests.qt_fakes import FakeApi, make_players_page


class TestUiRunlog(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.app = QApplication.instance() or QApplication([])

    def blocked_runner(self):
        runner = Runner(max_workers=1)
        self.addCleanup(runner.shutdown)
        gate = threading.Event()
        self.addCleanup(gate.set)

        def slow():
            gate.wait(5)
            return None
        return runner, slow

    def test_dropped_action_request_is_logged(self):
        runner, slow = self.blocked_runner()
        runner.submit('action:kick:4:1', slow, lambda r: None, lambda e: None)
        with mock.patch('desktop.workers.runlog') as log:
            accepted = runner.submit('action:kick:4:1', slow, lambda r: None, lambda e: None)
        self.assertFalse(accepted)
        self.assertEqual(log.call_count, 1)
        self.assertIn('action:kick:4:1', log.call_args[0][0])

    def test_dropped_periodic_poll_is_not_logged(self):
        # 每 0.5 秒一次的例行刷新偶尔撞车是正常的，不写，免得刷屏
        for key in ('snapshot:4', 'console:feed:4', 'dashboard'):
            with self.subTest(key=key):
                runner, slow = self.blocked_runner()
                runner.submit(key, slow, lambda r: None, lambda e: None)
                with mock.patch('desktop.workers.runlog') as log:
                    runner.submit(key, slow, lambda r: None, lambda e: None)
                self.assertEqual(log.call_count, 0)

    def test_failed_player_action_is_logged(self):
        api = FakeApi(action={'ok': False, 'error': 'RCON 没响应（端口 20004 不通）'})
        page = make_players_page(players=[], api=api)
        with mock.patch('desktop.players.runlog') as log:
            page.perform_action('kick', {}, ['7'])
        text = log.call_args[0][0]
        self.assertIn('踢出', text)
        self.assertIn('7', text)
        self.assertIn('RCON 没响应', text)

    def test_successful_player_action_is_logged_too(self):
        api = FakeApi(action={'ok': True})
        page = make_players_page(players=[], api=api)
        with mock.patch('desktop.players.runlog') as log:
            page.perform_action('ban', {'hours': 1}, ['7'])
        self.assertIn('封禁 成功 1 / 1', log.call_args[0][0])

    def test_side_site_summary_is_polled_within_a_second(self):
        # 另一台 VPS 的人数靠这份摘要；5 秒一次是「Kun1~4 没反应」里的一段等待
        import backend as B
        self.assertLessEqual(B.SIDE_SITE_POLL_S, 1.0)

    def test_slow_request_is_logged(self):
        # 「整个没响应」时要能查到是哪个请求等了很久
        import time
        runner = Runner(max_workers=1)
        self.addCleanup(runner.shutdown)

        def slow():
            time.sleep(0.05)
            return None
        with mock.patch('desktop.workers.SLOW_CALL_S', 0.02), \
                mock.patch('desktop.workers.runlog') as log:
            runner.submit('action:kick:4:1', slow, lambda r: None, lambda e: None)
            runner.pool.waitForDone(5000)
        self.assertEqual(log.call_count, 1)
        self.assertIn('action:kick:4:1', log.call_args[0][0])

    def test_gui_thread_gap_is_logged(self):
        # 界面线程被卡住时定时器不响；恢复后第一次跳动就能量出卡了多久
        import time
        from desktop.main_window import MainWindow
        from desktop.state import UiState
        from tests.qt_fakes import FakeApi, InlineRunner, memory_state
        window = MainWindow(api=FakeApi(sites={'ok': True, 'sites': [], 'groups': []}),
                             runner=InlineRunner(), state=memory_state())
        self.addCleanup(window.close)
        window._last_tick = time.monotonic() - 4.0
        with mock.patch('desktop.main_window.runlog') as log:
            window._auto_refresh()
        self.assertEqual(log.call_count, 1)
        self.assertIn('界面', log.call_args[0][0])
        self.assertIn('4', log.call_args[0][0])


if __name__ == '__main__':
    unittest.main()
