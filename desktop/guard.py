import copy

from PySide6.QtCore import Qt
from PySide6.QtWidgets import (
    QAbstractItemView, QCheckBox, QHBoxLayout, QHeaderView,
    QLabel, QLineEdit, QPushButton, QTableWidget, QTableWidgetItem,
    QVBoxLayout, QWidget)

from . import theme as th
from .widgets import WheelSafeComboBox as QComboBox


class GuardPage(QWidget):
    def __init__(self, api, runner, room, parent=None):
        super().__init__(parent)
        self.api = api
        self.runner = runner
        self.room_id = str(room)
        self.config = {}
        self.last_saved_room = None
        self.units_listed = False
        self._agent_ok = True
        root = QVBoxLayout(self)
        root.setContentsMargins(0, 0, 0, 0)
        top = QHBoxLayout()
        top.addWidget(QLabel('房间'))
        self.room = QComboBox()
        self.room.setFixedWidth(90)
        self.room.currentTextChanged.connect(self._room_changed)
        top.addWidget(self.room)
        self.enabled = QCheckBox('启用该房 P1 自动保安（默认关闭）')
        top.addWidget(self.enabled, 1)
        self.save_button = QPushButton('保存该房名单')
        th.tone(self.save_button, 'primary')
        self.save_button.clicked.connect(self.save_room)
        top.addWidget(self.save_button)
        root.addLayout(top)
        search_row = QHBoxLayout()
        self.search = QLineEdit()
        self.search.setPlaceholderText('按单位名或 ID 搜索…')
        self.search.returnPressed.connect(self.search_units)
        search_row.addWidget(self.search, 1)
        search = QPushButton('搜索')
        search.clicked.connect(self.search_units)
        search_row.addWidget(search)
        root.addLayout(search_row)
        self.units_table = QTableWidget(0, 5)
        self.units_table.setHorizontalHeaderLabels(['勾选', 'ID', '单位', '价格', '分类'])
        self.units_table.horizontalHeader().setSectionResizeMode(2, QHeaderView.Stretch)
        self.units_table.setEditTriggers(QAbstractItemView.NoEditTriggers)
        self.units_table.cellClicked.connect(self._unit_cell_clicked)
        root.addWidget(self.units_table, 1)
        self.selected = QHBoxLayout()
        self.selected.addWidget(QLabel('已选：'))
        self.selected.addStretch(1)
        root.addLayout(self.selected)
        self.status = QLabel('名单只保存到当前房；其他房配置不变。')
        self.status.setObjectName('Caption')
        self.status.setWordWrap(True)
        root.addWidget(self.status)

    NO_AGENT_TEXT = ('纯 RCON 模式没有采集器：这份单位封禁名单保存在服务器上，读不到也存不了。'
                     '在服务器装好采集器后，到「服务器管理」填地址和 token 就能用。')

    def set_agent_available(self, available):
        self._agent_ok = bool(available)
        self.enabled.setDisabled(not available)
        self.save_button.setDisabled(not available)
        if not available:
            self.status.setText(self.NO_AGENT_TEXT)

    def load_site(self):
        if not self._agent_ok:
            self.status.setText(self.NO_AGENT_TEXT)
            return
        self.runner.submit('guard:load', lambda: self.api.call('guard_cfg'),
                           self._loaded, lambda error: self.status.setText(str(error)))

    def _loaded(self, result):
        if not result.get('ok'):
            self.status.setText(result.get('error') or '读取失败')
            return
        self.config = copy.deepcopy(result.get('rooms') or {})
        current = self.room.currentText()
        self.room.blockSignals(True)
        self.room.clear()
        for room in sorted(self.config, key=lambda value: int(value) if value.isdigit() else 999):
            self.room.addItem(room)
        if not self.room.count():
            self.room.addItem(self.room_id)
            self.config[self.room_id] = {'enabled': False, 'banned': []}
        self.room.setCurrentText(current if current in self.config else self.room_id)
        self.room.blockSignals(False)
        self._room_changed(self.room.currentText())
        if not self.units_listed:
            self.search_units()

    def _room_changed(self, room):
        if not room:
            return
        self.room_id = str(room)
        entry = self.config.setdefault(self.room_id, {'enabled': False, 'banned': []})
        self.enabled.setChecked(bool(entry.get('enabled', False)))
        self._render_selected()

    def search_units(self):
        query = self.search.text().strip()
        self.runner.submit('guard:units:' + query,
                           lambda: self.api.call('units_query', query),
                           self._units_done, lambda error: self.status.setText(str(error)))

    def _units_done(self, rows):
        if not isinstance(rows, list):
            rows = []
        self.units_listed = True
        self.units_table.setRowCount(0)
        selected = self._banned_ids()
        for unit in rows:
            row = self.units_table.rowCount()
            self.units_table.insertRow(row)
            mark = QTableWidgetItem('☑' if unit.get('id') in selected else '☐')
            mark.setTextAlignment(Qt.AlignCenter)
            mark.setData(Qt.UserRole, unit.get('id'))
            self.units_table.setItem(row, 0, mark)
            for column, value in enumerate((unit.get('id'), unit.get('name'),
                                            unit.get('price'), unit.get('cat')), start=1):
                self.units_table.setItem(row, column, QTableWidgetItem(str(value or '')))
        if rows:
            more = '' if self.search.text().strip() else '（前 200 个，输入关键字可筛选）'
            self.status.setText('名单只保存到当前房；其他房配置不变。已列出 %d 个单位%s。'
                                % (len(rows), more))
        else:
            self.status.setText('没有匹配的单位；清空搜索框再点「搜索」可列出全部。')

    def _banned_ids(self):
        entry = self.config.get(self.room_id, {})
        return {item.get('id') for item in entry.get('banned', [])}

    def _unit_cell_clicked(self, row, column):
        if column != 0:
            return
        item = self.units_table.item(row, 0)
        if not item or item.data(Qt.UserRole) is None:
            return
        name = self.units_table.item(row, 2)
        unit = {'id': item.data(Qt.UserRole), 'name': name.text() if name else ''}
        self.toggle_unit(unit, unit['id'] not in self._banned_ids())

    def _paint_unit_marks(self):
        selected = self._banned_ids()
        for row in range(self.units_table.rowCount()):
            item = self.units_table.item(row, 0)
            if item:
                item.setText('☑' if item.data(Qt.UserRole) in selected else '☐')

    def toggle_unit(self, unit, checked):
        entry = self.config.setdefault(self.room_id, {'enabled': False, 'banned': []})
        entry['banned'] = [item for item in entry.get('banned', [])
                           if item.get('id') != unit.get('id')]
        if checked:
            entry['banned'].append({'id': unit['id'], 'name': unit['name']})
        self._paint_unit_marks()
        self._render_selected()

    def _render_selected(self):
        while self.selected.count() > 2:
            item = self.selected.takeAt(1)
            if item.widget():
                item.widget().deleteLater()
        banned = self.config.get(self.room_id, {}).get('banned', [])
        for unit in banned:
            button = QPushButton('%s ×' % unit.get('name'))
            button.clicked.connect(lambda _=False, u=unit: self.toggle_unit(u, False))
            self.selected.insertWidget(self.selected.count() - 1, button)

    def save_room(self):
        room = self.room.currentText() or self.room_id
        entry = self.config.setdefault(room, {'enabled': False, 'banned': []})
        entry['enabled'] = self.enabled.isChecked()
        banned = copy.deepcopy(entry.get('banned', []))
        enabled = entry['enabled']
        self.last_saved_room = room
        self.save_button.setDisabled(True)
        self.status.setText('正在保存到 P1…')
        accepted = self.runner.submit(
            'guard:save:' + room,
            lambda: self.api.call('set_guard_cfg', room, enabled, banned),
            self._saved, self._save_failed)
        if not accepted:
            self.save_button.setDisabled(False)
            self.status.setText('上一次保存尚未结束')

    def _saved(self, result):
        self.save_button.setDisabled(False)
        self.status.setText('已保存当前房；其他房未修改' if result.get('ok')
                            else result.get('error') or '保存失败')

    def _save_failed(self, error):
        self.save_button.setDisabled(False)
        self.status.setText(str(error))
