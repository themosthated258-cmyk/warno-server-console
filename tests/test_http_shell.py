import json
import os
import sys
import threading
import unittest
from http.server import ThreadingHTTPServer

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
import backend as B


class StubCtl:
    def paste_check(self, code):
        if not code or len(code) < 8:
            raise ValueError('卡组码数据不完整。')
        return {'ok': True, 'cards': []}

    def stop(self):
        pass


class TestHttpShell(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        B._Handler.api = B.Api(StubCtl())
        cls.srv = ThreadingHTTPServer(('127.0.0.1', 0), B._Handler)
        cls.port = cls.srv.server_address[1]
        threading.Thread(target=cls.srv.serve_forever, daemon=True).start()

    @classmethod
    def tearDownClass(cls):
        cls.srv.shutdown()

    def req(self, method, path, body=None):
        import urllib.request
        data = json.dumps(body).encode() if body is not None else None
        r = urllib.request.Request('http://127.0.0.1:%d%s' % (self.port, path),
                                   data=data, method=method,
                                   headers={'Content-Type': 'application/json'})
        try:
            with urllib.request.urlopen(r, timeout=5) as resp:
                return resp.status, json.loads(resp.read() or b'{}')
        except urllib.error.HTTPError as e:
            return e.code, json.loads(e.read() or b'{}')

    def test_api_roundtrip(self):
        code, j = self.req('POST', '/api/paste_check', ['FgTphQGvSAABFsAA'])
        self.assertEqual(code, 200)
        self.assertTrue(j['ok'])

    def test_api_error_propagates(self):
        code, j = self.req('POST', '/api/paste_check', [''])
        self.assertEqual(code, 500)
        self.assertIn('error', j)

    def test_unknown_method_404(self):
        code, _ = self.req('POST', '/api/nope', [])
        self.assertEqual(code, 404)

    def test_private_method_404(self):
        code, _ = self.req('POST', '/api/_ctl', [])
        self.assertEqual(code, 404)

    def test_get_is_never_served(self):
        # 旧网页前端已删除：任何 GET（包括路径穿越）都只回 404
        for path in ('/', '/index.html', '/../backend.py'):
            code, _ = self.req('GET', path)
            self.assertEqual(code, 404, path)

    def test_heartbeat_is_gone(self):
        code, _ = self.req('POST', '/api/heartbeat', [])
        self.assertEqual(code, 404)


if __name__ == '__main__':
    unittest.main()

class TestSelfCheck(unittest.TestCase):
    def test_rss_mb_positive_on_windows(self):
        v = B._self_rss_mb()
        self.assertIsInstance(v, float)
        self.assertGreater(v, 0)

    def test_api_selfcheck_delegates(self):
        class Stub2(StubCtl):
            def selfcheck(self):
                return {"ts": 1, "items": [{"key": "accept", "name": "x", "status": "ok", "detail": "1 ms", "fix": ""}]}
        api = B.Api(Stub2())
        r = api.selfcheck()
        self.assertEqual(r["items"][0]["status"], "ok")
