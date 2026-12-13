import type { Ev, Player, Room, SiteStatus, Snapshot } from "./types";
import { formatMapTitle } from "./utils/mapMeta";

export const PROTOCOL = 1;
export const LOG_MAX = 120;

export interface State {
  seq: number;
  sites: Record<string, Room[]>;
  status: Record<string, SiteStatus>;
  updated_at: number | null;
  data_version: string;
  log: Ev[];
  needSnapshot: boolean;
}

export function fromSnapshot(s: Snapshot): State {
  return {
    seq: s.seq,
    sites: s.sites || {},
    status: s.status || {},
    updated_at: s.updated_at ?? null,
    data_version: s.data_version || "v1",
    log: [],
    needSnapshot: false,
  };
}

function findRoom(state: State, site?: string, room?: string): Room | null {
  if (!site || !room) return null;
  for (const r of state.sites[site] || []) {
    if (r.container === room) return r;
  }
  return null;
}

function patchRoom(state: State, site: string, room: string, change: (r: Room) => Room): State {
  const list = state.sites[site] || [];
  return {
    ...state,
    sites: { ...state.sites, [site]: list.map((r) => (r.container === room ? change(r) : r)) },
  };
}

/** 将一条 SSE / 轮询事件合并到前端唯一状态树，序号未递增的事件直接忽略。 */
export function applyEvent(state: State, ev: Ev): State {
  if (ev.kind === "snapshot" && ev.snapshot) {
    return { ...fromSnapshot(ev.snapshot), log: state.log };
  }
  if (ev.kind === "ping") return state;
  if (typeof ev.seq === "number" && ev.seq <= state.seq) return state;

  let next: State = {
    ...state,
    seq: typeof ev.seq === "number" ? ev.seq : state.seq,
    updated_at: ev.at || state.updated_at,
  };

  if (ev.kind === "data_version" && ev.data_version) {
    next = { ...next, data_version: ev.data_version };
    return { ...next, log: [...next.log, ev].slice(-LOG_MAX) };
  }

  if (ev.kind === "room_upsert" && ev.site && ev.room_data) {
    const cur = next.sites[ev.site] || [];
    const exists = cur.some((r) => r.container === ev.room_data!.container);
    const updated = exists
      ? cur.map((r) => (r.container === ev.room_data!.container ? ev.room_data! : r))
      : [...cur, ev.room_data].sort((a, b) => a.container.localeCompare(b.container));
    next = { ...next, sites: { ...next.sites, [ev.site]: updated } };
    return { ...next, log: [...next.log, ev].slice(-LOG_MAX) };
  }

  if (ev.kind === "room_remove" && ev.site && ev.room) {
    const cur = next.sites[ev.site] || [];
    next = { ...next, sites: { ...next.sites, [ev.site]: cur.filter((r) => r.container !== ev.room) } };
    return { ...next, log: [...next.log, ev].slice(-LOG_MAX) };
  }

  if (ev.kind === "site_status" && ev.site && ev.status) {
    next = { ...next, status: { ...next.status, [ev.site]: ev.status } };
    return { ...next, log: [...next.log, ev].slice(-LOG_MAX) };
  }

  if (ev.kind === "guard_update") {
    return { ...next, log: [...next.log, ev].slice(-LOG_MAX) };
  }

  if (ev.kind === "rcon_log" || ev.kind === "room_password") {
    return next;
  }

  if (ev.kind === "join" || ev.kind === "leave" || ev.kind === "player_update") {
    const room = findRoom(next, ev.site, ev.room);
    if (!room || !ev.player) {
      next.needSnapshot = true;
    } else if (ev.kind === "join") {
      const sameKey = (p: Player) => (p.id && ev.player!.id ? p.id === ev.player!.id : p.name === ev.player!.name);
      if (!room.players.some(sameKey)) {
        next = patchRoom(next, ev.site!, ev.room!, (r) => ({
          ...r,
          players: [...r.players, ev.player!],
          players_online: r.players.length + 1,
        }));
      }
    } else if (ev.kind === "leave") {
      const sameKey = (p: Player) => (p.id && ev.player!.id ? p.id === ev.player!.id : p.name === ev.player!.name);
      next = patchRoom(next, ev.site!, ev.room!, (r) => {
        const players = r.players.filter((p) => !sameKey(p));
        return { ...r, players, players_online: players.length };
      });
    } else {
      const sameKey = (p: Player) => (p.id && ev.player!.id ? p.id === ev.player!.id : p.name === ev.player!.name);
      next = patchRoom(next, ev.site!, ev.room!, (r) => ({
        ...r,
        players: r.players.map((p) => (sameKey(p) ? { ...p, ...ev.player! } : p)),
      }));
      // 玩家改名/准备/换师不刷屏动态栏
      return next;
    }
  } else if (ev.kind === "map" || ev.kind === "phase" || ev.kind === "room_status") {
    const room = findRoom(next, ev.site, ev.room);
    if (!room) {
      next.needSnapshot = true;
    } else {
      next = patchRoom(next, ev.site!, ev.room!, (r) => {
        if (ev.kind === "map") return { ...r, map: String(ev.to ?? "") };
        if (ev.kind === "phase") return { ...r, phase: String(ev.to ?? "") };
        return {
          ...r,
          running: typeof ev.running === "boolean" ? ev.running : r.running,
          log_ok: typeof ev.log_ok === "boolean" ? ev.log_ok : r.log_ok,
        };
      });
    }
  }

  return { ...next, log: [...next.log, ev].slice(-LOG_MAX) };
}

export function allRooms(state: State): Room[] {
  const out: Room[] = [];
  for (const rooms of Object.values(state.sites)) {
    for (const r of rooms) out.push(r);
  }
  return out;
}

export function onlineTotal(state: State): number {
  let n = 0;
  for (const rooms of Object.values(state.sites)) {
    for (const r of rooms) n += r.players_online;
  }
  return n;
}

export function describe(ev: Ev, maps: Record<string, string> = {}): string {
  const who = ev.player ? ev.player.name : "";
  const mapName = (code: string) => (code ? formatMapTitle(maps[code] || code, code) : "未知地图");
  switch (ev.kind) {
    case "join":
      return `${who} 进入房间`;
    case "leave":
      return `${who} 离开房间${ev.reason ? `（${ev.reason}）` : ""}`;
    case "map":
      return `切换地图：${mapName(String(ev.to ?? ""))}`;
    case "phase":
      return `阶段变化：${ev.frm || "?"} → ${ev.to || "?"}`;
    case "room_status":
      return ev.running ? "房间容器已上线" : "房间容器已停止";
    case "guard_update":
      return `卡组保安规则已更新（${ev.enabled ? "已开启" : "已关闭"}，禁卡 ${ev.banned?.length ?? 0} 项）`;
    case "data_version":
      return `游戏数据已热更新（${ev.data_version}）`;
    case "site_status":
      return `节点 ${ev.site || ""} 状态：${ev.status?.ok ? "正常" : "异常"}`;
    default:
      return ev.kind || "";
  }
}

export function clock(ms: number): string {
  const d = new Date(ms);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
}

export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 1024) return `${Math.max(0, Math.round(bytes || 0))} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}
