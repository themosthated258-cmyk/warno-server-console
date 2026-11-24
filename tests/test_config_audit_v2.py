import json
import os
import tempfile
import unittest
from unittest import mock

import backend as B
from tests.fakes_v2 import make_config_controller, make_two_site_controller


class TestConfigAuditV2(unittest.TestCase):
    def wrap(self, c):
        self.addCleanup(c._test_tmp.cleanup)
        self.addCleanup(c.stop)
        return c

    def test_save_site_preserves_other_groups_and_secrets(self):
        c = self.wrap(make_config_controller())
        original = c.config['groups'][1]['servers'][0]['agent_token']
        r = c.save_site('g', {'id': 'new', 'name': '测试',
                              'host': '127.0.0.1', 'port': 20000})
        self.assertTrue(r['ok'], r)
        self.assertEqual(c.config['groups'][1]['servers'][0]['agent_token'], original)
        self.assertFalse(os.path.isfile(c.config_path + '.tmp'))
        with open(c.config_path, encoding='utf-8') as f:
            disk = json.load(f)
        self.assertEqual(disk['groups'][1]['servers'][0]['agent_token'], original)
        self.assertTrue(any(s['id'] == 'new' for s in c.site_list))

    def test_edit_site_blank_secret_preserves_existing_secret(self):
        c = self.wrap(make_config_controller())
        r = c.save_site('g', {'id': 's', 'name': '改名',
                              'host': '127.0.0.1', 'port': 20000,
                              'agent_url': 'https://agent.test',
                              'agent_token': ''})
        self.assertTrue(r['ok'], r)
        self.assertEqual(c.site('s')['agent_token'], 'test-only')

    def test_invalid_site_and_group_are_rejected(self):
        c = self.wrap(make_config_controller())
        self.assertFalse(c.save_site('g', {'id': '../bad', 'host': 'x'})['ok'])
        self.assertFalse(c.save_site('g', {'id': 'x', 'host': 'x', 'port': 70000})['ok'])
        self.assertFalse(c.save_site('g', {'id': 'x', 'agent_url': 'file:///tmp/x'})['ok'])
        self.assertFalse(c.save_group({'id': '../bad', 'name': 'x'})['ok'])

    def test_group_rename_and_delete(self):
        c = self.wrap(make_config_controller())
        self.assertTrue(c.save_group({'id': 'g2', 'name': '新组名'})['ok'])
        self.assertEqual(c.config['groups'][1]['name'], '新组名')
        self.assertTrue(c.delete_group('g2')['ok'])
        self.assertEqual(len(c.config['groups']), 1)

    def test_delete_current_site_selects_remaining_site(self):
        c = self.wrap(make_config_controller())
        c.site_id = 's'
        r = c.delete_site('s')
        self.assertTrue(r['ok'], r)
        self.assertEqual(c.site_id, 'other')

    def test_reconnect_closes_only_one_site(self):
        c = self.wrap(make_two_site_controller())
        connections = {}
        for sid in ('vps1', 'vps3'):
            connections[sid] = mock.Mock()
            c._agent[sid] = connections[sid]
            c._rcon[(sid, '1')] = mock.Mock()
            c._room_agent[(sid, '1')] = mock.Mock()
        r = c.reconnect_site('vps3')
        self.assertTrue(r['ok'])
        connections['vps3'].close.assert_called_once()
        connections['vps1'].close.assert_not_called()
        self.assertNotIn('vps3', c._agent)
        self.assertIn('vps1', c._agent)
        self.assertNotIn(('vps3', '1'), c._rcon)
        self.assertIn(('vps1', '1'), c._rcon)

    def test_test_site_agent_uses_configured_fingerprint_without_saving(self):
        c = self.wrap(make_config_controller())
        instance = mock.Mock()
        instance.health.return_value = {'ok': True, 'containers': {'a': {}, 'b': {}}}
        with mock.patch.object(B, 'AgentClient', return_value=instance) as cls:
            r = c.test_site({'id': 'x', 'agent_url': 'https://agent.test',
                             'agent_token': 't', 'agent_fingerprint': 'AA:BB'})
        self.assertTrue(r['ok'], r)
        self.assertEqual(r['room_count'], 2)
        self.assertEqual(cls.call_args[1]['fingerprint'], 'AA:BB')
        instance.close.assert_called_once()
        self.assertFalse(any(s['id'] == 'x' for s in c.site_list))

    def test_audit_total_and_offset(self):
        with tempfile.TemporaryDirectory() as td:
            log = B.AuditLog(os.path.join(td, 'audit.jsonl'), user='test')
            for n in range(5):
                log.append('s', '1', 'kick', str(n), {}, 'ok')
            r = log.page({}, offset=1, limit=2)
            self.assertEqual(r['total'], 5)
            self.assertEqual([x['target'] for x in r['items']], ['3', '2'])
            self.assertEqual(log.page({}, offset=99, limit=200)['items'], [])

    def test_controller_audit_pages_but_export_is_unpaginated(self):
        c = self.wrap(make_config_controller())
        for n in range(3):
            c.audit.append('s', '1', 'kick', str(n), {}, 'ok')
        page = c.audit_list({}, offset=1, limit=1)
        self.assertEqual(page['total'], 3)
        self.assertEqual(len(page['items']), 1)
        exported = c.audit_export({})
        self.assertEqual(exported['count'], 3)
        with open(exported['path'], encoding='utf-8') as f:
            self.assertEqual(len(json.load(f)), 3)


if __name__ == '__main__':
    unittest.main()
