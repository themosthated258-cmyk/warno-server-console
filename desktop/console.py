import html
import time

from PySide6.QtCore import QEvent, Qt, QStringListModel, QTimer
from PySide6.QtWidgets import (
    QCompleter, QHBoxLayout, QLineEdit, QPushButton, QTextEdit, QVBoxLayout, QWidget)

from .widgets import later


class ConsolePage(QWidget):
    def __init__(self, api, runner, room, history, on_players_refresh=None,
                 on_maps=None, on_restart=None, parent=None):
        super().__init__(parent)
        self.api = api
        self.runner = runner
        self.room = str(room)
        self.history = history
        self.on_players_refresh = on_players_refresh
        self.on_maps = on_maps
        self.on_restart = on_restart
        self.map_codes = []
        self.quick_buttons = []
        self._refresh_after_send = False
        # BUG-021：程序替你发的 RCON（踢/封/跳边/改设置……）也显示在这里
        self.feed_since = 0
        self._feed_loaded = False
        root = QVBoxLayout(self)
        root.setContentsMargins(0, 0, 0, 0)
        quick = QHBoxLayout()
        for text, handler in (('刷新玩家', self.refresh_players),
                              ('换图', lambda: self.on_maps() if self.on_maps else None),
                              ('重启', lambda: self.on_restart() if self.on_restart else None),
                              ('历史设置', self.open_history_settings),
                              ('清空显示', self.clear_display)):
            button = QPushButton(text)
            button.clicked.connect(handler)
            self.quick_buttons.append(button)
            quick.addWidget(button)
        root.addLayout(quick)
        self.output = QTextEdit()
        self.output.setReadOnly(True)
        self.output.setPlaceholderText('控制台输出会显示在这里；输入 RCON 命令后按发送。')
        self.output.setLineWrapMode(QTextEdit.NoWrap)
        root.addWidget(self.output, 1)
        bottom = QHBoxLayout()
        self.input = QLineEdit()
        self.input.setMaxLength(401)
        self.input.setPlaceholderText('输入 RCON 命令；↑↓ 翻历史，地图代号可自动补全')
        self.input.returnPressed.connect(self.send)
        self.input.installEventFilter(self)
        bottom.addWidget(self.input, 1)
        self.send_button = QPushButton('发送')
        self.send_button.clicked.connect(self.send)
        bottom.addWidget(self.send_button)
        root.addLayout(bottom)
        self.completer = QCompleter(self)
        self.completer.setCaseSensitivity(Qt.CaseInsensitive)
        self.completer.setFilterMode(Qt.MatchContains)
        self.completer.setCompletionMode(QCompleter.PopupCompletion)
        self.input.setCompleter(self.completer)
        self.refresh_completer()
        self.feed_timer = QTimer(self)
        self.feed_timer.setInterval(1000)
        self.feed_timer.timeout.connect(self._feed_tick)
        self.feed_timer.start()

    # ---------- 动作指令流 ----------
    def _feed_tick(self):
        if self.isVisible():
            self.poll_feed()

    def poll_feed(self):
        self.runner.submit('console:feed:' + self.room,
                           lambda: self.api.call('rcon_feed', self.feed_since),
                           self._feed_done, lambda error: None)

    def _feed_done(self, result):
        try:
            items = (result or {}).get('items') or []
            if not self._feed_loaded:
                self._feed_loaded = True
                if items:
                    self.append('—— 最近由程序发出的 RCON 指令（按钮/右键操作）——', '#8e8e96')
            for item in items:
                seq = int(item.get('seq') or 0)
                if seq <= self.feed_since:
                    continue                # 已经显示过（后端重复返回同一批时不重复打印）
                self.feed_since = seq
                self._append_feed(item)
        except RuntimeError:
            pass

    def _append_feed(self, item):
        stamp = time.strftime('%H:%M:%S', time.localtime(float(item.get('ts') or 0)))
        room = str(item.get('room') or '')
        here = room == self.room
        head = '[%s] %s号房 · %s' % (stamp, room, item.get('source') or '程序')
        self.append('%s    %s' % (head, item.get('cmd') or ''), '#9aa4c0' if here else '#6f7590')
        if item.get('error'):
            self.append('    ← 失败：%s' % item['error'], '#d4847f')
        else:
            reply = (item.get('reply') or '').strip() or '(无响应体)'
            self.append('    ← %s' % reply, '#7fb894' if item.get('ok') else '#c9a86a')

    def append(self, text, color='#ececf0'):
        self.output.append('<span style="color:%s">%s</span>' % (
            color, html.escape(str(text)).replace('\n', '<br>')))

    def send(self):
        command = self.input.text()
        if '\n' in command or '\r' in command:
            self.append('命令不能包含换行', '#d4847f')
            return
        if not command.strip():
            return
        if len(command) > 400:
            self.append('命令最长 400 字符', '#d4847f')
            return
        command = command.strip()
        self.append('> ' + command, '#c9a86a')
        self.history.remember(command)
        self.input.clear()
        self._set_sending(True)
        accepted = self.runner.submit('console:' + self.room,
                                      lambda: self.api.call('rcon_exec', self.room, command),
                                      self._send_done, self._send_failed)
        if not accepted:
            self._set_sending(False)
            self._refresh_after_send = False
            self.append('上一条命令尚未结束', '#c9a86a')
        else:
            later(self, 15000, self._send_timeout)

    def _send_timeout(self):
        if self.send_button.isEnabled():
            return
        self._set_sending(False)
        self._refresh_after_send = False
        self.append('命令超时：服务器长时间未回复，请检查连接后重试', '#c9a86a')

    def _set_sending(self, sending):
        self.send_button.setDisabled(sending)
        for button in self.quick_buttons:
            button.setDisabled(sending)

    def _send_done(self, result):
        self._set_sending(False)
        if result.get('ok'):
            self.append(result.get('reply') or '(无响应体)', '#ececf0')
        else:
            self.append(result.get('error') or '命令失败', '#d4847f')
        self._finish_refresh()

    def _send_failed(self, error):
        self._set_sending(False)
        self.append(str(error), '#d4847f')
        self._finish_refresh()

    def _finish_refresh(self):
        if self._refresh_after_send:
            self._refresh_after_send = False
            if self.on_players_refresh:
                self.on_players_refresh()

    def send_command(self, command):
        self.input.setText(command)
        self.send()

    def refresh_players(self):
        self._refresh_after_send = True
        self.send_command('display_all_clients')

    def clear_display(self):
        self.output.clear()

    def open_history_settings(self):
        from .dialogs import HistoryDialog
        HistoryDialog(self.history, parent=self).exec()

    def refresh_completer(self):
        self.runner.submit('maps:completion:' + self.room,
                           lambda: self.api.call('maps_pool'),
                           self._maps_done, lambda error: None)

    def _maps_done(self, result):
        self.map_codes = [str(row.get('code')) for row in result.get('maps', [])
                          if row.get('code')]
        self.completer.setModel(QStringListModel(self.map_codes, self.completer))

    def eventFilter(self, watched, event):
        if watched is self.input and event.type() == QEvent.KeyPress:
            if event.key() == Qt.Key_Up:
                value = self.history.previous()
                if value is not None:
                    self.input.setText(value)
                return True
            if event.key() == Qt.Key_Down:
                value = self.history.next()
                if value is not None:
                    self.input.setText(value)
                return True
        return super().eventFilter(watched, event)
