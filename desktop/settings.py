from PySide6.QtCore import QTimer
from PySide6.QtWidgets import (
    QFrame, QGridLayout, QHBoxLayout, QLabel, QLineEdit,
    QMessageBox, QPushButton, QScrollArea, QVBoxLayout, QWidget)

from . import gamefields as gf
from . import theme as th
from .widgets import WheelSafeComboBox as QComboBox
from .widgets import WheelSafeSpinBox as QSpinBox


class FieldCard(QFrame):
    def __init__(self, field, on_apply, parent=None, on_clear=None):
        super().__init__(parent)
        self.field = field
        self.on_apply = on_apply
        self.on_clear = on_clear
        self.server_value = None
        self.setObjectName('Card')
        root = QVBoxLayout(self)
        root.setContentsMargins(16, 13, 16, 13)
        root.setSpacing(6)
        title = QLabel(field['label'])
        title.setObjectName('RowTitle')
        root.addWidget(title)
        variable = QLabel(field['var'])
        variable.setObjectName('Mono')
        root.addWidget(variable)
        self.current_label = QLabel('当前：未读取')
        self.current_label.setObjectName('Caption')
        root.addWidget(self.current_label)
        row = QHBoxLayout()
        self.widget = self._build_input()
        row.addWidget(self.widget, 1)
        self.apply_button = QPushButton('应用')
        self.apply_button.setFixedWidth(64)
        th.tone(self.apply_button, 'primary')
        self.apply_button.clicked.connect(lambda: self.on_apply(field['var']))
        row.addWidget(self.apply_button)
        self.clear_button = None
        if field.get('secret') and on_clear is not None:
            # 2026-11-24 止血：取消密码单独一个按钮，不再靠"清空输入框再点应用"
            self.clear_button = QPushButton('清除密码')
            th.tone(self.clear_button, 'danger')
            self.clear_button.clicked.connect(lambda: self.on_clear(field['var']))
            row.addWidget(self.clear_button)
        root.addLayout(row)
        hint_text = '' if field['kind'] == gf.TEXT else (field.get('hint') or '')
        hint = QLabel(hint_text)
        hint.setObjectName('Hint')
        hint.setWordWrap(True)
        root.addWidget(hint)
        if field.get('risky'):
            warning = QLabel('风险：实测这项改动曾导致房间中断')
            warning.setObjectName('WarnText')
            root.addWidget(warning)
        self.status = QLabel('')
        self.status.setObjectName('Caption')
        self.status.setWordWrap(True)
        root.addWidget(self.status)

    def _build_input(self):
        field = self.field
        if field['kind'] == gf.TEXT:
            widget = QLineEdit()
            widget.setPlaceholderText(field.get('hint') or '')
            if field.get('secret'):
                widget.setEchoMode(QLineEdit.Password)
                widget.setPlaceholderText('输入新密码后点「应用」；要取消密码点「清除密码」')
            return widget
        if field['kind'] == gf.INT:
            widget = QSpinBox()
            widget.setRange(int(field['lo']), int(field['hi']))
            return widget
        widget = QComboBox()
        for value, label in field.get('options') or []:
            widget.addItem(label, value)
        return widget

    def current(self):
        if self.field['kind'] == gf.TEXT:
            return self.widget.text()
        if self.field['kind'] == gf.INT:
            return self.widget.value()
        return self.widget.currentData()

    def set_from_server(self, raw):
        if raw is None:
            return
        self.server_value = str(raw)
        if self.field.get('secret'):
            # 采集器只回"已设置"/空，从不回明文。以前把"已设置"三个字原样填进了密码框，
            # 用户不改直接点应用，房间密码就真被改成了"已设置"。密码框永远留空。
            self.current_label.setText('当前：已设置密码' if raw else '当前：无密码')
            return
        self.current_label.setText('当前：' + self.server_value)
        if self.widget.hasFocus():
            return
        try:
            if self.field['kind'] == gf.TEXT:
                if self.widget.text() != str(raw):
                    self.widget.setText(str(raw))
                    self.widget.setCursorPosition(0)
            elif self.field['kind'] == gf.INT:
                number = max(self.field['lo'], min(self.field['hi'], int(str(raw).strip() or 0)))
                if self.widget.value() != number:
                    self.widget.setValue(number)
            else:
                index = self.widget.findData(int(str(raw).strip()))
                if index >= 0 and self.widget.currentIndex() != index:
                    self.widget.setCurrentIndex(index)
        except (TypeError, ValueError):
            pass

    def set_busy(self, busy):
        self.apply_button.setDisabled(busy)
        self.apply_button.setText('应用中…' if busy else '应用')
        if self.clear_button is not None:
            self.clear_button.setDisabled(busy)
        if busy:
            self.status.setText('正在应用…')

    def show_error(self, error):
        self.status.setText(str(error))


class SettingsPage(QScrollArea):
    def __init__(self, api, runner, room, parent=None):
        super().__init__(parent)
        self.api = api
        self.runner = runner
        self.room = str(room)
        self.cards = {}
        self.apply_buttons = {}
        self._cols = 0
        self.setWidgetResizable(True)
        self.setFrameShape(QFrame.NoFrame)
        self.inner = QWidget()
        self.grid = QGridLayout(self.inner)
        self.grid.setContentsMargins(0, 0, 0, 0)
        self.grid.setSpacing(12)
        for field in gf.FIELDS:
            card = FieldCard(field, self.apply_one,
                             on_clear=self.clear_password if field.get('secret') else None)
            self.cards[field['var']] = card
            self.apply_buttons[field['var']] = card.apply_button
        self.setWidget(self.inner)
        self._relayout(3)

    def _relayout(self, cols):
        if cols == self._cols:
            return
        self._cols = cols
        while self.grid.count():
            self.grid.takeAt(0)
        for index, field in enumerate(gf.FIELDS):
            self.grid.addWidget(self.cards[field['var']], index // cols, index % cols)
        self.grid.setRowStretch(self.grid.rowCount(), 1)

    def resizeEvent(self, event):
        width = self.viewport().width()
        self._relayout(3 if width >= 960 else (2 if width >= 620 else 1))
        super().resizeEvent(event)

    def load_room(self, room):
        self.room = str(room)
        self.runner.submit('settings:load:' + self.room,
                           lambda: self.api.call('room_detail', self.room),
                           self._detail_done,
                           lambda error: self.cards['ServerName'].show_error(error))

    def _detail_done(self, result):
        if not result.get('ok'):
            self.cards['ServerName'].show_error(result.get('error') or '读取失败')
            return
        if result.get('current_values') is False:
            for card in self.cards.values():
                card.current_label.setText('当前：纯 RCON 无法读取；仍可编辑并应用')
            return
        self.render_values(result.get('settings') or {})

    def render_values(self, settings):
        for var, card in self.cards.items():
            if var in settings:
                card.set_from_server(settings[var])

    def clear_password(self, var='Password'):
        card = self.cards[var]
        if QMessageBox.question(
                self, '清除密码', '确定取消这个房间的密码？\n清除后任何人都能直接进房。') != QMessageBox.Yes:
            return
        self._submit(var, '')

    def apply_one(self, var):
        card = self.cards[var]
        if gf.BY_VAR[var].get('secret') and not str(card.current()).strip():
            # 空密码框 + 应用 = 想取消密码，走清除流程（带确认）
            self.clear_password(var)
            return
        value, error = gf.coerce(gf.BY_VAR[var], card.current())
        if error:
            card.show_error(error)
            return
        if var == 'NbMinPlayer' and int(value) > self.cards['NbMaxPlayer'].widget.value():
            card.show_error('开局最小人数不能高于最大玩家数')
            return
        if gf.BY_VAR[var].get('risky') and QMessageBox.question(
                self, '风险确认', '%s 实测改动曾导致房间中断、玩家崩溃。\n确定只应用这一项吗？'
                % gf.BY_VAR[var]['label']) != QMessageBox.Yes:
            return
        self._submit(var, value)

    def _submit(self, var, value):
        card = self.cards[var]
        card.set_busy(True)
        accepted = self.runner.submit(
            'vars:%s:%s' % (self.room, var),
            lambda: self.api.call('apply_var', self.room, var, value),
            lambda result: self.on_applied(var, result),
            lambda error: self.on_applied(var, {'ok': False, 'runtime_ok': False,
                                                'executed': False, 'error': error}))
        if not accepted:
            card.show_error('这一项上一次应用尚未结束')
        else:
            QTimer.singleShot(15000, lambda: self._apply_timeout(var))

    def _apply_timeout(self, var):
        card = self.cards[var]
        if not card.apply_button.isEnabled():
            card.set_busy(False)
            card.status.setText('应用超时：服务器长时间未确认，请检查连接后重试')

    def on_applied(self, var, result):
        card = self.cards[var]
        card.set_busy(False)
        if result.get('password_op'):
            card.status.setText(result.get('message') or result.get('error') or '')
            if result.get('ok'):
                card.widget.clear()
                card.current_label.setText(
                    '当前：已设置密码' if result.get('password_set') else '当前：无密码')
            return
        if result.get('message'):
            card.status.setText(result['message'])
            if result.get('ok'):
                QTimer.singleShot(8000, lambda: self._fade_status(var))
            return
        if result.get('runtime_ok') and result.get('persist_ok') is False:
            card.status.setText('已立即生效，但重启保持失败：' + (result.get('error') or '落盘失败'))
        elif result.get('runtime_ok') and result.get('persist_ok') is None:
            card.status.setText('已立即生效；纯 RCON 无法保证重启后保持')
        elif result.get('ok'):
            card.status.setText('已立即生效（重启该房后恢复默认）')
            QTimer.singleShot(8000, lambda: self._fade_status(var))
        else:
            card.status.setText('应用失败：' + (result.get('error') or '服务器未确认'))

    def _fade_status(self, var):
        self.cards[var].status.setText('')
