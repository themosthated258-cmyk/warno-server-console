import json, os, sys, tempfile, unittest
sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
import warno_agent as A

class TestGuardCfg(unittest.TestCase):
    def setUp(self):
        self.names = {93: 'BMP-2', 537: 'MFRW BM-21-1 [NPLM]'}
        self.tmp = tempfile.TemporaryDirectory()
        self.path = os.path.join(self.tmp.name, 'deck_guard.json')
        self._old = A.GUARD_CFG_PATH
        A.GUARD_CFG_PATH = self.path

    def tearDown(self):
        A.GUARD_CFG_PATH = self._old
        self.tmp.cleanup()

    def test_validate_ok(self):
        ok, err = A.validate_guard_entry({'enabled': True, 'banned': [{'id': 93, 'name': 'BMP-2'}]}, self.names)
        self.assertTrue(ok, err)

    def test_validate_bad_name(self):
        ok, err = A.validate_guard_entry({'enabled': True, 'banned': [{'id': 93, 'name': 'X'}]}, self.names)
        self.assertFalse(ok)

    def test_validate_unknown_id(self):
        ok, _ = A.validate_guard_entry({'enabled': True, 'banned': [{'id': 99999, 'name': 'X'}]}, self.names)
        self.assertFalse(ok)

    def test_validate_dup(self):
        ok, _ = A.validate_guard_entry({'enabled': True, 'banned': [{'id': 93, 'name': 'BMP-2'}] * 2}, self.names)
        self.assertFalse(ok)

    def test_save_load_roundtrip(self):
        cfg = {'warno-server3': {'enabled': True, 'banned': [{'id': 93, 'name': 'BMP-2'}]}}
        A.save_guard_cfg(cfg)
        self.assertEqual(A.load_guard_cfg(), cfg)

    def test_load_missing_defaults_empty(self):
        self.assertEqual(A.load_guard_cfg(), {})

# ============================================================
#  修复环 round 1 追加（I-1 / I-2 / I-3 / I-4）
#  上面 6 个 brief 逐字用例保持原样；下面是质量审查要求的持久化回归：
#    I-1 非 dict 顶层配置（磁盘 [] / null / "x" / 5）不得让 POST 崩成断连
#    I-2 启动逐房加载必须校验通过才覆盖，畸形条目 fail-closed
#    I-3 supervise 自动发现的新房也要吃磁盘配置，且带 meta 门禁
#    I-4 合并保留他房 / 非法 body 磁盘字节不变 / meta 空强制关闭
#  全部走真实函数与真实 HTTP handler，落盘可重跑，不依赖 docker。
# ============================================================

import contextlib
import http.server
import io
import threading
import urllib.error
import urllib.request
from unittest import mock


def _write_raw(path, text):
    with open(path, 'w', encoding='utf-8', newline='\n') as f:
        f.write(text)


def _write_cfg(path, obj):
    _write_raw(path, json.dumps(obj, ensure_ascii=False))


def _read_bytes(path):
    with open(path, 'rb') as f:
        return f.read()


class _TmpGuardBase(unittest.TestCase):
    """临时目录接管 GUARD_CFG_PATH / AUDIT_PATH，绝不碰 DEV 下的真实文件。"""

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.path = os.path.join(self.tmp.name, 'deck_guard.json')
        self._saved = {k: getattr(A, k) for k in
                       ('GUARD_CFG_PATH', 'AUDIT_PATH', 'WRITE_ENABLED')}
        self.addCleanup(self._restore)
        A.GUARD_CFG_PATH = self.path
        A.AUDIT_PATH = os.path.join(self.tmp.name, 'audit.log')
        self.names = A.UNIT_NAMES          # 真实元表（id→str）
        self.good_entry = {'enabled': True,
                           'banned': [{'id': 93, 'name': self.names[93]}]}
        self.other_entry = {'enabled': True,
                            'banned': [{'id': 537, 'name': self.names[537]}]}
        self.default_guard = {'enabled': False, 'banned': []}

    def _restore(self):
        for k, v in self._saved.items():
            setattr(A, k, v)


class TestGuardCfgRobustLoad(_TmpGuardBase):
    """I-1 / M-1：load_guard_cfg 对非 dict 顶层与 OSError 一律回 {}。"""

    def test_load_non_dict_top_level_returns_empty(self):
        for raw in ('[]', 'null', '"x"', '5', 'true', '1.5',
                    '[{"enabled": true, "banned": []}]', '{"a": 1}'):
            with self.subTest(disk=raw):
                _write_raw(self.path, raw)
                cfg = A.load_guard_cfg()
                self.assertIsInstance(cfg, dict)
                if raw != '{"a": 1}':
                    self.assertEqual(cfg, {})

    def test_load_broken_json_returns_empty(self):
        for raw in ('{oops', '', '{"a": }', '\xff\xfe'):
            with self.subTest(disk=raw):
                _write_raw(self.path, raw)
                self.assertEqual(A.load_guard_cfg(), {})

    def test_load_oserror_returns_empty(self):
        # 路径是目录：open() 抛 OSError 子类（Windows PermissionError / Linux IsADirectoryError）
        d = os.path.join(self.tmp.name, 'as_dir')
        os.makedirs(d)
        A.GUARD_CFG_PATH = d
        self.assertEqual(A.load_guard_cfg(), {})
        # 父目录不存在：FileNotFoundError（OSError 子类）
        A.GUARD_CFG_PATH = os.path.join(self.tmp.name, 'nope', 'deck_guard.json')
        self.assertEqual(A.load_guard_cfg(), {})

    def test_load_valid_dict_roundtrip(self):
        cfg = {'warno-server1': self.good_entry}
        _write_cfg(self.path, cfg)
        self.assertEqual(A.load_guard_cfg(), cfg)


class TestGuardCfgStartup(_TmpGuardBase):
    """I-2：真实 main() 启动路径（patch follow/supervise/serve，不触 docker）。"""

    def _run_main(self, containers, disk_cfg=None):
        if disk_cfg is not None:
            _write_cfg(self.path, disk_cfg)
        captured = {}

        def fake_serve(states, bind, port, token, cert='', key=''):
            captured.update(states)

        argv = ['warno_agent.py', '--container'] + list(containers) + ['--token', 't']
        out = io.StringIO()
        with mock.patch.object(sys, 'argv', argv), \
             mock.patch.object(A, 'follow', lambda *a, **k: None), \
             mock.patch.object(A, 'supervise', lambda *a, **k: None), \
             mock.patch.object(A, 'serve', fake_serve), \
             contextlib.redirect_stdout(out):
            rc = A.main()
        self.assertEqual(rc, 0)
        return captured, out.getvalue()

    def test_startup_valid_entry_loaded(self):
        states, _ = self._run_main(['warno-server1', 'warno-server2'],
                                   {'warno-server1': self.good_entry})
        self.assertEqual(states['warno-server1'].guard, self.good_entry)
        self.assertEqual(states['warno-server2'].guard, self.default_guard)

    def test_startup_malformed_entries_fail_closed(self):
        bad_entries = [
            {'enabled': True},                                    # 缺 banned
            {'banned': []},                                       # 缺 enabled
            {'enabled': 'yes', 'banned': []},                     # enabled 非 bool
            {'enabled': 1, 'banned': []},                         # enabled 非 bool
            {'enabled': True, 'banned': 'x'},                     # banned 非 list
            {'enabled': True, 'banned': {'id': 93}},              # banned 非 list
            {'enabled': True, 'banned': None},                    # banned 非 list
            {'enabled': True, 'banned': ['x']},                   # 条目非 dict
            {'enabled': True, 'banned': [{'id': 93}]},            # 条目缺 name
            {'enabled': True, 'banned': [{'id': 93, 'name': 'X'}]},   # 错名
            {'enabled': True, 'banned': [{'id': 99999, 'name': 'X'}]},  # 未知 id
            {'enabled': True, 'banned': [{'id': 93, 'name': self.names[93]}] * 2},  # 重复
            'x', None, [], 5,
        ]
        for entry in bad_entries:
            with self.subTest(entry=entry):
                states, _ = self._run_main(['warno-server1'],
                                           {'warno-server1': entry})
                self.assertEqual(states['warno-server1'].guard, self.default_guard)

    def test_startup_non_dict_disk_cfg_defaults(self):
        for raw in ('[]', 'null', '"x"', '5'):
            with self.subTest(disk=raw):
                _write_raw(self.path, raw)
                states, _ = self._run_main(['warno-server1'])
                self.assertEqual(states['warno-server1'].guard, self.default_guard)

    def test_startup_meta_empty_forces_disabled(self):
        for patch_target in ('DIV_META', 'UNIT_NAMES'):
            with self.subTest(empty=patch_target):
                with mock.patch.object(A, patch_target, {}):
                    states, out = self._run_main(
                        ['warno-server1'], {'warno-server1': self.good_entry})
                self.assertIs(states['warno-server1'].guard['enabled'], False)
                self.assertIn('卡组保安全部强制关闭', out)

    def test_startup_meta_empty_empty_banned_also_disabled(self):
        with mock.patch.object(A, 'DIV_META', {}):
            states, _ = self._run_main(
                ['warno-server1'],
                {'warno-server1': {'enabled': True, 'banned': []}})
        self.assertIs(states['warno-server1'].guard['enabled'], False)

    def test_startup_missing_file_defaults(self):
        states, _ = self._run_main(['warno-server1'])
        self.assertEqual(states['warno-server1'].guard, self.default_guard)


class TestGuardCfgSupervise(_TmpGuardBase):
    """I-3：--auto 自动发现的新房必须加载磁盘配置，语义与启动处一致。"""

    def _run_supervise(self, states, found):
        class _Stop(Exception):
            pass

        def fake_sleep(_seconds):
            raise _Stop()

        out = io.StringIO()
        with mock.patch.object(A, 'discover_containers', return_value=list(found)), \
             mock.patch.object(A, 'follow', lambda *a, **k: None), \
             mock.patch.object(A.time, 'sleep', fake_sleep), \
             contextlib.redirect_stdout(out):
            try:
                A.supervise(states, 'eugensystems/warno', 100, interval=0)
            except _Stop:
                pass
        return out.getvalue()

    def test_supervise_new_room_loads_disk_cfg(self):
        _write_cfg(self.path, {'warno-server9': self.good_entry})
        states = {}
        self._run_supervise(states, ['warno-server9'])
        self.assertIn('warno-server9', states)
        self.assertEqual(states['warno-server9'].guard, self.good_entry)

    def test_supervise_new_room_without_cfg_keeps_default(self):
        _write_cfg(self.path, {'warno-server1': self.good_entry})
        states = {}
        self._run_supervise(states, ['warno-server9'])
        self.assertEqual(states['warno-server9'].guard, self.default_guard)

    def test_supervise_new_room_malformed_fail_closed(self):
        for entry in ({'enabled': True}, {'enabled': 'yes', 'banned': []},
                      {'enabled': True, 'banned': 'x'},
                      {'enabled': True, 'banned': [{'id': 93, 'name': 'X'}]},
                      'x', None, []):
            with self.subTest(entry=entry):
                _write_cfg(self.path, {'warno-server9': entry})
                states = {}
                self._run_supervise(states, ['warno-server9'])
                self.assertEqual(states['warno-server9'].guard, self.default_guard)

    def test_supervise_new_room_non_dict_disk_cfg(self):
        for raw in ('[]', 'null', '"x"', '5'):
            with self.subTest(disk=raw):
                _write_raw(self.path, raw)
                states = {}
                self._run_supervise(states, ['warno-server9'])
                self.assertEqual(states['warno-server9'].guard, self.default_guard)

    def test_supervise_meta_empty_forces_disabled(self):
        _write_cfg(self.path, {'warno-server9': self.good_entry})
        for patch_target in ('DIV_META', 'UNIT_NAMES'):
            with self.subTest(empty=patch_target):
                states = {}
                with mock.patch.object(A, patch_target, {}):
                    out = self._run_supervise(states, ['warno-server9'])
                self.assertIs(states['warno-server9'].guard['enabled'], False)
                self.assertIn('卡组保安全部强制关闭', out)

    def test_supervise_does_not_clobber_existing_room(self):
        # 已在内存里的房间（例如刚被 POST 改过）不因每轮扫描被磁盘旧值覆盖
        _write_cfg(self.path, {'warno-server1': self.other_entry})
        st = A.State('warno-server1')
        st.guard = self.good_entry
        states = {'warno-server1': st}
        self._run_supervise(states, ['warno-server1'])
        self.assertEqual(st.guard, self.good_entry)


class _QuietHandler(A.Handler):
    """真实 Handler，只把每条请求的打印静音，免得测试输出被刷屏。"""

    def log_message(self, fmt, *args):
        pass


class TestGuardCfgHTTP(_TmpGuardBase):
    """I-1 / I-4：真实 ThreadingHTTPServer + 真实 Handler，端到端打 HTTP。"""

    def setUp(self):
        super().setUp()
        A.WRITE_ENABLED = True
        self.states = {'warno-server1': A.State('warno-server1'),
                       'warno-server2': A.State('warno-server2')}
        _QuietHandler.states = self.states
        _QuietHandler.token = 'test-token'
        self.srv = http.server.ThreadingHTTPServer(('127.0.0.1', 0), _QuietHandler)
        self.port = self.srv.server_address[1]
        self.thread = threading.Thread(target=self.srv.serve_forever, daemon=True)
        self.thread.start()
        self.addCleanup(self._stop_server)

    def _stop_server(self):
        self.srv.shutdown()
        self.srv.server_close()
        self.thread.join(timeout=5)

    def _request(self, method, path, body=None, raw=None, token='test-token'):
        url = 'http://127.0.0.1:%d%s' % (self.port, path)
        if raw is not None:
            data = raw.encode('utf-8') if isinstance(raw, str) else raw
        elif body is not None:
            data = json.dumps(body, ensure_ascii=False).encode('utf-8')
        else:
            data = None
        headers = {'Content-Type': 'application/json'}
        if token is not None:
            headers['X-Agent-Token'] = token
        req = urllib.request.Request(url, data=data, headers=headers, method=method)
        try:
            with urllib.request.urlopen(req, timeout=5) as r:
                return r.status, json.loads(r.read().decode('utf-8'))
        except urllib.error.HTTPError as e:
            try:
                return e.code, json.loads(e.read().decode('utf-8'))
            finally:
                e.close()      # 不关会留 ResourceWarning

    def _post(self, room='warno-server1', entry=None, **extra):
        body = {'container': room}
        body.update(self.good_entry if entry is None else entry)
        body.update(extra)
        return self._request('POST', '/deckguard', body=body)

    # ---- I-1：请求体顶层非 dict → 400 JSON，磁盘字节不变 ----
    def test_post_non_dict_body_400_disk_unchanged(self):
        _write_cfg(self.path, {'warno-server2': self.other_entry})
        before = _read_bytes(self.path)
        for raw in ('[]', 'null', '"x"', '5', 'true', '[1, 2]'):
            with self.subTest(body=raw):
                code, obj = self._request('POST', '/deckguard', raw=raw)
                self.assertEqual(code, 400)
                self.assertIs(obj['ok'], False)
                self.assertTrue(obj.get('error'))
                self.assertEqual(_read_bytes(self.path), before)
        self.assertFalse(os.path.exists(self.path + '.bak'))
        self.assertEqual(self.states['warno-server1'].guard, self.default_guard)

    # ---- I-1：磁盘配置顶层非 dict → POST 仍回 JSON（修前是 TypeError 断连）----
    def test_post_with_non_dict_disk_cfg_returns_json(self):
        for raw in ('[]', 'null', '"x"', '5'):
            with self.subTest(disk=raw):
                _write_raw(self.path, raw)
                code, obj = self._post()
                self.assertEqual(code, 200)
                self.assertIs(obj['ok'], True)
                self.assertEqual(A.load_guard_cfg(), {'warno-server1': self.good_entry})
                self.assertEqual(self.states['warno-server1'].guard, self.good_entry)

    # ---- I-4：非法 body 一律 400，磁盘字节不变、内存不变 ----
    def test_post_invalid_bodies_400_disk_unchanged(self):
        _write_cfg(self.path, {'warno-server2': self.other_entry})
        before = _read_bytes(self.path)
        bad_bodies = [
            {'container': 'warno-server1', 'enabled': True,
             'banned': [{'id': 93, 'name': 'X'}]},                       # 错名
            {'container': 'warno-server1', 'enabled': True,
             'banned': [{'id': 99999, 'name': 'X'}]},                    # 未知 id
            {'container': 'warno-server1', 'enabled': True,
             'banned': [{'id': 93, 'name': self.names[93]}] * 2},        # 重复 id
            {'container': 'warno-server1', 'enabled': 'yes', 'banned': []},
            {'container': 'warno-server1', 'banned': []},                # 缺 enabled
            {'container': 'warno-server1', 'enabled': True, 'banned': 'x'},
            {'container': 'warno-server1', 'enabled': True},             # 缺 banned
            {'container': 'warno-server1', 'enabled': True, 'banned': ['x']},
            {'container': 'warno-server9', 'enabled': True, 'banned': []},   # 未知房
            {'enabled': True, 'banned': []},                             # 缺 container
        ]
        for body in bad_bodies:
            with self.subTest(body=body):
                code, obj = self._request('POST', '/deckguard', body=body)
                self.assertEqual(code, 400)
                self.assertIs(obj['ok'], False)
                self.assertTrue(obj.get('error'))
                self.assertEqual(_read_bytes(self.path), before)
                self.assertEqual(self.states['warno-server1'].guard, self.default_guard)
        self.assertFalse(os.path.exists(self.path + '.bak'))

    # ---- I-4：合并只动这一房，他房配置原样保留 ----
    def test_post_merge_preserves_other_rooms(self):
        _write_cfg(self.path, {'warno-server2': self.other_entry})
        # 模拟启动时已把 server2 的配置加载进内存（GET 读的是内存）
        self.states['warno-server2'].guard = json.loads(json.dumps(self.other_entry))
        code, obj = self._post()
        self.assertEqual(code, 200)
        self.assertIs(obj['ok'], True)
        self.assertEqual(A.load_guard_cfg(),
                         {'warno-server2': self.other_entry,
                          'warno-server1': self.good_entry})
        code, obj = self._request('GET', '/deckguard')
        self.assertEqual(code, 200)
        self.assertEqual(obj['config'],
                         {'warno-server1': self.good_entry,
                          'warno-server2': self.other_entry})

    def test_post_success_persists_memory_and_audit(self):
        code, obj = self._post()
        self.assertEqual(code, 200)
        self.assertIs(obj['ok'], True)
        self.assertEqual(json.loads(_read_bytes(self.path).decode('utf-8')),
                         {'warno-server1': self.good_entry})
        self.assertEqual(self.states['warno-server1'].guard, self.good_entry)
        code, obj = self._request('GET', '/deckguard')
        self.assertEqual(obj['config']['warno-server1'], self.good_entry)
        with open(A.AUDIT_PATH, encoding='utf-8') as f:
            rows = [json.loads(l) for l in f if l.strip()]
        self.assertEqual(len(rows), 1)
        self.assertEqual(rows[0]['action'], 'deckguard')
        self.assertEqual(rows[0]['room'], 'warno-server1')
        self.assertIs(rows[0]['enabled'], True)
        self.assertEqual(rows[0]['banned'], self.good_entry['banned'])
        # 第二次成功保存留下 .bak
        self._post(entry={'enabled': False, 'banned': []})
        self.assertTrue(os.path.exists(self.path + '.bak'))

    def test_get_deckguard_requires_token(self):
        code, obj = self._request('GET', '/deckguard', token=None)
        self.assertEqual(code, 401)
        self.assertIs(obj['ok'], False)

    def test_post_write_disabled_403_disk_unchanged(self):
        _write_cfg(self.path, {'warno-server2': self.other_entry})
        before = _read_bytes(self.path)
        A.WRITE_ENABLED = False
        code, obj = self._post()
        self.assertEqual(code, 403)
        self.assertIs(obj['ok'], False)
        self.assertEqual(_read_bytes(self.path), before)
        self.assertEqual(self.states['warno-server1'].guard, self.default_guard)

    def test_post_save_failure_500_keeps_memory(self):
        # 落盘失败（路径是目录 → write_text_atomic 失败）：500 JSON，且不更新内存
        d = os.path.join(self.tmp.name, 'cfg_as_dir')
        os.makedirs(d)
        A.GUARD_CFG_PATH = d
        code, obj = self._post()
        self.assertEqual(code, 500)
        self.assertIs(obj['ok'], False)
        self.assertIn('保存 deck_guard.json 失败', obj['error'])
        self.assertEqual(self.states['warno-server1'].guard, self.default_guard)


if __name__ == '__main__':
    unittest.main()