/** 房间密码在前端的同步与三态展示辅助（纯函数，便于单测）。 */

export interface RoomPasswordRoomRef {
  id?: string;
  container?: string;
}

export interface RoomPasswordState {
  state: "plain" | "set_hidden" | "unset";
  plainText: string;
  canCopy: boolean;
  canClear: boolean;
}

/**
 * 规范化服务端下发的 room_passwords 映射：
 * - 空对象表示所有房间密码已清空（不能用合并/保留旧值）
 * - 丢弃空密码键，避免残留已清除的房间密码
 */
export function normalizeRoomPasswords(
  incoming: Record<string, string> | null | undefined
): Record<string, string> {
  const next: Record<string, string> = {};
  if (!incoming || typeof incoming !== "object") return next;
  for (const [rawKey, rawVal] of Object.entries(incoming)) {
    const key = String(rawKey || "").trim();
    const pw = rawVal == null ? "" : String(rawVal).trim();
    if (key && pw) next[key] = pw;
  }
  return next;
}

/** 查找某房间的明文密码：同时兼容 canonical 键（site/container 或单节点裸容器名） */
export function lookupRoomPassword(
  passwords: Record<string, string> | null | undefined,
  room: RoomPasswordRoomRef | null | undefined
): string {
  if (!passwords || !room) return "";
  const id = String(room.id || "").trim();
  const container = String(room.container || "").trim();
  if (id) {
    const hit = passwords[id];
    if (hit) return String(hit).trim();
  }
  if (container) {
    const hit = passwords[container];
    if (hit) return String(hit).trim();
  }
  return "";
}

/**
 * 把单个房间的密码更新（设置或清空）写入映射。
 * - 同时更新/清理已有别名键（例如单节点后端用裸容器名作 canonical 键）
 * - 多节点下不会误改其它节点同名容器
 */
export function applyRoomPasswordUpdate(
  current: Record<string, string> | null | undefined,
  opts: { roomKey: string; container?: string; password: string }
): Record<string, string> {
  const key = String(opts.roomKey || "").trim();
  const next = { ...(current || {}) };
  if (!key) return next;
  const clean = String(opts.password ?? "").trim();
  const container =
    String(opts.container || "").trim() ||
    (key.includes("/") ? key.slice(key.indexOf("/") + 1).trim() : "");
  const aliases = new Set<string>([key]);
  if (container) aliases.add(container);

  for (const alias of aliases) {
    if (!alias) continue;
    if (clean) {
      if (alias === key || next[alias] !== undefined) next[alias] = clean;
    } else {
      delete next[alias];
    }
  }
  return next;
}

/** 房间密码状态三态：明文可见 / 已设但明文不可见 / 未设置 */
export function resolveRoomPasswordState(input: {
  plainPassword?: string | null;
  passwordSet?: boolean;
  canRoomOps?: boolean;
  canViewPlain?: boolean;
}): RoomPasswordState {
  const plain = String(input.plainPassword ?? "").trim();
  const canViewPlain = input.canViewPlain !== false;
  const canClear = !!input.canRoomOps && canViewPlain;
  if (plain && canViewPlain) {
    return { state: "plain", plainText: plain, canCopy: true, canClear };
  }
  if (plain || input.passwordSet) {
    return { state: "set_hidden", plainText: "", canCopy: false, canClear };
  }
  return { state: "unset", plainText: "", canCopy: false, canClear: false };
}
