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
  MoreHorizontal,
  RefreshCw,
  Search,
  ShieldAlert,
  UserMinus,
} from "lucide-vue-next";
import { api } from "../api";
import { useAppState } from "../composables/useAppState";
import type { Player } from "../types";

const emit = defineEmits<{
  (e: "open-deck", payload: { room: string; player: Player }): void;
}>();

const { state, rooms, currentRoom, can, toast, divisions, textOnly } = useAppState();
const viewMode = ref<"coalition" | "table">("coalition");
const hideEmpty = ref(false);
const search = ref("");
const busyKey = ref("");
const openMenuId = ref<string | null>(null);

const bansOpen = ref(false);
const bansMap = ref<Record<string, string>>({});
const bansLoading = ref(false);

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

const filteredPlayers = computed(() => {
  const list = currentRoom.value?.players || [];
  return list.filter(matchesSearch);
});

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

onMounted(() => {
  document.addEventListener("click", closeMenus);
});

onBeforeUnmount(() => {
  document.removeEventListener("click", closeMenus);
});

watch(
  () => currentRoom.value?.container,
  () => {
    openMenuId.value = null;
    bansMap.value = {};
    if (bansOpen.value) loadBans();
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
    if (bansOpen.value) loadBans();
  } catch (e: any) {
    toast(e?.message || "封禁失败", "error");
  } finally {
    busyKey.value = "";
  }
}

async function loadBans() {
  const r = currentRoom.value;
  if (!r || !can("ban", r.container)) return;
  bansLoading.value = true;
  try {
    const res = await api.getBans(r.container);
    bansMap.value = res.bans || {};
  } catch (e: any) {
    toast(e?.message || "读取封禁名单失败", "error");
  } finally {
    bansLoading.value = false;
  }
}

async function doUnban(pid: string) {
  const r = currentRoom.value;
  if (!r) return;
  try {
    await api.unban(r.container, pid, [r.container]);
    toast(`已解封玩家 #${pid}`, "success");
    await loadBans();
  } catch (e: any) {
    toast(e?.message || "解封失败", "error");
  }
}

function formatEndTs(tsStr: string) {
  const n = Number(tsStr);
  if (!Number.isFinite(n) || n <= 0) return tsStr;
  return new Date(n * 1000).toLocaleString("zh-CN");
}

function slotNo(idx: number) {
  return String(idx + 1).padStart(2, "0");
}
</script>

<template>
  <div class="space-y-5">
    <!-- 极简单行工具栏 -->
    <div class="flex flex-wrap items-center justify-between gap-3">
      <div class="flex items-center gap-3 flex-wrap">
        <div class="inline-flex rounded-lg border border-[var(--border)] bg-[var(--bg-subtle)] p-1 text-xs">
          <button
            type="button"
            class="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-md cursor-pointer transition"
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
            class="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-md cursor-pointer transition"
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
          class="inline-flex items-center gap-1.5 rounded-lg border px-3 py-1.5 text-xs transition cursor-pointer"
          :class="
            hideEmpty
              ? 'border-[var(--ink)] bg-[var(--cta-bg)] text-[var(--cta-fg)] font-medium'
              : 'border-[var(--border)] bg-[var(--bg-surface)] text-[var(--ink-2)] hover:text-[var(--ink)] hover:bg-[var(--bg-hover)]'
          "
          @click="hideEmpty = !hideEmpty"
        >
          <EyeOff class="w-3.5 h-3.5" />
          {{ hideEmpty ? "已隐藏空槽" : "隐藏空槽" }}
        </button>

        <span
          v-if="viewMode === 'coalition' && eloDiff !== null"
          class="inline-flex items-center rounded-lg border border-[var(--border)] bg-[var(--bg-surface)] px-3 py-1.5 text-xs font-mono tabular-nums"
          :class="
            Math.abs(eloDiff) <= 50
              ? 'text-[var(--ok)]'
              : eloDiff > 0
              ? 'text-[var(--nato)]'
              : 'text-[var(--pact)]'
          "
        >
          均分差：{{ eloDiff === 0 ? "均势" : eloDiff > 0 ? `蓝 +${eloDiff}` : `红 +${Math.abs(eloDiff)}` }}
        </span>
      </div>

      <div class="flex items-center gap-2.5 flex-wrap">
        <div class="relative">
          <Search class="w-3.5 h-3.5 text-[var(--ink-3)] absolute left-3 top-1/2 -translate-y-1/2" />
          <input
            v-model="search"
            type="text"
            placeholder="搜玩家 / ID / 师名..."
            class="w-52 rounded-lg border border-[var(--border)] bg-[var(--bg-surface)] pl-9 pr-3 py-1.5 text-xs text-[var(--ink)] placeholder-[var(--ink-3)] focus:border-[var(--border-strong)] focus:outline-none"
          />
        </div>

        <button
          v-if="currentRoom && can('ban', currentRoom.container)"
          type="button"
          class="inline-flex items-center gap-1.5 rounded-lg border px-3 py-1.5 text-xs font-medium transition cursor-pointer"
          :class="
            bansOpen
              ? 'border-[var(--pact-border)] bg-[var(--pact-soft)] text-[var(--pact)]'
              : 'border-[var(--border)] bg-[var(--bg-surface)] text-[var(--ink-2)] hover:text-[var(--ink)] hover:bg-[var(--bg-hover)]'
          "
          @click="
            bansOpen = !bansOpen;
            if (bansOpen) loadBans();
          "
        >
          <ShieldAlert class="w-3.5 h-3.5" />
          {{ bansOpen ? "收起封禁" : "封禁名单" }}
        </button>
      </div>
    </div>

    <div v-if="currentRoom" class="space-y-5">
      <!-- ========== 1. 阵营双列审核视图（默认） ========== -->
      <template v-if="viewMode === 'coalition'">
        <div class="grid grid-cols-1 xl:grid-cols-2 gap-6 items-start">
          <!-- 左列：北约联军 -->
          <div class="rounded-xl border border-[var(--border)] bg-[var(--bg-surface)] [box-shadow:var(--shadow-card)]">
            <div class="rounded-t-xl border-t-[3px] border-t-[var(--nato)] px-5 py-4 border-b border-[var(--border)] flex items-center justify-between gap-3">
              <div>
                <div class="text-sm font-semibold text-[var(--nato)]">北约联军 NATO</div>
                <div class="text-xs text-[var(--ink-2)] mt-0.5 tabular-nums">
                  在线 {{ natoStats.count }} / {{ slotsPerSide }} · 就绪 {{ natoStats.readyCount }} 人
                </div>
              </div>
              <div class="text-right">
                <div class="text-[11px] text-[var(--ink-3)]">均分 ELO</div>
                <div class="text-xl font-semibold font-mono text-[var(--ink)] tabular-nums">
                  {{ natoStats.avgElo ?? "—" }}
                </div>
              </div>
            </div>

            <div class="divide-y divide-[var(--border)]">
              <template v-for="(p, idx) in natoSlots" :key="p ? p.id : `nato-empty-${idx}`">
                <div
                  v-if="p"
                  class="px-5 py-3.5 hover:bg-[var(--bg-hover)] transition flex items-center justify-between gap-3"
                  :class="idx === natoSlots.length - 1 ? 'rounded-b-xl' : ''"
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
                      class="w-9 h-9 rounded-lg border border-[var(--border)] bg-[var(--bg-subtle)] object-contain shrink-0"
                      @error="($event.target as HTMLImageElement).style.display = 'none'"
                    />
                    <div class="min-w-0 flex-1">
                      <div class="flex items-center gap-2 min-w-0">
                        <span
                          class="w-2 h-2 rounded-full shrink-0"
                          :class="p.ready ? 'bg-[var(--ok)]' : 'bg-[var(--border-strong)]'"
                          :title="p.ready ? '已就绪' : '未就绪'"
                        />
                        <span class="text-sm font-medium text-[var(--ink)] truncate">{{ p.name }}</span>
                        <span class="font-mono text-xs text-[var(--ink-3)] shrink-0">#{{ p.id }}</span>
                        <span
                          v-if="(p.hits || 0) > 0"
                          class="px-2 py-0.5 rounded-md bg-[var(--pact)] text-[11px] font-medium text-white shrink-0"
                        >
                          禁卡 ×{{ p.hits }}
                        </span>
                      </div>
                      <div class="text-xs text-[var(--ink-2)] truncate mt-0.5">
                        {{ p.division ? divNameMap[p.division] || `师 #${p.division}` : "未选师" }}
                      </div>
                    </div>
                  </div>

                  <div class="flex items-center gap-3 shrink-0">
                    <div class="text-right tabular-nums leading-tight">
                      <div class="font-mono text-[13px] font-semibold text-[var(--ink)]">{{ p.elo ?? "—" }}</div>
                      <div class="font-mono text-[11px] text-[var(--ink-3)]">Lv.{{ p.level ?? "—" }}</div>
                    </div>

                    <button
                      type="button"
                      class="inline-flex items-center gap-1.5 rounded-lg border border-[var(--border)] bg-[var(--bg-surface)] hover:bg-[var(--cta-bg)] hover:text-[var(--cta-fg)] hover:border-[var(--cta-bg)] px-3 py-1.5 text-xs font-medium text-[var(--ink)] transition cursor-pointer"
                      @click="emit('open-deck', { room: currentRoom.container, player: p })"
                    >
                      <Layers class="w-3.5 h-3.5" />卡组
                    </button>

                    <div
                      v-if="can('moderate', currentRoom.container) || can('ban', currentRoom.container)"
                      class="relative"
                    >
                      <button
                        type="button"
                        class="rounded-lg border border-[var(--border)] bg-[var(--bg-surface)] hover:bg-[var(--bg-subtle)] p-1.5 text-[var(--ink-2)] hover:text-[var(--ink)] transition cursor-pointer"
                        title="更多操作"
                        @click.stop="toggleMenu(p.id)"
                      >
                        <MoreHorizontal class="w-4 h-4" />
                      </button>

                      <div
                        v-if="openMenuId === p.id"
                        class="absolute right-0 top-full mt-1.5 w-36 rounded-xl border border-[var(--border)] bg-[var(--bg-surface)] shadow-lg py-1 z-30"
                        @click.stop
                      >
                        <button
                          v-if="can('moderate', currentRoom.container)"
                          type="button"
                          :disabled="busyKey === `side-${p.id}`"
                          class="w-full px-3 py-2 text-left text-xs text-[var(--ink)] hover:bg-[var(--bg-hover)] flex items-center gap-2 cursor-pointer"
                          @click="doSwitchSide(p)"
                        >
                          <ArrowLeftRight class="w-3.5 h-3.5 text-[var(--ink-2)]" />切换阵营
                        </button>
                        <button
                          v-if="can('moderate', currentRoom.container)"
                          type="button"
                          class="w-full px-3 py-2 text-left text-xs text-[var(--ink)] hover:bg-[var(--bg-hover)] flex items-center gap-2 cursor-pointer"
                          @click="openRename(p)"
                        >
                          <Edit3 class="w-3.5 h-3.5 text-[var(--ink-2)]" />修改昵称
                        </button>
                        <button
                          v-if="can('moderate', currentRoom.container)"
                          type="button"
                          :disabled="busyKey === `kick-${p.id}`"
                          class="w-full px-3 py-2 text-left text-xs text-[var(--warn)] hover:bg-[var(--bg-hover)] flex items-center gap-2 cursor-pointer"
                          @click="doKick(p)"
                        >
                          <UserMinus class="w-3.5 h-3.5" />踢出房间
                        </button>
                        <button
                          v-if="can('ban', currentRoom.container)"
                          type="button"
                          class="w-full px-3 py-2 text-left text-xs text-[var(--pact)] hover:bg-[var(--bg-hover)] flex items-center gap-2 cursor-pointer"
                          @click="openBan(p)"
                        >
                          <Ban class="w-3.5 h-3.5" />封禁玩家
                        </button>
                      </div>
                    </div>
                  </div>
                </div>

                <div
                  v-else
                  class="px-5 py-2.5 flex items-center justify-between text-xs text-[var(--ink-3)] bg-[var(--bg-subtle)]/40 font-mono"
                  :class="idx === natoSlots.length - 1 ? 'rounded-b-xl' : ''"
                >
                  <span>{{ slotNo(idx) }} · 空槽</span>
                  <span>OPEN</span>
                </div>
              </template>

              <div v-if="!natoSlots.length" class="px-5 py-10 text-center text-xs text-[var(--ink-3)] rounded-b-xl">
                当前北约阵营暂无玩家
              </div>
            </div>
          </div>

          <!-- 右列：华约部队 -->
          <div class="rounded-xl border border-[var(--border)] bg-[var(--bg-surface)] [box-shadow:var(--shadow-card)]">
            <div class="rounded-t-xl border-t-[3px] border-t-[var(--pact)] px-5 py-4 border-b border-[var(--border)] flex items-center justify-between gap-3">
              <div>
                <div class="text-sm font-semibold text-[var(--pact)]">华约部队 PACT</div>
                <div class="text-xs text-[var(--ink-2)] mt-0.5 tabular-nums">
                  在线 {{ pactStats.count }} / {{ slotsPerSide }} · 就绪 {{ pactStats.readyCount }} 人
                </div>
              </div>
              <div class="text-right">
                <div class="text-[11px] text-[var(--ink-3)]">均分 ELO</div>
                <div class="text-xl font-semibold font-mono text-[var(--ink)] tabular-nums">
                  {{ pactStats.avgElo ?? "—" }}
                </div>
              </div>
            </div>

            <div class="divide-y divide-[var(--border)]">
              <template v-for="(p, idx) in pactSlots" :key="p ? p.id : `pact-empty-${idx}`">
                <div
                  v-if="p"
                  class="px-5 py-3.5 hover:bg-[var(--bg-hover)] transition flex items-center justify-between gap-3"
                  :class="idx === pactSlots.length - 1 ? 'rounded-b-xl' : ''"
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
                      class="w-9 h-9 rounded-lg border border-[var(--border)] bg-[var(--bg-subtle)] object-contain shrink-0"
                      @error="($event.target as HTMLImageElement).style.display = 'none'"
                    />
                    <div class="min-w-0 flex-1">
                      <div class="flex items-center gap-2 min-w-0">
                        <span
                          class="w-2 h-2 rounded-full shrink-0"
                          :class="p.ready ? 'bg-[var(--ok)]' : 'bg-[var(--border-strong)]'"
                          :title="p.ready ? '已就绪' : '未就绪'"
                        />
                        <span class="text-sm font-medium text-[var(--ink)] truncate">{{ p.name }}</span>
                        <span class="font-mono text-xs text-[var(--ink-3)] shrink-0">#{{ p.id }}</span>
                        <span
                          v-if="(p.hits || 0) > 0"
                          class="px-2 py-0.5 rounded-md bg-[var(--pact)] text-[11px] font-medium text-white shrink-0"
                        >
                          禁卡 ×{{ p.hits }}
                        </span>
                      </div>
                      <div class="text-xs text-[var(--ink-2)] truncate mt-0.5">
                        {{ p.division ? divNameMap[p.division] || `师 #${p.division}` : "未选师" }}
                      </div>
                    </div>
                  </div>

                  <div class="flex items-center gap-3 shrink-0">
                    <div class="text-right tabular-nums leading-tight">
                      <div class="font-mono text-[13px] font-semibold text-[var(--ink)]">{{ p.elo ?? "—" }}</div>
                      <div class="font-mono text-[11px] text-[var(--ink-3)]">Lv.{{ p.level ?? "—" }}</div>
                    </div>

                    <button
                      type="button"
                      class="inline-flex items-center gap-1.5 rounded-lg border border-[var(--border)] bg-[var(--bg-surface)] hover:bg-[var(--cta-bg)] hover:text-[var(--cta-fg)] hover:border-[var(--cta-bg)] px-3 py-1.5 text-xs font-medium text-[var(--ink)] transition cursor-pointer"
                      @click="emit('open-deck', { room: currentRoom.container, player: p })"
                    >
                      <Layers class="w-3.5 h-3.5" />卡组
                    </button>

                    <div
                      v-if="can('moderate', currentRoom.container) || can('ban', currentRoom.container)"
                      class="relative"
                    >
                      <button
                        type="button"
                        class="rounded-lg border border-[var(--border)] bg-[var(--bg-surface)] hover:bg-[var(--bg-subtle)] p-1.5 text-[var(--ink-2)] hover:text-[var(--ink)] transition cursor-pointer"
                        title="更多操作"
                        @click.stop="toggleMenu(p.id)"
                      >
                        <MoreHorizontal class="w-4 h-4" />
                      </button>

                      <div
                        v-if="openMenuId === p.id"
                        class="absolute right-0 top-full mt-1.5 w-36 rounded-xl border border-[var(--border)] bg-[var(--bg-surface)] shadow-lg py-1 z-30"
                        @click.stop
                      >
                        <button
                          v-if="can('moderate', currentRoom.container)"
                          type="button"
                          :disabled="busyKey === `side-${p.id}`"
                          class="w-full px-3 py-2 text-left text-xs text-[var(--ink)] hover:bg-[var(--bg-hover)] flex items-center gap-2 cursor-pointer"
                          @click="doSwitchSide(p)"
                        >
                          <ArrowLeftRight class="w-3.5 h-3.5 text-[var(--ink-2)]" />切换阵营
                        </button>
                        <button
                          v-if="can('moderate', currentRoom.container)"
                          type="button"
                          class="w-full px-3 py-2 text-left text-xs text-[var(--ink)] hover:bg-[var(--bg-hover)] flex items-center gap-2 cursor-pointer"
                          @click="openRename(p)"
                        >
                          <Edit3 class="w-3.5 h-3.5 text-[var(--ink-2)]" />修改昵称
                        </button>
                        <button
                          v-if="can('moderate', currentRoom.container)"
                          type="button"
                          :disabled="busyKey === `kick-${p.id}`"
                          class="w-full px-3 py-2 text-left text-xs text-[var(--warn)] hover:bg-[var(--bg-hover)] flex items-center gap-2 cursor-pointer"
                          @click="doKick(p)"
                        >
                          <UserMinus class="w-3.5 h-3.5" />踢出房间
                        </button>
                        <button
                          v-if="can('ban', currentRoom.container)"
                          type="button"
                          class="w-full px-3 py-2 text-left text-xs text-[var(--pact)] hover:bg-[var(--bg-hover)] flex items-center gap-2 cursor-pointer"
                          @click="openBan(p)"
                        >
                          <Ban class="w-3.5 h-3.5" />封禁玩家
                        </button>
                      </div>
                    </div>
                  </div>
                </div>

                <div
                  v-else
                  class="px-5 py-2.5 flex items-center justify-between text-xs text-[var(--ink-3)] bg-[var(--bg-subtle)]/40 font-mono"
                  :class="idx === pactSlots.length - 1 ? 'rounded-b-xl' : ''"
                >
                  <span>{{ slotNo(idx) }} · 空槽</span>
                  <span>OPEN</span>
                </div>
              </template>

              <div v-if="!pactSlots.length" class="px-5 py-10 text-center text-xs text-[var(--ink-3)] rounded-b-xl">
                当前华约阵营暂无玩家
              </div>
            </div>
          </div>
        </div>

        <!-- 未分边玩家补充区 -->
        <div
          v-if="unassignedPlayers.length"
          class="rounded-xl border border-[var(--border)] bg-[var(--bg-surface)] [box-shadow:var(--shadow-card)] p-5 space-y-3"
        >
          <div class="text-xs font-medium text-[var(--ink-2)]">未分边 / 观战玩家（{{ unassignedPlayers.length }}）</div>
          <div class="grid grid-cols-1 md:grid-cols-2 gap-3">
            <div
              v-for="p in unassignedPlayers"
              :key="p.id"
              class="rounded-lg border border-[var(--border)] bg-[var(--bg-subtle)] px-4 py-2.5 flex items-center justify-between text-xs"
            >
              <div>
                <span class="font-medium text-[var(--ink)]">{{ p.name }}</span>
                <span class="font-mono text-[11px] text-[var(--ink-3)] ml-2">#{{ p.id }}</span>
              </div>
              <button
                type="button"
                class="rounded-lg border border-[var(--border)] bg-[var(--bg-surface)] hover:bg-[var(--cta-bg)] hover:text-[var(--cta-fg)] px-3 py-1 text-xs font-medium text-[var(--ink)] transition cursor-pointer"
                @click="emit('open-deck', { room: currentRoom.container, player: p })"
              >
                卡组
              </button>
            </div>
          </div>
        </div>
      </template>

      <!-- ========== 2. 全员列表模式 ========== -->
      <div
        v-else
        class="rounded-xl border border-[var(--border)] bg-[var(--bg-surface)] [box-shadow:var(--shadow-card)] overflow-hidden"
      >
        <div class="overflow-x-auto">
          <table class="w-full text-left text-xs">
            <thead class="bg-[var(--bg-subtle)] text-[var(--ink-2)] border-b border-[var(--border)]">
              <tr>
                <th class="px-5 py-3 font-medium">玩家</th>
                <th class="px-4 py-3 font-medium">阵营</th>
                <th class="px-4 py-3 font-medium">等级 / ELO</th>
                <th class="px-4 py-3 font-medium">师 / 状态</th>
                <th class="px-5 py-3 font-medium text-right">操作</th>
              </tr>
            </thead>
            <tbody class="divide-y divide-[var(--border)]">
              <tr v-for="p in filteredPlayers" :key="p.id || p.name" class="hover:bg-[var(--bg-hover)] transition">
                <td class="px-5 py-3">
                  <div class="font-medium text-sm text-[var(--ink)]">{{ p.name }}</div>
                  <div class="font-mono text-[11px] text-[var(--ink-3)]">#{{ p.id }}</div>
                </td>
                <td class="px-4 py-3">
                  <span
                    class="inline-flex items-center rounded-md px-2 py-0.5 text-[11px] font-medium border"
                    :class="
                      p.coalition === 0
                        ? 'bg-[var(--nato-soft)] border-[var(--nato-border)] text-[var(--nato)]'
                        : p.coalition === 1
                        ? 'bg-[var(--pact-soft)] border-[var(--pact-border)] text-[var(--pact)]'
                        : 'bg-[var(--bg-subtle)] border-[var(--border)] text-[var(--ink-2)]'
                    "
                  >
                    {{ p.coalition === 0 ? "北约 NATO" : p.coalition === 1 ? "华约 PACT" : "未分边" }}
                  </span>
                </td>
                <td class="px-4 py-3 font-mono tabular-nums">
                  <span class="text-[var(--ink-2)]">Lv.{{ p.level ?? "—" }}</span>
                  <span class="text-[var(--ink-3)] mx-1.5">/</span>
                  <span class="text-[var(--ink)] font-semibold">{{ p.elo ?? "—" }}</span>
                </td>
                <td class="px-4 py-3">
                  <div class="flex items-center gap-2">
                    <span class="text-[var(--ink-2)] truncate max-w-[220px]">
                      {{ p.division ? divNameMap[p.division] || `师 #${p.division}` : "未选师" }}
                    </span>
                    <span v-if="p.ready" class="text-[11px] font-medium text-[var(--ok)]">就绪</span>
                    <span v-if="(p.hits || 0) > 0" class="px-1.5 py-0.5 rounded bg-[var(--pact)] text-[10px] font-medium text-white">
                      禁卡 ×{{ p.hits }}
                    </span>
                  </div>
                </td>
                <td class="px-5 py-3">
                  <div class="flex items-center justify-end gap-1.5 flex-wrap">
                    <button
                      type="button"
                      class="inline-flex items-center gap-1 rounded-lg border border-[var(--border)] bg-[var(--bg-surface)] hover:bg-[var(--cta-bg)] hover:text-[var(--cta-fg)] px-2.5 py-1.5 text-xs font-medium text-[var(--ink)] cursor-pointer transition"
                      @click="emit('open-deck', { room: currentRoom.container, player: p })"
                    >
                      <Layers class="w-3.5 h-3.5" />卡组
                    </button>
                    <button
                      v-if="can('moderate', currentRoom.container)"
                      type="button"
                      class="rounded-lg border border-[var(--border)] bg-[var(--bg-surface)] hover:bg-[var(--bg-subtle)] px-2.5 py-1.5 text-xs text-[var(--ink-2)] hover:text-[var(--ink)] cursor-pointer"
                      @click="doSwitchSide(p)"
                    >
                      跳边
                    </button>
                    <button
                      v-if="can('moderate', currentRoom.container)"
                      type="button"
                      class="rounded-lg border border-[var(--border)] bg-[var(--bg-surface)] hover:bg-[var(--bg-subtle)] px-2.5 py-1.5 text-xs text-[var(--ink-2)] hover:text-[var(--ink)] cursor-pointer"
                      @click="openRename(p)"
                    >
                      改名
                    </button>
                    <button
                      v-if="can('moderate', currentRoom.container)"
                      type="button"
                      class="rounded-lg border border-[var(--border)] bg-[var(--warn-soft)] px-2.5 py-1.5 text-xs text-[var(--warn)] cursor-pointer"
                      @click="doKick(p)"
                    >
                      踢出
                    </button>
                    <button
                      v-if="can('ban', currentRoom.container)"
                      type="button"
                      class="rounded-lg border border-[var(--pact-border)] bg-[var(--pact-soft)] px-2.5 py-1.5 text-xs text-[var(--pact)] cursor-pointer"
                      @click="openBan(p)"
                    >
                      封禁
                    </button>
                  </div>
                </td>
              </tr>
              <tr v-if="!filteredPlayers.length">
                <td colspan="5" class="px-5 py-12 text-center text-[var(--ink-3)]">当前房间暂无在线玩家</td>
              </tr>
            </tbody>
          </table>
        </div>
      </div>
    </div>

    <!-- 封禁名单面板 -->
    <div
      v-if="bansOpen && currentRoom"
      class="rounded-xl border border-[var(--pact-border)] bg-[var(--bg-surface)] [box-shadow:var(--shadow-card)] p-5 space-y-3"
    >
      <div class="flex items-center justify-between">
        <h3 class="text-sm font-semibold text-[var(--pact)] flex items-center gap-2">
          <ShieldAlert class="w-4 h-4" />
          {{ currentRoom.container }} 持久化封禁名单
        </h3>
        <button
          type="button"
          class="inline-flex items-center gap-1.5 rounded-lg border border-[var(--border)] px-2.5 py-1 text-xs text-[var(--ink-2)] hover:text-[var(--ink)] cursor-pointer"
          @click="loadBans"
        >
          <RefreshCw class="w-3.5 h-3.5" :class="bansLoading ? 'animate-spin' : ''" />刷新
        </button>
      </div>
      <div v-if="!Object.keys(bansMap).length" class="text-xs text-[var(--ink-3)]">当前房间封禁名单为空。</div>
      <div v-else class="grid grid-cols-1 md:grid-cols-2 lg:grid-cols-3 gap-3">
        <div
          v-for="(endTs, pid) in bansMap"
          :key="pid"
          class="flex items-center justify-between rounded-lg border border-[var(--border)] bg-[var(--bg-subtle)] px-3.5 py-2.5 text-xs"
        >
          <div>
            <div class="font-mono font-medium text-[var(--ink)]">ID: {{ pid }}</div>
            <div class="text-[11px] text-[var(--ink-3)] mt-0.5">到期：{{ formatEndTs(endTs) }}</div>
          </div>
          <button
            type="button"
            class="rounded-lg border border-[var(--border)] bg-[var(--ok-soft)] px-2.5 py-1 text-xs font-medium text-[var(--ok)] cursor-pointer"
            @click="doUnban(pid)"
          >
            解封
          </button>
        </div>
      </div>
    </div>

    <!-- 改名弹窗 -->
    <div
      v-if="renameTarget"
      class="fixed inset-0 z-40 bg-black/50 flex items-center justify-center p-4"
      @click.self="renameTarget = null"
    >
      <div class="w-full max-w-sm rounded-2xl border border-[var(--border)] bg-[var(--bg-surface)] shadow-xl p-6 space-y-4">
        <h3 class="text-sm font-semibold text-[var(--ink)]">修改玩家昵称（#{{ renameTarget.id }}）</h3>
        <input
          v-model="renameVal"
          type="text"
          maxlength="40"
          placeholder="输入新昵称（1-40字符）"
          class="w-full rounded-lg border border-[var(--border)] bg-[var(--bg-subtle)] px-3 py-2 text-sm text-[var(--ink)] focus:border-[var(--border-strong)] focus:outline-none"
          @keyup.enter="submitRename"
        />
        <div class="flex justify-end gap-2">
          <button
            type="button"
            class="rounded-lg border border-[var(--border)] bg-[var(--bg-surface)] px-3.5 py-2 text-xs text-[var(--ink-2)] hover:text-[var(--ink)] cursor-pointer"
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
      class="fixed inset-0 z-40 bg-black/50 flex items-center justify-center p-4"
      @click.self="banTarget = null"
    >
      <div class="w-full max-w-md rounded-2xl border border-[var(--border)] bg-[var(--bg-surface)] shadow-xl p-6 space-y-4">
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
              class="w-24 rounded-lg border border-[var(--border)] bg-[var(--bg-subtle)] px-3 py-1.5 text-sm text-[var(--ink)] font-mono"
            />
            <button
              v-for="h in [1, 24, 168, 720, 8760]"
              :key="h"
              type="button"
              class="rounded-lg border border-[var(--border)] bg-[var(--bg-subtle)] hover:bg-[var(--bg-hover)] px-2.5 py-1.5 text-xs text-[var(--ink-2)] cursor-pointer"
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
              class="rounded-lg px-2.5 py-1 text-xs border cursor-pointer transition"
              :class="
                banRooms.includes(r.container)
                  ? 'bg-[var(--pact-soft)] border-[var(--pact-border)] text-[var(--pact)] font-medium'
                  : 'bg-[var(--bg-subtle)] border-[var(--border)] text-[var(--ink-2)]'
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
            class="rounded-lg border border-[var(--border)] bg-[var(--bg-surface)] px-3.5 py-2 text-xs text-[var(--ink-2)] cursor-pointer"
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
