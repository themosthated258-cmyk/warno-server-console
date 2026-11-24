import os
from pathlib import Path

from PySide6.QtCore import QTimer
from PySide6.QtWidgets import (
    QHBoxLayout, QLabel, QPushButton, QTabWidget, QVBoxLayout, QWidget)

from .console import ConsolePage
from .guard import GuardPage
from .maps import MapsPage
from .players import PlayersPage
from .settings import SettingsPage
from .state import History
from .widgets import ElidedLabel, confirm


TAB_NAMES = ['玩家', '控制台', '游戏设置', '地图', '单位封禁']
TAB_KEYS = ['players', 'console', 'settings', 'maps', 'guard']


class RoomPage(QWidget):
    def __init__(self, api, runner, site_id, room, on_back, history=None, parent=None):
        super().__init__(parent)
        self.api = api
        self.runner = runner
        self.site_id = site_id
        self.room = str(room)
        self.history = history or History(Path(os.devnull), enabled=False)
        root = QVBoxLayout(self)
        root.setContentsMargins(24, 18, 24, 18)
        header = QHBoxLayout()
        back = QPushButton('返回仪表盘')
        back.clicked.connect(on_back)
        header.addWidget(back)
        self.title = ElidedLabel('%s · 房间 %s' % (site_id, self.room))
        self.title.setObjectName('PageTitle')
        header.addWidget(self.title, 1)
        self.badge = QLabel('阶段未知')
        self.badge.setObjectName('PhaseBadge')
        self.badge.setProperty('phase', 'waiting')
        header.addWidget(self.badge)
        self.summary = QLabel('人数 / 地图等待刷新')
        self.summary.setObjectName('RoomSummary')
        header.addWidget(self.summary)
        header.addStretch(1)
        change_map = QPushButton('换图')
        change_map.clicked.connect(lambda: self.set_tab('maps'))
        header.addWidget(change_map)
        restart = QPushButton('重启')
        restart.setProperty('class', 'danger')
        restart.clicked.connect(self.confirm_restart)
        header.addWidget(restart)
        root.addLayout(header)
        self.has_agent = None
        self.capability_banner = QLabel('')
        self.capability_banner.setObjectName('Caption')
        self.capability_banner.setWordWrap(True)
        self.capability_banner.setVisible(False)
        root.addWidget(self.capability_banner)
        self.tabs = QTabWidget()
        self.deck_windows = []
        self.players_page = PlayersPage(api, runner, self.room,
                                        on_view_deck=self.view_deck,
                                        on_snapshot=self._summary_from_snapshot)
        self.tabs.addTab(self.players_page, '玩家')
        self.console_page = ConsolePage(
            api, runner, self.room, self.history,
            on_players_refresh=self.players_page.refresh,
            on_maps=lambda: self.set_tab('maps'), on_restart=self.confirm_restart)
        self.tabs.addTab(self.console_page, '控制台')
        self.settings_page = SettingsPage(api, runner, self.room)
        self.tabs.addTab(self.settings_page, '游戏设置')
        self.maps_page = MapsPage(api, runner, self.room,
                                  on_pool_changed=self.console_page.refresh_completer)
        self.tabs.addTab(self.maps_page, '地图')
        self.guard_page = GuardPage(api, runner, self.room)
        self.tabs.addTab(self.guard_page, '单位封禁')
        self.pages = {'players': self.players_page, 'console': self.console_page,
                      'settings': self.settings_page, 'maps': self.maps_page,
                      'guard': self.guard_page}
        self.tabs.currentChanged.connect(self._tab_changed)
        root.addWidget(self.tabs, 1)
        self.timer = QTimer(self)
        self.timer.setInterval(500)   # 2026-11-24 止血：1000 → 500 ms，玩家进出更快上表
        self.timer.timeout.connect(self._auto_refresh)
        self.timer.start()

    def set_tab(self, key):
        if key in TAB_KEYS:
            self.tabs.setCurrentIndex(TAB_KEYS.index(key))

    def current_tab_key(self):
        return TAB_KEYS[self.tabs.currentIndex()]

    def _tab_changed(self, index):
        if TAB_KEYS[index] == 'players':
            self.players_page.refresh()
        elif TAB_KEYS[index] == 'settings':
            self.settings_page.load_room(self.room)
        elif TAB_KEYS[index] == 'maps':
            self.maps_page.load_room()
        elif TAB_KEYS[index] == 'guard':
            self.guard_page.load_site()

    def _auto_refresh(self):
        if self.isVisible():
            self.players_page.refresh(quiet=True)

    NO_AGENT_NOTICE = (
        '纯 RCON 模式（这个站点没配采集器）：查玩家、踢人、封禁（只在本次运行里有效）、改名、改卡组、'
        '换图、改游戏设置都能用；封禁落盘、读/写轮换表、单位封禁名单、容器状态与日志、重启房间需要采集器。'
        '装好采集器后到「服务器管理」填地址和 token 就能解锁。')

    def apply_capabilities(self, has_agent):
        has_agent = bool(has_agent)
        if self.has_agent is has_agent:
            return
        self.has_agent = has_agent
        self.capability_banner.setVisible(not has_agent)
        if not has_agent:
            self.capability_banner.setText(self.NO_AGENT_NOTICE)
        for page in (self.maps_page, self.guard_page):
            page.set_agent_available(has_agent)

    def _summary_from_snapshot(self, data):
        site = data.get('site') or {}
        if 'has_agent' in site:
            self.apply_capabilities(site.get('has_agent'))
        meta = next((row for row in data.get('rooms', [])
                     if str(row.get('room')) == self.room), None)
        if not meta:
            self.summary.setText('房间数据等待刷新')
            return
        name = str(meta.get('name') or '').strip()
        if name:
            self.title.setText(name)
        running = bool(meta.get('running', True))
        phase = '容器未运行' if not running else (meta.get('phase') or '阶段未知')
        self.badge.setText(phase)
        self._badge_phase(phase)
        if not running:
            self.summary.setText('这个房间的容器没在运行 —— 玩家列表会一直是空的；'
                                 '回仪表盘点「启动」，或先看「自检诊断」')
        else:
            self.summary.setText('%s / %s 人 · %s' % (
                meta.get('online', 0), meta.get('max', 20),
                meta.get('map_zh') or meta.get('map') or '地图未知'))

    def _badge_phase(self, phase):
        if phase == '战斗中':
            kind = 'playing'
        elif phase in ('加载地图', '部署阶段'):
            kind = 'busy'
        elif phase == '结算':
            kind = 'done'
        elif phase == '容器未运行':
            kind = 'down'
        else:
            kind = 'waiting'
        self.badge.setProperty('phase', kind)
        self.badge.style().unpolish(self.badge)
        self.badge.style().polish(self.badge)

    def view_deck(self, pid):
        self.runner.submit('deck:view:' + str(pid),
                           lambda: self.api.call('get_deck', pid),
                           self._show_deck,
                           lambda error: self.players_page.status.setText(str(error)))

    def _show_deck(self, detail):
        if not detail.get('ok'):
            self.players_page.status.setText(detail.get('error') or '卡组读取失败')
            return
        from .deck import DeckWindow
        window = DeckWindow(self)
        window.show_detail(detail)
        self.deck_windows.append(window)
        window.show()

    def confirm_restart(self):
        if not confirm(self, '逐房重启确认',
                       '确定只重启 %s 的房间 %s？\n当前对局会中断，其他房间不受影响。'
                       % (self.site_id, self.room)):
            return
        self.runner.submit('restart:' + self.room,
                           lambda: self.api.call('action', 'restart', {'room': self.room}),
                           lambda result: self.players_page.status.setText(
                               '重启已确认' if result.get('ok') else result.get('error') or '重启失败'),
                           lambda error: self.players_page.status.setText(str(error)))
