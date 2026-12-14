import contextlib, io, json, os, shutil, sys, tempfile, threading, unittest
sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
import warno_agent as A

META = A.load_meta(os.path.join(os.path.dirname(os.path.abspath(__file__)), '..', 'divisions_meta.json'))
# 元表外的师号（STRAT 场景）。r217301 起 453 已是真实可玩师，改用当前最大师号 +1。
STRAT_DIV = max(META) + 1
NAMES = A.load_unit_names(os.path.join(os.path.dirname(os.path.abspath(__file__)), '..', 'unit_names.json'))

def code391():
    return A.serialize_deck({'version': 3, 'modded': 0, 'division': 391,
                             'cards': [{'xp': 1, 'uid': 2927, 'tid': 93}, {'xp': 0, 'uid': 200, 'tid': 0}],
                             'xpW': 0, 'unitW': 12, 'tail': '000010'})

class TestWiring(unittest.TestCase):
    def st(self):
        st = A.State('warno-server3')
        st.guard = {'enabled': True, 'banned': [{'id': 93, 'name': 'BMP-2'}]}
        return st

    def test_push_when_enabled(self):
        st = self.st()
        act, nc = A.maybe_guard(st, '1', code391(), META, NAMES)
        self.assertEqual(act, 'push')
        self.assertEqual(len(A.parse_deck(nc)['cards']), 1)

    def test_no_push_when_disabled(self):
        st = self.st(); st.guard['enabled'] = False
        act, nc = A.maybe_guard(st, '1', code391(), META, NAMES)
        self.assertEqual(act, 'off')

    def test_no_push_during_backfill(self):
        st = self.st(); st.suppress_events = True
        act, _ = A.maybe_guard(st, '1', code391(), META, NAMES)
        self.assertEqual(act, 'backfill')

    def test_loop_prevention(self):
        st = self.st()
        act, nc = A.maybe_guard(st, '1', code391(), META, NAMES)
        st.last_pushed['1'] = nc
        act2, _ = A.maybe_guard(st, '1', nc, META, NAMES)
        self.assertEqual(act2, 'loop')

    def test_strat_skip(self):
        st = self.st()
        c = A.serialize_deck({'version': 3, 'modded': 0, 'division': STRAT_DIV,
                              'cards': [{'xp': 0, 'uid': 537, 'tid': 0}], 'xpW': 0, 'unitW': 12, 'tail': '000010'})
        act, _ = A.maybe_guard(st, '1', c, META, NAMES)
        self.assertEqual(act, 'skip_strat')
        self.assertEqual(st.guard_stats['skip_strat'], 1)

# ============================================================
# 修复环 round 1（审查测试缺口-2）：落盘的端到端集成测试。
# 链路 parse_line → maybe_guard → command → audit → last_pushed，
# FakeLink 注入代替真 RCON；audit 重定向到临时目录，测完恢复现场。
# ============================================================

def deck_line(pid, code):
    """构造一条真实的 client_var / PlayerDeckContent 日志行。"""
    return 'Client %s variable PlayerDeckContent set to "%s"' % (pid, code)


def code_complex():
    """可玩师 391 + 删 1 留 1 + 复杂尾部位串 → degrade_complex。"""
    return A.serialize_deck({'version': 3, 'modded': 0, 'division': 391,
                             'cards': [{'xp': 1, 'uid': 2927, 'tid': 93}, {'xp': 0, 'uid': 200, 'tid': 0}],
                             'xpW': 0, 'unitW': 12, 'tail': '00001011'})


def code_emptied():
    """可玩师 391 + 唯一卡被禁 → 清空 → degrade_emptied。"""
    return A.serialize_deck({'version': 3, 'modded': 0, 'division': 391,
                             'cards': [{'xp': 1, 'uid': 2927, 'tid': 93}],
                             'xpW': 0, 'unitW': 12, 'tail': '000010'})


BAD_CODE = '%%not-base64%%'   # b64decode 必抛异常 → skip_invalid


class FakeLink:
    """RconLink 替身：只记录命令、返回固定响应，不碰真网络。"""

    def __init__(self, resp='OK'):
        self.commands = []
        self.resp = resp

    def command(self, cmd, timeout=2.0):
        self.commands.append(cmd)
        return self.resp


class GuardE2EBase(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.mkdtemp(prefix='guard_wiring_')
        self._old_audit = A.AUDIT_PATH
        A.AUDIT_PATH = os.path.join(self.tmp, 'audit.log')
        self.st = A.State('warno-server3')
        self.st.guard = {'enabled': True, 'banned': [{'id': 93, 'name': 'BMP-2'}]}
        self.link = FakeLink()
        self.st.rcon_link = self.link

    def tearDown(self):
        A.AUDIT_PATH = self._old_audit
        shutil.rmtree(self.tmp, ignore_errors=True)

    def parse(self, line):
        with contextlib.redirect_stdout(io.StringIO()):
            return A.parse_line(self.st, line)

    def audits(self):
        if not os.path.exists(A.AUDIT_PATH):
            return []
        with open(A.AUDIT_PATH, encoding='utf-8') as f:
            return [json.loads(x) for x in f if x.strip()]


class TestHookChain(GuardE2EBase):
    """parse_line → maybe_guard → command → audit → last_pushed 全链路。"""

    def test_realtime_push_exactly_one_setpvar(self):
        code = code391()
        kind = self.parse(deck_line('7', code))
        self.assertEqual(kind, 'client_var')
        # 恰好 1 条 setpvar，内容是被过滤后的新码
        expect_nc = A.guard_filter(code, {93}, None, NAMES)['newCode']
        self.assertEqual(self.link.commands, ['setpvar 7 PlayerDeckContent %s' % expect_nc])
        self.assertEqual(A.parse_deck(expect_nc)['cards'], [{'xp': 0, 'uid': 200, 'tid': 0}])
        # last_pushed / stats / 玩家状态
        self.assertEqual(self.st.last_pushed['7'], expect_nc)
        self.assertEqual(self.st.guard_stats['push'], 1)
        p = self.st.players['7']
        self.assertEqual(p['deck'], code)
        self.assertEqual(p['deck_len'], len(code))
        self.assertEqual(p['coalition'], META[391]['coal'])
        # 审计：恰 1 条 guard_push，removed 明细与 resp 齐全
        pushes = [r for r in self.audits() if r['action'] == 'guard_push']
        self.assertEqual(len(pushes), 1)
        self.assertEqual(pushes[0]['room'], 'warno-server3')
        self.assertEqual(pushes[0]['player'], '7')
        self.assertEqual(pushes[0]['resp'], 'OK')
        self.assertEqual(len(pushes[0]['removed']), 1)
        self.assertEqual(pushes[0]['removed'][0]['tid'], 93)

    def test_echo_loop_no_second_push(self):
        self.parse(deck_line('7', code391()))
        nc = self.st.last_pushed['7']
        kind = self.parse(deck_line('7', nc))   # 服务器回声：再解析回推码
        self.assertEqual(kind, 'client_var')
        self.assertEqual(len(self.link.commands), 1)          # 不二次推
        self.assertEqual(self.st.guard_stats['push'], 1)
        self.assertEqual(len([r for r in self.audits() if r['action'] == 'guard_push']), 1)

    def test_backfill_suppress_zero_push(self):
        self.st.suppress_events = True
        kind = self.parse(deck_line('7', code391()))
        self.assertEqual(kind, 'client_var')
        self.assertEqual(self.link.commands, [])              # 回扫零推
        self.assertEqual(self.st.guard_stats['push'], 0)
        self.assertEqual(self.st.last_pushed, {})
        self.assertEqual(self.audits(), [])
        # 状态重建不受回扫影响：coalition 照样恢复
        self.assertEqual(self.st.players['7']['coalition'], META[391]['coal'])

    def test_backfill_historical_zero_push(self):
        self.st.historical = True
        self.parse(deck_line('7', code391()))
        self.assertEqual(self.link.commands, [])
        self.assertEqual(self.st.guard_stats['push'], 0)
        self.assertEqual(self.audits(), [])

    def test_bad_code_does_not_crash(self):
        kind = self.parse(deck_line('7', BAD_CODE))
        self.assertEqual(kind, 'client_var')                  # 坏码不拖垮解析
        self.assertEqual(self.link.commands, [])
        p = self.st.players['7']
        self.assertEqual(p['deck'], BAD_CODE)
        self.assertIsNone(p['coalition'])
        self.assertEqual(self.st.guard_stats, {'push': 0, 'degrade': 0, 'skip_strat': 0})
        self.assertIn('guard_skip_invalid', [r['action'] for r in self.audits()])

    def test_enabled_but_no_link_no_crash(self):
        self.st.rcon_link = None                              # poller 未起
        kind = self.parse(deck_line('7', code391()))
        self.assertEqual(kind, 'client_var')
        self.assertEqual(self.st.guard_stats['push'], 1)      # 决策计数照常
        self.assertEqual(self.st.last_pushed, {})             # 未推不记
        self.assertEqual([r for r in self.audits() if r['action'] == 'guard_push'], [])


class TestDegradeTriState(GuardE2EBase):
    """降级三态：返 None 不推 + stats 计数 + 审计留痕（纯逻辑与集成链各验一遍）。"""

    def check_state(self, code, act, stat_key=None):
        # 纯逻辑：返回 (act, None)
        st2 = A.State('warno-server3')
        st2.guard = {'enabled': True, 'banned': [{'id': 93, 'name': 'BMP-2'}]}
        a, nc = A.maybe_guard(st2, '7', code, META, NAMES)
        self.assertEqual(a, act)
        self.assertIsNone(nc)
        if stat_key:
            self.assertEqual(st2.guard_stats[stat_key], 1)
        else:
            self.assertEqual(st2.guard_stats, {'push': 0, 'degrade': 0, 'skip_strat': 0})
        # 集成链：parse_line 走完整钩子，零回推 + 审计
        kind = self.parse(deck_line('7', code))
        self.assertEqual(kind, 'client_var')
        self.assertEqual(self.link.commands, [])
        self.assertEqual(self.st.last_pushed, {})
        self.assertIn('guard_' + act, [r['action'] for r in self.audits()])
        if stat_key:
            self.assertEqual(self.st.guard_stats[stat_key], 1)
            self.assertEqual(self.st.guard_stats['push'], 0)
        else:
            self.assertEqual(self.st.guard_stats, {'push': 0, 'degrade': 0, 'skip_strat': 0})

    def test_degrade_complex(self):
        self.check_state(code_complex(), 'degrade_complex', 'degrade')

    def test_degrade_emptied(self):
        self.check_state(code_emptied(), 'degrade_emptied', 'degrade')

    def test_skip_invalid(self):
        self.check_state(BAD_CODE, 'skip_invalid')


class TestRconLinkCmdLock(unittest.TestCase):
    """审查 Important-1：command 的整个 send+recv 事务必须在 _cmd_lock 内。"""

    def test_command_holds_lock_during_transaction(self):
        link = A.RconLink(9999, 'pw')
        self.assertIsInstance(link._cmd_lock, type(threading.Lock()))
        seen = []

        class FakeSock:
            def sendall(self, data):
                seen.append(('send', link._cmd_lock.locked()))

        link.sock = FakeSock()
        orig_recv = A._rcon_recv

        def fake_recv(sock, timeout):
            seen.append(('recv', link._cmd_lock.locked()))
            if sum(1 for k, _ in seen if k == 'recv') == 1:
                return (link.rid, A.RCON_RESP, 'OK')
            return None

        A._rcon_recv = fake_recv
        try:
            out = link.command('display_all_clients')
        finally:
            A._rcon_recv = orig_recv
        self.assertEqual(out, 'OK')
        self.assertTrue(seen)
        self.assertTrue(all(flag for _, flag in seen))        # 事务全程持锁
        self.assertFalse(link._cmd_lock.locked())             # 结束释锁


if __name__ == '__main__':
    unittest.main()
