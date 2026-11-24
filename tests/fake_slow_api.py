import time


class SlowApi:
    def __init__(self, delay=3.0, mode='slow'):
        self.delay = delay
        self.mode = mode
        self.calls = []

    def call(self, name, *args):
        self.calls.append((name, args, time.monotonic()))
        if self.mode == 'slow':
            time.sleep(self.delay)
        elif self.mode == 'fail':
            raise ConnectionError('模拟断网')
        if name == 'sites':
            return {'ok': True, 'sites': [
                {'id': 'slow', 'name': '延迟站', 'has_agent': True}],
                'groups': [{'id': 'g', 'name': '组'}], 'current': 'slow'}
        if name == 'dashboard':
            return {'ok': True, 'sites': [
                {'id': 'slow', 'name': '延迟站', 'has_agent': True, 'rooms': [], 'alerts': [], 'ts': 1}]}
        if name == 'snapshot':
            return {'ok': True, 'players': [], 'rooms': [], 'alerts': [], 'ts': 1}
        if name in ('maps_pool', 'guard_cfg', 'units_query'):
            return {'ok': True, 'maps': [], 'rooms': {}, 'units': []}
        if name == 'empty_restart_cfg':
            return {'ok': True, 'enabled': True}
        return {'ok': True}
