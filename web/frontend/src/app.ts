// 网页版只读看板的界面逻辑：连服务器、画房间卡片、玩家名单和最近动态。
import {
  PROTOCOL, applyEvent, clock, describe, fromSnapshot, onlineTotal,
  type Ev, type Player, type Room, type SiteStatus, type Snapshot, type State,
} from "./model.js";

const SSE_FAILS_BEFORE_POLL = 3;   // 推送连续失败几次后改用轮询
const POLL_MS = 2000;              // 轮询间隔
const SSE_RETRY_MS = 30000;        // 轮询期间多久试一次推送
const STALE_S = 15;                // 多少秒没消息算「数据不新鲜」

interface Hello {
  protocol: number;
  version: string;
  seq: number;
  snapshot: Snapshot;
  maps: Record<string, string>;
}

let state: State | null = null;
let maps: Record<string, string> = {};
let selected: string | null = null;
let mode = "连接中";
let lastAt = 0;
let sseFails = 0;
let es: EventSource | null = null;
let pollTimer: number | null = null;
let retryTimer: number | null = null;

const $ = (id: string) => document.getElementById(id)!;
const esc = (s: unknown) =>
  String(s ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]!));
const mapName = (code: string) => maps[code] || code || "未知地图";

function setMode(text: string, cls = "") {
  mode = text;
  const el = $("mode");
  el.textContent = mode;
  el.className = "badge " + cls;
}

function tickFresh() {
  const el = $("fresh");
  const age = lastAt ? Math.max(0, Math.round((Date.now() - lastAt) / 1000)) : null;
  el.textContent = age === null ? "还没有数据" : "数据 " + age + " 秒前";
  el.className = "badge " + (age === null || age > STALE_S ? "bad" : "ok");
}

// ---------------------------------------------------------------- 画界面
function roomCard(r: Room) {
  const stateText = !r.running ? "房间没有在运行" : !r.log_ok ? "读不到房间日志" : r.phase || "—";
  const cls = r.running && r.log_ok ? "ok" : "bad";
  return `
    <button class="room${selected === r.id ? " selected" : ""}" data-id="${esc(r.id)}">
      <div class="room-name" title="${esc(r.name)}">${esc(r.name || r.container)}</div>
      <div class="room-map" title="${esc(r.map)}">${esc(mapName(r.map))}</div>
      <div class="room-meta">
        <span class="dot ${cls}"></span>${esc(stateText)}
        <span class="count"><b>${r.players_online}</b>/${r.players_max || "?"}</span>
      </div>
      <div class="room-id">${esc(r.container)}</div>
    </button>`;
}

function siteHeader(name: string, rooms: Room[], st?: SiteStatus) {
  const online = rooms.reduce((n, r) => n + r.players_online, 0);
  let info = rooms.length + " 个房间 · 在线 " + online + " 人";
  if (st && !st.ok) info += " · " + (st.error || "连不上");
  else if (st && st.latency_ms !== null) info += " · 延迟 " + st.latency_ms + " 毫秒";
  return `
    <section class="site${st && !st.ok ? " down" : ""}">
      <h2>${esc(name)} <small>${esc(info)}</small></h2>
      <div class="grid">${rooms.map(roomCard).join("") || '<div class="empty">这台服务器上没有房间</div>'}</div>
    </section>`;
}

function detailPanel(): string {
  if (!state || !selected) {
    return `<div class="hint">点一个房间，查看里面的玩家名单。</div>`;
  }
  const room = Object.values(state.sites).flat().find((r) => r.id === selected);
  if (!room) return `<div class="hint">这个房间不在最新的数据里。</div>`;
  const rows: string[] = [];
  const info: [string, string][] = [
    ["地图", mapName(room.map)],
    ["阶段", room.phase || "—"],
    ["人数", room.players_online + " / " + (room.players_max || "?")],
    ["容器", room.container],
  ];
  if (!room.running) rows.push('<div class="warn">房间没有在运行</div>');
  if (!room.log_ok) rows.push('<div class="warn">读不到这个房间的日志</div>');
  rows.push(`<dl class="info">${info.map(([k, v]) => `<dt>${esc(k)}</dt><dd>${esc(v)}</dd>`).join("")}</dl>`);
  rows.push(playerTable(room.players));
  return `<h2>${esc(room.name || room.container)}</h2>${rows.join("")}`;
}

function playerTable(players: Player[]): string {
  if (!players.length) return '<div class="empty">现在没有玩家</div>';
  const sorted = [...players].sort((a, b) => (b.level ?? 0) - (a.level ?? 0) || a.name.localeCompare(b.name));
  return `
    <table class="players">
      <thead><tr><th>玩家</th><th>等级</th><th>ELO</th><th>状态</th></tr></thead>
      <tbody>${sorted.map((p) => `
        <tr><td>${esc(p.name)}</td><td>${p.level ?? "—"}</td><td>${p.elo ?? "—"}</td>
        <td>${p.ready ? "已准备" : "未准备"}</td></tr>`).join("")}
      </tbody>
    </table>`;
}

function feed(): string {
  if (!state || !state.log.length) return '<div class="empty">还没有进出记录</div>';
  const where = (ev: Ev) => (ev.site && ev.room ? esc(ev.site + " / " + ev.room) + "　" : "");
  return state.log.slice(-30).reverse().map((ev) =>
    `<li><span class="time">${clock(ev.at * 1000)}</span>${where(ev)}${esc(describe(ev, maps))}</li>`).join("");
}

function render() {
  if (!state) return;
  $("total").textContent = "在线 " + onlineTotal(state) + " 人";
  const names = Object.keys(state.sites).sort();
  $("app").innerHTML = `
    <div class="sites">${names.map((n) => siteHeader(n, state!.sites[n], state!.status[n])).join("")}</div>
    <div class="side">
      <div class="panel" id="detail">${detailPanel()}</div>
      <div class="panel"><h2>最近动态</h2><ul class="feed">${feed()}</ul></div>
    </div>`;
  setMode(mode, mode === "推送中" ? "ok" : mode === "轮询中" ? "warn" : "bad");
}

// ---------------------------------------------------------------- 收数据
function handle(ev: Ev) {
  lastAt = Date.now();
  tickFresh();
  if (!state || ev.kind === "ping") return;
  state = applyEvent(state, ev);
  if (state.needSnapshot) {
    state.needSnapshot = false;
    void resync();
    return;
  }
  render();
}

function openSse() {
  if (!state) return;
  if (es) es.close();
  es = new EventSource("api/events?since=" + state.seq);
  es.onopen = () => {
    sseFails = 0;
    setMode("推送中", "ok");
  };
  for (const kind of ["snapshot", "join", "leave", "map", "phase", "ping"]) {
    es.addEventListener(kind, (m) => {
      try {
        handle(JSON.parse((m as MessageEvent).data));
      } catch { /* 一条坏数据不影响后面的 */ }
    });
  }
  es.onerror = () => {
    sseFails++;
    if (sseFails >= SSE_FAILS_BEFORE_POLL) {
      es!.close();
      es = null;
      startPolling();
    } else {
      setMode("连接中断，正在重连", "bad");
    }
  };
}

function stopPolling() {
  if (pollTimer !== null) window.clearInterval(pollTimer);
  if (retryTimer !== null) window.clearTimeout(retryTimer);
  pollTimer = retryTimer = null;
}

function startPolling() {
  if (pollTimer !== null) return;
  setMode("轮询中", "warn");
  pollTimer = window.setInterval(pollOnce, POLL_MS);
  retryTimer = window.setTimeout(() => {
    stopPolling();
    openSse();
  }, SSE_RETRY_MS);
}

async function pollOnce() {
  if (!state) return;
  try {
    const r = await fetch("api/poll?since=" + state.seq, { cache: "no-store" });
    const d = await r.json();
    if (d.snapshot) handle({ seq: d.snapshot.seq, kind: "snapshot", at: Date.now() / 1000, snapshot: d.snapshot });
    for (const ev of d.events || []) handle(ev);
    if (es) es.close(); // 轮询期间拿到的数据已经是最新的，重连推送时从当前序号开始
  } catch { /* 下一轮再试 */ }
}

async function resync() {
  try {
    const r = await fetch("api/hello", { cache: "no-store" });
    const d = (await r.json()) as Hello;
    state = fromSnapshot(d.snapshot);
    if (es) {
      es.close();
      openSse();
    }
    render();
  } catch { /* 等下一条数据或下次轮询 */ }
}

async function start() {
  let d: Hello;
  try {
    const r = await fetch("api/hello", { cache: "no-store" });
    d = (await r.json()) as Hello;
  } catch {
    $("app").innerHTML = '<div class="warn">拿不到数据：网页服务没有启动，或者已经停止。</div>';
    setMode("已断开", "bad");
    window.setTimeout(start, 3000);
    return;
  }
  if (d.protocol !== PROTOCOL) {
    $("app").innerHTML = '<div class="warn">网页文件和网页服务的版本对不上，请按 Ctrl+F5 刷新页面。</div>';
    return;
  }
  maps = d.maps || {};
  state = fromSnapshot(d.snapshot);
  lastAt = Date.now();
  if (selected && !Object.values(state.sites).flat().some((r) => r.id === selected)) selected = null;
  render();
  tickFresh();
  openSse();
}

document.addEventListener("click", (e) => {
  const target = e.target as HTMLElement;
  const btn = target.closest("button.room") as HTMLElement | null;
  if (btn && btn.dataset.id) {
    selected = btn.dataset.id;
    render();
  }
});

window.setInterval(tickFresh, 1000);
void start();
