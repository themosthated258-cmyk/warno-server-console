import time
from pathlib import Path

from PySide6.QtCore import Qt
from PySide6.QtGui import QColor, QFont
from PySide6.QtWidgets import (
    QAbstractItemView, QDialog, QFileDialog, QFormLayout, QFrame,
    QHBoxLayout, QHeaderView, QLabel, QLineEdit, QListWidget, QListWidgetItem, QMessageBox,
    QPushButton, QTableWidget, QTableWidgetItem, QVBoxLayout, QWidget)

import backend
from . import theme as th
from .map_pool import MapPool, display_name, filter_maps, map_size
from .widgets import WheelSafeComboBox as QComboBox


# ---- 2026-11-24 止血：地图页外观（只动样子，不动逻辑） ----
MODE_ZH = {'CONQ': '征服', 'DEST': '摧毁', 'OTHER': '其他'}
DIM = QColor('#8e8e96')


def mode_label(mode):
    mode = mode or ''
    zh = MODE_ZH.get(mode)
    return '%s %s' % (zh, mode) if zh else mode


def style_map_table(table):
    """地图表统一样式：无行号、行高一致、窄列居中、代号列等宽灰字。"""
    table.verticalHeader().setVisible(False)
    table.verticalHeader().setDefaultSectionSize(38)
    table.setShowGrid(False)
    table.setWordWrap(False)
    table.setSelectionMode(QAbstractItemView.SingleSelection)
    header = table.horizontalHeader()
    header.setHighlightSections(False)
    header.setDefaultAlignment(Qt.AlignLeft | Qt.AlignVCenter)
    header.setSectionResizeMode(0, QHeaderView.Stretch)
    header.setSectionResizeMode(1, QHeaderView.ResizeToContents)
    header.setSectionResizeMode(2, QHeaderView.Fixed)
    header.setSectionResizeMode(3, QHeaderView.Fixed)
    header.setSectionResizeMode(4, QHeaderView.Stretch)
    table.setColumnWidth(2, 72)
    table.setColumnWidth(3, 104)


def fill_map_table(table, rows, current_code=''):
    mono = QFont('Consolas')
    bold = QFont()
    bold.setBold(True)
    table.setRowCount(0)
    for item in rows:
        row = table.rowCount()
        table.insertRow(row)
        is_current = bool(current_code) and item.get('code') == current_code
        name = display_name(item)
        values = [('▶ ' + name) if is_current else name, item.get('name') or '',
                  map_size(item), mode_label(item.get('mode')), item.get('code') or '']
        for column, value in enumerate(values):
            cell = QTableWidgetItem(str(value))
            if column in (2, 3):
                cell.setTextAlignment(Qt.AlignCenter)
            if column in (1, 4):
                cell.setForeground(DIM)
            if column == 4:
                cell.setFont(mono)
            if is_current and column == 0:
                cell.setFont(bold)
                cell.setToolTip('服务器当前地图')
            table.setItem(row, column, cell)


def card(title=None, hint=None):
    frame = QFrame()
    frame.setObjectName('Card')
    layout = QVBoxLayout(frame)
    layout.setContentsMargins(16, 14, 16, 14)
    layout.setSpacing(10)
    if title:
        head = QHBoxLayout()
        label = QLabel(title)
        label.setObjectName('RowTitle')
        head.addWidget(label)
        if hint:
            tip = QLabel(hint)
            tip.setObjectName('Caption')
            head.addWidget(tip)
        head.addStretch(1)
        layout.addLayout(head)
        frame.head = head
    return frame, layout


class MapEditDialog(QDialog):
    def __init__(self, item=None, parent=None):
        super().__init__(parent)
        self.item = dict(item or {})
        self.result = None
        self.setWindowTitle('编辑地图' if item else '添加自定义地图')
        root = QVBoxLayout(self)
        form = QFormLayout()
        self.zh = QLineEdit(self.item.get('zh') or '')
        form.addRow('自定义中文名（非官方翻译）', self.zh)
        self.name = QLineEdit(self.item.get('name') or '')
        form.addRow('英文名', self.name)
        self.code = QLineEdit(self.item.get('code') or '')
        self.code.setPlaceholderText('_2x2_Hesse_1vs1_CONQ_DUEL')
        form.addRow('地图代号', self.code)
        self.mode = QComboBox()
        self.mode.addItems(['CONQ', 'DEST', 'OTHER'])
        self.mode.setCurrentText(self.item.get('mode') or 'CONQ')
        form.addRow('模式', self.mode)
        root.addLayout(form)
        save = QPushButton('保存')
        save.clicked.connect(self.accept)
        root.addWidget(save)

    def accept(self):
        code = self.code.text().strip()
        if code and not code.startswith('_'):
            code = '_' + code
        self.result = {'code': code, 'name': self.name.text().strip(),
                       'zh': self.zh.text().strip(), 'mode': self.mode.currentText(),
                       'custom': True}
        super().accept()


class MapPickerDialog(QDialog):
    """选地图立刻切换 + 地图池管理（旧版 2.0 的交互）。

    两种切图路径：双击表格任意一行；或选中一行后点下面「立即切换」。
    自定义代号也走同一个按钮。地图池的增删改也收在这里。"""

    def __init__(self, pool, current=None, on_pool_changed=None, parent=None):
        super().__init__(parent)
        self.pool = pool
        self.on_pool_changed = on_pool_changed
        self.current = current or ''
        self.picked = None
        self.picked_label = ''
        self.rows = []
        self.setWindowTitle('选择地图（立刻切换）')
        self.resize(940, 700)
        root = QVBoxLayout(self)
        root.addWidget(QLabel('选中的地图会立刻切换 —— 不受地图轮换表限制，也不用重启房间'))
        filters = QHBoxLayout()
        self.search = QLineEdit()
        self.search.setPlaceholderText('搜索官方中文 / 英文 / 代号…')
        self.search.textChanged.connect(self.render)
        filters.addWidget(self.search, 1)
        self.mode = QComboBox()
        self.mode.addItems(['全部模式', 'CONQ', 'DEST', 'OTHER'])
        self.mode.currentTextChanged.connect(self.render)
        filters.addWidget(self.mode)
        self.size = QComboBox()
        self.size.addItems(['全部人数', '2人', '4人', '6人', '8人', '20人', '自定义'])
        self.size.currentTextChanged.connect(self.render)
        filters.addWidget(self.size)
        root.addLayout(filters)
        self.table = QTableWidget(0, 5)
        self.table.setHorizontalHeaderLabels(['名称', '英文名', '人数', '模式', '地图 ID'])
        self.table.setSelectionBehavior(QAbstractItemView.SelectRows)
        self.table.setEditTriggers(QAbstractItemView.NoEditTriggers)
        style_map_table(self.table)
        self.table.doubleClicked.connect(lambda _: self.switch_current())
        root.addWidget(self.table, 1)
        switch_bar = QHBoxLayout()
        self.custom = QLineEdit()
        self.custom.setPlaceholderText('或直接填地图代号，例如 _2x2_Hesse_1vs1_CONQ_DUEL')
        switch_bar.addWidget(self.custom, 1)
        self.switch_button = QPushButton('立即切换')
        th.tone(self.switch_button, 'primary')
        self.switch_button.clicked.connect(self.switch_current)
        switch_bar.addWidget(self.switch_button)
        root.addLayout(switch_bar)
        manager = QHBoxLayout()
        for text, handler in (('添加', self.add_map), ('编辑', self.edit_map),
                              ('删除', self.delete_map), ('合并官方更新', self.merge_official),
                              ('恢复默认', self.reset_pool), ('导入', self.import_pool),
                              ('导出', self.export_pool)):
            button = QPushButton(text)
            button.clicked.connect(handler)
            manager.addWidget(button)
        root.addLayout(manager)
        foot = QHBoxLayout()
        self.status = QLabel('')
        self.status.setObjectName('Caption')
        self.status.setWordWrap(True)
        foot.addWidget(self.status, 1)
        close = QPushButton('取消')
        close.clicked.connect(self.reject)
        foot.addWidget(close)
        root.addLayout(foot)
        self.render()

    def render(self):
        self.rows = filter_maps(self.pool.maps, self.search.text(),
                                self.mode.currentText(), self.size.currentText())
        current_code = next((m.get('code') for m in self.pool.maps
                             if self.current and self.current in (m.get('code'), display_name(m))), '')
        fill_map_table(self.table, self.rows, current_code)
        now = '服务器当前地图：%s    ' % self.current if self.current else ''
        self.status.setText('%s共 %d / %d 张地图（双击任意一行也是立刻切换）'
                            % (now, len(self.rows), len(self.pool.maps)))

    def selected(self):
        row = self.table.currentRow()
        return self.rows[row] if 0 <= row < len(self.rows) else None

    def switch_current(self):
        item = self.selected()
        if item:
            self.picked = item.get('code')
            self.picked_label = display_name(item)
        else:
            code = self.custom.text().strip()
            if not code:
                self.status.setText('先点一行地图，或填一个地图代号')
                return
            self.picked = code
            self.picked_label = ''
        self.accept()

    def _save_pool(self):
        self.pool.save()
        self.render()
        if self.on_pool_changed:
            self.on_pool_changed()

    def add_map(self):
        dialog = MapEditDialog(parent=self)
        if dialog.exec() == QDialog.Accepted:
            try:
                self.pool.add(dialog.result)
                self._save_pool()
            except ValueError as exc:
                self.status.setText(str(exc))

    def edit_map(self):
        item = self.selected()
        if not item:
            self.status.setText('先点一行地图再编辑')
            return
        dialog = MapEditDialog(item, parent=self)
        if dialog.exec() == QDialog.Accepted:
            try:
                self.pool.edit(item['code'], dialog.result)
                self._save_pool()
            except ValueError as exc:
                self.status.setText(str(exc))

    def delete_map(self):
        item = self.selected()
        if not item:
            self.status.setText('先点一行地图再删除')
            return
        if QMessageBox.question(self, '删除地图',
                                '从本地池删除「%s」？' % display_name(item)) == QMessageBox.Yes:
            self.pool.delete(item['code'])
            self._save_pool()

    def merge_official(self):
        added = self.pool.merge_official()
        self._save_pool()
        if added:
            self.status.setText('已补齐官方图 %d 张；你改过的条目没有被覆盖' % added)
        else:
            self.status.setText('官方库共 %d 张，你的池子已经全都有了；'
                                '只有程序更新带来新图时这里才会有新增。'
                                % len(self.pool.official))

    def reset_pool(self):
        if QMessageBox.question(self, '恢复默认',
                                '放弃本地添加和修改，恢复官方地图池？') == QMessageBox.Yes:
            self.pool.reset()
            self._save_pool()

    def import_pool(self):
        path, _ = QFileDialog.getOpenFileName(self, '导入地图池', '', 'JSON (*.json)')
        if path:
            try:
                self.pool.import_json(path)
                self._save_pool()
            except Exception as exc:
                self.status.setText('导入失败：' + str(exc))

    def export_pool(self):
        path, _ = QFileDialog.getSaveFileName(self, '导出地图池', 'maps_pool.json',
                                              'JSON (*.json)')
        if path:
            self.pool.export_json(path)
            self.status.setText('已导出：' + path)


class MapsPage(QWidget):
    def __init__(self, api, runner, room, pool=None, on_pool_changed=None, parent=None):
        super().__init__(parent)
        self.api = api
        self.runner = runner
        self.room = str(room)
        self.on_pool_changed = on_pool_changed
        self.pool = pool
        self._agent_ok = True
        self.visible_rows = []
        self.current_code = ''
        root = QVBoxLayout(self)
        root.setContentsMargins(0, 0, 0, 0)
        root.setSpacing(12)

        # ① 当前地图（大字 + 代号 + 两个主按钮）
        hero, hero_layout = card()
        top = QHBoxLayout()
        top.setSpacing(12)
        info = QVBoxLayout()
        info.setSpacing(4)
        caption = QLabel('服务器当前地图（切图对下一次开局生效）')
        caption.setObjectName('Caption')
        info.addWidget(caption)
        self.current_map = QLabel('当前地图：读取中…')
        self.current_map.setObjectName('RoomSummary')
        info.addWidget(self.current_map)
        self.current_code_label = QLabel('')
        self.current_code_label.setObjectName('Mono')
        info.addWidget(self.current_code_label)
        top.addLayout(info, 1)
        pick = QPushButton('选择地图（立刻切换）')
        th.tone(pick, 'primary')
        pick.setMinimumHeight(38)
        pick.clicked.connect(self.open_picker)
        top.addWidget(pick, 0, Qt.AlignVCenter)
        self.refresh = QPushButton('读取服务器地图池')
        self.refresh.setMinimumHeight(38)
        self.refresh.setToolTip('读服务器上这个房间当前用的地图和轮换表')
        self.refresh.clicked.connect(self.load_room)
        top.addWidget(self.refresh, 0, Qt.AlignVCenter)
        hero_layout.addLayout(top)
        root.addWidget(hero)

        # ② 轮换表（显示中文名 + 代号；保存后要重启房间）
        rot_card, rot_layout = card('服务器实际轮换表', '保存后需重启该房间才生效')
        self.rotation_buttons = {}
        for text, handler in (('添加选中地图', self.add_rotation), ('删除', self.remove_rotation),
                              ('上移', lambda: self.move_rotation(-1)),
                              ('下移', lambda: self.move_rotation(1)),
                              ('保存轮换表', self.save_rotation)):
            button = QPushButton(text)
            button.clicked.connect(handler)
            self.rotation_buttons[text] = button
            rot_card.head.addWidget(button)
        self.save_button = self.rotation_buttons['保存轮换表']
        th.tone(self.save_button, 'primary')
        th.tone(self.rotation_buttons['删除'], 'danger')
        self.rotation = QListWidget()
        self.rotation.setMinimumHeight(120)
        self.rotation.setMaximumHeight(170)
        rot_layout.addWidget(self.rotation)
        root.addWidget(rot_card)

        # ③ 地图库（搜索 + 表格，双击立刻切换）
        lib_card, lib_layout = card('地图库', '双击任意一行 = 立刻切图')
        filters = QHBoxLayout()
        filters.setSpacing(8)
        self.search = QLineEdit()
        self.search.setPlaceholderText('搜索官方中文 / 英文 / 代号…')
        self.search.textChanged.connect(self.render_pool)
        filters.addWidget(self.search, 1)
        self.mode = QComboBox()
        self.mode.addItems(['全部模式', 'CONQ', 'DEST', 'OTHER'])
        self.mode.currentTextChanged.connect(self.render_pool)
        filters.addWidget(self.mode)
        self.size = QComboBox()
        self.size.addItems(['全部人数', '2人', '4人', '6人', '8人', '20人', '自定义'])
        self.size.currentTextChanged.connect(self.render_pool)
        filters.addWidget(self.size)
        lib_layout.addLayout(filters)
        self.table = QTableWidget(0, 5)
        self.table.setHorizontalHeaderLabels(['名称', '英文名', '人数', '模式', '地图 ID'])
        self.table.setSelectionBehavior(QAbstractItemView.SelectRows)
        self.table.setEditTriggers(QAbstractItemView.NoEditTriggers)
        style_map_table(self.table)
        self.table.doubleClicked.connect(lambda _: self.switch_selected())
        lib_layout.addWidget(self.table, 1)
        root.addWidget(lib_card, 1)

        self.status = QLabel('双击表格任意一行 = 立刻切图（不用重启）；'
                             '「添加选中地图 + 保存轮换表」改的是重启后才生效的轮换表；'
                             '地图池的增删改在「选择地图」弹窗里。')
        self.status.setObjectName('Caption')
        self.status.setWordWrap(True)
        root.addWidget(self.status)
        if self.pool is None:
            self.refresh_pool()
        else:
            self.pool.load()
            self.render_pool()

    def refresh_pool(self):
        self.runner.submit('maps:pool:' + self.room, lambda: self.api.call('maps_pool'),
                           self._pool_done, lambda error: self.status.setText(str(error)))

    def _pool_done(self, result):
        path = Path(backend.BASE_DIR) / 'data' / 'maps_pool.json'
        self.pool = MapPool(path, result.get('maps', [])).load()
        self.render_pool()

    def render_pool(self):
        if self.pool is None:
            return
        self.visible_rows = filter_maps(
            self.pool.maps, self.search.text(), self.mode.currentText(), self.size.currentText())
        fill_map_table(self.table, self.visible_rows, self.current_code)

    def _map_by_code(self, code):
        pool = self.pool.maps if self.pool else []
        return next((row for row in pool if row.get('code') == code), None)

    def _rotation_item(self, code):
        """轮换表一行：中文名 · 代号；真正保存的是 UserRole 里的代号。"""
        found = self._map_by_code(code)
        text = '%s    %s' % (display_name(found), code) if found else code
        item = QListWidgetItem(text)
        item.setData(Qt.UserRole, code)
        item.setToolTip(code)
        return item

    def rotation_codes(self):
        out = []
        for index in range(self.rotation.count()):
            item = self.rotation.item(index)
            out.append(item.data(Qt.UserRole) or item.text())
        return out

    def selected_map(self):
        row = self.table.currentRow()
        return self.visible_rows[row] if 0 <= row < len(self.visible_rows) else None

    def open_picker(self):
        if self.pool is None:
            self.status.setText('地图库还在读取，请稍等一下')
            return
        current = self.current_map.text().replace('当前地图：', '', 1)
        dialog = MapPickerDialog(self.pool, current=current,
                                 on_pool_changed=self._pool_changed, parent=self)
        if dialog.exec() == QDialog.Accepted and dialog.picked:
            self.switch_now(dialog.picked, dialog.picked_label)
        else:
            self.render_pool()

    def _pool_changed(self):
        self.render_pool()
        if self.on_pool_changed:
            self.on_pool_changed()

    def switch_selected(self):
        item = self.selected_map()
        if not item:
            self.status.setText('先点一行地图再双击，或点「选择地图（立刻切换）」')
            return
        self.switch_now(item.get('code'), display_name(item))

    def switch_now(self, code, label=''):
        if not code:
            self.status.setText('先点一行地图再双击，或点「选择地图（立刻切换）」')
            return
        self.status.setText('正在切换 → %s' % (label or code))
        self.runner.submit('map:switch:' + self.room,
                           lambda: self.api.call('change_map', self.room, code),
                           lambda result: self._switch_done(result, code, label),
                           self._switch_failed)

    def _switch_done(self, result, code='', label=''):
        if not result.get('ok'):
            self.status.setText(result.get('error') or '换图失败')
            return
        reply = (result.get('reply') or '').strip()
        self.status.setText('已切换到 %s（%s）%s；下一次开局用这张图'
                            % (label or code, code, ' · 服务器回复：' + reply if reply else ''))
        self.load_room(quiet=True)

    def _switch_failed(self, error):
        self.status.setText(str(error))

    NO_AGENT_TEXT = ('纯 RCON 模式读不到也保存不了轮换表 —— 它存在服务器的 maps.ini 里，需要有采集器。'
                     '换图不受影响：点「选择地图（立刻切换）」。')

    def set_agent_available(self, available):
        self._agent_ok = bool(available)
        for button in (self.refresh, self.save_button):
            button.setDisabled(not available)
        if not available:
            self.status.setText(self.NO_AGENT_TEXT)

    def load_room(self, quiet=False):
        """读服务器上这个房间当前的地图和轮换表（按钮全程有反馈）。

        quiet=True 用于「切换/保存之后顺手刷新」——别把刚给出的结果文案顶掉。
        """
        if not self._agent_ok:
            self.status.setText(self.NO_AGENT_TEXT)
            return
        self._quiet_detail = quiet
        self.refresh.setDisabled(True)
        self.refresh.setText('正在读取…')
        if not quiet:
            self.status.setText('正在读取服务器地图池…')
        self.runner.submit('maps:detail:' + self.room,
                           lambda: self.api.call('room_detail', self.room),
                           self._detail_done, self._detail_failed)

    def _detail_failed(self, error):
        self.refresh.setDisabled(not self._agent_ok)
        self.refresh.setText('读取服务器地图池')
        self.status.setText('读取失败：%s' % error)

    def _detail_done(self, result):
        self.refresh.setDisabled(not self._agent_ok)
        self.refresh.setText('读取服务器地图池')
        if not result.get('ok'):
            self.status.setText(result.get('error') or '读取失败')
            return
        code = result.get('map')
        item = self._map_by_code(code)
        label = display_name(item) if item else (code or '未知')
        self.current_map.setText('当前地图：%s' % label)
        if item:
            self.current_code_label.setText('%s  ·  %s  ·  %s' % (
                code, map_size(item), mode_label(item.get('mode'))))
        else:
            self.current_code_label.setText(code or '')
        if code != self.current_code:
            self.current_code = code or ''
            self.render_pool()
        self.rotation.clear()
        for map_code in result.get('rotation') or []:
            self.rotation.addItem(self._rotation_item(map_code))
        if not getattr(self, '_quiet_detail', False):
            stamp = time.strftime('%H:%M:%S')
            self.status.setText('已读取（%s）：当前地图 %s · 轮换表 %d 条'
                                % (stamp, label, self.rotation.count()))

    def add_rotation(self):
        item = self.selected_map()
        code = item.get('code') if item else ''
        if code and code not in self.rotation_codes():
            self.rotation.addItem(self._rotation_item(code))

    def remove_rotation(self):
        row = self.rotation.currentRow()
        if row >= 0:
            self.rotation.takeItem(row)

    def move_rotation(self, delta):
        row = self.rotation.currentRow()
        target = row + delta
        if row < 0 or not 0 <= target < self.rotation.count():
            return
        item = self.rotation.takeItem(row)
        self.rotation.insertItem(target, item)
        self.rotation.setCurrentRow(target)

    def save_rotation(self):
        if not self._agent_ok:
            self.status.setText(self.NO_AGENT_TEXT)
            return
        codes = self.rotation_codes()
        self.save_button.setDisabled(True)
        self.save_button.setText('正在保存…')
        self.status.setText('正在保存轮换表（%d 条）…' % len(codes))
        self.runner.submit('maps:save:' + self.room,
                           lambda: self.api.call('maps_set', self.room, codes),
                           self._rotation_done, self._rotation_failed)

    def _rotation_failed(self, error):
        self.save_button.setDisabled(not self._agent_ok)
        self.save_button.setText('保存轮换表')
        self.status.setText('保存失败：%s' % error)

    def _rotation_done(self, result):
        self.save_button.setDisabled(not self._agent_ok)
        self.save_button.setText('保存轮换表')
        if not result.get('ok'):
            self.status.setText(result.get('error') or '保存失败')
            return
        reply = (result.get('reply') or '').strip()
        self.status.setText('轮换表已保存（%d 条）：重启该房后生效%s'
                            % (self.rotation.count(),
                               ' · 服务器回复：' + reply if reply else ''))
        self.load_room(quiet=True)
