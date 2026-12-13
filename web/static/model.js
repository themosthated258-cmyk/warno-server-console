// 网页版只读看板的数据逻辑（不碰界面，方便单独测试）。
// 和 web/warno_web.py 约定：
//   快照 = { seq, sites: { 服务器名: [房间] }, status, updated_at }
//   事件 = { seq, kind, at, ... }，kind 取值：snapshot / join / leave / map / phase / ping
export const PROTOCOL = 1;
export const LOG_MAX = 100;
export function fromSnapshot(s) {
    return {
        seq: s.seq,
        sites: s.sites || {},
        status: s.status || {},
        updated_at: s.updated_at ?? null,
        log: [],
        needSnapshot: false,
    };
}
function findRoom(state, site, room) {
    if (!site || !room)
        return null;
    for (const r of state.sites[site] || []) {
        if (r.container === room)
            return r;
    }
    return null;
}
function patchRoom(state, site, room, change) {
    const list = state.sites[site] || [];
    return {
        ...state,
        sites: { ...state.sites, [site]: list.map((r) => (r.container === room ? change(r) : r)) },
    };
}
/** 把一条事件用到当前数据上，返回新的状态。序号不往前跳的事件直接忽略。 */
export function applyEvent(state, ev) {
    if (ev.kind === "snapshot" && ev.snapshot) {
        return { ...fromSnapshot(ev.snapshot), log: state.log };
    }
    if (ev.kind === "ping")
        return state;
    if (typeof ev.seq === "number" && ev.seq <= state.seq)
        return state;
    let next = { ...state, seq: typeof ev.seq === "number" ? ev.seq : state.seq };
    if (ev.kind === "join" || ev.kind === "leave") {
        const room = findRoom(next, ev.site, ev.room);
        if (!room || !ev.player) {
            next.needSnapshot = true;
        }
        else if (ev.kind === "join") {
            if (!room.players.some((p) => p.id === ev.player.id && p.name === ev.player.name)) {
                next = patchRoom(next, ev.site, ev.room, (r) => ({
                    ...r,
                    players: [...r.players, ev.player],
                    players_online: r.players.length + 1,
                }));
            }
        }
        else {
            next = patchRoom(next, ev.site, ev.room, (r) => {
                const players = r.players.filter((p) => !(p.id === ev.player.id && p.name === ev.player.name));
                return { ...r, players, players_online: players.length };
            });
        }
    }
    else if (ev.kind === "map" || ev.kind === "phase") {
        const room = findRoom(next, ev.site, ev.room);
        if (!room) {
            next.needSnapshot = true;
        }
        else {
            next = patchRoom(next, ev.site, ev.room, (r) => ev.kind === "map" ? { ...r, map: String(ev.to ?? "") } : { ...r, phase: String(ev.to ?? "") });
        }
    }
    return { ...next, log: [...next.log, ev].slice(-LOG_MAX) };
}
export function onlineTotal(state) {
    let n = 0;
    for (const rooms of Object.values(state.sites)) {
        for (const r of rooms)
            n += r.players_online;
    }
    return n;
}
/** 把一条事件说成一句人话。 */
export function describe(ev, maps = {}) {
    const who = ev.player ? ev.player.name : "";
    const mapName = (code) => maps[code] || code || "未知地图";
    switch (ev.kind) {
        case "join":
            return `${who} 进房`;
        case "leave":
            return `${who} 出房${ev.reason ? "（" + ev.reason + "）" : ""}`;
        case "map":
            return `换图：${mapName(String(ev.to ?? ""))}`;
        case "phase":
            return `阶段：${ev.frm || "—"} → ${ev.to || "—"}`;
        default:
            return ev.kind;
    }
}
export function clock(ms) {
    const d = new Date(ms);
    const p = (n) => String(n).padStart(2, "0");
    return `${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}`;
}
