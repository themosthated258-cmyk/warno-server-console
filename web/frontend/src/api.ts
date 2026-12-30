import type {
  AppUpgradeApplyResponse,
  AppUpgradeLogResponse,
  AppUpgradeNodesResponse,
  AppUpdateNoticeResponse,
  AuditLogItem,
  AuthMeResponse,
  BanDetail,
  BanRoomResult,
  BanSyncPersist,
  BansDiffSummary,
  ConfigSnapshotItem,
  DataSyncCheckResponse,
  DataSyncPullAsyncResponse,
  DataSyncStatusResponse,
  DataUpdateNoticeResponse,
  DecodedDeck,
  DivisionCatalog,
  DivisionSummary,
  GuardConfig,
  GuardUnit,
  MapItem,
  MatchHistoryItem,
  ObservabilitySnapshot,
  PermKey,
  PlayerArchiveItem,
  PlayerDeckHistoryItem,
  RconHistoryItem,
  RoleKey,
  RoomBackupItem,
  RoomVariablesResponse,
  RoomRconItem,
  SaveVariablesResponse,
  Snapshot,
  StatsOverviewResponse,
  TelemetryResponse,
  TrafficSnapshot,
  UnitBrief,
  UserInfo,
  WhatsNewResponse,
} from "./types";

export class ApiError extends Error {
  status: number;
  retryAfter?: number;
  details?: unknown;
  requestId?: string;
  constructor(
    message: string,
    status: number,
    retryAfter?: number,
    details?: unknown,
    requestId?: string
  ) {
    super(message);
    this.status = status;
    this.retryAfter = retryAfter;
    this.details = details;
    this.requestId = requestId;
  }
}

let onUnauthorized: (() => void) | null = null;
export function setUnauthorizedHandler(fn: (() => void) | null) {
  onUnauthorized = fn;
}

let onBuildId: ((buildId: string) => void) | null = null;
export function setBuildIdHandler(fn: (buildId: string) => void) {
  onBuildId = fn;
}

async function req<T>(url: string, init: RequestInit = {}): Promise<T> {
  const headers: Record<string, string> = {
    ...(init.headers as Record<string, string> | undefined),
  };
  if (init.body !== undefined && !headers["Content-Type"]) {
    headers["Content-Type"] = "application/json";
  }
  const resp = await fetch(url, {
    credentials: "same-origin",
    cache: "no-store",
    ...init,
    headers,
  });
  const buildId = resp.headers.get("X-Warno-Build");
  if (buildId && onBuildId) {
    onBuildId(buildId);
  }
  let data: any = null;
  try {
    data = await resp.json();
  } catch {
    data = null;
  }
  if (!resp.ok) {
    if (resp.status === 401 && onUnauthorized && !url.startsWith("/api/auth/login")) {
      onUnauthorized();
    }
    const retryAfter = resp.headers.get("Retry-After");
    const requestId = resp.headers.get("X-Request-Id") || undefined;
    const rawMsg =
      (data && (data.error || (Array.isArray(data.errors) ? data.errors.join("；") : ""))) ||
      `请求失败 (${resp.status})`;
    const msg = requestId ? `${rawMsg} [单号: ${requestId}]` : rawMsg;
    throw new ApiError(
      msg,
      resp.status,
      retryAfter ? Number(retryAfter) : undefined,
      data,
      requestId
    );
  }
  return data as T;
}

export const api = {
  authMe: () => req<AuthMeResponse>("/api/auth/me"),
  login: (username: string, password: string) =>
    req<{ ok: boolean; user: UserInfo }>("/api/auth/login", {
      method: "POST",
      body: JSON.stringify({ username, password }),
    }),
  logout: () => req<{ ok: boolean }>("/api/auth/logout", { method: "POST" }),
  changePassword: (old_password: string, new_password: string) =>
    req<{ ok: boolean; revoked_other_sessions: number }>("/api/auth/change-password", {
      method: "POST",
      body: JSON.stringify({ old_password, new_password }),
    }),

  hello: () =>
    req<{
      ok: boolean;
      protocol: number;
      version: string;
      seq: number;
      snapshot: Snapshot;
      maps: Record<string, string>;
      room_passwords?: Record<string, string>;
      user: UserInfo | null;
      ui_build_id?: string;
    }>("/api/hello"),

  poll: (since: number) =>
    req<{
      ok: boolean;
      events?: any[];
      snapshot?: Snapshot;
      last_seq: number;
      room_passwords?: Record<string, string>;
      ui_build_id?: string;
    }>(
      `/api/poll?since=${encodeURIComponent(String(since))}`
    ),

  metaMaps: () => req<{ ok: boolean; maps: MapItem[] }>("/api/meta/maps"),
  metaUnits: () => req<{ ok: boolean; units: UnitBrief[] }>("/api/meta/units"),

  divisions: () => req<{ ok: boolean; divisions: DivisionSummary[] }>("/api/deck/divisions"),
  divisionCatalog: (divId: number) =>
    req<{ ok: boolean; division: DivisionCatalog }>(`/api/deck/divisions/${divId}`),
  decodeDeck: (code: string, banned_ids?: number[]) =>
    req<DecodedDeck>("/api/deck/decode", {
      method: "POST",
      body: JSON.stringify({ code, banned_ids }),
    }),
  validateDeck: (payload: {
    division: number;
    cards: Array<{ uid: number; tid: number; xp: number }>;
    version?: number;
    modded?: number;
    tail?: string;
  }) =>
    req<{
      ok: boolean;
      deck_code?: string;
      errors?: string[];
      ap_used: number;
      ap_max: number;
      cat_slots: Record<string, number>;
      cat_ap: Record<string, number>;
      card_count?: number;
    }>("/api/deck/validate", {
      method: "POST",
      body: JSON.stringify(payload),
    }),

  // 房间操作
  getPlayerDeck: (room: string, playerId: string) =>
    req<{
      ok: boolean;
      room: string;
      player_id: string;
      name: string;
      division: number | null;
      coalition: number | null;
      deck_code: string;
      deck?: DecodedDeck;
      catalog?: DivisionCatalog | null;
      guard?: { enabled: boolean; banned: Array<{ id: number; name?: string }> };
    }>(`/api/rooms/${encodeURIComponent(room)}/deck/${encodeURIComponent(playerId)}`),

  pushDeck: (room: string, player_id: string, deck_code: string) =>
    req<{
      ok: boolean;
      command: string;
      reply: string;
      verified?: boolean;
      actual_code?: string;
    }>(
      `/api/rooms/${encodeURIComponent(room)}/deck-push`,
      { method: "POST", body: JSON.stringify({ player_id, deck_code }) }
    ),

  roomPins: (room: string) =>
    req<{ ok: boolean; room: string; pins: import("./types").DeckPinItem[] }>(
      `/api/rooms/${encodeURIComponent(room)}/pins`
    ),

  setDeckPin: (
    room: string,
    payload: {
      player_id: string;
      player_name?: string;
      deck_code?: string;
      mode: "any_division" | "by_division" | "alliance_only";
      lock_alliance?: 0 | 1 | null;
      scope?: "room" | "cluster";
      persistent?: boolean;
      expires_at?: number | null;
    }
  ) =>
    req<{
      ok: boolean;
      pin: import("./types").DeckPinItem;
      pushed: boolean;
      conflict_alliance: boolean;
      push_error?: string | null;
      pins: import("./types").DeckPinItem[];
    }>(`/api/rooms/${encodeURIComponent(room)}/deck-pin`, {
      method: "POST",
      body: JSON.stringify(payload),
    }),

  removeDeckPin: (
    room: string,
    player_id: string,
    division_id?: number,
    mode?: "any_division" | "by_division" | "alliance_only"
  ) =>
    req<{ ok: boolean; removed: number; pins: import("./types").DeckPinItem[] }>(
      `/api/rooms/${encodeURIComponent(room)}/deck-unpin`,
      {
        method: "POST",
        body: JSON.stringify({
          player_id,
          ...(division_id != null ? { division_id } : {}),
          mode: mode ?? null,
        }),
      }
    ),

  kick: (room: string, player_id: string) =>
    req<{ ok: boolean; command: string; reply: string }>(
      `/api/rooms/${encodeURIComponent(room)}/kick`,
      { method: "POST", body: JSON.stringify({ player_id }) }
    ),

  switchSide: (room: string, player_id: string, alliance: 0 | 1) =>
    req<{ ok: boolean; command: string; reply: string }>(
      `/api/rooms/${encodeURIComponent(room)}/switch-side`,
      { method: "POST", body: JSON.stringify({ player_id, alliance }) }
    ),

  rename: (room: string, player_id: string, name: string) =>
    req<{ ok: boolean; command: string; reply: string }>(
      `/api/rooms/${encodeURIComponent(room)}/rename`,
      { method: "POST", body: JSON.stringify({ player_id, name }) }
    ),

  ban: (
    room: string,
    player_id: string | string[],
    hours: number,
    rooms: string[],
    opts?: { reason?: string; merge_all?: boolean; scope?: "room" | "global" }
  ) => {
    const payload: Record<string, unknown> = {
      hours,
      rooms,
      reason: opts?.reason || "",
      merge_all: Boolean(opts?.merge_all),
      scope: opts?.scope || (rooms.length > 1 ? "global" : "room"),
    };
    if (Array.isArray(player_id)) payload.player_ids = player_id;
    else payload.player_id = player_id;
    return req<{
      ok: boolean;
      command: string;
      reply: string;
      summary?: string;
      rooms_count?: number;
      rcon_ok_count?: number;
      file_ok_count?: number;
      per_room?: BanRoomResult[];
      persist?: BanSyncPersist;
    }>(
      `/api/rooms/${encodeURIComponent(room)}/ban`,
      { method: "POST", body: JSON.stringify(payload) }
    );
  },

  unban: (
    room: string,
    player_id: string | string[],
    rooms: string[],
    opts?: { merge_all?: boolean }
  ) => {
    const payload: Record<string, unknown> = {
      rooms,
      merge_all: Boolean(opts?.merge_all),
    };
    if (Array.isArray(player_id)) payload.player_ids = player_id;
    else payload.player_id = player_id;
    return req<{
      ok: boolean;
      command: string;
      reply: string;
      summary?: string;
      rooms_count?: number;
      rcon_ok_count?: number;
      file_ok_count?: number;
      per_room?: BanRoomResult[];
      persist?: BanSyncPersist;
    }>(
      `/api/rooms/${encodeURIComponent(room)}/unban`,
      { method: "POST", body: JSON.stringify(payload) }
    );
  },

  banSync: (
    room: string,
    payload: {
      rooms: string[];
      add_ids?: string[];
      remove_ids?: string[];
      hours?: number;
      merge_all?: boolean;
      reason?: string;
      exclude_ids?: string[];
      dry_run?: boolean;
    }
  ) =>
    req<{ ok: boolean; dry_run?: boolean; persist: BanSyncPersist }>(
      `/api/rooms/${encodeURIComponent(room)}/ban-sync`,
      { method: "POST", body: JSON.stringify(payload) }
    ),

  getBans: (room: string) =>
    req<{ ok: boolean; room: string; bans: Record<string, string>; details?: Record<string, BanDetail> }>(
      `/api/rooms/${encodeURIComponent(room)}/bans`
    ),

  getBansDiff: (room: string) =>
    req<BansDiffSummary>(`/api/rooms/${encodeURIComponent(room)}/bans-diff`),

  changeMap: (room: string, map: string) =>
    req<{ ok: boolean; command: string; reply: string }>(
      `/api/rooms/${encodeURIComponent(room)}/map`,
      { method: "POST", body: JSON.stringify({ map }) }
    ),

  /** BUG-042：直接读服务器真实 maps.txt / maps.ini，打开页面/冲突后刷新都用它 */
  getRotation: (room: string) =>
    req<{
      ok: boolean;
      room: string;
      maps: string[];
      source?: string;
      maps_file?: string;
      maps_ini_ok?: boolean;
      warning?: string;
    }>(`/api/rooms/${encodeURIComponent(room)}/rotation`),

  /** expect = 打开页面时看到的轮换池；采集器比对不一致会返回 409（ApiError） */
  setRotation: (
    room: string,
    maps: string[],
    opts?: { expect?: string[]; confirmDrop?: boolean }
  ) => {
    const payload: { maps: string[]; expect?: string[]; confirm_drop?: boolean } = { maps };
    if (opts && opts.expect !== undefined) payload.expect = opts.expect;
    if (opts && opts.confirmDrop) payload.confirm_drop = true;
    return req<{
      ok: boolean;
      count: number;
      maps?: string[];
      maps_file?: string;
      created?: boolean;
      dropped?: string[];
      note?: string;
      code?: string;
      error?: string;
    }>(`/api/rooms/${encodeURIComponent(room)}/rotation`, {
      method: "POST",
      body: JSON.stringify(payload),
    });
  },

  applySetting: (room: string, key: string, value: string | number) =>
    req<{ ok: boolean; command: string; reply: string; persisted: boolean }>(
      `/api/rooms/${encodeURIComponent(room)}/setting`,
      { method: "POST", body: JSON.stringify({ key, value }) }
    ),

  /** 读取服务器真实 variables.ini（只读；can_edit=false 时值/密码已脱敏） */
  getRoomVariables: (room: string) =>
    req<RoomVariablesResponse>(`/api/rooms/${encodeURIComponent(room)}/variables`),

  /** 写入 variables.ini（需 config_edit）；带 expected_sha256 冲突时返回 409 */
  saveRoomVariables: (
    room: string,
    entries: Array<{ key: string; value: string }>,
    opts?: { expected_sha256?: string; also_apply_rcon?: boolean }
  ) => {
    const payload: {
      entries: Array<{ key: string; value: string }>;
      expected_sha256?: string;
      also_apply_rcon?: boolean;
    } = { entries };
    if (opts && opts.expected_sha256 !== undefined) payload.expected_sha256 = opts.expected_sha256;
    if (opts && opts.also_apply_rcon !== undefined) payload.also_apply_rcon = opts.also_apply_rcon;
    return req<SaveVariablesResponse>(`/api/rooms/${encodeURIComponent(room)}/variables`, {
      method: "POST",
      body: JSON.stringify(payload),
    });
  },

  restartRoom: (room: string) =>
    req<{ ok: boolean; results?: Record<string, string> }>(
      `/api/rooms/${encodeURIComponent(room)}/restart`,
      { method: "POST", body: JSON.stringify({}) }
    ),

  getGuard: (room: string) =>
    req<GuardConfig>(`/api/rooms/${encodeURIComponent(room)}/guard`),

  saveGuard: (room: string, enabled: boolean, banned: GuardUnit[]) =>
    req<GuardConfig>(`/api/rooms/${encodeURIComponent(room)}/guard`, {
      method: "POST",
      body: JSON.stringify({ enabled, banned }),
    }),

  rcon: (room: string, command: string) =>
    req<{ ok: boolean; command: string; reply: string }>(
      `/api/rooms/${encodeURIComponent(room)}/rcon`,
      { method: "POST", body: JSON.stringify({ command }) }
    ),

  roomRconHistory: (room: string, limit = 80) =>
    req<{ ok: boolean; room: string; items: RoomRconItem[] }>(
      `/api/rooms/${encodeURIComponent(room)}/rcon-history?limit=${encodeURIComponent(String(limit))}`
    ),

  // 超级管理员接口
  listUsers: () => req<{ ok: boolean; users: UserInfo[] }>("/api/admin/users"),
  createUser: (payload: {
    username: string;
    password: string;
    display_name?: string;
    role: RoleKey;
    permissions: PermKey[];
    allowed_rooms: string[];
    enabled?: boolean;
  }) => req<{ ok: boolean; user: UserInfo }>("/api/admin/users", {
    method: "POST",
    body: JSON.stringify(payload),
  }),
  updateUser: (
    username: string,
    payload: Partial<{
      display_name: string;
      role: RoleKey;
      permissions: PermKey[];
      allowed_rooms: string[];
      enabled: boolean;
      password: string;
    }>
  ) =>
    req<{ ok: boolean; user: UserInfo }>(`/api/admin/users/${encodeURIComponent(username)}`, {
      method: "PATCH",
      body: JSON.stringify(payload),
    }),
  deleteUser: (username: string) =>
    req<{ ok: boolean; deleted: string }>(`/api/admin/users/${encodeURIComponent(username)}`, {
      method: "DELETE",
    }),

  auditLogs: (params: { username?: string; action?: string; room?: string; limit?: number } = {}) => {
    const q = new URLSearchParams();
    if (params.username) q.set("username", params.username);
    if (params.action) q.set("action", params.action);
    if (params.room) q.set("room", params.room);
    if (params.limit) q.set("limit", String(params.limit));
    return req<{ ok: boolean; items: AuditLogItem[] }>(`/api/admin/audit?${q.toString()}`);
  },

  rconHistory: (params: { username?: string; room?: string; source?: string; limit?: number } = {}) => {
    const q = new URLSearchParams();
    if (params.username) q.set("username", params.username);
    if (params.room) q.set("room", params.room);
    if (params.source) q.set("source", params.source);
    if (params.limit) q.set("limit", String(params.limit));
    return req<{ ok: boolean; items: RconHistoryItem[] }>(`/api/admin/rcon-history?${q.toString()}`);
  },

  traffic: () =>
    req<{ ok: boolean; traffic: TrafficSnapshot; observability?: ObservabilitySnapshot }>(
      "/api/admin/traffic"
    ),

  observability: () =>
    req<{ ok: boolean; observability: ObservabilitySnapshot }>("/api/admin/observability"),

  listSnapshots: (params: { scope?: string; room?: string; limit?: number } = {}) => {
    const q = new URLSearchParams();
    if (params.scope) q.set("scope", params.scope);
    if (params.room) q.set("room", params.room);
    if (params.limit) q.set("limit", String(params.limit));
    return req<{ ok: boolean; items: ConfigSnapshotItem[] }>(`/api/admin/snapshots?${q.toString()}`);
  },
  createSnapshot: (payload: {
    scope: "guard" | "rotation" | "users" | "variables" | "bans";
    room?: string;
    label?: string;
  }) =>
    req<{ ok: boolean; snapshot: ConfigSnapshotItem }>("/api/admin/snapshots", {
      method: "POST",
      body: JSON.stringify(payload),
    }),
  rollbackSnapshot: (id: number) =>
    req<{ ok: boolean; rolled_back: number; scope: string; room: string; result?: any }>(
      `/api/admin/snapshots/${encodeURIComponent(String(id))}/rollback`,
      { method: "POST", body: JSON.stringify({}) }
    ),
  deleteSnapshot: (id: number) =>
    req<{ ok: boolean; deleted: number }>(
      `/api/admin/snapshots/${encodeURIComponent(String(id))}`,
      { method: "DELETE" }
    ),

  listRoomBackups: (room: string, kind?: string) =>
    req<{
      ok: boolean;
      room: string;
      backup_dir: string;
      settings_dir: string;
      items: RoomBackupItem[];
    }>(
      `/api/rooms/${encodeURIComponent(room)}/backups${
        kind ? `?kind=${encodeURIComponent(kind)}` : ""
      }`
    ),
  restoreRoomBackup: (room: string, file: string) =>
    req<{
      ok: boolean;
      file: string;
      target: string;
      kind: string;
      live_path: string;
      pre_rollback_backup?: string;
      note?: string;
    }>(`/api/rooms/${encodeURIComponent(room)}/backups/restore`, {
      method: "POST",
      body: JSON.stringify({ file }),
    }),
  deleteRoomBackups: (room: string, files: string[]) =>
    req<{
      ok: boolean;
      deleted: string[];
      errors: Array<{ file: string; error: string }>;
    }>(`/api/rooms/${encodeURIComponent(room)}/backups/delete`, {
      method: "POST",
      body: JSON.stringify({ files }),
    }),

  // Steam64 头像批量缓存查询（免 Key）
  getAvatars: (ids: string[]) =>
    req<{ ok: boolean; avatars: Record<string, string> }>(
      `/api/avatars?ids=${encodeURIComponent(ids.join(","))}`
    ),

  // 玩家身份证档案、对局流水、7天概览、节点遥测
  statsPlayers: (params: { q?: string; ban_only?: boolean; limit?: number; offset?: number } = {}) => {
    const q = new URLSearchParams();
    if (params.q) q.set("q", params.q);
    if (params.ban_only) q.set("ban_only", "1");
    if (params.limit) q.set("limit", String(params.limit));
    if (params.offset) q.set("offset", String(params.offset));
    return req<{ ok: boolean; total_players: number; items: PlayerArchiveItem[] }>(
      `/api/stats/players?${q.toString()}`
    );
  },

  statsPlayerDecks: (eugnetId: string, limit = 30) =>
    req<{ ok: boolean; eugnet_id: string; items: PlayerDeckHistoryItem[] }>(
      `/api/stats/players/${encodeURIComponent(eugnetId)}/decks?limit=${limit}`
    ),

  registryLookup: (params: { eugnet_id?: string; steam64?: string }) => {
    const q = new URLSearchParams();
    if (params.eugnet_id) q.set("eugnet_id", params.eugnet_id);
    if (params.steam64) q.set("steam64", params.steam64);
    return req<import("./types").RegistryLookupResponse>(
      `/api/stats/registry/lookup?${q.toString()}`
    );
  },

  adminRegistry: () =>
    req<{ ok: boolean; registry: import("./types").RegistryStatus }>("/api/admin/registry"),

  updateAdminRegistry: (payload: { enabled?: boolean; site_alias?: string }) =>
    req<{ ok: boolean; registry: import("./types").RegistryStatus }>("/api/admin/registry", {
      method: "POST",
      body: JSON.stringify(payload),
    }),

  statsMatches: (params: { room?: string; limit?: number } = {}) => {
    const q = new URLSearchParams();
    if (params.room) q.set("room", params.room);
    if (params.limit) q.set("limit", String(params.limit));
    return req<{ ok: boolean; items: MatchHistoryItem[] }>(
      `/api/stats/matches?${q.toString()}`
    );
  },

  statsOverview: (days = 7) =>
    req<StatsOverviewResponse>(`/api/stats/overview?days=${encodeURIComponent(String(days))}`),

  telemetry: (opts?: { live?: boolean }) =>
    req<TelemetryResponse>(opts?.live ? "/api/telemetry?live=1" : "/api/telemetry"),

  checkDataSync: (feedUrl?: string) => {
    const q = feedUrl ? `?feed_url=${encodeURIComponent(feedUrl)}` : "";
    return req<DataSyncCheckResponse>(`/api/admin/data-sync/check${q}`);
  },

  getDataSyncStatus: () => req<DataSyncStatusResponse>("/api/admin/data-sync/status"),

  getDataUpdateNotice: (opts?: { refresh?: boolean; feedUrl?: string }) => {
    const q = new URLSearchParams();
    if (opts?.refresh) q.set("refresh", "1");
    if (opts?.feedUrl) q.set("feed_url", opts.feedUrl);
    const qs = q.toString();
    return req<DataUpdateNoticeResponse>(`/api/admin/data-sync/update-notice${qs ? `?${qs}` : ""}`);
  },

  pullDataSync: (feedUrl?: string) =>
    req<DataSyncPullAsyncResponse>("/api/admin/data-sync", {
      method: "POST",
      body: JSON.stringify({ action: "pull_async", ...(feedUrl ? { feed_url: feedUrl } : {}) }),
    }),

  getAppUpdateNotice: (opts?: { refresh?: boolean }) => {
    const q = opts?.refresh ? "?refresh=1" : "";
    return req<AppUpdateNoticeResponse>(`/api/admin/app-update/notice${q}`);
  },

  getAppUpgradeNodes: () => req<AppUpgradeNodesResponse>("/api/admin/app-update/nodes"),

  applyAppUpgrade: (targets: string[], opts?: { force?: boolean }) =>
    req<AppUpgradeApplyResponse>("/api/admin/app-update/apply", {
      method: "POST",
      body: JSON.stringify({ targets, force: Boolean(opts?.force) }),
    }),

  getAppUpgradeLogs: (node = "__self__", lines = 80) =>
    req<AppUpgradeLogResponse>(
      `/api/admin/app-update/logs?node=${encodeURIComponent(node)}&lines=${encodeURIComponent(
        String(lines)
      )}`
    ),

  getWhatsNew: () => req<WhatsNewResponse>("/api/whats-new"),
};
