import os
import sys

os.environ.pop('QT_QPA_PLATFORM', None)
sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

import ctypes
from PySide6.QtCore import QPoint, Qt, QTimer
from PySide6.QtTest import QTest

user32 = ctypes.windll.user32


def native_click(x, y, right=False):
    user32.SetCursorPos(x, y)
    import time
    time.sleep(0.2)
    down, up = (0x0008, 0x0010) if right else (0x0002, 0x0004)
    user32.mouse_event(down, 0, 0, 0, 0)
    user32.mouse_event(up, 0, 0, 0, 0)
from PySide6.QtWidgets import QApplication
from desktop.main_window import MainWindow
from desktop.workers import Runner
from tests.qt_fakes import FakeApi, InlineRunner, memory_state, player, room, snapshot

mode = sys.argv[1] if len(sys.argv) > 1 else 'outside'
threaded = len(sys.argv) > 2 and sys.argv[2] == 'thread'

app = QApplication([])
players = [player(str(n), name='玩家%d' % n, room='1') for n in range(1, 9)]
api = FakeApi(
    sites={'ok': True, 'sites': [{'id': 's1', 'name': '站一', 'has_agent': True}], 'groups': []},
    dashboard={'ok': True, 'sites': [{'id': 's1', 'name': '站一', 'has_agent': True,
                                     'rooms': [room('1', online=8)], 'alerts': [], 'ts': 1}]},
    set_site={'ok': True}, snapshot=snapshot(players),
    maps_pool={'ok': True, 'maps': []},
    room_detail={'ok': True, 'settings': {}, 'current_values': True},
    guard_cfg={'ok': True, 'rooms': {'1': {'enabled': False, 'banned': []}}},
    events={'ok': True, 'events': [], 'last_seq': 0},
    empty_restart_cfg={'ok': True, 'enabled': True})
runner = Runner(max_workers=4) if threaded else InlineRunner()
window = MainWindow(api=api, runner=runner, state=memory_state())
if os.environ.get('REPRO_NOGUARD'):
    app.removeEventFilter(app._wheel_guard)
if os.environ.get('REPRO_NOOP'):
    from desktop import widgets
    widgets.WheelGuard.eventFilter = lambda self, obj, ev: False
if os.environ.get('REPRO_NOWHEELSEND'):
    from PySide6.QtCore import QEvent
    from desktop import widgets
    _orig = widgets.WheelGuard.eventFilter
    def _no_send(self, obj, ev):
        if ev.type() == QEvent.Wheel:
            return True
        return _orig(self, obj, ev)
    widgets.WheelGuard.eventFilter = _no_send
window.show()
window.show_room('s1', '1', 'players')


def open_menu():
    user32.MoveWindow(int(window.winId()), 0, 0, 1600, 950, True)
    native_click(600, 350, right=True)


def dismiss():
    popup = QApplication.activePopupWidget()
    if not popup:
        print('no popup', flush=True)
        return
    if mode == 'item':
        native_click(620, 380)
    elif mode == 'outside':
        native_click(1200, 800)
    else:
        popup.close()


QTimer.singleShot(800, open_menu)
QTimer.singleShot(2000, dismiss)
QTimer.singleShot(3000, app.quit)
print('repro3 mode=%s threaded=%s' % (mode, threaded), flush=True)
code = app.exec()
runner.shutdown()
sys.exit(code)