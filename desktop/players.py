import json
import time

from PySide6.QtCore import Qt
from PySide6.QtGui import QBrush, QColor
from PySide6.QtWidgets import (
    QAbstractItemView, QApplication, QDialog, QGridLayout, QHBoxLayout, QHeaderView,
    QInputDialog, QLabel, QLineEdit, QMenu, QPlainTextEdit, QPushButton, QStackedWidget,
    QTableWidget, QTableWidgetItem, QToolButton, QVBoxLayout, QWidget)

from backend import runlog
from .dialogs import BAN_PRESETS, BanDialog
from .widgets import confirm, later


class TeamSlotList(list):
    def count(self):
        return len(self)


def sort_id(value):
    return (0, int(value)) if str(value).isdigit() else (1, str(value))


def player_values(player):
    coal = {'0': '北约', '1': '华约'}.get(str(player.get('coal')), '未知')
    deck = player.get('divzh') or '未知师'
    if player.get('n') is not None:
        deck += ' · %s 卡' % player.get('n')
    return ['', player.get('name') or str(player.get('id')),
            str(player.get('level') if player.get('level') is not None else '—'),
            str(player.get('elo') if player.get('elo') is not None else '—'),
            str(player.get('id')),
            str(player.get('steam_id') or player.get('steamid') or '—'),
            coal, deck,
            str(player.get('hits') if player.get('hits') is not None else '—')]


class PlayersPage(QWidget):
    COLUMNS = ['勾选', '游戏名称', '等级', 'Elo', 'ID', 'SteamID',
               '师属阵营', '师 / 卡组', '禁卡']
    COL_CHECK, COL_NAME, COL_LEVEL, COL_ELO, COL_ID, COL_STEAM, COL_COAL, \
        COL_DECK, COL_HITS = range(9)
    CHECK_MARK, CHECK_EMPTY = '☑', '☐'

    def __init__(self, api, runner, room, on_view_deck=None, on_snapshot=None, parent=None):
        super().__init__(parent)
        self.api = api
        self.runner = runner
        self.room = str(room)
        self.on_view_deck = on_view_deck
        self.on_snapshot = on_snapshot
        self.players = {}
        self.checked = set()
        self.player_items = {}
        self.row_by_id = {}
        self.signatures = {}
        self.team_slots = TeamSlotList()
        self.view = 'table'
        self.pending = 0
        self.action_results = []
        self.pending_kind = ''
        # 2026-11-24 止血：动作结果"钉住"一段时间。以前每秒刷新都会把
        # 「成功 1 · 失败 0」立刻改回「N 名在线玩家」，封禁/踢人看起来像没反应。
        self._status_hold_until = 0.0
        self._alive = True
        self.destroyed.connect(self._mark_dead)
        root = QVBoxLayout(self)
        root.setContentsMargins(0, 0, 0, 0)
        root.setSpacing(8)
        toolbar = QHBoxLayout()
        self.search = QLineEdit()
        self.search.setPlaceholderText('搜索 ID / 名称 / SteamID…')
        self.search.textChanged.connect(self.render)
        toolbar.addWidget(self.search, 1)
        self.refresh_button = QPushButton('刷新玩家')
        self.refresh_button.clicked.connect(self.refresh)
        toolbar.addWidget(self.refresh_button)
        select = QPushButton('全选')
        select.clicked.connect(self.select_all)
        toolbar.addWidget(select)
        bans = QPushButton('封禁名单')
        bans.clicked.connect(self.open_ban_list)
        toolbar.addWidget(bans)
        manual = QPushButton('手动粘贴')
        manual.clicked.connect(self.open_manual_deck)
        toolbar.addWidget(manual)
        self.view_button = QPushButton('阵营对照')
        self.view_button.clicked.connect(lambda: self.set_view(
            'teams' if self.view == 'table' else 'table'))
        toolbar.addWidget(self.view_button)
        root.addLayout(toolbar)
        actions = QHBoxLayout()
        self.action_buttons = []
        for text, kind in (('改名', 'rename'), ('改卡组', 'deck'), ('踢出', 'kick'),
                           ('封禁', 'ban'), ('换边', 'side'), ('推送合规卡组', 'push_clean')):
            button = QPushButton(text)
            button.clicked.connect(lambda _=False, k=kind: self.action_dialog(k))
            actions.addWidget(button)
            self.action_buttons.append(button)
        root.addLayout(actions)
        self.stack = QStackedWidget()
        self.table = QTableWidget(0, len(self.COLUMNS))
        self.table.setHorizontalHeaderLabels(self.COLUMNS)
        self.table.verticalHeader().setVisible(False)
        self.table.setSelectionBehavior(QAbstractItemView.SelectRows)
        self.table.setEditTriggers(QAbstractItemView.NoEditTriggers)
        self.table.setContextMenuPolicy(Qt.CustomContextMenu)
        self.table.customContextMenuRequested.connect(self.context_menu)
        self.table.setSortingEnabled(True)
        self.table.cellClicked.connect(self._cell_clicked)
        self.table.doubleClicked.connect(self._open_deck_at)
        header = self.table.horizontalHeader()
        header.setSectionResizeMode(self.COL_NAME, QHeaderView.Stretch)
        header.setSectionResizeMode(self.COL_DECK, QHeaderView.Stretch)
        self.stack.addWidget(self.table)
        self.teams = QWidget()
        team_layout = QHBoxLayout(self.teams)
        self.team_columns = []
        for title in ('北约', '华约'):
            column = QVBoxLayout()
            label = QLabel(title)
            label.setObjectName('RowTitle')
            column.addWidget(label)
            self.team_columns.append(column)
            team_layout.addLayout(column)
        for index in range(20):
            slot = QPushButton('空槽 · 可进')
            slot.setMinimumHeight(38)
            slot.setContextMenuPolicy(Qt.CustomContextMenu)
            slot.customContextMenuRequested.connect(
                lambda position, s=slot: self.team_context_menu(s, position))
            slot.clicked.connect(lambda _=False, s=slot: self._slot_clicked(s))
            self.team_columns[0 if index < 10 else 1].addWidget(slot)
            self.team_slots.append(slot)
        self.stack.addWidget(self.teams)
        root.addWidget(self.stack, 1)
        self.offline_toggle = QToolButton()
        self.offline_toggle.setText('按 ID 操作（离线也可用）')
        self.offline_toggle.setArrowType(Qt.DownArrow)
        self.offline_toggle.setCheckable(True)
        self.offline_toggle.setChecked(False)
        self.offline_area = QWidget()
        self.offline_area.setVisible(False)
        self.offline_toggle.toggled.connect(self.offline_area.setVisible)
        root.addWidget(self.offline_toggle)
        offline = QGridLayout(self.offline_area)
        self.offline_id = QLineEdit()
        self.offline_id.setPlaceholderText('输入数字玩家 ID，不要求玩家在线')
        offline.addWidget(self.offline_id, 0, 0, 1, 6)
        for index, (text, kind) in enumerate((('踢出', 'kick'), ('封禁', 'ban'),
                                              ('解封', 'unban'), ('改名', 'rename'),
                                              ('改卡组', 'deck'), ('跳边', 'side'))):
            button = QPushButton(text)
            button.clicked.connect(lambda _=False, k=kind: self.offline_dialog(k))
            offline.addWidget(button, 1, index)
        root.addWidget(self.offline_area)
        self.status = QLabel('等待刷新')
        self.status.setObjectName('Caption')
        root.addWidget(self.status)

    def refresh(self, quiet=False):
        if not quiet:
            self.refresh_button.setDisabled(True)
            self.status.setText('正在刷新玩家…')
        accepted = self.runner.submit('snapshot:' + self.room,
                                      lambda: self.api.call('snapshot'),
                                      lambda result: self._refresh_done(result, quiet),
                                      lambda error: self._refresh_failed(error, quiet))
        if not accepted and not quiet:
            self.refresh_button.setDisabled(False)
            self.status.setText('上一次刷新尚未结束')

    def _mark_dead(self, *_):
        self._alive = False

    def _alive_ui(self):
        if not self._alive:
            return False
        try:
            self.table.rowCount()
        except RuntimeError:
            return False
        return True

    def _refresh_done(self, result, quiet=False):
        if not self._alive_ui():
            return
        self.apply_snapshot(result)
        if not quiet:
            self.refresh_button.setDisabled(False)

    def _refresh_failed(self, error, quiet=False):
        if not self._alive_ui():
            return
        if not quiet:
            self.refresh_button.setDisabled(False)
        self.status.setText('刷新失败：' + str(error))

    def apply_snapshot(self, data):
        if not self._alive_ui():
            return
        self.players = {str(player.get('id')): dict(player)
                        for player in data.get('players', [])
                        if player.get('id') is not None
                        and str(player.get('room')) == self.room}
        self.checked.intersection_update(self.players)
        meta = next((row for row in data.get('rooms') or []
                     if str(row.get('room')) == self.room), None)
        running = True if meta is None else bool(meta.get('running', True))
        self.render()
        if not running:
            self._auto_status('容器未运行：这个房间的 docker 容器没起来，玩家列表必然是空的'
                              '（回仪表盘点「启动」，或看「自检诊断」）')
        elif not self.players:
            self._auto_status('房间在跑，当前没有在线玩家')
        else:
            self._auto_status('%d 名在线玩家' % len(self.players))
        if self.on_snapshot:
            self.on_snapshot(data)

    def _auto_status(self, text):
        """刷新产生的状态文字；动作结果钉住期间不覆盖。"""
        if time.monotonic() < self._status_hold_until:
            return
        self.status.setText(text)

    def _hold_status(self, text, seconds=12.0):
        self._status_hold_until = time.monotonic() + seconds
        self.status.setText(text)

    def _filtered(self):
        query = self.search.text().strip().lower()
        rows = [p for pid, p in self.players.items()
                if not query or query in pid.lower()
                or query in str(p.get('name') or '').lower()
                or query in str(p.get('steam_id') or p.get('steamid') or '').lower()]
        return sorted(rows, key=lambda p: sort_id(p.get('id')))

    def _new_row(self, player):
        row = self.table.rowCount()
        self.table.insertRow(row)
        pid = str(player.get('id'))
        items = []
        for column, text in enumerate(player_values(player)):
            item = QTableWidgetItem(text)
            if column == self.COL_ID:
                item.setData(Qt.UserRole, pid)
            self.table.setItem(row, column, item)
            items.append(item)
        items[self.COL_CHECK].setTextAlignment(Qt.AlignCenter)
        self._paint_check(pid)
        self.player_items[pid] = items
        self.signatures[pid] = None
        return items

    def _remove_row(self, pid):
        row = self.row_by_id.get(pid)
        if row is not None:
            self.table.removeRow(row)
        self.player_items.pop(pid, None)
        self.signatures.pop(pid, None)

    def render(self):
        if not self._alive_ui():
            return
        selected = self.current_pid()
        scroll = self.table.verticalScrollBar().value()
        sorting = self.table.isSortingEnabled()
        sort_column = self.table.horizontalHeader().sortIndicatorSection()
        sort_order = self.table.horizontalHeader().sortIndicatorOrder()
        self.table.setSortingEnabled(False)
        # 用户点表头排序后，行的位置变了，但 row_by_id 还是上一次刷新留下的旧顺序。
        # 不先重新对一遍，下面按行号删人就会删错行，被误删那一行的表格项随即失效，
        # 之后一碰就报「Internal C++ object already deleted」。
        self._reindex()
        rows = self._filtered()
        wanted = {str(player.get('id')) for player in rows}
        for pid in list(self.player_items):
            if pid not in wanted:
                self._remove_row(pid)
        self._reindex()
        changed = []
        for player in rows:
            pid = str(player.get('id'))
            items = self.player_items.get(pid) or self._new_row(player)
            values = player_values(player)
            signature = tuple(values)
            if self.signatures.get(pid) != signature:
                changed.append(pid)
                for column, text in enumerate(values):
                    if items[column].text() != text:
                        items[column].setText(text)
                self.signatures[pid] = signature
            self._paint_check(pid)
        self._reindex()
        self.table.setSortingEnabled(sorting)
        if sorting:
            self.table.sortItems(sort_column, sort_order)
        self._reindex()
        if selected in self.row_by_id:
            self.table.selectRow(self.row_by_id[selected])
        self.table.verticalScrollBar().setValue(scroll)
        for pid in changed:
            for item in self.player_items.get(pid, []):
                item.setBackground(QColor(201, 168, 106, 45))
            later(self, 1200, lambda p=pid: self._clear_flash(p))
        self._render_teams()

    def _clear_flash(self, pid):
        for item in self.player_items.get(pid, []):
            item.setBackground(QBrush(Qt.transparent))

    def _reindex(self):
        self.row_by_id = {}
        for row in range(self.table.rowCount()):
            item = self.table.item(row, self.COL_ID)
            if item:
                self.row_by_id[str(item.text())] = row

    def _render_teams(self):
        for slot in self.team_slots:
            slot.setText('空槽 · 可进')
            slot.setEnabled(False)
            slot.setProperty('pid', None)
        used = [0, 0]
        unknown = 0
        for pid, player in sorted(self.players.items(), key=lambda pair: sort_id(pair[0])):
            coal = 0 if str(player.get('coal')) == '0' else 1 if str(player.get('coal')) == '1' else None
            if coal is None:
                unknown += 1
                continue
            index = used[coal]
            if index >= 10:
                continue
            slot = self.team_slots[coal * 10 + index]
            slot.setText('%s · %s\n%s · 禁卡 %s' % (
                pid, player.get('name') or pid, player.get('divzh') or '未知师',
                player.get('hits') if player.get('hits') is not None else '—'))
            slot.setEnabled(True)
            slot.setProperty('pid', pid)
            used[coal] += 1
        if unknown:
            self._auto_status('%d 名在线玩家 · %d 名师属阵营未知' % (len(self.players), unknown))

    def set_view(self, view):
        self.view = view if view in ('table', 'teams') else 'table'
        self.stack.setCurrentIndex(1 if self.view == 'teams' else 0)
        self.view_button.setText('完整表格' if self.view == 'teams' else '阵营对照')
        self._render_teams()

    def check(self, pid, checked=True):
        pid = str(pid)
        if checked:
            self.checked.add(pid)
        else:
            self.checked.discard(pid)
        self._paint_check(pid)

    def _paint_check(self, pid):
        items = self.player_items.get(str(pid))
        if not items:
            return
        item = items[self.COL_CHECK]
        checked = str(pid) in self.checked
        item.setText(self.CHECK_MARK if checked else self.CHECK_EMPTY)
        item.setToolTip('已勾选，点击取消' if checked else '点击勾选')

    def _cell_clicked(self, row, column):
        if column != self.COL_CHECK:
            return
        item = self.table.item(row, self.COL_ID)
        if item:
            pid = str(item.text())
            self.check(pid, pid not in self.checked)

    def _open_deck_at(self, index):
        if index.column() == self.COL_CHECK:
            return
        item = self.table.item(index.row(), self.COL_ID)
        if item:
            self.view_deck(str(item.text()))

    def selected_ids(self):
        return sorted(self.checked, key=sort_id)

    def select_all(self):
        for player in self._filtered():
            self.checked.add(str(player.get('id')))
        self.render()

    def current_pid(self):
        try:
            row = self.table.currentRow()
        except RuntimeError:
            return None
        if row < 0:
            return None
        item = self.table.item(row, self.COL_ID)
        return str(item.text()) if item else None

    def action_dialog(self, kind):
        ids = self.selected_ids()
        if not ids:
            self.status.setText('请先勾选玩家')
            return
        if kind == 'rename':
            name, ok = QInputDialog.getText(self, '批量改名', '新名字（将逐个应用）：')
            if ok and name.strip():
                self.perform_action('rename', {'name': name.strip()}, ids)
        elif kind == 'deck':
            code, ok = QInputDialog.getMultiLineText(self, '批量改卡组', '卡组码：')
            if ok and code.strip():
                self.perform_action('deck', {'code': code.strip()}, ids)
        elif kind == 'ban':
            dialog = BanDialog(parent=self)
            if dialog.exec() == QDialog.Accepted:
                self.perform_action('ban', dialog.params(), ids)
        elif kind == 'side':
            side, ok = QInputDialog.getItem(self, '跳边', '目标阵营', ['北约', '华约'], 0, False)
            if ok:
                self.perform_action('side', {'coal': '0' if side == '北约' else '1'}, ids)
        else:
            text = '踢出' if kind == 'kick' else '推送合规卡组'
            if confirm(self, '确认操作', '确定对 %d 名玩家执行%s？'
                       % (len(ids), text)):
                self.perform_action(kind, {}, ids)

    def offline_dialog(self, kind):
        pid = self.offline_id.text().strip()
        if kind == 'ban' or kind == 'unban':
            dialog = BanDialog(mode=kind, parent=self)
            if dialog.exec() == QDialog.Accepted:
                self.perform_offline(kind, dialog.params())
        elif kind == 'rename':
            name, ok = QInputDialog.getText(self, '按 ID 改名', '新名字：')
            if ok and name.strip():
                self.perform_offline(kind, {'name': name.strip()})
        elif kind == 'deck':
            code, ok = QInputDialog.getMultiLineText(self, '按 ID 改卡组', '卡组码：')
            if ok and code.strip():
                self.perform_offline(kind, {'code': code.strip()})
        elif kind == 'side':
            side, ok = QInputDialog.getItem(self, '按 ID 跳边', '目标阵营', ['北约', '华约'], 0, False)
            if ok:
                self.perform_offline(kind, {'coal': '0' if side == '北约' else '1'})
        else:
            self.perform_offline(kind, {})

    def perform_offline(self, kind, params):
        pid = self.offline_id.text().strip()
        if not pid.isdigit():
            self.status.setText('请输入数字玩家 ID')
            return
        self.perform_action(kind, params, [pid])

    def perform_action(self, kind, params, ids):
        if not ids:
            return
        self.pending = len(ids)
        self.pending_kind = kind
        self.action_results = []
        for button in self.action_buttons:
            button.setDisabled(True)
        self._hold_status('正在执行 0 / %d' % self.pending, 20.0)
        for pid in ids:
            payload = dict(params)
            payload['room'] = self.room
            if kind in ('ban', 'unban'):
                payload['ids'] = [str(pid)]
            else:
                payload['pid'] = str(pid)
            key = 'action:%s:%s:%s' % (kind, self.room, pid)
            self.runner.submit(key, lambda k=kind, p=payload: self.api.call('action', k, p),
                               lambda result, p=pid: self._action_done(p, result),
                               lambda error, p=pid: self._action_done(p, {'ok': False, 'error': error}))

    def _action_done(self, pid, result):
        self.action_results.append((pid, result))
        done = len(self.action_results)
        self._hold_status('正在执行 %d / %d' % (done, self.pending), 20.0)
        if done < self.pending:
            return
        success = sum(1 for _, result in self.action_results if result.get('ok'))
        failures = ['%s：%s' % (pid, result.get('error') or result.get('reason') or '未确认')
                    for pid, result in self.action_results if not result.get('ok')]
        names = {'kick': '踢出', 'ban': '封禁', 'unban': '解封', 'rename': '改名',
                 'deck': '改卡组', 'side': '跳边', 'push_clean': '推送合规卡组'}
        label = names.get(self.pending_kind, '')
        # 界面留痕：主人报「点了没反应」时，运行日志里能查到操作到底成没成、为什么没成
        runlog("[操作] %s 成功 %d / %d%s" % (
            label or self.pending_kind, success, self.pending,
            ("；" + "；".join(failures)) if failures else ""))
        self._hold_status('%s成功 %d · 失败 %d%s' % (
            (label + '：') if label else '', success, self.pending - success,
            ('；' + '；'.join(failures)) if failures else ''))
        for button in self.action_buttons:
            button.setDisabled(False)
        self.pending = 0

    def open_ban_list(self):
        from .dialogs import BanListDialog
        dialog = BanListDialog(self.api, self.runner, self.room, parent=self)
        dialog.show()
        dialog.refresh()

    def open_manual_deck(self):
        from .deck import ManualDeckPanel
        dialog = QDialog(self)
        dialog.setWindowTitle('手动粘贴与直接替换')
        dialog.resize(620, 360)
        layout = QVBoxLayout(dialog)
        layout.addWidget(ManualDeckPanel(self.api, self.runner, self.room,
                                         ids_provider=self.selected_ids, parent=dialog))
        dialog.show()

    def _build_player_menu(self, pid):
        """表格视图和双列视图共用同一份右键菜单（以前双列只有 4 项）。"""
        player = self.players.get(str(pid), {})
        menu = QMenu(self)
        handlers = {}

        def add(text, handler):
            handlers[menu.addAction(text)] = handler

        add('踢出', lambda: self._menu_action('kick', pid))
        # 封禁直接选时长（本房间 / 全站两个子菜单），选完弹一次确认
        # 子菜单显式挂在主菜单下，并在页面上留引用：PySide6 里 addMenu(标题) 返回的
        # 子菜单会随 Python 变量一起被回收（测试实测 "QMenu already deleted"）。
        self._ban_submenus = {}
        for title, scope in (('封禁', 'room'), ('全站封禁', 'all')):
            sub = QMenu(title, menu)
            menu.addMenu(sub)
            self._ban_submenus[title] = sub
            for label, hours in BAN_PRESETS:
                handlers[sub.addAction(label)] = (
                    lambda s=scope, h=hours, l=label: self._quick_ban(pid, s, h, l))
            sub.addSeparator()
            handlers[sub.addAction('自定义时长…')] = (
                lambda s=scope: self._menu_action('ban', pid, s))
        for text, kind in (('解封', 'unban'), ('改名', 'rename'), ('改卡组', 'deck'),
                           ('推送合规卡组', 'push_clean')):
            add(text, lambda k=kind: self._menu_action(k, pid))
        add('跳边北约', lambda: self.perform_action('side', {'coal': '0'}, [pid]))
        add('跳边华约', lambda: self.perform_action('side', {'coal': '1'}, [pid]))
        menu.addSeparator()
        add('查看卡组', lambda: self.view_deck(pid))
        add('复制玩家名称', lambda: self._copy(str(player.get('name') or pid)))
        add('复制玩家 ID', lambda: self._copy(str(pid)))
        add('复制 SteamID',
            lambda: self._copy(str(player.get('steam_id') or player.get('steamid') or '')))
        add('复制卡组码', lambda: self._copy(str(player.get('code') or '')))
        return menu, handlers

    @staticmethod
    def _copy(text):
        QApplication.clipboard().setText(text)

    def _quick_ban(self, pid, scope, hours, label):
        player = self.players.get(str(pid), {})
        who = '%s（ID %s）' % (player.get('name') or pid, pid)
        where = '本房间' if scope == 'room' else '该站点全部房间'
        if label == '永久':
            label = '永久（实际到 2038 年 1 月）'
        if confirm(self, '确认封禁', '在%s封禁 %s\n时长：%s' % (where, who, label)):
            self.perform_action('ban', {'rooms_scope': scope, 'hours': hours}, [pid])

    def _menu_action(self, kind, pid, scope='room'):
        if kind in ('ban', 'unban'):
            dialog = BanDialog(mode=kind, parent=self, scope=scope)
            if dialog.exec() == QDialog.Accepted:
                self.perform_action(kind, dialog.params(), [pid])
        elif kind == 'rename':
            name, ok = QInputDialog.getText(self, '改名', '新名字：')
            if ok and name.strip():
                self.perform_action(kind, {'name': name.strip()}, [pid])
        elif kind == 'deck':
            code, ok = QInputDialog.getMultiLineText(self, '改卡组', '卡组码：')
            if ok and code.strip():
                self.perform_action(kind, {'code': code.strip()}, [pid])
        elif kind == 'push_clean':
            if confirm(self, '推送合规卡组确认',
                       '确定在房间 %s 向玩家 %s 推送合规卡组？' % (self.room, pid)):
                self.perform_action(kind, {}, [pid])
        else:
            self.perform_action(kind, {}, [pid])

    def _exec_menu(self, menu, global_position, handlers):
        chosen = menu.exec(global_position)
        if chosen in handlers:
            handlers[chosen]()

    def context_menu(self, position):
        # 2026-11-24 止血：取鼠标下面那一行，而不是"当前行"。表格每秒重排/删行，
        # currentRow 可能已经漂到别的玩家身上，右键封禁就封错人或封了个已离线的。
        pid = None
        try:
            item = self.table.itemAt(position)
        except RuntimeError:
            item = None
        if item is not None:
            id_item = self.table.item(item.row(), self.COL_ID)
            if id_item is not None:
                pid = str(id_item.text())
                self.table.selectRow(item.row())
        if not pid:
            pid = self.current_pid()
        if not pid:
            return
        menu, handlers = self._build_player_menu(pid)
        self._exec_menu(menu, self.table.viewport().mapToGlobal(position), handlers)

    def view_deck(self, pid):
        if self.on_view_deck:
            self.on_view_deck(pid)
            return
        self.runner.submit('deck:' + str(pid), lambda: self.api.call('get_deck', pid),
                           self._show_deck_fallback,
                           lambda error: self.status.setText(str(error)))

    def _slot_clicked(self, slot):
        pid = slot.property('pid')
        if pid:
            self.view_deck(pid)

    def team_context_menu(self, slot, position):
        """双列审查视图的右键：和表格视图同一份菜单，不再只有 4 项。"""
        pid = slot.property('pid')
        if not pid:
            return
        menu, handlers = self._build_player_menu(pid)
        self._exec_menu(menu, slot.mapToGlobal(position), handlers)

    def _show_deck_fallback(self, detail):
        dialog = QDialog(self)
        dialog.setWindowTitle('卡组详情')
        dialog.resize(760, 600)
        layout = QVBoxLayout(dialog)
        text = QPlainTextEdit()
        text.setReadOnly(True)
        text.setPlainText(json.dumps(detail, ensure_ascii=False, indent=2))
        layout.addWidget(text)
        dialog.show()
