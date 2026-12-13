<script setup lang="ts">
import { computed, onMounted, reactive, ref, watch } from "vue";
import {
  AlertTriangle,
  CheckCircle2,
  Map as MapIcon,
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
  X,
  Zap,
} from "lucide-vue-next";
import { ApiError, api } from "../api";
import { useAppState, type LobbySideTab } from "../composables/useAppState";
import { GAME_FIELDS, type GameFieldSpec } from "../gamefields";
import type { BanDetail, GuardConfig, GuardUnit } from "../types";
import UnitThumb from "./UnitThumb.vue";
import { formatMapTitle, parseMapMeta, type MapSizeFilter } from "../utils/mapMeta";
import { formatRemainingDays } from "../utils/banTime";
import { matchesFuzzyQuery } from "../utils/playerSearch";
import { droppedMaps, normalizeRotation, sameRotation } from "../utils/rotationPool";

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
    { key: "settings", label: "参数", show: true },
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
// 服务器 maps.ini 的真实值。保存时把 baseline 当 expect 发给后端，
// 服务器值变了就 409，防止旧页面覆盖别人的修改。
const rotationBaseline = ref<string[]>([]);
const rotationDirty = ref(false);
const rotationStale = ref(false);
const rotationSource = computed(() => currentRoom.value?.rotation_source || "log");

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

/** 强制重新读服务器真实 maps.ini（打开页面时快照可能来自旧采集器） */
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
    if (showToast) {
      toast(
        res.source === "maps.ini"
          ? `已重新读取服务器 maps.ini（${server.length} 张）`
          : `已刷新轮换池（${server.length} 张，${res.warning || "采集器未返回 maps.ini"}）`,
        res.maps_ini_ok === false ? "info" : "success"
      );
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
      expect: rotationBaseline.value.slice(),
      confirmDrop: dropped.length > 0,
    });
    const saved = normalizeRotation(res.maps || rotationPool.value);
    rotationPool.value = saved.slice();
    rotationBaseline.value = saved.slice();
    rotationDirty.value = false;
    rotationStale.value = false;
    toast(`已保存 ${res.count} 张轮换地图（${res.note || "重启房间后生效"}）`, "success");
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
  values.Password = container ? roomPasswords.value[container] || "" : "";
}

// BUG-037：把参数输入框回填成房间真实值（variables.ini + RCON 实时值）。
// 正在编辑（刚点过应用/刚改过）的字段不覆盖，避免打断输入。
const editingVar = ref("");
const liveSettings = computed(() => currentRoom.value?.settings || {});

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
      values.Password = "";
      backfillFromRoomSettings(true);
    }
  }
);

watch(
  () => currentRoom.value?.id,
  (c) => {
    resetRoomLocalDrafts(c);
    loadGuard();
    if (activeSubTab.value === "bans") loadBans();
    if (c && activeSubTab.value === "rcon") refreshRconHistory();
  }
);

watch(
  () => (currentRoom.value?.id ? roomPasswords.value[currentRoom.value.id] || "" : ""),
  (pw) => {
    values.Password = pw;
  }
);

watch(activeSubTab, (t) => {
  if (t === "bans") loadBans();
  if (t === "rcon") refreshRconHistory();
  if (t === "settings") backfillFromRoomSettings(true);
});

onMounted(async () => {
  resetRoomLocalDrafts(currentRoom.value?.id);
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
          class="segmented-item py-1.5 font-medium cursor-pointer text-center"
          :class="activeSubTab === t.key ? 'segmented-item-active' : ''"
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
                title="重新读取服务器真实 maps.ini"
                @click="refreshRotation(true)"
              >
                <RefreshCw class="w-3 h-3" :class="mapBusy === 'rot-refresh' ? 'animate-spin' : ''" />刷新
              </button>
              <button
                v-if="can('room_ops', currentRoom.id) && rotationPool.length"
                type="button"
                :disabled="mapBusy === 'save-rot' || (currentRoom.maps_ini_ok === false && Boolean(currentRoom.maps_ini_error))"
                class="inline-flex items-center gap-1 rounded-lg bg-[var(--cta-bg)] text-[var(--cta-fg)] px-2.5 py-1 text-[11px] font-semibold cursor-pointer disabled:opacity-50"
                @click="saveRotation"
              >
                <Save class="w-3 h-3" />写入 maps.ini
              </button>
            </div>
          </div>
          <div class="text-[10px] leading-snug text-[var(--ink-3)]">
            <template v-if="rotationSource === 'maps.ini'">已读取服务器真实 maps.ini</template>
            <template v-else>当前为旧采集器按日志推导的列表，升级采集器后读取真实 maps.ini</template>
            <span v-if="currentRoom.maps_ini_ok === false && currentRoom.maps_ini_error">
              （{{ currentRoom.maps_ini_error }}）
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
          <span>仅通过 RCON <code>setsvar</code> 实时生效，绝不写 <code>variables.ini</code>。</span>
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
              <span class="font-mono text-[10px] text-[var(--ink-3)]">{{ f.var }}</span>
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
              <span v-if="roomPasswords[currentRoom.id]" class="font-mono text-[var(--warn)] truncate">
                当前房密：{{ roomPasswords[currentRoom.id] }}
              </span>
              <span v-else class="text-[var(--ink-3)]">当前未设置房密</span>
              <div v-if="roomPasswords[currentRoom.id]" class="flex items-center gap-1.5 shrink-0">
                <button
                  type="button"
                  class="text-[var(--ink-2)] hover:text-[var(--ink)] cursor-pointer"
                  @click="copyCurrentPw(roomPasswords[currentRoom.id])"
                >
                  复制
                </button>
                <button
                  v-if="can('room_ops', currentRoom.id)"
                  type="button"
                  class="text-[var(--pact)] hover:opacity-80 cursor-pointer"
                  @click="clearRoomPassword"
                >
                  清空
                </button>
              </div>
            </div>
          </div>
        </div>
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
