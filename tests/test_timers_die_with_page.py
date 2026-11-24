# -*- coding: utf-8 -*-
"""页面关掉以后，定时器不能再回来碰已经销毁的控件（BUG-027）。

2026-11-25 04:17:53 崩溃日志：主人进房间不到 1.2 秒就离开，玩家表已经随页面销毁，
「清除高亮」的 QTimer.singleShot 这时才触发 → RuntimeError: ... already deleted。
游戏设置页有 3 处同样写法（8 秒 / 15 秒）。
"""
import os
import sys
import time
import unittest

os.environ.setdefault('QT_QPA_PLATFORM', 'offscreen')

import shiboken6
from PySide6.QtCore import QCoreApplication, QObject
from PySide6.QtWidgets import QApplication
from desktop.widgets import later
from tests.qt_fakes import make_players_page, player, snapshot


def spin(seconds):
    until = time.monotonic() + seconds
    while time.monotonic() < until:
        QCoreApplication.processEvents()
        time.sleep(0.01)


class collect_exceptions:
    """把 Qt 回调里没处理的异常收集起来（PySide6 会交给 sys.excepthook）。"""

    def __enter__(self):
        self.old = sys.excepthook
        self.errors = []
        sys.excepthook = lambda exc_type, exc, tb: self.errors.append(exc)
        return self

    def __exit__(self, *exc):
        sys.excepthook = self.old
        return False


class TestTimersDieWithPage(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.app = QApplication.instance() or QApplication([])

    def test_later_fires_while_parent_alive(self):
        parent = QObject()
        calls = []
        later(parent, 20, lambda: calls.append(1))
        spin(0.2)
        self.assertEqual(calls, [1])

    def test_later_never_fires_after_parent_destroyed(self):
        parent = QObject()
        calls = []
        later(parent, 20, lambda: calls.append(1))
        shiboken6.delete(parent)
        spin(0.2)
        self.assertEqual(calls, [])

    def test_player_flash_after_leaving_room_is_not_an_error(self):
        page = make_players_page(players=[player('1')])
        with collect_exceptions() as caught:
            page.apply_snapshot(snapshot(players=[player('1', name='新名')]))   # 安排 1.2 秒后清除高亮
            shiboken6.delete(page)                                            # 主人马上离开房间
            spin(1.5)
        self.assertEqual(caught.errors, [])


if __name__ == '__main__':
    unittest.main()
