import json
from datetime import datetime

from PySide6.QtCore import QProcess
from PySide6.QtGui import QColor
from PySide6.QtWidgets import (
    QAbstractItemView, QCheckBox, QFileDialog, QFormLayout,
    QHBoxLayout, QHeaderView, QLabel, QLineEdit, QPlainTextEdit,
    QPushButton, QTableWidget, QTableWidgetItem, QVBoxLayout, QWidget)

from .diagnostics import redact
from .dialogs import HistoryDialog
from .widgets import WheelSafeComboBox as QComboBox


def tail_lines(raw):
    """采集器 /debug 的 tail 可能是字符串，也可能是 {at,line,backfill} 记录；统一成一行一条。"""
    if not raw:
        return []
    if not isinstance(raw, (list, tuple)):
        raw = [raw]
    lines = []
    for item in raw:
        if isinstance(item, dict):
            text = str(item.get('line') or '')
            stamp = item.get('at')
            if text and isinstance(stamp, (int, float)):
                text = '%s %s' % (datetime.fromtimestamp(stamp).strftime('%H:%M:%S'), text)
            lines.append(text)
        else:
            lines.append(str(item))
    return lines


class AuditPage(QWidget):
    def __init__(self, api, runner, parent=None):
        super().__init__(parent)
        self.api = api
        self.runner = runner
        self.offset = 0
        self.limit = 100
        self.total = 0
        self._loaded_once = False
        root = QVBoxLayout(self)
        filters = QHBoxLayout()
        self.search = QLineEdit()
        self.search.setPlaceholderText('全文搜索…')
        filters.addWidget(self.search, 1)
        self.action = QLineEdit()
        self.action.setPlaceholderText('动作')
        filters.addWidget(self.action)
        self.room = QLineEdit()
        self.room.setPlaceholderText('房间')
        filters.addWidget(self.room)
        self.site = QLineEdit()
        self.site.setPlaceholderText('站点')
        filters.addWidget(self.site)
        refresh = QPushButton('查询')
        refresh.clicked.connect(self.refresh)
        filters.addWidget(refresh)
        export = QPushButton('导出全部过滤结果')
        export.clicked.connect(self.export)
        filters.addWidget(export)
        root.addLayout(filters)
        self.table = QTableWidget(0, 6)
        self.table.setHorizontalHeaderLabels(['时间', '站点', '房间', '动作', '目标', '结果'])
        self.table.horizontalHeader().setSectionResizeMode(5, QHeaderView.Stretch)
        self.table.setEditTriggers(QAbstractItemView.NoEditTriggers)
        root.addWidget(self.table, 1)
        self.empty_hint = QLabel('暂无审计记录。封禁、换图、重启等操作都会自动记录在这里，'
                                 '可搜索、可导出。')
        self.empty_hint.setObjectName('emptyHint')
        self.empty_hint.setProperty('class', 'dim')
        self.empty_hint.setWordWrap(True)
        root.addWidget(self.empty_hint)
        bottom = QHBoxLayout()
        self.prev_button = QPushButton('上一页')
        self.prev_button.clicked.connect(self.prev_page)
        bottom.addWidget(self.prev_button)
        self.next_button = QPushButton('下一页')
        self.next_button.clicked.connect(self.next_page)
        bottom.addWidget(self.next_button)
        self.page_label = QLabel('')
        bottom.addWidget(self.page_label)
        self.status = QLabel('')
        bottom.addWidget(self.status, 1)
        root.addLayout(bottom)

    def filter(self):
        return {'q': self.search.text().strip(), 'action': self.action.text().strip(),
                'room': self.room.text().strip(), 'site': self.site.text().strip()}

    def refresh(self):
        self.runner.submit('audit:%d' % self.offset,
                           lambda: self.api.call('audit_list', self.filter(),
                                                 self.offset, self.limit),
                           self._done, lambda error: self.status.setText(str(error)))

    def _done(self, result):
        if not self._loaded_once:
            self.offset = int(result.get('offset') or 0)
            self._loaded_once = True
        self.total = int(result.get('total') or 0)
        rows = result.get('items') or []
        self.table.setRowCount(0)
        for record in rows:
            row = self.table.rowCount()
            self.table.insertRow(row)
            try:
                stamp = datetime.fromtimestamp(float(record.get('ts'))).strftime('%Y-%m-%d %H:%M:%S')
            except (TypeError, ValueError, OSError):
                stamp = '—'
            values = [stamp, record.get('site'), record.get('room'), record.get('action'),
                      record.get('target'), json.dumps(record.get('result'), ensure_ascii=False)]
            for column, value in enumerate(values):
                self.table.setItem(row, column, QTableWidgetItem(str(value or '')))
        pages = max(1, (self.total + self.limit - 1) // self.limit)
        current = min(pages, self.offset // self.limit + 1)
        self.page_label.setText('第 %d / %d 页 · 共 %d 条' % (current, pages, self.total))
        self.prev_button.setEnabled(self.offset > 0)
        self.next_button.setEnabled(self.offset + self.limit < self.total)
        self.empty_hint.setVisible(not rows)

    def next_page(self):
        if self.offset + self.limit < self.total:
            self.offset += self.limit
            self.refresh()

    def prev_page(self):
        if self.offset:
            self.offset = max(0, self.offset - self.limit)
            self.refresh()

    def export(self):
        self.runner.submit('audit:export', lambda: self.api.call('audit_export', self.filter()),
                           self._exported, lambda error: self.status.setText(str(error)))

    def _exported(self, result):
        self.status.setText('已导出 %d 条：%s' % (result.get('count', 0), result.get('path'))
                            if result.get('ok') else result.get('error') or '导出失败')


class SelfcheckPage(QWidget):
    STATUS_ZH = {'ok': '正常', 'warn': '注意', 'fail': '失败'}

    def __init__(self, api, runner, parent=None):
        super().__init__(parent)
        self.api = api
        self.runner = runner
        self._auto_ran = False
        self._rooms_loaded = False
        root = QVBoxLayout(self)
        self.intro = QLabel('体检：检查控制器 ↔ 采集器 ↔ 服务器这条线通不通、数据新不新鲜；'
                            '失败项会给出修复建议。')
        self.intro.setObjectName('Caption')
        self.intro.setWordWrap(True)
        root.addWidget(self.intro)
        bar = QHBoxLayout()
        self.run_button = QPushButton('运行完整自检')
        self.run_button.clicked.connect(self.run)
        bar.addWidget(self.run_button)
        self.room = QComboBox()
        self.room.setEditable(True)
        self.room.setMinimumWidth(180)
        self.room.lineEdit().setPlaceholderText('选择房间')
        self.room.setToolTip('房间下拉里直接选；点「查看采集器诊断」看该房采集器的原始日志（已脱敏）')
        self.room.addItem('', '')
        self.room.lineEdit().setPlaceholderText('正在读取房间列表…')
        bar.addWidget(self.room)
        debug = QPushButton('查看采集器诊断')
        debug.clicked.connect(self.show_debug)
        bar.addWidget(debug)
        root.addLayout(bar)
        self.empty_hint = QLabel('尚未体检。点「运行完整自检」开始；'
                                 '下拉选一个房间再点「查看采集器诊断」可看该房原始日志。')
        self.empty_hint.setObjectName('emptyHint')
        self.empty_hint.setProperty('class', 'dim')
        self.empty_hint.setWordWrap(True)
        root.addWidget(self.empty_hint)
        self.table = QTableWidget(0, 3)
        self.table.setHorizontalHeaderLabels(['检查项', '状态', '详情'])
        self.table.horizontalHeader().setSectionResizeMode(0, QHeaderView.Stretch)
        self.table.horizontalHeader().setSectionResizeMode(2, QHeaderView.Stretch)
        self.table.setEditTriggers(QAbstractItemView.NoEditTriggers)
        root.addWidget(self.table, 1)
        self.details = QPlainTextEdit()
        self.details.setReadOnly(True)
        self.details.setPlaceholderText('修复建议与诊断详情会显示在这里。')
        root.addWidget(self.details)

    def showEvent(self, event):
        super().showEvent(event)
        if not self._rooms_loaded:
            self._rooms_loaded = True
            self.load_rooms()
        if not self._auto_ran:
            self._auto_ran = True
            self.run()

    def load_rooms(self):
        """房间下拉直接列服务器上的房间，管理员不用记房间号。"""
        self.runner.submit('selfcheck:rooms', lambda: self.api.call('dashboard'),
                           self._rooms_done, self._rooms_failed)

    def _rooms_done(self, data):
        rooms = []
        for site in data.get('sites') or []:
            for room in site.get('rooms') or []:
                number = str(room.get('room') or '').strip()
                if not number:
                    continue
                label = '%s 号房' % number
                name = str(room.get('name') or '').strip()
                if name and not name.startswith('房间'):
                    label += ' · ' + name
                rooms.append((label, number))
        rooms.sort(key=lambda item: int(item[1]) if item[1].isdigit() else 999)
        keep = self.room.currentData()
        self.room.blockSignals(True)
        self.room.clear()
        if rooms:
            for label, number in rooms:
                self.room.addItem(label, number)
            index = self.room.findData(keep)
            self.room.setCurrentIndex(max(0, index))
        else:
            self.room.addItem('', '')
            self.room.lineEdit().setPlaceholderText('没有读到房间，可直接输入房间号')
        self.room.blockSignals(False)

    def _rooms_failed(self, error):
        self.room.blockSignals(True)
        self.room.clear()
        self.room.addItem('', '')
        self.room.lineEdit().setPlaceholderText('读不到房间列表，可直接输入房间号')
        self.room.blockSignals(False)
        self.room.setToolTip(str(error))

    def room_value(self):
        data = self.room.currentData()
        if data not in (None, ''):
            return str(data)
        text = self.room.currentText().strip()
        return text.split(' ')[0] if text and text.split(' ')[0].isdigit() else text

    def run(self):
        self.run_button.setDisabled(True)
        self.runner.submit('selfcheck', lambda: self.api.call('selfcheck'),
                           self._done, self._failed)

    def _done(self, result):
        self.run_button.setDisabled(False)
        items = result.get('items') or []
        self.table.setRowCount(0)
        fixes = []
        colors = {'ok': '#7fb894', 'warn': '#c9a86a', 'fail': '#d4847f'}
        for item in items:
            row = self.table.rowCount()
            self.table.insertRow(row)
            raw = str(item.get('status') or 'unknown')
            status = QTableWidgetItem(self.STATUS_ZH.get(raw, raw))
            status.setData(256, item.get('status'))
            status.setForeground(QColor(colors.get(item.get('status'), '#ececf0')))
            self.table.setItem(row, 0, QTableWidgetItem(str(item.get('name') or item.get('key'))))
            self.table.setItem(row, 1, status)
            self.table.setItem(row, 2, QTableWidgetItem(str(item.get('detail') or '')))
            if item.get('fix'):
                fixes.append('%s：%s' % (item.get('name'), item.get('fix')))
        self.details.setPlainText('\n'.join(fixes) or '自检完成，无额外修复建议。')
        self.empty_hint.setVisible(not items)

    def _failed(self, error):
        self.run_button.setDisabled(False)
        self.details.setPlainText(str(error))

    def row_status(self, row):
        return self.table.item(row, 1).data(256)

    def show_debug(self):
        room = self.room_value()
        if not room:
            self.details.setPlainText('请先在下拉里选一个房间')
            return
        self.runner.submit('debug:' + room, lambda: self.api.call('debug', room),
                           self._debug_done, self._failed)

    def _debug_done(self, result):
        if not result.get('ok'):
            self.details.setPlainText(result.get('error') or '诊断读取失败')
            return
        summary = {key: value for key, value in result.items() if key != 'tail'}
        text = json.dumps(summary, ensure_ascii=False, indent=2)
        text += '\n\n末尾原始日志（已脱敏）：\n' + '\n'.join(tail_lines(result.get('tail')))
        self.details.setPlainText(redact(text))

    def details_text(self):
        return self.details.toPlainText()


class GlobalSettingsPage(QWidget):
    def __init__(self, api, runner, history=None, on_theme=None, on_servers=None, parent=None):
        super().__init__(parent)
        self.api = api
        self.runner = runner
        self.history = history
        self.on_theme = on_theme
        self.on_servers = on_servers
        root = QVBoxLayout(self)
        title = QLabel('全局设置')
        title.setObjectName('PageTitle')
        root.addWidget(title)
        form = QFormLayout()
        self.theme = QComboBox()
        self.theme.addItem('石墨灰', 'graphite')
        self.theme.addItem('军工黄铜', 'brass')
        self.theme.currentIndexChanged.connect(lambda _: self.on_theme(self.theme.currentData())
                                                if self.on_theme else None)
        form.addRow('界面主题', self.theme)
        root.addLayout(form)
        history = QPushButton('命令历史设置')
        history.clicked.connect(self.open_history)
        root.addWidget(history)
        self.empty_toggle = QCheckBox('封禁自动生效：房间空 5 分钟后自动重启，让封禁名单落盘')
        self.empty_toggle.setChecked(True)
        self.empty_toggle.toggled.connect(self._empty_changed)
        root.addWidget(self.empty_toggle)
        empty_hint = QLabel('只在有未生效的封禁改动时触发；有人在对局中不会重启。')
        empty_hint.setObjectName('Caption')
        empty_hint.setWordWrap(True)
        root.addWidget(empty_hint)
        updater = QPushButton('打开官方数据更新器…')
        updater.clicked.connect(self.open_updater)
        root.addWidget(updater)
        servers = QPushButton('服务器与分组管理')
        servers.clicked.connect(lambda: self.on_servers() if self.on_servers else None)
        root.addWidget(servers)
        version = QLabel('版本：WARNO 控制器 2.0 桌面完整版\n数据版本：随包官方单位、师徽与地图数据')
        version.setObjectName('Caption')
        root.addWidget(version)
        self.status = QLabel('')
        self.status.setObjectName('Caption')
        self.status.setWordWrap(True)
        root.addWidget(self.status)
        root.addStretch(1)
        self.load_empty()

    def load_empty(self):
        self.runner.submit('empty:load', lambda: self.api.call('empty_restart_cfg'),
                           self._empty_loaded, lambda error: self.status.setText(str(error)))

    def _empty_loaded(self, result):
        self.empty_toggle.blockSignals(True)
        self.empty_toggle.setEnabled(bool(result.get('ok')))
        if result.get('ok'):
            self.empty_toggle.setChecked(bool(result.get('enabled')))
        else:
            self.status.setText(result.get('error') or '无法读取封禁自动生效开关')
        self.empty_toggle.blockSignals(False)

    def _empty_changed(self, checked):
        self.status.setText('正在保存 P1 空房开关…')
        self.runner.submit('empty:set', lambda: self.api.call('set_empty_restart_cfg', checked),
                           lambda result: self._empty_saved(result, checked),
                           lambda error: self._empty_saved({'ok': False, 'error': error}, checked))

    def _empty_saved(self, result, requested):
        if result.get('ok'):
            self.status.setText('封禁自动生效已' + ('开启' if requested else '关闭'))
            return
        self.empty_toggle.blockSignals(True)
        self.empty_toggle.setChecked(not requested)
        self.empty_toggle.blockSignals(False)
        self.status.setText(result.get('error') or '保存失败')

    def open_history(self):
        if self.history is not None:
            HistoryDialog(self.history, parent=self).exec()

    def open_updater(self):
        path, _ = QFileDialog.getOpenFileName(self, '选择官方数据更新器', '', '程序 (*.exe)')
        if path:
            QProcess.startDetached(path, [])
