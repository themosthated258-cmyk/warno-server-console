import json
import os
import sys
import tempfile
import threading
from unittest import mock

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
import backend as B


def bare_controller(agent=False):
    c = B.Controller.__new__(B.Controller)
    c.site_id = 's'
    c.site_list = [{'id': 's', 'name': '测试',
                    'agent_url': 'https://agent.test' if agent else ''}]
    c.site = lambda _sid=None: c.site_list[0]
    c.cache = {'s': {'rooms': {'1': {'room': '1', 'container': 'warno-server1'}},
                     'players': {}, 'alerts': [], 'ts': 0}}
    c.div_meta = {1: {'playable': True}}
    c.audit = mock.Mock()
    c.audit.append.return_value = (True, '')
    c.lock = threading.RLock()
    rc = mock.Mock()
    c._rcon_for = mock.Mock(return_value=rc)
    c._room_container = lambda sid, room: 'warno-server1'
    c._player_room = lambda pid: '1'
    c._agent_for = mock.Mock()
    return c, rc


def fake_agent():
    agent = mock.Mock()
    agent.bans.return_value = {'ok': True, 'bans': {'7': '1799999999'}}
    agent.events.return_value = {'ok': True, 'events': [], 'last_seq': 10}
    agent.debug.return_value = {'ok': True, 'log_ok': True}
    return agent


def make_controller(start_threads=False, agent=True):
    tmp = tempfile.TemporaryDirectory(prefix='warno_controller_v2_')
    server = {'id': 's', 'name': '测试', 'host': '127.0.0.1', 'port': 20000,
              'rcon_password': 'test-only'}
    if agent:
        server.update({'agent_url': 'https://agent.test', 'agent_token': 'test-only',
                       'agent_fingerprint': ''})
    cfg = {'data_dir': tmp.name,
           'groups': [{'id': 'g', 'name': '测试组', 'servers': [server]}]}
    with open(os.path.join(tmp.name, 'config.json'), 'w', encoding='utf-8') as f:
        json.dump(cfg, f)
    c = B.Controller(base_dir=tmp.name, start_threads=start_threads)
    c.cache['s']['rooms'] = {
        '1': {'room': '1', 'container': 'warno-server1'},
        '2': {'room': '2', 'container': 'warno-server2'},
    }
    c._test_tmp = tmp
    return c


def make_config_controller():
    c = make_controller(start_threads=False, agent=True)
    c.config['groups'].append({'id': 'g2', 'name': '第二组', 'servers': [
        {'id': 'other', 'name': '其他', 'host': '127.0.0.2', 'port': 20001,
         'rcon_password': 'other-rcon', 'agent_url': 'https://other.test',
         'agent_token': 'other-token'}]})
    c.site_list = c._flatten_sites(c.config)
    c.cache['other'] = {'rooms': {}, 'players': {}, 'alerts': [], 'ts': 0}
    return c


def make_agent_controller():
    c = make_controller(start_threads=False, agent=True)
    c.calls = []
    rc = mock.Mock()
    rc.command.side_effect = lambda cmd: c.calls.append('rcon:' + cmd) or 'Ok.'
    rc.set_server.side_effect = lambda key, value: c.calls.append(
        'rcon:setsvar %s %s' % (key, value)) or 'Ok.'
    c._rcon_for = mock.Mock(return_value=rc)
    agent = fake_agent()
    agent.set_vars.side_effect = lambda room, entries: c.calls.append(
        'vars:' + ','.join(entries)) or {'ok': True}
    c._agent_for = mock.Mock(return_value=agent)
    c._test_rc = rc
    c._test_agent = agent
    return c


def make_two_site_controller():
    c = make_controller(start_threads=False, agent=True)
    first = dict(c.site_list[0], id='vps1', name='VPS1')
    second = dict(c.site_list[0], id='vps3', name='VPS3')
    c.site_list = [first, second]
    c.site_id = 'vps1'
    c.cache = {sid: {'rooms': {}, 'players': {}, 'alerts': [], 'ts': 0}
               for sid in ('vps1', 'vps3')}
    c.room_calls = []
    agents = {}
    for sid, container in (('vps1', 'warno-server1'), ('vps3', 'warno-server3')):
        agent = fake_agent()
        agent.summary.return_value = {container: {
            'server_name': sid + ' 房间', 'online_count': 0,
            'game_phase_label': '等待玩家', 'map': '_2x2_Hesse_1vs1_CONQ_DUEL',
            'uptime_s': 120,
        }}
        agent.room.side_effect = lambda *a, _sid=sid, **k: c.room_calls.append(_sid) or {
            'server': {'settings': {}, 'rotation': []}}
        agent.raw_log.side_effect = lambda *a, _sid=sid, **k: {'lines': []}
        agent.deckguard.return_value = {'ok': True, 'config': {}}
        agents[sid] = agent
    c._agent_for = mock.Mock(side_effect=lambda sid: agents[sid])
    c._room_agent_for = mock.Mock(side_effect=lambda sid, room, container: agents[sid])
    c._test_agents = agents
    return c
