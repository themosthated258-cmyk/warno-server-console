import argparse
import json
import os
import sys
import threading
import time
from datetime import datetime, timezone
from pathlib import Path

os.environ.setdefault('QT_QPA_PLATFORM', 'offscreen')

import backend
from desktop.main_window import MainWindow
from desktop.workers import Runner
from PySide6.QtCore import QTimer
from PySide6.QtWidgets import QApplication
from tests.qt_fakes import memory_state, player, room


class SoakApi:
    def __init__(self):
        self.seq = 0

    def call(self, name, *args):
        if name == 'sites':
            return {'ok': True, 'sites': [{'id': 'soak', 'name': '压力站', 'has_agent': True}],
                    'groups': [{'id': 'g', 'name': '组'}]}
        if name == 'dashboard':
            rooms = [room(str(n), online=n % 20, max=20, name='压力房%d' % n,
                          map='_2x2_Hesse_1vs1_CONQ_DUEL') for n in range(1, 11)]
            return {'ok': True, 'sites': [{'id': 'soak', 'name': '压力站', 'has_agent': True,
                                           'rooms': rooms, 'alerts': [], 'ts': time.time()}]}
        if name == 'snapshot':
            players = [player(str(n), name='玩家%d' % n, online=True) for n in range(1, 33)]
            return {'ok': True, 'players': players, 'rooms': [room('1')], 'alerts': [], 'ts': time.time()}
        if name == 'events':
            self.seq += 1
            return {'ok': True, 'events': [{'seq': self.seq, 'kind': 'join',
                                            'text': '压力事件 %d' % self.seq,
                                            'at': time.time()}], 'last_seq': self.seq}
        if name == 'empty_restart_cfg':
            return {'ok': True, 'enabled': True}
        if name == 'maps_pool':
            return {'ok': True, 'maps': json.loads(
                (Path(backend.META_DIR) / 'maps.json').read_text(encoding='utf-8'))}
        if name in ('guard_cfg', 'room_detail', 'units_query', 'audit_list'):
            return {'ok': True, 'rooms': {}, 'settings': {}, 'rotation': [],
                    'items': [], 'total': 0, 'offset': 0, 'limit': 100}
        return {'ok': True}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--seconds', type=int, default=60)
    parser.add_argument('--output', required=True)
    args = parser.parse_args()
    app = QApplication([])
    runner = Runner(max_workers=8)
    api = SoakApi()
    window = MainWindow(api=api, runner=runner, state=memory_state())
    window.show()
    started = time.monotonic()
    started_at = datetime.now(timezone.utc).isoformat()
    failures = []
    samples = []

    def begin():
        window.show_room('soak', '1')
        window.room_page.players_page.refresh()

    def sample():
        elapsed = time.monotonic() - started
        rss = backend._self_rss_mb()
        samples.append({'elapsed_s': round(elapsed, 1), 'rss_mb': rss,
                        'threads': threading.active_count()})

    def finish():
        sample()
        final_rss = samples[-1]['rss_mb']
        if len(samples) >= 10:
            recent = [row['rss_mb'] for row in samples[-10:]]
            if all(b > a for a, b in zip(recent, recent[1:])) and recent[-1] > recent[0] * 1.2:
                failures.append('最近 10 分钟 RSS 持续单调增长且超过 20%')
        window.close()
        runner.shutdown()
        result = {'started_at': started_at,
                  'duration_s': round(time.monotonic() - started, 1),
                  'scenarios': {'10房摘要': True, '当前房32玩家': True, 'samples': samples},
                  'peak_rss_mb': max(row['rss_mb'] for row in samples),
                  'final_rss_mb': final_rss,
                  'thread_count_after_close': threading.active_count(),
                  'failures': failures, 'screenshots': []}
        output = Path(args.output)
        output.parent.mkdir(parents=True, exist_ok=True)
        output.write_text(json.dumps(result, ensure_ascii=False, indent=2), encoding='utf-8')
        app.exit(1 if failures else 0)

    QTimer.singleShot(100, begin)
    QTimer.singleShot(1000, sample)
    timer = QTimer()
    timer.timeout.connect(sample)
    timer.start(60000)
    QTimer.singleShot(args.seconds * 1000, finish)
    return app.exec()


if __name__ == '__main__':
    sys.exit(main())
