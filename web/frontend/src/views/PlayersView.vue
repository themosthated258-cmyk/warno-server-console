<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from "vue";
import {
  ArrowLeftRight,
  Ban,
  Columns2,
  Edit3,
  EyeOff,
  Layers,
  List,
  Lock,
  MoreHorizontal,
  Search,
  UserMinus,
} from "lucide-vue-next";
import { api } from "../api";
import LobbyControlPanel from "../components/LobbyControlPanel.vue";
import { useAppState } from "../composables/useAppState";
import type { Player } from "../types";

const emit = defineEmits<{
  (e: "open-deck", payload: { room: string; player: Player }): void;
}>();

const { state, rooms, currentRoom, can, toast, maps, divisions, textOnly, roomPasswords } = useAppState();
const viewMode = ref<"coalition" | "table">("coalition");
const hideEmpty = ref(false);
const search = ref("");
const busyKey = ref("");
const openMenuId = ref<string | null>(null);

const banTarget = ref<Player | null>(null);
const banHours = ref<number>(24);
const banRooms = ref<string[]>([]);

const renameTarget = ref<Player | null>(null);
const renameVal = ref("");

const dataVersion = computed(() => state.value.data_version || "v1");

const divNameMap = computed(() => {
  const m: Record<number, string> = {};
  for (const d of divisions.value) m[d.id] = d.zh || d.name;
  return m;
});

function matchesSearch(p: Player) {
  const q = search.value.trim().toLowerCase();
  if (!q) return true;
  return (
    p.name.toLowerCase().includes(q) ||
    p.id.toLowerCase().includes(q) ||
    String(p.division || "").includes(q) ||
    (p.division ? (divNameMap.value[p.division] || "").toLowerCase().includes(q) : false)
  );
}

const filteredPlayers = computed(() => (currentRoom.value?.players || []).filter(matchesSearch));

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
  const elos = list.map((p) => p.elo).filter((v): v is number => typeof v === "number" && v > 0);
  const avgElo = elos.length ? Math.round(elos.reduce((a, b) => a + b, 0) / elos.length) : null;
  const readyCount = list.filter((p) => p.ready).length;
  return { count: list.length, avgElo, readyCount };
}

const natoStats = computed(() => sideStats(natoPlayers.value));
const pactStats = computed(() => sideStats(pactPlayers.value));
const eloDiff = computed(() => {
  if (natoStats.value.avgElo == null || pactStats.value.avgElo == null) return null;
  return natoStats.value.avgElo - pactStats.value.avgElo;
});
const natoBarPct = computed(() => {
  const a = natoStats.value.avgElo || 0;
  const b = pactStats.value.avgElo || 0;
  if (a + b <= 0) return 50;
  return Math.round((a / (a + b)) * 100);
});

function buildSlots(list: Player[]): Array<Player | null> {
  if (hideEmpty.value) return [...list];
  const n = Math.max(slotsPerSide.value, list.length);
  const out: Array<Player | null> = [...list];
  while (out.length < n) out.push(null);
  return out;
}

const natoSlots = computed(() => buildSlots(natoPlayers.value));
const pactSlots = computed(() => buildSlots(pactPlayers.value));

function closeMenus() {
  openMenuId.value = null;
}

function toggleMenu(id: string) {
  openMenuId.value = openMenuId.value === id ? null : id;
}

onMounted(() => document.addEventListener("click", closeMenus));
onBeforeUnmount(() => document.removeEventListener("click", closeMenus));

watch(
  () => currentRoom.value?.container,
  () => {
    openMenuId.value = null;
  }
);

async function doKick(p: Player) {
  openMenuId.value = null;
  const r = currentRoom.value;
  if (!r) return;
  if (!confirm(`确定将玩家「${p.name}」(#${p.id}) 踢出房间 ${r.container} 吗？`)) return;
  busyKey.value = `kick-${p.id}`;
  try {
    await api.kick(r.container, p.id);
    toast(`已踢出 ${p.name}`, "success");
  } catch (e: any) {
    toast(e?.message || "踢出失败", "error");
  } finally {
    busyKey.value = "";
  }
}

async function doSwitchSide(p: Player) {
  openMenuId.value = null;
  const r = currentRoom.value;
  if (!r) return;
  const targetAlliance: 0 | 1 = p.coalition === 0 ? 1 : 0;
  busyKey.value = `side-${p.id}`;
  try {
    await api.switchSide(r.container, p.id, targetAlliance);
    toast(`已将 ${p.name} 切换至${targetAlliance === 0 ? "北约(蓝方)" : "华约(红方)"}`, "success");
  } catch (e: any) {
    toast(e?.message || "跳边失败", "error");
  } finally {
    busyKey.value = "";
  }
}

function openRename(p: Player) {
  openMenuId.value = null;
  renameTarget.value = p;
  renameVal.value = p.name;
}

async function submitRename() {
  const r = currentRoom.value;
  const p = renameTarget.value;
  if (!r || !p || !renameVal.value.trim()) return;
  busyKey.value = `rename-${p.id}`;
  try {
    await api.rename(r.container, p.id, renameVal.value.trim());
    toast(`已将 #${p.id} 改名为 ${renameVal.value.trim()}`, "success");
    renameTarget.value = null;
  } catch (e: any) {
    toast(e?.message || "改名失败", "error");
  } finally {
    busyKey.value = "";
  }
}

function openBan(p: Player) {
  openMenuId.value = null;
  banTarget.value = p;
  banHours.value = 24;
  banRooms.value = currentRoom.value ? [currentRoom.value.container] : [];
}

function toggleBanRoom(c: string) {
  if (banRooms.value.includes(c)) {
    banRooms.value = banRooms.value.filter((x) => x !== c);
  } else {
    banRooms.value = [...banRooms.value, c];
  }
}

async function submitBan() {
  const r = currentRoom.value;
  const p = banTarget.value;
  if (!r || !p) return;
  const targetRooms = banRooms.value.length ? banRooms.value : [r.container];
  busyKey.value = `ban-${p.id}`;
  try {
    await api.ban(r.container, p.id, Number(banHours.value) || 24, targetRooms);
    toast(`已封禁 ${p.name}（${banHours.value} 小时，同步 ${targetRooms.length} 个房间）`, "success");
    banTarget.value = null;
  } catch (e: any) {
    toast(e?.message || "封禁失败", "error");
  } finally {
    busyKey.value = "";
  }
}

function slotNo(idx: number) {
  return String(idx + 1).padStart(2, "0");
}

async function copyRoomPassword(pw: string) {
  try {
    await navigator.clipboard.writeText(pw);
    toast(`已复制房间密码：${pw}`, "success");
  } catch {
    toast(`当前房间密码：${pw}`, "info");
  }
}
</script>

<template>
  <div v-if="currentRoom" class="grid grid-cols-1 xl:grid-cols-[1fr_380px] gap-5 items-start">
    <!-- 左侧主区：WARNO 10v10 战局大厅 -->
    <div class="space-y-4 min-w-0">
      <!-- 大厅战局横幅（房名 / 地图 / NATO vs PACT 均分天平） -->
      <div class="surface-card rounded-2xl p-4 sm:px-5 flex flex-wrap items-center justify-between gap-4">
        <div class="space-y-1 min-w-0">
          <div class="flex items-center gap-2.5 flex-wrap">
            <h1 class="text-base font-semibold text-[var(--ink)] truncate">
              {{ currentRoom.name || currentRoom.container }}
            </h1>
            <span class="px-2 py-0.5 rounded-md bg-[var(--ok-soft)] text-[var(--ok)] text-xs font-medium">
              {{ currentRoom.phase || "大厅" }}
            </span>
            <button
              v-if="roomPasswords[currentRoom.container]"
              type="button"
              class="inline-flex items-center gap-1 px-2 py-0.5 rounded-md bg-[var(--warn-soft)] text-[var(--warn)] text-xs font-mono font-medium cursor-pointer hover:opacity-85 transition"
              title="点击复制当前房间密码"
              @click="copyRoomPassword(roomPasswords[currentRoom.container])"
            >
              <Lock class="w-3 h-3" />
              房密：{{ roomPasswords[currentRoom.container] }}
            </button>
          </div>
          <div class="text-xs text-[var(--ink-2)]">
            当前地图：<span class="font-medium text-[var(--ink)]">{{ maps[currentRoom.map] || currentRoom.map }}</span>
            <span class="mx-1.5 text-[var(--ink-3)]">·</span>
            <span>点击任意玩家行进入 WARYES 整页卡组编辑</span>
          </div>
        </div>

        <!-- NATO vs PACT ELO 天平 -->
        <div class="flex items-center gap-4 min-w-[240px]">
          <div class="text-right">
            <div class="text-xs font-semibold text-[var(--nato)]">NATO</div>
            <div class="font-mono text-base font-bold text-[var(--ink)] tabular-nums">
              {{ natoStats.avgElo ?? "—" }}
            </div>
          </div>
          <div class="flex-1 min-w-[100px] space-y-1 text-center">
            <div class="h-2 rounded-full bg-[var(--bg-subtle)] overflow-hidden flex">
              <div class="bg-[var(--nato)] transition-all" :style="{ width: `${natoBarPct}%` }" />
              <div class="bg-[var(--pact)] transition-all" :style="{ width: `${100 - natoBarPct}%` }" />
            </div>
            <div class="font-mono text-xs text-[var(--ink-2)] tabular-nums">
              {{
                eloDiff === null
                  ? "—"
                  : eloDiff === 0
                  ? "均势"
                  : eloDiff > 0
                  ? `蓝 +${eloDiff}`
                  : `红 +${Math.abs(eloDiff)}`
              }}
            </div>
          </div>
          <div>
            <div class="text-xs font-semibold text-[var(--pact)]">PACT</div>
            <div class="font-mono text-base font-bold text-[var(--ink)] tabular-nums">
              {{ pactStats.avgElo ?? "—" }}
            </div>
          </div>
        </div>
      </div>

      <!-- 极简工具条 -->
      <div class="flex flex-wrap items-center justify-between gap-3">
        <div class="flex items-center gap-2.5 flex-wrap">
          <div class="inline-flex rounded-lg bg-[var(--bg-subtle)] p-1 text-xs">
            <button
              type="button"
              class="inline-flex items-center gap-1.5 px-3 py-1 rounded-md cursor-pointer transition"
              :class="
                viewMode === 'coalition'
                  ? 'bg-[var(--bg-surface)] text-[var(--ink)] font-semibold shadow-xs'
                  : 'text-[var(--ink-2)] hover:text-[var(--ink)]'
              "
              @click="viewMode = 'coalition'"
            >
              <Columns2 class="w-3.5 h-3.5" />阵营双列
            </button>
            <button
              type="button"
              class="inline-flex items-center gap-1.5 px-3 py-1 rounded-md cursor-pointer transition"
              :class="
                viewMode === 'table'
                  ? 'bg-[var(--bg-surface)] text-[var(--ink)] font-semibold shadow-xs'
                  : 'text-[var(--ink-2)] hover:text-[var(--ink)]'
              "
              @click="viewMode = 'table'"
            >
              <List class="w-3.5 h-3.5" />全员列表
            </button>
          </div>

          <button
            v-if="viewMode === 'coalition'"
            type="button"
            class="inline-flex items-center gap-1.5 rounded-lg px-3 py-1.5 text-xs font-medium transition cursor-pointer"
            :class="
              hideEmpty
                ? 'bg-[var(--cta-bg)] text-[var(--cta-fg)]'
                : 'surface-control text-[var(--ink-2)] hover:text-[var(--ink)]'
            "
            @click="hideEmpty = !hideEmpty"
          >
            <EyeOff class="w-3.5 h-3.5" />
            {{ hideEmpty ? "已隐藏空槽" : "隐藏空槽" }}
          </button>
        </div>

        <div class="relative">
          <Search class="w-3.5 h-3.5 text-[var(--ink-3)] absolute left-3 top-1/2 -translate-y-1/2" />
          <input
            v-model="search"
            type="text"
            placeholder="搜玩家 / ID / 师名..."
            class="surface-control w-52 rounded-lg pl-9 pr-3 py-1.5 text-xs text-[var(--ink)] placeholder-[var(--ink-3)] focus:outline-none"
          />
        </div>
      </div>

      <!-- ========== 1. 阵营双列审核视图（默认） ========== -->
      <template v-if="viewMode === 'coalition'">
        <div class="grid grid-cols-1 lg:grid-cols-2 gap-5 items-start">
          <!-- 左列：北约联军 -->
          <div class="surface-card rounded-2xl">
            <div class="rounded-t-2xl border-t-[3px] border-t-[var(--nato)] px-4 py-3 border-b border-[var(--border)] flex items-center justify-between gap-2">
              <span class="text-sm font-semibold text-[var(--nato)]">北约联军 NATO</span>
              <span class="text-xs font-mono text-[var(--ink-2)] tabular-nums">
                {{ natoStats.count }}/{{ slotsPerSide }} · 就绪 {{ natoStats.readyCount }}
              </span>
            </div>

            <div class="divide-y divide-[var(--border)]">
              <template v-for="(p, idx) in natoSlots" :key="p ? p.id : `nato-empty-${idx}`">
                <div
                  v-if="p"
                  class="px-4 py-3 hover:bg-[var(--bg-hover)] transition flex items-center justify-between gap-3"
                  :class="idx === natoSlots.length - 1 ? 'rounded-b-2xl' : ''"
                >
                  <div
                    class="flex items-center gap-3 min-w-0 flex-1 cursor-pointer"
                    @click="emit('open-deck', { room: currentRoom.container, player: p })"
                  >
                    <span class="font-mono text-xs text-[var(--ink-3)] w-5 shrink-0 tabular-nums">{{ slotNo(idx) }}</span>
                    <img
                      v-if="!textOnly && p.division"
                      :src="`/images/divisions/${p.division}.webp?v=${encodeURIComponent(dataVersion)}`"
                      alt=""
                      class="w-9 h-9 rounded-lg bg-[var(--bg-subtle)] object-contain shrink-0"
                      @error="($event.target as HTMLImageElement).style.display = 'none'"
                    />
                    <div class="min-w-0 flex-1">
                      <div class="flex items-center gap-2 min-w-0">
                        <span
                          class="w-2 h-2 rounded-full shrink-0"
                          :class="p.ready ? 'bg-[var(--ok)]' : 'bg-[var(--border-strong)]'"
                        />
                        <span class="text-sm font-medium text-[var(--ink)] truncate">{{ p.name }}</span>
                        <span
                          v-if="(p.hits || 0) > 0"
                          class="px-1.5 py-0.5 rounded bg-[var(--pact)] text-[11px] font-semibold text-white shrink-0"
                        >
                          禁卡×{{ p.hits }}
                        </span>
                      </div>
                      <div class="text-xs text-[var(--ink-2)] truncate mt-0.5">
                        {{ p.division ? divNameMap[p.division] || `师 #${p.division}` : "未选师" }}
                      </div>
                    </div>
                  </div>

                  <div class="flex items-center gap-1.5 shrink-0">
                    <div class="text-right tabular-nums leading-tight mr-1">
                      <div class="font-mono text-xs font-semibold text-[var(--ink)]">{{ p.elo ?? "—" }}</div>
                      <div class="font-mono text-[11px] text-[var(--ink-3)]">Lv.{{ p.level ?? "—" }}</div>
                    </div>

                    <button
                      type="button"
                      class="surface-control inline-flex items-center gap-1 rounded-lg hover:bg-[var(--cta-bg)] hover:text-[var(--cta-fg)] px-2.5 py-1.5 text-xs font-medium text-[var(--ink)] transition cursor-pointer"
                      title="查看 / 修改卡组"
                      @click="emit('open-deck', { room: currentRoom.container, player: p })"
                    >
                      <Layers class="w-3.5 h-3.5" />卡组
                    </button>

                    <button
                      v-if="can('moderate', currentRoom.container)"
                      type="button"
                      :disabled="busyKey === `side-${p.id}`"
                      class="surface-control rounded-lg hover:bg-[var(--nato-soft)] hover:text-[var(--nato)] p-1.5 text-[var(--ink-2)] transition cursor-pointer disabled:opacity-40"
                      title="一键跳边到华约"
                      @click="doSwitchSide(p)"
                    >
                      <ArrowLeftRight class="w-3.5 h-3.5" />
                    </button>

                    <button
                      v-if="can('ban', currentRoom.container)"
                      type="button"
                      class="surface-control rounded-lg hover:bg-[var(--pact-soft)] hover:text-[var(--pact)] p-1.5 text-[var(--ink-2)] transition cursor-pointer"
                      title="一键封禁玩家"
                      @click="openBan(p)"
                    >
                      <Ban class="w-3.5 h-3.5" />
                    </button>

                    <div
                      v-if="can('moderate', currentRoom.container)"
                      class="relative"
                    >
                      <button
                        type="button"
                        class="surface-control rounded-lg hover:bg-[var(--bg-hover)] p-1.5 text-[var(--ink-2)] hover:text-[var(--ink)] transition cursor-pointer"
                        title="更多操作（改名 / 踢出）"
                        @click.stop="toggleMenu(p.id)"
                      >
                        <MoreHorizontal class="w-4 h-4" />
                      </button>

                      <div
                        v-if="openMenuId === p.id"
                        class="surface-card absolute right-0 top-full mt-1.5 w-36 rounded-xl py-1 z-30"
                        @click.stop
                      >
                        <button
                          type="button"
                          class="w-full px-3 py-2 text-left text-xs text-[var(--ink)] hover:bg-[var(--bg-hover)] flex items-center gap-2 cursor-pointer"
                          @click="openRename(p)"
                        >
                          <Edit3 class="w-3.5 h-3.5 text-[var(--ink-2)]" />修改昵称
                        </button>
                        <button
                          type="button"
                          :disabled="busyKey === `kick-${p.id}`"
                          class="w-full px-3 py-2 text-left text-xs text-[var(--warn)] hover:bg-[var(--bg-hover)] flex items-center gap-2 cursor-pointer"
                          @click="doKick(p)"
                        >
                          <UserMinus class="w-3.5 h-3.5" />踢出房间
                        </button>
                      </div>
                    </div>
                  </div>
                </div>

                <div
                  v-else
                  class="px-4 py-2 flex items-center justify-between text-xs text-[var(--ink-3)] bg-[var(--bg-subtle)]/35 font-mono"
                  :class="idx === natoSlots.length - 1 ? 'rounded-b-2xl' : ''"
                >
                  <span>{{ slotNo(idx) }} · 空槽</span>
                  <span>OPEN</span>
                </div>
              </template>
            </div>
          </div>

          <!-- 右列：华约部队 -->
          <div class="surface-card rounded-2xl">
            <div class="rounded-t-2xl border-t-[3px] border-t-[var(--pact)] px-4 py-3 border-b border-[var(--border)] flex items-center justify-between gap-2">
              <span class="text-sm font-semibold text-[var(--pact)]">华约部队 PACT</span>
              <span class="text-xs font-mono text-[var(--ink-2)] tabular-nums">
                {{ pactStats.count }}/{{ slotsPerSide }} · 就绪 {{ pactStats.readyCount }}
              </span>
            </div>

            <div class="divide-y divide-[var(--border)]">
              <template v-for="(p, idx) in pactSlots" :key="p ? p.id : `pact-empty-${idx}`">
                <div
                  v-if="p"
                  class="px-4 py-3 hover:bg-[var(--bg-hover)] transition flex items-center justify-between gap-3"
                  :class="idx === pactSlots.length - 1 ? 'rounded-b-2xl' : ''"
                >
                  <div
                    class="flex items-center gap-3 min-w-0 flex-1 cursor-pointer"
                    @click="emit('open-deck', { room: currentRoom.container, player: p })"
                  >
                    <span class="font-mono text-xs text-[var(--ink-3)] w-5 shrink-0 tabular-nums">{{ slotNo(idx) }}</span>
                    <img
                      v-if="!textOnly && p.division"
                      :src="`/images/divisions/${p.division}.webp?v=${encodeURIComponent(dataVersion)}`"
                      alt=""
                      class="w-9 h-9 rounded-lg bg-[var(--bg-subtle)] object-contain shrink-0"
                      @error="($event.target as HTMLImageElement).style.display = 'none'"
                    />
                    <div class="min-w-0 flex-1">
                      <div class="flex items-center gap-2 min-w-0">
                        <span
                          class="w-2 h-2 rounded-full shrink-0"
                          :class="p.ready ? 'bg-[var(--ok)]' : 'bg-[var(--border-strong)]'"
                        />
                        <span class="text-sm font-medium text-[var(--ink)] truncate">{{ p.name }}</span>
                        <span
                          v-if="(p.hits || 0) > 0"
                          class="px-1.5 py-0.5 rounded bg-[var(--pact)] text-[11px] font-semibold text-white shrink-0"
                        >
                          禁卡×{{ p.hits }}
                        </span>
                      </div>
                      <div class="text-xs text-[var(--ink-2)] truncate mt-0.5">
                        {{ p.division ? divNameMap[p.division] || `师 #${p.division}` : "未选师" }}
                      </div>
                    </div>
                  </div>

                  <div class="flex items-center gap-1.5 shrink-0">
                    <div class="text-right tabular-nums leading-tight mr-1">
                      <div class="font-mono text-xs font-semibold text-[var(--ink)]">{{ p.elo ?? "—" }}</div>
                      <div class="font-mono text-[11px] text-[var(--ink-3)]">Lv.{{ p.level ?? "—" }}</div>
                    </div>

                    <button
                      type="button"
                      class="surface-control inline-flex items-center gap-1 rounded-lg hover:bg-[var(--cta-bg)] hover:text-[var(--cta-fg)] px-2.5 py-1.5 text-xs font-medium text-[var(--ink)] transition cursor-pointer"
                      title="查看 / 修改卡组"
                      @click="emit('open-deck', { room: currentRoom.container, player: p })"
                    >
                      <Layers class="w-3.5 h-3.5" />卡组
                    </button>

                    <button
                      v-if="can('moderate', currentRoom.container)"
                      type="button"
                      :disabled="busyKey === `side-${p.id}`"
                      class="surface-control rounded-lg hover:bg-[var(--nato-soft)] hover:text-[var(--nato)] p-1.5 text-[var(--ink-2)] transition cursor-pointer disabled:opacity-40"
                      title="一键跳边到华约"
                      @click="doSwitchSide(p)"
                    >
                      <ArrowLeftRight class="w-3.5 h-3.5" />
                    </button>

                    <button
                      v-if="can('ban', currentRoom.container)"
                      type="button"
                      class="surface-control rounded-lg hover:bg-[var(--pact-soft)] hover:text-[var(--pact)] p-1.5 text-[var(--ink-2)] transition cursor-pointer"
                      title="一键封禁玩家"
                      @click="openBan(p)"
                    >
                      <Ban class="w-3.5 h-3.5" />
                    </button>

                    <div
                      v-if="can('moderate', currentRoom.container)"
                      class="relative"
                    >
                      <button
                        type="button"
                        class="surface-control rounded-lg hover:bg-[var(--bg-hover)] p-1.5 text-[var(--ink-2)] hover:text-[var(--ink)] transition cursor-pointer"
                        title="更多操作（改名 / 踢出）"
                        @click.stop="toggleMenu(p.id)"
                      >
                        <MoreHorizontal class="w-4 h-4" />
                      </button>

                      <div
                        v-if="openMenuId === p.id"
                        class="surface-card absolute right-0 top-full mt-1.5 w-36 rounded-xl py-1 z-30"
                        @click.stop
                      >
                        <button
                          type="button"
                          class="w-full px-3 py-2 text-left text-xs text-[var(--ink)] hover:bg-[var(--bg-hover)] flex items-center gap-2 cursor-pointer"
                          @click="openRename(p)"
                        >
                          <Edit3 class="w-3.5 h-3.5 text-[var(--ink-2)]" />修改昵称
                        </button>
                        <button
                          type="button"
                          :disabled="busyKey === `kick-${p.id}`"
                          class="w-full px-3 py-2 text-left text-xs text-[var(--warn)] hover:bg-[var(--bg-hover)] flex items-center gap-2 cursor-pointer"
                          @click="doKick(p)"
                        >
                          <UserMinus class="w-3.5 h-3.5" />踢出房间
                        </button>
                      </div>
                    </div>
                  </div>
                </div>

                <div
                  v-else
                  class="px-4 py-2 flex items-center justify-between text-xs text-[var(--ink-3)] bg-[var(--bg-subtle)]/35 font-mono"
                  :class="idx === pactSlots.length - 1 ? 'rounded-b-2xl' : ''"
                >
                  <span>{{ slotNo(idx) }} · 空槽</span>
                  <span>OPEN</span>
                </div>
              </template>
            </div>
          </div>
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
                @click="emit('open-deck', { room: currentRoom.container, player: p })"
              >
                卡组
              </button>
            </div>
          </div>
        </div>
      </template>

      <!-- ========== 2. 全员列表模式 ========== -->
      <div v-else class="surface-card rounded-2xl overflow-hidden">
        <div class="overflow-x-auto">
          <table class="w-full text-left text-xs">
            <thead class="bg-[var(--bg-subtle)] text-[var(--ink-2)] border-b border-[var(--border)]">
              <tr>
                <th class="px-4 py-3 font-medium">玩家</th>
                <th class="px-3 py-3 font-medium">阵营</th>
                <th class="px-3 py-3 font-medium">等级 / ELO</th>
                <th class="px-3 py-3 font-medium">师 / 状态</th>
                <th class="px-4 py-3 font-medium text-right">操作</th>
              </tr>
            </thead>
            <tbody class="divide-y divide-[var(--border)]">
              <tr v-for="p in filteredPlayers" :key="p.id || p.name" class="hover:bg-[var(--bg-hover)] transition">
                <td class="px-4 py-3">
                  <div class="font-medium text-sm text-[var(--ink)]">{{ p.name }}</div>
                  <div class="font-mono text-[11px] text-[var(--ink-3)]">#{{ p.id }}</div>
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
                  <span class="text-[var(--ink-2)]">Lv.{{ p.level ?? "—" }}</span>
                  <span class="text-[var(--ink-3)] mx-1">/</span>
                  <span class="text-[var(--ink)] font-semibold">{{ p.elo ?? "—" }}</span>
                </td>
                <td class="px-3 py-3">
                  <div class="flex items-center gap-2">
                    <span class="text-[var(--ink-2)] truncate max-w-[200px]">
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
                      @click="emit('open-deck', { room: currentRoom.container, player: p })"
                    >
                      <Layers class="w-3.5 h-3.5" />卡组
                    </button>
                    <button
                      v-if="can('moderate', currentRoom.container)"
                      type="button"
                      class="surface-control rounded-lg px-2 py-1 text-xs text-[var(--ink-2)] hover:text-[var(--ink)] cursor-pointer"
                      @click="doSwitchSide(p)"
                    >
                      跳边
                    </button>
                    <button
                      v-if="can('moderate', currentRoom.container)"
                      type="button"
                      class="surface-control rounded-lg px-2 py-1 text-xs text-[var(--ink-2)] hover:text-[var(--ink)] cursor-pointer"
                      @click="openRename(p)"
                    >
                      改名
                    </button>
                    <button
                      v-if="can('moderate', currentRoom.container)"
                      type="button"
                      class="rounded-lg bg-[var(--warn-soft)] px-2 py-1 text-xs text-[var(--warn)] cursor-pointer"
                      @click="doKick(p)"
                    >
                      踢出
                    </button>
                    <button
                      v-if="can('ban', currentRoom.container)"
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
                <td colspan="5" class="px-4 py-12 text-center text-[var(--ink-3)]">当前房间暂无在线玩家</td>
              </tr>
            </tbody>
          </table>
        </div>
      </div>
    </div>

    <!-- 右侧常驻：游戏大厅控制面板 -->
    <LobbyControlPanel />

    <!-- 改名弹窗 -->
    <div
      v-if="renameTarget"
      class="fixed inset-0 z-50 bg-black/50 flex items-center justify-center p-4"
      @click.self="renameTarget = null"
    >
      <div class="surface-card w-full max-w-sm rounded-2xl p-6 space-y-4">
        <h3 class="text-sm font-semibold text-[var(--ink)]">修改玩家昵称（#{{ renameTarget.id }}）</h3>
        <input
          v-model="renameVal"
          type="text"
          maxlength="40"
          placeholder="输入新昵称（1-40字符）"
          class="surface-control w-full rounded-lg px-3 py-2 text-sm text-[var(--ink)] focus:outline-none"
          @keyup.enter="submitRename"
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
            @click="submitRename"
          >
            确认改名
          </button>
        </div>
      </div>
    </div>

    <!-- 封禁弹窗 -->
    <div
      v-if="banTarget"
      class="fixed inset-0 z-50 bg-black/50 flex items-center justify-center p-4"
      @click.self="banTarget = null"
    >
      <div class="surface-card w-full max-w-md rounded-2xl p-6 space-y-4">
        <h3 class="text-sm font-semibold text-[var(--pact)]">
          封禁玩家：{{ banTarget.name }}（#{{ banTarget.id }}）
        </h3>
        <div class="space-y-1.5">
          <label class="text-xs font-medium text-[var(--ink-2)]">封禁时长（小时）</label>
          <div class="flex items-center gap-2 flex-wrap">
            <input
              v-model.number="banHours"
              type="number"
              min="1"
              max="87600"
              class="surface-control w-24 rounded-lg px-3 py-1.5 text-sm text-[var(--ink)] font-mono"
            />
            <button
              v-for="h in [1, 24, 168, 720, 8760]"
              :key="h"
              type="button"
              class="surface-control rounded-lg hover:bg-[var(--bg-hover)] px-2.5 py-1.5 text-xs text-[var(--ink-2)] cursor-pointer"
              @click="banHours = h"
            >
              {{ h === 1 ? "1时" : h === 24 ? "1天" : h === 168 ? "7天" : h === 720 ? "30天" : "1年" }}
            </button>
          </div>
        </div>
        <div class="space-y-1.5">
          <label class="text-xs font-medium text-[var(--ink-2)]">同步持久化封禁的房间</label>
          <div class="flex flex-wrap gap-1.5 max-h-36 overflow-y-auto">
            <button
              v-for="r in rooms.filter((rm) => can('ban', rm.container))"
              :key="r.container"
              type="button"
              class="rounded-lg px-2.5 py-1 text-xs cursor-pointer transition"
              :class="
                banRooms.includes(r.container)
                  ? 'bg-[var(--pact-soft)] text-[var(--pact)] font-medium'
                  : 'surface-control text-[var(--ink-2)]'
              "
              @click="toggleBanRoom(r.container)"
            >
              {{ r.container }}
            </button>
          </div>
        </div>
        <div class="flex justify-end gap-2 pt-1">
          <button
            type="button"
            class="surface-control rounded-lg px-3.5 py-2 text-xs text-[var(--ink-2)] cursor-pointer"
            @click="banTarget = null"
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
