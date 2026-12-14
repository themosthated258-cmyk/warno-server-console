import json, os, sys, unittest
sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
import warno_agent as A

HERE = os.path.dirname(os.path.abspath(__file__))
META = A.load_meta(os.path.join(HERE, '..', 'divisions_meta.json'))
# 元表外的师号（STRAT 场景）。r217301 起 453 已是真实可玩师，改用当前最大师号 +1。
STRAT_DIV = max(META) + 1
# 真实卡组码语料在「卡组解析器」里（2026-11-22 搬过去后改成相对路径）；没有就跳过这条
CORPUS = os.path.normpath(os.path.join(HERE, '..', '..', '..', 'WARNO卡组解析器',
                                       'WARNO轻量卡组解析器', '调查结果', '真实卡组码语料_1371.txt'))

def mkdeck(div, cards, tail='000010'):
    return A.serialize_deck({'version': 3, 'modded': 0, 'division': div, 'cards': cards,
                             'xpW': 0, 'unitW': 12, 'tail': tail})

class TestGuardCore(unittest.TestCase):
    def test_meta_counts(self):
        self.assertEqual(len(META), 411)
        self.assertEqual(sum(m['playable'] for m in META.values()), 79)
        self.assertEqual(META[391]['coal'], 1)
        self.assertEqual(META[20]['coal'], 0)

    def test_strat_gate(self):
        code = mkdeck(STRAT_DIV, [{'xp': 0, 'uid': 537, 'tid': 0}, {'xp': 0, 'uid': 200, 'tid': 0}])
        r = A.guard_filter(code, {93, 537})
        self.assertTrue(r['ok'])
        self.assertEqual(A.guard_decision(r, META), 'skip_strat')

    def test_strat_gate_unplayable(self):
        # 师108在元表内但 playable=False（真实STRAT红线场景），覆盖 not m.get('playable') 半边
        self.assertIn(108, META)
        self.assertFalse(META[108]['playable'])
        code = mkdeck(108, [{'xp': 0, 'uid': 537, 'tid': 0}, {'xp': 0, 'uid': 200, 'tid': 0}])
        r = A.guard_filter(code, {93, 537})
        self.assertTrue(r['ok'])
        self.assertEqual(r['removedCount'], 1)
        self.assertEqual(r['keptCount'], 1)
        self.assertEqual(A.guard_decision(r, META), 'skip_strat')

    def test_playable_push(self):
        code = mkdeck(391, [{'xp': 1, 'uid': 2927, 'tid': 93}, {'xp': 0, 'uid': 200, 'tid': 0}])
        r = A.guard_filter(code, {93, 537})
        self.assertEqual(r['removedCount'], 1)
        self.assertEqual(A.guard_decision(r, META), 'push')
        back = A.parse_deck(r['newCode'])
        self.assertEqual(len(back['cards']), 1)

    def test_transport_hit(self):
        code = mkdeck(391, [{'xp': 1, 'uid': 2041, 'tid': 93}])
        r = A.guard_filter(code, {93})
        self.assertEqual(r['removed'][0]['reason'], '捆绑载具被禁')

    def test_complex_tail_degrade(self):
        code = mkdeck(391, [{'xp': 0, 'uid': 537, 'tid': 0}], tail='000011')
        r = A.guard_filter(code, {537})
        self.assertTrue(r['complexTail'])
        self.assertEqual(A.guard_decision(r, META), 'degrade_complex')

    def test_emptied_degrade(self):
        code = mkdeck(391, [{'xp': 0, 'uid': 537, 'tid': 0}])
        r = A.guard_filter(code, {537})
        self.assertTrue(r['emptied'])
        self.assertEqual(A.guard_decision(r, META), 'degrade_emptied')

    def test_noop(self):
        code = mkdeck(391, [{'xp': 0, 'uid': 200, 'tid': 0}])
        r = A.guard_filter(code, {93, 537})
        self.assertEqual(A.guard_decision(r, META), 'noop')

    @unittest.skipUnless(os.path.isfile(CORPUS), '没有真实卡组码语料')
    def test_corpus_roundtrip(self):
        with open(CORPUS, encoding='utf-8') as fh:
            codes = [l.strip() for l in fh if l.strip()]
        self.assertGreaterEqual(len(codes), 1300)
        for c in codes:
            r = A.guard_filter(c, {93, 537})
            self.assertTrue(r['ok'], c[:40])
            if r['removedCount'] == 0:
                self.assertEqual(r['newCode'], c)
            else:
                self.assertEqual(len(A.parse_deck(r['newCode'])['cards']), r['keptCount'])

if __name__ == '__main__':
    unittest.main()
