import { describe as suite, expect, it } from "vitest";
import {
  PROTOCOL,
  applyEvent,
  clock,
  describe,
  formatBytes,
  fromSnapshot,
  onlineTotal,
} from "../src/model";
import type { Player, Room, Snapshot } from "../src/types";

const mkPlayer = (id: string, name: string): Player => ({
  id,
  name,
  level: 15,
  elo: 1550,
  division: 408,
  coalition: 0,
  ready: false,
});

const mkRoom = (container: string, players: Player[] = []): Room => ({
  id: `VPS1/${container}`,
  site: "VPS1",
  container,
  name: `房间 ${container}`,
  map: "_2x2_Hesse_2vs2_CONQ",
  phase: "等待玩家",
  phase_key: "lobby",
  running: true,
  log_ok: true,
  players_max: 20,
  players_online: players.length,
  source: "log",
  checked_at: null,
  updated_at: 100,
  players,
});

const mkSnap = (): Snapshot => ({
  seq: 7,
  updated_at: 100,
  data_version: "v1",
  sites: {
    VPS1: [mkRoom("warno-server1", [mkPlayer("1", "alice")]), mkRoom("warno-server2")],
  },
  status: {
    VPS1: { ok: true, error: "", rooms: 2, latency_ms: 120, at: 100 },
  },
});

suite("WARNO Web v2 前端状态机", () => {
  it("协议版本号为 1", () => {
    expect(PROTOCOL).toBe(1);
  });

  it("从快照建立初始状态", () => {
    const s = fromSnapshot(mkSnap());
    expect(s.seq).toBe(7);
    expect(s.data_version).toBe("v1");
    expect(onlineTotal(s)).toBe(1);
  });

  it("ping 事件完全忽略且不进动态流", () => {
    const s0 = fromSnapshot(mkSnap());
    const s1 = applyEvent(s0, { seq: 8, kind: "ping", at: 101 });
    expect(s1).toBe(s0);
  });

  it("join / leave / player_update 精确同步人数与玩家属性", () => {
    let s = fromSnapshot(mkSnap());
    s = applyEvent(s, {
      seq: 8,
      kind: "join",
      at: 102,
      site: "VPS1",
      room: "warno-server2",
      player: mkPlayer("9", "bob"),
    });
    expect(s.sites.VPS1[1].players_online).toBe(1);
    expect(onlineTotal(s)).toBe(2);

    // 乱序或重复 seq 忽略
    const dup = applyEvent(s, {
      seq: 8,
      kind: "join",
      at: 102,
      site: "VPS1",
      room: "warno-server2",
      player: mkPlayer("9", "bob"),
    });
    expect(dup.log.length).toBe(1);

    // player_update 不刷屏动态栏但更新 ready 状态
    s = applyEvent(s, {
      seq: 9,
      kind: "player_update",
      at: 103,
      site: "VPS1",
      room: "warno-server2",
      player: { ...mkPlayer("9", "bob"), ready: true },
    });
    expect(s.sites.VPS1[1].players[0].ready).toBe(true);
    expect(s.log.length).toBe(1);

    s = applyEvent(s, {
      seq: 10,
      kind: "leave",
      at: 104,
      site: "VPS1",
      room: "warno-server2",
      player: mkPlayer("9", "bob"),
    });
    expect(s.sites.VPS1[1].players_online).toBe(0);
    expect(onlineTotal(s)).toBe(1);
  });

  it("支持 room_upsert / room_remove / room_status / site_status / data_version", () => {
    let s = fromSnapshot(mkSnap());
    s = applyEvent(s, {
      seq: 8,
      kind: "room_upsert",
      at: 101,
      site: "VPS1",
      room: "warno-server3",
      room_data: mkRoom("warno-server3"),
    });
    expect(s.sites.VPS1.length).toBe(3);

    s = applyEvent(s, {
      seq: 9,
      kind: "room_status",
      at: 102,
      site: "VPS1",
      room: "warno-server3",
      running: false,
      log_ok: false,
    });
    expect(s.sites.VPS1[2].running).toBe(false);

    s = applyEvent(s, {
      seq: 10,
      kind: "room_remove",
      at: 103,
      site: "VPS1",
      room: "warno-server3",
    });
    expect(s.sites.VPS1.length).toBe(2);

    s = applyEvent(s, {
      seq: 11,
      kind: "data_version",
      at: 104,
      data_version: "r212400-abcd1234",
    });
    expect(s.data_version).toBe("r212400-abcd1234");
  });

  it("未知房间事件触发 needSnapshot 标记", () => {
    const s = applyEvent(fromSnapshot(mkSnap()), {
      seq: 8,
      kind: "map",
      at: 101,
      site: "VPS1",
      room: "warno-server9",
      to: "_2x2_Hesse_2vs2_CONQ",
    });
    expect(s.needSnapshot).toBe(true);
  });

  it("中文事件文案、时钟与字节格式化", () => {
    expect(describe({ seq: 1, kind: "join", at: 0, player: mkPlayer("1", "alice") })).toBe("alice 进入房间");
    expect(describe({ seq: 1, kind: "map", at: 0, to: "m1" }, { m1: "黑森州" })).toBe("切换地图：黑森州");
    expect(formatBytes(512)).toBe("512 B");
    expect(formatBytes(2048)).toBe("2.0 KB");
    expect(formatBytes(5 * 1024 * 1024)).toBe("5.00 MB");
    const d = new Date(2026, 11, 13, 9, 5, 3);
    expect(clock(d.getTime())).toBe("09:05:03");
  });
});
