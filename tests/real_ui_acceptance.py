import json
import os
import sys
from pathlib import Path

os.environ.pop('QT_QPA_PLATFORM', None)

from desktop.main_window import MainWindow
from PySide6.QtCore import Qt
from PySide6.QtTest import QTest
from PySide6.QtWidgets import QApplication
from tests.qt_fakes import (
    FakeApi, InlineRunner, card, deck_detail, map_record, memory_state, player,
    room, snapshot)


SERVER_ROOT = Path(__file__).resolve().parents[3]
OUT = SERVER_ROOT / '调查笔记' / '桌面版验收' / '实测截图'
REPORT = SERVER_ROOT / '调查笔记' / '桌面版验收' / '真实点击.json'


def main():
    app = QApplication([])
    players = [player(str(n), name='玩家%d' % n) for n in range(1, 33)]
    map_item = map_record()
    api = FakeApi(
        sites={'ok': True, 'sites': [{'id': 'demo', 'name': '真实点击演示', 'has_agent': True}],
               'groups': [{'id': 'g', 'name': '演示组'}]},
        dashboard={'ok': True, 'sites': [{'id': 'demo', 'name': '真实点击演示',
                   'has_agent': True, 'rooms': [room('1', online=32, max=20)], 'alerts': [], 'ts': 1}]},
        set_site={'ok': True}, snapshot=snapshot(players=players),
        maps_pool={'ok': True, 'maps': [map_item]}, map_completion={'ok': True, 'maps': [map_item]},
        room_detail={'ok': True, 'settings': {'ServerName': '真实点击房', 'InitMoney': 750},
                     'rotation': [map_item['code']], 'map': map_item['code'], 'current_values': True},
        apply_var={'ok': True, 'runtime_ok': True, 'persist_ok': True, 'executed': True, 'error': ''},
        change_map={'ok': True}, maps_set={'ok': True},
        rcon_exec={'ok': True, 'reply': 'Ok.\n32 players'},
        guard_cfg={'ok': True, 'rooms': {'1': {'enabled': False, 'banned': []}}},
        units_query=[{'id': 93, 'name': 'BMP-2', 'price': 50, 'cat': 'Infantry'}],
        set_guard_cfg={'ok': True}, events={'ok': True, 'events': [
            {'seq': 1, 'kind': 'join', 'text': '玩家1 加入', 'at': 1000}], 'last_seq': 1},
        get_deck=deck_detail(cards=[card(uid=88, tid=99, tname='运输车')]),
        audit_list={'ok': True, 'items': [], 'total': 0, 'offset': 0, 'limit': 100},
        selfcheck={'ok': True, 'items': [{'key': 'rcon', 'name': 'RCON 每房连通',
                   'status': 'ok', 'detail': '10/10 房通', 'fix': ''}]},
        empty_restart_cfg={'ok': True, 'enabled': True})
    window = MainWindow(api=api, runner=InlineRunner(), state=memory_state())
    failures = []
    scenarios = {}
    screenshots = []

    def shot(name):
        path = OUT / name
        window.grab().save(str(path))
        screenshots.append(str(path))

    def tab(index):
        rect = window.room_tabs.tabBar().tabRect(index)
        QTest.mouseClick(window.room_tabs.tabBar(), Qt.LeftButton, pos=rect.center())
        QTest.qWait(50)

    try:
        window.show()
        window.show_room('demo', '1')
        window.room_page.players_page.apply_snapshot(snapshot(players=players))
        QTest.qWait(150)
        scenarios['玩家表32人'] = window.room_page.players_page.table.rowCount() == 32
        QTest.mouseClick(window.room_page.players_page.view_button, Qt.LeftButton)
        scenarios['阵营对照'] = window.room_page.players_page.view == 'teams'
        shot('桌面验收-玩家双列.png')
        tab(1)
        window.room_page.console_page.input.setText('display_all_clients')
        QTest.keyClick(window.room_page.console_page.input, Qt.Key_Return)
        scenarios['控制台原始回复'] = '32 players' in window.room_page.console_page.output.toPlainText()
        tab(2)
        scenarios['21项设置'] = len(window.room_page.settings_page.cards) == 21
        button = window.room_page.settings_page.apply_buttons['InitMoney']
        QTest.mouseClick(button, Qt.LeftButton)
        scenarios['设置独立应用'] = ('apply_var', '1', 'InitMoney', '750') in api.calls
        shot('桌面验收-游戏设置.png')
        tab(3)
        page = window.room_page.maps_page
        from desktop.maps import MapPickerDialog
        picker = MapPickerDialog(page.pool, current='')
        picker.table.setCurrentCell(0, 0)
        QTest.mouseClick(picker.switch_button, Qt.LeftButton)
        page.switch_now(picker.picked, picker.picked_label)
        picker.close()
        scenarios['选择器立即切换'] = ('change_map', '1', picker.picked or '') in api.calls
        tab(4)
        QTest.mouseClick(window.room_page.guard_page.save_button, Qt.LeftButton)
        scenarios['P1禁卡保存'] = any(call[0] == 'set_guard_cfg' for call in api.calls)
        window.room_page.view_deck('1')
        QTest.qWait(100)
        scenarios['完整卡组窗口'] = bool(window.room_page.deck_windows)
        if window.room_page.deck_windows:
            deck = window.room_page.deck_windows[-1]
            scenarios['卡组载具'] = deck.transport_count() == 1
            deck.grab().save(str(OUT / '桌面验收-完整卡组.png'))
            screenshots.append(str(OUT / '桌面验收-完整卡组.png'))
            deck.close()
        window.show_system('audit')
        scenarios['审计分页'] = window.system_pages['audit'].page_label.text().startswith('第 1 / 1 页')
        window.show_system('selfcheck')
        window.system_pages['selfcheck'].run()
        scenarios['自检结果'] = window.system_pages['selfcheck'].table.rowCount() == 1
        window.show_system('settings')
        window.system_pages['settings'].theme.setCurrentIndex(
            window.system_pages['settings'].theme.findData('brass'))
        scenarios['双主题切换'] = window.state_data['theme'] == 'brass'
        window.show_dashboard()
        shot('桌面验收-仪表盘.png')
        failures.extend(name for name, passed in scenarios.items() if not passed)
    except Exception as exc:
        failures.append('异常：' + str(exc))
    report = {'scenarios': scenarios, 'failures': failures, 'screenshots': screenshots}
    REPORT.parent.mkdir(parents=True, exist_ok=True)
    REPORT.write_text(json.dumps(report, ensure_ascii=False, indent=2), encoding='utf-8')
    window.close()
    return 1 if failures else 0


if __name__ == '__main__':
    sys.exit(main())
