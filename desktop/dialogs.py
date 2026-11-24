from datetime import datetime

from PySide6.QtWidgets import (
    QAbstractItemView, QCheckBox, QDialog, QFormLayout, QHBoxLayout,
    QHeaderView, QLabel, QLineEdit, QListWidget, QMessageBox, QPushButton,
    QTableWidget, QTableWidgetItem, QVBoxLayout)

from . import theme as th
from .widgets import WheelSafeComboBox as QComboBox
from .widgets import WheelSafeSpinBox as QSpinBox


class SiteDialog(QDialog):
    def __init__(self, api, runner, groups, site=None, on_saved=None, parent=None):
        super().__init__(parent)
        self.api = api
        self.runner = runner
        self.site = site or {}
        self.on_saved = on_saved
        self.setWindowTitle('编辑服务器' if site else '添加服务器')
        self.setMinimumWidth(500)
        root = QVBoxLayout(self)
        title = QLabel(self.windowTitle())
        title.setObjectName('PageTitle')
        root.addWidget(title)
        if not site:
            guide = QLabel(
                '第一次用只填「主机」和「RCON 密码」就够了 —— 采集器地址、token、指纹留空就是纯 RCON 模式。\n'
                'RCON 密码是开服时传给容器的 -rcon_password（在服务器上看：'
                "docker inspect 房间名 --format '{{json .Config.Cmd}}'）。\n"
                '填好先点左下「测试连接」，通了再保存。')
            guide.setObjectName('Caption')
            guide.setWordWrap(True)
            root.addWidget(guide)
        form = QFormLayout()
        self.group = QComboBox()
        for group in groups:
            self.group.addItem(group.get('name') or group.get('id'), group.get('id'))
        self.group.setCurrentText(self.site.get('group_name') or self.group.currentText())
        form.addRow('分组', self.group)
        self.site_id = QLineEdit(str(self.site.get('id') or ''))
        self.site_id.setPlaceholderText('例如 vps1，只能字母数字_-')
        form.addRow('服务器 ID', self.site_id)
        self.name = QLineEdit(self.site.get('name') or '')
        self.name.setPlaceholderText('随便起个名字，例如 VPS1')
        form.addRow('显示名称', self.name)
        self.host = QLineEdit(self.site.get('host') or self.site.get('rcon_host') or '')
        self.host.setPlaceholderText('公网 IP 或域名，例如 203.0.113.10')
        form.addRow('主机', self.host)
        self.port = QSpinBox()
        self.port.setRange(1, 65535)
        self.port.setValue(int(self.site.get('port') or 20000))
        form.addRow('RCON 端口', self.port)
        self.rcon_password = QLineEdit()
        self.rcon_password.setEchoMode(QLineEdit.Password)
        self.rcon_password.setPlaceholderText('编辑时留空表示保持原密码')
        form.addRow('RCON 密码', self.rcon_password)
        self.agent_url = QLineEdit(self.site.get('agent_url') or '')
        self.agent_url.setPlaceholderText('https://服务器:27960；纯 RCON 留空')
        form.addRow('采集器地址', self.agent_url)
        self.agent_token = QLineEdit()
        self.agent_token.setEchoMode(QLineEdit.Password)
        self.agent_token.setPlaceholderText('编辑时留空表示保持原 token')
        form.addRow('采集器 token', self.agent_token)
        self.fingerprint = QLineEdit(self.site.get('agent_fingerprint') or '')
        self.fingerprint.setPlaceholderText('AA:BB:…')
        form.addRow('证书 SHA-256 指纹', self.fingerprint)
        root.addLayout(form)
        self.status = QLabel('有采集器后，所有 RCON 都经其本机转发。')
        self.status.setObjectName('Caption')
        self.status.setWordWrap(True)
        root.addWidget(self.status)
        buttons = QHBoxLayout()
        self.test_button = QPushButton('测试连接')
        self.test_button.clicked.connect(self.test_connection)
        buttons.addWidget(self.test_button)
        self.reconnect_button = QPushButton('强制重连')
        self.reconnect_button.setToolTip('丢掉缓存的 RCON / 采集器连接，下次操作重新握手')
        self.reconnect_button.setDisabled(not self.site.get('id'))
        self.reconnect_button.clicked.connect(self.reconnect)
        buttons.addWidget(self.reconnect_button)
        buttons.addStretch(1)
        cancel = QPushButton('取消')
        cancel.clicked.connect(self.reject)
        buttons.addWidget(cancel)
        self.save_button = QPushButton('保存')
        th.tone(self.save_button, 'primary')
        self.save_button.clicked.connect(self.save)
        buttons.addWidget(self.save_button)
        root.addLayout(buttons)
        self.setMinimumHeight(self.layout().minimumSize().height())
        self.adjustSize()

    def params(self):
        return {'id': self.site_id.text().strip(), 'name': self.name.text().strip(),
                'host': self.host.text().strip(), 'port': self.port.value(),
                'rcon_password': self.rcon_password.text(),
                'agent_url': self.agent_url.text().strip(),
                'agent_token': self.agent_token.text(),
                'agent_fingerprint': self.fingerprint.text().strip()}

    def _busy(self, busy):
        self.test_button.setDisabled(busy)
        self.reconnect_button.setDisabled(busy or not self.site.get('id'))
        self.save_button.setDisabled(busy)
        if busy:
            self.status.setText('正在处理…')

    def test_connection(self):
        params = self.params()
        if not params['id']:
            params['id'] = 'connection-test'
        self._busy(True)
        self.runner.submit('site:test', lambda: self.api.call('test_site', params),
                           self._test_done, self._failed)

    def _test_done(self, result):
        self._busy(False)
        if result.get('ok'):
            self.status.setText(result.get('message') or '连接成功')
        else:
            self.status.setText(result.get('error') or '连接失败')

    def reconnect(self):
        site_id = self.site.get('id')
        if not site_id:
            self.status.setText('还没保存的服务器不用重连。')
            return
        self._busy(True)
        self.runner.submit('site:reconnect:' + site_id,
                           lambda: self.api.call('reconnect_site', site_id),
                           self._reconnect_done, self._failed)

    def _reconnect_done(self, result):
        self._busy(False)
        if result.get('ok'):
            self.status.setText('已强制重连：缓存的连接都丢掉了，下次操作会重新握手。')
        else:
            self.status.setText(result.get('error') or '重连失败')

    def save(self):
        if not self.group.currentData():
            self.status.setText('请先创建分组')
            return
        params = self.params()
        self._busy(True)
        group_id = self.group.currentData()
        self.runner.submit('site:save:' + params['id'],
                           lambda: self.api.call('save_site', group_id, params),
                           self._save_done, self._failed)

    def _save_done(self, result):
        self._busy(False)
        if not result.get('ok'):
            self.status.setText(result.get('error') or '保存失败')
            return
        if self.on_saved:
            self.on_saved()
        self.accept()

    def _failed(self, error):
        self._busy(False)
        self.status.setText(str(error))


class GroupDialog(QDialog):
    def __init__(self, api, runner, group=None, on_saved=None, parent=None):
        super().__init__(parent)
        self.api = api
        self.runner = runner
        self.on_saved = on_saved
        self.group = group or {}
        self.setWindowTitle('编辑分组' if group else '新建分组')
        root = QVBoxLayout(self)
        form = QFormLayout()
        self.group_id = QLineEdit(self.group.get('id') or '')
        self.group_id.setPlaceholderText('留空自动生成')
        self.group_id.setReadOnly(bool(group))
        form.addRow('分组 ID', self.group_id)
        self.name = QLineEdit(self.group.get('name') or '')
        form.addRow('分组名称', self.name)
        root.addLayout(form)
        self.status = QLabel('')
        root.addWidget(self.status)
        save = QPushButton('保存')
        th.tone(save, 'primary')
        save.clicked.connect(self.save)
        root.addWidget(save)

    def save(self):
        group = {'id': self.group_id.text().strip(), 'name': self.name.text().strip()}
        self.runner.submit('group:save', lambda: self.api.call('save_group', group),
                           self._done, lambda error: self.status.setText(str(error)))

    def _done(self, result):
        if not result.get('ok'):
            self.status.setText(result.get('error') or '保存失败')
            return
        if self.on_saved:
            self.on_saved()
        self.accept()


class ServerManagerDialog(QDialog):
    def __init__(self, api, runner, sites_data, on_changed, parent=None):
        super().__init__(parent)
        self.api = api
        self.runner = runner
        self.sites_data = sites_data
        self.on_changed = on_changed
        self.setWindowTitle('服务器与分组管理')
        self.resize(760, 520)
        root = QVBoxLayout(self)
        title = QLabel('服务器与分组管理')
        title.setObjectName('PageTitle')
        root.addWidget(title)
        self.empty_hint = QLabel('尚未添加服务器，请点击下方“添加服务器”。')
        self.empty_hint.setObjectName('emptyHint')
        self.empty_hint.setProperty('class', 'dim')
        self.empty_hint.setVisible(not sites_data.get('sites'))
        root.addWidget(self.empty_hint)
        self.list = QListWidget()
        for site in sites_data.get('sites', []):
            self.list.addItem('%s · %s · %s' % (
                site.get('group_name') or '未分组', site.get('name') or site.get('id'),
                '采集器' if site.get('has_agent') else '纯 RCON'))
        root.addWidget(self.list, 1)
        self.status = QLabel('编辑时密码与 token 留空会保留原值。')
        self.status.setObjectName('Caption')
        root.addWidget(self.status)
        rows = QHBoxLayout()
        for text, handler in (('添加服务器', self.add_site), ('编辑', self.edit_site),
                              ('删除', self.delete_site), ('新建分组', self.add_group),
                              ('删除分组', self.delete_group)):
            button = QPushButton(text)
            button.clicked.connect(handler)
            rows.addWidget(button)
        root.addLayout(rows)

    def _site(self):
        row = self.list.currentRow()
        sites = self.sites_data.get('sites', [])
        return sites[row] if 0 <= row < len(sites) else None

    def add_site(self):
        SiteDialog(self.api, self.runner, self.sites_data.get('groups', []),
                   on_saved=self.on_changed, parent=self).exec()

    def edit_site(self):
        site = self._site()
        if site:
            SiteDialog(self.api, self.runner, self.sites_data.get('groups', []),
                       site=site, on_saved=self.on_changed, parent=self).exec()

    def delete_site(self):
        site = self._site()
        if not site or QMessageBox.question(self, '删除服务器', '确定删除「%s」？'
                                           % site.get('name')) != QMessageBox.Yes:
            return
        self.runner.submit('site:delete:' + site['id'],
                           lambda: self.api.call('delete_site', site['id']),
                           lambda result: self.on_changed(),
                           lambda error: self.status.setText(str(error)))

    def add_group(self):
        GroupDialog(self.api, self.runner, on_saved=self.on_changed, parent=self).exec()

    def delete_group(self):
        groups = self.sites_data.get('groups', [])
        if not groups:
            return
        group = groups[0]
        if QMessageBox.question(self, '删除分组', '删除「%s」及其中服务器？'
                               % group.get('name')) != QMessageBox.Yes:
            return
        self.runner.submit('group:delete:' + group['id'],
                           lambda: self.api.call('delete_group', group['id']),
                           lambda result: self.on_changed(),
                           lambda error: self.status.setText(str(error)))


# 右键菜单与封禁弹窗共用的快捷时长（小时）。「永久」由后端钳到 2038-01 以内。
BAN_PRESETS = (('1 小时', 1), ('1 天', 24), ('3 天', 72), ('7 天', 168),
               ('30 天', 720), ('永久', 999999))


class BanDialog(QDialog):
    def __init__(self, mode='ban', parent=None, scope='room'):
        super().__init__(parent)
        self.mode = mode
        self.setWindowTitle('解封玩家' if mode == 'unban' else '封禁玩家')
        root = QVBoxLayout(self)
        form = QFormLayout()
        self.scope = QComboBox()
        self.scope.addItem('本房间', 'room')
        self.scope.addItem('该站点全部房间', 'all')
        index = self.scope.findData(scope)
        if index >= 0:
            self.scope.setCurrentIndex(index)
        form.addRow('操作范围', self.scope)
        self.duration = QSpinBox()
        self.duration.setRange(1, 999999)
        self.duration.setValue(24)
        form.addRow('时长数值', self.duration)
        self.unit = QComboBox()
        self.unit.addItems(['时', '天', '月', '年', '永久'])
        form.addRow('时长单位', self.unit)
        root.addLayout(form)
        if mode != 'unban':
            presets = QHBoxLayout()
            presets.addWidget(QLabel('快捷：'))
            for label, hours in BAN_PRESETS:
                button = QPushButton(label)
                button.clicked.connect(lambda _=False, h=hours: self.set_hours(h))
                presets.addWidget(button)
            presets.addStretch(1)
            root.addLayout(presets)
        if mode != 'unban':
            note = QLabel('「永久」实际封到 2038 年 1 月（服务器用 32 位时间，超过会溢出失效）')
            note.setObjectName('Caption')
            note.setWordWrap(True)
            root.addWidget(note)
        if mode == 'unban':
            self.duration.hide()
            self.unit.hide()
            form.labelForField(self.duration).hide()
            form.labelForField(self.unit).hide()
        ok = QPushButton('确认解封' if mode == 'unban' else '确认封禁')
        th.tone(ok, 'danger')
        ok.clicked.connect(self.accept)
        root.addWidget(ok)

    @property
    def scope_value(self):
        return self.scope.currentData()

    def set_hours(self, hours):
        """把小时数换成「数值 + 单位」显示，方便核对。"""
        if hours >= 999999:
            self.unit.setCurrentText('永久')
        elif hours % 24 == 0:
            self.duration.setValue(hours // 24)
            self.unit.setCurrentText('天')
        else:
            self.duration.setValue(hours)
            self.unit.setCurrentText('时')

    def hours_value(self):
        if self.mode == 'unban':
            return 0
        if self.unit.currentText() == '永久':
            return 999999
        factor = {'时': 1, '天': 24, '月': 720, '年': 8760}[self.unit.currentText()]
        return self.duration.value() * factor

    def params(self):
        return {'rooms_scope': self.scope_value, 'hours': self.hours_value()}


class BanListDialog(QDialog):
    def __init__(self, api, runner, room, parent=None):
        super().__init__(parent)
        self.api = api
        self.runner = runner
        self.room = str(room)
        self.rows = []
        self.setWindowTitle('封禁名单 · 房间 ' + self.room)
        self.resize(720, 480)
        root = QVBoxLayout(self)
        bar = QHBoxLayout()
        self.search = QLineEdit()
        self.search.setPlaceholderText('搜索玩家 ID…')
        self.search.textChanged.connect(self.filter_rows)
        bar.addWidget(self.search, 1)
        self.refresh_button = QPushButton('刷新')
        self.refresh_button.clicked.connect(self.refresh)
        bar.addWidget(self.refresh_button)
        unban = QPushButton('解封选中')
        unban.clicked.connect(lambda: self.unban_selected())
        bar.addWidget(unban)
        root.addLayout(bar)
        self.table = QTableWidget(0, 3)
        self.table.setHorizontalHeaderLabels(['玩家 ID', '解封时间', '剩余时长'])
        self.table.horizontalHeader().setSectionResizeMode(0, QHeaderView.Stretch)
        self.table.horizontalHeader().setSectionResizeMode(1, QHeaderView.Stretch)
        self.table.horizontalHeader().setSectionResizeMode(2, QHeaderView.Stretch)
        self.table.setSelectionBehavior(QAbstractItemView.SelectRows)
        self.table.setEditTriggers(QAbstractItemView.NoEditTriggers)
        root.addWidget(self.table, 1)
        self.status = QLabel('')
        root.addWidget(self.status)

    def refresh(self):
        self.refresh_button.setDisabled(True)
        self.runner.submit('bans:' + self.room,
                           lambda: self.api.call('ban_list', self.room),
                           self._done, self._failed)

    def _done(self, result):
        self.refresh_button.setDisabled(False)
        bans = result.get('bans') or {}
        self.rows = [(str(pid), expiry) for pid, expiry in bans.items()]
        self.table.setRowCount(0)
        now = datetime.now().timestamp()
        for pid, expiry in self.rows:
            if isinstance(expiry, dict):
                expiry = expiry.get('until') or expiry.get('expires') or expiry.get('time')
            try:
                stamp = float(expiry)
                when = datetime.fromtimestamp(stamp)
                text = when.strftime('%Y-%m-%d %H:%M:%S')
                seconds = max(0, int(stamp - now))
                remain = '%d 天 %d 小时' % (seconds // 86400, seconds % 86400 // 3600) \
                    if seconds >= 86400 else '%d 小时 %d 分' % (seconds // 3600, seconds % 3600 // 60)
            except (TypeError, ValueError, OSError):
                text = str(expiry or '永久 / 未知')
                remain = '—'
            row = self.table.rowCount()
            self.table.insertRow(row)
            for column, value in enumerate((pid, text, remain)):
                self.table.setItem(row, column, QTableWidgetItem(value))
        self.status.setText('%d 条封禁记录' % len(self.rows))

    def _failed(self, error):
        self.refresh_button.setDisabled(False)
        self.status.setText(str(error))

    def filter_rows(self):
        query = self.search.text().strip()
        for row in range(self.table.rowCount()):
            self.table.setRowHidden(row, bool(query and query not in self.table.item(row, 0).text()))

    def unban_selected(self, scope=None):
        row = self.table.currentRow()
        if row < 0:
            self.status.setText('请先选择一条封禁记录')
            return
        pid = self.table.item(row, 0).text()
        if scope is None:
            dialog = BanDialog(mode='unban', parent=self)
            if dialog.exec() != QDialog.Accepted:
                return
            scope = dialog.scope_value
        params = {'ids': [pid], 'room': self.room, 'rooms_scope': scope}
        self.runner.submit('unban:%s:%s' % (self.room, pid),
                           lambda: self.api.call('action', 'unban', params),
                           lambda result: self.refresh(),
                           lambda error: self.status.setText(str(error)))


class HistoryDialog(QDialog):
    def __init__(self, history, parent=None):
        super().__init__(parent)
        self.history = history
        self.setWindowTitle('命令历史设置')
        root = QVBoxLayout(self)
        self.enabled = QCheckBox('启用命令历史')
        self.enabled.setChecked(history.enabled)
        root.addWidget(self.enabled)
        form = QFormLayout()
        self.maximum = QSpinBox()
        self.maximum.setRange(10, 10000)
        self.maximum.setValue(history.max_items)
        form.addRow('最多保存条数', self.maximum)
        root.addLayout(form)
        clear = QPushButton('清空历史')
        clear.clicked.connect(self.clear_history)
        root.addWidget(clear)
        save = QPushButton('保存')
        th.tone(save, 'primary')
        save.clicked.connect(self.save)
        root.addWidget(save)

    def save(self):
        self.history.settings(self.enabled.isChecked(), self.maximum.value())
        self.accept()

    def clear_history(self):
        self.history.clear()
