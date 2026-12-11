// 把编译好的网页程序放进一个很小的「假浏览器」里跑，检查它收到数据后的表现。
// （真正的浏览器里的效果，要由人打开页面确认。）
import test from "node:test";
import assert from "node:assert/strict";

// ---- 假浏览器 ----
const elements = new Map();
const made = (tag) => ({
  tag, innerHTML: "", textContent: "", className: "", dataset: {},
  setAttribute() {}, addEventListener() {}, style: {},
});
const document = {
  getElementById(id) {
    if (!elements.has(id)) elements.set(id, made("div"));
    return elements.get(id);
  },
  createElement: made,
  addEventListener(type, fn) { document.handlers[type] = fn; },
  handlers: {},
};
const timers = [];
const window = {
  setInterval(fn, ms) { timers.push({ fn, ms }); return timers.length; },
  clearInterval() {}, setTimeout(fn, ms) { timers.push({ fn, ms }); return timers.length; },
  clearTimeout() {},
};
let lastSource = null;
class EventSource {
  constructor(url) { this.url = url; this.listeners = {}; this.closed = false; lastSource = this; }
  addEventListener(kind, fn) { (this.listeners[kind] ||= []).push(fn); }
  close() { this.closed = true; }
  emit(kind, data) { for (const fn of this.listeners[kind] || []) fn({ data: JSON.stringify(data) }); }
}
const player = (id, name) => ({ id, name, level: 10, elo: 1500, division: 408, coalition: 1, ready: false });
const room = (container, players) => ({
  id: "VPS1/" + container, site: "VPS1", container, name: "房间 " + container, map: "map-a",
  phase: "等待玩家", phase_key: "lobby", running: true, log_ok: true, players_max: 20,
  players_online: players.length, source: "rcon", checked_at: null, updated_at: 0, players,
});
const hello = {
  protocol: 1, version: "0.1.0", maps: { "map-a": "暗流" },
  snapshot: { seq: 7, updated_at: 1, sites: { VPS1: [room("warno-server1", [player("1", "alice")])] },
    status: { VPS1: { ok: true, error: "", latency_ms: 120, at: 1 } } },
};
let pollAnswer = { events: [], last_seq: 7 };
let asked = [];
globalThis.window = window;
globalThis.document = document;
globalThis.EventSource = EventSource;
globalThis.fetch = async (url) => {
  asked.push(url);
  const body = url.startsWith("api/poll") ? pollAnswer : hello;
  return { json: async () => JSON.parse(JSON.stringify(body)) };
};

const settle = async () => { for (let i = 0; i < 20; i++) await new Promise((r) => setTimeout(r, 5)); };

await import("../../static/app.js");

test("打开页面：拿到快照并开始推送", async () => {
  let tries = 0;
  while (!lastSource && tries++ < 100) await new Promise((r) => setTimeout(r, 10));
  assert.ok(lastSource, "应该已经连上推送");
  assert.equal(lastSource.url, "api/events?since=7");
  const app = document.getElementById("app").innerHTML;
  assert.match(app, /房间 warno-server1/);
  assert.match(app, /暗流/);
  assert.match(app, /<b>1<\/b>\/20/);
  assert.match(app, /在线 1 人|延迟 120 毫秒/);
  lastSource.onopen();
  assert.equal(document.getElementById("mode").textContent, "推送中");
});

test("推送来了一条进房：名单和人数马上更新", async () => {
  lastSource.emit("join", { seq: 8, kind: "join", at: 1700000000, site: "VPS1", room: "warno-server1", player: player("2", "bob") });
  const app = document.getElementById("app").innerHTML;
  assert.match(app, /<b>2<\/b>\/20/);
  assert.match(app, /bob 进房/);
  assert.equal(document.getElementById("total").textContent, "在线 2 人");
});

test("点一个房间：显示玩家名单", async () => {
  const btn = { dataset: { id: "VPS1/warno-server1" } };
  const target = { closest: (sel) => (sel === "button.room" ? btn : null) };
  document.handlers.click({ target });
  const app = document.getElementById("app").innerHTML;
  assert.match(app, /table class="players"/);
  assert.match(app, /alice/);
  assert.match(app, /map-a|暗流/);
});

test("推送连续失败 3 次：改用轮询，数据照样更新", async () => {
  lastSource.onerror();
  lastSource.onerror();
  assert.equal(lastSource.closed, false, "还没到 3 次，先自己重连");
  assert.match(document.getElementById("mode").textContent, /重连/);
  lastSource.onerror();
  assert.equal(lastSource.closed, true, "第 3 次失败后关掉推送");
  assert.equal(document.getElementById("mode").textContent, "轮询中");
  assert.ok(timers.some((t) => t.ms === 2000), "应该开始每 2 秒轮询一次");

  pollAnswer = { events: [{ seq: 9, kind: "leave", at: 1700000001, site: "VPS1", room: "warno-server1", player: player("2", "bob") }], last_seq: 9 };
  const poll = timers.find((t) => t.ms === 2000).fn;
  await poll();
  await settle();
  assert.match(document.getElementById("app").innerHTML, /<b>1<\/b>\/20/);
  assert.ok(asked.some((u) => u === "api/poll?since=8"));
});

test("每秒更新一次「数据 N 秒前」", () => {
  const tick = timers.find((t) => t.ms === 1000).fn;
  tick();
  assert.match(document.getElementById("fresh").textContent, /数据 \d+ 秒前/);
});
