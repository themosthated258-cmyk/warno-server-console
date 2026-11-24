import ctypes
import sys
import time
from ctypes import wintypes

from PySide6.QtCore import QByteArray, QPoint, Qt, QTimer
from PySide6.QtWidgets import (
    QAbstractButton, QApplication, QFrame, QHBoxLayout, QLabel, QMainWindow, QPushButton,
    QStackedWidget, QVBoxLayout, QWidget)

from backend import runlog
from . import theme as th
from .dashboard import Dashboard
from .dialogs import ServerManagerDialog, SiteDialog
from .room import RoomPage
from .system_pages import AuditPage, GlobalSettingsPage, SelfcheckPage

GWL_STYLE = -16
WS_THICKFRAME = 0x00040000
WM_NCCALCSIZE = 0x0083
WM_NCHITTEST = 0x0084
SWP_FRAMECHANGED = 0x0020
SWP_NOSIZE, SWP_NOMOVE, SWP_NOZORDER = 0x0001, 0x0002, 0x0004
HTCLIENT = 1
HTCAPTION = 2
HTLEFT, HTRIGHT, HTTOP, HTTOPLEFT, HTTOPRIGHT = 10, 11, 12, 13, 14
HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT = 15, 16, 17
RESIZE_BORDER = 8  # 逻辑像素，命中时按 DPI 比例换算成物理像素
GUI_GAP_LOG_S = 2.0  # 界面线程超过这个时间没动过，就往运行日志记一笔


def resize_hit(x, y, width, height, border):
    """客户区物理像素坐标 → 缩放命中码；不在边框上返回 0。"""
    if width <= 0 or height <= 0 or border <= 0:
        return 0
    left, right = x < border, x >= width - border
    top, bottom = y < border, y >= height - border
    if top and left:
        return HTTOPLEFT
    if top and right:
        return HTTOPRIGHT
    if bottom and left:
        return HTBOTTOMLEFT
    if bottom and right:
        return HTBOTTOMRIGHT
    if left:
        return HTLEFT
    if right:
        return HTRIGHT
    if top:
        return HTTOP
    if bottom:
        return HTBOTTOM
    return 0


class MainWindow(QMainWindow):
    def __init__(self, api, runner, state, history=None, parent=None):
        super().__init__(parent)
        self.api = api
        self.runner = runner
        self.state = state
        self.history = history
        self.state_data = state.load()
        self.sites_data = {'sites': [], 'groups': []}
        self.site_dialogs = []
        self.manager_dialogs = []
        self.current_site = self.state_data.get('site')
        self.current_room = self.state_data.get('room')
        self._restored_room = False
        self._auto_site_prompted = False
        self._closed = False
        self.setWindowTitle('WARNO 控制器 2.0')
        self.setWindowFlags(Qt.Window | Qt.FramelessWindowHint)
        self.resize(1440, 900)
        self.setMinimumSize(1080, 700)
        self._build()
        th.apply_theme(QApplication.instance(), self.state_data.get('theme', 'graphite'))
        geometry = self.state_data.get('geometry')
        if geometry:
            self.restoreGeometry(QByteArray.fromBase64(geometry.encode('ascii')))
        self.timer = QTimer(self)
        self.timer.setInterval(500)   # 2026-11-25：2000 → 500 ms，仪表盘人数更快跟上（读的是本机内存）
        self.timer.timeout.connect(self._auto_refresh)
        self.timer.start()
        self.runner.submit('sites', lambda: self.api.call('sites'),
                           self._sites_done, self._sites_failed)

    def _build(self):
        root = QWidget()
        root.setObjectName('root')
        self.setCentralWidget(root)
        outer = QVBoxLayout(root)
        outer.setContentsMargins(0, 0, 0, 0)
        outer.setSpacing(0)
        self.titlebar = QFrame()
        self.titlebar.setObjectName('titlebar')
        title = QHBoxLayout(self.titlebar)
        title.setContentsMargins(18, 7, 8, 7)
        mark = QLabel('W')
        mark.setObjectName('brand')
        title.addWidget(mark)
        brand = QLabel('WARNO 控制器 2.0')
        brand.setObjectName('brand')
        title.addWidget(brand)
        self.connection = QLabel('正在连接本机服务…')
        self.connection.setObjectName('Caption')
        title.addWidget(self.connection)
        title.addStretch(1)
        self.theme_button = QPushButton('军工黄铜' if self.state_data.get('theme') == 'graphite' else '石墨灰')
        self.theme_button.clicked.connect(self.toggle_theme)
        title.addWidget(self.theme_button)
        for text, handler in (('—', self.showMinimized), ('□', self._maximize), ('×', self.close)):
            button = QPushButton(text)
            button.setFixedSize(42, 32)
            button.clicked.connect(handler)
            title.addWidget(button)
        outer.addWidget(self.titlebar)
        body = QHBoxLayout()
        body.setSpacing(0)
        outer.addLayout(body, 1)
        sidebar = QFrame()
        sidebar.setObjectName('sidebar')
        sidebar.setFixedWidth(176)
        side = QVBoxLayout(sidebar)
        side.setContentsMargins(12, 16, 12, 12)
        side.setSpacing(6)
        dashboard_button = QPushButton('仪表盘')
        th.tone(dashboard_button, 'nav')
        dashboard_button.clicked.connect(self.show_dashboard)
        side.addWidget(dashboard_button)
        self.server_status = QLabel('服务器\n正在读取…')
        self.server_status.setObjectName('Caption')
        self.server_status.setWordWrap(True)
        side.addWidget(self.server_status)
        side.addStretch(1)
        for text, key in (('服务器管理', 'servers'), ('审计日志', 'audit'),
                          ('自检诊断', 'selfcheck'), ('全局设置', 'settings')):
            button = QPushButton(text)
            th.tone(button, 'nav')
            button.clicked.connect(lambda _checked=False, k=key: self.show_system(k))
            side.addWidget(button)
        body.addWidget(sidebar)
        self.stack = QStackedWidget()
        body.addWidget(self.stack, 1)
        self.dashboard = Dashboard(self.show_room)
        self.stack.addWidget(self.dashboard)
        self.room_page = None
        self.room_tabs = None
        self.system_page = None
        self.system_pages = {}

    def _sites_done(self, result):
        self.sites_data = result
        count = len(result.get('sites', []))
        self.connection.setText('本机服务已连接')
        self.server_status.setText('服务器\n%d 个站点 · %d 个分组' %
                                   (count, len(result.get('groups', []))))
        if not count and not self._auto_site_prompted:
            self._auto_site_prompted = True
            self.open_site_dialog()
        known_site = any(site.get('id') == self.current_site
                         for site in result.get('sites', []))
        if not self._restored_room and known_site and self.current_room:
            self._restored_room = True
            self.show_room(self.current_site, self.current_room,
                           self.state_data.get('tab', 'players'))
        else:
            self.refresh_dashboard()

    def _sites_failed(self, error):
        self.connection.setText('站点配置读取失败')
        self.server_status.setText(str(error))

    def refresh_dashboard(self):
        self.dashboard.status.setText('正在刷新…')
        accepted = self.runner.submit('dashboard', lambda: self.api.call('dashboard'),
                                      self._dashboard_done, self._dashboard_failed)
        if not accepted:
            self.dashboard.status.setText('上一次刷新尚未结束')

    def _dashboard_done(self, result):
        self.dashboard.apply_data(result)

    def _dashboard_failed(self, error):
        self.dashboard.status.setText('刷新失败：' + str(error))

    def _auto_refresh(self):
        # 界面线程被卡住时定时器不响；恢复后第一次跳动就能量出卡了多久，记下来备查。
        now = time.monotonic()
        gap = now - getattr(self, '_last_tick', now)
        self._last_tick = now
        if gap > GUI_GAP_LOG_S:
            runlog('[界面] 界面线程 %.1f 秒没有响应（刚恢复）' % gap)
        if self.stack.currentWidget() is self.dashboard and self.isVisible():
            self.refresh_dashboard()

    def show_dashboard(self):
        if self.room_page is not None:
            self.stack.removeWidget(self.room_page)
            self.room_page.deleteLater()
            self.room_page = None
            self.room_tabs = None
        self.stack.setCurrentWidget(self.dashboard)
        self.refresh_dashboard()

    def show_room(self, site_id, room, tab='players'):
        self.current_site = site_id
        self.current_room = str(room)
        self.runner.submit('site:select:' + str(site_id),
                           lambda: self.api.call('set_site', site_id),
                           lambda result: None, lambda error: self.connection.setText(str(error)))
        if self.room_page is not None:
            self.stack.removeWidget(self.room_page)
            self.room_page.deleteLater()
        self.room_page = RoomPage(self.api, self.runner, site_id, str(room),
                                  on_back=self.show_dashboard, history=self.history)
        self.room_tabs = self.room_page.tabs
        self.room_page.set_tab(tab)
        self.stack.addWidget(self.room_page)
        self.stack.setCurrentWidget(self.room_page)

    def show_system(self, name):
        if name == 'servers':
            self.open_server_manager()
            return
        if name not in self.system_pages:
            if name == 'audit':
                page = AuditPage(self.api, self.runner)
            elif name == 'selfcheck':
                page = SelfcheckPage(self.api, self.runner)
            elif name == 'settings':
                page = GlobalSettingsPage(
                    self.api, self.runner, history=self.history,
                    on_theme=self.set_theme, on_servers=self.open_server_manager)
            else:
                return
            self.system_pages[name] = page
            self.stack.addWidget(page)
        self.system_page = self.system_pages[name]
        if name == 'settings':
            self.system_page.theme.setCurrentIndex(self.system_page.theme.findData(
                self.state_data.get('theme', 'graphite')))
        self.stack.setCurrentWidget(self.system_page)
        if name == 'audit':
            self.system_page.refresh()

    def open_site_dialog(self):
        dialog = SiteDialog(self.api, self.runner, self.sites_data.get('groups', []),
                            on_saved=self._reload_sites, parent=self)
        self.site_dialogs.append(dialog)
        dialog.show()

    def open_server_manager(self):
        dialog = ServerManagerDialog(self.api, self.runner, self.sites_data,
                                     self._reload_sites, parent=self)
        self.manager_dialogs.append(dialog)
        dialog.show()

    def _reload_sites(self):
        self.runner.submit('sites', lambda: self.api.call('sites'),
                           self._sites_done, self._sites_failed)

    def set_theme(self, name):
        if name not in ('graphite', 'brass'):
            return
        self.state_data['theme'] = name
        th.apply_theme(QApplication.instance(), name)
        self.theme_button.setText('军工黄铜' if name == 'graphite' else '石墨灰')

    def toggle_theme(self):
        current = self.state_data.get('theme', 'graphite')
        self.set_theme('brass' if current == 'graphite' else 'graphite')

    def _maximize(self):
        self.showNormal() if self.isMaximized() else self.showMaximized()

    def showEvent(self, event):
        super().showEvent(event)
        if sys.platform == 'win32':
            self._enable_native_resize()

    def _enable_native_resize(self):
        """无边框窗口默认没有 WS_THICKFRAME，系统不认缩放命中；补上并把客户区拉满窗口。"""
        hwnd = int(self.winId())
        user32 = ctypes.windll.user32
        user32.GetWindowLongPtrW.restype = ctypes.c_ssize_t
        style = user32.GetWindowLongPtrW(hwnd, GWL_STYLE)
        if style & WS_THICKFRAME:
            return
        user32.SetWindowLongPtrW(hwnd, GWL_STYLE, style | WS_THICKFRAME)
        user32.SetWindowPos(hwnd, 0, 0, 0, 0, 0,
                            SWP_FRAMECHANGED | SWP_NOSIZE | SWP_NOMOVE | SWP_NOZORDER)

    def nativeEvent(self, event_type, message):
        if sys.platform == 'win32' and bytes(event_type) == b'windows_generic_MSG':
            msg = wintypes.MSG.from_address(int(message))
            if msg.message == WM_NCCALCSIZE and msg.wParam:
                return True, 0
            if msg.message == WM_NCHITTEST and not self.isMaximized() \
                    and not self.isFullScreen():
                hit = self.hit_test(int(msg.lParam) & 0xFFFFFFFF)
                if hit:
                    return True, hit
        return super().nativeEvent(event_type, message)

    def hit_test(self, lparam):
        """按 WM_NCHITTEST 的屏幕坐标判定：边框给缩放码，标题栏空白区给拖动码。"""
        x = ctypes.c_short(lparam & 0xFFFF).value
        y = ctypes.c_short((lparam >> 16) & 0xFFFF).value
        hwnd = int(self.winId())
        user32 = ctypes.windll.user32
        point = wintypes.POINT(x, y)
        user32.ScreenToClient(hwnd, ctypes.byref(point))
        rect = wintypes.RECT()
        user32.GetClientRect(hwnd, ctypes.byref(rect))
        ratio = self.devicePixelRatioF() or 1.0
        hit = resize_hit(point.x, point.y, rect.right, rect.bottom,
                         int(round(RESIZE_BORDER * ratio)))
        if hit:
            return hit
        if point.y >= int(round(self.titlebar.height() * ratio)):
            return 0
        child = self.childAt(QPoint(int(point.x / ratio), int(point.y / ratio)))
        while child is not None:
            if isinstance(child, QAbstractButton):
                return 0
            child = child.parentWidget()
        return HTCAPTION

    def mousePressEvent(self, event):
        if event.position().y() <= self.titlebar.height() and event.button() == Qt.LeftButton:
            self._drag_position = event.globalPosition().toPoint() - self.frameGeometry().topLeft()
            event.accept()
        else:
            super().mousePressEvent(event)

    def mouseMoveEvent(self, event):
        if hasattr(self, '_drag_position') and event.buttons() & Qt.LeftButton:
            self.move(event.globalPosition().toPoint() - self._drag_position)
            event.accept()
        else:
            super().mouseMoveEvent(event)

    def mouseReleaseEvent(self, event):
        if hasattr(self, '_drag_position'):
            del self._drag_position
        super().mouseReleaseEvent(event)

    def closeEvent(self, event):
        if not self._closed:
            self._closed = True
            self.timer.stop()
            geometry = bytes(self.saveGeometry().toBase64()).decode('ascii')
            view = self.state_data.get('view', 'table')
            if self.room_page is not None and hasattr(self.room_page, 'players_page'):
                view = self.room_page.players_page.view
            self.state_data.update({
                'geometry': geometry, 'maximized': self.isMaximized(),
                'site': self.current_site, 'room': self.current_room,
                'tab': self.room_page.current_tab_key()
                if self.room_page is not None else self.state_data.get('tab', 'players'),
                'view': view})
            self.state.save(self.state_data)
            self.runner.shutdown()
        super().closeEvent(event)
