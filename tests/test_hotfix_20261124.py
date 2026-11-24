# -*- coding: utf-8 -*-
"""2026-11-24 止血修复的回归测试（BUG-013 ~ BUG-016）。"""
import os
import tempfile
import time
import unittest
from pathlib import Path
from unittest import mock

os.environ.setdefault('QT_QPA_PLATFORM', 'offscreen')

import backend as B
from tests.fakes_v2 import bare_controller, make_agent_controller, make_two_site_controller


class TestBanHoursClamp(unittest.TestCase):
    def test_permanent_ban_stays_inside_int32(self):
        now = 1795000000
        h = B.clamp_ban_hours(999999, now=now)
        self.assertLessEqual(now + h * 3600, 2147483647)
        self.assertGreater(h, 24 * 365 * 10)        # 仍然是"很久"，约 11 年

    def test_normal_hours_untouched(self):
        self.assertEqual(B.clamp_ban_hours(24), 24)
        self.assertEqual(B.clamp_ban_hours('48'), 48)

    def test_invalid_hours(self):
        self.assertEqual(B.clamp_ban_hours(None), 0)
        self.assertEqual(B.clamp_ban_hours(-5), 0)
        self.assertEqual(B.clamp_ban_hours('abc'), 0)

    def test_act_ban_sends_clamped_hours(self):
        c, rc = bare_controller(agent=False)
        rc.ban.return_value = 'Ok.'
        r = c._act_ban('s', c.site(), {'ids': ['7'], 'room': '1', 'hours': 999999}, unban=False)
        hours = rc.ban.call_args[0][1]
        self.assertLess(hours, 999999)
        self.assertLessEqual(time.time() + hours * 3600, 2147483647)
        self.assertTrue(r['ok'])


class TestPasswordViaRcon(unittest.TestCase):
    """密码只走 RCON：设置 = setsvar Password xxx，清除 = setsvar Password（后面为空），不写 ini。"""

    def wrap(self, c):
        self.addCleanup(c._test_tmp.cleanup)
        self.addCleanup(c.stop)
        return c

    def test_clear_sends_bare_setsvar_only(self):
        c = self.wrap(make_agent_controller())
        r = c.apply_var('1', 'Password', '')
        self.assertEqual(c.calls, ['rcon:setsvar Password'])
        self.assertTrue(r['ok'])
        self.assertFalse(r['password_set'])
        self.assertIn('已清除', r['message'])

    def test_set_is_rcon_only(self):
        c = self.wrap(make_agent_controller())
        r = c.apply_var('1', 'Password', 'abc')
        self.assertEqual(c.calls, ['rcon:setsvar Password abc'])
        self.assertTrue(r['ok'])
        self.assertTrue(r['password_set'])

    def test_server_reply_is_shown_on_failure(self):
        c = self.wrap(make_agent_controller())
        c._test_rc.command.side_effect = None
        c._test_rc.command.return_value = 'Unknown command'
        r = c.apply_var('1', 'Password', '')
        self.assertFalse(r['ok'])
        self.assertIn('Unknown command', r['message'])

    def test_audit_never_has_plaintext(self):
        c = self.wrap(make_agent_controller())
        c.audit = mock.Mock()
        c.audit.append.return_value = (True, '')
        c.apply_var('1', 'Password', '')
        self.assertEqual(c.audit.append.call_args[0][4], {'Password': '<cleared>'})
        c.apply_var('1', 'Password', 'secret-xyz')
        self.assertEqual(c.audit.append.call_args[0][4], {'Password': '<redacted>'})
        self.assertNotIn('secret-xyz', str(c.audit.append.call_args))

class TestPollingSpeed(unittest.TestCase):
    def test_side_site_is_throttled(self):
        c = make_two_site_controller()
        self.addCleanup(c._test_tmp.cleanup)
        self.addCleanup(c.stop)
        c.poll_once()
        c.poll_once()
        self.assertEqual(c._test_agents['vps3'].summary.call_count, 1)
        self.assertEqual(c._test_agents['vps1'].summary.call_count, 2)

    def test_poll_period_is_half_second(self):
        self.assertLessEqual(B.POLL_PERIOD_S, 0.5)
        self.assertLess(B.LOG_LINES_FAST, B.LOG_LINES)

    def test_log_window_grows_after_full_fresh_batch(self):
        c, _ = bare_controller(agent=True)
        c.cursors = {}
        c.dirty = {}
        c._log_req = {('s', '1'): 2}
        c._log_want = {}
        c._apply_deck = lambda *a, **k: None
        c._banned_ids = lambda *a, **k: set()
        lines = [{'at': 1.0, 'line': 'a'}, {'at': 2.0, 'line': 'b'}]
        c._ingest_room('s', '1', {}, None, lines)
        self.assertEqual(c._log_want[('s', '1')], B.LOG_LINES)
        c._ingest_room('s', '1', {}, None, lines)      # 全是旧行 → 回到少拉
        self.assertEqual(c._log_want[('s', '1')], B.LOG_LINES_FAST)


    def test_dashboard_count_follows_player_list(self):
        c = make_two_site_controller()
        self.addCleanup(c._test_tmp.cleanup)
        self.addCleanup(c.stop)
        agent = c._test_agents['vps1']
        agent.room.side_effect = lambda *a, **k: {
            'online_source': 'rcon', 'rcon_at': 1000.0, 'online_players': [],
            'server': {'settings': {}, 'rotation': []}}
        agent.raw_log.side_effect = lambda *a, **k: {'lines': [
            {'at': 1005.0, 'line': 'Client added in session (EugNetId : 42, UserSessionId : 1)'}]}
        c.poll_once()
        self.assertEqual(c.cache['vps1']['rooms']['1']['online'], 1)   # 摘要说 0，日志说进来 1 个

class TestRealtimeRoster(unittest.TestCase):
    """采集器名单是 60 秒一次的 RCON 快照；快照之后的进/出事件要立刻生效。"""

    def ctl(self):
        c, _ = bare_controller(agent=True)
        c.cursors = {}
        c._apply_deck = lambda *a, **k: None
        c._banned_ids = lambda *a, **k: set()
        return c

    JOIN = 'Client added in session (EugNetId : %s, UserSessionId : 1)'
    LEAVE = 'Disconnecting client %s with IP 1.2.3.4'

    def test_join_after_snapshot_shows_immediately(self):
        c = self.ctl()
        state = {'online_source': 'rcon', 'rcon_at': 1000.0, 'online_players': [{'id': '1'}]}
        c._ingest_room('s', '1', {}, state, [{'at': 1005.0, 'line': self.JOIN % '2'}])
        players = c.cache['s']['players']
        self.assertTrue(players['1']['online'])
        self.assertTrue(players['2']['online'])      # 不用等下一次 RCON

    def test_leave_after_snapshot_hides_immediately(self):
        c = self.ctl()
        state = {'online_source': 'rcon', 'rcon_at': 1000.0, 'online_players': [{'id': '1'}]}
        c._ingest_room('s', '1', {}, state, [{'at': 1003.0, 'line': self.LEAVE % '1'}])
        self.assertFalse(c.cache['s']['players']['1']['online'])

    def test_old_join_before_snapshot_does_not_resurrect(self):
        c = self.ctl()
        state = {'online_source': 'rcon', 'rcon_at': 1000.0, 'online_players': []}
        c._ingest_room('s', '1', {}, state, [{'at': 900.0, 'line': self.JOIN % '3'}])
        self.assertFalse(c.cache['s']['players']['3']['online'])   # 回扫的旧事件以快照为准

    def test_log_source_keeps_old_behaviour(self):
        c = self.ctl()
        state = {'online_source': 'log', 'rcon_at': 1000.0, 'online_players': []}
        c._ingest_room('s', '1', {}, state, [{'at': 1005.0, 'line': self.JOIN % '4'}])
        self.assertFalse(c.cache['s']['players']['4']['online'])

    def test_helpers(self):
        self.assertEqual(B.roster_snapshot_at({'online_source': 'rcon', 'rcon_at': 5}), 5.0)
        self.assertEqual(B.roster_snapshot_at({'online_source': 'log', 'rcon_at': 5}), 0.0)
        self.assertTrue(B.joined_after({'join_at': 6}, 5))
        self.assertFalse(B.joined_after({'join_at': 6, 'leave_at': 7}, 5))
        self.assertTrue(B.left_after({'join_at': 4, 'leave_at': 6}, 5))
        self.assertFalse(B.left_after({'leave_at': 6}, 0))


class TestCleanup(unittest.TestCase):
    """2026-11-24 清理掉的东西不应再出现。"""

    def test_removed_api_methods(self):
        for name in ('events', 'meta', 'img', 'vars_set', 'push_clean_to'):
            self.assertFalse(hasattr(B.Api, name), name)

    def test_agent_client_has_no_ini_writer(self):
        from agent_client import AgentClient
        self.assertFalse(hasattr(AgentClient, 'set_vars'))

    def test_no_browser_entry(self):
        for name in ('main', 'WEB_DIR', 'LAST_BEAT', 'EmptyRestartTracker'):
            self.assertFalse(hasattr(B, name), name)


class TestDataDirFallback(unittest.TestCase):
    """BUG-019：config.json 里的卡图路径失效时，自动找能用的目录。"""

    def test_missing_configured_dir_falls_back(self):
        with tempfile.TemporaryDirectory() as good:
            os.makedirs(os.path.join(good, 'units'))
            with mock.patch.object(B, 'DEFAULT_DATA_DIR', good):
                self.assertEqual(B.resolve_data_dir(r'Z:\不存在\img'), good)

    def test_valid_configured_dir_is_kept(self):
        with tempfile.TemporaryDirectory() as good:
            os.makedirs(os.path.join(good, 'units'))
            self.assertEqual(B.resolve_data_dir(good), good)

class TestRconFeed(unittest.TestCase):
    """BUG-021：界面动作发出的 RCON 原始指令进「指令流」，控制台显示；后台轮询不进。"""

    def wrap(self, c):
        self.addCleanup(c._test_tmp.cleanup)
        self.addCleanup(c.stop)
        return c

    def test_actions_are_recorded_with_raw_command(self):
        c, rc = bare_controller(agent=False)
        rc.kick.return_value = 'Ok.'
        rc.set_player.return_value = 'Ok.'
        rc.ban.return_value = 'Ok.'
        c.action('kick', {'pid': '7', 'room': '1'})
        c.action('side', {'pid': '7', 'room': '1', 'coal': '1'})
        c.action('ban', {'ids': ['7'], 'room': '1', 'hours': 24})
        items = c.rcon_feed(0)['items']
        self.assertEqual([i['cmd'] for i in items],
                         ['kick 7', 'setpvar 7 PlayerAlliance 1', 'ban 7 24'])
        self.assertEqual([i['source'] for i in items], ['踢出', '跳边', '封禁'])
        self.assertTrue(all(i['ok'] and i['reply'] == 'Ok.' and i['room'] == '1' for i in items))
        rc.kick.assert_called_once_with('7')          # 原有调用方式不变

    def test_password_is_plaintext_in_feed(self):
        c = self.wrap(make_agent_controller())
        c.apply_var('1', 'Password', 'abc123')
        c.apply_var('1', 'Password', '')
        cmds = [i['cmd'] for i in c.rcon_feed(0)['items']]
        self.assertEqual(cmds, ['setsvar Password abc123', 'setsvar Password'])

    def test_settings_and_map_are_recorded(self):
        c = self.wrap(make_agent_controller())
        c.apply_var('1', 'InitMoney', '1500')
        c.change_map('1', '_2x2_Hesse_1vs1_CONQ_DUEL')
        items = c.rcon_feed(0)['items']
        self.assertEqual([(i['source'], i['cmd']) for i in items],
                         [('游戏设置', 'setsvar InitMoney 1500'),
                          ('换图', 'setsvar Map _2x2_Hesse_1vs1_CONQ_DUEL')])

    def test_global_ban_records_every_room(self):
        c = self.wrap(make_agent_controller())
        c._test_rc.ban = mock.Mock(return_value='Ok.')
        c.action('ban', {'ids': ['7'], 'room': '1', 'hours': 24, 'rooms_scope': 'all'})
        items = c.rcon_feed(0)['items']
        self.assertEqual(sorted(i['room'] for i in items), ['1', '2'])
        self.assertTrue(all(i['source'] == '全站封禁' for i in items))

    def test_failure_is_recorded(self):
        c, rc = bare_controller(agent=False)
        rc.kick.side_effect = RuntimeError('连接被拒绝')
        c.action('kick', {'pid': '7', 'room': '1'})
        item = c.rcon_feed(0)['items'][-1]
        self.assertFalse(item['ok'])
        self.assertIn('连接被拒绝', item['error'])

    def test_console_and_background_are_not_recorded(self):
        c = self.wrap(make_agent_controller())
        c.rcon_exec('1', 'display_all_clients')      # 手打的命令控制台本来就显示
        c.poll_once()                                # 后台轮询
        self.assertEqual(c.rcon_feed(0)['items'], [])

    def test_since_and_site_filter(self):
        c, rc = bare_controller(agent=False)
        rc.kick.return_value = 'Ok.'
        c.action('kick', {'pid': '1', 'room': '1'})
        first = c.rcon_feed(0)
        c.action('kick', {'pid': '2', 'room': '1'})
        newer = c.rcon_feed(first['last'])['items']
        self.assertEqual([i['cmd'] for i in newer], ['kick 2'])
        c.site_id = 'other'
        self.assertEqual(c.rcon_feed(0)['items'], [])

    def test_api_exposes_feed(self):
        ctl = mock.Mock()
        B.Api(ctl).rcon_feed(5)
        ctl.rcon_feed.assert_called_once_with(5)

class TestDesktopHotfix(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        from PySide6.QtWidgets import QApplication
        cls.app = QApplication.instance() or QApplication([])

    def test_password_box_never_filled_with_placeholder(self):
        from tests.qt_fakes import make_settings_page
        page = make_settings_page()
        page.render_values({'Password': '已设置'})
        card = page.cards['Password']
        self.assertEqual(card.widget.text(), '')
        self.assertIn('已设置密码', card.current_label.text())
        self.assertIsNotNone(card.clear_button)

    def test_clear_button_sends_empty_password_after_confirm(self):
        from PySide6.QtWidgets import QMessageBox
        from tests.qt_fakes import make_settings_page
        page = make_settings_page(apply_result={
            'ok': True, 'password_op': True, 'password_set': False, 'runtime_ok': True,
            'persist_ok': None, 'executed': True, 'message': '密码已清除（服务器回复：Ok.）'})
        with mock.patch.object(QMessageBox, 'question', return_value=QMessageBox.Yes):
            page.cards['Password'].clear_button.click()
        self.assertEqual(page.api.last_call, ('apply_var', '1', 'Password', ''))
        self.assertIn('已清除', page.cards['Password'].status.text())
        self.assertIn('无密码', page.cards['Password'].current_label.text())

    def test_set_password_updates_label(self):
        from tests.qt_fakes import make_settings_page
        page = make_settings_page(apply_result={
            'ok': True, 'password_op': True, 'password_set': True, 'runtime_ok': True,
            'persist_ok': None, 'executed': True, 'message': '密码已设置（服务器回复：Ok.）'})
        page.cards['Password'].widget.setText('abc')
        page.apply_one('Password')
        self.assertEqual(page.api.last_call, ('apply_var', '1', 'Password', 'abc'))
        self.assertIn('已设置密码', page.cards['Password'].current_label.text())
        self.assertEqual(page.cards['Password'].widget.text(), '')

    def test_clear_cancelled_sends_nothing(self):
        from PySide6.QtWidgets import QMessageBox
        from tests.qt_fakes import make_settings_page
        page = make_settings_page()
        with mock.patch.object(QMessageBox, 'question', return_value=QMessageBox.No):
            page.apply_one('Password')          # 空框点应用 = 清除，取消就什么都不发
        self.assertIsNone(page.api.last_call)

    def test_action_result_survives_refresh(self):
        from tests.qt_fakes import FakeApi, make_players_page, player, snapshot
        api = FakeApi(action={'ok': True})
        page = make_players_page(players=[player('1')], api=api)
        page.perform_action('ban', {'hours': 24, 'rooms_scope': 'room'}, ['1'])
        page.apply_snapshot(snapshot([player('1')]))
        self.assertIn('封禁成功 1', page.status.text().replace('：', ''))

    def test_right_click_targets_row_under_mouse(self):
        from tests.qt_fakes import FakeApi, InlineRunner, player, snapshot
        from desktop.players import PlayersPage
        seen = {}

        class Page(PlayersPage):
            def _build_player_menu(self, pid):
                seen['pid'] = pid
                return super()._build_player_menu(pid)

            def _exec_menu(self, menu, global_position, handlers):
                pass

        page = Page(FakeApi(), InlineRunner(), '1')
        self.addCleanup(page.close)
        page.resize(900, 400)
        page.show()
        page.apply_snapshot(snapshot([player('1'), player('2')]))
        from PySide6.QtWidgets import QApplication
        QApplication.processEvents()
        page.table.setCurrentCell(0, 0)                 # 当前行 = 第一行
        rect = page.table.visualItemRect(page.table.item(1, page.COL_ID))
        page.context_menu(rect.center())                # 鼠标在第二行
        self.assertEqual(seen['pid'], page.table.item(1, page.COL_ID).text())

    def test_rotation_shows_chinese_name_but_saves_code(self):
        from desktop.map_pool import MapPool
        from desktop.maps import MapsPage
        from tests.qt_fakes import FakeApi, InlineRunner, map_record
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        pool = MapPool(path=Path(tmp.name) / 'pool.json', official=[map_record()])
        api = FakeApi(maps_set={'ok': True},
                      room_detail={'ok': True, 'map': map_record()['code'],
                                   'rotation': [map_record()['code']], 'current_values': True})
        page = MapsPage(api, InlineRunner(), '1', pool=pool)
        page.load_room()
        self.assertIn('黑森州', page.rotation.item(0).text())
        self.assertEqual(page.rotation_codes(), [map_record()['code']])
        self.assertIn('▶', page.table.item(0, 0).text())     # 当前地图高亮

    # ---- BUG-018：右键「封禁」点了没反应（players.py 从没 import BanDialog） ----
    def _menu(self, pid='7'):
        from tests.qt_fakes import FakeApi, InlineRunner, player, snapshot
        from desktop.players import PlayersPage
        page = PlayersPage(FakeApi(action={'ok': True}), InlineRunner(), '1')
        self.addCleanup(page.close)
        page.apply_snapshot(snapshot([player(pid)]))
        menu, handlers = page._build_player_menu(pid)
        self._keep = (page, menu)                  # 整个测试期间都别让 Qt 对象被回收
        return page, menu, handlers, page._ban_submenus

    def test_ban_dialog_is_importable_from_players(self):
        import desktop.players as players
        from desktop.dialogs import BanDialog
        self.assertIs(players.BanDialog, BanDialog)

    def test_right_click_has_ban_submenus_with_durations(self):
        _, menu, _, subs = self._menu()
        titles = [a.text() for a in menu.actions()]
        self.assertIn('封禁', titles)
        self.assertIn('全站封禁', titles)
        self.assertIn('封禁', subs)
        self.assertIn('全站封禁', subs)
        labels = [a.text() for a in subs['封禁'].actions() if not a.isSeparator()]
        for text in ('1 小时', '1 天', '3 天', '7 天', '30 天', '永久', '自定义时长…'):
            self.assertIn(text, labels)

    def test_quick_ban_sends_hours_and_scope_after_confirm(self):
        page, _, handlers, subs = self._menu()
        week = next(a for a in subs['全站封禁'].actions() if a.text() == '7 天')
        with mock.patch('desktop.players.confirm', return_value=True):
            handlers[week]()
        call = [c for c in page.api.calls if c[0] == 'action'][-1]
        self.assertEqual(call[1], 'ban')
        self.assertEqual(call[2]['hours'], 168)
        self.assertEqual(call[2]['rooms_scope'], 'all')
        self.assertEqual(call[2]['ids'], ['7'])
        self.assertIn('封禁成功 1', page.status.text().replace('：', ''))

    def test_quick_ban_cancel_sends_nothing(self):
        page, _, handlers, subs = self._menu()
        hour = next(a for a in subs['封禁'].actions() if a.text() == '1 小时')
        with mock.patch('desktop.players.confirm', return_value=False):
            handlers[hour]()
        self.assertFalse([c for c in page.api.calls if c[0] == 'action'])

    def test_custom_duration_opens_dialog_with_scope(self):
        from PySide6.QtWidgets import QDialog
        page, _, handlers, subs = self._menu()
        custom = next(a for a in subs['全站封禁'].actions() if a.text() == '自定义时长…')
        seen = {}

        def fake_exec(dialog):
            seen['scope'] = dialog.scope_value
            dialog.set_hours(72)
            return QDialog.Accepted
        with mock.patch('desktop.dialogs.BanDialog.exec', fake_exec):
            handlers[custom]()
        self.assertEqual(seen['scope'], 'all')
        call = [c for c in page.api.calls if c[0] == 'action'][-1]
        self.assertEqual(call[2]['hours'], 72)

    def test_offline_ban_button_opens_dialog(self):
        from PySide6.QtWidgets import QDialog
        page, _, _, _ = self._menu()
        page.offline_id.setText('765611')
        with mock.patch('desktop.dialogs.BanDialog.exec', return_value=QDialog.Rejected):
            page.offline_dialog('ban')          # 以前这里直接 NameError
        self.assertFalse([c for c in page.api.calls if c[0] == 'action'])

    def test_ban_dialog_presets(self):
        from desktop.dialogs import BanDialog
        dlg = BanDialog()
        self.addCleanup(dlg.close)
        for hours in (1, 24, 72, 168, 720, 999999):
            dlg.set_hours(hours)
            self.assertEqual(dlg.hours_value(), hours)


    # ---- BUG-021 控制台显示程序发出的指令 ----
    def _console(self, feed):
        from pathlib import Path
        from desktop.console import ConsolePage
        from desktop.state import History
        from tests.qt_fakes import FakeApi, InlineRunner
        api = FakeApi(maps_pool={'ok': True, 'maps': []}, rcon_feed=feed)
        page = ConsolePage(api, InlineRunner(), '8',
                           history=History(Path(os.devnull), enabled=False))
        self.addCleanup(page.close)
        return page

    def test_console_shows_program_commands_with_reply(self):
        page = self._console({'ok': True, 'last': 2, 'items': [
            {'seq': 1, 'ts': 1795300000, 'room': '8', 'source': '跳边',
             'cmd': 'setpvar 2249723 PlayerAlliance 1', 'reply': 'Ok.', 'error': '', 'ok': True},
            {'seq': 2, 'ts': 1795300001, 'room': '8', 'source': '密码',
             'cmd': 'setsvar Password abc123', 'reply': 'Ok.', 'error': '', 'ok': True}]})
        page.poll_feed()
        text = page.output.toPlainText()
        self.assertIn('8号房 · 跳边', text)
        self.assertIn('setpvar 2249723 PlayerAlliance 1', text)
        self.assertIn('setsvar Password abc123', text)       # 用户要求明文
        self.assertIn('← Ok.', text)
        self.assertEqual(page.feed_since, 2)
        page.poll_feed()                                     # 同一批不会重复打印
        self.assertEqual(page.output.toPlainText().count('PlayerAlliance'), 1)
        self.assertEqual(page.api.calls[-1], ('rcon_feed', 2))

    def test_console_feed_failure_is_quiet(self):
        page = self._console({'ok': False})
        page.poll_feed()
        self.assertEqual(page.output.toPlainText(), '')

    def test_settings_card_shows_server_reply(self):
        from tests.qt_fakes import make_settings_page
        page = make_settings_page(apply_result={
            'ok': True, 'runtime_ok': True, 'persist_ok': None, 'executed': True,
            'message': '已立即生效（重启该房后恢复默认）· 服务器回复：Ok.'})
        page.apply_one('InitMoney')
        self.assertIn('恢复默认', page.cards['InitMoney'].status.text())
        self.assertIn('Ok.', page.cards['InitMoney'].status.text())


if __name__ == '__main__':
    unittest.main()
