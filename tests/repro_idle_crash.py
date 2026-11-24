import os
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from PySide6.QtWidgets import QLabel
from desktop import room, widgets

mode = os.environ.get('REPRO_IDLE', 'none')
if mode in ('badge', 'both'):
    room.RoomPage._badge_phase = lambda self, phase: None
if mode in ('elide', 'both'):
    widgets.ElidedLabel.paintEvent = QLabel.paintEvent

from desktop import players
from desktop.main_window import MainWindow

mode2 = os.environ.get('REPRO_IDLE2', '')
if mode2 == 'slow':
    _orig_init = MainWindow.__init__
    def _slow_init(self, *a, **kw):
        _orig_init(self, *a, **kw)
        self.timer.setInterval(5000)
    MainWindow.__init__ = _slow_init
    _orig_room_init = room.RoomPage.__init__
    def _slow_room_init(self, *a, **kw):
        _orig_room_init(self, *a, **kw)
        self.timer.setInterval(10000)
    room.RoomPage.__init__ = _slow_room_init
if mode2 == 'render':
    players.PlayersPage.render = lambda self: None
if mode2 == 'snapshot':
    players.PlayersPage.apply_snapshot = lambda self, data: None

from desktop.app import main

print('idle repro mode=%s' % mode, flush=True)
sys.exit(main())