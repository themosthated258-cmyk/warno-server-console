<script setup lang="ts">
import { computed, onMounted, reactive, ref, watch } from "vue";
import {
  AlertTriangle,
  CheckCircle2,
  FileText,
  Map as MapIcon,
  Plus,
  RefreshCw,
  RotateCcw,
  Save,
  Search,
  Send,
  ShieldAlert,
  ShieldCheck,
  Sliders,
  Terminal,
  Trash2,
  Undo2,
  X,
  Zap,
} from "lucide-vue-next";
import { ApiError, api } from "../api";
import { useAppState, type LobbySideTab } from "../composables/useAppState";
import { GAME_FIELDS, type GameFieldSpec } from "../gamefields";
import type { BanDetail, GuardConfig, GuardUnit, RoomVariablesResponse } from "../types";
import UnitThumb from "./UnitThumb.vue";
import { formatMapTitle, parseMapMeta, type MapSizeFilter } from "../utils/mapMeta";
import { formatRemainingDays } from "../utils/banTime";
import { matchesFuzzyQuery } from "../utils/playerSearch";
import {
  canSaveRotationFile,
  droppedMaps,
  formatRotationRefreshToast,
  isFileRotationSource,
  isRotationMissingFileError,
  normalizeRotation,
  resolveRotationFileName,
  rotationExpectForSave,
  sameRotation,
} from "../utils/rotationPool";
import {
  KNOWN_SERVER_VARS,
  VARIABLE_KEY_RE,
  VARIABLE_PRESETS,
  applyVariablePreset,
  stripOuterQuotes,
  validateVariableEntriesDraft,
  type VariablePresetKey,
} from "../utils/variablesIni";
import { lookupRoomPassword, resolveRoomPasswordState } from "../utils/roomPassword";

const {
  state,
  rooms,
  currentRoom,
  roomDisplayName,
  lobbySideTab,
  mapsList,
  maps,
  can,
  toast,
  askConfirm,
  allUnits,
  ensureAllUnits,
  roomPasswords,
  setLocalRoomPassword,
  textOnly,
  rconLogsByRoom,
  loadRoomRconHistory,
  appendRoomRconLog,
  connMode,
} = useAppState();

const tabs = computed<Array<{ key: LobbySideTab; label: string; show: boolean }>>(() => {
  const c = currentRoom.value?.id;
  const raw: Array<{ key: LobbySideTab; label: string; show: boolean }> = [
    { key: "maps", label: "地图", show: true },
    { key: "settings", label: "实时参数", show: true },
    { key: "variables", label: "永久配置", show: can("config_edit", c) || can("room_ops", c) },
    { key: "guard", label: "保安", show: true },
    { key: "rcon", label: "RCON", show: can("rcon", c) },
    { key: "bans", label: "封禁", show: can("ban", c) },
  ];
  return raw.filter((t) => t.show);
});

const activeSubTab = computed<LobbySideTab>({
  get() {
    if (tabs.value.some((t) => t.key === lobbySideTab.value)) return lobbySideTab.value;
    return "maps";
  },
  set(v) {
    lobbySideTab.value = v;
  },
});

// ---- 地图与轮换 ----
const mapSearch = ref("");
const modeFilter = ref<"ALL" | "CONQ" | "DEST">("ALL");
const sizeFilter = ref<MapSizeFilter>("ALL");
const rotationPool = ref<string[]>([]);
const mapBusy = ref("");

const SIZE_FILTERS: Array<{ key: MapSizeFilter; label: string }> = [
  { key: "ALL", label: "全部" },
  { key: "1v1", label: "1v1" },
  { key: "2v2", label: "2v2" },
  { key: "3v3", label: "3v3" },
  { key: "4v4", label: "4v4" },
  { key: "10v10", label: "10v10" },
];

const filteredMaps = computed(() => {
  const q = mapSearch.value.trim();
  return mapsList.value.filter((m) => {
    const meta = parseMapMeta(m.code, m.mode);
    if (modeFilter.value !== "ALL" && m.mode !== modeFilter.value) return false;
    if (sizeFilter.value !== "ALL" && meta.size !== sizeFilter.value) return false;
    if (!q) return true;
    return matchesFuzzyQuery(q, [m.zh, m.name, m.code, meta.size, meta.modeZh, meta.badgeText]);
  });
});

async function switchNow(code: string) {
  const r = currentRoom.value;
  if (!r) return;
  mapBusy.value = code;
  try {
    await api.changeMap(r.id, code);
    toast(
      `已向 ${roomDisplayName(r.id)} 下发换图：${formatMapTitle(maps.value[code] || code, code)}`,
      "success"
    );
  } catch (e: any) {
    toast(e?.message || "换图失败", "error");
  } finally {
    mapBusy.value = "";
  }
}

// BUG-042：rotationPool 是编辑草稿，rotationBaseline 是打开页面时
// 服务器 maps.txt / maps.ini 的真实值。保存时把 baseline 当 expect 发给后端，
// 服务器值变了就 409，防止旧页面覆盖别人的修改。
const rotationBaseline = ref<string[]>([]);
const rotationDirty = ref(false);
const rotationStale = ref(false);
const refreshedRotationMeta = ref<{
  roomId: string;
  source?: string;
  mapsFile?: string;
  mapsIniOk?: boolean;
  error?: string;
} | null>(null);

const refreshedMetaForRoom = computed(() => {
  const meta = refreshedRotationMeta.value;
  const rid = currentRoom.value?.id;
  return meta && rid && meta.roomId === rid ? meta : null;
});

const rotationSource = computed(
  () => refreshedMetaForRoom.value?.source || currentRoom.value?.rotation_source || "log"
);

const rotationFileName = computed(() =>
  resolveRotationFileName(
    rotationSource.value,
    refreshedMetaForRoom.value?.mapsFile || currentRoom.value?.maps_file
  )
);

const effectiveMapsIniOk = computed(
  () => refreshedMetaForRoom.value?.mapsIniOk ?? currentRoom.value?.maps_ini_ok
);
const effectiveMapsIniError = computed(
  () => refreshedMetaForRoom.value?.error ?? currentRoom.value?.maps_ini_error
);
const rotationCanSave = computed(() =>
  canSaveRotationFile(effectiveMapsIniOk.value, effectiveMapsIniError.value)
);
const rotationMissingFile = computed(
  () =>
    effectiveMapsIniOk.value === false &&
    isRotationMissingFileError(effectiveMapsIniError.value)
);

function applyServerRotation(force = false) {
  const server = normalizeRotation(currentRoom.value?.rotation);
  if (!force) {
    if (rotationDirty.value) {
      // 正在编辑：不覆盖用户草稿，只提示服务器已被别人改过
      if (!sameRotation(server, rotationBaseline.value)) rotationStale.value = true;
      return;
    }
    if (sameRotation(server, rotationBaseline.value)) return;
  }
  rotationPool.value = server.slice();
  rotationBaseline.value = server.slice();
  rotationDirty.value = false;
  rotationStale.value = false;
}

/** 强制重新读服务器真实 maps.txt / maps.ini（打开页面时快照可能来自旧采集器） */
async function refreshRotation(showToast = false) {
  const r = currentRoom.value;
  if (!r) return;
  mapBusy.value = "rot-refresh";
  try {
    const res = await api.getRotation(r.id);
    const server = normalizeRotation(res.maps);
    rotationPool.value = server.slice();
    rotationBaseline.value = server.slice();
    rotationDirty.value = false;
    rotationStale.value = false;
    refreshedRotationMeta.value = {
      roomId: r.id,
      source: res.source,
      mapsFile: res.maps_file,
      mapsIniOk: res.maps_ini_ok,
      error: res.warning || "",
    };
    if (showToast) {
      const notice = formatRotationRefreshToast({
        count: server.length,
        source: res.source,
        mapsFile: res.maps_file,
        mapsIniOk: res.maps_ini_ok,
        warning: res.warning,
      });
      toast(notice.message, notice.kind);
    }
  } catch (e: any) {
    if (showToast) toast(e?.message || "读取服务器轮换池失败", "error");
  } finally {
    mapBusy.value = "";
  }
}

function addToRotation(code: string) {
  if (!rotationPool.value.includes(code)) {
    rotationPool.value = [...rotationPool.value, code];
    rotationDirty.value = true;
  }
}

function removeFromRotation(code: string) {
  if (!rotationPool.value.includes(code)) return;
  rotationPool.value = rotationPool.value.filter((x) => x !== code);
  rotationDirty.value = true;
}

async function saveRotation() {
  const r = currentRoom.value;
  if (!r || !rotationPool.value.length) return;
  const dropped = droppedMaps(rotationBaseline.value, rotationPool.value);
  if (dropped.length) {
    // 明确告知会从服务器轮换池移除哪些图，确认后才带 confirm_drop
    const names = dropped.slice(0, 5).join("、");
    const more = dropped.length > 5 ? ` 等 ${dropped.length} 张` : "";
    const ok = await askConfirm(
      `保存后将从服务器轮换池移除：${names}${more}。\n` +
        "这会影响轮换顺序，确认覆盖请点确定。"
    );
    if (!ok) return;
  }
  mapBusy.value = "save-rot";
  try {
    const res = await api.setRotation(r.id, rotationPool.value, {
      expect: rotationExpectForSave({
        source: rotationSource.value,
        mapsIniOk: effectiveMapsIniOk.value,
        mapsIniError: effectiveMapsIniError.value,
        baseline: rotationBaseline.value,
      }),
      confirmDrop: dropped.length > 0,
    });
    const saved = normalizeRotation(res.maps || rotationPool.value);
    rotationPool.value = saved.slice();
    rotationBaseline.value = saved.slice();
    rotationDirty.value = false;
    rotationStale.value = false;
    const savedFile = res.maps_file || rotationFileName.value;
    refreshedRotationMeta.value = {
      roomId: r.id,
      source: rotationSource.value === "demo" ? "demo" : savedFile,
      mapsFile: savedFile,
      mapsIniOk: true,
      error: "",
    };
    const createdNote = res.created ? "（已新建）" : "";
    toast(
      `已保存 ${res.count} 张轮换地图到 ${savedFile}${createdNote}（${res.note || "重启房间后生效"}）`,
      "success"
    );
  } catch (e: any) {
    const details = e instanceof ApiError ? (e.details as any) : null;
    if (details && details.code === "conflict") {
      // 别人刚改过：刷新成服务器的真实值，让用户基于新值重新编辑
      await refreshRotation(false);
      toast("服务器上的轮换池已被修改，已刷新为最新值，请确认后重新保存", "info");
    } else if (details && details.code === "would_drop") {
      toast(details.error || "保存会移除现有地图，请确认后再保存", "info");
    } else {
      toast(e?.message || "保存轮换池失败", "error");
    }
  } finally {
    mapBusy.value = "";
  }
}

// 房间切换：强制按新房间真实值回填；轮询更新：非编辑状态才回填
watch(
  () => [currentRoom.value?.id, JSON.stringify(currentRoom.value?.rotation || [])],
  () => applyServerRotation(false),
  { immediate: true }
);

// ---- 游戏参数（RCON setsvar） ----
const fieldSearch = ref("");
const values = reactive<Record<string, string | number>>(
  Object.fromEntries(GAME_FIELDS.map((f) => [f.var, f.defaultVal]))
);
const busyVar = ref("");
const restarting = ref(false);

const filteredFields = computed(() => {
  const q = fieldSearch.value.trim().toLowerCase();
  if (!q) return GAME_FIELDS;
  return GAME_FIELDS.filter(
    (f) => f.label.toLowerCase().includes(q) || f.var.toLowerCase().includes(q) || f.hint.toLowerCase().includes(q)
  );
});

async function applyField(f: GameFieldSpec) {
  const r = currentRoom.value;
  if (!r) return;
  const val = values[f.var];
  if (f.kind === "int") {
    const n = Number(val);
    if (!Number.isInteger(n) || (f.lo != null && n < f.lo) || (f.hi != null && n > f.hi)) {
      toast(`${f.label} 必须是 ${f.lo} ~ ${f.hi} 之间的整数`, "error");
      return;
    }
  }
  if (
    f.risky &&
    !(await askConfirm({
      title: "高风险房间参数",
      message: `「${f.label}」属于实测高风险设置，改错可能导致房间中断，确定继续下发吗？`,
      confirmText: "继续下发",
      danger: true,
    }))
  ) {
    return;
  }
  busyVar.value = f.var;
  editingVar.value = f.var;
  try {
    await api.applySetting(r.id, f.var, val);
    if (f.var === "Password") {
      const cleanPw = String(val ?? "").trim();
      setLocalRoomPassword(r.id, cleanPw);
      toast(cleanPw ? `已设置房间密码：${cleanPw}` : "已清除房间密码", "success");
    } else {
      toast(`已下发 setsvar ${f.var}`, "success");
    }
  } catch (e: any) {
    toast(e?.message || `设置 ${f.label} 失败`, "error");
  } finally {
    busyVar.value = "";
    editingVar.value = "";
  }
}

async function clearRoomPassword() {
  const r = currentRoom.value;
  if (!r) return;
  values.Password = "";
  const spec = GAME_FIELDS.find((x) => x.var === "Password");
  if (spec) await applyField(spec);
}

async function copyCurrentPw(pw: string) {
  try {
    await navigator.clipboard.writeText(pw);
    toast(`已复制房密：${pw}`, "success");
  } catch {
    toast(`当前房密：${pw}`, "info");
  }
}
async function doRestart() {
  const r = currentRoom.value;
  if (!r) return;
  const onlineWarn =
    r.players_online > 0
      ? `\n\n⚠ 当前房内有 ${r.players_online} 名玩家在线，重启将强制断开所有连接！`
      : "\n\n当前房间暂无在线玩家，可安全重启。";
  if (
    !(await askConfirm({
      title: "重启房间",
      message: `确定要重启房间「${roomDisplayName(r.id)}」吗？${onlineWarn}`,
      confirmText: r.players_online > 0 ? `仍要重启（${r.players_online}人在线）` : "确认重启",
      danger: true,
    }))
  ) {
    return;
  }
  restarting.value = true;
  try {
    await api.restartRoom(r.id);
    // BUG-037：重启后游戏服按 variables.ini 重置，网页侧草稿与房密输入框立刻清空，
    // 真正的参数值随后由服务端 settings / boot_count 推回来。
    for (const f of GAME_FIELDS) {
      values[f.var] = f.defaultVal;
    }
    values.Password = "";
    setLocalRoomPassword(r.id, "");
    toast(`已向 ${roomDisplayName(r.id)} 发送重启指令`, "success");
  } catch (e: any) {
    toast(e?.message || "重启房间失败", "error");
  } finally {
    restarting.value = false;
  }
}

// ---- 卡组保安 ----
const guardLoading = ref(false);
const guardSaving = ref(false);
const guardEnabled = ref(false);
const guardBanned = ref<GuardUnit[]>([]);
const unitSearch = ref("");
const lastRescan = ref<GuardConfig["rescan"] | null>(null);

const bannedIds = computed(() => new Set(guardBanned.value.map((b) => b.id)));

const UNIT_CATS: Array<{ key: string; label: string; en: string; dot: string }> = [
  { key: "ALL", label: "全部", en: "All", dot: "" },
  { key: "Logistic", label: "后勤", en: "Logistic", dot: "#64748b" },
  { key: "Infantry", label: "步兵", en: "Infantry", dot: "#16a34a" },
  { key: "Art", label: "火炮", en: "Art", dot: "#d97706" },
  { key: "Tanks", label: "坦克", en: "Tanks", dot: "#dc2626" },
  { key: "Recons", label: "侦察", en: "Recons", dot: "#0284c7" },
  { key: "DCA", label: "防空", en: "DCA", dot: "#7c3aed" },
  { key: "Helis", label: "直升机", en: "Helis", dot: "#ea580c" },
  { key: "Planes", label: "飞机", en: "Planes", dot: "#2563eb" },
];
const UNIT_CAT_EN_MAP = Object.fromEntries(UNIT_CATS.map((c) => [c.key, c.en]));
const unitCatFilter = ref<string>("ALL");
const UNIT_RESULT_LIMIT = 40;

const unitMatches = computed(() => {
  const q = unitSearch.value.trim();
  return allUnits.value.filter((u) => {
    if (unitCatFilter.value !== "ALL" && u.cat !== unitCatFilter.value) return false;
    if (!q) return true;
    return matchesFuzzyQuery(q, [u.name, u.id, u.cat_label, u.cat, UNIT_CAT_EN_MAP[u.cat]]);
  });
});

// 命中总数按真实匹配数统计，列表只渲染前 40 条
const unitResults = computed(() => unitMatches.value.slice(0, UNIT_RESULT_LIMIT));

let guardReqSeq = 0;
let bansReqSeq = 0;

async function loadGuard() {
  const r = currentRoom.value;
  if (!r) return;
  const targetRoom = r.id;
  const seq = ++guardReqSeq;
  guardLoading.value = true;
  lastRescan.value = null;
  try {
    const res = await api.getGuard(targetRoom);
    if (seq !== guardReqSeq || currentRoom.value?.id !== targetRoom) return;
    guardEnabled.value = Boolean(res.enabled);
    guardBanned.value = Array.isArray(res.banned) ? [...res.banned] : [];
  } catch {
    if (seq === guardReqSeq && currentRoom.value?.id === targetRoom) {
      guardEnabled.value = false;
      guardBanned.value = [];
    }
  } finally {
    if (seq === guardReqSeq) guardLoading.value = false;
  }
}

function addBanned(id: number, name: string) {
  if (!bannedIds.value.has(id)) guardBanned.value = [...guardBanned.value, { id, name }];
}

function removeBanned(id: number) {
  guardBanned.value = guardBanned.value.filter((b) => b.id !== id);
}

async function saveGuard() {
  const r = currentRoom.value;
  if (!r) return;
  const targetRoom = r.id;
  guardSaving.value = true;
  try {
    const res = await api.saveGuard(targetRoom, guardEnabled.value, guardBanned.value);
    const pushedCount = res.rescan?.pushed?.length || 0;
    if (currentRoom.value?.id === targetRoom) {
      guardEnabled.value = Boolean(res.enabled);
      guardBanned.value = res.banned || [];
      lastRescan.value = res.rescan || null;
    }
    toast(
      res.enabled ? `已保存并回推 ${pushedCount} 名玩家卡组` : "保安配置已保存（当前已关闭）",
      "success"
    );
  } catch (e: any) {
    toast(e?.message || "保存保安配置失败", "error");
  } finally {
    guardSaving.value = false;
  }
}

// ---- RCON 控制台 ----
const command = ref("");
const rconInputRef = ref<HTMLInputElement | null>(null);
const rconBusy = ref(false);
const rconLoading = ref(false);
let lineId = 1;

interface RconTemplate {
  cmd: string;
  note: string;
}

const TEMPLATES: RconTemplate[] = [
  { cmd: "display_all_clients", note: "查询当前在线玩家" },
  { cmd: "setsvar WarmupCountdown 15", note: "设置开局倒计时（秒）" },
  { cmd: "setsvar CombatRule 2", note: "设模式：2=征服 / 1=摧毁" },
  { cmd: "setsvar Password ", note: "设置或清除房密（留空清除）" },
  { cmd: "kick <欧根ID>", note: "踢出指定在线玩家" },
  { cmd: "ban <欧根ID> 24", note: "封禁指定玩家（单位小时）" },
  { cmd: "unban <欧根ID>", note: "解除当前房 RCON 封禁" },
  { cmd: "setpvar <欧根ID> PlayerAlliance 0", note: "跳边：0=北约 / 1=华约" },
];

function applyRconTemplate(tpl: RconTemplate) {
  command.value = tpl.cmd;
  rconInputRef.value?.focus();
}

const currentRconLogs = computed(() => {
  const c = currentRoom.value?.id;
  return c ? rconLogsByRoom.value[c] || [] : [];
});

const SOURCE_LABELS: Record<string, string> = {
  action: "一键操作",
  guard: "保安回推",
  deck_edit: "卡组推送",
  console: "控制台",
  variables: "永久配置同步",
};

function sourceLabel(src: string) {
  return SOURCE_LABELS[src] || src || "未知来源";
}

function formatRconAt(at: number) {
  if (!at) return "";
  return new Date(at * 1000).toLocaleTimeString("zh-CN");
}

async function refreshRconHistory() {
  const c = currentRoom.value?.id;
  if (!c) return;
  rconLoading.value = true;
  try {
    await loadRoomRconHistory(c);
  } finally {
    rconLoading.value = false;
  }
}

async function sendCmd() {
  const r = currentRoom.value;
  const cmd = command.value.trim();
  if (!r || !cmd) return;
  rconBusy.value = true;
  try {
    const res = await api.rcon(r.id, cmd);
    const pwMatch = res.command.match(/^setsvar\s+password(?:\s+(.*))?$/i);
    if (res.ok && pwMatch) {
      let pw = (pwMatch[1] || "").trim();
      if (pw.length >= 2 && pw.startsWith("[") && pw.endsWith("]")) pw = pw.slice(1, -1);
      setLocalRoomPassword(r.id, pw);
      if (currentRoom.value?.id === r.id) {
        values.Password = pw;
      }
    }
    // SSE 正常时服务端会广播 rcon_log，避免重复；仅轮询兜底时本地补一条
    if (connMode.value !== "sse") {
      appendRoomRconLog({
        id: lineId++,
        at: Date.now() / 1000,
        room: r.id,
        username: "",
        source: "console",
        command: res.command || cmd,
        reply: res.reply || "Ok.",
        ok: res.ok,
      });
    }
    command.value = "";
  } catch (e: any) {
    appendRoomRconLog({
      id: lineId++,
      at: Date.now() / 1000,
      room: r.id,
      username: "",
      source: "console",
      command: cmd,
      reply: e?.message || "执行失败",
      ok: false,
    });
    toast(e?.message || "RCON 执行失败", "error");
  } finally {
    rconBusy.value = false;
  }
}

// ---- 持久化封禁 ----
const bansMap = ref<Record<string, string>>({});
const banDetails = ref<Record<string, BanDetail>>({});
const bansLoading = ref(false);
const banSearch = ref("");
const banSyncBusy = ref(false);

const filteredBanEntries = computed(() => {
  const q = banSearch.value.trim();
  return Object.entries(bansMap.value)
    .map(([pid, endTs]) => ({
      pid,
      endTs,
      detail: banDetails.value[pid] || null,
    }))
    .filter((item) => {
      if (!q) return true;
      const d = item.detail;
      return matchesFuzzyQuery(q, [
        item.pid,
        d?.original_name,
        d?.last_name,
        d?.steam_id,
        d?.reason,
        d?.banned_by,
      ]);
    });
});

async function copyBanId(val: string, label: string) {
  if (!val) return;
  try {
    await navigator.clipboard.writeText(val);
    toast(`已复制${label}：${val}`, "success");
  } catch {
    toast(`${label}：${val}`, "info");
  }
}

async function loadBans() {
  const r = currentRoom.value;
  if (!r || !can("ban", r.id)) return;
  const targetRoom = r.id;
  const seq = ++bansReqSeq;
  bansLoading.value = true;
  try {
    const res = await api.getBans(targetRoom);
    if (seq !== bansReqSeq || currentRoom.value?.id !== targetRoom) return;
    bansMap.value = res.bans || {};
    banDetails.value = res.details || {};
  } catch (e: any) {
    if (seq === bansReqSeq && currentRoom.value?.id === targetRoom) {
      bansMap.value = {};
      banDetails.value = {};
      toast(e?.message || "读取封禁名单失败", "error");
    }
  } finally {
    if (seq === bansReqSeq) bansLoading.value = false;
  }
}

async function doUnban(pid: string, globalAll = false) {
  const r = currentRoom.value;
  if (!r) return;
  const targetRooms = globalAll
    ? rooms.value.filter((rm) => can("ban", rm.id)).map((rm) => rm.id)
    : [r.id];
  try {
    await api.unban(r.id, pid, targetRooms, { merge_all: globalAll });
    toast(
      globalAll
        ? `已全服解封 #${pid}（${targetRooms.length} 房）`
        : `已从 ${roomDisplayName(r.id)} 解封 #${pid}`,
      "success"
    );
    await loadBans();
  } catch (e: any) {
    toast(e?.message || "解封失败", "error");
  }
}

async function doBanSyncAll() {
  const r = currentRoom.value;
  if (!r) return;
  const targetRooms = rooms.value.filter((rm) => can("ban", rm.id)).map((rm) => rm.id);
  if (!targetRooms.length) return;
  if (
    !(await askConfirm({
      title: "全服封禁名单合并重写",
      message: `确定读取这 ${targetRooms.length} 个房间的封禁名单、清理过期/溢出/注释并全量重写对齐吗？`,
      confirmText: "开始合并重写",
    }))
  ) {
    return;
  }
  banSyncBusy.value = true;
  try {
    const res = await api.banSync(r.id, { rooms: targetRooms, merge_all: true });
    const p = res.persist;
    toast(
      `全服合并重写完成：共 ${p.total_bans} 条，清理过期 ${p.expired_pruned} 条，修正溢出 ${p.clamped_overflow} 条`,
      "success"
    );
    await loadBans();
  } catch (e: any) {
    toast(e?.message || "全服合并重写失败", "error");
  } finally {
    banSyncBusy.value = false;
  }
}

function formatEndTs(tsStr: string) {
  const n = Number(tsStr);
  if (!Number.isFinite(n) || n <= 0) return tsStr;
  return new Date(n * 1000).toLocaleString("zh-CN");
}

// BUG-040：把封禁到期时间戳换成人话「剩余 X 天 / 剩余 X 小时 / 永久 / 已过期」
// 纯函数放在 utils/banTime.ts 里，这里直接引用（也方便单独跑单测）

function resetRoomLocalDrafts(container?: string) {
  rotationPool.value = [];
  rotationBaseline.value = [];
  rotationDirty.value = false;
  rotationStale.value = false;
  applyServerRotation(true);
  guardEnabled.value = false;
  guardBanned.value = [];
  lastRescan.value = null;
  bansMap.value = {};
  banDetails.value = {};
  for (const f of GAME_FIELDS) {
    values[f.var] = f.defaultVal;
  }
  values.Password = container
    ? lookupRoomPassword(roomPasswords.value, {
        id: container,
        container: currentRoom.value?.container,
      })
    : "";
}

// BUG-037：把参数输入框回填成房间真实值（variables.ini + RCON 实时值）。
// 正在编辑（刚点过应用/刚改过）的字段不覆盖，避免打断输入。
const editingVar = ref("");
const liveSettings = computed(() => currentRoom.value?.settings || {});

const roomPasswordState = computed(() => {
  const rm = currentRoom.value;
  return resolveRoomPasswordState({
    plainPassword: rm ? lookupRoomPassword(roomPasswords.value, rm) : "",
    passwordSet: !!rm?.password_set,
    canRoomOps: !!rm?.id && can("room_ops", rm.id),
    canViewPlain: can("view"),
  });
});

function onFieldBlur(varName: string) {
  if (editingVar.value === varName && busyVar.value !== varName) {
    editingVar.value = "";
  }
}

function backfillFromRoomSettings(force = false) {
  const s = liveSettings.value as Record<string, unknown>;
  if (!s) return;
  for (const f of GAME_FIELDS) {
    if (f.var === "Password") continue;
    if (!force && editingVar.value === f.var) continue;
    const raw = s[f.var];
    if (raw === undefined || raw === null || raw === "") continue;
    if (f.kind === "int" || f.kind === "enum") {
      const n = Number(raw);
      if (Number.isFinite(n)) values[f.var] = n;
    } else {
      values[f.var] = String(raw);
    }
  }
}

// ---- 永久配置（variables.ini，独立于 RCON 实时参数，防误触写盘） ----
interface VarRow {
  uid: number;
  key: string;
  value: string;
}

interface VarMeta {
  label: string;
  hint: string;
  risky?: boolean;
}

interface VarsSaveResult {
  appliedRcon: boolean;
  backup: string;
  autoQuotedKeys: string[];
  unknownKeys: string[];
  warnings: string[];
  rconApplied: Array<{ key: string; ok: boolean; reply?: string }>;
  rconAppliedKeys: string[];
  note: string;
  count?: number;
  sha256: string;
}

const FIELD_META: Record<string, VarMeta> = Object.fromEntries(
  GAME_FIELDS.map((f) => [f.var, { label: f.label, hint: f.hint, risky: f.risky }])
);

// 复查 gamefields.ts 之外、variables.ini 中常见的已知参数中文说明
const EXTRA_VAR_META: Record<string, VarMeta> = {
  Map: {
    label: "地图标识（初始 / 固定地图）",
    hint: "如 _4x2_DarkStream_10vs10_CONQ；MapRotationType=0 时必填，否则重启后初始地图可能为空",
  },
  AutoFillAI: { label: "自动补 AI 开关", hint: "1=允许自动补 AI 空位，0=禁止（通常配合 NbIA=0、CoopVsAI=0）" },
  NbIA: { label: "AI 填充数量上限", hint: "自动补充的 AI 数量上限，0 表示不补 AI" },
  CoopVsAI: { label: "人机对战开关", hint: "0=关闭 / 1=开启 人机（Coop vs AI）模式" },
  DeltaTimeCheckAutoFillAI: { label: "自动补 AI 检测间隔", hint: "检测空位并自动补 AI 的间隔（秒）" },
  Private: { label: "私有房间标记", hint: "服务器私有 / 隐藏标记" },
  NeedPassword: { label: "需要密码", hint: "1=需要房密，0=无需房密" },
  Seed: { label: "随机种子", hint: "地图 / 对局随机种子" },
  WithHost: { label: "主机模式", hint: "是否带主机" },
  TickRate: { label: "服务器刷新率 (TickRate)", hint: "服务器模拟频率，通常保持默认" },
  ModList: { label: "Mod 列表", hint: "启用的 Mod 标识列表" },
  ModTagList: { label: "Mod 标签列表", hint: "启用的 Mod 标签列表" },
  ServerTag: { label: "服务器标签", hint: "大厅显示的服务器标签" },
  IsNetworkMode: { label: "网络模式", hint: "网络模式标记" },
  EnvironmentSettings: { label: "环境设置", hint: "环境参数串" },
  GameMode: { label: "游戏模式标识", hint: "较底层模式标识，通常无需手动修改" },
  DeploymentMode: { label: "部署模式", hint: "较底层部署模式标识，通常无需手动修改" },
  MapSelection: { label: "地图选择", hint: "地图选择相关配置" },
  DivisionTagFilter: { label: "师级标签过滤", hint: "按师标签过滤可用单位" },
  PlayerMinLevel: { label: "最低玩家等级", hint: "允许加入的最低玩家等级" },
  PlayerMaxLevel: { label: "最高玩家等级", hint: "允许加入的最高玩家等级" },
};

function varMeta(key: string): VarMeta | null {
  return EXTRA_VAR_META[key] || FIELD_META[key] || null;
}

let varRowSeq = 0;
function makeVarRow(key: string, value: string): VarRow {
  return { uid: ++varRowSeq, key, value };
}

const varsResp = ref<RoomVariablesResponse | null>(null);
const varsRows = ref<VarRow[]>([]);
const varsBaseline = ref<Array<{ key: string; value: string }>>([]);
const varsSha = ref("");
const varsLoading = ref(false);
const varsSaving = ref<"" | "save" | "save_rcon">("");
const varsError = ref("");
const varsConflict = ref(false);
const varsConflictMessage = ref("");
const varsDeleted = ref<Array<{ row: VarRow; index: number }>>([]);
const varsResult = ref<VarsSaveResult | null>(null);
const presetNotice = ref("");
const newVarKey = ref("");
const newVarValue = ref("");
const newVarError = ref("");
let varsReqSeq = 0;

const canEditConfig = computed(() => {
  const c = currentRoom.value?.id;
  return !!c && can("config_edit", c);
});
const varsCanEdit = computed(() => !!varsResp.value?.can_edit && canEditConfig.value);
const knownVarsList = computed<string[]>(() => {
  const fromApi = varsResp.value?.known_vars;
  return Array.isArray(fromApi) && fromApi.length ? fromApi : KNOWN_SERVER_VARS;
});
const varsDirty = computed(() => {
  const cur = varsRows.value.map((r) => [r.key, r.value]);
  const base = varsBaseline.value.map((r) => [r.key, r.value]);
  return JSON.stringify(cur) !== JSON.stringify(base);
});
const varsValidation = computed(() =>
  validateVariableEntriesDraft(
    varsRows.value.map((r) => ({ key: r.key, value: r.value })),
    knownVarsList.value
  )
);
const extraValidationWarnings = computed(() =>
  varsValidation.value.warnings.filter(
    (w) =>
      !(
        varsValidation.value.missingMapForFixedRotation &&
        w.includes("MapRotationType=0")
      )
  )
);
const activeMapCode = computed(() => {
  const rm = currentRoom.value?.map;
  if (rm) return String(rm).trim();
  const s = liveSettings.value as Record<string, unknown>;
  return String(s.Map ?? "").trim();
});

function resetVariablesState() {
  varsReqSeq++;
  varsResp.value = null;
  varsRows.value = [];
  varsBaseline.value = [];
  varsSha.value = "";
  varsLoading.value = false;
  varsSaving.value = "";
  varsError.value = "";
  varsConflict.value = false;
  varsConflictMessage.value = "";
  varsDeleted.value = [];
  varsResult.value = null;
  presetNotice.value = "";
  newVarKey.value = "";
  newVarValue.value = "";
  newVarError.value = "";
}

async function loadRoomVariables(opts?: { silent?: boolean }) {
  const rid = currentRoom.value?.id;
  if (!rid) return;
  if (!can("config_edit", rid) && !can("room_ops", rid)) {
    varsResp.value = null;
    return;
  }
  const seq = ++varsReqSeq;
  varsLoading.value = true;
  varsError.value = "";
  try {
    const res = await api.getRoomVariables(rid);
    if (seq !== varsReqSeq || currentRoom.value?.id !== rid) return;
    varsResp.value = res;
    varsSha.value = res.sha256 || "";
    varsRows.value = (res.entries || []).map((e) =>
      makeVarRow(String(e.key ?? ""), e.value == null ? "" : String(e.value))
    );
    varsBaseline.value = varsRows.value.map((r) => ({ key: r.key, value: r.value }));
    varsDeleted.value = [];
    varsConflict.value = false;
    varsConflictMessage.value = "";
  } catch (e: any) {
    if (seq !== varsReqSeq || currentRoom.value?.id !== rid) return;
    varsError.value = e?.message || "读取 variables.ini 失败";
    if (!opts?.silent) toast(varsError.value, "error");
  } finally {
    if (seq === varsReqSeq) varsLoading.value = false;
  }
}

async function refreshVariables() {
  if (varsDirty.value) {
    const ok = await askConfirm({
      title: "重新加载 variables.ini",
      message: "当前有未保存的修改，重新加载将丢弃这些修改。确定继续吗？",
      confirmText: "丢弃并重新加载",
      danger: true,
    });
    if (!ok) return;
  }
  presetNotice.value = "";
  await loadRoomVariables();
}

function applyPreset(key: VariablePresetKey) {
  if (!varsCanEdit.value || varsLoading.value || varsSaving.value) return;
  const res = applyVariablePreset(
    varsRows.value.map((r) => ({ key: r.key, value: r.value })),
    key,
    { currentMap: activeMapCode.value }
  );
  // 保留未涉及行的 uid，避免输入框失焦/重建
  const oldUidByKey = new Map<string, number>();
  for (const r of varsRows.value) {
    if (!oldUidByKey.has(r.key)) oldUidByKey.set(r.key, r.uid);
  }
  varsRows.value = res.entries.map((e) => {
    const old = oldUidByKey.get(e.key);
    if (old) {
      oldUidByKey.delete(e.key);
      return { uid: old, key: e.key, value: e.value };
    }
    return makeVarRow(e.key, e.value);
  });
  presetNotice.value = res.notice;
  newVarError.value = "";
}

function removeVarRow(idx: number) {
  if (!varsCanEdit.value) return;
  const [row] = varsRows.value.splice(idx, 1);
  if (row) varsDeleted.value.push({ row, index: idx });
}

function undoRemoveVarRow() {
  if (!varsCanEdit.value) return;
  const item = varsDeleted.value.pop();
  if (!item) return;
  const at = Math.max(0, Math.min(item.index, varsRows.value.length));
  varsRows.value.splice(at, 0, item.row);
}

function addCustomVar() {
  if (!varsCanEdit.value) return;
  newVarError.value = "";
  const k = newVarKey.value.trim();
  const v = newVarValue.value;
  if (!k) {
    newVarError.value = "变量名不能为空";
    return;
  }
  if (!VARIABLE_KEY_RE.test(k)) {
    newVarError.value = "变量名不合法：需字母开头，仅含字母/数字/下划线，最长 64 位";
    return;
  }
  if (varsRows.value.some((r) => r.key === k)) {
    newVarError.value = `已存在同名参数：${k}`;
    return;
  }
  if (/[\r\n\x00]/.test(v)) {
    newVarError.value = "参数值不能包含换行或空字符";
    return;
  }
  if (k === "ServerName" && /[\[\]]/.test(v)) {
    newVarError.value = "ServerName 不能包含方括号 [ 或 ]";
    return;
  }
  varsRows.value.push(makeVarRow(k, v));
  newVarKey.value = "";
  newVarValue.value = "";
}

function fillCurrentMap() {
  if (!varsCanEdit.value) return;
  const map = activeMapCode.value;
  if (!map) {
    toast("暂未获取到当前地图，请等待房间状态刷新或手动输入 Map", "error");
    return;
  }
  const existing = varsRows.value.find((r) => r.key === "Map");
  if (existing) existing.value = map;
  else varsRows.value.push(makeVarRow("Map", map));
  toast(`已填入当前地图：${map}`, "success");
}

async function saveVariables(applyRcon: boolean) {
  const rid = currentRoom.value?.id;
  if (!rid || !varsCanEdit.value || varsSaving.value) return;
  if (!varsValidation.value.ok) {
    toast(varsValidation.value.errorMessages[0] || "永久配置校验未通过，请修正后再保存", "error");
    return;
  }
  if (!varsDirty.value) return;
  if (applyRcon) {
    const ok = await askConfirm({
      title: "保存并同步到当前局 (RCON)",
      message:
        "将写入 variables.ini，并把可实时下发的参数通过 RCON setsvar 同步到当前对局。\n\n• 高危参数 MaxTeamSize / DeltaMaxTeamSize 与未知自定义键不会走 RCON；\n• 不会自动重启任何有人房间，重启后永久配置完全生效。\n\n确认继续吗？",
      confirmText: "保存并同步",
    });
    if (!ok) return;
  }
  varsSaving.value = applyRcon ? "save_rcon" : "save";
  varsConflict.value = false;
  varsConflictMessage.value = "";
  varsError.value = "";
  try {
    const res = await api.saveRoomVariables(
      rid,
      varsRows.value.map((r) => ({ key: r.key, value: r.value })),
      {
        expected_sha256: varsSha.value || undefined,
        also_apply_rcon: applyRcon,
      }
    );
    if (currentRoom.value?.id !== rid) return;
    varsResult.value = {
      appliedRcon: applyRcon,
      backup: res.backup || "",
      autoQuotedKeys: res.auto_quoted_keys || [],
      unknownKeys: res.unknown_keys || [],
      warnings: res.warnings || [],
      rconApplied: Array.isArray(res.rcon_applied) ? res.rcon_applied : [],
      rconAppliedKeys: res.rcon_applied_keys || [],
      note: res.note || "",
      count: res.count,
      sha256: res.sha256 || "",
    };
    presetNotice.value = "";
    toast(
      applyRcon ? "永久配置已保存，并已尝试同步到当前局 (RCON)" : "永久配置已保存（下次重启房间生效）",
      "success"
    );
    await loadRoomVariables({ silent: true });
  } catch (e: any) {
    if (currentRoom.value?.id !== rid) return;
    if (e instanceof ApiError && e.status === 409) {
      varsConflict.value = true;
      const d = e.details as { error?: string; message?: string } | undefined;
      varsConflictMessage.value = e.message || d?.error || "variables.ini 已被其他操作修改";
      toast("保存冲突：配置文件已被其他操作修改，请重新加载最新配置后再保存", "error");
    } else {
      varsError.value = e?.message || "保存永久配置失败";
      toast(varsError.value, "error");
    }
  } finally {
    if (currentRoom.value?.id === rid) varsSaving.value = "";
  }
}

/** 实时参数当前值是否与 variables.ini 永久值不同（仅已加载永久配置时比较） */
function differsFromPermanent(varName: string): boolean {
  const resp = varsResp.value;
  const entries = resp?.entries;
  if (!resp || !entries || !entries.length) return false;
  const entry = entries.find((e) => e.key === varName);
  if (!entry) return false;
  if (varName === "Password") {
    if (resp.masked) return false;
    const livePw = currentRoom.value
      ? lookupRoomPassword(roomPasswords.value, currentRoom.value)
      : "";
    return stripOuterQuotes(entry.value).trim() !== livePw.trim();
  }
  const s = liveSettings.value as Record<string, unknown>;
  const raw = s[varName];
  if (raw === undefined || raw === null || raw === "") return false;
  return String(raw).trim() !== stripOuterQuotes(entry.value).trim();
}

watch(
  () => currentRoom.value?.id,
  () => {
    backfillFromRoomSettings(true);
  }
);

// 参数实时变化：只回填没在编辑的字段，避免打断输入
watch(
  () => JSON.stringify(currentRoom.value?.settings || {}),
  () => {
    backfillFromRoomSettings(false);
  }
);

// BUG-037：房间重启（boot_count 增长）后参数与房密一律重置回 variables.ini 真实值
watch(
  () => currentRoom.value?.boot_count,
  (now, before) => {
    if (now != null && before != null && now > before) {
      for (const f of GAME_FIELDS) {
        values[f.var] = f.defaultVal;
      }
      if (editingVar.value !== "Password") {
        values.Password = "";
      }
      backfillFromRoomSettings(true);
    }
  }
);

watch(
  () => currentRoom.value?.id,
  (c) => {
    refreshedRotationMeta.value = null;
    resetRoomLocalDrafts(c);
    resetVariablesState();
    if (c) void loadRoomVariables({ silent: true });
    loadGuard();
    if (activeSubTab.value === "bans") loadBans();
    if (c && activeSubTab.value === "rcon") refreshRconHistory();
  }
);

watch(
  () =>
    currentRoom.value ? lookupRoomPassword(roomPasswords.value, currentRoom.value) : "",
  (pw) => {
    if (editingVar.value === "Password") return;
    values.Password = pw;
  }
);

watch(activeSubTab, (t) => {
  if (t === "bans") loadBans();
  if (t === "rcon") refreshRconHistory();
  if (t === "settings") backfillFromRoomSettings(true);
  if (t === "variables") void loadRoomVariables();
});

onMounted(async () => {
  resetRoomLocalDrafts(currentRoom.value?.id);
  if (currentRoom.value?.id) void loadRoomVariables({ silent: true });
  // 老快照没有 rotation 字段（旧采集器），主动向采集器要一次真实 maps.ini
  if (currentRoom.value && currentRoom.value.rotation === undefined) {
    void refreshRotation(false);
  }
  ensureAllUnits().catch(() => {});
  loadGuard();
  if (activeSubTab.value === "bans") loadBans();
  if (activeSubTab.value === "rcon") refreshRconHistory();
});
</script>

<template>
  <aside v-if="currentRoom" class="surface-card rounded-2xl overflow-hidden xl:sticky xl:top-20">
    <!-- 顶部紧凑分段条 -->
    <div class="p-2 border-b border-[var(--border)]">
      <div
        class="segmented-track grid gap-0.5 text-xs"
        :style="{ gridTemplateColumns: `repeat(${tabs.length}, minmax(0, 1fr))` }"
      >
        <button
          v-for="t in tabs"
          :key="t.key"
          type="button"
          class="segmented-item py-1.5 px-0.5 font-medium cursor-pointer text-center text-[11px]"
          :class="activeSubTab === t.key ? 'segmented-item-active' : ''"
          :title="
            t.key === 'settings'
              ? '实时参数 (RCON 临时)：本局生效，重启后恢复为 variables.ini'
              : t.key === 'variables'
              ? '永久配置 (variables.ini)：写盘持久化，默认下次重启生效'
              : t.label
          "
          @click="activeSubTab = t.key"
        >
          {{ t.label }}
        </button>
      </div>
    </div>

    <div class="p-4 space-y-4 text-xs">
      <!-- 1. 地图与轮换 -->
      <template v-if="activeSubTab === 'maps'">
        <div class="space-y-2.5">
          <div class="flex items-center justify-between gap-2">
            <span class="font-semibold text-[var(--ink)] flex items-center gap-1.5">
              <MapIcon class="w-3.5 h-3.5 text-[var(--ink-2)]" />
              快速切图
            </span>
            <div class="segmented-track inline-flex items-center gap-0.5 text-[11px]">
              <button
                v-for="m in (['ALL', 'CONQ', 'DEST'] as const)"
                :key="m"
                type="button"
                class="segmented-item px-2.5 py-0.5 cursor-pointer"
                :class="modeFilter === m ? 'segmented-item-active' : ''"
                @click="modeFilter = m"
              >
                {{ m === "ALL" ? "全部" : m === "CONQ" ? "征服" : "摧毁" }}
              </button>
            </div>
          </div>

          <div class="segmented-track grid grid-cols-6 gap-0.5 text-[11px]">
            <button
              v-for="s in SIZE_FILTERS"
              :key="s.key"
              type="button"
              class="segmented-item py-1 text-center cursor-pointer tabular-nums"
              :class="sizeFilter === s.key ? 'segmented-item-active' : ''"
              @click="sizeFilter = s.key"
            >
              {{ s.label }}
            </button>
          </div>

          <div class="relative">
            <Search class="w-3.5 h-3.5 text-[var(--ink-3)] absolute left-3 top-1/2 -translate-y-1/2" />
            <input
              v-model="mapSearch"
              type="text"
              placeholder="搜地图名 / 代码 / 人数 / 征服..."
              class="surface-control w-full rounded-lg pl-9 pr-8 py-1.5 text-xs text-[var(--ink)] placeholder-[var(--ink-3)] focus:outline-none"
            />
            <button
              v-if="mapSearch"
              type="button"
              aria-label="清空地图搜索"
              class="absolute right-2.5 top-1/2 -translate-y-1/2 text-[var(--ink-3)] hover:text-[var(--ink)] cursor-pointer"
              @click="mapSearch = ''"
            >
              <X class="w-3.5 h-3.5" />
            </button>
          </div>

          <div class="max-h-[300px] overflow-y-auto divide-y divide-[var(--border)] rounded-xl bg-[var(--bg-subtle)]/40">
            <div
              v-for="m in filteredMaps"
              :key="m.code"
              class="px-3 py-2 flex items-center justify-between gap-2 hover:bg-[var(--bg-hover)] transition"
            >
              <div class="min-w-0">
                <div class="flex items-center gap-1.5 min-w-0">
                  <span class="font-medium text-[var(--ink)] truncate">{{ m.zh }}</span>
                  <span
                    v-if="parseMapMeta(m.code, m.mode).badgeText"
                    class="shrink-0 rounded-md bg-[var(--bg-subtle)] px-1.5 py-0.5 text-[10px] font-mono text-[var(--ink-2)]"
                  >
                    {{ parseMapMeta(m.code, m.mode).badgeText }}
                  </span>
                </div>
                <div class="text-[11px] font-mono text-[var(--ink-3)] truncate mt-0.5">{{ m.code }}</div>
              </div>
              <div v-if="can('room_ops', currentRoom.id)" class="flex items-center gap-1 shrink-0">
                <button
                  type="button"
                  class="btn-tactile rounded-md bg-[var(--bg-subtle)] hover:bg-[var(--bg-hover)] px-2 py-1 text-[11px] text-[var(--ink-2)] hover:text-[var(--ink)] cursor-pointer"
                  @click="addToRotation(m.code)"
                >
                  +轮换
                </button>
                <button
                  type="button"
                  :disabled="mapBusy === m.code"
                  class="btn-tactile inline-flex items-center gap-1 rounded-md bg-[var(--accent-soft)] hover:bg-[var(--accent)] px-2.5 py-1 text-[11px] font-medium text-[var(--accent-text)] hover:text-white cursor-pointer disabled:opacity-40"
                  @click="switchNow(m.code)"
                >
                  <Zap class="w-3 h-3" />切图
                </button>
              </div>
            </div>
            <div v-if="!filteredMaps.length" class="p-6 text-center text-[var(--ink-3)]">无匹配地图</div>
          </div>
        </div>

        <div class="pt-3 border-t border-[var(--border)] space-y-2">
          <div class="flex items-center justify-between gap-2">
            <span class="font-semibold text-[var(--ink)] flex items-center gap-1.5">
              轮换池（{{ rotationPool.length }}）
              <span
                v-if="rotationDirty"
                class="rounded px-1 py-0.5 text-[10px] font-normal bg-[var(--bg-subtle)] text-[var(--ink-3)]"
                title="草稿尚未写入服务器"
              >未保存</span>
            </span>
            <div class="flex items-center gap-1">
              <button
                type="button"
                :disabled="mapBusy === 'rot-refresh'"
                class="inline-flex items-center gap-1 rounded-lg border border-[var(--border)] px-2 py-1 text-[11px] text-[var(--ink-2)] cursor-pointer disabled:opacity-50"
                :title="`重新读取服务器真实 ${rotationFileName}`"
                @click="refreshRotation(true)"
              >
                <RefreshCw class="w-3 h-3" :class="mapBusy === 'rot-refresh' ? 'animate-spin' : ''" />刷新
              </button>
              <button
                v-if="can('room_ops', currentRoom.id) && rotationPool.length"
                type="button"
                :disabled="mapBusy === 'save-rot' || !rotationCanSave"
                class="inline-flex items-center gap-1 rounded-lg bg-[var(--cta-bg)] text-[var(--cta-fg)] px-2.5 py-1 text-[11px] font-semibold cursor-pointer disabled:opacity-50"
                @click="saveRotation"
              >
                <Save class="w-3 h-3" />{{ rotationMissingFile ? '创建并写入' : '写入' }} {{ rotationFileName }}
              </button>
            </div>
          </div>
          <div class="text-[10px] leading-snug text-[var(--ink-3)]">
            <template v-if="isFileRotationSource(rotationSource) && effectiveMapsIniOk !== false">已读取服务器真实 {{ rotationFileName }}</template>
            <template v-else-if="rotationSource === 'demo'">演示模式轮换池（内存模拟，不写盘）</template>
            <template v-else-if="rotationMissingFile">服务器尚未创建 {{ rotationFileName }}，编辑后点击保存将自动创建</template>
            <template v-else>当前为旧采集器按日志推导的列表，升级采集器后读取真实 maps.txt</template>
            <span v-if="effectiveMapsIniOk === false && effectiveMapsIniError && !rotationMissingFile">
              （{{ effectiveMapsIniError }}）
            </span>
          </div>
          <div
            v-if="rotationStale"
            class="rounded-lg border border-amber-500/40 bg-amber-500/10 px-2.5 py-1.5 text-[11px] text-[var(--ink-2)]"
          >
            服务器上的轮换池已被其他人修改，请先
            <button type="button" class="font-semibold underline cursor-pointer" @click="refreshRotation(true)">刷新</button>
            再编辑，否则保存会被拒绝。
          </div>
          <div v-if="rotationPool.length" class="space-y-1 max-h-32 overflow-y-auto">
            <div
              v-for="(code, idx) in rotationPool"
              :key="code"
              class="flex items-center justify-between rounded-lg bg-[var(--bg-subtle)] px-2.5 py-1.5"
            >
              <span class="truncate">{{ idx + 1 }}. {{ formatMapTitle(maps[code] || code, code) }}</span>
              <button
                v-if="can('room_ops', currentRoom.id)"
                type="button"
                class="text-[var(--ink-3)] hover:text-[var(--pact)] cursor-pointer"
                @click="removeFromRotation(code)"
              >
                <Trash2 class="w-3.5 h-3.5" />
              </button>
            </div>
          </div>
          <div v-else class="text-[11px] text-[var(--ink-3)]">点击上方「+轮换」加入列表</div>
        </div>
      </template>

      <!-- 2. 游戏参数（RCON setsvar） -->
      <template v-else-if="activeSubTab === 'settings'">
        <div class="rounded-xl bg-[var(--warn-soft)] px-3 py-2.5 flex items-start gap-2 text-[11px] text-[var(--ink)]">
          <AlertTriangle class="w-3.5 h-3.5 text-[var(--warn)] shrink-0 mt-0.5" />
          <span>
            通过 RCON 下发，本局立即生效，重启房间后恢复为 <code>variables.ini</code>；本页仅发送 <code>setsvar</code>，绝不写盘。
          </span>
        </div>

        <div class="flex items-center gap-2">
          <div class="relative flex-1">
            <Search class="w-3.5 h-3.5 text-[var(--ink-3)] absolute left-3 top-1/2 -translate-y-1/2" />
            <input
              v-model="fieldSearch"
              type="text"
              placeholder="搜 21 项房间参数..."
              class="surface-control w-full rounded-lg pl-9 pr-8 py-1.5 text-xs text-[var(--ink)] placeholder-[var(--ink-3)] focus:outline-none"
            />
            <button
              v-if="fieldSearch"
              type="button"
              aria-label="清空参数搜索"
              class="absolute right-2.5 top-1/2 -translate-y-1/2 text-[var(--ink-3)] hover:text-[var(--ink)] cursor-pointer"
              @click="fieldSearch = ''"
            >
              <X class="w-3.5 h-3.5" />
            </button>
          </div>
          <button
            v-if="can('room_ops', currentRoom.id)"
            type="button"
            :disabled="restarting"
            class="inline-flex items-center gap-1 rounded-lg bg-[var(--pact-soft)] hover:bg-[var(--pact)] hover:text-white px-2.5 py-1.5 text-xs font-medium text-[var(--pact)] cursor-pointer transition shrink-0"
            @click="doRestart"
          >
            <RotateCcw class="w-3.5 h-3.5" :class="restarting ? 'animate-spin' : ''" />重启
          </button>
        </div>

        <div class="max-h-[430px] overflow-y-auto space-y-2.5 pr-0.5">
          <div
            v-for="f in filteredFields"
            :key="f.var"
            class="rounded-xl p-3 space-y-2"
            :class="f.risky ? 'bg-[var(--pact-soft)]' : 'bg-[var(--bg-subtle)]/70'"
          >
            <div class="flex items-center justify-between gap-2">
              <span class="font-medium text-[var(--ink)] flex items-center gap-1.5">
                <Sliders class="w-3 h-3 text-[var(--ink-2)]" />{{ f.label }}
              </span>
              <span class="flex items-center gap-1.5 min-w-0">
                <span
                  v-if="differsFromPermanent(f.var)"
                  class="px-1.5 py-0.5 rounded bg-[var(--warn-soft)] text-[var(--warn)] text-[10px] font-medium shrink-0"
                  title="当前 RCON 实时值与 variables.ini 中的永久值不一致"
                >
                  与永久值不同
                </span>
                <span class="font-mono text-[10px] text-[var(--ink-3)]">{{ f.var }}</span>
              </span>
            </div>
            <div class="flex items-center gap-1.5">
              <select
                v-if="f.kind === 'enum'"
                v-model.number="values[f.var]"
                class="flex-1 rounded-lg bg-[var(--bg-surface)] px-2.5 py-1.5 text-xs text-[var(--ink)] focus:outline-none"
              >
                <option v-for="[ov, ol] in f.options" :key="ov" :value="ov">{{ ol }}</option>
              </select>
              <input
                v-else-if="f.kind === 'int'"
                v-model.number="values[f.var]"
                type="number"
                :min="f.lo"
                :max="f.hi"
                class="flex-1 rounded-lg bg-[var(--bg-surface)] px-2.5 py-1.5 text-xs font-mono text-[var(--ink)] focus:outline-none"
              />
              <input
                v-else
                v-model="values[f.var]"
                type="text"
                :placeholder="f.var === 'Password' ? '明文输入房密，留空清除' : '输入文本'"
                class="flex-1 rounded-lg bg-[var(--bg-surface)] px-2.5 py-1.5 text-xs text-[var(--ink)] focus:outline-none"
                :class="f.var === 'Password' ? 'font-mono' : ''"
                @focus="f.var === 'Password' ? (editingVar = 'Password') : undefined"
                @blur="f.var === 'Password' ? onFieldBlur('Password') : undefined"
              />
              <button
                v-if="can('room_ops', currentRoom.id)"
                type="button"
                :disabled="busyVar === f.var"
                class="btn-tactile rounded-lg bg-[var(--accent-soft)] hover:bg-[var(--accent)] px-2.5 py-1.5 text-[11px] font-medium text-[var(--accent-text)] hover:text-white cursor-pointer shrink-0 disabled:opacity-40"
                @click="applyField(f)"
              >
                应用
              </button>
            </div>
            <div v-if="f.var === 'Password'" class="flex items-center justify-between gap-2 text-[11px] pt-0.5">
              <template v-if="roomPasswordState.state === 'plain'">
                <span class="font-mono text-[var(--warn)] truncate">
                  当前房密：{{ roomPasswordState.plainText }}
                </span>
                <div class="flex items-center gap-1.5 shrink-0">
                  <button
                    v-if="roomPasswordState.canCopy"
                    type="button"
                    class="text-[var(--ink-2)] hover:text-[var(--ink)] cursor-pointer"
                    @click="copyCurrentPw(roomPasswordState.plainText)"
                  >
                    复制
                  </button>
                  <button
                    v-if="roomPasswordState.canClear"
                    type="button"
                    class="text-[var(--pact)] hover:opacity-80 cursor-pointer"
                    @click="clearRoomPassword"
                  >
                    清除
                  </button>
                </div>
              </template>
              <template v-else-if="roomPasswordState.state === 'set_hidden'">
                <span class="text-[var(--warn)]">当前已设房密（明文不可见）</span>
                <button
                  v-if="roomPasswordState.canClear"
                  type="button"
                  class="text-[var(--pact)] hover:opacity-80 cursor-pointer shrink-0"
                  @click="clearRoomPassword"
                >
                  清除
                </button>
              </template>
              <span v-else class="text-[var(--ink-3)]">当前未设置房密</span>
            </div>
          </div>
        </div>
      </template>

      <!-- 2b. 永久配置（variables.ini，独立子页签） -->
      <template v-else-if="activeSubTab === 'variables'">
        <div class="rounded-xl bg-[var(--accent-soft)] px-3 py-2.5 flex items-start gap-2 text-[11px] text-[var(--accent-text)]">
          <FileText class="w-3.5 h-3.5 shrink-0 mt-0.5" />
          <span>
            独立于「实时参数」的永久配置：直接读写服务器真实 <code>variables.ini</code>。
            保存后默认<strong>下次重启房间生效</strong>，与 RCON 实时参数彻底分开，避免误触写盘。
          </span>
        </div>

        <div
          v-if="!canEditConfig"
          class="rounded-xl bg-[var(--warn-soft)] px-3 py-2.5 flex items-start gap-2 text-[11px] text-[var(--ink)]"
        >
          <AlertTriangle class="w-3.5 h-3.5 text-[var(--warn)] shrink-0 mt-0.5" />
          <span>
            只读视图：当前账号缺少「永久配置 (variables.ini)」权限（<code>config_edit</code>），无法修改或保存；密码等敏感字段已脱敏。
          </span>
        </div>

        <!-- 文件信息 -->
        <div class="rounded-xl bg-[var(--bg-subtle)]/70 p-3 space-y-1.5">
          <div class="flex items-center justify-between gap-2">
            <span class="font-medium text-[var(--ink)] flex items-center gap-1.5">
              <FileText class="w-3 h-3" />variables.ini 文件信息
            </span>
            <button
              type="button"
              :disabled="varsLoading"
              class="inline-flex items-center gap-1 rounded-lg surface-control px-2 py-1 text-[11px] text-[var(--ink-2)] hover:text-[var(--ink)] cursor-pointer disabled:opacity-40"
              @click="refreshVariables"
            >
              <RefreshCw class="w-3 h-3" :class="varsLoading ? 'animate-spin' : ''" />刷新
            </button>
          </div>
          <div class="font-mono text-[10px] text-[var(--ink-2)] break-all" :title="varsResp?.path || ''">
            {{ varsResp?.path || (varsLoading ? "正在读取..." : "（未加载）") }}
          </div>
          <div class="flex flex-wrap items-center gap-1.5 text-[10px]">
            <span
              v-if="varsResp"
              class="px-1.5 py-0.5 rounded"
              :class="
                varsResp.writable
                  ? 'bg-[var(--ok-soft)] text-[var(--ok)]'
                  : 'bg-[var(--warn-soft)] text-[var(--warn)]'
              "
            >
              {{ varsResp.writable ? "可写" : "不可写 / 只读" }}
            </span>
            <span
              v-if="varsResp"
              class="font-mono px-1.5 py-0.5 rounded bg-[var(--bg-subtle)] text-[var(--ink-2)]"
              :title="varsSha"
            >
              sha256: {{ varsSha ? varsSha.slice(0, 8) : "-" }}
            </span>
            <span
              v-if="varsResp && varsResp.exists === false"
              class="px-1.5 py-0.5 rounded bg-[var(--warn-soft)] text-[var(--warn)]"
            >
              文件不存在（保存后新建）
            </span>
            <span
              v-if="varsDirty"
              class="px-1.5 py-0.5 rounded bg-[var(--warn-soft)] text-[var(--warn)] font-medium"
            >
              有未保存修改
            </span>
          </div>
        </div>

        <div
          v-if="varsLoading && !varsResp"
          class="text-center py-6 text-[11px] text-[var(--ink-3)]"
        >
          正在读取 variables.ini...
        </div>
        <div
          v-else-if="varsError && !varsResp"
          class="rounded-xl bg-[var(--pact-soft)] px-3 py-2.5 text-[11px] text-[var(--pact)] space-y-2"
        >
          <div class="flex items-start gap-2">
            <AlertTriangle class="w-3.5 h-3.5 shrink-0 mt-0.5" />
            <span>读取失败：{{ varsError }}</span>
          </div>
          <button
            type="button"
            class="btn-tactile rounded-lg bg-[var(--bg-surface)] px-2.5 py-1 text-[11px] font-medium text-[var(--ink)] cursor-pointer"
            @click="loadRoomVariables()"
          >
            重试读取
          </button>
        </div>

        <template v-else-if="varsResp">
          <!-- 409 冲突 -->
          <div
            v-if="varsConflict"
            class="rounded-xl bg-[var(--pact-soft)] px-3 py-2.5 text-[11px] text-[var(--pact)] space-y-2"
          >
            <div class="flex items-start gap-2">
              <AlertTriangle class="w-3.5 h-3.5 shrink-0 mt-0.5" />
              <span>
                保存冲突：{{ varsConflictMessage || "variables.ini 已被其他操作修改" }}（sha256
                不匹配，本次未写盘）。请先重新加载最新配置，再决定是否重新修改。
              </span>
            </div>
            <button
              type="button"
              :disabled="varsLoading"
              class="btn-tactile inline-flex items-center gap-1 rounded-lg bg-[var(--bg-surface)] px-2.5 py-1.5 text-[11px] font-medium text-[var(--ink)] cursor-pointer disabled:opacity-40"
              @click="loadRoomVariables()"
            >
              <RefreshCw class="w-3 h-3" :class="varsLoading ? 'animate-spin' : ''" />重新加载最新配置
            </button>
          </div>

          <div
            v-if="varsError && varsResp"
            class="rounded-xl bg-[var(--pact-soft)] px-3 py-2 text-[11px] text-[var(--pact)] flex items-start gap-2"
          >
            <AlertTriangle class="w-3.5 h-3.5 shrink-0 mt-0.5" />
            <span>操作失败：{{ varsError }}</span>
          </div>

          <div
            v-if="varsResp.warnings && varsResp.warnings.length"
            class="rounded-xl bg-[var(--warn-soft)] px-3 py-2 text-[11px] text-[var(--ink)] space-y-1"
          >
            <div class="font-medium">服务端校验提醒</div>
            <ul class="list-disc pl-4 space-y-0.5">
              <li v-for="(w, i) in varsResp.warnings" :key="i">{{ w }}</li>
            </ul>
          </div>

          <!-- 一键快捷预设 -->
          <div class="space-y-1.5">
            <div class="text-[11px] font-medium text-[var(--ink-2)] flex items-center gap-1">
              <Zap class="w-3 h-3" />一键快捷预设（仅修改下方草稿，点击保存后才会写盘）
            </div>
            <div class="grid grid-cols-2 gap-1.5">
              <button
                v-for="p in VARIABLE_PRESETS"
                :key="p.key"
                type="button"
                :disabled="!varsCanEdit || !!varsSaving || varsLoading"
                :title="p.description"
                class="btn-tactile rounded-lg bg-[var(--accent-soft)] hover:bg-[var(--accent)] px-2 py-1.5 text-[11px] font-medium text-[var(--accent-text)] hover:text-white cursor-pointer transition disabled:opacity-40 disabled:cursor-not-allowed"
                @click="applyPreset(p.key)"
              >
                {{ p.label }}
              </button>
            </div>
            <div
              v-if="presetNotice"
              class="rounded-lg bg-[var(--warn-soft)] px-2.5 py-1.5 text-[11px] text-[var(--warn)]"
            >
              {{ presetNotice }}
            </div>
          </div>

          <!-- 有序键值对表格 -->
          <div class="rounded-xl border border-[var(--border)] overflow-hidden">
            <div class="max-h-[360px] overflow-y-auto divide-y divide-[var(--border)]">
              <div
                v-for="(r, idx) in varsRows"
                :key="r.uid"
                class="p-2.5 space-y-1.5"
                :class="
                  varMeta(r.key)?.risky
                    ? 'bg-[var(--pact-soft)]'
                    : idx % 2
                    ? 'bg-[var(--bg-subtle)]/40'
                    : ''
                "
              >
                <div class="flex items-start justify-between gap-2">
                  <div class="min-w-0">
                    <div class="flex items-center gap-1.5 flex-wrap">
                      <span class="font-medium text-[var(--ink)]">
                        {{ varMeta(r.key)?.label || r.key }}
                      </span>
                      <span class="font-mono text-[10px] text-[var(--ink-3)]">{{ r.key }}</span>
                      <span
                        v-if="varMeta(r.key)?.risky"
                        class="px-1 py-0.5 rounded bg-[var(--pact-soft)] text-[var(--pact)] text-[10px] font-medium"
                      >
                        高危
                      </span>
                      <span
                        v-if="!varMeta(r.key)"
                        class="px-1 py-0.5 rounded bg-[var(--warn-soft)] text-[var(--warn)] text-[10px]"
                      >
                        自定义键
                      </span>
                      <span
                        v-if="varsValidation.autoQuoteKeys.includes(r.key)"
                        class="px-1 py-0.5 rounded bg-[var(--warn-soft)] text-[var(--warn)] text-[10px]"
                      >
                        将自动加双引号
                      </span>
                    </div>
                    <div
                      v-if="varMeta(r.key)?.hint"
                      class="text-[10px] text-[var(--ink-3)] mt-0.5 leading-relaxed"
                    >
                      {{ varMeta(r.key)?.hint }}
                    </div>
                  </div>
                  <button
                    v-if="varsCanEdit"
                    type="button"
                    class="shrink-0 rounded-lg p-1 text-[var(--ink-3)] hover:text-[var(--pact)] hover:bg-[var(--bg-hover)] cursor-pointer transition"
                    :title="`删除 ${r.key}（可撤销）`"
                    :aria-label="`删除 ${r.key}`"
                    @click="removeVarRow(idx)"
                  >
                    <Trash2 class="w-3.5 h-3.5" />
                  </button>
                </div>
                <input
                  v-model="r.value"
                  type="text"
                  :disabled="!varsCanEdit"
                  :placeholder="r.key === 'Password' && !varsCanEdit ? '（只读 / 已脱敏）' : '参数值'"
                  class="w-full rounded-lg bg-[var(--bg-surface)] px-2.5 py-1.5 text-xs text-[var(--ink)] focus:outline-none disabled:opacity-60"
                  :class="r.key === 'Password' ? 'font-mono' : ''"
                />
              </div>
              <div
                v-if="!varsRows.length"
                class="p-4 text-center text-[11px] text-[var(--ink-3)]"
              >
                当前没有任何参数条目，请通过下方「新增自定义参数」添加，或使用上方快捷预设。
              </div>
            </div>
          </div>

          <div
            v-if="varsDeleted.length"
            class="flex items-center justify-between gap-2 rounded-lg bg-[var(--bg-subtle)] px-2.5 py-1.5 text-[11px]"
          >
            <span class="text-[var(--ink-2)] truncate">
              已删除 {{ varsDeleted.length }} 项（最近：{{ varsDeleted[varsDeleted.length - 1].row.key }}）
            </span>
            <button
              type="button"
              class="inline-flex items-center gap-1 text-[var(--accent-text)] hover:underline cursor-pointer shrink-0"
              @click="undoRemoveVarRow"
            >
              <Undo2 class="w-3 h-3" />撤销删除
            </button>
          </div>

          <!-- 新增自定义参数 -->
          <div
            v-if="varsCanEdit"
            class="rounded-xl border border-dashed border-[var(--border)] p-2.5 space-y-2"
          >
            <div class="text-[11px] font-medium text-[var(--ink-2)] flex items-center gap-1">
              <Plus class="w-3 h-3" />新增自定义参数
            </div>
            <div class="flex items-center gap-1.5">
              <input
                v-model="newVarKey"
                type="text"
                placeholder="变量名（如 CustomKey）"
                class="surface-control flex-1 min-w-0 rounded-lg px-2.5 py-1.5 text-xs font-mono text-[var(--ink)] placeholder-[var(--ink-3)] focus:outline-none"
                @keyup.enter="addCustomVar"
              />
              <input
                v-model="newVarValue"
                type="text"
                placeholder="参数值"
                class="surface-control flex-1 min-w-0 rounded-lg px-2.5 py-1.5 text-xs text-[var(--ink)] placeholder-[var(--ink-3)] focus:outline-none"
                @keyup.enter="addCustomVar"
              />
              <button
                type="button"
                class="btn-tactile inline-flex items-center gap-1 rounded-lg bg-[var(--accent-soft)] hover:bg-[var(--accent)] px-2.5 py-1.5 text-[11px] font-medium text-[var(--accent-text)] hover:text-white cursor-pointer shrink-0"
                @click="addCustomVar"
              >
                <Plus class="w-3 h-3" />添加
              </button>
            </div>
            <div v-if="newVarError" class="text-[11px] text-[var(--pact)]">{{ newVarError }}</div>
            <div class="text-[10px] text-[var(--ink-3)] leading-relaxed">
              键名规则：字母开头，仅字母/数字/下划线，最长 64 位；不限制白名单，未知键仅作温和提醒，保存前请确认拼写。
            </div>
          </div>

          <!-- 前端实时防呆提醒区 -->
          <div
            v-if="
              varsValidation.errors.length ||
              varsValidation.autoQuoteKeys.length ||
              varsValidation.unknownKeys.length ||
              varsValidation.missingMapForFixedRotation ||
              varsValidation.warnings.length
            "
            class="space-y-1.5"
          >
            <div
              v-if="varsValidation.errors.length"
              class="rounded-xl bg-[var(--pact-soft)] px-3 py-2 text-[11px] text-[var(--pact)] space-y-1"
            >
              <div class="font-medium flex items-center gap-1">
                <AlertTriangle class="w-3.5 h-3.5" />校验未通过（修复后才能保存）
              </div>
              <ul class="list-disc pl-4 space-y-0.5">
                <li v-for="(m, i) in varsValidation.errorMessages" :key="i">{{ m }}</li>
              </ul>
            </div>

            <div
              v-if="varsValidation.autoQuoteKeys.length"
              class="rounded-xl bg-[var(--warn-soft)] px-3 py-2 text-[11px] text-[var(--ink)] flex items-start gap-2"
            >
              <AlertTriangle class="w-3.5 h-3.5 text-[var(--warn)] shrink-0 mt-0.5" />
              <span>
                含 <code>=</code> / 首尾空格 / 双引号的值保存时会自动套用外层双引号：
                <code>{{ varsValidation.autoQuoteKeys.join(", ") }}</code>
              </span>
            </div>

            <div
              v-if="varsValidation.unknownKeys.length"
              class="rounded-xl bg-[var(--bg-subtle)] px-3 py-2 text-[11px] text-[var(--ink-2)] flex items-start gap-2"
            >
              <AlertTriangle class="w-3.5 h-3.5 shrink-0 mt-0.5" />
              <span>
                以下自定义参数不在内置已知列表，请确认拼写无误后保存：
                <code>{{ varsValidation.unknownKeys.join(", ") }}</code>
              </span>
            </div>

            <div
              v-if="varsValidation.missingMapForFixedRotation"
              class="rounded-xl bg-[var(--pact-soft)] px-3 py-2.5 text-[11px] text-[var(--pact)] space-y-1.5"
            >
              <div class="flex items-start gap-2">
                <AlertTriangle class="w-3.5 h-3.5 shrink-0 mt-0.5" />
                <span>
                  MapRotationType=0（关闭轮换）但未设置 Map，重启后房间初始地图可能为空。
                </span>
              </div>
              <button
                v-if="varsCanEdit"
                type="button"
                class="btn-tactile inline-flex items-center gap-1 rounded-lg bg-[var(--bg-surface)] px-2.5 py-1 text-[11px] font-medium text-[var(--ink)] cursor-pointer"
                @click="fillCurrentMap"
              >
                <MapIcon class="w-3 h-3" />一键填入当前图
              </button>
            </div>

            <div
              v-if="extraValidationWarnings.length"
              class="rounded-xl bg-[var(--warn-soft)] px-3 py-2 text-[11px] text-[var(--ink)] space-y-1"
            >
              <div class="font-medium flex items-center gap-1">
                <AlertTriangle class="w-3.5 h-3.5 text-[var(--warn)]" />提醒（不阻止保存）
              </div>
              <ul class="list-disc pl-4 space-y-0.5">
                <li v-for="(w, i) in extraValidationWarnings" :key="i">{{ w }}</li>
              </ul>
            </div>
          </div>

          <!-- 保存成功结果 -->
          <div
            v-if="varsResult"
            class="rounded-xl bg-[var(--ok-soft)] px-3 py-2.5 text-[11px] text-[var(--ink)] space-y-1"
          >
            <div class="font-medium text-[var(--ok)] flex items-center gap-1">
              <CheckCircle2 class="w-3.5 h-3.5" />保存成功（{{
                varsResult.appliedRcon ? "已尝试同步到当前局" : "下次重启房间生效"
              }}）
            </div>
            <div>
              备份文件：<span class="font-mono break-all">{{ varsResult.backup || "无" }}</span>
            </div>
            <div>
              自动加双引号的键：<code>{{
                varsResult.autoQuotedKeys.length ? varsResult.autoQuotedKeys.join(", ") : "无"
              }}</code>
            </div>
            <div>
              未知自定义键：<code>{{
                varsResult.unknownKeys.length ? varsResult.unknownKeys.join(", ") : "无"
              }}</code>
            </div>
            <div v-if="varsResult.appliedRcon">
              RCON 同步结果：
              <template v-if="varsResult.rconApplied.length">
                <span
                  v-for="item in varsResult.rconApplied"
                  :key="item.key"
                  :class="item.ok ? 'text-[var(--ok)]' : 'text-[var(--pact)]'"
                >
                  {{ item.key }}{{ item.ok ? " ✓" : " ✗" }}
                  <template v-if="!item.ok && item.reply">（{{ item.reply }}）</template>；
                </span>
              </template>
              <span v-else>无可同步项（无安全参数变化，或均为高危 / 未知键已跳过）</span>
            </div>
            <div v-else>未同步到当前局（下次重启生效）。</div>
            <div v-if="varsResult.warnings.length">
              服务端提醒：{{ varsResult.warnings.join("；") }}
            </div>
            <div v-if="varsResult.note">{{ varsResult.note }}</div>
            <div class="text-[var(--ink-2)]">
              修改前已自动留存快照，可在后台「配置快照」随时一键回滚。
            </div>
          </div>

          <!-- 保存按钮区 -->
          <div class="space-y-2 pt-2 border-t border-[var(--border)]">
            <template v-if="varsCanEdit">
              <button
                type="button"
                :disabled="!varsValidation.ok || !varsDirty || !!varsSaving"
                class="btn-tactile w-full inline-flex items-center justify-center gap-1.5 rounded-lg bg-[var(--cta-bg)] hover:bg-[var(--cta-hover)] px-3 py-2 text-xs font-semibold text-[var(--cta-fg)] cursor-pointer transition disabled:opacity-40 disabled:cursor-not-allowed"
                @click="saveVariables(false)"
              >
                <Save class="w-3.5 h-3.5" />
                {{ varsSaving === "save" ? "保存中..." : "仅保存永久配置（下次重启生效）" }}
              </button>
              <button
                type="button"
                :disabled="!varsValidation.ok || !varsDirty || !!varsSaving"
                class="btn-tactile w-full inline-flex items-center justify-center gap-1.5 rounded-lg bg-[var(--accent-soft)] hover:bg-[var(--accent)] px-3 py-2 text-xs font-semibold text-[var(--accent-text)] hover:text-white cursor-pointer transition disabled:opacity-40 disabled:cursor-not-allowed"
                @click="saveVariables(true)"
              >
                <Zap class="w-3.5 h-3.5" />
                {{ varsSaving === "save_rcon" ? "保存并同步中..." : "保存并同步到当前局 (RCON)" }}
              </button>
              <div class="text-[10px] text-[var(--ink-3)] leading-relaxed">
                同步说明：仅已知安全参数通过 RCON <code>setsvar</code> 下发；高危参数
                <code>MaxTeamSize</code> / <code>DeltaMaxTeamSize</code> 与未知自定义键不走 RCON，且绝不自动重启有人房间。
              </div>
              <div v-if="!varsDirty && varsValidation.ok" class="text-[10px] text-[var(--ink-3)]">
                当前没有未保存的改动。
              </div>
              <div v-if="!varsResp.writable" class="text-[10px] text-[var(--warn)]">
                当前文件不可写（只读/权限不足），保存可能失败，请检查服务器文件权限。
              </div>
            </template>
            <div
              v-else
              class="rounded-xl bg-[var(--bg-subtle)] px-3 py-2 text-[11px] text-[var(--ink-2)]"
            >
              只读视图：需要「永久配置 (variables.ini)」权限（<code>config_edit</code>）才能修改并保存。
            </div>
          </div>
        </template>
      </template>

      <!-- 3. 卡组保安 -->
      <template v-else-if="activeSubTab === 'guard'">
        <div class="flex items-center justify-between gap-2 pb-3 border-b border-[var(--border)]">
          <div>
            <div class="font-semibold text-[var(--ink)] flex items-center gap-1.5">
              <ShieldCheck class="w-4 h-4 text-[var(--ok)]" />自动合规卡组保安
            </div>
            <div class="text-[11px] text-[var(--ink-2)] mt-0.5">保存后全房复扫并自动回推</div>
          </div>
          <button
            v-if="can('guard', currentRoom.id)"
            type="button"
            role="switch"
            :aria-checked="guardEnabled"
            class="relative inline-flex h-6 w-11 shrink-0 cursor-pointer rounded-full border-2 border-transparent transition-colors"
            :class="guardEnabled ? 'bg-[var(--ok)]' : 'bg-[var(--border-strong)]'"
            @click="guardEnabled = !guardEnabled"
          >
            <span
              class="pointer-events-none inline-block h-5 w-5 transform rounded-full bg-white shadow transition"
              :class="guardEnabled ? 'translate-x-5' : 'translate-x-0'"
            />
          </button>
        </div>

        <div class="space-y-2">
          <div class="flex items-center justify-between">
            <span class="font-medium text-[var(--ink-2)]">黑名单（{{ guardBanned.length }}）</span>
            <span v-if="guardLoading" class="text-[var(--ink-3)]">加载中...</span>
          </div>
          <div v-if="guardBanned.length" class="flex flex-wrap gap-1.5 max-h-28 overflow-y-auto">
            <span
              v-for="b in guardBanned"
              :key="b.id"
              class="inline-flex items-center gap-1 rounded-lg bg-[var(--pact-soft)] px-2 py-1 text-[11px] text-[var(--pact)]"
            >
              <span>{{ b.name }}</span>
              <button
                v-if="can('guard', currentRoom.id)"
                type="button"
                class="cursor-pointer hover:opacity-70"
                @click="removeBanned(b.id)"
              >
                ×
              </button>
            </span>
          </div>
          <div v-else class="text-[11px] text-[var(--ink-3)]">暂无禁用单位</div>
        </div>

        <div class="space-y-2">
          <div class="segmented-track grid grid-cols-3 gap-0.5 text-[11px]">
            <button
              v-for="c in UNIT_CATS"
              :key="c.key"
              type="button"
              :title="`${c.label} (${c.en})`"
              class="segmented-item inline-flex items-center justify-center gap-1.5 py-1.5 px-1.5 cursor-pointer truncate"
              :class="unitCatFilter === c.key ? 'segmented-item-active' : ''"
              @click="unitCatFilter = c.key"
            >
              <span
                v-if="c.dot"
                class="w-1.5 h-1.5 rounded-full shrink-0"
                :style="{ backgroundColor: c.dot }"
              />
              <span class="truncate">{{ c.label }}</span>
            </button>
          </div>
          <div class="relative">
            <Search class="w-3.5 h-3.5 text-[var(--ink-3)] absolute left-3 top-1/2 -translate-y-1/2" />
            <input
              v-model="unitSearch"
              type="text"
              placeholder="搜单位名 / 兵种中英文 / ID..."
              class="surface-control w-full rounded-lg pl-9 pr-8 py-1.5 text-xs text-[var(--ink)] placeholder-[var(--ink-3)] focus:outline-none"
            />
            <button
              v-if="unitSearch"
              type="button"
              aria-label="清空单位搜索"
              class="absolute right-2.5 top-1/2 -translate-y-1/2 text-[var(--ink-3)] hover:text-[var(--ink)] cursor-pointer"
              @click="unitSearch = ''"
            >
              <X class="w-3.5 h-3.5" />
            </button>
          </div>
          <div class="text-[11px] text-[var(--ink-3)]">
            命中 {{ unitMatches.length }} 个单位<template v-if="unitMatches.length > UNIT_RESULT_LIMIT">（显示前 {{ UNIT_RESULT_LIMIT }}）</template>
          </div>
          <div class="max-h-68 overflow-y-auto divide-y divide-[var(--border)] rounded-xl bg-[var(--bg-subtle)]/40">
            <div
              v-for="u in unitResults"
              :key="u.id"
              class="px-3 py-2 flex items-center justify-between gap-2"
            >
              <div class="flex items-center gap-2 min-w-0">
                <UnitThumb
                  :uid="u.id"
                  :cat="u.cat"
                  :name="u.name"
                  :data-version="state.data_version"
                  :text-only="textOnly"
                  compact
                />
                <div class="min-w-0">
                  <div class="text-[var(--ink)] font-medium truncate">{{ u.name }}</div>
                  <div class="text-[10px] font-mono text-[var(--ink-3)]">{{ u.cat_label }} · {{ u.price ?? "-" }}分</div>
                </div>
              </div>
              <button
                v-if="can('guard', currentRoom.id)"
                type="button"
                :disabled="bannedIds.has(u.id)"
                class="btn-tactile rounded-md px-2 py-1 text-[11px] shrink-0 cursor-pointer disabled:opacity-40"
                :class="bannedIds.has(u.id) ? 'bg-[var(--bg-subtle)] text-[var(--ink-3)]' : 'bg-[var(--pact-soft)] text-[var(--pact)]'"
                @click="addBanned(u.id, u.name)"
              >
                {{ bannedIds.has(u.id) ? "已禁" : "+禁用" }}
              </button>
            </div>
          </div>
        </div>

        <button
          v-if="can('guard', currentRoom.id)"
          type="button"
          :disabled="guardSaving"
          class="w-full inline-flex items-center justify-center gap-1.5 rounded-lg bg-[var(--cta-bg)] hover:bg-[var(--cta-hover)] disabled:opacity-50 px-4 py-2 text-xs font-semibold text-[var(--cta-fg)] cursor-pointer transition"
          @click="saveGuard"
        >
          <Save class="w-3.5 h-3.5" />
          {{ guardSaving ? "复扫推送中..." : "保存并全房复扫推送" }}
        </button>

        <div v-if="lastRescan" class="rounded-xl bg-[var(--ok-soft)] p-3 text-[11px] text-[var(--ok)] space-y-1">
          <div class="font-semibold flex items-center gap-1">
            <CheckCircle2 class="w-3.5 h-3.5" />
            扫描 {{ lastRescan.scanned }} 人，回推 {{ lastRescan.pushed?.length || 0 }} 人
          </div>
        </div>
      </template>

      <!-- 4. RCON 控制台 -->
      <template v-else-if="activeSubTab === 'rcon'">
        <div class="space-y-1.5">
          <div class="text-[11px] font-medium text-[var(--ink-2)]">常用实测指令模板（点击填入）</div>
          <div class="grid grid-cols-1 gap-1 max-h-48 overflow-y-auto pr-0.5">
            <button
              v-for="tpl in TEMPLATES"
              :key="tpl.cmd"
              type="button"
              class="btn-tactile rounded-lg bg-[var(--bg-subtle)] hover:bg-[var(--bg-hover)] px-2.5 py-1.5 text-left flex items-center justify-between gap-2 cursor-pointer"
              @click="applyRconTemplate(tpl)"
            >
              <span class="font-mono text-[11px] text-[var(--ink)] truncate">{{ tpl.cmd }}</span>
              <span class="text-[10px] text-[var(--ink-3)] shrink-0">{{ tpl.note }}</span>
            </button>
          </div>
        </div>

        <div class="flex gap-1.5">
          <input
            ref="rconInputRef"
            v-model="command"
            type="text"
            placeholder="输入 WARNO RCON 指令（6 类白名单）..."
            class="surface-control flex-1 rounded-lg px-3 py-1.5 text-xs font-mono text-[var(--ink)] placeholder-[var(--ink-3)] focus:outline-none"
            @keyup.enter="sendCmd"
          />
          <button
            type="button"
            :disabled="rconBusy || !command.trim()"
            class="btn-tactile inline-flex items-center gap-1 rounded-lg bg-[var(--cta-bg)] text-[var(--cta-fg)] disabled:opacity-40 px-3 py-1.5 text-xs font-semibold cursor-pointer"
            @click="sendCmd"
          >
            <Send class="w-3 h-3" />执行
          </button>
        </div>

        <div class="flex items-center justify-between gap-2">
          <span class="font-semibold text-[var(--ink)] flex items-center gap-1.5">
            <Terminal class="w-3.5 h-3.5 text-[var(--ink-2)]" />原始指令流水（{{ currentRconLogs.length }}）
          </span>
          <button
            type="button"
            :disabled="rconLoading"
            class="text-[var(--ink-2)] hover:text-[var(--ink)] cursor-pointer"
            title="重新读取本房间 RCON 历史"
            @click="refreshRconHistory"
          >
            <RefreshCw class="w-3.5 h-3.5" :class="rconLoading ? 'animate-spin' : ''" />
          </button>
        </div>

        <div class="rounded-xl bg-[var(--bg-subtle)] p-3 font-mono text-[11px] min-h-[220px] max-h-[340px] overflow-y-auto space-y-2">
          <div v-for="(item, idx) in currentRconLogs" :key="item.id ?? idx" class="border-b border-[var(--border)] pb-2 last:border-0">
            <div class="flex flex-wrap items-center gap-1.5 text-[10px] text-[var(--ink-3)]">
              <span>{{ formatRconAt(item.at) }}</span>
              <span class="rounded bg-[var(--bg-surface)] px-1 py-0.5 text-[var(--ink-2)]">{{ sourceLabel(item.source) }}</span>
              <span v-if="item.username">· {{ item.username }}</span>
            </div>
            <div class="text-[var(--ink-2)] break-all mt-0.5">$ {{ item.command }}</div>
            <pre
              v-if="item.reply"
              class="mt-1 whitespace-pre-wrap break-words"
              :class="item.ok ? 'text-[var(--ok)]' : 'text-[var(--pact)]'"
            >{{ item.reply }}</pre>
          </div>
          <div v-if="!currentRconLogs.length" class="py-12 text-center text-[var(--ink-3)] flex flex-col items-center gap-1.5">
            <Terminal class="w-4 h-4" />
            <span>暂无 RCON 指令记录</span>
          </div>
        </div>
      </template>

      <!-- 5. 封禁名单 -->
      <template v-else>
        <div class="flex items-center justify-between gap-2">
          <span class="font-semibold text-[var(--pact)] flex items-center gap-1.5">
            <ShieldAlert class="w-4 h-4" />持久化封禁名单（{{ Object.keys(bansMap).length }}）
          </span>
          <div class="flex items-center gap-2">
            <button
              type="button"
              :disabled="banSyncBusy"
              class="rounded-lg bg-[var(--pact-soft)] hover:opacity-85 px-2.5 py-1 text-[11px] font-semibold text-[var(--pact)] cursor-pointer disabled:opacity-40"
              title="读取全部授权房间 banned_clients.ini，清理过期/注释/溢出并全量重写对齐"
              @click="doBanSyncAll"
            >
              {{ banSyncBusy ? "同步中..." : "全服合并重写" }}
            </button>
            <button type="button" class="text-[var(--ink-2)] hover:text-[var(--ink)] cursor-pointer" @click="loadBans">
              <RefreshCw class="w-3.5 h-3.5" :class="bansLoading ? 'animate-spin' : ''" />
            </button>
          </div>
        </div>

        <div class="relative">
          <Search class="w-3.5 h-3.5 text-[var(--ink-3)] absolute left-3 top-1/2 -translate-y-1/2" />
          <input
            v-model="banSearch"
            type="text"
            placeholder="搜原名 / 欧根ID / SteamID / 理由..."
            class="surface-control w-full rounded-lg pl-9 pr-8 py-1.5 text-xs text-[var(--ink)] placeholder-[var(--ink-3)] focus:outline-none"
          />
          <button
            v-if="banSearch"
            type="button"
            aria-label="清空封禁搜索"
            class="absolute right-2.5 top-1/2 -translate-y-1/2 text-[var(--ink-3)] hover:text-[var(--ink)] cursor-pointer"
            @click="banSearch = ''"
          >
            <X class="w-3.5 h-3.5" />
          </button>
        </div>

        <div v-if="!filteredBanEntries.length" class="py-10 text-center text-[var(--ink-3)]">
          {{ Object.keys(bansMap).length ? "没有匹配的封禁记录" : "当前封禁名单为空" }}
        </div>
        <div v-else class="space-y-2 max-h-[360px] overflow-y-auto">
          <div
            v-for="item in filteredBanEntries"
            :key="item.pid"
            class="rounded-xl bg-[var(--bg-subtle)] px-3 py-2.5 space-y-1"
          >
            <div class="flex items-center justify-between gap-2">
              <div class="min-w-0">
                <div class="flex items-center gap-1.5 flex-wrap">
                  <span v-if="item.detail?.original_name" class="font-semibold text-[var(--ink)] truncate max-w-[130px]">
                    {{ item.detail.original_name }}
                  </span>
                  <button
                    type="button"
                    class="font-mono text-[11px] text-[var(--ink-2)] hover:text-[var(--ink)] cursor-pointer"
                    title="点击复制欧根 ID"
                    @click="copyBanId(item.pid, '欧根 ID')"
                  >
                    #{{ item.pid }}
                  </button>
                </div>
                <div v-if="item.detail?.steam_id" class="font-mono text-[10px] text-[var(--ink-3)]">
                  <button
                    type="button"
                    class="hover:text-[var(--ink)] cursor-pointer"
                    title="点击复制 SteamID"
                    @click="copyBanId(item.detail.steam_id, 'SteamID')"
                  >
                    Steam: {{ item.detail.steam_id }}
                  </button>
                </div>
              </div>
              <div class="flex items-center gap-1 shrink-0">
                <button
                  type="button"
                  class="rounded-lg bg-[var(--ok-soft)] px-2 py-1 text-[11px] font-medium text-[var(--ok)] cursor-pointer"
                  @click="doUnban(item.pid, false)"
                >
                  解封
                </button>
                <button
                  v-if="rooms.filter((rm) => can('ban', rm.id)).length > 1"
                  type="button"
                  class="surface-control rounded-lg px-2 py-1 text-[11px] text-[var(--ink-2)] hover:text-[var(--ink)] cursor-pointer"
                  title="从所有授权房间同时解封"
                  @click="doUnban(item.pid, true)"
                >
                  全服
                </button>
              </div>
            </div>
            <div class="text-[11px] text-[var(--ink-3)] flex flex-wrap items-center gap-x-2">
              <span
                class="rounded px-1.5 py-0.5 font-semibold"
                :class="{
                  'bg-[var(--pact-soft)] text-[var(--pact)]': formatRemainingDays(item.endTs).tone === 'permanent',
                  'bg-[var(--bg-subtle)] text-[var(--ink-3)]': formatRemainingDays(item.endTs).tone === 'expired',
                  'bg-[var(--warn-soft)] text-[var(--warn)]': formatRemainingDays(item.endTs).tone === 'soon',
                  'bg-[var(--ok-soft)] text-[var(--ok)]': formatRemainingDays(item.endTs).tone === 'normal',
                }"
              >
                {{ formatRemainingDays(item.endTs).text }}
              </span>
              <span>到期：{{ formatEndTs(item.endTs) }}</span>
              <span v-if="item.detail?.reason" class="text-[var(--ink-2)]">· {{ item.detail.reason }}</span>
              <span v-if="item.detail?.banned_by">· 操作人：{{ item.detail.banned_by }}</span>
            </div>
          </div>
        </div>
      </template>
    </div>
  </aside>
</template>
