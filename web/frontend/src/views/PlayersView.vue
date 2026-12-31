<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from "vue";
import {
  AlertTriangle,
  ArrowLeftRight,
  Ban,
  Clock,
  Columns2,
  Copy,
  Edit3,
  Eye,
  EyeOff,
  FileText,
  Layers,
  List,
  Lock,
  LockOpen,
  Map as MapIcon,
  RotateCcw,
  Search,
  ShieldAlert,
  ShieldCheck,
  Sliders,
  Terminal,
  UserCog,
  UserMinus,
  Users,
  X,
} from "lucide-vue-next";
import { api } from "../api";
import LobbyControlPanel from "../components/LobbyControlPanel.vue";
import SteamAvatar from "../components/SteamAvatar.vue";
import { useAppState, type LobbySideTab } from "../composables/useAppState";
import { prefetchAvatars } from "../composables/useAvatars";
import type { Player } from "../types";
import { formatMapTitle } from "../utils/mapMeta";
import { matchesFuzzyQuery } from "../utils/playerSearch";
import { lookupRoomPassword } from "../utils/roomPassword";

const emit = defineEmits<{
  (e: "open-deck", payload: { room: string; player: Player }): void;
}>();

const {
  state,
  rooms,
  currentRoom,
  roomDisplayName,
  pendingPlayerFocus,
  lobbySideTab,
  selectRoom,
  can,
  toast,
  confirmDialog,
  askConfirm,
  maps,
  divisions,
  textOnly,
  roomPasswords,
  effectiveImageBaseUrl,
  handleImageError,
} = useAppState();
const viewMode = ref<"coalition" | "table">("coalition");
const hideEmpty = ref(false);
const search = ref("");
const busyKey = ref("");

const playerPinMap = computed(() => {
  const m = new Map<string, NonNullable<typeof currentRoom.value>["deck_pins"]>();
  for (const pin of currentRoom.value?.deck_pins || []) {
    const arr = m.get(pin.player_id) || [];
    arr.push(pin);
    m.set(pin.player_id, arr);
  }
  return m;
});

function alliancePinForPlayer(pid: string) {
  return (playerPinMap.value.get(pid) || []).find(
    (pin) => pin.mode === "alliance_only" || pin.lock_alliance != null
  );
}

function hasAllianceLock(pid: string): boolean {
  return Boolean(alliancePinForPlayer(pid));
}

function canLockAlliance(): boolean {
  const rid = currentRoom.value?.id;
  return can("moderate", rid) || can("deck_edit", rid);
}

async function toggleAllianceLock(p: Player) {
  const r = currentRoom.value;
  if (!r || busyKey.value === `alliance-${p.id}`) return;
  busyKey.value = `alliance-${p.id}`;
  try {
    if (hasAllianceLock(p.id)) {
      await api.removeDeckPin(r.id, p.id, undefined, "alliance_only");
      toast(`已解除 ${p.name} 的阵营锁`, "success");
    } else {
      const lock_alliance: 0 | 1 = p.coalition === 0 || p.coalition === 1 ? p.coalition : 0;
      await api.setDeckPin(r.id, {
        player_id: p.id,
        player_name: p.name,
        mode: "alliance_only",
        lock_alliance,
      });
      toast(
        `已锁定 ${p.name} 为${lock_alliance === 0 ? "北约" : "华约"}（防大厅切边，本局结束自动解锁）`,
        "success"
      );
    }
  } catch (e: any) {
    toast(e?.message || "切换阵营锁失败", "error");
  } finally {
    busyKey.value = "";
  }
}

function pinBadgeTitle(pid: string): string {
  const pins = playerPinMap.value.get(pid);
  if (!pins || !pins.length) return "";
  return pins
    .map((pin) => {
      if (pin.mode === "alliance_only") {
        const coal =
          pin.target_coalition === 0
            ? "仅锁北约"
            : pin.target_coalition === 1
              ? "仅锁华约"
              : "仅锁阵营";
        const c = pin.conflict_alliance ? " · 跨阵营暂停中" : "";
        return `阵营锁定：${coal}${c}`;
      }
      const m = pin.mode === "any_division" ? "全锁定" : "按师锁定";
      const all = pin.lock_alliance != null ? ` · 锁${pin.lock_alliance === 0 ? "北约" : "华约"}` : "";
      const c = pin.conflict_alliance ? " · 跨阵营暂停中" : "";
      return `${m}：${pin.division_name}${all}${c}`;
    })
    .join("；") + "（点击查看或解锁）";
}

const roomSectionTabs = computed<Array<{ key: LobbySideTab; label: string; show: boolean }>>(() => {
  const c = currentRoom.value?.id;
  const raw: Array<{ key: LobbySideTab; label: string; show: boolean }> = [
    { key: "players", label: "阵营玩家", show: true },
    { key: "offline", label: "离线操作", show: can("moderate", c) || can("ban", c) },
    { key: "maps", label: "地图池", show: true },
    { key: "settings", label: "实时参数", show: true },
    { key: "variables", label: "永久配置", show: can("config_edit", c) || can("room_ops", c) },
    { key: "guard", label: "卡组禁限", show: true },
    { key: "rcon", label: "RCON", show: can("rcon", c) },
    { key: "bans", label: "封禁名单", show: can("ban", c) },
  ];
  return raw.filter((t) => t.show);
});

const activeRoomSection = computed<LobbySideTab>({
  get() {
    if (roomSectionTabs.value.some((t) => t.key === lobbySideTab.value)) return lobbySideTab.value;
    return "players";
  },
  set(v) {
    lobbySideTab.value = v;
  },
});

const sortedRooms = computed(() =>
  [...rooms.value].sort((a, b) => {
    if (a.running !== b.running) return a.running ? -1 : 1;
    if (b.players_online !== a.players_online) return b.players_online - a.players_online;
    return roomDisplayName(a.id).localeCompare(roomDisplayName(b.id), "zh-CN");
  })
);

function onSwitchRoomSelect(e: Event) {
  const id = (e.target as HTMLSelectElement).value;
  if (id && id !== currentRoom.value?.id) {
    selectRoom(id, activeRoomSection.value);
  }
}

// 批量多选（全员列表模式）
const selectedIds = ref<string[]>([]);

// 离线按欧根 ID 批量操作（提至与阵营双列/全员列表同级一行）
const offlineIdsText = ref("");
const offlineHours = ref<number>(24);
const offlineReason = ref("");
const offlineRename = ref("");
const offlineScope = ref<"room" | "global">("room");

// 封禁弹窗（支持单人 & 批量）
const banTargets = ref<Player[]>([]);
const banHours = ref<number>(24);
const banRooms = ref<string[]>([]);
const banScope = ref<"room" | "global">("room");
const banReason = ref("");

const renameTarget = ref<Player | null>(null);
const renameVal = ref("");

const dataVersion = computed(() => state.value.data_version || "v1");
const currentRoomPassword = computed(() =>
  can("view") ? lookupRoomPassword(roomPasswords.value, currentRoom.value) : ""
);

const divNameMap = computed(() => {
  const m: Record<number, string> = {};
  for (const d of divisions.value) m[d.id] = d.zh || d.name;
  return m;
});

function matchesSearch(p: Player) {
  return matchesFuzzyQuery(search.value, [
    p.name,
    p.original_name,
    p.id,
    p.steam_id,
    p.division,
    p.division ? divNameMap.value[p.division] : "",
  ]);
}

const filteredPlayers = computed(() => (currentRoom.value?.players || []).filter(matchesSearch));

watch(
  pendingPlayerFocus,
  (val) => {
    if (val) {
      search.value = val;
      pendingPlayerFocus.value = "";
    }
  },
  { immediate: true }
);

const allFilteredSelected = computed(() => {
  if (!filteredPlayers.value.length) return false;
  return filteredPlayers.value.every((p) => selectedIds.value.includes(p.id));
});

function toggleSelectAll() {
  if (allFilteredSelected.value) {
    selectedIds.value = [];
  } else {
    selectedIds.value = filteredPlayers.value.map((p) => p.id);
  }
}

function toggleSelectOne(pid: string) {
  if (selectedIds.value.includes(pid)) {
    selectedIds.value = selectedIds.value.filter((x) => x !== pid);
  } else {
    selectedIds.value = [...selectedIds.value, pid];
  }
}

const selectedPlayers = computed(() =>
  (currentRoom.value?.players || []).filter((p) => selectedIds.value.includes(p.id))
);

watch(
  () => currentRoom.value?.id,
  () => {
    selectedIds.value = [];
    renameTarget.value = null;
    banTargets.value = [];
    if (!pendingPlayerFocus.value) search.value = "";
  }
);

// 在线玩家列表变化（离开/被踢出）时自动剔除已失效的批量勾选，避免批次栏残留幽灵选择
watch(
  () => (currentRoom.value?.players || []).map((p) => p.id).join(","),
  () => {
    if (!selectedIds.value.length) return;
    const online = new Set((currentRoom.value?.players || []).map((p) => p.id));
    const next = selectedIds.value.filter((id) => online.has(id));
    if (next.length !== selectedIds.value.length) selectedIds.value = next;
  }
);

const slotsPerSide = computed(() => {
  const max = currentRoom.value?.players_max || 20;
  return Math.max(5, Math.ceil(max / 2));
});

const natoPlayers = computed(() => filteredPlayers.value.filter((p) => p.coalition === 0));
const pactPlayers = computed(() => filteredPlayers.value.filter((p) => p.coalition === 1));
const unassignedPlayers = computed(() =>
  filteredPlayers.value.filter((p) => p.coalition !== 0 && p.coalition !== 1)
);

function sideStats(list: Player[]) {
  const levels = list.map((p) => p.level).filter((v): v is number => typeof v === "number" && v > 0);
  const avgLevel = levels.length
    ? Math.round((levels.reduce((a, b) => a + b, 0) / levels.length) * 10) / 10
    : null;
  const readyCount = list.filter((p) => p.ready).length;
  return { count: list.length, avgLevel, readyCount };
}

const natoStats = computed(() => sideStats(natoPlayers.value));
const pactStats = computed(() => sideStats(pactPlayers.value));
const levelDiff = computed(() => {
  if (natoStats.value.avgLevel == null || pactStats.value.avgLevel == null) return null;
  return Math.round((natoStats.value.avgLevel - pactStats.value.avgLevel) * 10) / 10;
});
const natoBarPct = computed(() => {
  const a = natoStats.value.avgLevel || 0;
  const b = pactStats.value.avgLevel || 0;
  if (a + b <= 0) return 50;
  return Math.round((a / (a + b)) * 100);
});

watch(
  () => (currentRoom.value?.players || []).map((p) => p.steam_id || "").join(","),
  () => {
    const ids = (currentRoom.value?.players || []).map((p) => p.steam_id);
    if (ids.length) prefetchAvatars(ids);
  },
  { immediate: true }
);

function buildSlots(list: Player[]): Array<Player | null> {
  if (hideEmpty.value || search.value.trim()) return [...list];
  const n = Math.max(slotsPerSide.value, list.length);
  const out: Array<Player | null> = [...list];
  while (out.length < n) out.push(null);
  return out;
}

const natoSlots = computed(() => buildSlots(natoPlayers.value));
const pactSlots = computed(() => buildSlots(pactPlayers.value));

async function copyText(val: string, label: string) {
  if (!val) return;
  try {
    await navigator.clipboard.writeText(val);
    toast(`已复制${label}：${val}`, "success");
  } catch {
    toast(`${label}：${val}`, "info");
  }
}

const SIDE_TAB_LABELS: Record<string, string> = {
  maps: "地图池",
  settings: "实时参数 (RCON)",
  variables: "永久配置 (INI)",
  guard: "禁限",
  rcon: "RCON",
  bans: "封禁",
};

async function doKick(p: Player) {
  const r = currentRoom.value;
  if (!r) return;
  if (
    !(await askConfirm({
      title: "踢出玩家",
      message: `确定将玩家「${p.name}」(#${p.id}) 踢出房间「${roomDisplayName(r.id)}」吗？`,
      confirmText: "确认踢出",
      danger: true,
    }))
  ) {
    return;
  }
  busyKey.value = `kick-${p.id}`;
  try {
    await api.kick(r.id, p.id);
    toast(`已将 ${p.name} 踢出 ${roomDisplayName(r.id)}`, "success");
  } catch (e: any) {
    toast(e?.message || "踢出失败", "error");
  } finally {
    busyKey.value = "";
  }
}

async function doSwitchSide(p: Player) {
  const r = currentRoom.value;
  if (!r) return;
  const targetAlliance: 0 | 1 = p.coalition === 0 ? 1 : 0;
  busyKey.value = `side-${p.id}`;
  try {
    await api.switchSide(r.id, p.id, targetAlliance);
    // RCON 成功后立刻乐观更新本地阵营位置，随后由 SSE 权威快照无缝对齐
    const target = (r.players || []).find((x) => x.id === p.id);
    if (target) target.coalition = targetAlliance;
    toast(`已将 ${p.name} 切换至${targetAlliance === 0 ? "北约(蓝方)" : "华约(红方)"}`, "success");
  } catch (e: any) {
    toast(e?.message || "跳边失败", "error");
  } finally {
    busyKey.value = "";
  }
}

function openRename(p: Player) {
  renameTarget.value = p;
  renameVal.value = p.name;
}

async function submitRename(customName?: string) {
  const r = currentRoom.value;
  const p = renameTarget.value;
  const targetName = (customName ?? renameVal.value).trim();
  if (!r || !p || !targetName) return;
  busyKey.value = `rename-${p.id}`;
  try {
    await api.rename(r.id, p.id, targetName);
    toast(`已将 #${p.id} 改名为 ${targetName}`, "success");
    renameTarget.value = null;
  } catch (e: any) {
    toast(e?.message || "改名失败", "error");
  } finally {
    busyKey.value = "";
  }
}

function openBan(targets: Player | Player[]) {
  const list = Array.isArray(targets) ? targets : [targets];
  if (!list.length) return;
  banTargets.value = list;
  banHours.value = 24;
  banReason.value = "";
  banScope.value = "room";
  banRooms.value = currentRoom.value ? [currentRoom.value.id] : [];
}

function setBanScope(scope: "room" | "global") {
  banScope.value = scope;
  const cur = currentRoom.value?.id;
  if (scope === "room") {
    banRooms.value = cur ? [cur] : [];
  } else {
    banRooms.value = rooms.value.filter((rm) => can("ban", rm.id)).map((rm) => rm.id);
  }
}

function toggleBanRoom(c: string) {
  if (banRooms.value.includes(c)) {
    banRooms.value = banRooms.value.filter((x) => x !== c);
  } else {
    banRooms.value = [...banRooms.value, c];
  }
  banScope.value = banRooms.value.length > 1 ? "global" : "room";
}

async function submitBan() {
  const r = currentRoom.value;
  const targets = banTargets.value;
  if (!r || !targets.length) return;
  const targetRooms = banRooms.value.length ? banRooms.value : [r.id];
  const ids = targets.map((t) => t.id);
  busyKey.value = `ban-${ids[0]}`;
  try {
    const res = await api.ban(r.id, ids.length === 1 ? ids[0] : ids, Number(banHours.value) || 24, targetRooms, {
      reason: banReason.value.trim(),
      merge_all: false,
      scope: banScope.value,
    });
    const label = targets.length === 1 ? targets[0].name : `${targets.length} 名玩家`;
    const scopeText =
      targetRooms.length === 1 ? roomDisplayName(targetRooms[0]) : `覆盖 ${targetRooms.length} 个房间`;
    toast(
      res.summary ||
        `已封禁 ${label}（${banHours.value >= 876000 ? "永久" : `${banHours.value}小时`}，${scopeText}）`,
      "success"
    );
    banTargets.value = [];
    selectedIds.value = [];
  } catch (e: any) {
    toast(e?.message || "封禁失败", "error");
  } finally {
    busyKey.value = "";
  }
}

// 批量操作（列表模式）
async function batchSwitchSide(alliance: 0 | 1) {
  const r = currentRoom.value;
  const list = selectedPlayers.value;
  if (!r || !list.length) return;
  busyKey.value = "batch-side";
  let okCount = 0;
  try {
    for (const p of list) {
      await api.switchSide(r.id, p.id, alliance);
      okCount += 1;
    }
    toast(`已将 ${okCount} 名玩家切换至${alliance === 0 ? "北约" : "华约"}`, "success");
    selectedIds.value = [];
  } catch (e: any) {
    toast(e?.message || "批量跳边部分失败", "error");
  } finally {
    busyKey.value = "";
  }
}

async function batchKick() {
  const r = currentRoom.value;
  const list = selectedPlayers.value;
  if (!r || !list.length) return;
  if (
    !(await askConfirm({
      title: "批量踢出玩家",
      message: `确定要将选中的 ${list.length} 名玩家全部踢出房间「${roomDisplayName(r.id)}」吗？`,
      confirmText: `踢出 ${list.length} 人`,
      danger: true,
    }))
  ) {
    return;
  }
  busyKey.value = "batch-kick";
  let okCount = 0;
  try {
    for (const p of list) {
      await api.kick(r.id, p.id);
      okCount += 1;
    }
    toast(`已从 ${roomDisplayName(r.id)} 批量踢出 ${okCount} 名玩家`, "success");
    selectedIds.value = [];
  } catch (e: any) {
    toast(e?.message || "批量踢出部分失败", "error");
  } finally {
    busyKey.value = "";
  }
}

// 离线操作（按欧根 ID）
function parseOfflineIds(): string[] {
  const raw = offlineIdsText.value
    .split(/[\s,;，；]+/)
    .map((s) => s.trim())
    .filter(Boolean);
  const bad = raw.filter((s) => !/^\d{1,20}$/.test(s));
  if (bad.length) {
    toast(`存在非法欧根 ID：${bad[0]}（必须是纯数字）`, "error");
    return [];
  }
  return Array.from(new Set(raw));
}

function getOfflineRooms(): string[] {
  const r = currentRoom.value;
  if (!r) return [];
  if (offlineScope.value === "global") {
    const all = rooms.value.filter((rm) => can("ban", rm.id)).map((rm) => rm.id);
    return all.length ? all : [r.id];
  }
  return [r.id];
}

async function doOfflineBan() {
  const r = currentRoom.value;
  const ids = parseOfflineIds();
  if (!r || !ids.length) return;
  const targetRooms = getOfflineRooms();
  busyKey.value = "offline-ban";
  try {
    const res = await api.ban(r.id, ids, Number(offlineHours.value) || 24, targetRooms, {
      reason: offlineReason.value.trim(),
      merge_all: false,
      scope: offlineScope.value,
    });
    const scopeText =
      targetRooms.length === 1 ? roomDisplayName(targetRooms[0]) : `覆盖 ${targetRooms.length} 个房间`;
    toast(res.summary || `已按 ID 封禁 ${ids.length} 个目标（${scopeText}）`, "success");
  } catch (e: any) {
    toast(e?.message || "按 ID 封禁失败", "error");
  } finally {
    busyKey.value = "";
  }
}

async function doOfflineUnban() {
  const r = currentRoom.value;
  const ids = parseOfflineIds();
  if (!r || !ids.length) return;
  const targetRooms = getOfflineRooms();
  busyKey.value = "offline-unban";
  try {
    const res = await api.unban(r.id, ids, targetRooms, {
      merge_all: false,
    });
    const scopeText =
      targetRooms.length === 1 ? roomDisplayName(targetRooms[0]) : `覆盖 ${targetRooms.length} 个房间`;
    toast(res.summary || `已按 ID 解封 ${ids.length} 个目标（${scopeText}）`, "success");
  } catch (e: any) {
    toast(e?.message || "按 ID 解封失败", "error");
  } finally {
    busyKey.value = "";
  }
}

async function doOfflineKick() {
  const r = currentRoom.value;
  const ids = parseOfflineIds();
  if (!r || !ids.length) return;
  busyKey.value = "offline-kick";
  try {
    for (const pid of ids) {
      await api.kick(r.id, pid);
    }
    toast(`已向 ${roomDisplayName(r.id)} 发送 ${ids.length} 条踢出指令`, "success");
  } catch (e: any) {
    toast(e?.message || "按 ID 踢出失败", "error");
  } finally {
    busyKey.value = "";
  }
}

async function doOfflineRename() {
  const r = currentRoom.value;
  const ids = parseOfflineIds();
  const nm = offlineRename.value.trim();
  if (!r || !ids.length) return;
  if (!nm) {
    toast("请输入目标昵称", "error");
    return;
  }
  busyKey.value = "offline-rename";
  try {
    for (const pid of ids) {
      await api.rename(r.id, pid, nm);
    }
    toast(`已向 ${roomDisplayName(r.id)} 发送 ${ids.length} 条改名指令`, "success");
  } catch (e: any) {
    toast(e?.message || "按 ID 改名失败", "error");
  } finally {
    busyKey.value = "";
  }
}

function slotNo(idx: number) {
  return String(idx + 1).padStart(2, "0");
}

function onDivisionImgError(ev: Event) {
  const el = ev.target as HTMLImageElement | null;
  if (handleImageError(ev)) {
    if (el) el.style.display = "";
    return;
  }
  if (el) el.style.display = "none";
}

function onDivisionImgLoad(ev: Event) {
  const el = ev.target as HTMLImageElement | null;
  if (el) el.style.display = "";
}

async function copyRoomPassword(pw: string) {
  await copyText(pw, "房间密码");
}

async function restartCurrentRoom() {
  const r = currentRoom.value;
  if (!r) return;
  const onlineWarn =
    r.players_online > 0
      ? `\n\n⚠ 当前房内有 ${r.players_online} 名玩家在线，重启将强制断开所有玩家连接！`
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
  busyKey.value = "restart-room";
  try {
    await api.restartRoom(r.id);
    toast(`已向 ${roomDisplayName(r.id)} 发送重启指令`, "success");
  } catch (e: any) {
    toast(e?.message || "重启房间失败", "error");
  } finally {
    busyKey.value = "";
  }
}

function onModalKeydown(e: KeyboardEvent) {
  if (e.key !== "Escape" || confirmDialog.value) return;
  if (renameTarget.value) renameTarget.value = null;
  else if (banTargets.value.length) banTargets.value = [];
}

onMounted(() => {
  document.addEventListener("keydown", onModalKeydown);
});

onUnmounted(() => {
  document.removeEventListener("keydown", onModalKeydown);
});
</script>

<template>
  <div v-if="currentRoom" class="space-y-4">
    <!-- 顶部统一房间身份头（1:1 样稿 .room-hero-bar） -->
    <section class="surface-card room-hero-bar" aria-label="当前房间状态">
      <div class="room-hero-top">
        <div class="flex items-center gap-3 flex-wrap min-w-0 flex-1">
          <div class="min-w-[240px] max-w-[330px] flex-initial">
            <label class="sr-only" for="room-hero-selector">切换当前房间</label>
            <select
              id="room-hero-selector"
              :value="currentRoom.id"
              class="field-select"
              @change="onSwitchRoomSelect"
            >
              <option v-for="r in sortedRooms" :key="r.id" :value="r.id">
                [{{ r.site }}] {{ roomDisplayName(r.id) }} ({{ r.players_online }}/{{ r.players_max || 20 }})
              </option>
            </select>
          </div>

          <div class="min-w-0">
            <div class="flex items-center gap-2 flex-wrap">
              <span class="status-tag is-neutral mono">{{ currentRoom.site }}</span>
              <span v-if="!currentRoom.running" class="status-tag is-neutral">
                <span class="status-dot is-neutral" />已停止
              </span>
              <span v-else-if="currentRoom.launching" class="countdown-badge">
                <Clock class="w-3.5 h-3.5" />倒计时发车
              </span>
              <span v-else-if="currentRoom.phase_key === 'playing'" class="status-tag is-ok">
                <span class="status-dot is-ok" />{{ currentRoom.phase || "战斗中" }}
              </span>
              <span v-else class="status-tag is-neutral">
                <span class="status-dot is-ok" />{{ currentRoom.phase || "等待大厅" }}
              </span>
              <span v-if="currentRoomPassword" class="status-tag is-neutral">
                <Lock class="w-3 h-3" />已设房密
              </span>
            </div>
            <h1 class="section-heading mt-1.5 !text-[18px] truncate" :title="currentRoom.id">
              {{ roomDisplayName(currentRoom.id) }}
            </h1>
            <div class="section-sub mt-0.5 flex items-center gap-1.5 flex-wrap">
              <MapIcon class="w-3.5 h-3.5 shrink-0" />
              <span>{{ formatMapTitle(maps[currentRoom.map] || currentRoom.map, currentRoom.map) }}</span>
              <span>·</span>
              <span class="mono">{{ currentRoom.container }}</span>
            </div>
          </div>
        </div>

        <div class="flex items-center gap-2 flex-wrap">
          <button
            v-if="currentRoomPassword"
            type="button"
            class="btn"
            title="点击复制当前房间密码"
            @click="copyRoomPassword(currentRoomPassword)"
          >
            <Copy class="w-3.5 h-3.5" />复制密码
          </button>
          <button
            v-if="can('room_ops', currentRoom.id)"
            type="button"
            :disabled="busyKey === 'restart-room'"
            class="btn btn-danger"
            title="重启当前房间容器（改动地图池或房间卡死时使用）"
            @click="restartCurrentRoom"
          >
            <RotateCcw class="w-3.5 h-3.5" :class="busyKey === 'restart-room' ? 'animate-spin' : ''" />
            <span>重启房间</span>
          </button>
        </div>
      </div>

      <div class="room-hero-bottom">
        <div class="flex items-center gap-3.5 flex-wrap text-[13px]">
          <span class="tabular-nums">
            在线 <strong>{{ currentRoom.players_online }}</strong> / {{ currentRoom.players_max || 20 }}
          </span>
          <span class="status-tag is-neutral tabular-nums">
            <Eye class="w-3.5 h-3.5" />观战 {{ currentRoom.observers_count || 0 }}
          </span>
          <span class="tabular-nums font-semibold text-[var(--nato)]">
            NATO {{ natoStats.count }}
            <template v-if="natoStats.avgLevel != null">（均 Lv.{{ natoStats.avgLevel }}）</template>
          </span>
          <span class="tabular-nums font-semibold text-[var(--pact)]">
            PACT {{ pactStats.count }}
            <template v-if="pactStats.avgLevel != null">（均 Lv.{{ pactStats.avgLevel }}）</template>
          </span>
          <span v-if="levelDiff !== null" class="status-tag is-neutral tabular-nums">
            {{
              levelDiff === 0
                ? "等级均势"
                : levelDiff > 0
                ? `蓝方均等级 +${levelDiff}`
                : `红方均等级 +${Math.abs(levelDiff)}`
            }}
          </span>
        </div>

        <div class="w-[220px] max-w-full">
          <div class="balance-bar" aria-label="NATO 与 PACT 均等级天平">
            <div class="balance-nato" :style="{ width: `${natoBarPct}%` }" />
            <div class="balance-pact" :style="{ width: `${100 - natoBarPct}%` }" />
          </div>
        </div>
      </div>
    </section>

    <!-- 全宽单排 Apple 分段控制台（阵营玩家 / 离线操作 / 地图池 / 实时参数 / 永久配置 / 卡组禁限 / RCON / 封禁名单） -->
    <div class="overflow-x-auto pb-0.5">
      <div class="segmented-track min-w-max" role="tablist" aria-label="房间控制分段">
        <button
          v-for="tab in roomSectionTabs"
          :key="tab.key"
          type="button"
          role="tab"
          :aria-selected="activeRoomSection === tab.key"
          class="segmented-item"
          :class="activeRoomSection === tab.key ? 'segmented-item-active' : ''"
          @click="activeRoomSection = tab.key"
        >
          <Users v-if="tab.key === 'players'" class="w-3.5 h-3.5" />
          <UserCog v-else-if="tab.key === 'offline'" class="w-3.5 h-3.5" />
          <MapIcon v-else-if="tab.key === 'maps'" class="w-3.5 h-3.5" />
          <Sliders v-else-if="tab.key === 'settings'" class="w-3.5 h-3.5" />
          <FileText v-else-if="tab.key === 'variables'" class="w-3.5 h-3.5" />
          <ShieldCheck v-else-if="tab.key === 'guard'" class="w-3.5 h-3.5" />
          <Terminal v-else-if="tab.key === 'rcon'" class="w-3.5 h-3.5" />
          <ShieldAlert v-else-if="tab.key === 'bans'" class="w-3.5 h-3.5" />
          <span>{{ tab.label }}</span>
        </button>
      </div>
    </div>

    <!-- 1. 阵营玩家（1:1 样稿 .faction-columns + .player-slot + 清晰文字操作按钮） -->
    <div v-if="activeRoomSection === 'players'" class="space-y-4">
      <div class="toolbar-row !mb-0">
        <div class="toolbar-group">
          <div class="segmented-track">
            <button
              type="button"
              class="segmented-item"
              :class="viewMode === 'coalition' ? 'segmented-item-active' : ''"
              @click="viewMode = 'coalition'"
            >
              <Columns2 class="w-3.5 h-3.5" />阵营双列
            </button>
            <button
              type="button"
              class="segmented-item"
              :class="viewMode === 'table' ? 'segmented-item-active' : ''"
              @click="viewMode = 'table'"
            >
              <List class="w-3.5 h-3.5" />全员列表
            </button>
          </div>

          <button
            v-if="viewMode === 'coalition'"
            type="button"
            class="btn btn-sm"
            :class="hideEmpty ? 'btn-nato' : 'btn-subtle'"
            @click="hideEmpty = !hideEmpty"
          >
            <EyeOff class="w-3.5 h-3.5" />
            {{ hideEmpty ? "已隐藏空槽" : "隐藏空槽" }}
          </button>
        </div>

        <div class="flex items-center gap-2 min-w-[240px] flex-initial max-w-[340px]">
          <span v-if="search.trim()" class="mono text-xs text-[var(--accent-text)] shrink-0">
            {{ filteredPlayers.length }}/{{ currentRoom.players.length }}
          </span>
          <div class="relative flex-1">
            <Search class="w-3.5 h-3.5 text-[var(--ink-3)] absolute left-3 top-1/2 -translate-y-1/2" />
            <input
              v-model="search"
              type="search"
              placeholder="搜玩家 / 原名 / ID / 师名…"
              class="field-input pl-9 pr-8"
            />
            <button
              v-if="search"
              type="button"
              aria-label="清空搜索"
              class="absolute right-2.5 top-1/2 -translate-y-1/2 text-[var(--ink-3)] hover:text-[var(--ink)] cursor-pointer"
              @click="search = ''"
            >
              <X class="w-3.5 h-3.5" />
            </button>
          </div>
        </div>
      </div>

      <!-- 阵营双列视图（1:1 .faction-columns / .faction-panel / .player-slot） -->
      <template v-if="viewMode === 'coalition'">
        <div class="faction-columns">
          <!-- 北约 NATO -->
          <section class="surface-card faction-panel faction-panel--nato">
            <div class="faction-header">
              <div class="flex items-center gap-2">
                <h2 class="section-heading text-[var(--nato)]">北约联军 NATO</h2>
                <span class="status-tag is-nato mono">{{ natoStats.count }}/{{ slotsPerSide }}</span>
              </div>
              <span class="section-sub mono text-xs">
                就绪 {{ natoStats.readyCount }}
                <template v-if="natoStats.avgLevel != null"> · 均 Lv.{{ natoStats.avgLevel }}</template>
              </span>
            </div>

            <template v-for="(p, idx) in natoSlots" :key="p ? p.id : `nato-empty-${idx}`">
              <div
                v-if="p"
                class="player-slot"
                :class="(p.hits || 0) > 0 ? 'is-flagged' : ''"
              >
                <div class="player-slot-main">
                  <span class="mono text-[11.5px] text-[var(--ink-3)] min-w-[22px]">#{{ slotNo(idx) }}</span>
                  <SteamAvatar :steam-id="p.steam_id" :name="p.name" :coalition="p.coalition" size="md" />
                  <img
                    v-if="!textOnly && p.division"
                    :src="`${effectiveImageBaseUrl}/images/divisions/${p.division}.webp?v=${encodeURIComponent(dataVersion)}`"
                    alt=""
                    class="w-8 h-8 rounded-lg bg-[var(--bg-surface)] object-contain shrink-0 border border-[var(--border)]"
                    @load="onDivisionImgLoad"
                    @error="onDivisionImgError"
                  />
                  <div class="min-w-0 flex-1">
                    <div class="flex items-center gap-1.5 flex-wrap">
                      <span
                        class="status-dot"
                        :class="p.ready ? 'is-ok' : 'is-neutral'"
                        :title="p.ready ? '已准备' : '未准备'"
                      />
                      <strong class="text-[13.5px] text-[var(--ink)] truncate">{{ p.name }}</strong>
                      <span
                        v-if="p.original_name && p.original_name !== p.name"
                        class="status-tag is-neutral"
                        :title="`原始名称：${p.original_name}`"
                      >
                        原名: {{ p.original_name }}
                      </span>
                      <span v-if="(p.hits || 0) > 0" class="status-tag is-danger">
                        禁卡×{{ p.hits }}
                      </span>
                      <button
                        v-if="playerPinMap.has(p.id)"
                        type="button"
                        class="inline-flex items-center justify-center rounded px-1 py-0.5 cursor-pointer border-0"
                        :class="
                          playerPinMap.get(p.id)?.some((x) => x.conflict_alliance)
                            ? 'bg-[var(--pact-soft)] text-[var(--pact)]'
                            : 'bg-[var(--nato-soft)] text-[var(--nato)]'
                        "
                        :title="pinBadgeTitle(p.id)"
                        @click="emit('open-deck', { room: currentRoom.id, player: p })"
                      >
                        <Lock class="w-3 h-3" />
                      </button>
                    </div>
                    <div class="flex items-center gap-2 flex-wrap mt-1 text-xs text-[var(--ink-2)]">
                      <button
                        type="button"
                        class="mono hover:text-[var(--ink)] cursor-pointer inline-flex items-center gap-0.5 bg-transparent border-0 p-0"
                        title="点击复制欧根 ID"
                        @click="copyText(p.id, '欧根 ID')"
                      >
                        EugNet #{{ p.id }}
                      </button>
                      <button
                        v-if="p.steam_id"
                        type="button"
                        class="mono text-[11px] text-[var(--ink-3)] hover:text-[var(--ink)] cursor-pointer bg-transparent border-0 p-0"
                        :title="`点击复制 SteamID: ${p.steam_id}`"
                        @click="copyText(p.steam_id, 'SteamID')"
                      >
                        Steam: {{ p.steam_id.slice(-6) }}
                      </button>
                      <span class="tabular-nums font-medium">Lv.{{ p.level ?? "—" }}</span>
                      <button
                        type="button"
                        class="btn btn-sm player-div-btn btn-nato"
                        @click="emit('open-deck', { room: currentRoom.id, player: p })"
                      >
                        {{ p.division ? divNameMap[p.division] || `师 #${p.division}` : "未选师" }}
                      </button>
                    </div>
                  </div>
                </div>

                <div class="player-slot-actions">
                  <button
                    type="button"
                    class="btn btn-sm"
                    title="打开军事图鉴卡组查看或实时编辑"
                    @click="emit('open-deck', { room: currentRoom.id, player: p })"
                  >
                    <Layers class="w-3.5 h-3.5" />卡组
                  </button>
                  <button
                    v-if="can('moderate', currentRoom.id)"
                    type="button"
                    :disabled="busyKey === `side-${p.id}`"
                    class="btn btn-sm"
                    title="一键调换至华约"
                    @click="doSwitchSide(p)"
                  >
                    <ArrowLeftRight class="w-3.5 h-3.5" />跳边
                  </button>
                  <button
                    v-if="canLockAlliance()"
                    type="button"
                    :disabled="busyKey === `alliance-${p.id}`"
                    class="btn btn-sm"
                    :class="hasAllianceLock(p.id) ? 'btn-nato' : 'btn-subtle text-[var(--ink-3)]'"
                    :title="
                      hasAllianceLock(p.id)
                        ? '已锁定当前阵营，点击一键解锁'
                        : '锁定当前阵营（防大厅切边，本局结束自动解锁）'
                    "
                    @click="toggleAllianceLock(p)"
                  >
                    <Lock v-if="hasAllianceLock(p.id)" class="w-3.5 h-3.5" />
                    <LockOpen v-else class="w-3.5 h-3.5" />
                    <span v-if="hasAllianceLock(p.id)">已锁</span>
                  </button>
                  <button
                    v-if="can('moderate', currentRoom.id)"
                    type="button"
                    class="btn btn-sm"
                    title="修改昵称或还原原名"
                    @click="openRename(p)"
                  >
                    <Edit3 class="w-3.5 h-3.5" />改名
                  </button>
                  <button
                    v-if="can('moderate', currentRoom.id)"
                    type="button"
                    :disabled="busyKey === `kick-${p.id}`"
                    class="btn btn-sm btn-danger"
                    title="踢出房间"
                    @click="doKick(p)"
                  >
                    <UserMinus class="w-3.5 h-3.5" />踢出
                  </button>
                  <button
                    v-if="can('ban', currentRoom.id)"
                    type="button"
                    class="btn btn-sm btn-danger"
                    title="封禁并踢出"
                    @click="openBan(p)"
                  >
                    <Ban class="w-3.5 h-3.5" />封禁
                  </button>
                </div>
              </div>

              <div v-else class="player-slot opacity-55 border-dashed">
                <span class="mono text-xs text-[var(--ink-3)]">#{{ slotNo(idx) }} · 空槽位（等待玩家加入）</span>
              </div>
            </template>
          </section>

          <!-- 华约 PACT -->
          <section class="surface-card faction-panel faction-panel--pact">
            <div class="faction-header">
              <div class="flex items-center gap-2">
                <h2 class="section-heading text-[var(--pact)]">华约部队 PACT</h2>
                <span class="status-tag is-pact mono">{{ pactStats.count }}/{{ slotsPerSide }}</span>
              </div>
              <span class="section-sub mono text-xs">
                就绪 {{ pactStats.readyCount }}
                <template v-if="pactStats.avgLevel != null"> · 均 Lv.{{ pactStats.avgLevel }}</template>
              </span>
            </div>

            <template v-for="(p, idx) in pactSlots" :key="p ? p.id : `pact-empty-${idx}`">
              <div
                v-if="p"
                class="player-slot"
                :class="(p.hits || 0) > 0 ? 'is-flagged' : ''"
              >
                <div class="player-slot-main">
                  <span class="mono text-[11.5px] text-[var(--ink-3)] min-w-[22px]">#{{ slotNo(idx) }}</span>
                  <SteamAvatar :steam-id="p.steam_id" :name="p.name" :coalition="p.coalition" size="md" />
                  <img
                    v-if="!textOnly && p.division"
                    :src="`${effectiveImageBaseUrl}/images/divisions/${p.division}.webp?v=${encodeURIComponent(dataVersion)}`"
                    alt=""
                    class="w-8 h-8 rounded-lg bg-[var(--bg-surface)] object-contain shrink-0 border border-[var(--border)]"
                    @load="onDivisionImgLoad"
                    @error="onDivisionImgError"
                  />
                  <div class="min-w-0 flex-1">
                    <div class="flex items-center gap-1.5 flex-wrap">
                      <span
                        class="status-dot"
                        :class="p.ready ? 'is-ok' : 'is-neutral'"
                        :title="p.ready ? '已准备' : '未准备'"
                      />
                      <strong class="text-[13.5px] text-[var(--ink)] truncate">{{ p.name }}</strong>
                      <span
                        v-if="p.original_name && p.original_name !== p.name"
                        class="status-tag is-neutral"
                        :title="`原始名称：${p.original_name}`"
                      >
                        原名: {{ p.original_name }}
                      </span>
                      <span v-if="(p.hits || 0) > 0" class="status-tag is-danger">
                        禁卡×{{ p.hits }}
                      </span>
                      <button
                        v-if="playerPinMap.has(p.id)"
                        type="button"
                        class="inline-flex items-center justify-center rounded px-1 py-0.5 cursor-pointer border-0"
                        :class="
                          playerPinMap.get(p.id)?.some((x) => x.conflict_alliance)
                            ? 'bg-[var(--pact-soft)] text-[var(--pact)]'
                            : 'bg-[var(--nato-soft)] text-[var(--nato)]'
                        "
                        :title="pinBadgeTitle(p.id)"
                        @click="emit('open-deck', { room: currentRoom.id, player: p })"
                      >
                        <Lock class="w-3 h-3" />
                      </button>
                    </div>
                    <div class="flex items-center gap-2 flex-wrap mt-1 text-xs text-[var(--ink-2)]">
                      <button
                        type="button"
                        class="mono hover:text-[var(--ink)] cursor-pointer inline-flex items-center gap-0.5 bg-transparent border-0 p-0"
                        title="点击复制欧根 ID"
                        @click="copyText(p.id, '欧根 ID')"
                      >
                        EugNet #{{ p.id }}
                      </button>
                      <button
                        v-if="p.steam_id"
                        type="button"
                        class="mono text-[11px] text-[var(--ink-3)] hover:text-[var(--ink)] cursor-pointer bg-transparent border-0 p-0"
                        :title="`点击复制 SteamID: ${p.steam_id}`"
                        @click="copyText(p.steam_id, 'SteamID')"
                      >
                        Steam: {{ p.steam_id.slice(-6) }}
                      </button>
                      <span class="tabular-nums font-medium">Lv.{{ p.level ?? "—" }}</span>
                      <button
                        type="button"
                        class="btn btn-sm player-div-btn btn-pact"
                        @click="emit('open-deck', { room: currentRoom.id, player: p })"
                      >
                        {{ p.division ? divNameMap[p.division] || `师 #${p.division}` : "未选师" }}
                      </button>
                    </div>
                  </div>
                </div>

                <div class="player-slot-actions">
                  <button
                    type="button"
                    class="btn btn-sm"
                    title="打开军事图鉴卡组查看或实时编辑"
                    @click="emit('open-deck', { room: currentRoom.id, player: p })"
                  >
                    <Layers class="w-3.5 h-3.5" />卡组
                  </button>
                  <button
                    v-if="can('moderate', currentRoom.id)"
                    type="button"
                    :disabled="busyKey === `side-${p.id}`"
                    class="btn btn-sm"
                    title="一键调换至北约"
                    @click="doSwitchSide(p)"
                  >
                    <ArrowLeftRight class="w-3.5 h-3.5" />跳边
                  </button>
                  <button
                    v-if="canLockAlliance()"
                    type="button"
                    :disabled="busyKey === `alliance-${p.id}`"
                    class="btn btn-sm"
                    :class="hasAllianceLock(p.id) ? 'btn-pact' : 'btn-subtle text-[var(--ink-3)]'"
                    :title="
                      hasAllianceLock(p.id)
                        ? '已锁定当前阵营，点击一键解锁'
                        : '锁定当前阵营（防大厅切边，本局结束自动解锁）'
                    "
                    @click="toggleAllianceLock(p)"
                  >
                    <Lock v-if="hasAllianceLock(p.id)" class="w-3.5 h-3.5" />
                    <LockOpen v-else class="w-3.5 h-3.5" />
                    <span v-if="hasAllianceLock(p.id)">已锁</span>
                  </button>
                  <button
                    v-if="can('moderate', currentRoom.id)"
                    type="button"
                    class="btn btn-sm"
                    title="修改昵称或还原原名"
                    @click="openRename(p)"
                  >
                    <Edit3 class="w-3.5 h-3.5" />改名
                  </button>
                  <button
                    v-if="can('moderate', currentRoom.id)"
                    type="button"
                    :disabled="busyKey === `kick-${p.id}`"
                    class="btn btn-sm btn-danger"
                    title="踢出房间"
                    @click="doKick(p)"
                  >
                    <UserMinus class="w-3.5 h-3.5" />踢出
                  </button>
                  <button
                    v-if="can('ban', currentRoom.id)"
                    type="button"
                    class="btn btn-sm btn-danger"
                    title="封禁并踢出"
                    @click="openBan(p)"
                  >
                    <Ban class="w-3.5 h-3.5" />封禁
                  </button>
                </div>
              </div>

              <div v-else class="player-slot opacity-55 border-dashed">
                <span class="mono text-xs text-[var(--ink-3)]">#{{ slotNo(idx) }} · 空槽位（等待玩家加入）</span>
              </div>
            </template>
          </section>
        </div>

        <!-- 未分边玩家 -->
        <div v-if="unassignedPlayers.length" class="surface-card rounded-2xl p-4 space-y-2.5">
          <div class="text-xs font-medium text-[var(--ink-2)]">未分边 / 观战玩家（{{ unassignedPlayers.length }}）</div>
          <div class="grid grid-cols-1 md:grid-cols-2 gap-2.5">
            <div
              v-for="p in unassignedPlayers"
              :key="p.id"
              class="rounded-xl bg-[var(--bg-subtle)] px-3.5 py-2.5 flex items-center justify-between text-xs"
            >
              <div>
                <span class="font-medium text-[var(--ink)]">{{ p.name }}</span>
                <span class="font-mono text-[11px] text-[var(--ink-3)] ml-2">#{{ p.id }}</span>
              </div>
              <button
                type="button"
                class="rounded-lg bg-[var(--cta-bg)] text-[var(--cta-fg)] px-3 py-1 text-xs font-medium cursor-pointer"
                @click="emit('open-deck', { room: currentRoom.id, player: p })"
              >
                卡组
              </button>
            </div>
          </div>
        </div>
      </template>

      <!-- ========== 2. 全员列表模式 ========== -->
      <div v-else class="space-y-3">
        <!-- 多选批量操作栏 -->
        <div
          v-if="selectedIds.length && (can('moderate', currentRoom.id) || can('ban', currentRoom.id))"
          class="surface-card rounded-2xl px-4 py-2.5 flex flex-wrap items-center justify-between gap-2 text-xs"
        >
          <span class="font-semibold text-[var(--ink)]">已选 {{ selectedIds.length }} 名玩家</span>
          <div class="flex items-center gap-2 flex-wrap">
            <button
              v-if="can('moderate', currentRoom.id)"
              type="button"
              :disabled="busyKey === 'batch-side'"
              class="rounded-lg bg-[var(--nato-soft)] px-2.5 py-1 text-[var(--nato)] font-medium cursor-pointer"
              @click="batchSwitchSide(0)"
            >
              批量转北约
            </button>
            <button
              v-if="can('moderate', currentRoom.id)"
              type="button"
              :disabled="busyKey === 'batch-side'"
              class="rounded-lg bg-[var(--pact-soft)] px-2.5 py-1 text-[var(--pact)] font-medium cursor-pointer"
              @click="batchSwitchSide(1)"
            >
              批量转华约
            </button>
            <button
              v-if="can('moderate', currentRoom.id)"
              type="button"
              :disabled="busyKey === 'batch-kick'"
              class="rounded-lg bg-[var(--warn-soft)] px-2.5 py-1 text-[var(--warn)] font-medium cursor-pointer"
              @click="batchKick"
            >
              批量踢出
            </button>
            <button
              v-if="can('ban', currentRoom.id)"
              type="button"
              class="rounded-lg bg-[var(--pact)] px-2.5 py-1 text-white font-semibold cursor-pointer"
              @click="openBan(selectedPlayers)"
            >
              批量封禁
            </button>
            <button
              type="button"
              class="surface-control rounded-lg px-2.5 py-1 text-[var(--ink-2)] cursor-pointer"
              @click="selectedIds = []"
            >
              清空
            </button>
          </div>
        </div>

        <div class="surface-card rounded-2xl overflow-hidden">
          <div class="overflow-x-auto">
            <table class="w-full text-left text-xs">
              <thead class="bg-[var(--bg-subtle)] text-[var(--ink-2)] border-b border-[var(--border)]">
                <tr>
                  <th class="pl-4 pr-2 py-3 w-8">
                    <input
                      type="checkbox"
                      :checked="allFilteredSelected"
                      class="rounded cursor-pointer"
                      @change="toggleSelectAll"
                    />
                  </th>
                  <th class="px-3 py-3 font-medium">玩家 / ID / SteamID</th>
                  <th class="px-3 py-3 font-medium">阵营</th>
                  <th class="px-3 py-3 font-medium">游戏等级</th>
                  <th class="px-3 py-3 font-medium">师 / 状态</th>
                  <th class="px-4 py-3 font-medium text-right">操作</th>
                </tr>
              </thead>
              <tbody class="divide-y divide-[var(--border)]">
                <tr v-for="p in filteredPlayers" :key="p.id || p.name" class="hover:bg-[var(--bg-hover)] transition">
                  <td class="pl-4 pr-2 py-3">
                    <input
                      type="checkbox"
                      :checked="selectedIds.includes(p.id)"
                      class="rounded cursor-pointer"
                      @change="toggleSelectOne(p.id)"
                    />
                  </td>
                  <td class="px-3 py-3">
                    <div class="flex items-center gap-2.5">
                      <SteamAvatar :steam-id="p.steam_id" :name="p.name" :coalition="p.coalition" size="sm" />
                      <div class="min-w-0">
                        <div class="flex items-center gap-1.5 flex-wrap">
                          <span class="font-medium text-sm text-[var(--ink)]">{{ p.name }}</span>
                          <button
                            v-if="playerPinMap.has(p.id)"
                            type="button"
                            class="inline-flex items-center justify-center rounded px-1 py-0.5 cursor-pointer border-0"
                            :class="
                              playerPinMap.get(p.id)?.some((x) => x.conflict_alliance)
                                ? 'bg-[var(--pact-soft)] text-[var(--pact)]'
                                : 'bg-[var(--nato-soft)] text-[var(--nato)]'
                            "
                            :title="pinBadgeTitle(p.id)"
                            @click="emit('open-deck', { room: currentRoom.id, player: p })"
                          >
                            <Lock class="w-3 h-3" />
                          </button>
                          <span
                            v-if="p.original_name && p.original_name !== p.name"
                            class="px-1.5 py-0.5 rounded bg-[var(--bg-subtle)] text-[10px] text-[var(--ink-3)]"
                          >
                            原: {{ p.original_name }}
                          </span>
                        </div>
                        <div class="flex items-center gap-2 font-mono text-[11px] text-[var(--ink-3)] mt-0.5">
                          <button
                            type="button"
                            class="hover:text-[var(--ink)] cursor-pointer inline-flex items-center gap-0.5"
                            title="点击复制欧根 ID"
                            @click="copyText(p.id, '欧根 ID')"
                          >
                            <Copy class="w-2.5 h-2.5" />{{ p.id }}
                          </button>
                          <button
                            v-if="p.steam_id"
                            type="button"
                            class="hover:text-[var(--ink)] cursor-pointer inline-flex items-center gap-0.5"
                            title="点击复制 SteamID"
                            @click="copyText(p.steam_id, 'SteamID')"
                          >
                            Steam: {{ p.steam_id }}
                          </button>
                        </div>
                      </div>
                    </div>
                  </td>
                  <td class="px-3 py-3">
                    <span
                      class="inline-flex items-center rounded-md px-2 py-0.5 text-[11px] font-medium"
                      :class="
                        p.coalition === 0
                          ? 'bg-[var(--nato-soft)] text-[var(--nato)]'
                          : p.coalition === 1
                          ? 'bg-[var(--pact-soft)] text-[var(--pact)]'
                          : 'bg-[var(--bg-subtle)] text-[var(--ink-2)]'
                      "
                    >
                      {{ p.coalition === 0 ? "北约 NATO" : p.coalition === 1 ? "华约 PACT" : "未分边" }}
                    </span>
                  </td>
                  <td class="px-3 py-3 font-mono tabular-nums">
                    <span class="text-[var(--ink)] font-semibold">Lv.{{ p.level ?? "—" }}</span>
                  </td>
                  <td class="px-3 py-3">
                    <div class="flex items-center gap-2">
                      <span class="text-[var(--ink-2)] truncate max-w-[180px]">
                        {{ p.division ? divNameMap[p.division] || `师 #${p.division}` : "未选师" }}
                      </span>
                      <span v-if="p.ready" class="text-[11px] font-medium text-[var(--ok)]">就绪</span>
                      <span v-if="(p.hits || 0) > 0" class="px-1.5 py-0.5 rounded bg-[var(--pact)] text-[10px] font-medium text-white">
                        禁卡 ×{{ p.hits }}
                      </span>
                    </div>
                  </td>
                  <td class="px-4 py-3">
                    <div class="flex items-center justify-end gap-1.5 flex-wrap">
                      <button
                        type="button"
                        class="surface-control inline-flex items-center gap-1 rounded-lg hover:bg-[var(--cta-bg)] hover:text-[var(--cta-fg)] px-2.5 py-1 text-xs font-medium text-[var(--ink)] cursor-pointer transition"
                        @click="emit('open-deck', { room: currentRoom.id, player: p })"
                      >
                        <Layers class="w-3.5 h-3.5" />卡组
                      </button>
                      <button
                        v-if="can('moderate', currentRoom.id)"
                        type="button"
                        class="surface-control rounded-lg px-2 py-1 text-xs text-[var(--ink-2)] hover:text-[var(--ink)] cursor-pointer"
                        @click="doSwitchSide(p)"
                      >
                        跳边
                      </button>
                      <button
                        v-if="canLockAlliance()"
                        type="button"
                        :disabled="busyKey === `alliance-${p.id}`"
                        class="btn btn-sm"
                        :class="
                          hasAllianceLock(p.id)
                            ? p.coalition === 0
                              ? 'btn-nato'
                              : 'btn-pact'
                            : 'btn-subtle text-[var(--ink-3)]'
                        "
                        :title="
                          hasAllianceLock(p.id)
                            ? '已锁定当前阵营，点击一键解锁'
                            : '锁定当前阵营（防大厅切边，本局结束自动解锁）'
                        "
                        @click="toggleAllianceLock(p)"
                      >
                        <Lock v-if="hasAllianceLock(p.id)" class="w-3.5 h-3.5" />
                        <LockOpen v-else class="w-3.5 h-3.5" />
                        <span v-if="hasAllianceLock(p.id)">已锁</span>
                      </button>
                      <button
                        v-if="can('moderate', currentRoom.id)"
                        type="button"
                        class="surface-control rounded-lg px-2 py-1 text-xs text-[var(--ink-2)] hover:text-[var(--ink)] cursor-pointer"
                        @click="openRename(p)"
                      >
                        改名
                      </button>
                      <button
                        v-if="can('moderate', currentRoom.id)"
                        type="button"
                        class="rounded-lg bg-[var(--warn-soft)] px-2 py-1 text-xs text-[var(--warn)] cursor-pointer"
                        @click="doKick(p)"
                      >
                        踢出
                      </button>
                      <button
                        v-if="can('ban', currentRoom.id)"
                        type="button"
                        class="rounded-lg bg-[var(--pact-soft)] px-2 py-1 text-xs text-[var(--pact)] cursor-pointer"
                        @click="openBan(p)"
                      >
                        封禁
                      </button>
                    </div>
                  </td>
                </tr>
                <tr v-if="!filteredPlayers.length">
                  <td colspan="6" class="px-4 py-12 text-center text-[var(--ink-3)]">当前房间暂无在线玩家</td>
                </tr>
              </tbody>
            </table>
          </div>
        </div>
      </div>
    </div>

    <!-- 同级视图：按欧根 ID 离线批量操作 -->
    <section v-else-if="activeRoomSection === 'offline'" class="surface-card rounded-2xl p-5 sm:p-6 space-y-4 text-xs">
      <div class="flex flex-wrap items-center justify-between gap-2">
        <div>
          <h2 class="text-sm font-semibold text-[var(--ink)]">按欧根 ID 批量离线 / 在线操作</h2>
          <p class="text-xs text-[var(--ink-3)] mt-0.5">
            封禁与解封支持离线落盘；踢出与改名仅对当前在房内玩家生效
          </p>
        </div>
        <div class="segmented-track inline-flex items-center gap-0.5">
          <button
            type="button"
            class="segmented-item px-3 py-1.5 cursor-pointer"
            :class="offlineScope === 'room' ? 'segmented-item-active' : ''"
            @click="offlineScope = 'room'"
          >
            仅当前房
          </button>
          <button
            type="button"
            class="segmented-item px-3 py-1.5 cursor-pointer"
            :class="offlineScope === 'global' ? 'segmented-item-active !text-[var(--pact)]' : ''"
            @click="offlineScope = 'global'"
          >
            全服全部房
          </button>
        </div>
      </div>
      <div class="grid grid-cols-1 md:grid-cols-3 gap-3">
        <input
          v-model="offlineIdsText"
          type="text"
          placeholder="输入一个或多个欧根 ID（空格/逗号分隔）"
          class="surface-control md:col-span-2 rounded-xl px-3.5 py-2 font-mono text-[var(--ink)] placeholder-[var(--ink-3)] focus:outline-none"
        />
        <div class="flex items-center gap-2">
          <input
            v-model.number="offlineHours"
            type="number"
            min="1"
            max="876000"
            class="surface-control w-24 rounded-xl px-3 py-2 font-mono text-[var(--ink)] focus:outline-none"
          />
          <span class="text-[var(--ink-3)] shrink-0">小时</span>
          <button
            type="button"
            class="surface-control rounded-xl px-2.5 py-2 text-xs text-[var(--ink-2)] hover:text-[var(--ink)] cursor-pointer shrink-0"
            @click="offlineHours = 876000"
          >
            永久
          </button>
        </div>
      </div>
      <div class="grid grid-cols-1 md:grid-cols-2 gap-3">
        <input
          v-model="offlineReason"
          type="text"
          maxlength="200"
          placeholder="封禁理由（选填，仅记网页账本）"
          class="surface-control rounded-xl px-3.5 py-2 text-[var(--ink)] placeholder-[var(--ink-3)] focus:outline-none"
        />
        <input
          v-model="offlineRename"
          type="text"
          maxlength="40"
          placeholder="目标昵称（仅改名用，玩家需当前在房内）"
          class="surface-control rounded-xl px-3.5 py-2 text-[var(--ink)] placeholder-[var(--ink-3)] focus:outline-none"
        />
      </div>
      <div class="flex flex-wrap items-center gap-2.5 pt-1">
        <button
          v-if="can('ban', currentRoom.id)"
          type="button"
          :disabled="busyKey === 'offline-ban'"
          class="btn-tactile rounded-xl bg-[var(--pact)] hover:opacity-90 px-4 py-2 font-semibold text-white cursor-pointer disabled:opacity-40"
          @click="doOfflineBan"
        >
          按 ID 封禁（支持离线）
        </button>
        <button
          v-if="can('ban', currentRoom.id)"
          type="button"
          :disabled="busyKey === 'offline-unban'"
          class="btn-tactile rounded-xl bg-[var(--ok-soft)] px-4 py-2 font-medium text-[var(--ok)] cursor-pointer disabled:opacity-40"
          @click="doOfflineUnban"
        >
          按 ID 解封（支持离线）
        </button>
        <button
          v-if="can('moderate', currentRoom.id)"
          type="button"
          :disabled="busyKey === 'offline-rename'"
          class="btn-tactile surface-control rounded-xl px-4 py-2 text-[var(--ink)] cursor-pointer disabled:opacity-40"
          @click="doOfflineRename"
        >
          按 ID 改名
        </button>
        <button
          v-if="can('moderate', currentRoom.id)"
          type="button"
          :disabled="busyKey === 'offline-kick'"
          class="btn-tactile rounded-xl bg-[var(--warn-soft)] px-4 py-2 text-[var(--warn)] cursor-pointer disabled:opacity-40"
          @click="doOfflineKick"
        >
          按 ID 踢出
        </button>
      </div>
    </section>

    <!-- 其余全宽房控页签（地图池 / 实时参数 / 永久配置 / 卡组禁限 / RCON / 封禁名单） -->
    <LobbyControlPanel v-else :hide-tabs="true" />

    <!-- 改名弹窗（含原始名字展示 & 一键还原原名） -->
    <div
      v-if="renameTarget"
      class="modal-backdrop fixed inset-0 z-50 bg-black/50 flex items-center justify-center p-4"
      @click.self="renameTarget = null"
    >
      <div class="modal-panel surface-card w-full max-w-sm rounded-2xl p-6 space-y-4">
        <div class="space-y-1">
          <h3 class="text-sm font-semibold text-[var(--ink)]">修改玩家昵称（#{{ renameTarget.id }}）</h3>
          <div class="text-xs text-[var(--ink-2)] flex items-center justify-between gap-2">
            <span class="truncate">原始名称：<strong class="text-[var(--ink)]">{{ renameTarget.original_name || renameTarget.name }}</strong></span>
            <button
              v-if="renameTarget.original_name && renameTarget.original_name !== renameTarget.name"
              type="button"
              class="inline-flex items-center gap-1 rounded-md bg-[var(--ok-soft)] px-2 py-1 text-[11px] font-medium text-[var(--ok)] cursor-pointer shrink-0"
              @click="submitRename(renameTarget.original_name)"
            >
              <RotateCcw class="w-3 h-3" />一键还原原名
            </button>
          </div>
        </div>
        <input
          v-model="renameVal"
          type="text"
          maxlength="40"
          placeholder="输入新昵称（1-40字符）"
          class="surface-control w-full rounded-lg px-3 py-2 text-sm text-[var(--ink)] focus:outline-none"
          @keyup.enter="submitRename()"
        />
        <div class="flex justify-end gap-2">
          <button
            type="button"
            class="surface-control rounded-lg px-3.5 py-2 text-xs text-[var(--ink-2)] cursor-pointer"
            @click="renameTarget = null"
          >
            取消
          </button>
          <button
            type="button"
            class="rounded-lg bg-[var(--cta-bg)] hover:bg-[var(--cta-hover)] px-4 py-2 text-xs font-semibold text-[var(--cta-fg)] cursor-pointer"
            @click="submitRename()"
          >
            确认改名
          </button>
        </div>
      </div>
    </div>

    <!-- 封禁弹窗（支持单人 & 批量，严格区分仅当前房 vs 全服封禁） -->
    <div
      v-if="banTargets.length"
      class="modal-backdrop fixed inset-0 z-50 bg-black/50 flex items-center justify-center p-4"
      @click.self="banTargets = []"
    >
      <div class="modal-panel surface-card w-full max-w-md rounded-2xl p-6 space-y-4">
        <h3 class="text-sm font-semibold text-[var(--pact)]">
          {{
            banTargets.length === 1
              ? `封禁玩家：${banTargets[0].name}（#${banTargets[0].id}）`
              : `批量封禁 ${banTargets.length} 名玩家`
          }}
        </h3>

        <div class="space-y-1.5">
          <label class="text-xs font-medium text-[var(--ink-2)]">封禁范围</label>
          <div class="segmented-track grid grid-cols-2 gap-1">
            <button
              type="button"
              class="segmented-item px-3 py-2 text-xs font-medium cursor-pointer"
              :class="banScope === 'room' ? 'segmented-item-active' : ''"
              @click="setBanScope('room')"
            >
              仅当前房（单独封禁）
            </button>
            <button
              type="button"
              class="segmented-item px-3 py-2 text-xs font-medium cursor-pointer"
              :class="banScope === 'global' ? 'segmented-item-active !text-[var(--pact)]' : ''"
              @click="setBanScope('global')"
            >
              全服封禁（全部授权房）
            </button>
          </div>
        </div>

        <div class="space-y-1.5">
          <label class="text-xs font-medium text-[var(--ink-2)]">封禁时长（小时）</label>
          <div class="flex items-center gap-1.5 flex-wrap">
            <input
              v-model.number="banHours"
              type="number"
              min="1"
              max="876000"
              class="surface-control w-24 rounded-lg px-3 py-1.5 text-sm text-[var(--ink)] font-mono"
            />
            <button
              v-for="h in [1, 24, 168, 720, 8760, 876000]"
              :key="h"
              type="button"
              class="surface-control rounded-lg hover:bg-[var(--bg-hover)] px-2 py-1.5 text-xs text-[var(--ink-2)] cursor-pointer"
              @click="banHours = h"
            >
              {{ h === 1 ? "1时" : h === 24 ? "1天" : h === 168 ? "7天" : h === 720 ? "30天" : h === 8760 ? "1年" : "永久(2038)" }}
            </button>
          </div>
        </div>

        <div class="space-y-1.5">
          <label class="text-xs font-medium text-[var(--ink-2)]">封禁理由（选填，仅记网页账本）</label>
          <input
            v-model="banReason"
            type="text"
            maxlength="200"
            placeholder="例如：恶意挂机 / 辱骂队友 / 多次退房..."
            class="surface-control w-full rounded-lg px-3 py-2 text-xs text-[var(--ink)] placeholder-[var(--ink-3)] focus:outline-none"
          />
        </div>

        <div class="space-y-1.5">
          <label class="text-xs font-medium text-[var(--ink-2)]">作用房间（即时 RCON + 落盘）</label>
          <div class="flex flex-wrap gap-1.5 max-h-28 overflow-y-auto">
            <button
              v-for="r in rooms.filter((rm) => can('ban', rm.id))"
              :key="r.id"
              type="button"
              class="btn-tactile rounded-lg px-2.5 py-1 text-xs cursor-pointer"
              :class="
                banRooms.includes(r.id)
                  ? 'bg-[var(--pact-soft)] text-[var(--pact)] font-semibold'
                  : 'surface-control text-[var(--ink-2)] hover:text-[var(--ink)]'
              "
              :title="r.id"
              @click="toggleBanRoom(r.id)"
            >
              <span class="opacity-70 mr-1">{{ r.site }}</span>{{ roomDisplayName(r.id) }}
            </button>
          </div>
        </div>

        <div class="flex justify-end gap-2 pt-1">
          <button
            type="button"
            class="surface-control rounded-lg px-3.5 py-2 text-xs text-[var(--ink-2)] cursor-pointer"
            @click="banTargets = []"
          >
            取消
          </button>
          <button
            type="button"
            class="rounded-lg bg-[var(--pact)] hover:opacity-90 px-4 py-2 text-xs font-semibold text-white cursor-pointer"
            @click="submitBan"
          >
            确认封禁
          </button>
        </div>
      </div>
    </div>
  </div>
</template>
