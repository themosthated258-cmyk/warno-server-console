import base64
from collections import OrderedDict

from PySide6.QtCore import Qt
from PySide6.QtGui import QPixmap
from PySide6.QtWidgets import (
    QApplication, QDialog, QFrame, QHBoxLayout, QLabel, QLineEdit, QPlainTextEdit,
    QPushButton, QScrollArea, QTabWidget, QVBoxLayout, QWidget)

from . import theme as th
from .widgets import confirm


ORDER = ['Logistic', 'Infantry', 'Art', 'Tanks', 'Recons', 'DCA', 'Helis', 'Planes']
CAT_ZH = {'Logistic': '后勤', 'Infantry': '步兵', 'Art': '火炮', 'Tanks': '坦克',
          'Recons': '侦察', 'DCA': '防空', 'Helis': '直升机', 'Planes': '飞机'}


class PixmapCache(OrderedDict):
    def __init__(self, maxsize=200):
        super().__init__()
        self.maxsize = maxsize

    def get(self, key, uri):
        if key in self:
            self.move_to_end(key)
            return super().get(key)
        pixmap = None
        if uri and ',' in uri:
            try:
                pixmap = QPixmap()
                if not pixmap.loadFromData(base64.b64decode(uri.split(',', 1)[1])):
                    pixmap = None
            except Exception:
                pixmap = None
        self[key] = pixmap
        self.move_to_end(key)
        while len(self) > self.maxsize:
            self.popitem(last=False)
        return pixmap


def card_text(card):
    parts = [card.get('name') or '单位 #%s' % card.get('uid'),
             '×%s' % card['qty'] if card.get('qty') is not None else '',
             '★' * int(card.get('xp') or 0),
             '%s点' % (card.get('price') if card.get('price') is not None else '?')]
    if card.get('tid'):
        transport = '载具：%s' % (card.get('tname') or card['tid'])
        if card.get('tprice') is not None:
            transport += ' · %s点' % card['tprice']
        parts.append(transport)
    if card.get('hit'):
        parts.append(card.get('reason') or '禁卡')
    return ' · '.join(part for part in parts if part)


class DeckWindow(QDialog):
    def __init__(self, parent=None):
        super().__init__(parent)
        self.cache = PixmapCache()
        self.card_widgets = []
        self.detail = {}
        self.setWindowTitle('完整卡组')
        self.resize(1100, 760)
        root = QVBoxLayout(self)
        top = QHBoxLayout()
        self.emblem = QLabel()
        self.emblem.setFixedSize(88, 88)
        self.emblem.setAlignment(Qt.AlignCenter)
        top.addWidget(self.emblem)
        self.header = QLabel('等待卡组')
        self.header.setObjectName('PageTitle')
        self.header.setWordWrap(True)
        top.addWidget(self.header, 1)
        copy = QPushButton('复制原码')
        copy.clicked.connect(lambda: QApplication.clipboard().setText(self.detail.get('code') or ''))
        top.addWidget(copy)
        root.addLayout(top)
        self.subheader = QLabel('')
        self.subheader.setObjectName('Caption')
        self.subheader.setWordWrap(True)
        root.addWidget(self.subheader)
        self.tabs = QTabWidget()
        self.category_pages = {}
        for category in ORDER:
            page = QScrollArea()
            page.setWidgetResizable(True)
            inner = QWidget()
            layout = QVBoxLayout(inner)
            layout.setSpacing(7)
            page.setWidget(inner)
            self.tabs.addTab(page, CAT_ZH[category])
            self.category_pages[category] = (inner, layout)
        root.addWidget(self.tabs, 1)

    def show_detail(self, detail):
        self.detail = detail or {}
        self.card_widgets = []
        for _, layout in self.category_pages.values():
            while layout.count():
                item = layout.takeAt(0)
                if item.widget():
                    item.widget().deleteLater()
        if not self.detail.get('ok'):
            self.header.setText(self.detail.get('error') or '卡组读取失败')
            self.subheader.setText('')
            return
        coal = {'0': '北约', '1': '华约'}.get(str(self.detail.get('coal')), '未知阵营')
        self.header.setText('%s · %s · AP %s / %s' % (
            self.detail.get('divzh') or '未知师', coal,
            self.detail.get('ap', 0), self.detail.get('max', '—')))
        used = self.detail.get('used') or {}
        category_ap = ' · '.join('%s %s' % (CAT_ZH.get(cat, cat), used.get(cat, 0))
                                 for cat in ORDER)
        self.subheader.setText('%s\n%s\n禁卡命中 %s · %s' % (
            self.detail.get('orig') or '', category_ap, self.detail.get('hits', 0),
            '官方可玩' if self.detail.get('playable') else '不可推送'))
        emblem = self.cache.get('div:%s' % self.detail.get('div'), self.detail.get('emblem'))
        self.emblem.setPixmap(emblem.scaled(80, 80, Qt.KeepAspectRatio, Qt.SmoothTransformation)
                              if emblem is not None else QPixmap())
        for category in ORDER:
            inner, layout = self.category_pages[category]
            for card in self.detail.get('cards', []):
                if (card.get('cat') or '') != category:
                    continue
                widget = self._card_widget(card)
                layout.addWidget(widget)
                self.card_widgets.append(widget)
            layout.addStretch(1)

    def _card_widget(self, card):
        frame = QFrame()
        frame.setObjectName('Card')
        layout = QHBoxLayout(frame)
        layout.setContentsMargins(10, 8, 10, 8)
        image = QLabel()
        image.setFixedSize(72, 48)
        pixmap = self.cache.get('unit:%s' % card.get('uid'), card.get('img'))
        if pixmap is not None:
            image.setPixmap(pixmap.scaled(72, 48, Qt.KeepAspectRatio, Qt.SmoothTransformation))
        layout.addWidget(image)
        text = QLabel(card_text(card))
        text.setWordWrap(True)
        if card.get('hit'):
            text.setObjectName('WarnText')
        layout.addWidget(text, 1)
        if card.get('tid') and card.get('timg'):
            transport = QLabel()
            transport.setFixedSize(72, 48)
            tpix = self.cache.get('unit:%s' % card.get('tid'), card.get('timg'))
            if tpix is not None:
                transport.setPixmap(tpix.scaled(72, 48, Qt.KeepAspectRatio,
                                                Qt.SmoothTransformation))
            layout.addWidget(transport)
        return frame

    def cards_text(self):
        return '\n'.join(widget.layout().itemAt(1).widget().text()
                         for widget in self.card_widgets)

    def transport_count(self):
        return sum(1 for card in self.detail.get('cards', []) if card.get('tid'))


class ManualDeckPanel(QWidget):
    def __init__(self, api, runner, room, ids_provider=None, parent=None):
        super().__init__(parent)
        self.api = api
        self.runner = runner
        self.room = str(room)
        self.ids_provider = ids_provider
        self.detail = None
        self.pending = 0
        self.results = []
        root = QVBoxLayout(self)
        title = QLabel('手动粘贴卡组')
        title.setObjectName('RowTitle')
        root.addWidget(title)
        self.code = QPlainTextEdit()
        self.code.setPlaceholderText('粘贴官方可玩、非 Mod 卡组码…')
        self.code.setMaximumHeight(110)
        root.addWidget(self.code)
        self.player_ids = QLineEdit()
        self.player_ids.setPlaceholderText('玩家 ID，多个用逗号分隔；也可用当前勾选玩家')
        root.addWidget(self.player_ids)
        buttons = QHBoxLayout()
        self.check_button = QPushButton('解析检查')
        self.check_button.clicked.connect(self.check)
        buttons.addWidget(self.check_button)
        self.push_button = QPushButton('推送卡组（直接替换）')
        th.tone(self.push_button, 'primary')
        self.push_button.setEnabled(False)
        self.push_button.clicked.connect(self.push)
        buttons.addWidget(self.push_button)
        root.addLayout(buttons)
        self.status = QLabel('先解析检查，再推送给指定玩家；不影响其他玩家。')
        self.status.setObjectName('Caption')
        self.status.setWordWrap(True)
        root.addWidget(self.status)

    def check(self):
        self.detail = None
        self.push_button.setEnabled(False)
        self.check_button.setDisabled(True)
        self.status.setText('正在解析…')
        code = self.code.toPlainText().strip()
        self.runner.submit('deck:check:' + self.room,
                           lambda: self.api.call('paste_check', code),
                           self._check_done, self._check_failed)

    def _check_done(self, result):
        self.check_button.setDisabled(False)
        if not result.get('ok'):
            self.status.setText(result.get('error') or '卡组码无效')
            return
        if not result.get('playable'):
            self.status.setText('不可推送：只允许官方可玩师、非 Mod 卡组')
            return
        self.detail = result
        self.status.setText('解析通过：%s · AP %s/%s · %d 张卡' % (
            result.get('divzh'), result.get('ap'), result.get('max'),
            len(result.get('cards') or [])))
        self.push_button.setEnabled(True)

    def _check_failed(self, error):
        self.check_button.setDisabled(False)
        self.push_button.setEnabled(False)
        self.status.setText(str(error))

    def _ids(self):
        if self.ids_provider:
            ids = self.ids_provider()
            if ids:
                return [str(pid) for pid in ids]
        text = self.player_ids.text().replace('，', ',').replace(' ', ',')
        return [pid for pid in text.split(',') if pid]

    def push(self, confirmed=False):
        ids = self._ids()
        if not self.detail or not self.detail.get('ok'):
            self.status.setText('请先通过解析检查')
            return
        if not ids or any(not pid.isdigit() for pid in ids):
            self.status.setText('请输入有效的数字玩家 ID')
            return
        if not confirmed and not confirm(
                self, '直接替换卡组确认',
                '确定在房间 %s 将卡组直接替换给 %d 名玩家？\n只影响输入的玩家 ID。'
                % (self.room, len(ids))):
            return
        self.pending = len(ids)
        self.results = []
        self.push_button.setDisabled(True)
        code = self.code.toPlainText().strip()
        for pid in ids:
            params = {'pid': pid, 'room': self.room, 'code': code}
            self.runner.submit('deck:push:%s:%s' % (self.room, pid),
                               lambda p=params: self.api.call('action', 'deck', p),
                               lambda result, p=pid: self._push_done(p, result),
                               lambda error, p=pid: self._push_done(
                                   p, {'ok': False, 'error': error}))

    def _push_done(self, pid, result):
        self.results.append((pid, result))
        if len(self.results) < self.pending:
            self.status.setText('正在推送 %d / %d' % (len(self.results), self.pending))
            return
        success = sum(1 for _, result in self.results if result.get('ok'))
        failures = ['%s：%s' % (pid, result.get('error') or result.get('reason') or '失败')
                    for pid, result in self.results if not result.get('ok')]
        self.status.setText('推送成功 %d · 失败 %d%s' % (
            success, self.pending - success, ('；' + '；'.join(failures)) if failures else ''))
        self.push_button.setEnabled(True)
        self.pending = 0
