import { computed, reactive, ref, watch } from "vue";
import { api, setBuildIdHandler, setUnauthorizedHandler } from "../api";
import { allRooms, applyEvent, fromSnapshot, onlineTotal, type State } from "../model";
import {
  applyRoomPasswordUpdate,
  normalizeRoomPasswords,
} from "../utils/roomPassword";
import {
  DISMISSED_DATA_VERSION_KEY,
  shouldShowDataUpdateBanner,
} from "../utils/dataUpdateNotice";
import {
  decideUiBuildAction,
  isUserBusyEditing,
  SEEN_WHATS_NEW_KEY,
  shouldShowAppUpdateBanner,
  shouldShowWhatsNewModal,
  whatsNewSignature,
} from "../utils/uiFreshness";
import type {
  AppUpdateNotice,
  DataSyncJobStatus,
  DataUpdateNotice,
  DivisionSummary,
  Ev,
  MapItem,
  PermKey,
  RoleKey,
  Room,
  RoomRconItem,
  UnitBrief,
  UserInfo,
  WhatsNewResponse,
} from "../types";

export interface ToastItem {
  id: number;
  text: string;
  type: "success" | "error" | "info";
}

export interface ConfirmOptions {
  title?: string;
  message: string;
  confirmText?: string;
  cancelText?: string;
  danger?: boolean;
}

export type NavTab =
  | "rooms"
  | "archive"
  | "telemetry"
  | "players"
  | "maps"
  | "settings"
  | "guard"
  | "rcon"
  | "admin";
export type LobbySideTab =
  | "players"
  | "offline"
  | "maps"
  | "settings"
  | "variables"
  | "guard"
  | "rcon"
  | "bans";
export type MobileLobbyPane = "lobby" | "panel";
export type ThemeMode = "light" | "dark";
export type AdminSubTab = "users" | "audit" | "snapshots" | "traffic" | "sync";

const ROLE_LABELS_DEFAULT: Record<RoleKey, string> = {
  superadmin: "超级管理员",
  admin: "管理员",
  moderator: "协管员",
  viewer: "观察员",
};

const PERM_LABELS_DEFAULT: Record<PermKey, string> = {
  view: "只读看板与卡组查看",
  moderate: "踢出 / 跳边 / 改名",
  ban: "封禁 / 解封管理",
  room_ops: "换图 / 设置 / 重启房间",
  guard: "卡组禁限黑名单",
  deck_edit: "实时卡组编辑推送",
  rcon: "RCON 控制台指令",
  config_edit: "永久配置 (variables.ini)",
};

const ROLE_DEFAULTS_FALLBACK: Record<RoleKey, PermKey[]> = {
  superadmin: ["view", "moderate", "ban", "room_ops", "guard", "deck_edit", "rcon", "config_edit"],
  admin: ["view", "moderate", "ban", "room_ops", "guard", "deck_edit"],
  moderator: ["view", "moderate", "guard"],
  viewer: ["view"],
};

function readInitialTheme(): ThemeMode {
  try {
    const saved = localStorage.getItem("warno_theme");
    if (saved === "dark" || saved === "light") return saved;
  } catch {
    // ignore
  }
  return "light";
}

const DISMISSED_APP_VERSION_KEY = "warno_dismissed_app_ver";
const LAST_UI_RELOAD_AT_KEY = "warno_last_ui_reload_at";

function readStoredDismissed(key: string): string {
  try {
    if (typeof localStorage === "undefined") return "";
    return localStorage.getItem(key) || "";
  } catch {
    return "";
  }
}

function readDismissedVersion(): string {
  return readStoredDismissed(DISMISSED_DATA_VERSION_KEY);
}

function readLastUiReloadAt(): number {
  try {
    if (typeof sessionStorage === "undefined") return 0;
    const raw = sessionStorage.getItem(LAST_UI_RELOAD_AT_KEY);
    const n = raw ? Number(raw) : 0;
    return Number.isFinite(n) && n > 0 ? n : 0;
  } catch {
    return 0;
  }
}

function writeLastUiReloadAt(ms: number) {
  try {
    if (typeof sessionStorage !== "undefined") {
      sessionStorage.setItem(LAST_UI_RELOAD_AT_KEY, String(ms));
    }
  } catch {
    // ignore
  }
}

function applyThemeClass(mode: ThemeMode) {
  if (typeof document !== "undefined") {
    document.documentElement.classList.toggle("dark", mode === "dark");
    document.documentElement.style.colorScheme = mode;
  }
}

const theme = ref<ThemeMode>(readInitialTheme());
applyThemeClass(theme.value);

const authLoading = ref(true);
const authEnabled = ref(true);
const user = ref<UserInfo | null>(null);
const roleLabels = ref<Record<RoleKey, string>>(ROLE_LABELS_DEFAULT);
const permLabels = ref<Record<PermKey, string>>(PERM_LABELS_DEFAULT);
const roleDefaults = ref<Record<RoleKey, PermKey[]>>(ROLE_DEFAULTS_FALLBACK);

const activeTab = ref<NavTab>("rooms");
const lobbySideTab = ref<LobbySideTab>("players");
const mobileLobbyPane = ref<MobileLobbyPane>("lobby");
const selectedRoomId = ref<string>("");
const pendingPlayerFocus = ref<string>("");
const textOnly = ref<boolean>(
  typeof localStorage !== "undefined" && localStorage.getItem("warno_text_only") === "1"
);
const adminSubTab = ref<AdminSubTab>("users");
const dataUpdateNotice = ref<DataUpdateNotice | null>(null);
const dataSyncBannerJob = ref<DataSyncJobStatus | null>(null);
const dataUpdatePollSecs = ref<number>(86400);
const dismissedDataVersion = ref<string>(readDismissedVersion());
const initialUiBuildId = ref<string>("");
const latestUiBuildId = ref<string>("");
const uiUpdatePending = ref<boolean>(false);
const appUpdateNotice = ref<AppUpdateNotice | null>(null);
const appUpdatePollSecs = ref<number>(86400);
const dismissedAppVersion = ref<string>(readStoredDismissed(DISMISSED_APP_VERSION_KEY));
const appUpgradeModalOpen = ref<boolean>(false);
const whatsNewInfo = ref<WhatsNewResponse | null>(null);
const whatsNewModalOpen = ref<boolean>(false);
const whatsNewLoading = ref<boolean>(false);
const seenWhatsNewSig = ref<string>(readStoredDismissed(SEEN_WHATS_NEW_KEY));
let whatsNewInFlight: Promise<void> | null = null;
let whatsNewAutoRetried = false;
let whatsNewRetryTimer: ReturnType<typeof setTimeout> | null = null;

const connMode = ref<"sse" | "reconnecting" | "poll" | "offline">("offline");
const serverVersion = ref("0.2.0");
const lastHeartbeatAt = ref<number>(0);

const state = ref<State>({
  seq: 0,
  sites: {},
  status: {},
  updated_at: null,
  data_version: "v1",
  log: [],
  needSnapshot: false,
});

const maps = ref<Record<string, string>>({});
const mapsList = ref<MapItem[]>([]);
const allUnits = ref<UnitBrief[]>([]);
const divisions = ref<DivisionSummary[]>([]);
const roomPasswords = ref<Record<string, string>>({});
const rconLogsByRoom = ref<Record<string, RoomRconItem[]>>({});
/** 卡图 CDN 前缀（服务端 /api/hello 下发），留空则走相对路径 */
export const imageBaseUrl = ref<string>("");
/** 外部图床兜底标记：一旦加载失败切换到同源 /images/，避免重复回退循环 */
export const imageCdnFallback = ref<boolean>(false);
export const effectiveImageBaseUrl = computed(() =>
  imageCdnFallback.value ? "" : (imageBaseUrl.value || "").replace(/\/+$/, "")
);

export function handleImageError(ev?: Event): boolean {
  const base = (imageBaseUrl.value || "").trim().replace(/\/+$/, "");
  if (!base) return false;
  const el = ev?.target as HTMLImageElement | null | undefined;
  const attrSrc = el?.getAttribute("src") || "";
  if (attrSrc.startsWith(`${base}/`)) {
    if (!imageCdnFallback.value) {
      imageCdnFallback.value = true;
    }
    return true;
  }
  if (!imageCdnFallback.value) {
    imageCdnFallback.value = true;
    return true;
  }
  return false;
}

const toasts = reactive<ToastItem[]>([]);
let toastSeq = 1;

const confirmDialog = ref<(ConfirmOptions & { resolve: (ok: boolean) => void }) | null>(null);

function askConfirm(opts: string | ConfirmOptions): Promise<boolean> {
  if (confirmDialog.value) {
    confirmDialog.value.resolve(false);
    confirmDialog.value = null;
  }
  const normalized: ConfirmOptions = typeof opts === "string" ? { message: opts } : opts;
  return new Promise<boolean>((resolve) => {
    confirmDialog.value = { ...normalized, resolve };
  });
}

function resolveConfirm(ok: boolean) {
  const cur = confirmDialog.value;
  if (!cur) return;
  confirmDialog.value = null;
  cur.resolve(ok);
}

let es: EventSource | null = null;
let pollTimer: ReturnType<typeof setInterval> | null = null;
let reconnectTimer: ReturnType<typeof setTimeout> | null = null;
let sseFailures = 0;

function toggleTheme() {
  theme.value = theme.value === "light" ? "dark" : "light";
  applyThemeClass(theme.value);
  try {
    localStorage.setItem("warno_theme", theme.value);
  } catch {
    // ignore
  }
}

function toast(text: string, type: "success" | "error" | "info" = "info") {
  const id = toastSeq++;
  toasts.push({ id, text, type });
  setTimeout(() => dismissToast(id), type === "error" ? 5000 : 3200);
}

function dismissToast(id: number) {
  const idx = toasts.findIndex((t) => t.id === id);
  if (idx >= 0) toasts.splice(idx, 1);
}

function toggleTextOnly() {
  textOnly.value = !textOnly.value;
  try {
    localStorage.setItem("warno_text_only", textOnly.value ? "1" : "0");
  } catch {
    // ignore
  }
  toast(
    textOnly.value ? "已开启纯文字省流模式（不加载图片）" : "已关闭纯文字模式（按需加载 WebP 图片）",
    "info"
  );
}

async function refreshDataUpdateNotice(refresh = false) {
  if (!isSuperAdmin.value) return;
  if (authEnabled.value && !user.value) return;
  try {
    const res = await api.getDataUpdateNotice({ refresh });
    if (!res?.ok) return;
    if (res.notice) dataUpdateNotice.value = res.notice;
    if (res.job) dataSyncBannerJob.value = res.job;
    if (typeof res.poll_interval_secs === "number" && res.poll_interval_secs > 0) {
      dataUpdatePollSecs.value = res.poll_interval_secs;
    }
  } catch {
    // 顶部提醒属于非阻塞增强能力，网络异常静默忽略
  }
}

function dismissDataUpdate(version?: string) {
  const v = String(version ?? dataUpdateNotice.value?.remote_version ?? "").trim();
  if (!v) return;
  dismissedDataVersion.value = v;
  try {
    if (typeof localStorage !== "undefined") {
      localStorage.setItem(DISMISSED_DATA_VERSION_KEY, v);
    }
  } catch {
    // ignore
  }
}

function openDataSyncTab() {
  adminSubTab.value = "sync";
  activeTab.value = "admin";
}

function reloadToLatestUi() {
  writeLastUiReloadAt(Date.now());
  if (typeof window !== "undefined") {
    window.location.reload();
  }
}

function handleServerBuildId(buildId?: string | null) {
  const id = String(buildId || "").trim();
  if (!id) return;
  if (!initialUiBuildId.value) {
    initialUiBuildId.value = id;
    latestUiBuildId.value = id;
    return;
  }
  if (id === latestUiBuildId.value) return;
  latestUiBuildId.value = id;
  const nowMs = Date.now();
  const action = decideUiBuildAction({
    initialBuildId: initialUiBuildId.value,
    incomingBuildId: id,
    busy: isUserBusyEditing(
      !!confirmDialog.value,
      typeof document !== "undefined" ? document : null
    ),
    nowMs,
    lastReloadAtMs: readLastUiReloadAt(),
  });
  if (action === "reload_now") {
    reloadToLatestUi();
  } else if (action === "defer_banner") {
    uiUpdatePending.value = true;
  }
}

async function refreshAppUpdateNotice(refresh = false) {
  if (!isSuperAdmin.value) return;
  if (authEnabled.value && !user.value) return;
  try {
    const res = await api.getAppUpdateNotice({ refresh });
    if (!res?.ok) return;
    if (res.notice) appUpdateNotice.value = res.notice;
    if (typeof res.poll_interval_secs === "number" && res.poll_interval_secs > 0) {
      appUpdatePollSecs.value = res.poll_interval_secs;
    }
    if (res.ui_build_id) handleServerBuildId(res.ui_build_id);
  } catch {
    // 顶部提醒属于非阻塞增强能力，网络异常静默忽略
  }
}

function dismissAppUpdate(version?: string) {
  const v = String(version ?? appUpdateNotice.value?.latest_version ?? "").trim();
  if (!v) return;
  dismissedAppVersion.value = v;
  try {
    if (typeof localStorage !== "undefined") {
      localStorage.setItem(DISMISSED_APP_VERSION_KEY, v);
    }
  } catch {
    // ignore
  }
}

function openAppUpgradeModal() {
  appUpgradeModalOpen.value = true;
}

function closeAppUpgradeModal() {
  appUpgradeModalOpen.value = false;
}

async function refreshWhatsNew(autoOpen = false) {
  if (authEnabled.value && !user.value) return;
  if (whatsNewInFlight) return whatsNewInFlight;
  whatsNewLoading.value = true;
  const run = (async () => {
    try {
      const res = await api.getWhatsNew();
      if (!res) return;
      whatsNewInfo.value = res;
      if (!autoOpen) return;
      if (!res.release_notes && !whatsNewAutoRetried) {
        whatsNewAutoRetried = true;
        if (whatsNewRetryTimer) clearTimeout(whatsNewRetryTimer);
        whatsNewRetryTimer = setTimeout(() => {
          whatsNewRetryTimer = null;
          if (authEnabled.value && !user.value) return;
          void refreshWhatsNew(true);
        }, 3500);
        return;
      }
      if (
        shouldShowWhatsNewModal(res, seenWhatsNewSig.value) &&
        !appUpgradeModalOpen.value &&
        !whatsNewModalOpen.value &&
        !isUserBusyEditing(
          !!confirmDialog.value,
          typeof document !== "undefined" ? document : null
        )
      ) {
        whatsNewModalOpen.value = true;
      }
    } catch {
      // 更新公告属于非阻塞增强能力，网络异常静默忽略
    } finally {
      whatsNewLoading.value = false;
      whatsNewInFlight = null;
    }
  })();
  whatsNewInFlight = run;
  return run;
}

function openWhatsNewModal() {
  whatsNewModalOpen.value = true;
  if (!whatsNewInfo.value || !whatsNewInfo.value.release_notes) {
    void refreshWhatsNew(false);
  }
}

function dismissWhatsNewModal() {
  const info = whatsNewInfo.value;
  const sig = whatsNewSignature(info);
  if (info && sig && sig !== "|") {
    seenWhatsNewSig.value = sig;
    try {
      if (typeof localStorage !== "undefined") {
        localStorage.setItem(SEEN_WHATS_NEW_KEY, sig);
      }
    } catch {
      // ignore
    }
  }
  whatsNewModalOpen.value = false;
}

function can(perm: PermKey | "superadmin", room?: string): boolean {
  if (!authEnabled.value) {
    return perm === "view";
  }
  const u = user.value;
  if (!u || !u.enabled) return false;
  if (u.role === "superadmin") return true;
  if (perm === "superadmin") return false;
  if (!u.permissions.includes(perm)) return false;
  if (room) {
    const allowed = u.allowed_rooms || [];
    if (!allowed.includes("*") && !allowed.includes(room)) return false;
  }
  return true;
}

const isSuperAdmin = computed(() => !authEnabled.value || user.value?.role === "superadmin");
const isAdminPlus = computed(
  () => !authEnabled.value || user.value?.role === "superadmin" || user.value?.role === "admin"
);
const hasVisibleDataUpdate = computed(() =>
  shouldShowDataUpdateBanner(
    isSuperAdmin.value,
    dataUpdateNotice.value,
    dismissedDataVersion.value
  )
);
const hasVisibleAppUpdate = computed(() =>
  shouldShowAppUpdateBanner(
    isSuperAdmin.value,
    appUpdateNotice.value,
    dismissedAppVersion.value
  )
);
const rooms = computed<Room[]>(() => allRooms(state.value));
const totalOnline = computed(() => onlineTotal(state.value));
const currentRoom = computed<Room | null>(() => {
  const list = rooms.value;
  if (!list.length) return null;
  // 按全局唯一 room.id（site/container）精确命中，杜绝 VPS1/VPS3 同名容器串房
  const hit = list.find((r) => r.id === selectedRoomId.value);
  return hit || list[0];
});

function roomDisplayName(roomIdOrContainer: string): string {
  const key = String(roomIdOrContainer || "").trim();
  if (!key) return "";
  // 优先按唯一 room.id 查找；找不到才退回按裸容器名（兼容旧审计/快照里的裸名）
  const hit =
    rooms.value.find((r) => r.id === key) || rooms.value.find((r) => r.container === key);
  return (hit?.name || key).trim();
}

function selectRoom(roomId: string, tab?: NavTab | LobbySideTab, focusPlayer?: string) {
  selectedRoomId.value = roomId;
  if (focusPlayer !== undefined) {
    pendingPlayerFocus.value = focusPlayer;
  }
  if (
    tab === "players" ||
    tab === "offline" ||
    tab === "maps" ||
    tab === "settings" ||
    tab === "variables" ||
    tab === "guard" ||
    tab === "rcon" ||
    tab === "bans"
  ) {
    lobbySideTab.value = tab;
    mobileLobbyPane.value = tab === "players" || tab === "offline" ? "lobby" : "panel";
    activeTab.value = "players";
  } else if (tab) {
    mobileLobbyPane.value = "lobby";
    activeTab.value = tab;
  } else {
    lobbySideTab.value = "players";
    mobileLobbyPane.value = "lobby";
    activeTab.value = "players";
  }
}

function stopRealtime() {
  if (es) {
    es.close();
    es = null;
  }
  if (pollTimer) {
    clearInterval(pollTimer);
    pollTimer = null;
  }
  if (reconnectTimer) {
    clearTimeout(reconnectTimer);
    reconnectTimer = null;
  }
  connMode.value = "offline";
}

async function fetchSnapshot() {
  const res = await api.hello();
  serverVersion.value = res.version || "0.2.0";
  if (res.ui_build_id) handleServerBuildId(res.ui_build_id);
  maps.value = res.maps || {};
  roomPasswords.value = normalizeRoomPasswords(res.room_passwords);
  imageBaseUrl.value = (res as any).image_base_url || "";
  state.value = { ...fromSnapshot(res.snapshot), log: state.value.log };
  if (!selectedRoomId.value) {
    const first = allRooms(state.value)[0];
    if (first) selectedRoomId.value = first.id;
  }
  lastHeartbeatAt.value = Date.now();
}

function setLocalRoomPassword(room: string, pw: string, container?: string) {
  roomPasswords.value = applyRoomPasswordUpdate(roomPasswords.value, {
    roomKey: room,
    container,
    password: pw,
  });
}

function appendRoomRconLog(item: RoomRconItem) {
  const room = String(item?.room || "");
  if (!room) return;
  const list = rconLogsByRoom.value[room] || [];
  // 轻量去重：1.5 秒内同指令 + 同来源只留一条（SSE 与轮询兜底可能重复投递）
  const head = list[0];
  if (
    head &&
    head.command === item.command &&
    head.source === item.source &&
    Math.abs((item.at || 0) - (head.at || 0)) <= 1.5
  ) {
    return;
  }
  rconLogsByRoom.value = {
    ...rconLogsByRoom.value,
    [room]: [item, ...list].slice(0, 120),
  };
}

async function loadRoomRconHistory(room: string) {
  const rm = String(room || "");
  if (!rm) return;
  try {
    const res = await api.roomRconHistory(rm, 80);
    rconLogsByRoom.value = {
      ...rconLogsByRoom.value,
      [rm]: res.items || [],
    };
  } catch {
    // 无 rcon 权限或网络异常时静默跳过，控制台保持现状
  }
}

function resetSessionState() {
  resolveConfirm(false);
  stopRealtime();
  user.value = null;
  activeTab.value = "rooms";
  selectedRoomId.value = "";
  pendingPlayerFocus.value = "";
  roomPasswords.value = {};
  rconLogsByRoom.value = {};
  dataUpdateNotice.value = null;
  dataSyncBannerJob.value = null;
  appUpdateNotice.value = null;
  appUpgradeModalOpen.value = false;
  whatsNewInfo.value = null;
  whatsNewModalOpen.value = false;
  whatsNewLoading.value = false;
  whatsNewInFlight = null;
  whatsNewAutoRetried = false;
  if (whatsNewRetryTimer) {
    clearTimeout(whatsNewRetryTimer);
    whatsNewRetryTimer = null;
  }
  state.value = {
    seq: 0,
    sites: {},
    status: {},
    updated_at: null,
    data_version: "v1",
    log: [],
    needSnapshot: false,
  };
}

function applyEventSideEffects(ev: Ev) {
  if (ev.kind === "snapshot" && ev.room_passwords !== undefined) {
    roomPasswords.value = normalizeRoomPasswords(ev.room_passwords);
  }
  if (ev.kind === "room_password" && (ev.room_id || ev.room)) {
    setLocalRoomPassword(
      ev.room_id || ev.room || "",
      ev.password || "",
      ev.room_id ? ev.room : undefined
    );
  }
  if (ev.kind === "rcon_log") {
    appendRoomRconLog({
      at: ev.at,
      room: ev.room || "",
      username: ev.username || "",
      source: ev.source || "action",
      command: ev.command || "",
      reply: ev.reply || "",
      ok: ev.ok !== false,
    });
  }
  if (ev.kind === "data_version") {
    toast(`游戏数据已热更新（${ev.data_version}），缓存已刷新`, "info");
    allUnits.value = [];
    loadMetaCaches(true);
  }
}

function handleIncomingEvent(raw: string) {
  try {
    const ev = JSON.parse(raw) as Ev;
    lastHeartbeatAt.value = Date.now();
    if ((ev as any).kind === "auth_revoked") {
      if (authEnabled.value && user.value) {
        resetSessionState();
        toast("账号会话已失效或权限已变更，请重新登录", "error");
      }
      return;
    }
    if (ev.kind === "ping") return;
    applyEventSideEffects(ev);
    state.value = applyEvent(state.value, ev);
    if (state.value.needSnapshot) {
      fetchSnapshot().catch(() => {});
    }
  } catch {
    // ignore
  }
}

function startPollingFallback() {
  if (pollTimer) return;
  connMode.value = "poll";
  pollTimer = setInterval(async () => {
    try {
      const res = await api.poll(state.value.seq);
      lastHeartbeatAt.value = Date.now();
      if (res.ui_build_id) handleServerBuildId(res.ui_build_id);
      if (res.snapshot) {
        state.value = { ...fromSnapshot(res.snapshot), log: state.value.log };
        if (res.room_passwords !== undefined) {
          roomPasswords.value = normalizeRoomPasswords(res.room_passwords);
        }
      } else if (Array.isArray(res.events)) {
        for (const ev of res.events) {
          if (!ev) continue;
          applyEventSideEffects(ev);
          state.value = applyEvent(state.value, ev);
        }
      }
      if (state.value.needSnapshot) {
        await fetchSnapshot();
      }
    } catch {
      // keep retrying
    }
  }, 2500);
}

function connectSSE() {
  if (typeof EventSource === "undefined") {
    startPollingFallback();
    return;
  }
  if (es) {
    es.close();
    es = null;
  }
  const url = `/api/events?since=${encodeURIComponent(String(state.value.seq))}`;
  const source = new EventSource(url, { withCredentials: true });
  es = source;

  source.onopen = () => {
    sseFailures = 0;
    connMode.value = "sse";
    lastHeartbeatAt.value = Date.now();
    if (pollTimer) {
      clearInterval(pollTimer);
      pollTimer = null;
    }
  };

  const eventNames = [
    "snapshot",
    "join",
    "leave",
    "map",
    "phase",
    "room_upsert",
    "room_remove",
    "player_update",
    "room_status",
    "site_status",
    "guard_update",
    "data_version",
    "room_password",
    "rcon_log",
    "auth_revoked",
    "ping",
  ];
  for (const name of eventNames) {
    source.addEventListener(name, (e: Event) => {
      const me = e as MessageEvent;
      if (typeof me.data === "string") handleIncomingEvent(me.data);
    });
  }
  source.onmessage = (e: MessageEvent) => {
    if (typeof e.data === "string") handleIncomingEvent(e.data);
  };

  source.onerror = () => {
    source.close();
    if (es === source) es = null;
    sseFailures += 1;
    if (sseFailures >= 3) {
      startPollingFallback();
    } else {
      connMode.value = "reconnecting";
    }
    if (!reconnectTimer) {
      const delay = Math.min(10000, 1000 * sseFailures);
      reconnectTimer = setTimeout(() => {
        reconnectTimer = null;
        if (!authEnabled.value || user.value) {
          connectSSE();
        }
      }, delay);
    }
  };
}

let lifecycleListenersBound = false;
let lastReturnRefreshAt = 0;
let pendingUiReloadTimer: ReturnType<typeof setTimeout> | null = null;

function schedulePendingUiReloadCheck() {
  if (!uiUpdatePending.value) return;
  if (pendingUiReloadTimer) {
    clearTimeout(pendingUiReloadTimer);
  }
  pendingUiReloadTimer = setTimeout(() => {
    pendingUiReloadTimer = null;
    if (!uiUpdatePending.value) return;
    const doc = typeof document !== "undefined" ? document : null;
    if (!isUserBusyEditing(!!confirmDialog.value, doc)) {
      reloadToLatestUi();
    }
  }, 350);
}

function refreshRealtimeOnReturn() {
  const doc = typeof document !== "undefined" ? document : null;
  if (uiUpdatePending.value && !isUserBusyEditing(!!confirmDialog.value, doc)) {
    reloadToLatestUi();
    return;
  }
  if (authEnabled.value && !user.value) return;
  const nowMs = Date.now();
  if (nowMs - lastReturnRefreshAt < 2000) return;
  lastReturnRefreshAt = nowMs;
  void fetchSnapshot().catch(() => {});
  if (typeof EventSource === "undefined" || !es || es.readyState !== EventSource.OPEN) {
    connectSSE();
  }
}

function handleVisibilityChange() {
  if (typeof document !== "undefined" && document.visibilityState === "visible") {
    refreshRealtimeOnReturn();
  }
}

function handleOnline() {
  refreshRealtimeOnReturn();
}

function handleFocusOut() {
  if (uiUpdatePending.value) {
    schedulePendingUiReloadCheck();
  }
}

function bindLifecycleListeners() {
  if (lifecycleListenersBound || typeof window === "undefined") return;
  lifecycleListenersBound = true;
  document.addEventListener("visibilitychange", handleVisibilityChange);
  window.addEventListener("online", handleOnline);
  document.addEventListener("focusout", handleFocusOut);
}

watch(confirmDialog, (val) => {
  if (!val && uiUpdatePending.value) {
    schedulePendingUiReloadCheck();
  }
});

let metaLoaded = false;
async function loadMetaCaches(force = false) {
  if (metaLoaded && !force) return;
  try {
    const [mRes, dRes] = await Promise.all([api.metaMaps(), api.divisions()]);
    mapsList.value = mRes.maps || [];
    divisions.value = dRes.divisions || [];
    metaLoaded = true;
  } catch {
    // non-fatal
  }
}

async function ensureAllUnits() {
  if (allUnits.value.length > 0) return allUnits.value;
  const res = await api.metaUnits();
  allUnits.value = res.units || [];
  return allUnits.value;
}

async function startSession() {
  await fetchSnapshot();
  connectSSE();
  loadMetaCaches();
  if (isSuperAdmin.value) {
    void refreshDataUpdateNotice(false);
    void refreshAppUpdateNotice(false);
  }
  void refreshWhatsNew(true);
}

async function bootstrap() {
  authLoading.value = true;
  bindLifecycleListeners();
  setBuildIdHandler(handleServerBuildId);
  setUnauthorizedHandler(() => {
    if (authEnabled.value && user.value) {
      resetSessionState();
      toast("登录会话已失效，请重新登录", "error");
    }
  });
  try {
    const me = await api.authMe();
    authEnabled.value = me.auth_enabled;
    if (me.role_labels) roleLabels.value = me.role_labels;
    if (me.permission_labels) permLabels.value = me.permission_labels;
    if (me.role_defaults) roleDefaults.value = me.role_defaults;
    user.value = me.user;
    if (!me.auth_enabled || me.user) {
      await startSession();
    }
  } catch (e: any) {
    toast(e?.message || "无法连接服务端", "error");
  } finally {
    authLoading.value = false;
  }
}

async function login(username: string, password: string) {
  const res = await api.login(username, password);
  user.value = res.user;
  activeTab.value = "rooms";
  toast(`欢迎回来，${res.user.display_name || res.user.username}`, "success");
  await startSession();
}

async function logout() {
  resetSessionState();
  try {
    await api.logout();
  } catch {
    // ignore
  }
  toast("已退出登录", "info");
}

export function useAppState() {
  return {
    theme,
    toggleTheme,
    authLoading,
    authEnabled,
    user,
    roleLabels,
    permLabels,
    roleDefaults,
    activeTab,
    adminSubTab,
    lobbySideTab,
    mobileLobbyPane,
    selectedRoomId,
    pendingPlayerFocus,
    currentRoom,
    roomDisplayName,
    rooms,
    totalOnline,
    textOnly,
    dataUpdateNotice,
    dataSyncBannerJob,
    dataUpdatePollSecs,
    hasVisibleDataUpdate,
    refreshDataUpdateNotice,
    dismissDataUpdate,
    openDataSyncTab,
    uiUpdatePending,
    latestUiBuildId,
    reloadToLatestUi,
    appUpdateNotice,
    appUpdatePollSecs,
    hasVisibleAppUpdate,
    refreshAppUpdateNotice,
    dismissAppUpdate,
    appUpgradeModalOpen,
    openAppUpgradeModal,
    closeAppUpgradeModal,
    whatsNewInfo,
    whatsNewModalOpen,
    whatsNewLoading,
    refreshWhatsNew,
    openWhatsNewModal,
    dismissWhatsNewModal,
    connMode,
    serverVersion,
    lastHeartbeatAt,
    state,
    maps,
    mapsList,
    allUnits,
    divisions,
    roomPasswords,
    imageBaseUrl,
    imageCdnFallback,
    effectiveImageBaseUrl,
    handleImageError,
    setLocalRoomPassword,
    rconLogsByRoom,
    loadRoomRconHistory,
    appendRoomRconLog,
    toasts,
    confirmDialog,
    askConfirm,
    resolveConfirm,
    isSuperAdmin,
    isAdminPlus,
    can,
    toast,
    dismissToast,
    toggleTextOnly,
    selectRoom,
    fetchSnapshot,
    ensureAllUnits,
    bootstrap,
    login,
    logout,
  };
}
