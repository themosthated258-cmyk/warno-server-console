<script setup lang="ts">
import { computed, onMounted, reactive, ref, watch } from "vue";
import {
  AlertTriangle,
  ArrowDown,
  ArrowUp,
  CheckCircle2,
  FileText,
  History,
  Lock,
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
  Unlock,
  X,
  Zap,
} from "lucide-vue-next";
import { ApiError, api } from "../api";
import { useAppState, type LobbySideTab } from "../composables/useAppState";
import { prefetchAvatars } from "../composables/useAvatars";
import { GAME_FIELDS, type GameFieldSpec } from "../gamefields";
import type {
  BanDetail,
  BanSyncPersist,
  BanSyncRoomPlan,
  BansDiffSummary,
  GuardConfig,
  GuardUnit,
  RoomVariablesResponse,
} from "../types";
import BackupManagerModal from "./BackupManagerModal.vue";
import SteamAvatar from "./SteamAvatar.vue";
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
  stripOuterQuotes,
  validateVariableEntriesDraft,
} from "../utils/variablesIni";
import { lookupRoomPassword, resolveRoomPasswordState } from "../utils/roomPassword";

const props = withDefaults(defineProps<{ hideTabs?: boolean }>(), { hideTabs: false });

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
    { key: "maps", label: "地图池", show: true },
    { key: "settings", label: "实时参数", show: true },
    { key: "variables", label: "永久配置", show: can("config_edit", c) || can("room_ops", c) },
    { key: "guard", label: "禁限", show: true },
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

// ---- 硬盘备份与回滚 ----
const backupModalOpen = ref(false);
const backupModalKind = ref<"bans" | "maps" | "variables" | "all">("bans");

function openBackupModal(kind: "bans" | "maps" | "variables" | "all") {
  backupModalKind.value = kind;
  backupModalOpen.value = true;
}

async function onBackupRestored() {
  const kind = backupModalKind.value;
  if (kind === "bans") {
    await loadBans();
  } else if (kind === "maps") {
    await refreshRotation(false);
  } else if (kind === "variables") {
    await loadRoomVariables({ silent: true });
  } else {
    await loadBans();
    await refreshRotation(false);
    await loadRoomVariables({ silent: true });
  }
}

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

function moveRotationItem(idx: number, delta: -1 | 1) {
  const next = idx + delta;
  if (idx < 0 || idx >= rotationPool.value.length || next < 0 || next >= rotationPool.value.length) return;
  const copy = rotationPool.value.slice();
  const [item] = copy.splice(idx, 1);
  copy.splice(next, 0, item);
  rotationPool.value = copy;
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

// ---- 卡组禁限 ----
const guardLoading = ref(false);
const guardSaving = ref(false);
const pinRemovingKey = ref("");
const activeRoomPins = computed(() => currentRoom.value?.deck_pins || []);

function pinRemoveKey(playerId: string, divisionId?: number, mode?: string) {
  return `${playerId}:${mode ?? "*"}:${divisionId ?? "*"}`;
}

function pinModeText(pin: { mode: string }): string {
  if (pin.mode === "any_division") return "全锁定";
  if (pin.mode === "by_division") return "按师锁定";
  if (pin.mode === "alliance_only") return "阵营锁定";
  return pin.mode;
}

function pinTargetText(pin: { mode: string; division_name?: string; target_coalition?: number | null }): string {
  if (pin.mode === "alliance_only") {
    return pin.target_coalition === 0
      ? "仅锁北约"
      : pin.target_coalition === 1
        ? "仅锁华约"
        : "仅锁阵营";
  }
  return pin.division_name || "—";
}

async function removeRoomPin(playerId: string, divisionId?: number, mode?: string) {
  if (!currentRoom.value) return;
  const key = pinRemoveKey(playerId, divisionId, mode);
  pinRemovingKey.value = key;
  try {
    await api.removeDeckPin(currentRoom.value.id, playerId, divisionId, mode as any);
    toast(playerId === "*" ? "已清空本房全部强制卡组锁" : "已解除该玩家的强制卡组锁", "success");
  } catch (e: any) {
    toast(e?.message || "解除锁失败", "error");
  } finally {
    pinRemovingKey.value = "";
  }
}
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
const guardLoadError = ref(false);

async function loadGuard() {
  const r = currentRoom.value;
  if (!r) return;
  const targetRoom = r.id;
  const seq = ++guardReqSeq;
  guardLoading.value = true;
  guardLoadError.value = false;
  lastRescan.value = null;
  try {
    const res = await api.getGuard(targetRoom);
    if (seq !== guardReqSeq || currentRoom.value?.id !== targetRoom) return;
    guardEnabled.value = Boolean(res.enabled);
    guardBanned.value = Array.isArray(res.banned) ? [...res.banned] : [];
    guardLoadError.value = false;
  } catch {
    if (seq === guardReqSeq && currentRoom.value?.id === targetRoom) {
      // 失败时绝不清空已有禁限配置，锁定保存防止误把线上黑名单清空
      guardLoadError.value = true;
      toast("拉取卡组禁限配置失败，已锁定保存以防误清，请点重试", "error");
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
      res.enabled ? `已保存并回推 ${pushedCount} 名玩家卡组` : "禁限配置已保存（当前已关闭）",
      "success"
    );
  } catch (e: any) {
    toast(e?.message || "保存禁限配置失败", "error");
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
  { cmd: "display_all_clients", note: "查看当前在线玩家" },
  { cmd: "setsvar ServerName ", note: "临时修改本局房间名" },
  { cmd: "setsvar InitMoney 1500", note: "临时调整初始资金" },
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
  guard: "禁限回推",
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
const bansDiff = ref<BansDiffSummary | null>(null);

// ---- 本页直接添加封禁 ----
const addBanOpen = ref(false);
const addBanIdsText = ref("");
const addBanScope = ref<"room" | "global">("room");
const addBanHours = ref<number>(24);
const addBanReason = ref("");
const addBanBusy = ref(false);
const ADD_BAN_QUICK_HOURS: Array<{ h: number; label: string }> = [
  { h: 1, label: "1时" },
  { h: 24, label: "1天" },
  { h: 168, label: "7天" },
  { h: 720, label: "30天" },
  { h: 876000, label: "永久" },
];

// ---- 全服封禁合并重写预演 & 结果弹窗 ----
const banPlanOpen = ref(false);
const banPlanLoading = ref(false);
const banPlanExecuting = ref(false);
const banPlanExecuted = ref(false);
const banPlanError = ref("");
const banPlanRooms = ref<string[]>([]);
const banPlanPersist = ref<BanSyncPersist | null>(null);
type PartialBanAction = "fill" | "unban" | "skip";
const partialDecisions = ref<Record<string, PartialBanAction>>({});

function resetAddBanForm() {
  addBanIdsText.value = "";
  addBanScope.value = "room";
  addBanHours.value = 24;
  addBanReason.value = "";
}

function parseBanIdList(raw: string): string[] {
  const parts = raw
    .split(/[\s,;，；]+/)
    .map((s) => s.trim())
    .filter(Boolean);
  if (!parts.length) return [];
  const bad = parts.find((s) => !/^\d{1,20}$/.test(s));
  if (bad) {
    toast(`存在非法欧根 ID：${bad}（必须是纯数字）`, "error");
    return [];
  }
  return Array.from(new Set(parts));
}

async function submitAddBan() {
  const r = currentRoom.value;
  if (!r || addBanBusy.value) return;
  const ids = parseBanIdList(addBanIdsText.value);
  if (!ids.length) {
    toast("请输入至少一个合法的欧根 ID", "error");
    return;
  }
  const targetRooms =
    addBanScope.value === "global"
      ? rooms.value.filter((rm) => can("ban", rm.id)).map((rm) => rm.id)
      : [r.id];
  if (!targetRooms.length) {
    toast("没有可写入的授权房间", "error");
    return;
  }
  addBanBusy.value = true;
  try {
    const res = await api.ban(
      r.id,
      ids.length === 1 ? ids[0] : ids,
      Number(addBanHours.value) || 24,
      targetRooms,
      {
        reason: addBanReason.value.trim(),
        merge_all: false,
        scope: addBanScope.value,
      }
    );
    const fallback =
      addBanScope.value === "global"
        ? `已封禁 ${ids.length} 个目标（覆盖 ${targetRooms.length} 个房间）`
        : `已在 ${roomDisplayName(r.id)} 封禁 ${ids.length} 个目标`;
    toast(res.summary || fallback, "success");
    resetAddBanForm();
    addBanOpen.value = false;
    await loadBans();
  } catch (e: any) {
    toast(e?.message || "添加封禁失败", "error");
  } finally {
    addBanBusy.value = false;
  }
}

function formatDiffIdPreview(ids?: string[]): string {
  if (!ids || !ids.length) return "";
  if (ids.length <= 3) return `（${ids.map((id) => `#${id}`).join("、")}）`;
  return `（${ids.slice(0, 3).map((id) => `#${id}`).join("、")} 等）`;
}

function formatRoomListFull(roomIds?: string[]): string {
  const ids = roomIds || [];
  if (!ids.length) return "无";
  return ids.map((id) => roomDisplayName(id)).join("、");
}

function formatRoomList(roomIds?: string[], max = 4): string {
  const ids = roomIds || [];
  if (!ids.length) return "无";
  const names = ids.map((id) => roomDisplayName(id));
  if (names.length <= max) return names.join("、");
  return `${names.slice(0, max).join("、")} 等 ${names.length} 房`;
}

function partialActionOf(id: string): PartialBanAction {
  return partialDecisions.value[id] || "fill";
}

function setPartialDecision(id: string, action: PartialBanAction) {
  if (banPlanExecuting.value) return;
  partialDecisions.value = { ...partialDecisions.value, [id]: action };
  void recalcBanPlan();
}

function partialDecisionIds(action: PartialBanAction): string[] {
  return Object.entries(partialDecisions.value)
    .filter(([, a]) => a === action)
    .map(([id]) => id);
}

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
    prefetchAvatars(Object.values(banDetails.value).map((d) => d.steam_id));
  } catch (e: any) {
    if (seq === bansReqSeq && currentRoom.value?.id === targetRoom) {
      bansMap.value = {};
      banDetails.value = {};
      toast(e?.message || "读取封禁名单失败", "error");
    }
  } finally {
    if (seq === bansReqSeq) bansLoading.value = false;
  }
  // 顺带静默拉取全服差异徽标，失败不打扰用户
  if (seq === bansReqSeq && currentRoom.value?.id === targetRoom) {
    try {
      const diff = await api.getBansDiff(targetRoom);
      if (seq === bansReqSeq && currentRoom.value?.id === targetRoom) {
        bansDiff.value = diff;
      }
    } catch {
      if (seq === bansReqSeq && currentRoom.value?.id === targetRoom) {
        bansDiff.value = null;
      }
    }
  }
}

async function doUnban(pid: string, globalAll = false) {
  const r = currentRoom.value;
  if (!r) return;
  const targetRooms = globalAll
    ? rooms.value.filter((rm) => can("ban", rm.id)).map((rm) => rm.id)
    : [r.id];
  try {
    const res = await api.unban(r.id, pid, targetRooms, { merge_all: globalAll });
    toast(
      res.summary ||
        (globalAll
          ? `已全服解封 #${pid}（${targetRooms.length} 房）`
          : `已从 ${roomDisplayName(r.id)} 解封 #${pid}`),
      "success"
    );
    await loadBans();
  } catch (e: any) {
    toast(e?.message || "解封失败", "error");
  }
}

function banPlanStatusText(plan: BanSyncRoomPlan) {
  const raw = (plan.status || "").trim();
  if (banPlanExecuted.value) {
    if (raw) return raw;
    return plan.updated ? "已写入" : "无变化跳过";
  }
  if (raw) return raw;
  return plan.changed ? "待写入（预览）" : "无变化跳过";
}

function banPlanStatusClass(plan: BanSyncRoomPlan) {
  const txt = banPlanStatusText(plan);
  if (/失败|错误|异常|error/i.test(txt)) return "is-pact";
  if (banPlanExecuted.value) {
    return plan.updated ? "is-ok" : "is-neutral";
  }
  return plan.changed ? "is-warn" : "is-neutral";
}

async function openBanSyncPreview() {
  const r = currentRoom.value;
  if (!r) return;
  const targetRooms = rooms.value.filter((rm) => can("ban", rm.id)).map((rm) => rm.id);
  if (!targetRooms.length) return;
  banPlanRooms.value = targetRooms;
  banPlanOpen.value = true;
  banPlanExecuted.value = false;
  banPlanError.value = "";
  banPlanPersist.value = null;
  partialDecisions.value = {};
  await recalcBanPlan();
}

let banPlanReqSeq = 0;

async function recalcBanPlan() {
  const r = currentRoom.value;
  if (!r || !banPlanRooms.value.length) return;
  const seq = ++banPlanReqSeq;
  const targetRoomId = r.id;
  banPlanLoading.value = true;
  banPlanError.value = "";
  try {
    const excludeIds = partialDecisionIds("skip");
    const removeIds = partialDecisionIds("unban");
    const res = await api.banSync(targetRoomId, {
      rooms: banPlanRooms.value,
      merge_all: true,
      dry_run: true,
      exclude_ids: excludeIds.length ? excludeIds : undefined,
      remove_ids: removeIds.length ? removeIds : undefined,
    });
    if (seq !== banPlanReqSeq || currentRoom.value?.id !== targetRoomId) return;
    banPlanPersist.value = res.persist;
    banPlanExecuted.value = false;
  } catch (e: any) {
    if (seq === banPlanReqSeq && currentRoom.value?.id === targetRoomId) {
      banPlanError.value = e?.message || "预览计算失败";
    }
  } finally {
    if (seq === banPlanReqSeq) {
      banPlanLoading.value = false;
    }
  }
}

async function executeBanSync() {
  const r = currentRoom.value;
  if (!r || !banPlanRooms.value.length || banPlanExecuting.value) return;
  banPlanExecuting.value = true;
  banPlanError.value = "";
  try {
    const excludeIds = partialDecisionIds("skip");
    const removeIds = partialDecisionIds("unban");
    const res = await api.banSync(r.id, {
      rooms: banPlanRooms.value,
      merge_all: true,
      exclude_ids: excludeIds.length ? excludeIds : undefined,
      remove_ids: removeIds.length ? removeIds : undefined,
    });
    const p = res.persist;
    banPlanPersist.value = p;
    banPlanExecuted.value = true;
    const updated = p.updated_rooms ?? (p.per_room || []).filter((x) => x.updated).length;
    const skipped = p.skipped_rooms ?? (p.per_room || []).filter((x) => !x.updated).length;
    const rconPart = p.rcon_ok_rooms != null ? `，RCON 生效 ${p.rcon_ok_rooms} 房` : "";
    const allOk = p.ok !== false;
    if (!allOk) {
      banPlanError.value = "部分房间写盘或同步失败，请检查下方逐房明细";
    }
    toast(
      `${allOk ? "全服合并重写完成" : "全服合并重写部分失败"}：共 ${p.total_bans} 条，写入 ${updated} 房，跳过 ${skipped} 房，清理过期 ${p.expired_pruned} 条，修正溢出 ${p.clamped_overflow} 条${rconPart}`,
      allOk ? "success" : "error"
    );
    await loadBans();
  } catch (e: any) {
    banPlanError.value = e?.message || "全服合并重写失败";
    toast(banPlanError.value, "error");
  } finally {
    banPlanExecuting.value = false;
  }
}

function closeBanPlan() {
  if (banPlanExecuting.value) return;
  banPlanOpen.value = false;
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
  guardLoadError.value = false;
  lastRescan.value = null;
  bansMap.value = {};
  banDetails.value = {};
  bansDiff.value = null;
  addBanOpen.value = false;
  addBanScope.value = "room";
  addBanIdsText.value = "";
  banPlanReqSeq += 1;
  banPlanOpen.value = false;
  banPlanRooms.value = [];
  banPlanLoading.value = false;
  banPlanPersist.value = null;
  banPlanExecuted.value = false;
  banPlanError.value = "";
  partialDecisions.value = {};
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

// BUG-037 & 多管理员 RCON 临时参数跨浏览器实时同步：
// 1. 其他管理员改完 setsvar 后，SSE 推送回新值，未处于编辑态的字段自动静默刷新；
// 2. 若本浏览器刚好正在编辑该字段，不覆盖正在打的字，改为温和提示“其他管理员刚更新了参数”。
const editingVar = ref("");
const remoteSyncNotice = ref("");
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

function onFieldFocus(varName: string) {
  editingVar.value = varName;
}

function onFieldBlur(varName: string) {
  if (editingVar.value === varName && busyVar.value !== varName) {
    editingVar.value = "";
  }
}

function syncLatestLiveSettings() {
  remoteSyncNotice.value = "";
  editingVar.value = "";
  backfillFromRoomSettings(true);
}

function backfillFromRoomSettings(force = false) {
  const s = liveSettings.value as Record<string, unknown>;
  if (!s) return;
  for (const f of GAME_FIELDS) {
    if (f.var === "Password") continue;
    const raw = s[f.var];
    if (raw === undefined || raw === null || raw === "") continue;
    const nextVal = f.kind === "int" || f.kind === "enum" ? Number(raw) : String(raw);
    if ((f.kind === "int" || f.kind === "enum") && !Number.isFinite(nextVal as number)) continue;
    if (!force && editingVar.value === f.var) {
      if (String(values[f.var]) !== String(nextVal)) {
        remoteSyncNotice.value = `其他管理员刚实时更新了「${f.label}」(${f.var} = ${nextVal})`;
      }
      continue;
    }
    values[f.var] = nextVal;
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
  await loadRoomVariables();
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
  <section v-if="currentRoom" class="surface-card rounded-2xl overflow-hidden">
    <!-- 顶部紧凑分段条 -->
    <div v-if="!props.hideTabs" class="p-2 border-b border-[var(--border)]">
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

    <div class="p-5 sm:p-6 space-y-5 text-xs">
      <!-- 1. 地图与轮换 -->
      <template v-if="activeSubTab === 'maps'">
        <div class="grid grid-cols-1 lg:grid-cols-[1fr_380px] gap-6">
        <div class="space-y-2.5 min-w-0">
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
              class="field-input w-full pl-9 pr-11 text-xs"
            />
            <button
              v-if="mapSearch"
              type="button"
              aria-label="清空地图搜索"
              class="btn btn-sm btn-subtle btn-icon absolute right-1 top-1/2 -translate-y-1/2"
              @click="mapSearch = ''"
            >
              <X class="w-3.5 h-3.5" />
            </button>
          </div>

          <div class="max-h-[420px] overflow-y-auto grid grid-cols-1 sm:grid-cols-2 gap-2 pr-0.5">
            <div
              v-for="m in filteredMaps"
              :key="m.code"
              class="map-card"
              :class="activeMapCode === m.code ? 'is-current' : ''"
            >
              <div class="min-w-0">
                <div class="flex items-center gap-1.5 min-w-0">
                  <span class="font-medium text-[var(--ink)] truncate">{{ m.zh }}</span>
                  <span
                    v-if="parseMapMeta(m.code, m.mode).badgeText"
                    class="status-tag is-neutral shrink-0 font-mono"
                  >
                    {{ parseMapMeta(m.code, m.mode).badgeText }}
                  </span>
                </div>
                <div class="text-[11px] font-mono text-[var(--ink-3)] truncate mt-0.5">{{ m.code }}</div>
              </div>
              <div v-if="can('room_ops', currentRoom.id)" class="flex items-center gap-1.5">
                <button
                  type="button"
                  class="btn btn-sm btn-subtle"
                  @click="addToRotation(m.code)"
                >
                  +轮换
                </button>
                <button
                  type="button"
                  :disabled="mapBusy === m.code"
                  class="btn btn-sm btn-primary"
                  @click="switchNow(m.code)"
                >
                  <Zap class="w-3 h-3" />切图
                </button>
              </div>
            </div>
            <div v-if="!filteredMaps.length" class="p-6 text-center text-[var(--ink-3)] col-span-full">无匹配地图</div>
          </div>
        </div>

        <div class="space-y-2 min-w-0">
          <div class="flex items-center justify-between gap-2">
            <span class="font-semibold text-[var(--ink)] flex items-center gap-1.5">
              地图池（{{ rotationPool.length }}）
              <span
                v-if="rotationDirty"
                class="rounded px-1 py-0.5 text-[10px] font-normal bg-[var(--warn-soft)] text-[var(--warn)]"
                title="草稿尚未写入服务器"
              >未保存</span>
            </span>
            <div class="flex items-center gap-1">
              <button
                type="button"
                class="btn btn-sm btn-subtle"
                title="查看地图池硬盘备份并一键回滚"
                @click="openBackupModal('maps')"
              >
                <History class="w-3 h-3" />备份与回滚
              </button>
              <button
                type="button"
                :disabled="mapBusy === 'rot-refresh'"
                class="btn btn-sm btn-subtle"
                :title="`重新读取服务器真实 ${rotationFileName}`"
                @click="refreshRotation(true)"
              >
                <RefreshCw class="w-3 h-3" :class="mapBusy === 'rot-refresh' ? 'animate-spin' : ''" />读取同步
              </button>
              <button
                v-if="can('room_ops', currentRoom.id) && rotationPool.length"
                type="button"
                :disabled="mapBusy === 'save-rot' || !rotationCanSave"
                class="btn btn-sm btn-primary"
                @click="saveRotation"
              >
                <Save class="w-3 h-3" />{{ rotationMissingFile ? '创建并保存' : '保存修改' }}
              </button>
            </div>
          </div>
          <div class="text-[10px] leading-snug text-[var(--ink-3)]">
            <template v-if="isFileRotationSource(rotationSource) && effectiveMapsIniOk !== false">已同步服务器真实 {{ rotationFileName }}</template>
            <template v-else-if="rotationSource === 'demo'">演示模式地图池（内存模拟，不写盘）</template>
            <template v-else-if="rotationMissingFile">服务器尚未创建 {{ rotationFileName }}，编辑后点击保存将自动创建</template>
            <template v-else>当前为旧采集器按日志推导的列表，升级采集器后读取真实 maps.txt</template>
            <span v-if="effectiveMapsIniOk === false && effectiveMapsIniError && !rotationMissingFile">
              （{{ effectiveMapsIniError }}）
            </span>
          </div>
          <div
            v-if="rotationStale"
            class="alert-banner is-warn"
          >
            <span>
              服务器上的地图池已被其他人修改，请先
              <button type="button" class="btn btn-sm btn-subtle" @click="refreshRotation(true)">读取同步</button>
              再编辑，否则保存会被拒绝。
            </span>
          </div>
          <div v-if="rotationPool.length" class="rotation-list max-h-[360px] overflow-y-auto">
            <div
              v-for="(code, idx) in rotationPool"
              :key="code"
              class="rotation-item"
            >
              <span class="truncate">{{ idx + 1 }}. {{ formatMapTitle(maps[code] || code, code) }}</span>
              <div v-if="can('room_ops', currentRoom.id)" class="flex items-center gap-1 shrink-0">
                <button
                  type="button"
                  :disabled="idx === 0"
                  class="btn btn-sm btn-subtle btn-icon"
                  title="上移"
                  @click="moveRotationItem(idx, -1)"
                >
                  <ArrowUp class="w-3 h-3" />
                </button>
                <button
                  type="button"
                  :disabled="idx === rotationPool.length - 1"
                  class="btn btn-sm btn-subtle btn-icon"
                  title="下移"
                  @click="moveRotationItem(idx, 1)"
                >
                  <ArrowDown class="w-3 h-3" />
                </button>
                <button
                  type="button"
                  class="btn btn-sm btn-danger btn-icon"
                  title="移出地图池"
                  @click="removeFromRotation(code)"
                >
                  <Trash2 class="w-3.5 h-3.5" />
                </button>
              </div>
            </div>
          </div>
          <div v-else class="text-[11px] text-[var(--ink-3)]">点击上方「+轮换」加入地图池</div>
        </div>
        </div>
      </template>

      <!-- 2. 游戏参数（RCON setsvar） -->
      <template v-else-if="activeSubTab === 'settings'">
        <div class="alert-banner is-warn">
          <AlertTriangle class="w-3.5 h-3.5 shrink-0" />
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
              class="field-input w-full pl-9 pr-11 text-xs"
            />
            <button
              v-if="fieldSearch"
              type="button"
              aria-label="清空参数搜索"
              class="btn btn-sm btn-subtle btn-icon absolute right-1 top-1/2 -translate-y-1/2"
              @click="fieldSearch = ''"
            >
              <X class="w-3.5 h-3.5" />
            </button>
          </div>
          <button
            v-if="can('room_ops', currentRoom.id)"
            type="button"
            :disabled="restarting"
            class="btn btn-danger shrink-0"
            @click="doRestart"
          >
            <RotateCcw class="w-3.5 h-3.5" :class="restarting ? 'animate-spin' : ''" />重启
          </button>
        </div>

        <div
          v-if="remoteSyncNotice"
          class="alert-banner is-info"
        >
          <span>{{ remoteSyncNotice }}</span>
          <button
            type="button"
            class="btn btn-sm btn-subtle shrink-0"
            @click="syncLatestLiveSettings"
          >
            同步最新值
          </button>
        </div>

        <div class="max-h-[640px] overflow-y-auto grid grid-cols-1 md:grid-cols-2 xl:grid-cols-3 gap-3.5 pr-0.5">
          <div
            v-for="f in filteredFields"
            :key="f.var"
            class="field-group rounded-xl p-3"
            :class="f.risky ? 'bg-[var(--pact-soft)]' : 'bg-[var(--bg-subtle)]/70'"
          >
            <div class="field-label">
              <span class="flex items-center gap-1.5">
                <Sliders class="w-3 h-3 text-[var(--ink-2)]" />{{ f.label }}
              </span>
              <span class="flex items-center gap-1.5 min-w-0">
                <span
                  v-if="differsFromPermanent(f.var)"
                  class="status-tag is-warn shrink-0"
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
                class="field-select flex-1 min-w-0 text-xs"
                @focus="onFieldFocus(f.var)"
                @blur="onFieldBlur(f.var)"
              >
                <option v-for="[ov, ol] in f.options" :key="ov" :value="ov">{{ ol }}</option>
              </select>
              <input
                v-else-if="f.kind === 'int'"
                v-model.number="values[f.var]"
                type="number"
                :min="f.lo"
                :max="f.hi"
                class="field-input flex-1 min-w-0 text-xs font-mono"
                @focus="onFieldFocus(f.var)"
                @blur="onFieldBlur(f.var)"
              />
              <input
                v-else
                v-model="values[f.var]"
                type="text"
                :placeholder="f.var === 'Password' ? '明文输入房密，留空清除' : '输入文本'"
                class="field-input flex-1 min-w-0 text-xs"
                :class="f.var === 'Password' ? 'font-mono' : ''"
                @focus="onFieldFocus(f.var)"
                @blur="onFieldBlur(f.var)"
              />
              <button
                v-if="can('room_ops', currentRoom.id)"
                type="button"
                :disabled="busyVar === f.var"
                class="btn btn-sm btn-primary shrink-0"
                @click="applyField(f)"
              >
                应用
              </button>
            </div>
            <div v-if="f.hint && f.var !== 'Password'" class="field-hint">
              {{ f.hint }}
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
                    class="btn btn-sm btn-subtle"
                    @click="copyCurrentPw(roomPasswordState.plainText)"
                  >
                    复制
                  </button>
                  <button
                    v-if="roomPasswordState.canClear"
                    type="button"
                    class="btn btn-sm btn-danger"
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
                  class="btn btn-sm btn-danger shrink-0"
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
        <div class="alert-banner is-info">
          <FileText class="w-3.5 h-3.5 shrink-0" />
          <span>
            独立于「实时参数」的永久配置：直接读写服务器真实 <code>variables.ini</code>。
            保存后默认<strong>下次重启房间生效</strong>，与 RCON 实时参数彻底分开，避免误触写盘。
          </span>
        </div>

        <div
          v-if="!canEditConfig"
          class="alert-banner is-warn"
        >
          <AlertTriangle class="w-3.5 h-3.5 shrink-0" />
          <span>
            只读视图：当前账号缺少「永久配置 (variables.ini)」权限（<code>config_edit</code>），无法修改或保存；密码等敏感字段已脱敏。
          </span>
        </div>

        <!-- 文件信息 -->
        <div class="surface-subtle p-3 space-y-1.5">
          <div class="flex items-center justify-between gap-2">
            <span class="font-medium text-[var(--ink)] flex items-center gap-1.5">
              <FileText class="w-3 h-3" />variables.ini 文件信息
            </span>
            <div class="flex items-center gap-1.5">
              <button
                type="button"
                class="btn btn-sm btn-subtle"
                title="查看永久配置硬盘备份并一键回滚"
                @click="openBackupModal('variables')"
              >
                <History class="w-3 h-3" />备份与回滚
              </button>
              <button
                type="button"
                :disabled="varsLoading"
                class="btn btn-sm btn-subtle"
                @click="refreshVariables"
              >
                <RefreshCw class="w-3 h-3" :class="varsLoading ? 'animate-spin' : ''" />刷新
              </button>
            </div>
          </div>
          <div class="font-mono text-[10px] text-[var(--ink-2)] break-all" :title="varsResp?.path || ''">
            {{ varsResp?.path || (varsLoading ? "正在读取..." : "（未加载）") }}
          </div>
          <div class="flex flex-wrap items-center gap-1.5 text-[10px]">
            <span
              v-if="varsResp"
              class="status-tag"
              :class="
                varsResp.writable
                  ? 'is-ok'
                  : 'is-warn'
              "
            >
              {{ varsResp.writable ? "可写" : "不可写 / 只读" }}
            </span>
            <span
              v-if="varsResp"
              class="status-tag is-neutral font-mono"
              :title="varsSha"
            >
              sha256: {{ varsSha ? varsSha.slice(0, 8) : "-" }}
            </span>
            <span
              v-if="varsResp && varsResp.exists === false"
              class="status-tag is-warn"
            >
              文件不存在（保存后新建）
            </span>
            <span
              v-if="varsDirty"
              class="status-tag is-warn"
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
          class="alert-banner is-danger flex-col items-start gap-2"
        >
          <div class="flex items-start gap-2">
            <AlertTriangle class="w-3.5 h-3.5 shrink-0" />
            <span>读取失败：{{ varsError }}</span>
          </div>
          <button
            type="button"
            class="btn btn-sm btn-subtle"
            @click="loadRoomVariables()"
          >
            重试读取
          </button>
        </div>

        <template v-else-if="varsResp">
          <!-- 409 冲突 -->
          <div
            v-if="varsConflict"
            class="alert-banner is-danger flex-col items-start gap-2"
          >
            <div class="flex items-start gap-2">
              <AlertTriangle class="w-3.5 h-3.5 shrink-0" />
              <span>
                保存冲突：{{ varsConflictMessage || "variables.ini 已被其他操作修改" }}（sha256
                不匹配，本次未写盘）。请先重新加载最新配置，再决定是否重新修改。
              </span>
            </div>
            <button
              type="button"
              :disabled="varsLoading"
              class="btn btn-sm btn-subtle"
              @click="loadRoomVariables()"
            >
              <RefreshCw class="w-3 h-3" :class="varsLoading ? 'animate-spin' : ''" />重新加载最新配置
            </button>
          </div>

          <div
            v-if="varsError && varsResp"
            class="alert-banner is-danger"
          >
            <AlertTriangle class="w-3.5 h-3.5 shrink-0" />
            <span>操作失败：{{ varsError }}</span>
          </div>

          <div
            v-if="varsResp.warnings && varsResp.warnings.length"
            class="alert-banner is-warn flex-col items-start gap-1.5"
          >
            <div class="font-medium">服务端校验提醒</div>
            <ul class="list-disc pl-4 space-y-0.5">
              <li v-for="(w, i) in varsResp.warnings" :key="i">{{ w }}</li>
            </ul>
          </div>

          <!-- 按具体参数名逐行编辑 variables.ini（已移除通用 10v10 一键预设，防止误覆盖） -->

          <!-- 有序键值对表格 -->
          <div class="rounded-xl border border-[var(--border)] overflow-hidden">
            <div class="max-h-[560px] overflow-y-auto grid grid-cols-1 md:grid-cols-2 xl:grid-cols-3 gap-3 p-3">
              <div
                v-for="(r, idx) in varsRows"
                :key="r.uid"
                class="field-group rounded-xl p-3 border border-[var(--border)]/60"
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
                    <div class="field-label flex-wrap justify-start">
                      <span class="font-medium text-[var(--ink)]">
                        {{ varMeta(r.key)?.label || r.key }}
                      </span>
                      <span class="font-mono text-[10px] text-[var(--ink-3)]">{{ r.key }}</span>
                      <span
                        v-if="varMeta(r.key)?.risky"
                        class="status-tag is-pact"
                      >
                        高危
                      </span>
                      <span
                        v-if="!varMeta(r.key)"
                        class="status-tag is-warn"
                      >
                        自定义键
                      </span>
                      <span
                        v-if="varsValidation.autoQuoteKeys.includes(r.key)"
                        class="status-tag is-warn"
                      >
                        将自动加双引号
                      </span>
                    </div>
                    <div
                      v-if="varMeta(r.key)?.hint"
                      class="field-hint mt-1"
                    >
                      {{ varMeta(r.key)?.hint }}
                    </div>
                  </div>
                  <button
                    v-if="varsCanEdit"
                    type="button"
                    class="btn btn-sm btn-danger btn-icon shrink-0"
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
                  class="field-input w-full text-xs disabled:opacity-60"
                  :class="r.key === 'Password' ? 'font-mono' : ''"
                />
              </div>
              <div
                v-if="!varsRows.length"
                class="p-4 text-center text-[11px] text-[var(--ink-3)] col-span-full"
              >
                当前没有任何参数条目，请通过下方「新增自定义参数」添加，或使用上方快捷预设。
              </div>
            </div>
          </div>

          <div
            v-if="varsDeleted.length"
            class="surface-subtle flex items-center justify-between gap-2 px-2.5 py-2 text-[11px]"
          >
            <span class="text-[var(--ink-2)] truncate">
              已删除 {{ varsDeleted.length }} 项（最近：{{ varsDeleted[varsDeleted.length - 1].row.key }}）
            </span>
            <button
              type="button"
              class="btn btn-sm btn-subtle shrink-0"
              @click="undoRemoveVarRow"
            >
              <Undo2 class="w-3 h-3" />撤销删除
            </button>
          </div>

          <!-- 新增自定义参数 -->
          <div
            v-if="varsCanEdit"
            class="field-group rounded-xl border border-dashed border-[var(--border)] p-3"
          >
            <div class="field-label justify-start gap-1">
              <Plus class="w-3 h-3" />新增自定义参数
            </div>
            <div class="flex items-center gap-1.5">
              <input
                v-model="newVarKey"
                type="text"
                placeholder="变量名（如 CustomKey）"
                class="field-input flex-1 min-w-0 text-xs font-mono"
                @keyup.enter="addCustomVar"
              />
              <input
                v-model="newVarValue"
                type="text"
                placeholder="参数值"
                class="field-input flex-1 min-w-0 text-xs"
                @keyup.enter="addCustomVar"
              />
              <button
                type="button"
                class="btn btn-sm btn-primary shrink-0"
                @click="addCustomVar"
              >
                <Plus class="w-3 h-3" />添加
              </button>
            </div>
            <div v-if="newVarError" class="field-error">{{ newVarError }}</div>
            <div class="field-hint">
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
              class="alert-banner is-danger flex-col items-start gap-1"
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
              class="alert-banner is-warn"
            >
              <AlertTriangle class="w-3.5 h-3.5 shrink-0" />
              <span>
                含 <code>=</code> / 首尾空格 / 双引号的值保存时会自动套用外层双引号：
                <code>{{ varsValidation.autoQuoteKeys.join(", ") }}</code>
              </span>
            </div>

            <div
              v-if="varsValidation.unknownKeys.length"
              class="alert-banner is-info"
            >
              <AlertTriangle class="w-3.5 h-3.5 shrink-0" />
              <span>
                以下自定义参数不在内置已知列表，请确认拼写无误后保存：
                <code>{{ varsValidation.unknownKeys.join(", ") }}</code>
              </span>
            </div>

            <div
              v-if="varsValidation.missingMapForFixedRotation"
              class="alert-banner is-danger flex-col items-start gap-1.5"
            >
              <div class="flex items-start gap-2">
                <AlertTriangle class="w-3.5 h-3.5 shrink-0" />
                <span>
                  MapRotationType=0（关闭轮换）但未设置 Map，重启后房间初始地图可能为空。
                </span>
              </div>
              <button
                v-if="varsCanEdit"
                type="button"
                class="btn btn-sm btn-subtle"
                @click="fillCurrentMap"
              >
                <MapIcon class="w-3 h-3" />一键填入当前图
              </button>
            </div>

            <div
              v-if="extraValidationWarnings.length"
              class="alert-banner is-warn flex-col items-start gap-1"
            >
              <div class="font-medium flex items-center gap-1">
                <AlertTriangle class="w-3.5 h-3.5" />提醒（不阻止保存）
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
                class="btn btn-primary w-full"
                @click="saveVariables(false)"
              >
                <Save class="w-3.5 h-3.5" />
                {{ varsSaving === "save" ? "保存中..." : "仅保存永久配置（下次重启生效）" }}
              </button>
              <button
                type="button"
                :disabled="!varsValidation.ok || !varsDirty || !!varsSaving"
                class="btn btn-subtle w-full"
                @click="saveVariables(true)"
              >
                <Zap class="w-3.5 h-3.5" />
                {{ varsSaving === "save_rcon" ? "保存并同步中..." : "保存并同步到当前局 (RCON)" }}
              </button>
              <div class="field-hint">
                同步说明：仅已知安全参数通过 RCON <code>setsvar</code> 下发；高危参数
                <code>MaxTeamSize</code> / <code>DeltaMaxTeamSize</code> 与未知自定义键不走 RCON，且绝不自动重启有人房间。
              </div>
              <div v-if="!varsDirty && varsValidation.ok" class="field-hint">
                当前没有未保存的改动。
              </div>
              <div v-if="!varsResp.writable" class="field-hint text-[var(--warn)]">
                当前文件不可写（只读/权限不足），保存可能失败，请检查服务器文件权限。
              </div>
            </template>
            <div
              v-else
              class="alert-banner is-info"
            >
              只读视图：需要「永久配置 (variables.ini)」权限（<code>config_edit</code>）才能修改并保存。
            </div>
          </div>
        </template>
      </template>

      <!-- 3. 卡组禁限 -->
      <template v-else-if="activeSubTab === 'guard'">
        <div class="grid grid-cols-1 lg:grid-cols-[380px_1fr] gap-6">
        <div class="space-y-4 min-w-0">
        <div class="flex items-center justify-between gap-2 pb-3 border-b border-[var(--border)]">
          <div>
            <div class="font-semibold text-[var(--ink)] flex items-center gap-1.5">
              <ShieldCheck class="w-4 h-4 text-[var(--ok)]" />自动合规卡组禁限
            </div>
            <div class="text-[11px] text-[var(--ink-2)] mt-0.5">保存后全房复扫并自动回推</div>
          </div>
          <button
            v-if="can('guard', currentRoom.id)"
            type="button"
            role="switch"
            :aria-checked="guardEnabled"
            class="switch-btn shrink-0"
            :class="guardEnabled ? 'is-on' : ''"
            @click="guardEnabled = !guardEnabled"
          >
            <span class="switch-thumb" />
          </button>
        </div>

        <div
          v-if="guardLoadError"
          class="rounded-xl bg-[var(--pact-soft)] border border-[var(--pact)] px-3.5 py-2.5 text-xs text-[var(--pact)] flex flex-wrap items-center justify-between gap-2"
        >
          <span class="font-semibold flex items-center gap-1.5">
            <AlertTriangle class="w-4 h-4 shrink-0" />
            拉取卡组禁限配置失败，已锁定保存以防误清线上黑名单
          </span>
          <button
            type="button"
            :disabled="guardLoading"
            class="btn btn-sm btn-subtle shrink-0"
            @click="loadGuard"
          >
            <RefreshCw class="w-3.5 h-3.5" :class="guardLoading ? 'animate-spin' : ''" />
            {{ guardLoading ? "重试中..." : "重试加载" }}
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
              class="status-tag is-pact"
            >
              <span>{{ b.name }}</span>
              <button
                v-if="can('guard', currentRoom.id)"
                type="button"
                class="btn btn-sm btn-subtle px-1.5"
                @click="removeBanned(b.id)"
              >
                ×
              </button>
            </span>
          </div>
          <div v-else class="text-[11px] text-[var(--ink-3)]">暂无禁用单位</div>
        </div>
        </div>

        <div class="space-y-2 min-w-0">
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
              class="field-input w-full pl-9 pr-11 text-xs"
            />
            <button
              v-if="unitSearch"
              type="button"
              aria-label="清空单位搜索"
              class="btn btn-sm btn-subtle btn-icon absolute right-1 top-1/2 -translate-y-1/2"
              @click="unitSearch = ''"
            >
              <X class="w-3.5 h-3.5" />
            </button>
          </div>
          <div class="text-[11px] text-[var(--ink-3)]">
            命中 {{ unitMatches.length }} 个单位<template v-if="unitMatches.length > UNIT_RESULT_LIMIT">（显示前 {{ UNIT_RESULT_LIMIT }}）</template>
          </div>
          <div class="max-h-68 overflow-y-auto grid grid-cols-1 sm:grid-cols-2 gap-2 pr-0.5">
            <div
              v-for="u in unitResults"
              :key="u.id"
              class="surface-subtle px-3 py-2 flex items-center justify-between gap-2"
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
                class="btn btn-sm shrink-0"
                :class="bannedIds.has(u.id) ? 'btn-subtle' : 'btn-danger'"
                @click="addBanned(u.id, u.name)"
              >
                {{ bannedIds.has(u.id) ? "已禁" : "+禁用" }}
              </button>
            </div>
          </div>
        </div>
        </div>

        <button
          v-if="can('guard', currentRoom.id)"
          type="button"
          :disabled="guardSaving || guardLoadError"
          class="btn btn-primary w-full"
          @click="saveGuard"
        >
          <Save class="w-3.5 h-3.5" />
          {{ guardSaving ? "复扫推送中..." : "保存并全房复扫推送" }}
        </button>

        <div v-if="lastRescan" class="status-tag is-ok block w-full p-3 text-[11px] space-y-1">
          <div class="font-semibold flex items-center gap-1">
            <CheckCircle2 class="w-3.5 h-3.5" />
            扫描 {{ lastRescan.scanned }} 人，回推 {{ lastRescan.pushed?.length || 0 }} 人
          </div>
        </div>

        <!-- 本房强制锁卡组总表 -->
        <div class="pt-4 mt-2 border-t border-[var(--border)] space-y-3">
          <div class="flex items-center justify-between gap-2 flex-wrap">
            <div>
              <div class="font-semibold text-[var(--ink)] flex items-center gap-1.5">
                <Lock class="w-4 h-4 text-[var(--nato)]" />
                本房强制锁卡组总表（{{ activeRoomPins.length }}）
              </div>
              <div class="text-[11px] text-[var(--ink-2)] mt-0.5">
                在玩家卡组抽屉里开启；开局后静默零干扰，本局打完自动解锁
              </div>
            </div>
            <button
              v-if="activeRoomPins.length && can('deck_edit', currentRoom.id)"
              type="button"
              :disabled="pinRemovingKey === pinRemoveKey('*')"
              class="btn btn-sm btn-danger"
              @click="removeRoomPin('*')"
            >
              <Unlock class="w-3.5 h-3.5" />清空本房全部锁
            </button>
          </div>

          <div v-if="activeRoomPins.length" class="space-y-2">
            <div
              v-for="pin in activeRoomPins"
              :key="`${pin.player_id}-${pin.mode}-${pin.target_division}-${pin.target_coalition ?? ''}`"
              class="surface-subtle px-3 py-2.5 flex items-center justify-between gap-3 flex-wrap"
            >
              <div class="min-w-0 space-y-1">
                <div class="flex items-center gap-2 flex-wrap">
                  <strong class="text-xs text-[var(--ink)]">{{ pin.player_name }}</strong>
                  <span class="font-mono text-[11px] text-[var(--ink-3)]">#{{ pin.player_id }}</span>
                  <span
                    class="status-tag"
                    :class="
                      pin.mode === 'any_division'
                        ? 'is-pact'
                        : pin.mode === 'alliance_only'
                          ? 'is-neutral'
                          : 'is-nato'
                    "
                  >
                    {{ pinModeText(pin) }}
                  </span>
                  <span
                    v-if="pin.mode !== 'alliance_only' && pin.lock_alliance != null"
                    class="status-tag is-neutral"
                  >
                    锁{{ pin.lock_alliance === 0 ? "北约" : "华约" }}
                  </span>
                  <span v-if="pin.conflict_alliance" class="status-tag is-danger">
                    跨阵营暂停中
                  </span>
                </div>
                <div class="text-[11px] text-[var(--ink-2)] flex items-center gap-2 flex-wrap">
                  <span>目标：{{ pinTargetText(pin) }}</span>
                  <span class="font-mono text-[var(--ink-3)]">· 拦截 ×{{ pin.enforce_count }}</span>
                  <span v-if="pin.created_by" class="text-[var(--ink-3)]">· 操作人 {{ pin.created_by }}</span>
                </div>
              </div>
              <button
                v-if="
                  pin.mode === 'alliance_only'
                    ? can('moderate', currentRoom.id) || can('deck_edit', currentRoom.id)
                    : can('deck_edit', currentRoom.id)
                "
                type="button"
                :disabled="
                  pinRemovingKey ===
                  pinRemoveKey(
                    pin.player_id,
                    pin.mode === 'by_division' ? pin.target_division : undefined,
                    pin.mode
                  )
                "
                class="btn btn-sm btn-subtle shrink-0"
                @click="
                  removeRoomPin(
                    pin.player_id,
                    pin.mode === 'by_division' ? pin.target_division : undefined,
                    pin.mode
                  )
                "
              >
                <Unlock class="w-3.5 h-3.5" />解锁
              </button>
            </div>
          </div>
          <div v-else class="text-[11px] text-[var(--ink-3)]">
            当前房间没有生效中的强制卡组锁
          </div>
        </div>
      </template>

      <!-- 4. RCON 控制台 -->
      <template v-else-if="activeSubTab === 'rcon'">
        <div class="grid grid-cols-1 lg:grid-cols-[1fr_420px] gap-6">
          <div class="space-y-4 min-w-0">
            <div class="flex gap-1.5">
              <input
                ref="rconInputRef"
                v-model="command"
                type="text"
                placeholder="输入 WARNO RCON 指令（6 类白名单）..."
                class="field-input flex-1 min-w-0 text-xs font-mono"
                @keyup.enter="sendCmd"
              />
              <button
                type="button"
                :disabled="rconBusy || !command.trim()"
                class="btn btn-primary shrink-0"
                @click="sendCmd"
              >
                <Send class="w-3 h-3" />执行
              </button>
            </div>

            <div class="space-y-1.5">
              <div class="text-[11px] font-medium text-[var(--ink-2)]">常用实测指令模板（点击填入）</div>
              <div class="grid grid-cols-1 gap-1 max-h-64 overflow-y-auto pr-0.5">
                <button
                  v-for="tpl in TEMPLATES"
                  :key="tpl.cmd"
                  type="button"
                  class="btn btn-sm btn-subtle w-full text-left justify-between gap-2"
                  @click="applyRconTemplate(tpl)"
                >
                  <span class="font-mono text-[11px] text-[var(--ink)] truncate">{{ tpl.cmd }}</span>
                  <span class="text-[10px] text-[var(--ink-3)] shrink-0">{{ tpl.note }}</span>
                </button>
              </div>
            </div>
          </div>

          <div class="space-y-2 min-w-0">
            <div class="flex items-center justify-between gap-2">
              <span class="font-semibold text-[var(--ink)] flex items-center gap-1.5">
                <Terminal class="w-3.5 h-3.5 text-[var(--ink-2)]" />原始指令流水（{{ currentRconLogs.length }}）
              </span>
              <button
                type="button"
                :disabled="rconLoading"
                class="btn btn-sm btn-subtle btn-icon"
                title="重新读取本房间 RCON 历史"
                @click="refreshRconHistory"
              >
                <RefreshCw class="w-3.5 h-3.5" :class="rconLoading ? 'animate-spin' : ''" />
              </button>
            </div>

            <div class="rcon-log min-h-[220px]">
              <div v-for="(item, idx) in currentRconLogs" :key="item.id ?? idx" class="rcon-log-line">
                <div class="flex flex-wrap items-center gap-1.5 text-[10px] text-white/55">
                  <span>{{ formatRconAt(item.at) }}</span>
                  <span class="rounded bg-white/10 px-1 py-0.5 text-white/75">{{ sourceLabel(item.source) }}</span>
                  <span v-if="item.username">· {{ item.username }}</span>
                </div>
                <div class="text-[#e5e7eb] break-all mt-0.5">$ {{ item.command }}</div>
                <pre
                  v-if="item.reply"
                  class="mt-1 whitespace-pre-wrap break-words"
                  :class="item.ok ? 'text-[#5bc878]' : 'text-[#e86b6b]'"
                >{{ item.reply }}</pre>
              </div>
              <div v-if="!currentRconLogs.length" class="py-12 text-center text-white/45 flex flex-col items-center gap-1.5">
                <Terminal class="w-4 h-4" />
                <span>暂无 RCON 指令记录</span>
              </div>
            </div>
          </div>
        </div>
      </template>

      <!-- 5. 封禁名单 -->
      <template v-else>
        <div class="rounded-xl border border-[var(--border)] bg-[var(--bg-subtle)]/60 p-3 space-y-2">
          <div class="flex flex-wrap items-start justify-between gap-2">
            <div class="min-w-0">
              <div class="font-semibold text-[var(--pact)] flex items-center gap-1.5 flex-wrap">
                <ShieldAlert class="w-4 h-4" />
                当前容器独立封禁名单 · {{ currentRoom ? roomDisplayName(currentRoom.id) : "" }}（{{ Object.keys(bansMap).length }}）
              </div>
              <div class="text-[10px] sm:text-[11px] text-[var(--ink-3)] mt-1 flex flex-wrap items-center gap-x-2 gap-y-0.5">
                <span>容器 ID：<span class="font-mono text-[var(--ink-2)]">{{ currentRoom.id }}</span></span>
                <span>· 仅当前 Docker 容器独立名单（写盘文件 <code>settings/banned_clients.ini</code>）</span>
              </div>
            </div>
            <div class="flex items-center gap-1.5 flex-wrap">
              <button
                type="button"
                class="btn btn-sm btn-primary"
                title="在本页直接按欧根 ID 添加封禁（支持批量、仅当前容器或全服）"
                @click="addBanOpen = !addBanOpen"
              >
                <Plus class="w-3.5 h-3.5" />添加封禁
              </button>
              <button
                type="button"
                :disabled="banSyncBusy"
                class="btn btn-sm btn-danger"
                title="先预览全服并集差异，再确认合并重写对齐"
                @click="openBanSyncPreview"
              >
                {{ banSyncBusy ? "同步中..." : "全服合并重写" }}
              </button>
              <button
                type="button"
                class="btn btn-sm btn-subtle"
                title="查看封禁名单硬盘备份并一键回滚"
                @click="openBackupModal('bans')"
              >
                <History class="w-3.5 h-3.5" />备份与回滚
              </button>
              <button
                type="button"
                class="btn btn-sm btn-subtle"
                :disabled="bansLoading"
                @click="loadBans"
              >
                <RefreshCw class="w-3.5 h-3.5" :class="bansLoading ? 'animate-spin' : ''" />刷新
              </button>
            </div>
          </div>

          <div v-if="bansDiff" class="flex flex-wrap items-center gap-1.5">
            <span
              v-if="bansDiff.diff_rooms === 0 && (bansDiff.failed_rooms ?? 0) === 0 && bansDiff.total_rooms > 1"
              class="status-tag is-ok"
            >
              <CheckCircle2 class="w-3 h-3" />与全服 {{ bansDiff.total_rooms }} 房完全一致
            </span>
            <span
              v-else-if="bansDiff.diff_rooms === 0 && (bansDiff.failed_rooms ?? 0) > 0"
              class="status-tag is-warn"
            >
              <AlertTriangle class="w-3 h-3" />已响应的 {{ bansDiff.room_count }} 房一致，但有 {{ bansDiff.failed_rooms }} 房未响应
            </span>
            <button
              v-else-if="bansDiff.diff_rooms > 0"
              type="button"
              class="status-tag is-warn cursor-pointer hover:opacity-85"
              title="点击预览全服封禁合并重写"
              @click="openBanSyncPreview"
            >
              <AlertTriangle class="w-3 h-3" />
              与全服有 {{ bansDiff.diff_rooms }} 房差异（本房缺 {{ bansDiff.missing_in_this_room }} 人{{ formatDiffIdPreview(bansDiff.missing_ids) }} / 多 {{ bansDiff.extra_in_this_room }} 人{{ formatDiffIdPreview(bansDiff.extra_ids) }}）· 点击预览对齐
            </button>
          </div>
        </div>

        <!-- 本页直接添加封禁（一次批量写入只生 1 份备份） -->
        <div
          v-if="addBanOpen"
          class="rounded-xl border border-dashed border-[var(--border)] p-3 space-y-2.5"
        >
          <div class="font-medium text-[var(--ink)] flex items-center gap-1.5">
            <Plus class="w-3.5 h-3.5" />本页直接添加封禁
            <span class="text-[10px] font-normal text-[var(--ink-3)]">支持一次批量提交多个欧根 ID，仅生成 1 份备份</span>
          </div>
          <textarea
            v-model="addBanIdsText"
            rows="2"
            placeholder="输入一个或多个欧根 ID（逗号 / 空格 / 换行分隔）"
            class="field-input w-full text-xs font-mono resize-y"
          />
          <div class="flex flex-wrap items-center gap-2">
            <div class="segmented-track inline-flex items-center gap-0.5 text-[11px]">
              <button
                type="button"
                class="segmented-item px-2.5 py-1 cursor-pointer"
                :class="addBanScope === 'room' ? 'segmented-item-active' : ''"
                @click="addBanScope = 'room'"
              >
                仅当前容器（默认）
              </button>
              <button
                type="button"
                class="segmented-item px-2.5 py-1 cursor-pointer"
                :class="addBanScope === 'global' ? 'segmented-item-active !text-[var(--pact)]' : ''"
                @click="addBanScope = 'global'"
              >
                全服（全部授权房）
              </button>
            </div>
            <div class="flex items-center gap-1.5">
              <input
                v-model.number="addBanHours"
                type="number"
                min="1"
                max="876000"
                class="field-input w-24 text-xs font-mono"
              />
              <span class="text-[11px] text-[var(--ink-3)]">小时</span>
            </div>
            <div class="flex items-center gap-1 flex-wrap">
              <button
                v-for="q in ADD_BAN_QUICK_HOURS"
                :key="q.h"
                type="button"
                class="btn btn-sm btn-subtle"
                :class="Number(addBanHours) === q.h ? '!text-[var(--pact)] font-semibold' : ''"
                @click="addBanHours = q.h"
              >
                {{ q.label }}
              </button>
            </div>
          </div>
          <input
            v-model="addBanReason"
            type="text"
            maxlength="200"
            placeholder="封禁理由（选填，仅记网页账本）"
            class="field-input w-full text-xs"
          />
          <div class="flex justify-end gap-2">
            <button
              type="button"
              class="btn btn-sm btn-subtle"
              :disabled="addBanBusy"
              @click="addBanOpen = false; resetAddBanForm()"
            >
              取消
            </button>
            <button
              type="button"
              class="btn btn-sm btn-primary"
              :disabled="addBanBusy"
              @click="submitAddBan"
            >
              {{ addBanBusy ? "提交中..." : "确认添加封禁" }}
            </button>
          </div>
        </div>

        <div class="relative">
          <Search class="w-3.5 h-3.5 text-[var(--ink-3)] absolute left-3 top-1/2 -translate-y-1/2" />
          <input
            v-model="banSearch"
            type="text"
            placeholder="搜原名 / 欧根ID / SteamID / 理由..."
            class="field-input w-full pl-9 pr-11 text-xs"
          />
          <button
            v-if="banSearch"
            type="button"
            aria-label="清空封禁搜索"
            class="btn btn-sm btn-subtle btn-icon absolute right-1 top-1/2 -translate-y-1/2"
            @click="banSearch = ''"
          >
            <X class="w-3.5 h-3.5" />
          </button>
        </div>

        <div v-if="!filteredBanEntries.length" class="py-10 text-center text-[var(--ink-3)]">
          {{ Object.keys(bansMap).length ? "没有匹配的封禁记录" : "当前封禁名单为空" }}
        </div>
        <div v-else class="grid grid-cols-1 md:grid-cols-2 xl:grid-cols-3 gap-3 max-h-[560px] overflow-y-auto">
          <div
            v-for="item in filteredBanEntries"
            :key="item.pid"
            class="surface-subtle px-3 py-2.5 space-y-1"
          >
            <div class="flex items-center justify-between gap-2">
              <div class="flex items-center gap-2.5 min-w-0">
                <SteamAvatar
                  :steam-id="item.detail?.steam_id"
                  :avatar-url="item.detail?.avatar_url"
                  :name="item.detail?.last_name || item.detail?.original_name || item.pid"
                  size="sm"
                />
                <div class="min-w-0">
                  <div class="flex items-center gap-1.5 flex-wrap">
                    <span
                      v-if="item.detail?.last_name || item.detail?.original_name"
                      class="font-semibold text-[var(--ink)] truncate max-w-[140px]"
                    >
                      {{ item.detail.last_name || item.detail.original_name }}
                    </span>
                    <button
                      type="button"
                      class="btn btn-sm btn-subtle font-mono"
                      title="点击复制欧根 ID"
                      @click="copyBanId(item.pid, '欧根 ID')"
                    >
                      #{{ item.pid }}
                    </button>
                  </div>
                  <div v-if="item.detail?.steam_id" class="font-mono text-[10px] text-[var(--ink-3)]">
                    <button
                      type="button"
                      class="btn btn-sm btn-subtle font-mono"
                      title="点击复制 SteamID"
                      @click="copyBanId(item.detail.steam_id, 'SteamID')"
                    >
                      Steam: {{ item.detail.steam_id }}
                    </button>
                  </div>
                </div>
              </div>
              <div class="flex items-center gap-1 shrink-0">
                <button
                  type="button"
                  class="btn btn-sm btn-subtle"
                  title="仅从当前容器解封"
                  @click="doUnban(item.pid, false)"
                >
                  仅本房解封
                </button>
                <button
                  v-if="rooms.filter((rm) => can('ban', rm.id)).length > 1"
                  type="button"
                  class="btn btn-sm btn-subtle"
                  title="从所有授权房间同时解封"
                  @click="doUnban(item.pid, true)"
                >
                  全服解封
                </button>
              </div>
            </div>
            <div class="text-[11px] text-[var(--ink-3)] flex flex-wrap items-center gap-x-2">
              <span
                class="status-tag"
                :class="{
                  'is-pact': formatRemainingDays(item.endTs).tone === 'permanent',
                  'is-neutral': formatRemainingDays(item.endTs).tone === 'expired',
                  'is-warn': formatRemainingDays(item.endTs).tone === 'soon',
                  'is-ok': formatRemainingDays(item.endTs).tone === 'normal',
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
  </section>

  <BackupManagerModal
    :open="backupModalOpen"
    :room-id="currentRoom?.id || ''"
    :room-label="currentRoom ? roomDisplayName(currentRoom.id) : ''"
    :kind="backupModalKind"
    @close="backupModalOpen = false"
    @restored="onBackupRestored"
  />

  <!-- 全服封禁合并重写预演 & 结果弹窗 -->
  <div
    v-if="banPlanOpen"
    class="modal-backdrop fixed inset-0 z-50 bg-black/50 flex items-center justify-center p-4"
    @click.self="closeBanPlan"
  >
    <div class="modal-panel surface-card w-full max-w-3xl rounded-2xl p-5 space-y-4 text-xs max-h-[90vh] overflow-y-auto">
      <div class="flex items-start justify-between gap-2">
        <div>
          <h3 class="text-sm font-semibold text-[var(--ink)] flex items-center gap-1.5">
            <ShieldAlert class="w-4 h-4 text-[var(--pact)]" />
            {{ banPlanExecuted ? "全服封禁合并重写结果" : "全服封禁合并重写预演" }}
          </h3>
          <div class="text-[11px] text-[var(--ink-3)] mt-0.5">
            读取 {{ banPlanRooms.length }} 个授权房间的封禁名单，按跨服并集对齐并清理过期 / 溢出；仅写入有变化的房间。
          </div>
        </div>
        <button
          type="button"
          class="btn btn-sm btn-subtle btn-icon shrink-0"
          :disabled="banPlanExecuting"
          aria-label="关闭弹窗"
          @click="closeBanPlan"
        >
          <X class="w-3.5 h-3.5" />
        </button>
      </div>

      <div v-if="banPlanError" class="alert-banner is-danger">
        <AlertTriangle class="w-3.5 h-3.5 shrink-0" />
        <span>{{ banPlanError }}</span>
      </div>

      <div v-if="banPlanLoading" class="py-8 text-center text-[var(--ink-3)] flex items-center justify-center gap-2">
        <RefreshCw class="w-4 h-4 animate-spin" />正在计算全服并集差异预览...
      </div>

      <template v-else-if="banPlanPersist">
        <div class="grid grid-cols-2 sm:grid-cols-3 gap-2">
          <div class="surface-subtle rounded-xl px-3 py-2">
            <div class="text-[10px] text-[var(--ink-3)]">涉及房间数</div>
            <div class="text-base font-semibold text-[var(--ink)] tabular-nums">{{ banPlanPersist.rooms_count ?? banPlanRooms.length }}</div>
          </div>
          <div class="surface-subtle rounded-xl px-3 py-2">
            <div class="text-[10px] text-[var(--ink-3)]">跨服并集总封禁数</div>
            <div class="text-base font-semibold text-[var(--ink)] tabular-nums">{{ banPlanPersist.total_bans }}</div>
          </div>
          <div class="surface-subtle rounded-xl px-3 py-2">
            <div class="text-[10px] text-[var(--ink-3)]">将清理过期数</div>
            <div class="text-base font-semibold text-[var(--warn)] tabular-nums">{{ banPlanPersist.expired_pruned }}</div>
          </div>
          <div class="surface-subtle rounded-xl px-3 py-2">
            <div class="text-[10px] text-[var(--ink-3)]">将修正溢出数</div>
            <div class="text-base font-semibold text-[var(--warn)] tabular-nums">{{ banPlanPersist.clamped_overflow }}</div>
          </div>
          <div class="surface-subtle rounded-xl px-3 py-2">
            <div class="text-[10px] text-[var(--ink-3)]">{{ banPlanExecuted ? "已写入房间数" : "需写入房间数" }}</div>
            <div class="text-base font-semibold text-[var(--pact)] tabular-nums">
              {{
                banPlanExecuted
                  ? (banPlanPersist.updated_rooms ?? 0)
                  : (banPlanPersist.per_room || []).filter((p) => p.changed).length
              }}
            </div>
          </div>
          <div class="surface-subtle rounded-xl px-3 py-2">
            <div class="text-[10px] text-[var(--ink-3)]">无变化跳过房间数</div>
            <div class="text-base font-semibold text-[var(--ink-2)] tabular-nums">
              {{
                banPlanExecuted
                  ? (banPlanPersist.skipped_rooms ?? 0)
                  : (banPlanPersist.per_room || []).filter((p) => !p.changed).length
              }}
            </div>
          </div>
        </div>

        <div
          v-if="!banPlanExecuted && banPlanPersist.partial_ids && banPlanPersist.partial_ids.length"
          class="rounded-xl bg-[var(--warn-soft)] border border-[var(--warn)]/30 p-3 space-y-2"
        >
          <div class="font-medium text-[var(--warn)] flex items-center gap-1.5">
            <AlertTriangle class="w-3.5 h-3.5 shrink-0" />
            以下 ID 仅存在于部分房间（可能曾在某些房单独解封过），请逐个选择处理方式（默认「全服补封」）
          </div>
          <div class="max-h-56 overflow-y-auto space-y-1.5">
            <div
              v-for="p in banPlanPersist.partial_ids"
              :key="p.id"
              class="rounded-lg bg-[var(--bg)]/60 border border-[var(--border)] px-2.5 py-2 flex flex-wrap items-center justify-between gap-2 text-[11px] text-[var(--ink)]"
            >
              <div class="min-w-0 space-y-0.5">
                <div class="flex items-center gap-1.5 flex-wrap">
                  <span class="font-mono font-medium">#{{ p.id }}</span>
                  <span v-if="p.name" class="truncate max-w-[200px] text-[var(--ink-2)]">{{ p.name }}</span>
                </div>
                <div class="text-[10px] text-[var(--ink-2)]">
                  已有（{{ p.present_rooms.length }} 房）：<span :title="formatRoomListFull(p.present_rooms)">{{ formatRoomList(p.present_rooms) }}</span>
                </div>
                <div class="text-[10px] text-[var(--ink-2)]">
                  缺失（{{ p.missing_rooms.length }} 房）：<span :title="formatRoomListFull(p.missing_rooms)">{{ formatRoomList(p.missing_rooms) }}</span>
                </div>
              </div>
              <div class="segmented-track inline-flex items-center gap-0.5 text-[11px] shrink-0">
                <button
                  type="button"
                  class="segmented-item px-2 py-1 cursor-pointer"
                  :class="partialActionOf(p.id) === 'fill' ? 'segmented-item-active' : ''"
                  :disabled="banPlanExecuting || banPlanLoading"
                  @click="setPartialDecision(p.id, 'fill')"
                >
                  全服补封
                </button>
                <button
                  type="button"
                  class="segmented-item px-2 py-1 cursor-pointer"
                  :class="partialActionOf(p.id) === 'unban' ? 'segmented-item-active !text-[var(--pact)]' : ''"
                  :disabled="banPlanExecuting || banPlanLoading"
                  @click="setPartialDecision(p.id, 'unban')"
                >
                  全服解封
                </button>
                <button
                  type="button"
                  class="segmented-item px-2 py-1 cursor-pointer"
                  :class="partialActionOf(p.id) === 'skip' ? 'segmented-item-active !text-[var(--warn)]' : ''"
                  :disabled="banPlanExecuting || banPlanLoading"
                  @click="setPartialDecision(p.id, 'skip')"
                >
                  暂不处理
                </button>
              </div>
            </div>
          </div>
        </div>

        <div class="space-y-1.5">
          <div class="font-medium text-[var(--ink-2)] flex items-center justify-between">
            <span>逐房变更 / 执行结果（{{ banPlanPersist.per_room?.length || 0 }} 房）</span>
            <span v-if="banPlanExecuted" class="status-tag is-ok">已执行</span>
            <span v-else class="status-tag is-warn">预览（尚未写入）</span>
          </div>
          <div class="max-h-[300px] overflow-y-auto space-y-1.5 pr-0.5">
            <div
              v-for="plan in banPlanPersist.per_room || []"
              :key="plan.room"
              class="surface-subtle rounded-lg px-3 py-2 flex flex-wrap items-center justify-between gap-2"
            >
              <div class="min-w-0">
                <div class="font-medium text-[var(--ink)] flex items-center gap-1.5 flex-wrap">
                  <span>{{ roomDisplayName(plan.room) }}</span>
                  <span class="font-mono text-[10px] text-[var(--ink-3)]">{{ plan.room }}</span>
                </div>
                <div class="text-[11px] text-[var(--ink-2)] tabular-nums">
                  {{ plan.current_count ?? 0 }} 条 → 目标 {{ plan.target_count ?? 0 }} 条
                </div>
                <div class="text-[10px] text-[var(--ink-3)]">
                  <template v-if="!plan.changed">
                    {{ plan.online_players > 0 ? `在线 ${plan.online_players} 人` : "空房" }} · 名单已一致，无需写入
                  </template>
                  <template v-else-if="banPlanExecuted">
                    {{ plan.online_players > 0 ? `在线 ${plan.online_players} 人` : "空房" }} · {{ plan.rcon_note || "已完成同步" }}
                  </template>
                  <template v-else>
                    {{ plan.online_players > 0 ? `在线 ${plan.online_players} 人` : "空房" }} · 执行时将发 RCON 即时生效并写盘
                  </template>
                </div>
              </div>
              <div class="flex items-center gap-1.5 flex-wrap">
                <span v-if="plan.will_add && plan.will_add.length" class="status-tag is-ok">
                  新增 +{{ plan.will_add.length }}
                </span>
                <span v-if="plan.will_remove && plan.will_remove.length" class="status-tag is-warn">
                  移除 -{{ plan.will_remove.length }}
                </span>
                <span v-if="plan.expired_pruned" class="status-tag is-neutral">
                  过期 -{{ plan.expired_pruned }}
                </span>
                <span v-if="plan.clamped_overflow" class="status-tag is-warn">
                  溢出修正 {{ plan.clamped_overflow }}
                </span>
                <span
                  v-if="banPlanExecuted && plan.rcon_note"
                  class="status-tag"
                  :class="plan.rcon_ok ? 'is-ok' : 'is-warn'"
                  :title="plan.rcon_note"
                >
                  RCON：{{ plan.rcon_note }}
                </span>
                <span class="status-tag" :class="banPlanStatusClass(plan)">
                  {{ banPlanStatusText(plan) }}
                </span>
              </div>
            </div>
            <div
              v-if="!(banPlanPersist.per_room && banPlanPersist.per_room.length)"
              class="py-4 text-center text-[var(--ink-3)]"
            >
              后端未返回逐房明细
            </div>
          </div>
        </div>
      </template>

      <div class="flex justify-end gap-2 pt-1 border-t border-[var(--border)]">
        <button
          type="button"
          class="btn btn-sm btn-subtle"
          :disabled="banPlanExecuting"
          @click="closeBanPlan"
        >
          关闭
        </button>
        <button
          type="button"
          class="btn btn-sm btn-subtle"
          :disabled="banPlanLoading || banPlanExecuting"
          @click="recalcBanPlan"
        >
          <RefreshCw class="w-3 h-3" :class="banPlanLoading ? 'animate-spin' : ''" />重新计算预览
        </button>
        <button
          type="button"
          class="btn btn-sm btn-danger"
          :disabled="banPlanLoading || banPlanExecuting || !banPlanPersist"
          @click="executeBanSync"
        >
          {{ banPlanExecuting ? "执行中..." : banPlanExecuted ? "再次执行全服合并重写" : "执行全服合并重写" }}
        </button>
      </div>
    </div>
  </div>
</template>
