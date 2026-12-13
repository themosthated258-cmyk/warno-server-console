# -*- coding: utf-8 -*-
"""操作桥接层：把网页版写操作路由到真实后端（本机 Agent / 远程 AgentClient / 演示模式）。

支持三种后端形态，统一接口：
  1. DemoBackend：本地开发/演示与端到端测试用，全套 6 项功能（踢/封/解封/跳边/改名/换图/
     轮换池/游戏设置/保安自动复扫/实时推卡组/RCON 控制台）全部在内存中真实可交互。
  2. AgentClientBackend：通过现有 AgentClient 转发到采集器（本地连 VPS1 调试用）。
  3. DirectAgentBackend：采集器 v2 同进程直连模式（部署到 VPS1 后零额外跳转）。

铁律：
  - 游戏设置（set_setting）只发 RCON setsvar，绝不写 variables.ini（BUG-022）。
  - 卡组保安保存（set_guard）后立刻自动复扫该房当前在线玩家并回推合规卡组。
"""

import copy
import os
import threading
import time

import guardcore
from web import rcon_policy as R


def _load_meta_pair(meta_dir):
    div_meta, unit_names = {}, {}
    try:
        div_meta = guardcore.load_meta(os.path.join(meta_dir, "divisions_meta.json"))
    except Exception:
        pass
    try:
        unit_names = guardcore.load_unit_names(os.path.join(meta_dir, "unit_names.json"))
    except Exception:
        pass
    return div_meta, unit_names


class BaseOpsBackend(object):
    """操作后端基类：子类只需实现底层原语，本基类统一实现参数校验与保安自动复扫。"""

    def __init__(self, meta_dir=None):
        root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
        self.meta_dir = meta_dir or os.path.join(root, "meta")
        self.div_meta, self.unit_names = _load_meta_pair(self.meta_dir)

    def reload_meta(self):
        self.div_meta, self.unit_names = _load_meta_pair(self.meta_dir)

    def send_rcon(self, room, command):
        raise NotImplementedError

    def list_online_players_raw(self, room):
        """返回房间内含原始 deck 码的在线玩家列表（仅服务端内部使用，不直接暴露公网）。"""
        raise NotImplementedError

    def get_player_deck(self, room, player_id):
        for p in self.list_online_players_raw(room):
            if str(p.get("id")) == str(player_id):
                code = (p.get("deck") or "").strip()
                parsed = None
                if code:
                    try:
                        parsed = guardcore.parse_deck(code)
                    except Exception:
                        parsed = None
                return {
                    "ok": True,
                    "room": room,
                    "player_id": str(player_id),
                    "name": p.get("name") or "",
                    "division": p.get("division"),
                    "coalition": p.get("coalition"),
                    "deck_code": code,
                    "parsed": parsed,
                }
        return {"ok": False, "error": "该玩家当前不在线或不存在"}

    def ban_persist(self, rooms, player_ids, hours):
        raise NotImplementedError

    def unban_persist(self, rooms, player_ids):
        raise NotImplementedError

    def get_bans(self, room):
        raise NotImplementedError

    def set_rotation(self, room, maps):
        raise NotImplementedError

    def restart_rooms(self, rooms):
        raise NotImplementedError

    def get_guard(self, room):
        raise NotImplementedError

    def save_guard(self, room, enabled, banned):
        raise NotImplementedError

    # ---------------- 统一高层业务动作 ----------------
    def kick(self, room, player_id):
        cmd = R.build_kick_cmd(player_id)
        ok, reply = self.send_rcon(room, cmd)
        return {"ok": ok, "command": cmd, "reply": reply}

    def switch_side(self, room, player_id, alliance):
        cmd = R.build_switch_side_cmd(player_id, alliance)
        ok, reply = self.send_rcon(room, cmd)
        return {"ok": ok, "command": cmd, "reply": reply}

    def rename(self, room, player_id, new_name):
        cmd = R.build_rename_cmd(player_id, new_name)
        ok, reply = self.send_rcon(room, cmd)
        return {"ok": ok, "command": cmd, "reply": reply}

    def ban(self, room, player_id, hours, persist_rooms=None):
        cmd = R.build_ban_cmd(player_id, hours)
        ok, reply = self.send_rcon(room, cmd)
        rooms = list(persist_rooms) if persist_rooms else [room]
        persist = self.ban_persist(rooms, [str(player_id)], float(hours))
        return {"ok": ok and bool(persist.get("ok", True)), "command": cmd,
                "reply": reply, "persist": persist}

    def unban(self, room, player_id, persist_rooms=None):
        cmd = R.build_unban_cmd(player_id)
        ok, reply = self.send_rcon(room, cmd)
        rooms = list(persist_rooms) if persist_rooms else [room]
        persist = self.unban_persist(rooms, [str(player_id)])
        return {"ok": ok and bool(persist.get("ok", True)), "command": cmd,
                "reply": reply, "persist": persist}

    def change_map(self, room, map_code):
        cmd = R.build_change_map_cmd(map_code)
        ok, reply = self.send_rcon(room, cmd)
        return {"ok": ok, "command": cmd, "reply": reply}

    def apply_setting(self, room, key, value):
        """BUG-022 铁律：只发 RCON setsvar，绝不写 variables.ini。"""
        cmd = R.build_setsvar_cmd(key, value)
        ok, reply = self.send_rcon(room, cmd)
        return {"ok": ok, "command": cmd, "reply": reply, "persisted": False}

    def push_deck(self, room, player_id, deck_code):
        cmd = R.build_set_deck_cmd(player_id, deck_code)
        ok, reply = self.send_rcon(room, cmd)
        return {"ok": ok, "command": cmd, "reply": reply}

    def raw_rcon(self, room, command):
        valid, clean_or_err = R.validate_rcon_command(command)
        if not valid:
            raise ValueError(clean_or_err)
        ok, reply = self.send_rcon(room, clean_or_err)
        return {"ok": ok, "command": clean_or_err, "reply": reply}

    def update_guard_and_rescan(self, room, enabled, banned, rcon_logger=None):
        """保存卡组保安配置，并在启用时立刻全房复扫在线玩家自动推送合规卡组。"""
        if not isinstance(enabled, bool):
            raise ValueError("enabled 必须是布尔值")
        if not isinstance(banned, list):
            raise ValueError("banned 必须是数组")
        # 严格校验每条黑名单 id 与 name
        clean_banned = []
        seen = set()
        for item in banned:
            if not isinstance(item, dict) or not isinstance(item.get("id"), int):
                raise ValueError("黑名单条目格式错误")
            uid = item["id"]
            if uid in seen:
                raise ValueError("黑名单存在重复单位 ID: %d" % uid)
            seen.add(uid)
            name = item.get("name") or self.unit_names.get(uid) or ""
            if self.unit_names and self.unit_names.get(uid) != name:
                raise ValueError("单位 ID %d 与单位名不匹配" % uid)
            clean_banned.append({"id": uid, "name": name})

        saved = self.save_guard(room, enabled, clean_banned)
        if not saved.get("ok"):
            return {"ok": False, "error": saved.get("error") or "保存保安配置失败"}

        def _tracked_rcon(rm, cmd):
            ok, rep = self.send_rcon(rm, cmd)
            if rcon_logger is not None:
                rcon_logger(rm, cmd, rep, ok)
            return ok, rep

        rescan = R.rescan_room_decks(
            room,
            self.list_online_players_raw(room),
            {"enabled": enabled, "banned": clean_banned},
            self.div_meta,
            self.unit_names,
            _tracked_rcon,
        )
        return {"ok": True, "room": room, "enabled": enabled,
                "banned": clean_banned, "rescan": rescan}


class DemoOpsBackend(BaseOpsBackend):
    """内存演示/测试后端：所有操作实时生效并留痕，方便本地开发与端到端测试。"""

    def __init__(self, meta_dir=None, initial_players=None):
        super().__init__(meta_dir=meta_dir)
        self._lock = threading.Lock()
        self.rcon_sent = []
        self.bans = {}          # room -> {pid: end_ts}
        self.rotations = {}     # room -> [map_codes]
        self.guards = {}        # room -> {"enabled": bool, "banned": [...]}
        self.restarts = []
        self.players_by_room = copy.deepcopy(initial_players or {})

    def set_room_players(self, room, players):
        with self._lock:
            self.players_by_room[room] = copy.deepcopy(players)

    def send_rcon(self, room, command):
        with self._lock:
            self.rcon_sent.append((room, command))
            # 如果是对演示玩家推卡组，同步更新内存里的 deck 字段
            parts = command.split(" ", 3)
            if len(parts) == 4 and parts[0].lower() == "setpvar" and parts[2] == "PlayerDeckContent":
                pid, new_code = parts[1], parts[3]
                for p in self.players_by_room.get(room, []):
                    if str(p.get("id")) == pid:
                        p["deck"] = new_code
        return True, "Ok."

    def list_online_players_raw(self, room):
        with self._lock:
            return copy.deepcopy(self.players_by_room.get(room, []))

    def ban_persist(self, rooms, player_ids, hours):
        end = int(time.time()) + int(round(hours * 3600))
        with self._lock:
            for r in rooms:
                b = self.bans.setdefault(r, {})
                for pid in player_ids:
                    b[str(pid)] = str(end)
        return {"ok": True, "end_timestamp": end, "rooms": list(rooms)}

    def unban_persist(self, rooms, player_ids):
        with self._lock:
            for r in rooms:
                b = self.bans.get(r, {})
                for pid in player_ids:
                    b.pop(str(pid), None)
        return {"ok": True, "rooms": list(rooms)}

    def get_bans(self, room):
        with self._lock:
            return {"ok": True, "room": room, "bans": dict(self.bans.get(room, {}))}

    def set_rotation(self, room, maps):
        if not isinstance(maps, list) or not maps:
            raise ValueError("地图轮换池不能为空")
        for m in maps:
            if not isinstance(m, str) or not R.VALID_MAP_RE.match(m):
                raise ValueError("地图代号不合法: %r" % (m,))
        with self._lock:
            self.rotations[room] = list(maps)
        return {"ok": True, "room": room, "count": len(maps), "note": "改完需重启房间生效"}

    def restart_rooms(self, rooms):
        with self._lock:
            self.restarts.extend(rooms)
        return {"ok": True, "results": {r: "ok" for r in rooms}}

    def get_guard(self, room):
        with self._lock:
            g = self.guards.get(room) or {"enabled": False, "banned": []}
            return {"ok": True, "room": room, "enabled": g["enabled"], "banned": list(g["banned"])}

    def save_guard(self, room, enabled, banned):
        with self._lock:
            self.guards[room] = {"enabled": bool(enabled), "banned": list(banned)}
        return {"ok": True}


class AgentClientOpsBackend(BaseOpsBackend):
    """通过 AgentClient 转发到采集器（用于本机联调 VPS1）。"""

    def __init__(self, client_for_room, meta_dir=None):
        super().__init__(meta_dir=meta_dir)
        self._client_for_room = client_for_room  # callable(room) -> AgentClient

    def _c(self, room):
        c = self._client_for_room(room)
        if c is None:
            raise KeyError("未找到房间对应的采集器: %s" % room)
        return c

    def send_rcon(self, room, command):
        res = self._c(room).rcon(room, command)
        if not res.get("ok"):
            return False, res.get("error") or "RCON 失败"
        return True, str(res.get("reply") or "")

    def list_online_players_raw(self, room):
        detail = self._c(room).room(room, full=False)
        return list(detail.get("online_players") or [])

    def ban_persist(self, rooms, player_ids, hours):
        return self._c(rooms[0]).ban(rooms, player_ids, hours)

    def unban_persist(self, rooms, player_ids):
        return self._c(rooms[0]).unban(rooms, player_ids)

    def get_bans(self, room):
        return self._c(room).bans(room)

    def set_rotation(self, room, maps):
        return self._c(room).set_maps(room, maps)

    def restart_rooms(self, rooms):
        return self._c(rooms[0]).restart(rooms)

    def get_guard(self, room):
        cfg = self._c(room).get_deckguard().get("config") or {}
        g = cfg.get(room) or {"enabled": False, "banned": []}
        return {"ok": True, "room": room, "enabled": bool(g.get("enabled")),
                "banned": list(g.get("banned") or [])}

    def save_guard(self, room, enabled, banned):
        return self._c(room).set_deckguard(room, enabled, banned)
