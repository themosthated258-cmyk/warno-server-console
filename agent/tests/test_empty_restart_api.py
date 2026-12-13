import http.server
import json
import os
import sys
import tempfile
import threading
import unittest
import urllib.error
import urllib.request

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
import warno_agent as A


class QuietHandler(A.Handler):
    def log_message(self, fmt, *args):
        pass


class TestEmptyRestartApi(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.saved = {k: getattr(A, k) for k in
                      ('EMPTY_RESTART_PATH', 'EMPTY_RESTART_ENABLED',
                       'AUDIT_PATH', 'WRITE_ENABLED')}
        self.addCleanup(self._restore)
        A.EMPTY_RESTART_PATH = os.path.join(self.tmp.name, 'empty.json')
        A.EMPTY_RESTART_ENABLED = True
        A.AUDIT_PATH = os.path.join(self.tmp.name, 'audit.log')
        A.WRITE_ENABLED = True
        QuietHandler.states = {'warno-server1': A.State('warno-server1')}
        QuietHandler.token = 'test-token'
        self.srv = http.server.ThreadingHTTPServer(('127.0.0.1', 0), QuietHandler)
        self.thread = threading.Thread(target=self.srv.serve_forever, daemon=True)
        self.thread.start()
        self.addCleanup(self._stop_server)

    def _restore(self):
        for key, value in self.saved.items():
            setattr(A, key, value)

    def _stop_server(self):
        self.srv.shutdown()
        self.srv.server_close()
        self.thread.join(timeout=5)

    def request(self, method, body=None, token='test-token'):
        data = json.dumps(body).encode('utf-8') if body is not None else None
        headers = {'Content-Type': 'application/json'}
        if token is not None:
            headers['X-Agent-Token'] = token
        req = urllib.request.Request(
            'http://127.0.0.1:%d/emptyrestart' % self.srv.server_address[1],
            data=data, headers=headers, method=method)
        try:
            with urllib.request.urlopen(req, timeout=5) as response:
                return response.status, json.loads(response.read().decode('utf-8'))
        except urllib.error.HTTPError as exc:
            try:
                return exc.code, json.loads(exc.read().decode('utf-8'))
            finally:
                exc.close()

    def test_get_requires_token(self):
        code, obj = self.request('GET', token=None)
        self.assertEqual(code, 401)
        self.assertFalse(obj['ok'])

    def test_get_returns_real_global(self):
        A.EMPTY_RESTART_ENABLED = False
        code, obj = self.request('GET')
        self.assertEqual(code, 200)
        self.assertIs(obj['enabled'], False)

    def test_post_write_disabled_403(self):
        A.WRITE_ENABLED = False
        code, obj = self.request('POST', {'enabled': False})
        self.assertEqual(code, 403)
        self.assertTrue(A.EMPTY_RESTART_ENABLED)

    def test_post_non_bool_400(self):
        for value in ('false', 0, None, [], {}):
            with self.subTest(value=value):
                code, obj = self.request('POST', {'enabled': value})
                self.assertEqual(code, 400)
                self.assertFalse(obj['ok'])
                self.assertTrue(A.EMPTY_RESTART_ENABLED)

    def test_post_success_persists_and_audits(self):
        code, obj = self.request('POST', {'enabled': False})
        self.assertEqual(code, 200)
        self.assertIs(obj['enabled'], False)
        self.assertFalse(A.EMPTY_RESTART_ENABLED)
        self.assertFalse(A.load_empty_restart_cfg())
        with open(A.AUDIT_PATH, encoding='utf-8') as f:
            self.assertIn('"action": "emptyrestart"', f.read())

    def test_post_save_failure_500_keeps_memory(self):
        A.EMPTY_RESTART_PATH = self.tmp.name
        code, obj = self.request('POST', {'enabled': False})
        self.assertEqual(code, 500)
        self.assertFalse(obj['ok'])
        self.assertTrue(A.EMPTY_RESTART_ENABLED)


if __name__ == '__main__':
    unittest.main()
