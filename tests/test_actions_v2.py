import unittest
from unittest import mock

import backend as B
from agent_client import AgentClient
from tests.fakes_v2 import bare_controller, fake_agent


class TestActionsV2(unittest.TestCase):
    def test_rename_uses_player_name_and_audits(self):
        c, rc = bare_controller()
        rc.set_player.return_value = 'Ok.'
        r = c.action('rename', {'pid': '7', 'name': 'New Name'})
        self.assertTrue(r['ok'])
        rc.set_player.assert_called_once_with('7', 'PlayerName', 'New Name')
        self.assertEqual(c.audit.append.call_args[0][2], 'rename')

    def test_rename_rejects_newline(self):
        c, rc = bare_controller()
        r = c.action('rename', {'pid': '7', 'name': 'bad\nname'})
        self.assertFalse(r['ok'])
        rc.set_player.assert_not_called()

    def test_raw_deck_rejects_mod_without_rcon(self):
        c, rc = bare_controller()
        with mock.patch.object(B.guardcore, 'parse_deck',
                               return_value={'modded': 1, 'division': 1}):
            r = c.action('deck', {'pid': '7', 'code': 'abc'})
        self.assertFalse(r['ok'])
        rc.set_player.assert_not_called()

    def test_raw_deck_accepts_known_playable_division(self):
        c, rc = bare_controller()
        rc.set_player.return_value = 'Ok.'
        with mock.patch.object(B.guardcore, 'parse_deck',
                               return_value={'modded': 0, 'division': 1}):
            r = c.action('deck', {'pid': '7', 'code': 'abc'})
        self.assertTrue(r['ok'])
        rc.set_player.assert_called_once_with('7', 'PlayerDeckContent', 'abc')
        self.assertEqual(c.audit.append.call_args[0][2], 'deck')

    def test_ban_list_debug_delegate(self):
        c, _ = bare_controller(agent=True)
        c._agent_for.return_value = fake_agent()
        self.assertIn('7', c.ban_list('1')['bans'])
        self.assertTrue(c.debug('1')['log_ok'])
        agent = c._agent_for.return_value
        agent.bans.assert_called_once_with('warno-server1')
        agent.debug.assert_called_once_with('warno-server1')

    def test_read_only_agent_apis_require_agent(self):
        c, _ = bare_controller()
        for name in ('ban_list', 'debug'):
            with self.subTest(name=name):
                r = getattr(c, name)('1')
                self.assertFalse(r['ok'])
                self.assertIn('采集器', r['error'])

    def test_agent_client_debug_includes_container(self):
        client = AgentClient('http://agent.test', 'token')
        client._get = mock.Mock(return_value={'ok': True})
        client.debug('warno server')
        client._get.assert_called_once_with('/debug?container=warno%20server')

    def test_public_api_delegates(self):
        ctl = mock.Mock()
        api = B.Api(ctl)
        api.ban_list('1')
        api.debug('1')
        ctl.ban_list.assert_called_once_with('1')
        ctl.debug.assert_called_once_with('1')


if __name__ == '__main__':
    unittest.main()
