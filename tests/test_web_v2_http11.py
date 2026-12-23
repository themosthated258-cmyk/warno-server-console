# -*- coding: utf-8 -*-
"""v0.3.4 HTTP/1.1 Keep-Alive 真实回环集成测试。

验证同一 TCP 连接连续 5 个请求复用同一 socket（含 304 / 404 / 图片 200），
以及 SSE 使用 Connection: close 且断连后不阻塞后续连接。
"""
import http.client
import json
import os
import socket
import sys
import tempfile
import time
import unittest
from unittest import mock

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
if ROOT not in sys.path:
    sys.path.insert(0, ROOT)

from web import warno_web as W


def _free_port():
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    port = s.getsockname()[1]
    s.close()
    return port


class TestHTTP11KeepAlive(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.static = os.path.join(self.tmp.name, "static")
        self.images = os.path.join(self.tmp.name, "images")
        os.makedirs(os.path.join(self.images, "units"), exist_ok=True)
        os.makedirs(self.static, exist_ok=True)
        with open(os.path.join(self.static, "index.html"), "w", encoding="utf-8") as f:
            f.write("<html>WARNO</html>")
        with open(os.path.join(self.images, "units", "icon.webp"), "wb") as f:
            f.write(b"RIFF\x20\x00\x00\x00WEBPVP8 test-image-bytes")
        self.store = W.Store()
        self.port = _free_port()
        self._hb = mock.patch.object(W, "HEARTBEAT_S", 0.05)
        self._hb.start()
        self.addCleanup(self._hb.stop)
        self.httpd, _thread = W.serve(
            self.store, self.port, static_dir=self.static,
            images_dir=self.images,
        )

    def tearDown(self):
        self.httpd.shutdown()
        self.httpd.server_close()
        self.tmp.cleanup()

    def test_five_requests_on_same_tcp_connection(self):
        conn = http.client.HTTPConnection("127.0.0.1", self.port, timeout=5)
        self.addCleanup(conn.close)

        def req(method, path, headers=None):
            conn.request(method, path, headers=headers or {})
            r = conn.getresponse()
            body = r.read()
            return r, body

        # 1) /api/health
        r1, b1 = req("GET", "/api/health")
        self.assertEqual(r1.status, 200)
        self.assertEqual(r1.version, 11)       # HTTP/1.1
        self.assertTrue(json.loads(b1.decode("utf-8"))["ok"])
        sock1 = conn.sock
        self.assertIsNotNone(sock1)
        fd1 = sock1.fileno()

        # 2) GET /images/... 200
        r2, b2 = req("GET", "/images/units/icon.webp")
        self.assertEqual(r2.status, 200)
        self.assertEqual(b2, b"RIFF\x20\x00\x00\x00WEBPVP8 test-image-bytes")
        self.assertIn("immutable", r2.getheader("Cache-Control") or "")
        self.assertEqual(r2.getheader("Access-Control-Allow-Origin"), "*")
        etag = r2.getheader("ETag")
        self.assertTrue(etag)
        self.assertIs(conn.sock, sock1)

        # 3) 带 If-None-Match 的 304（必须显式 Content-Length: 0）
        r3, b3 = req("GET", "/images/units/icon.webp", {"If-None-Match": etag})
        self.assertEqual(r3.status, 304)
        self.assertEqual(b3, b"")
        self.assertEqual(r3.getheader("Content-Length"), "0")
        self.assertIs(conn.sock, sock1)

        # 4) 404
        r4, b4 = req("GET", "/api/does-not-exist")
        self.assertEqual(r4.status, 404)
        self.assertFalse(json.loads(b4.decode("utf-8"))["ok"])
        self.assertEqual(int(r4.getheader("Content-Length")), len(b4))
        self.assertIs(conn.sock, sock1)

        # 5) 再次 /api/health
        r5, b5 = req("GET", "/api/health")
        self.assertEqual(r5.status, 200)
        self.assertTrue(json.loads(b5.decode("utf-8"))["ok"])
        self.assertIs(conn.sock, sock1)
        self.assertEqual(conn.sock.fileno(), fd1)

    def test_sse_disconnect_does_not_block_followup_connections(self):
        # SSE 必须带 Connection: close，且首包立即到达
        sse = http.client.HTTPConnection("127.0.0.1", self.port, timeout=5)
        sse.request("GET", "/api/events")
        r = sse.getresponse()
        self.assertEqual(r.status, 200)
        self.assertIn("text/event-stream", r.getheader("Content-Type") or "")
        self.assertEqual((r.getheader("Connection") or "").lower(), "close")
        line = r.fp.readline()
        self.assertTrue(line.startswith(b": connected"), line)

        # SSE 仍保持打开时，另一条连接可正常拿到响应
        c2 = http.client.HTTPConnection("127.0.0.1", self.port, timeout=5)
        t0 = time.time()
        c2.request("GET", "/api/health")
        r2 = c2.getresponse()
        b2 = r2.read()
        self.assertEqual(r2.status, 200)
        self.assertTrue(json.loads(b2.decode("utf-8"))["ok"])
        self.assertLess(time.time() - t0, 2.0)
        c2.close()

        # 客户端强制断开 SSE 后，后续新连接仍立即可用
        r.close()
        sse.close()
        c3 = http.client.HTTPConnection("127.0.0.1", self.port, timeout=5)
        t0 = time.time()
        c3.request("GET", "/api/health")
        r3 = c3.getresponse()
        b3 = r3.read()
        self.assertEqual(r3.status, 200)
        self.assertTrue(json.loads(b3.decode("utf-8"))["ok"])
        self.assertLess(time.time() - t0, 2.0)
        c3.close()

        # SSE 计数最终回收（不泄漏连接槽位）
        cls = self.httpd.RequestHandlerClass
        deadline = time.time() + 2.0
        while time.time() < deadline and cls._sse_total != 0:
            time.sleep(0.02)
        self.assertEqual(cls._sse_total, 0)

    def test_protocol_version_declared(self):
        self.assertEqual(W.VERSION, "0.3.5")
        self.assertEqual(W.Handler.protocol_version, "HTTP/1.1")


if __name__ == "__main__":
    unittest.main()
