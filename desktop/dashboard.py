from PySide6.QtCore import QEvent
from PySide6.QtWidgets import (
    QFrame, QGridLayout, QHBoxLayout, QLabel, QLineEdit,
    QPushButton, QScrollArea, QVBoxLayout, QWidget)

from . import theme as th
from .widgets import WheelSafeComboBox as QComboBox


def room_number(room):
    value = str(room.get('room', ''))
    return int(value) if value.isdigit() else 999999


def severity(room):
    if room.get('container_present') is False:
        return 0
    try:
        alerts = int(room.get('alerts') or 0)
    except (TypeError, ValueError):
        alerts = 0
    if alerts > 0 or room.get('_alert_count'):
        return 1
    maximum = int(room.get('max') or 0)
    if maximum and int(room.get('online') or 0) >= maximum:
        return 2
    return 3


def sort_rooms(rooms):
    return sorted(rooms, key=lambda room: (
        severity(room), str(room.get('_site_name') or room.get('site') or ''),
        room_number(room)))


class Dashboard(QWidget):
    def __init__(self, on_enter, parent=None):
        super().__init__(parent)
        self.on_enter = on_enter
        self.rooms = []
        self.room_cards = {}
        root = QVBoxLayout(self)
        root.setContentsMargins(24, 20, 24, 20)
        root.setSpacing(14)
        header = QHBoxLayout()
        title = QLabel('仪表盘')
        title.setObjectName('PageTitle')
        header.addWidget(title)
        header.addStretch(1)
        self.status = QLabel('')
        self.status.setObjectName('Caption')
        header.addWidget(self.status)
        root.addLayout(header)
        filters = QHBoxLayout()
        self.search = QLineEdit()
        self.search.setPlaceholderText('搜索房间或地图…')
        self.search.setClearButtonEnabled(True)
        self.search.textChanged.connect(self.render)
        filters.addWidget(self.search, 1)
        self.site_filter = QComboBox()
        self.site_filter.currentIndexChanged.connect(self.render)
        filters.addWidget(self.site_filter)
        root.addLayout(filters)
        self.scroll = QScrollArea()
        self.scroll.setWidgetResizable(True)
        self.inner = QWidget()
        self.grid = QGridLayout(self.inner)
        self.grid.setContentsMargins(0, 0, 0, 0)
        self.grid.setSpacing(12)
        self.scroll.setWidget(self.inner)
        root.addWidget(self.scroll, 1)
        self.empty_hint = QLabel('尚未发现房间。请确认服务器已启动、采集器已连接；'
                                 '新站点在「服务器管理」里添加。')
        self.empty_hint.setObjectName('emptyHint')
        self.empty_hint.setProperty('class', 'dim')
        self.empty_hint.setWordWrap(True)
        root.addWidget(self.empty_hint)

    def apply_data(self, data):
        self.rooms = []
        sites = []
        for site in data.get('sites', []):
            sites.append((site.get('id'), site.get('name') or site.get('id')))
            site_alerts = len(site.get('alerts') or [])
            for original in site.get('rooms', []):
                room = dict(original)
                room['_site'] = site.get('id')
                room['_site_name'] = site.get('name') or site.get('id')
                room['_has_agent'] = bool(site.get('has_agent'))
                room['_alert_count'] = site_alerts
                self.rooms.append(room)
        current = self.site_filter.currentData()
        self.site_filter.blockSignals(True)
        self.site_filter.clear()
        self.site_filter.addItem('全部服务器', '')
        for sid, name in sites:
            self.site_filter.addItem(name, sid)
        index = self.site_filter.findData(current)
        self.site_filter.setCurrentIndex(max(0, index))
        self.site_filter.blockSignals(False)
        self.status.setText('%d 个房间' % len(self.rooms))
        self.empty_hint.setVisible(not self.rooms)
        self.render()

    def _filtered(self):
        query = self.search.text().strip().lower()
        sid = self.site_filter.currentData()
        return sort_rooms([
            room for room in self.rooms
            if (not sid or room.get('_site') == sid)
            and (not query or query in str(room.get('name') or '').lower()
                 or query in str(room.get('map') or '').lower())])

    def render(self):
        rows = self._filtered()
        wanted = [(room.get('_site'), str(room.get('room'))) for room in rows]
        for key in list(self.room_cards):
            if key not in wanted:
                card = self.room_cards.pop(key)
                self.grid.removeWidget(card)
                card.deleteLater()
        for index, room in enumerate(rows):
            key = wanted[index]
            card = self.room_cards.get(key)
            if card is None:
                card = self._card(room)
                self.room_cards[key] = card
            else:
                self._update_card(card, room)
            if self.grid.indexOf(card) != index:
                self.grid.removeWidget(card)
                self.grid.addWidget(card, index // 3, index % 3)
        self.grid.setRowStretch(len(rows) // 3 + 1, 1)
        self.status.setText('显示 %d / %d 个房间' % (len(rows), len(self.rooms)))

    def _card(self, room):
        card = QFrame()
        card.setObjectName('Card')
        card.setMinimumWidth(250)
        card.installEventFilter(self)
        layout = QVBoxLayout(card)
        layout.setContentsMargins(16, 14, 16, 14)
        layout.setSpacing(7)
        top = QHBoxLayout()
        card.name_label = QLabel('')
        card.name_label.setObjectName('RowTitle')
        top.addWidget(card.name_label, 1)
        card.badge_label = QLabel('')
        top.addWidget(card.badge_label)
        layout.addLayout(top)
        card.site_label = QLabel('')
        card.site_label.setObjectName('Caption')
        layout.addWidget(card.site_label)
        card.count_label = QLabel('')
        layout.addWidget(card.count_label)
        card.map_label = QLabel('')
        card.map_label.setObjectName('Caption')
        card.map_label.setWordWrap(True)
        layout.addWidget(card.map_label)
        card.degraded_label = QLabel('纯 RCON · 无采集器日志')
        card.degraded_label.setObjectName('Caption')
        layout.addWidget(card.degraded_label)
        buttons = QHBoxLayout()
        enter = QPushButton('进入房间')
        th.tone(enter, 'primary')
        enter.clicked.connect(lambda _checked=False, r=room: self.on_enter(
            r.get('_site'), str(r.get('room')), 'players'))
        buttons.addWidget(enter)
        console = QPushButton('控制台')
        console.clicked.connect(lambda _checked=False, r=room: self.on_enter(
            r.get('_site'), str(r.get('room')), 'console'))
        buttons.addWidget(console)
        layout.addLayout(buttons)
        self._update_card(card, room)
        return card

    def eventFilter(self, obj, event):
        if event.type() == QEvent.MouseButtonDblClick:
            for (site, room), card in self.room_cards.items():
                if card is obj:
                    self.on_enter(site, room, 'players')
                    return True
        return super().eventFilter(obj, event)

    def _update_card(self, card, room):
        card.name_label.setText(str(room.get('name') or ('房间 ' + str(room.get('room')))))
        sev = severity(room)
        card.badge_label.setText({0: '离线', 1: '异常', 2: '满员', 3: '正常'}[sev])
        card.badge_label.setObjectName('WarnText' if sev < 3 else 'Caption')
        card.badge_label.style().unpolish(card.badge_label)
        card.badge_label.style().polish(card.badge_label)
        card.site_label.setText('%s · %s' % (
            room.get('_site_name'), room.get('phase') or '未知阶段'))
        card.count_label.setText('%s / %s 在线' % (room.get('online', 0), room.get('max') or '—'))
        card.map_label.setText(str(room.get('map_zh') or room.get('map') or (
            '纯 RCON 无法读取' if not room.get('_has_agent') else '未知地图')))
        card.degraded_label.setVisible(not room.get('_has_agent'))
