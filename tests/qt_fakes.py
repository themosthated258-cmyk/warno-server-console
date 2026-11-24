import copy


class FakeApi:
    def __init__(self, **results):
        self.results = results
        self.calls = []
        self.last_call = None

    def call(self, name, *args):
        self.last_call = (name,) + args
        self.calls.append(self.last_call)
        result = self.results.get(name, {'ok': True})
        if isinstance(result, Exception):
            raise result
        return copy.deepcopy(result)


class FakeRunner:
    def __init__(self):
        self.submissions = []
        self.closed = False

    def submit(self, key, fn, on_done, on_error):
        self.submissions.append((key, fn, on_done, on_error))
        return True

    def shutdown(self):
        self.closed = True


class InlineRunner:
    def __init__(self):
        self.closed = False

    def submit(self, key, fn, on_done, on_error):
        try:
            on_done(fn())
        except Exception as exc:
            on_error(str(exc))
        return True

    def shutdown(self):
        self.closed = True


class MemoryState:
    def __init__(self, initial=None):
        self.data = initial or {}
        self.saved = None

    def load(self):
        defaults = {'geometry': None, 'maximized': False, 'theme': 'graphite',
                    'site': None, 'room': None, 'tab': 'players', 'view': 'table'}
        defaults.update(self.data)
        return defaults

    def save(self, value):
        self.saved = copy.deepcopy(value)


def memory_state(initial=None):
    return MemoryState(initial)


def make_settings_page(apply_result=None, detail=None):
    from desktop.settings import SettingsPage
    api = FakeApi(apply_var=apply_result or {'ok': True, 'runtime_ok': True,
                                            'persist_ok': True, 'executed': True, 'error': ''},
                  room_detail=detail or {'ok': True, 'settings': {}, 'current_values': True})
    page = SettingsPage(api, InlineRunner(), '1')
    return page


def guard_on():
    return {'enabled': True, 'banned': [{'id': 93, 'name': 'BMP-2'}]}


def guard_off():
    return {'enabled': False, 'banned': []}


def make_guard_page(existing=None):
    from desktop.guard import GuardPage
    existing = existing or {'1': guard_off()}
    api = FakeApi(guard_cfg={'ok': True, 'rooms': copy.deepcopy(existing)},
                  set_guard_cfg={'ok': True},
                  units_query=[{'id': 93, 'name': 'BMP-2', 'cat': 'Infantry', 'price': 50}])
    page = GuardPage(api, InlineRunner(), '1')
    page.load_site()
    return page


def map_row(code='A', **extra):
    value = {'code': code, 'name': 'English ' + code, 'zh': '地图' + code,
             'mode': 'CONQ'}
    value.update(extra)
    return value


def map_record(code='_2x2_Hesse_1vs1_CONQ_DUEL', zh='黑森州 - 训练图', **extra):
    value = {'code': code, 'name': 'HESSE DUEL', 'zh': zh, 'mode': 'CONQ'}
    value.update(extra)
    return value


def card(uid=1, **extra):
    value = {'uid': uid, 'name': '单位' + str(uid), 'qty': 2, 'xp': 1,
             'price': 50, 'cat': 'Infantry', 'tid': None, 'hit': False}
    value.update(extra)
    return value


def deck_detail(cards=None, **extra):
    value = {'ok': True, 'div': 1, 'divzh': '测试师', 'orig': 'Test Division',
             'coal': '0', 'playable': True, 'ap': 30, 'max': 50,
             'used': {'Infantry': 30}, 'cards': list(cards or []),
             'code': 'deck-code', 'hits': 0}
    value.update(extra)
    return value


def player(player_id='1', **extra):
    value = {'id': str(player_id), 'name': '玩家' + str(player_id),
             'room': '1', 'online': True, 'level': 10, 'elo': 1200,
             'steam_id': '765611980000000' + str(player_id), 'ready': True,
             'coal': '0', 'div': 1, 'divzh': '测试师', 'n': 20,
             'hits': 0, 'code': 'deck-code'}
    value.update(extra)
    return value


def snapshot(players=None, **extra):
    value = {'ok': True, 'players': list(players or []), 'rooms': [room('1')],
             'alerts': [], 'ts': 1}
    value.update(extra)
    return value


def make_players_page(players=None, api=None, runner=None):
    from desktop.players import PlayersPage
    api = api or FakeApi(snapshot=snapshot(players or []))
    runner = runner or InlineRunner()
    page = PlayersPage(api, runner, '1')
    if players is not None:
        page.apply_snapshot(snapshot(players))
    return page


def room(room_id='1', alerts=0, **extra):
    value = {'room': str(room_id), 'name': '房间' + str(room_id),
             'online': 0, 'max': 20, 'phase': '等待玩家', 'map': '',
             'alerts': alerts}
    value.update(extra)
    return value
