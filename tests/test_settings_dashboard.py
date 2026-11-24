import unittest
from unittest import mock

import backend as B
from tests.fakes_v2 import make_agent_controller, make_controller, make_two_site_controller


class TestSettingsDashboard(unittest.TestCase):
    def wrap(self, c):
        self.addCleanup(c._test_tmp.cleanup)
        self.addCleanup(c.stop)
        return c

    def test_apply_var_is_rcon_only(self):
        # BUG-022：游戏设置只发 RCON，不写 variables.ini（ini 是默认值，只由主人 SSH 改）
        c = self.wrap(make_agent_controller())
        r = c.apply_var('1', 'InitMoney', '1500')
        self.assertTrue(r['ok'])
        self.assertEqual(c.calls, ['rcon:setsvar InitMoney 1500'])
        self.assertIsNone(r['persist_ok'])
        self.assertIn('重启该房后恢复默认', r['message'])
        self.assertIn('Ok.', r['message'])
        c._test_agent.set_vars.assert_not_called()

    def test_apply_var_never_touches_ini_for_any_field(self):
        from desktop.gamefields import FIELDS
        c = self.wrap(make_agent_controller())
        for field in FIELDS:
            c.apply_var('1', field['var'], '1')
        c._test_agent.set_vars.assert_not_called()
        self.assertFalse(any(call.startswith('vars:') for call in c.calls))

    def test_pure_rcon_does_not_claim_persistence(self):
        c = self.wrap(make_controller(start_threads=False, agent=False))
        rc = mock.Mock()
        rc.command.return_value = 'Ok.'
        c._rcon_for = mock.Mock(return_value=rc)
        r = c.apply_var('1', 'ServerName', '测试房')
        self.assertTrue(r['ok'])
        self.assertIsNone(r['persist_ok'])
        self.assertIn('重启该房后恢复默认', r['message'])

    def test_runtime_failure_does_not_write_file(self):
        c = self.wrap(make_agent_controller())
        c._test_rc.command.side_effect = None
        c._test_rc.command.return_value = 'Error'
        r = c.apply_var('1', 'InitMoney', '1500')
        self.assertFalse(r['ok'])
        self.assertFalse(r['runtime_ok'])
        c._test_agent.set_vars.assert_not_called()

    def test_password_is_redacted_in_audit(self):
        c = self.wrap(make_agent_controller())
        c.audit = mock.Mock()
        c.audit.append.return_value = (True, '')
        c.apply_var('1', 'Password', 'secret-value')
        params = c.audit.append.call_args[0][4]
        self.assertEqual(params, {'Password': '<redacted>'})
        self.assertNotIn('secret-value', str(c.audit.append.call_args))

    def test_console_password_is_redacted_in_audit_command_and_reply(self):
        c = self.wrap(make_agent_controller())
        c._test_rc.command.side_effect = None
        c._test_rc.command.return_value = 'Password=secret value'
        c.audit = mock.Mock()
        c.audit.append.return_value = (True, '')
        result = c.rcon_exec('1', 'setsvar Password secret value')
        self.assertEqual(result['reply'], 'Password=secret value')
        audit_call = str(c.audit.append.call_args)
        self.assertNotIn('secret value', audit_call)
        self.assertIn('<redacted>', audit_call)

    def test_change_map_uses_runtime_only(self):
        c = self.wrap(make_agent_controller())
        r = c.change_map('1', '_2x2_Hesse_1vs1_CONQ_DUEL')
        self.assertTrue(r['ok'])
        c._test_rc.set_server.assert_called_once_with(
            'Map', '_2x2_Hesse_1vs1_CONQ_DUEL')
        c._test_agent.set_maps.assert_not_called()

    def test_background_site_reads_summary_only(self):
        c = self.wrap(make_two_site_controller())
        c.poll_once()
        self.assertEqual(c.room_calls, ['vps1'])
        self.assertNotIn('vps3', c.room_calls)
        c._test_agents['vps3'].raw_log.assert_not_called()
        dash = c.dashboard()
        self.assertTrue(dash['ok'])
        self.assertEqual(len(dash['sites']), 2)
        self.assertIn('warno-server3',
                      [r.get('container') for r in dash['sites'][1]['rooms']])

    def test_one_site_failure_does_not_stop_other_sites(self):
        c = self.wrap(make_two_site_controller())
        c._test_agents['vps1'].summary.side_effect = B.AgentError('offline')
        c.poll_once()
        self.assertTrue(c.cache['vps3']['ts'] > 0)
        self.assertTrue(c.cache['vps1']['alerts'])

    def test_pure_rcon_room_detail_allows_runtime_settings(self):
        c = self.wrap(make_controller(start_threads=False, agent=False))
        r = c.room_detail('1')
        self.assertTrue(r['ok'])
        self.assertFalse(r['current_values'])
        self.assertEqual(r['settings'], {})


if __name__ == '__main__':
    unittest.main()
