<script setup lang="ts">
import { computed, ref, watch } from "vue";
import {
  ArrowLeftRight,
  Ban,
  Columns2,
  Edit3,
  Layers,
  List,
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

const { state, rooms, currentRoom, selectRoom, can, toast, maps, divisions, textOnly } = useAppState();
const viewMode = ref<"coalition" | "table">("coalition");
const search = ref("");
const busyKey = ref("");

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
  const n = Math.max(slotsPerSide.value, list.length);
  const out: Array<Player | null> = [...list];
  while (out.length < n) out.push(null);
  return out;
}

const natoSlots = computed(() => buildSlots(natoPlayers.value));
const pactSlots = computed(() => buildSlots(pactPlayers.value));

watch(
  () => currentRoom.value?.container,
  () => {
    bansMap.value = {};
    if (bansOpen.value) loadBans();
  }
);

async function doKick(p: Player) {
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
  <div class="space-y-4">
    <!-- 房间选择与模式切换条 -->
    <div class="flex flex-wrap items-center justify-between gap-3">
      <div class="flex flex-wrap items-center gap-1.5">
        <button
          v-for="r in rooms"
          :key="r.container"
          type="button"
          class="px-3 py-1.5 rounded text-xs font-medium border transition cursor-pointer flex items-center gap-2"
          :class="
            currentRoom?.container === r.container
              ? 'bg-[#1b1d22] border-[#c8a55a]/70 text-[#eceef2]'
              : 'bg-[#141518] border-[#26282e] text-[#8e939e] hover:border-[#3a3d46] hover:text-[#eceef2]'
          "
          @click="selectRoom(r.container)"
        >
          <span class="w-1.5 h-1.5 rounded-full" :class="r.running ? 'bg-[#63a375]' : 'bg-[#bf5049]'" />
          <span>{{ r.name || r.container }}</span>
          <span class="font-mono text-[11px] text-[#c8a55a] tabular-nums">{{ r.players_online }}/{{ r.players_max || 20 }}</span>
        </button>
      </div>

      <div class="flex items-center gap-2 flex-wrap">
        <div class="inline-flex rounded border border-[#26282e] bg-[#111215] p-0.5 text-xs">
          <button
            type="button"
            class="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-sm cursor-pointer transition"
            :class="viewMode === 'coalition' ? 'bg-[#c8a55a] text-[#14110b] font-semibold' : 'text-[#8e939e] hover:text-[#eceef2]'"
            @click="viewMode = 'coalition'"
          >
            <Columns2 class="w-3.5 h-3.5" />阵营双列
          </button>
          <button
            type="button"
            class="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-sm cursor-pointer transition"
            :class="viewMode === 'table' ? 'bg-[#c8a55a] text-[#14110b] font-semibold' : 'text-[#8e939e] hover:text-[#eceef2]'"
            @click="viewMode = 'table'"
          >
            <List class="w-3.5 h-3.5" />全员列表
          </button>
        </div>

        <div class="relative">
          <Search class="w-3.5 h-3.5 text-[#5b606b] absolute left-2.5 top-1/2 -translate-y-1/2" />
          <input
            v-model="search"
            type="text"
            placeholder="搜玩家 / ID / 师名..."
            class="rounded border border-[#26282e] bg-[#111215] pl-8 pr-3 py-1.5 text-xs text-[#eceef2] placeholder-[#5b606b] focus:border-[#c8a55a] focus:outline-none w-44"
          />
        </div>

        <button
          v-if="currentRoom && can('ban', currentRoom.container)"
          type="button"
          class="inline-flex items-center gap-1.5 rounded border border-[#2a2d35] bg-[#141518] hover:border-[#c8a55a]/50 px-3 py-1.5 text-xs text-[#cfd3dc] cursor-pointer"
          @click="
            bansOpen = !bansOpen;
            if (bansOpen) loadBans();
          "
        >
          <ShieldAlert class="w-3.5 h-3.5 text-[#c8a55a]" />
          {{ bansOpen ? "收起封禁" : "封禁名单" }}
        </button>
      </div>
    </div>

    <div v-if="currentRoom" class="space-y-3">
      <!-- 房间概要栏 -->
      <div class="rounded border border-[#26282e] bg-[#141518] px-4 py-2.5 flex flex-wrap items-center justify-between gap-2 text-xs">
        <div class="flex items-center gap-2.5 flex-wrap">
          <span class="font-semibold text-[#eceef2]">{{ currentRoom.name || currentRoom.container }}</span>
          <span class="font-mono text-[11px] text-[#6d727d]">{{ currentRoom.container }}</span>
          <span class="text-[#3a3d46]">·</span>
          <span class="text-[#c8a55a]">{{ maps[currentRoom.map] || currentRoom.map }}</span>
          <span class="px-2 py-0.5 rounded-sm border border-[#2a2d35] bg-[#0f1013] text-[11px] text-[#9ea4af]">
            {{ currentRoom.phase || "未知阶段" }}
          </span>
        </div>
        <span class="text-[11px] text-[#6d727d]">点击任意玩家行直接打开 8 排卡组查看与单卡实时修改</span>
      </div>

      <!-- ========== 1. 阵营双列审核视图（默认） ========== -->
      <template v-if="viewMode === 'coalition'">
        <!-- 双方人数与均分 ELO 对比条 -->
        <div class="grid grid-cols-1 md:grid-cols-11 gap-2 items-stretch">
          <div class="md:col-span-5 rounded border border-[#26282e] border-t-2 border-t-[#4a80b5] bg-[#141518] px-4 py-2.5 flex items-center justify-between">
            <div>
              <div class="text-xs font-semibold text-[#7da9d4] tracking-wide">北约联军 NATO</div>
              <div class="text-[11px] text-[#8e939e] mt-0.5 tabular-nums">
                在线 {{ natoStats.count }} / {{ slotsPerSide }} · 就绪 {{ natoStats.readyCount }} 人
              </div>
            </div>
            <div class="text-right">
              <div class="text-[10px] uppercase tracking-wider text-[#6d727d] font-mono">AVG ELO</div>
              <div class="text-lg font-bold font-mono text-[#eceef2] tabular-nums">
                {{ natoStats.avgElo ?? "—" }}
              </div>
            </div>
          </div>

          <div class="md:col-span-1 rounded border border-[#26282e] bg-[#111215] px-2 py-2 flex flex-col items-center justify-center text-center">
            <span class="text-[10px] font-mono text-[#6d727d]">VS</span>
            <span
              v-if="eloDiff !== null"
              class="text-[11px] font-mono font-semibold tabular-nums mt-0.5"
              :class="Math.abs(eloDiff) <= 50 ? 'text-[#63a375]' : 'text-[#c8a55a]'"
            >
              {{ eloDiff === 0 ? "均势" : eloDiff > 0 ? `蓝+${eloDiff}` : `红+${Math.abs(eloDiff)}` }}
            </span>
          </div>

          <div class="md:col-span-5 rounded border border-[#26282e] border-t-2 border-t-[#bf5049] bg-[#141518] px-4 py-2.5 flex items-center justify-between">
            <div>
              <div class="text-xs font-semibold text-[#d67a74] tracking-wide">华约部队 PACT</div>
              <div class="text-[11px] text-[#8e939e] mt-0.5 tabular-nums">
                在线 {{ pactStats.count }} / {{ slotsPerSide }} · 就绪 {{ pactStats.readyCount }} 人
              </div>
            </div>
            <div class="text-right">
              <div class="text-[10px] uppercase tracking-wider text-[#6d727d] font-mono">AVG ELO</div>
              <div class="text-lg font-bold font-mono text-[#eceef2] tabular-nums">
                {{ pactStats.avgElo ?? "—" }}
              </div>
            </div>
          </div>
        </div>

        <!-- 10v10 双列槽位 -->
        <div class="grid grid-cols-1 xl:grid-cols-2 gap-4">
          <!-- 左列：北约 -->
          <div class="space-y-1.5">
            <template v-for="(p, idx) in natoSlots" :key="p ? p.id : `nato-empty-${idx}`">
              <div
                v-if="p"
                class="group rounded border border-[#26282e] border-l-[3px] border-l-[#4a80b5] bg-[#141518] hover:border-[#3d424d] hover:bg-[#191b20] transition px-3 py-2 flex items-center justify-between gap-2"
              >
                <div
                  class="flex items-center gap-2.5 min-w-0 flex-1 cursor-pointer"
                  @click="emit('open-deck', { room: currentRoom.container, player: p })"
                >
                  <span class="font-mono text-[11px] text-[#5b606b] w-5 shrink-0 tabular-nums">{{ slotNo(idx) }}</span>
                  <img
                    v-if="!textOnly && p.division"
                    :src="`/images/divisions/${p.division}.webp?v=${encodeURIComponent(dataVersion)}`"
                    alt=""
                    class="w-8 h-8 rounded-sm border border-[#2a2d35] bg-[#0d0e10] object-contain shrink-0"
                    @error="($event.target as HTMLImageElement).style.display = 'none'"
                  />
                  <div class="min-w-0 flex-1">
                    <div class="flex items-center gap-1.5">
                      <span
                        class="w-1.5 h-1.5 rounded-full shrink-0"
                        :class="p.ready ? 'bg-[#63a375]' : 'bg-[#464a54]'"
                        :title="p.ready ? '已就绪' : '未就绪'"
                      />
                      <span class="text-xs font-semibold text-[#eceef2] truncate">{{ p.name }}</span>
                      <span class="font-mono text-[10px] text-[#6d727d]">#{{ p.id }}</span>
                      <span
                        v-if="(p.hits || 0) > 0"
                        class="px-1.5 py-0.2 rounded-sm bg-[#bf5049] text-[10px] font-semibold text-white shrink-0"
                      >
                        禁卡×{{ p.hits }}
                      </span>
                    </div>
                    <div class="text-[11px] text-[#8e939e] truncate mt-0.5">
                      {{ p.division ? divNameMap[p.division] || `师 #${p.division}` : "未选师" }}
                    </div>
                  </div>
                </div>

                <div class="flex items-center gap-3 shrink-0">
                  <div class="text-right tabular-nums leading-tight">
                    <div class="font-mono text-xs font-semibold text-[#c8a55a]">{{ p.elo ?? "—" }}</div>
                    <div class="font-mono text-[10px] text-[#6d727d]">Lv.{{ p.level ?? "—" }}</div>
                  </div>

                  <div class="flex items-center gap-1">
                    <button
                      type="button"
                      class="inline-flex items-center gap-1 rounded-sm border border-[#c8a55a]/40 bg-[#1e1a12] hover:bg-[#c8a55a] hover:text-[#14110b] px-2 py-1 text-[11px] font-medium text-[#e4c47a] transition cursor-pointer"
                      @click="emit('open-deck', { room: currentRoom.container, player: p })"
                    >
                      <Layers class="w-3 h-3" />卡组
                    </button>
                    <button
                      v-if="can('moderate', currentRoom.container)"
                      type="button"
                      :disabled="busyKey === `side-${p.id}`"
                      class="rounded-sm border border-[#2a2d35] bg-[#181a1f] hover:border-[#4a80b5] p-1 text-[#9ea4af] hover:text-[#eceef2] cursor-pointer"
                      title="跳边到华约"
                      @click="doSwitchSide(p)"
                    >
                      <ArrowLeftRight class="w-3.5 h-3.5" />
                    </button>
                    <button
                      v-if="can('moderate', currentRoom.container)"
                      type="button"
                      class="rounded-sm border border-[#2a2d35] bg-[#181a1f] hover:border-[#5b606b] p-1 text-[#9ea4af] hover:text-[#eceef2] cursor-pointer"
                      title="改名"
                      @click="openRename(p)"
                    >
                      <Edit3 class="w-3.5 h-3.5" />
                    </button>
                    <button
                      v-if="can('moderate', currentRoom.container)"
                      type="button"
                      :disabled="busyKey === `kick-${p.id}`"
                      class="rounded-sm border border-[#2a2d35] bg-[#181a1f] hover:border-[#c8a55a] p-1 text-[#c8a55a] cursor-pointer"
                      title="踢出房间"
                      @click="doKick(p)"
                    >
                      <UserMinus class="w-3.5 h-3.5" />
                    </button>
                    <button
                      v-if="can('ban', currentRoom.container)"
                      type="button"
                      class="rounded-sm border border-[#2a2d35] bg-[#181a1f] hover:border-[#bf5049] p-1 text-[#d67a74] cursor-pointer"
                      title="封禁"
                      @click="openBan(p)"
                    >
                      <Ban class="w-3.5 h-3.5" />
                    </button>
                  </div>
                </div>
              </div>

              <div
                v-else
                class="rounded border border-dashed border-[#22242a] bg-[#101114] px-3 py-2.5 flex items-center justify-between text-[11px] text-[#4c515c] font-mono"
              >
                <span>{{ slotNo(idx) }} · 空槽</span>
                <span>OPEN SLOT</span>
              </div>
            </template>
          </div>

          <!-- 右列：华约 -->
          <div class="space-y-1.5">
            <template v-for="(p, idx) in pactSlots" :key="p ? p.id : `pact-empty-${idx}`">
              <div
                v-if="p"
                class="group rounded border border-[#26282e] border-l-[3px] border-l-[#bf5049] bg-[#141518] hover:border-[#3d424d] hover:bg-[#191b20] transition px-3 py-2 flex items-center justify-between gap-2"
              >
                <div
                  class="flex items-center gap-2.5 min-w-0 flex-1 cursor-pointer"
                  @click="emit('open-deck', { room: currentRoom.container, player: p })"
                >
                  <span class="font-mono text-[11px] text-[#5b606b] w-5 shrink-0 tabular-nums">{{ slotNo(idx) }}</span>
                  <img
                    v-if="!textOnly && p.division"
                    :src="`/images/divisions/${p.division}.webp?v=${encodeURIComponent(dataVersion)}`"
                    alt=""
                    class="w-8 h-8 rounded-sm border border-[#2a2d35] bg-[#0d0e10] object-contain shrink-0"
                    @error="($event.target as HTMLImageElement).style.display = 'none'"
                  />
                  <div class="min-w-0 flex-1">
                    <div class="flex items-center gap-1.5">
                      <span
                        class="w-1.5 h-1.5 rounded-full shrink-0"
                        :class="p.ready ? 'bg-[#63a375]' : 'bg-[#464a54]'"
                        :title="p.ready ? '已就绪' : '未就绪'"
                      />
                      <span class="text-xs font-semibold text-[#eceef2] truncate">{{ p.name }}</span>
                      <span class="font-mono text-[10px] text-[#6d727d]">#{{ p.id }}</span>
                      <span
                        v-if="(p.hits || 0) > 0"
                        class="px-1.5 py-0.2 rounded-sm bg-[#bf5049] text-[10px] font-semibold text-white shrink-0"
                      >
                        禁卡×{{ p.hits }}
                      </span>
                    </div>
                    <div class="text-[11px] text-[#8e939e] truncate mt-0.5">
                      {{ p.division ? divNameMap[p.division] || `师 #${p.division}` : "未选师" }}
                    </div>
                  </div>
                </div>

                <div class="flex items-center gap-3 shrink-0">
                  <div class="text-right tabular-nums leading-tight">
                    <div class="font-mono text-xs font-semibold text-[#c8a55a]">{{ p.elo ?? "—" }}</div>
                    <div class="font-mono text-[10px] text-[#6d727d]">Lv.{{ p.level ?? "—" }}</div>
                  </div>

                  <div class="flex items-center gap-1">
                    <button
                      type="button"
                      class="inline-flex items-center gap-1 rounded-sm border border-[#c8a55a]/40 bg-[#1e1a12] hover:bg-[#c8a55a] hover:text-[#14110b] px-2 py-1 text-[11px] font-medium text-[#e4c47a] transition cursor-pointer"
                      @click="emit('open-deck', { room: currentRoom.container, player: p })"
                    >
                      <Layers class="w-3 h-3" />卡组
                    </button>
                    <button
                      v-if="can('moderate', currentRoom.container)"
                      type="button"
                      :disabled="busyKey === `side-${p.id}`"
                      class="rounded-sm border border-[#2a2d35] bg-[#181a1f] hover:border-[#4a80b5] p-1 text-[#9ea4af] hover:text-[#eceef2] cursor-pointer"
                      title="跳边到北约"
                      @click="doSwitchSide(p)"
                    >
                      <ArrowLeftRight class="w-3.5 h-3.5" />
                    </button>
                    <button
                      v-if="can('moderate', currentRoom.container)"
                      type="button"
                      class="rounded-sm border border-[#2a2d35] bg-[#181a1f] hover:border-[#5b606b] p-1 text-[#9ea4af] hover:text-[#eceef2] cursor-pointer"
                      title="改名"
                      @click="openRename(p)"
                    >
                      <Edit3 class="w-3.5 h-3.5" />
                    </button>
                    <button
                      v-if="can('moderate', currentRoom.container)"
                      type="button"
                      :disabled="busyKey === `kick-${p.id}`"
                      class="rounded-sm border border-[#2a2d35] bg-[#181a1f] hover:border-[#c8a55a] p-1 text-[#c8a55a] cursor-pointer"
                      title="踢出房间"
                      @click="doKick(p)"
                    >
                      <UserMinus class="w-3.5 h-3.5" />
                    </button>
                    <button
                      v-if="can('ban', currentRoom.container)"
                      type="button"
                      class="rounded-sm border border-[#2a2d35] bg-[#181a1f] hover:border-[#bf5049] p-1 text-[#d67a74] cursor-pointer"
                      title="封禁"
                      @click="openBan(p)"
                    >
                      <Ban class="w-3.5 h-3.5" />
                    </button>
                  </div>
                </div>
              </div>

              <div
                v-else
                class="rounded border border-dashed border-[#22242a] bg-[#101114] px-3 py-2.5 flex items-center justify-between text-[11px] text-[#4c515c] font-mono"
              >
                <span>{{ slotNo(idx) }} · 空槽</span>
                <span>OPEN SLOT</span>
              </div>
            </template>
          </div>
        </div>

        <!-- 未分边玩家补充区 -->
        <div
          v-if="unassignedPlayers.length"
          class="rounded border border-[#26282e] bg-[#141518] p-3 space-y-2"
        >
          <div class="text-xs font-medium text-[#8e939e]">未分边 / 观战玩家（{{ unassignedPlayers.length }}）</div>
          <div class="grid grid-cols-1 md:grid-cols-2 gap-2">
            <div
              v-for="p in unassignedPlayers"
              :key="p.id"
              class="rounded border border-[#26282e] bg-[#111215] px-3 py-2 flex items-center justify-between text-xs"
            >
              <div>
                <span class="font-medium text-[#eceef2]">{{ p.name }}</span>
                <span class="font-mono text-[11px] text-[#6d727d] ml-1.5">#{{ p.id }}</span>
              </div>
              <button
                type="button"
                class="rounded-sm border border-[#c8a55a]/40 bg-[#1e1a12] px-2 py-1 text-[11px] text-[#e4c47a] cursor-pointer"
                @click="emit('open-deck', { room: currentRoom.container, player: p })"
              >
                卡组
              </button>
            </div>
          </div>
        </div>
      </template>

      <!-- ========== 2. 全员列表模式 ========== -->
      <div v-else class="rounded border border-[#26282e] bg-[#141518] overflow-hidden">
        <div class="overflow-x-auto">
          <table class="w-full text-left text-xs">
            <thead class="bg-[#101114] text-[#8e939e] border-b border-[#26282e]">
              <tr>
                <th class="px-4 py-2.5 font-medium">玩家</th>
                <th class="px-3 py-2.5 font-medium">阵营</th>
                <th class="px-3 py-2.5 font-medium">等级 / ELO</th>
                <th class="px-3 py-2.5 font-medium">师 / 状态</th>
                <th class="px-4 py-2.5 font-medium text-right">操作</th>
              </tr>
            </thead>
            <tbody class="divide-y divide-[#22242a]">
              <tr v-for="p in filteredPlayers" :key="p.id || p.name" class="hover:bg-[#191b20]">
                <td class="px-4 py-2.5">
                  <div class="font-medium text-[#eceef2]">{{ p.name }}</div>
                  <div class="font-mono text-[11px] text-[#6d727d]">#{{ p.id }}</div>
                </td>
                <td class="px-3 py-2.5">
                  <span
                    class="inline-flex items-center rounded-sm px-2 py-0.5 text-[11px] font-medium border"
                    :class="
                      p.coalition === 0
                        ? 'bg-[#121a24] border-[#4a80b5]/50 text-[#7da9d4]'
                        : p.coalition === 1
                        ? 'bg-[#211415] border-[#bf5049]/50 text-[#d67a74]'
                        : 'bg-[#181a1f] border-[#2a2d35] text-[#8e939e]'
                    "
                  >
                    {{ p.coalition === 0 ? "北约 NATO" : p.coalition === 1 ? "华约 PACT" : "未分边" }}
                  </span>
                </td>
                <td class="px-3 py-2.5 font-mono tabular-nums">
                  <span class="text-[#cfd3dc]">Lv.{{ p.level ?? "—" }}</span>
                  <span class="text-[#464a54] mx-1">/</span>
                  <span class="text-[#c8a55a] font-semibold">{{ p.elo ?? "—" }}</span>
                </td>
                <td class="px-3 py-2.5">
                  <div class="flex items-center gap-2">
                    <span class="text-[#cfd3dc] truncate max-w-[200px]">
                      {{ p.division ? divNameMap[p.division] || `师 #${p.division}` : "未选师" }}
                    </span>
                    <span v-if="p.ready" class="text-[11px] text-[#63a375]">就绪</span>
                    <span v-if="(p.hits || 0) > 0" class="px-1.5 rounded-sm bg-[#bf5049] text-[10px] text-white">
                      禁卡×{{ p.hits }}
                    </span>
                  </div>
                </td>
                <td class="px-4 py-2.5">
                  <div class="flex items-center justify-end gap-1.5 flex-wrap">
                    <button
                      type="button"
                      class="inline-flex items-center gap-1 rounded-sm border border-[#c8a55a]/40 bg-[#1e1a12] hover:bg-[#c8a55a] hover:text-[#14110b] px-2.5 py-1 text-xs font-medium text-[#e4c47a] cursor-pointer"
                      @click="emit('open-deck', { room: currentRoom.container, player: p })"
                    >
                      <Layers class="w-3.5 h-3.5" />卡组
                    </button>
                    <button
                      v-if="can('moderate', currentRoom.container)"
                      type="button"
                      class="rounded-sm border border-[#2a2d35] bg-[#181a1f] hover:border-[#4a80b5] px-2 py-1 text-[#cfd3dc] cursor-pointer"
                      @click="doSwitchSide(p)"
                    >
                      跳边
                    </button>
                    <button
                      v-if="can('moderate', currentRoom.container)"
                      type="button"
                      class="rounded-sm border border-[#2a2d35] bg-[#181a1f] px-2 py-1 text-[#cfd3dc] cursor-pointer"
                      @click="openRename(p)"
                    >
                      改名
                    </button>
                    <button
                      v-if="can('moderate', currentRoom.container)"
                      type="button"
                      class="rounded-sm border border-[#4a3a1e] bg-[#1e1911] px-2 py-1 text-[#c8a55a] cursor-pointer"
                      @click="doKick(p)"
                    >
                      踢出
                    </button>
                    <button
                      v-if="can('ban', currentRoom.container)"
                      type="button"
                      class="rounded-sm border border-[#4f2624] bg-[#211313] px-2 py-1 text-[#d67a74] cursor-pointer"
                      @click="openBan(p)"
                    >
                      封禁
                    </button>
                  </div>
                </td>
              </tr>
              <tr v-if="!filteredPlayers.length">
                <td colspan="5" class="px-4 py-10 text-center text-[#6d727d]">当前房间暂无在线玩家</td>
              </tr>
            </tbody>
          </table>
        </div>
      </div>
    </div>

    <!-- 封禁名单面板 -->
    <div
      v-if="bansOpen && currentRoom"
      class="rounded border border-[#4f2624] bg-[#171213] p-4 space-y-3"
    >
      <div class="flex items-center justify-between">
        <h3 class="text-xs font-semibold text-[#e39b96] flex items-center gap-1.5">
          <ShieldAlert class="w-4 h-4" />
          {{ currentRoom.container }} 持久化封禁名单
        </h3>
        <button
          type="button"
          class="inline-flex items-center gap-1 text-xs text-[#8e939e] hover:text-[#eceef2] cursor-pointer"
          @click="loadBans"
        >
          <RefreshCw class="w-3.5 h-3.5" :class="bansLoading ? 'animate-spin' : ''" />刷新
        </button>
      </div>
      <div v-if="!Object.keys(bansMap).length" class="text-xs text-[#6d727d]">当前房间封禁名单为空。</div>
      <div v-else class="grid grid-cols-1 md:grid-cols-2 lg:grid-cols-3 gap-2">
        <div
          v-for="(endTs, pid) in bansMap"
          :key="pid"
          class="flex items-center justify-between rounded border border-[#2a2d35] bg-[#111215] px-3 py-2 text-xs"
        >
          <div>
            <div class="font-mono text-[#eceef2]">ID: {{ pid }}</div>
            <div class="text-[11px] text-[#6d727d]">到期：{{ formatEndTs(endTs) }}</div>
          </div>
          <button
            type="button"
            class="rounded-sm border border-[#2e4c36] bg-[#142118] px-2 py-1 text-[11px] text-[#7cc28f] cursor-pointer"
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
      class="fixed inset-0 z-40 bg-black/75 flex items-center justify-center p-4"
      @click.self="renameTarget = null"
    >
      <div class="w-full max-w-sm rounded border border-[#323640] bg-[#141518] p-5 space-y-4">
        <h3 class="text-sm font-semibold text-[#eceef2]">修改玩家昵称（#{{ renameTarget.id }}）</h3>
        <input
          v-model="renameVal"
          type="text"
          maxlength="40"
          placeholder="输入新昵称（1-40字符）"
          class="w-full rounded border border-[#2a2d35] bg-[#0f1013] px-3 py-2 text-sm text-[#eceef2] focus:border-[#c8a55a] focus:outline-none"
          @keyup.enter="submitRename"
        />
        <div class="flex justify-end gap-2">
          <button
            type="button"
            class="rounded border border-[#2a2d35] bg-[#181a1f] px-3 py-1.5 text-xs text-[#b5bac4] cursor-pointer"
            @click="renameTarget = null"
          >
            取消
          </button>
          <button
            type="button"
            class="rounded bg-[#c8a55a] hover:bg-[#d6b56c] px-3.5 py-1.5 text-xs font-semibold text-[#14110b] cursor-pointer"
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
      class="fixed inset-0 z-40 bg-black/75 flex items-center justify-center p-4"
      @click.self="banTarget = null"
    >
      <div class="w-full max-w-md rounded border border-[#4f2624] bg-[#141518] p-5 space-y-4">
        <h3 class="text-sm font-semibold text-[#e39b96]">
          封禁玩家：{{ banTarget.name }}（#{{ banTarget.id }}）
        </h3>
        <div class="space-y-1.5">
          <label class="text-xs text-[#b5bac4]">封禁时长（小时）</label>
          <div class="flex items-center gap-2">
            <input
              v-model.number="banHours"
              type="number"
              min="1"
              max="87600"
              class="w-28 rounded border border-[#2a2d35] bg-[#0f1013] px-3 py-1.5 text-sm text-[#eceef2] font-mono"
            />
            <button
              v-for="h in [1, 24, 168, 720, 8760]"
              :key="h"
              type="button"
              class="rounded-sm border border-[#2a2d35] bg-[#181a1f] px-2 py-1 text-[11px] text-[#cfd3dc] cursor-pointer"
              @click="banHours = h"
            >
              {{ h === 1 ? "1时" : h === 24 ? "1天" : h === 168 ? "7天" : h === 720 ? "30天" : "1年" }}
            </button>
          </div>
        </div>
        <div class="space-y-1.5">
          <label class="text-xs text-[#b5bac4]">同步持久化封禁的房间</label>
          <div class="flex flex-wrap gap-1.5 max-h-36 overflow-y-auto">
            <button
              v-for="r in rooms.filter((rm) => can('ban', rm.container))"
              :key="r.container"
              type="button"
              class="rounded-sm px-2.5 py-1 text-xs border cursor-pointer"
              :class="
                banRooms.includes(r.container)
                  ? 'bg-[#2b1516] border-[#bf5049] text-[#f0b4b0]'
                  : 'bg-[#0f1013] border-[#2a2d35] text-[#8e939e]'
              "
              @click="toggleBanRoom(r.container)"
            >
              {{ r.container }}
            </button>
          </div>
        </div>
        <div class="flex justify-end gap-2">
          <button
            type="button"
            class="rounded border border-[#2a2d35] bg-[#181a1f] px-3 py-1.5 text-xs text-[#b5bac4] cursor-pointer"
            @click="banTarget = null"
          >
            取消
          </button>
          <button
            type="button"
            class="rounded bg-[#bf5049] hover:bg-[#cf6059] px-4 py-1.5 text-xs font-semibold text-white cursor-pointer"
            @click="submitBan"
          >
            确认封禁
          </button>
        </div>
      </div>
    </div>
  </div>
</template>
