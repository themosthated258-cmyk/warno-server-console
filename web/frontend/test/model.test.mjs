import test from "node:test";
import assert from "node:assert/strict";
import { PROTOCOL, applyEvent, clock, describe, fromSnapshot, onlineTotal } from "../../static/model.js";

const player = (id, name) => ({ id, name, level: 10, elo: 1500, division: 408, coalition: 1, ready: false });
const room = (container, players = [], extra = {}) => ({
  id: "VPS1/" + container, site: "VPS1", container, name: "房间 " + container, map: "map-a", phase: "等待玩家",
  phase_key: "lobby", running: true, log_ok: true, players_max: 20, players_online: players.length,
  source: "rcon", checked_at: null, updated_at: 0, players, ...extra,
});
const snap = () => ({
  seq: 7, updated_at: 1,
  sites: { VPS1: [room("warno-server1", [player("1", "alice")]), room("warno-server2")] },
  status: { VPS1: { ok: true, error: "", latency_ms: 120, at: 1 } },
});

test("和服务器约定的协议版本", () => {
  assert.equal(PROTOCOL, 1);
});

test("从快照建立状态", () => {
  const s = fromSnapshot(snap());
  assert.equal(s.seq, 7);
  assert.deepEqual(Object.keys(s.sites), ["VPS1"]);
  assert.equal(onlineTotal(s), 1);
});

test("进房：加到对应房间，并记入动态", () => {
  let s = fromSnapshot(snap());
  const ev = { seq: 8, kind: "join", at: 5, site: "VPS1", room: "warno-server2", player: player("9", "bob") };
  s = applyEvent(s, ev);
  assert.equal(s.sites.VPS1[1].players.map((p) => p.name).join(), "bob");
  assert.equal(s.sites.VPS1[1].players_online, 1);
  assert.equal(s.sites.VPS1[0].players_online, 1, "别的房间不受影响");
  assert.equal(s.seq, 8);
  assert.equal(s.log.length, 1);
  // 同一个人再来一条同样的事件，不会重复加
  s = applyEvent(s, ev);
  assert.equal(s.sites.VPS1[1].players_online, 1);
  assert.equal(s.log.length, 1, "序号没有往前跳的事件直接忽略");
});

test("出房：从名单里去掉", () => {
  let s = fromSnapshot(snap());
  s = applyEvent(s, { seq: 8, kind: "leave", at: 5, site: "VPS1", room: "warno-server1", player: player("1", "alice") });
  assert.deepEqual(s.sites.VPS1[0].players, []);
  assert.equal(onlineTotal(s), 0);
});

test("换图和阶段变化", () => {
  let s = fromSnapshot(snap());
  s = applyEvent(s, { seq: 8, kind: "map", at: 5, site: "VPS1", room: "warno-server1", frm: "map-a", to: "map-b" });
  s = applyEvent(s, { seq: 9, kind: "phase", at: 5, site: "VPS1", room: "warno-server1", frm: "等待玩家", to: "部署中" });
  assert.equal(s.sites.VPS1[0].map, "map-b");
  assert.equal(s.sites.VPS1[0].phase, "部署中");
});

test("收到不认识的房间的事件：标记需要重新拿全量快照", () => {
  let s = fromSnapshot(snap());
  s = applyEvent(s, { seq: 8, kind: "join", at: 5, site: "VPS1", room: "warno-server9", player: player("2", "x") });
  assert.equal(s.needSnapshot, true);
});

test("快照事件：整体替换，动态记录保留", () => {
  let s = fromSnapshot(snap());
  s = applyEvent(s, { seq: 8, kind: "map", at: 5, site: "VPS1", room: "warno-server1", to: "map-b" });
  const fresh = snap();
  fresh.seq = 20;
  s = applyEvent(s, { seq: 20, kind: "snapshot", at: 6, snapshot: fresh });
  assert.equal(s.seq, 20);
  assert.equal(s.sites.VPS1[0].map, "map-a");
  assert.equal(s.log.length, 1);
});

test("把事件说成人话", () => {
  const maps = { "map-b": "黑森州" };
  assert.equal(describe({ seq: 1, kind: "join", at: 0, player: player("1", "alice") }), "alice 进房");
  assert.equal(describe({ seq: 1, kind: "leave", at: 0, player: player("1", "alice"), reason: "房间消失" }), "alice 出房（房间消失）");
  assert.equal(describe({ seq: 1, kind: "map", at: 0, to: "map-b" }, maps), "换图：黑森州");
  assert.equal(describe({ seq: 1, kind: "map", at: 0, to: "map-z" }, maps), "换图：map-z");
  assert.equal(describe({ seq: 1, kind: "phase", at: 0, frm: "等待玩家", to: "部署中" }), "阶段：等待玩家 → 部署中");
});

test("动态最多保留 100 条", () => {
  let s = fromSnapshot(snap());
  for (let i = 0; i < 130; i++) {
    s = applyEvent(s, { seq: 8 + i, kind: "phase", at: 5, site: "VPS1", room: "warno-server2", to: "阶段" + i });
  }
  assert.equal(s.log.length, 100);
  assert.equal(s.log[0].to, "阶段30");
});

test("时间显示成时分秒", () => {
  const d = new Date(2026, 11, 11, 22, 5, 9);
  assert.equal(clock(d.getTime()), "22:05:09");
});
