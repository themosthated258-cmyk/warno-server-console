# -*- coding: utf-8 -*-
"""并发回归：自动发现线程增删 states 时，/states 与 /health 不得抛
RuntimeError: dictionary changed size during iteration。

模拟 VPS1 启动首秒：supervise 线程不断向 states 写入新容器（同时删旧键），
warno-web 0.5 秒轮询 /states 与 /health。
"""

import json
import os
import sys
import threading
import time
import unittest
import urllib.request

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
if ROOT not in sys.path:
    sys.path.insert(0, ROOT)

import agent.warno_agent as ag


class _QuietHandler(ag.Handler):
    """静音请求日志，避免测试输出刷屏；/health 的 docker 探测走缓存。"""

    def log_message(self, fmt, *args):
        pass


class _RecordingServer(ag.TLSThreadingHTTPServer):
    """把处理线程里的异常收集起来，由测试断言为 0。"""

    def __init__(self, *args, **kwargs):
        super().__init__(*args, **kwargs)
        self.errors = []

    def handle_error(self, request, client_address):
        self.errors.append(sys.exc_info()[1])


class TestStatesConcurrentIteration(unittest.TestCase):
    def setUp(self):
        self.states = {}
        self._old_states = _QuietHandler.states
        self._old_token = _QuietHandler.token
        self._old_cache = _QuietHandler._docker_cache
        _QuietHandler.states = self.states
        _QuietHandler.token = None
        _QuietHandler._docker_cache = [time.time(), "test"]

        self.srv = _RecordingServer(("127.0.0.1", 0), _QuietHandler)
        self.port = self.srv.server_address[1]
        self.srv_thread = threading.Thread(target=self.srv.serve_forever, daemon=True)
        self.srv_thread.start()

    def tearDown(self):
        self.srv.shutdown()
        self.srv.server_close()
        self.srv_thread.join(timeout=5)
        _QuietHandler.states = self._old_states
        _QuietHandler.token = self._old_token
        _QuietHandler._docker_cache = self._old_cache

    def _fetch(self, path):
        url = "http://127.0.0.1:%d%s" % (self.port, path)
        with urllib.request.urlopen(url, timeout=10) as r:
            self.assertEqual(r.status, 200)
            return json.loads(r.read().decode("utf-8"))

    def test_concurrent_add_delete_with_states_and_health(self):
        stop = threading.Event()
        errors = []
        counts = {"/states": 0, "/health": 0}
        counts_lock = threading.Lock()
        target_per_reader = 40

        def writer(idx):
            # 每个写线程不断插入新键并删除旧键（有界），持续制造 dict 增删与重哈希
            seq = 0
            own = []
            try:
                while not stop.is_set():
                    key = "w%d-k%d" % (idx, seq)
                    seq += 1
                    self.states[key] = ag.State(key)
                    own.append(key)
                    while len(own) > 16:
                        self.states.pop(own.pop(0), None)
            except BaseException as e:  # noqa: BLE001 - 收集线程里的任何异常
                errors.append(("writer", repr(e)))

        def reader(path):
            try:
                for _ in range(target_per_reader):
                    data = self._fetch(path)
                    if path == "/states":
                        self.assertTrue(data.get("ok"))
                        self.assertIsInstance(data.get("containers"), dict)
                        self.assertTrue(data.get("deckguard", {}).get("ok"))
                    else:
                        self.assertTrue(data.get("ok"))
                        self.assertEqual(data.get("agent"), ag.VERSION)
                        self.assertIsInstance(data.get("containers"), dict)
                    with counts_lock:
                        counts[path] += 1
            except BaseException as e:  # noqa: BLE001
                errors.append((path, repr(e)))

        # 2 个写线程持续增删，2 个读线程高频打 /states，2 个打 /health
        writers = [threading.Thread(target=writer, args=(i,), daemon=True)
                   for i in range(2)]
        readers = [threading.Thread(target=reader, args=(p,), daemon=True)
                   for p in ("/states", "/health", "/states", "/health")]
        for t in writers + readers:
            t.start()
        for t in readers:
            t.join(timeout=20)
        stop.set()
        for t in writers:
            t.join(timeout=5)

        runtime_errors = [e for e in errors if "RuntimeError" in e[1]]
        server_runtime = [e for e in self.srv.errors
                          if isinstance(e, RuntimeError)]
        self.assertEqual(runtime_errors, [],
                         "客户端侧出现 RuntimeError: %r" % runtime_errors)
        self.assertEqual(server_runtime, [],
                         "服务端出现 RuntimeError: %r" % server_runtime)
        # 任何错误都不允许（包括 KeyError / 连接中断）
        self.assertEqual(errors, [], "并发请求出现异常: %r" % (errors,))
        self.assertEqual(self.srv.errors, [],
                         "服务端处理线程出现异常: %r" % (self.srv.errors,))
        self.assertEqual(counts["/states"], target_per_reader * 2)
        self.assertEqual(counts["/health"], target_per_reader * 2)


if __name__ == "__main__":
    unittest.main()
