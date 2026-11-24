import os
import unittest
from unittest import mock

import backend as B
from agent_client import AgentClient
from tests.fakes_v2 import fake_agent, make_controller


class TestGuardEmptySingleOwner(unittest.TestCase):
    def make(self, *args, **kwargs):
        c = make_controller(*args, **kwargs)
        self.addCleanup(c._test_tmp.cleanup)
        self.addCleanup(c.stop)
        return c

    def test_controller_does_not_start_local_guard_or_empty_threads(self):
        with mock.patch.object(B.Controller, '_poll_loop', lambda self: None):
            c = self.make(start_threads=True)
        names = [t.name for t in c._threads]
        self.assertEqual(names, ['poll'])
        self.assertFalse(hasattr(c, '_guard_loop'))
        self.assertFalse(hasattr(c, '_empty_loop'))

    def test_guard_set_writes_agent_not_local_file(self):
        c = self.make(start_threads=False, agent=True)
        agent = fake_agent()
        agent.set_deckguard.return_value = {'ok': True}
        c._agent_for = mock.Mock(return_value=agent)
        uid, name = next(iter(c.unit_names.items()))
        banned = [{'id': uid, 'name': name}]
        r = c.set_guard_cfg('1', True, banned)
        self.assertTrue(r['ok'], r)
        agent.set_deckguard.assert_called_once_with('warno-server1', True, banned)
        self.assertFalse(os.path.exists(c.guard_path))

    def test_guard_get_maps_containers_to_room_keys(self):
        c = self.make(start_threads=False, agent=True)
        agent = fake_agent()
        agent.deckguard.return_value = {'ok': True, 'config': {
            'warno-server1': {'enabled': False, 'banned': []},
            'warno-server2': {'enabled': True, 'banned': []},
        }}
        c._agent_for = mock.Mock(return_value=agent)
        r = c.guard_cfg_get()
        self.assertEqual(set(r['rooms']), {'1', '2'})
        self.assertFalse(r['rooms']['1']['enabled'])
        self.assertTrue(r['rooms']['2']['enabled'])

    def test_empty_restart_get_and_set_delegate_to_agent(self):
        c = self.make(start_threads=False, agent=True)
        agent = fake_agent()
        agent.empty_restart.return_value = {'ok': True, 'enabled': False}
        agent.set_empty_restart.return_value = {'ok': True, 'enabled': False}
        c._agent_for = mock.Mock(return_value=agent)
        self.assertFalse(c.empty_restart_cfg()['enabled'])
        self.assertTrue(c.set_empty_restart_cfg(False)['ok'])
        agent.set_empty_restart.assert_called_once_with(False)
        self.assertFalse(os.path.exists(c.empty_path))

    def test_pure_rcon_cannot_fake_p1_switches(self):
        c = self.make(start_threads=False, agent=False)
        self.assertFalse(c.empty_restart_cfg()['ok'])
        self.assertFalse(c.set_empty_restart_cfg(False)['ok'])
        self.assertFalse(c.guard_cfg_get()['ok'])

    def test_agent_client_exposes_p1_config_methods(self):
        client = AgentClient('http://agent.test', 'token')
        client._get = mock.Mock(return_value={'ok': True})
        client._post = mock.Mock(return_value={'ok': True})
        client.deckguard()
        client.set_deckguard('warno-server1', True, [])
        client.empty_restart()
        client.set_empty_restart(False)
        client._get.assert_has_calls([mock.call('/deckguard'), mock.call('/emptyrestart')])
        client._post.assert_has_calls([
            mock.call('/deckguard', {'container': 'warno-server1',
                                     'enabled': True, 'banned': []}),
            mock.call('/emptyrestart', {'enabled': False}),
        ])


if __name__ == '__main__':
    unittest.main()
