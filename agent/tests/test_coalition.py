import contextlib, io, json, os, shutil, sys, tempfile, threading, unittest
import urllib.request
from http.server import ThreadingHTTPServer
sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
import warno_agent as A

# DIV_META 模块级已加载（warno_agent.py 尾部 try/load_meta）；此处再显式加载一份
# 供断言用，与 Task3 测试头一致。若模块级加载失败置空，这里直接失败暴露问题。
META = A.load_meta(os.path.join(os.path.dirname(os.path.abspath(__file__)), '..', 'divisions_meta.json'))
# 元表外的师号（STRAT 场景）。r217301 起 453 已是真实可玩师，不能再当未知师用；
# 取当前最大师号 +1，保证落在 9-bit 师号范围内且不在元表里。
STRAT_DIV = max(META) + 1

JOIN = 'Client added in session (EugNetId : %s, UserSessionId : 1, socket : 1, IP : 1.2.3.4:1)'
BAD_CODE = '%%not-base64%%'


def deck_code(div, modded=0, cards=None, tail='000010'):
    return A.serialize_deck({'version': 3, 'modded': modded, 'division': div,
                             'cards': cards if cards is not None else [{'xp': 0, 'uid': 200, 'tid': 0}],
                             'xpW': 0, 'unitW': 12, 'tail': tail})


def deck_line(pid, code):
    return 'Client %s variable PlayerDeckContent set to "%s"' % (pid, code)


def join_and_deck(st, pid, code):
    A.parse_line(st, JOIN % pid)
    return A.parse_line(st, deck_line(pid, code))


# ============================================================
# brief Step 1 的两项测试（逐字采用，仅 RoomState→State，前任务裁决）
# ============================================================

class TestCoalition(unittest.TestCase):
    def test_join_then_deck_sets_coalition(self):
        st = A.State('warno-server1')
        A.parse_line(st, 'Client added in session (EugNetId : 77, UserSessionId : 1, socket : 1, IP : 1.2.3.4:1)')
        code = A.serialize_deck({'version': 3, 'modded': 0, 'division': 20,
                                 'cards': [{'xp': 0, 'uid': 200, 'tid': 0}], 'xpW': 0, 'unitW': 12, 'tail': '000010'})
        A.parse_line(st, 'Client 77 variable PlayerDeckContent set to "%s"' % code)
        self.assertEqual(st.players['77']['coalition'], 0)

    def test_pact(self):
        st = A.State('warno-server1')
        A.parse_line(st, 'Client added in session (EugNetId : 78, UserSessionId : 1, socket : 1, IP : 1.2.3.4:1)')
        code = A.serialize_deck({'version': 3, 'modded': 0, 'division': 391,
                                 'cards': [{'xp': 0, 'uid': 200, 'tid': 0}], 'xpW': 0, 'unitW': 12, 'tail': '000010'})
        A.parse_line(st, 'Client 78 variable PlayerDeckContent set to "%s"' % code)
        self.assertEqual(st.players['78']['coalition'], 1)


# ============================================================
# T4 新增：默认键 / 未知师不猜 / 坏码空码 / 换师刷新 / 回扫重建
# ============================================================

class TestCoalitionDefaults(unittest.TestCase):
    def test_player_default_keys(self):
        st = A.State('warno-server1')
        p = st.player('90')
        self.assertIsNone(p['division'])
        self.assertIsNone(p['coalition'])
        self.assertEqual(p['deck'], '')
        self.assertEqual(p['deck_at'], 0)

    def test_join_only_player_has_null_coalition(self):
        st = A.State('warno-server1')
        A.parse_line(st, JOIN % '79')
        p = st.players['79']
        self.assertIsNone(p['coalition'])
        self.assertIsNone(p['division'])
        self.assertEqual(p['deck'], '')

    def test_unknown_division_coalition_null(self):
        # 该师在元表外（STRAT）：coalition 必须是 null，不猜；师号本身照实记录
        st = A.State('warno-server1')
        kind = join_and_deck(st, '79', deck_code(STRAT_DIV, cards=[{'xp': 0, 'uid': 537, 'tid': 0}]))
        self.assertEqual(kind, 'client_var')
        self.assertNotIn(STRAT_DIV, META)
        self.assertIsNone(st.players['79']['coalition'])
        self.assertEqual(st.players['79']['division'], STRAT_DIV)

    def test_bad_code_coalition_and_division_null(self):
        st = A.State('warno-server1')
        kind = join_and_deck(st, '79', BAD_CODE)
        self.assertEqual(kind, 'client_var')          # 坏码不拖垮解析
        self.assertIsNone(st.players['79']['coalition'])
        self.assertIsNone(st.players['79']['division'])
        self.assertEqual(st.players['79']['deck'], BAD_CODE)

    def test_empty_deck_null(self):
        st = A.State('warno-server1')
        A.parse_line(st, JOIN % '79')
        A.parse_line(st, 'Client 79 variable PlayerDeckContent set to ""')
        self.assertIsNone(st.players['79']['coalition'])
        self.assertIsNone(st.players['79']['division'])
        self.assertEqual(st.players['79']['deck'], '')

    def test_deck_switch_refreshes_coalition_and_division(self):
        # 用户真 bug 场景（28北约→315华约换师）：状态层必须跟着最新卡组码走
        st = A.State('warno-server1')
        join_and_deck(st, '79', deck_code(20))
        self.assertEqual(st.players['79']['coalition'], 0)
        A.parse_line(st, deck_line('79', deck_code(391)))
        self.assertEqual(st.players['79']['coalition'], 1)
        self.assertEqual(st.players['79']['division'], 391)

    def test_backfill_rebuilds_division_and_coalition(self):
        st = A.State('warno-server1')
        st.suppress_events = True
        join_and_deck(st, '79', deck_code(391))
        self.assertEqual(st.players['79']['coalition'], 1)
        self.assertEqual(st.players['79']['division'], 391)


# ============================================================
# T4 新增：/state 投影（snapshot 直出 + 真 HTTP 线路各验一遍）
# ============================================================

class TestSnapshotProjection(unittest.TestCase):
    def test_online_players_entry_has_coalition_division(self):
        st = A.State('warno-server1')
        join_and_deck(st, '77', deck_code(20))
        snap = st.snapshot()
        self.assertEqual(len(snap['online_players']), 1)
        p = snap['online_players'][0]
        self.assertEqual(p['coalition'], 0)
        self.assertEqual(p['division'], 20)

    def test_full_players_entry_has_coalition_division(self):
        st = A.State('warno-server1')
        join_and_deck(st, '78', deck_code(391))
        snap = st.snapshot(full=True)
        p = snap['players'][0]
        self.assertEqual(p['coalition'], 1)
        self.assertEqual(p['division'], 391)

    def test_deckless_online_player_projects_null(self):
        st = A.State('warno-server1')
        A.parse_line(st, JOIN % '79')
        p = st.snapshot()['online_players'][0]
        self.assertIsNone(p['coalition'])
        self.assertIsNone(p['division'])
        self.assertEqual(p['deck'], '')
        self.assertEqual(p['deck_at'], 0)


class QuietHandler(A.Handler):
    def log_message(self, *args):
        pass


class TestHttpStateProjection(unittest.TestCase):
    """/state?container= 真 HTTP 往返：JSON 线路上必须带 coalition/division。
    用明文 ThreadingHTTPServer（do_GET 与 TLS 无关），不碰冻结的 serve()/TLS 段。"""

    def setUp(self):
        self.st = A.State('warno-server1')
        join_and_deck(self.st, '77', deck_code(20))
        self._old_states, self._old_token = A.Handler.states, A.Handler.token
        A.Handler.states = {'warno-server1': self.st}
        A.Handler.token = None
        self.srv = ThreadingHTTPServer(('127.0.0.1', 0), QuietHandler)
        self.port = self.srv.server_address[1]
        self.thread = threading.Thread(target=self.srv.serve_forever, daemon=True)
        self.thread.start()

    def tearDown(self):
        self.srv.shutdown()
        self.srv.server_close()
        A.Handler.states, A.Handler.token = self._old_states, self._old_token

    def get(self, path):
        with urllib.request.urlopen('http://127.0.0.1:%d%s' % (self.port, path), timeout=5) as r:
            self.assertEqual(r.status, 200)
            return json.loads(r.read().decode('utf-8'))

    def test_state_container_online_players_coalition(self):
        body = self.get('/state?container=warno-server1')
        p = body['online_players'][0]
        self.assertEqual(p['coalition'], 0)
        self.assertEqual(p['division'], 20)

    def test_state_container_full_players_coalition(self):
        body = self.get('/state?container=warno-server1&full=1')
        p = body['players'][0]
        self.assertEqual(p['coalition'], 0)
        self.assertEqual(p['division'], 20)

    def test_state_container_null_for_unknown_division(self):
        A.parse_line(self.st, deck_line('77', deck_code(STRAT_DIV, cards=[{'xp': 0, 'uid': 537, 'tid': 0}])))
        body = self.get('/state?container=warno-server1')
        p = body['online_players'][0]
        self.assertIsNone(p['coalition'])
        self.assertEqual(p['division'], STRAT_DIV)


# ============================================================
# T4 新增：T3 审计 division 恒 null 的修复（concern #3）
# ============================================================

class TestAuditDivision(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.mkdtemp(prefix='coalition_audit_')
        self._old_audit = A.AUDIT_PATH
        A.AUDIT_PATH = os.path.join(self.tmp, 'audit.log')
        self.st = A.State('warno-server1')
        self.st.guard = {'enabled': True, 'banned': [{'id': 93, 'name': 'BMP-2'}]}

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

    def test_skip_strat_audit_has_real_division(self):
        self.parse(deck_line('7', deck_code(STRAT_DIV, cards=[{'xp': 0, 'uid': 537, 'tid': 0}])))
        recs = [r for r in self.audits() if r['action'] == 'guard_skip_strat']
        self.assertEqual(len(recs), 1)
        self.assertEqual(recs[0]['division'], STRAT_DIV)    # 修复前恒 null

    def test_degrade_complex_audit_has_real_division(self):
        code = deck_code(391, cards=[{'xp': 1, 'uid': 2927, 'tid': 93}, {'xp': 0, 'uid': 200, 'tid': 0}],
                         tail='00001011')
        self.parse(deck_line('7', code))
        recs = [r for r in self.audits() if r['action'] == 'guard_degrade_complex']
        self.assertEqual(len(recs), 1)
        self.assertEqual(recs[0]['division'], 391)

    def test_skip_invalid_audit_division_null(self):
        self.parse(deck_line('7', BAD_CODE))
        recs = [r for r in self.audits() if r['action'] == 'guard_skip_invalid']
        self.assertEqual(len(recs), 1)
        self.assertIsNone(recs[0]['division'])        # 坏码解析不出师号，null 是正确值


# ============================================================
# 修复环 round 1 — Important-1：modded=1 未检查
#   (a) 挂钩 coalition：Mod 师号即便与原版可玩师碰撞也必须 null（不猜阵营）；
#       division 照实记录（审计要真师号）。
#   (b) maybe_guard 回推闸：modded=1 复用 skip_strat 路径，零回推（防崩客户端）。
# ============================================================

NAMES = A.load_unit_names(os.path.join(os.path.dirname(os.path.abspath(__file__)), '..', 'unit_names.json'))


def modded_collision_code(modded=1):
    """modded 标志 + 师号 20（原版可玩 NATO，元表碰撞）+ 禁卡 93 被删留 200。
    modded=0 时这是标准 push 场景；modded=1 时必须被闸成 skip_strat。"""
    return deck_code(20, modded=modded,
                     cards=[{'xp': 0, 'uid': 200, 'tid': 0}, {'xp': 0, 'uid': 93, 'tid': 0}])


class TestModdedCollision(unittest.TestCase):
    def test_collision_is_real_playable_vanilla(self):
        # 前提核验：师 20 确在元表内、可玩、原版 NATO —— 碰撞真实存在，
        # 若不查 modded，挂钩会给出 coal=0（这正是 Important-1 要堵的）。
        self.assertIn(20, META)
        self.assertTrue(META[20]['playable'])
        self.assertEqual(META[20]['coal'], 0)

    def test_modded_collision_coalition_null_division_kept(self):
        st = A.State('warno-server1')
        join_and_deck(st, '77', modded_collision_code(modded=1))
        p = st.players['77']
        self.assertIsNone(p['coalition'])      # Mod → null，不猜原版阵营
        self.assertEqual(p['division'], 20)    # 师号照实记录（审计要真师号）

    def test_modded_collision_maybe_guard_skip_strat(self):
        st = A.State('warno-server1')
        st.guard = {'enabled': True, 'banned': [{'id': 93, 'name': 'BMP-2'}]}
        act, nc = A.maybe_guard(st, '77', modded_collision_code(modded=1), META, NAMES)
        self.assertEqual(act, 'skip_strat')
        self.assertIsNone(nc)
        self.assertEqual(st.guard_stats['skip_strat'], 1)
        self.assertEqual(st.guard_stats['push'], 0)

    def test_control_unmodded_same_deck_pushes(self):
        # 对照组：同一张牌仅 modded=0 → 正常 push，证明是 modded 闸改变了决策。
        st = A.State('warno-server1')
        st.guard = {'enabled': True, 'banned': [{'id': 93, 'name': 'BMP-2'}]}
        act, nc = A.maybe_guard(st, '77', modded_collision_code(modded=0), META, NAMES)
        self.assertEqual(act, 'push')
        self.assertIsNotNone(nc)
        self.assertEqual(st.guard_stats['push'], 1)

    def test_modded_zero_removal_still_skip_strat(self):
        # modded=1 + 可玩师 20 + 零删除：闸先于 noop 判定，仍 skip_strat（绝不回推 Mod 码）。
        st = A.State('warno-server1')
        st.guard = {'enabled': True, 'banned': [{'id': 93, 'name': 'BMP-2'}]}
        code = deck_code(20, modded=1, cards=[{'xp': 0, 'uid': 200, 'tid': 0}])
        act, nc = A.maybe_guard(st, '77', code, META, NAMES)
        self.assertEqual(act, 'skip_strat')
        self.assertIsNone(nc)
        self.assertEqual(st.guard_stats['skip_strat'], 1)
        self.assertEqual(st.guard_stats['push'], 0)


class _FakeLink:
    """RconLink 替身：只记录命令、返回固定响应，不碰真网络/冻结区。"""

    def __init__(self, resp='OK'):
        self.commands = []
        self.resp = resp

    def command(self, cmd, timeout=2.0):
        self.commands.append(cmd)
        return self.resp


class TestModdedCollisionWiring(unittest.TestCase):
    """端到端：parse_line → maybe_guard → 零回推 + skip_strat 审计（真师号）+ coalition null。"""

    def setUp(self):
        self.tmp = tempfile.mkdtemp(prefix='modded_audit_')
        self._old_audit = A.AUDIT_PATH
        A.AUDIT_PATH = os.path.join(self.tmp, 'audit.log')
        self.st = A.State('warno-server1')
        self.st.guard = {'enabled': True, 'banned': [{'id': 93, 'name': 'BMP-2'}]}
        self.link = _FakeLink()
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

    def test_modded_collision_zero_push_and_audit(self):
        kind = self.parse(deck_line('77', modded_collision_code(modded=1)))
        self.assertEqual(kind, 'client_var')
        self.assertEqual(self.link.commands, [])           # 零回推（防崩客户端）
        self.assertEqual(self.st.last_pushed, {})
        self.assertEqual(self.st.guard_stats['push'], 0)
        self.assertEqual(self.st.guard_stats['skip_strat'], 1)
        self.assertIsNone(self.st.players['77']['coalition'])
        self.assertEqual(self.st.players['77']['division'], 20)
        recs = [r for r in self.audits() if r['action'] == 'guard_skip_strat']
        self.assertEqual(len(recs), 1)
        self.assertEqual(recs[0]['division'], 20)          # 审计拿真师号
        self.assertEqual([r for r in self.audits() if r['action'] == 'guard_push'], [])


# ============================================================
# 修复环 round 1 — Ruling-deck_at：挂钩写 p["deck_at"]=at，
#   供 2.0 消费侧单调锁比较；deck_at 必须随最新 deck 事件更新。
# ============================================================

class TestDeckAt(unittest.TestCase):
    TS1 = '2026-11-20T00:00:00Z'
    TS2 = '2026-11-20T00:05:00Z'

    def test_deck_at_set_from_event_timestamp(self):
        st = A.State('warno-server1')
        A.parse_line(st, JOIN % '77', ts=self.TS1)
        A.parse_line(st, deck_line('77', deck_code(20)), ts=self.TS1)
        self.assertEqual(st.players['77']['deck_at'], A.iso_to_epoch(self.TS1))
        self.assertGreater(st.players['77']['deck_at'], 0)   # 不再是预留哨兵 0

    def test_deck_at_updates_with_latest_deck_event(self):
        st = A.State('warno-server1')
        A.parse_line(st, JOIN % '77', ts=self.TS1)
        A.parse_line(st, deck_line('77', deck_code(20)), ts=self.TS1)
        first = st.players['77']['deck_at']
        # 换师 + 更晚时间戳：deck_at 必须跟着最新 deck 事件走（单调锁消费侧据此比较）
        A.parse_line(st, deck_line('77', deck_code(391)), ts=self.TS2)
        second = st.players['77']['deck_at']
        self.assertEqual(first, A.iso_to_epoch(self.TS1))
        self.assertEqual(second, A.iso_to_epoch(self.TS2))
        self.assertGreater(second, first)

    def test_deck_at_updates_on_empty_deck_event(self):
        # 空码也是一次 deck 事件（服务器权威清空）：deck_at 照样更新到该事件时间。
        st = A.State('warno-server1')
        A.parse_line(st, JOIN % '77', ts=self.TS1)
        A.parse_line(st, deck_line('77', deck_code(20)), ts=self.TS1)
        A.parse_line(st, 'Client 77 variable PlayerDeckContent set to ""', ts=self.TS2)
        self.assertEqual(st.players['77']['deck_at'], A.iso_to_epoch(self.TS2))
        self.assertEqual(st.players['77']['deck'], '')

    def test_deck_at_default_zero_without_deck_event(self):
        st = A.State('warno-server1')
        A.parse_line(st, JOIN % '77', ts=self.TS1)   # 只 join，无 deck 事件
        self.assertEqual(st.players['77']['deck_at'], 0)


if __name__ == '__main__':
    unittest.main()
