<script setup lang="ts">
import { computed, ref } from "vue";
import {
  Activity,
  ChevronRight,
  Map as MapIcon,
  Radio,
  RotateCcw,
  Search,
  Server,
  ShieldCheck,
  Sliders,
  UserSearch,
  Users,
  Wifi,
  WifiOff,
  X,
} from "lucide-vue-next";
import { api } from "../api";
import { useAppState } from "../composables/useAppState";
import { clock, describe } from "../model";
import type { Player, Room } from "../types";
import { formatMapTitle } from "../utils/mapMeta";
import { matchesFuzzyQuery } from "../utils/playerSearch";

const { state, rooms, totalOnline, maps, divisions, roomDisplayName, can, selectRoom, toast, askConfirm } = useAppState();
const restartingRoom = ref("");

async function restartRoomCard(r: Room) {
  const onlineWarn =
    r.players_online > 0
      ? `\n\n⚠ 当前房内有 ${r.players_online} 名玩家在线，重启将强制断开所有玩家连接！`
      : "\n\n当前房间暂无在线玩家，可安全重启。";
  if (
    !(await askConfirm({
      title: "重启房间",
      message: `确定要重启房间「${roomDisplayName(r.container)}」吗？${onlineWarn}`,
      confirmText: r.players_online > 0 ? `仍要重启（${r.players_online}人在线）` : "确认重启",
      danger: true,
    }))
  ) {
    return;
  }
  restartingRoom.value = r.container;
  try {
    await api.restartRoom(r.container);
    toast(`已向 ${roomDisplayName(r.container)} 发送重启指令`, "success");
  } catch (e: any) {
    toast(e?.message || "重启房间失败", "error");
  } finally {
    restartingRoom.value = "";
  }
}

type StatusFilter = "all" | "active" | "running" | "offline";

const statusFilter = ref<StatusFilter>("all");
const roomSearch = ref("");
const globalPlayerSearch = ref("");

const divNameMap = computed(() => {
  const m: Record<number, string> = {};
  for (const d of divisions.value) m[d.id] = d.zh || d.name;
  return m;
});

const runningCount = computed(() => rooms.value.filter((r) => r.running).length);
const activeCount = computed(() => rooms.value.filter((r) => r.running && r.players_online > 0).length);
const offlineCount = computed(() => rooms.value.filter((r) => !r.running).length);
const siteEntries = computed(() => Object.entries(state.value.status || {}));
const recentLogs = computed(() => [...state.value.log].reverse().slice(0, 40));

const STATUS_TABS = computed<Array<{ key: StatusFilter; label: string; count: number }>>(() => [
  { key: "all", label: "全部", count: rooms.value.length },
  { key: "active", label: "有人", count: activeCount.value },
  { key: "running", label: "运行", count: runningCount.value },
  { key: "offline", label: "离线", count: offlineCount.value },
]);

function mapLabel(code: string) {
  if (!code) return "未知地图";
  return formatMapTitle(maps.value[code] || code, code);
}

const filteredRooms = computed(() => {
  const q = roomSearch.value.trim();
  const list = rooms.value.filter((r) => {
    if (statusFilter.value === "active" && !(r.running && r.players_online > 0)) return false;
    if (statusFilter.value === "running" && !r.running) return false;
    if (statusFilter.value === "offline" && r.running) return false;
    if (!q) return true;
    return matchesFuzzyQuery(q, [
      r.name,
      r.container,
      r.site,
      maps.value[r.map],
      mapLabel(r.map),
      r.map,
      r.phase,
    ]);
  });
  return [...list].sort((a, b) => {
    if (a.running !== b.running) return a.running ? -1 : 1;
    if (b.players_online !== a.players_online) return b.players_online - a.players_online;
    return roomDisplayName(a.container).localeCompare(roomDisplayName(b.container), "zh-CN");
  });
});

interface GlobalPlayerHit {
  room: Room;
  player: Player;
  divLabel: string;
}

const globalPlayerHits = computed<GlobalPlayerHit[]>(() => {
  const q = globalPlayerSearch.value.trim();
  if (!q) return [];
  const hits: GlobalPlayerHit[] = [];
  for (const r of rooms.value) {
    for (const p of r.players || []) {
      const divLabel = p.division ? divNameMap.value[p.division] || `师 #${p.division}` : "";
      if (
        matchesFuzzyQuery(q, [
          p.name,
          p.original_name,
          p.id,
          p.steam_id,
          p.division,
          divLabel,
        ])
      ) {
        hits.push({ room: r, player: p, divLabel: divLabel || "未选师" });
      }
    }
  }
  return hits;
});

function jumpToPlayer(container: string, p: Player) {
  const focus = p.name || p.id;
  selectRoom(container, "players", focus);
}
</script>

<template>
  <div class="space-y-6">
    <!-- 顶部指标条 -->
    <div class="grid grid-cols-2 lg:grid-cols-4 gap-4">
      <div class="surface-card rounded-2xl p-5">
        <div class="flex items-center justify-between text-xs text-[var(--ink-2)]">
          <span>授权房间数</span>
          <Server class="w-4 h-4 text-[var(--ink-3)]" />
        </div>
        <div class="mt-2.5 flex items-baseline gap-2.5 tabular-nums">
          <span class="text-2xl font-semibold font-mono text-[var(--ink)]">{{ rooms.length }}</span>
          <span class="text-xs font-medium text-[var(--ok)]">{{ runningCount }} 运行中</span>
        </div>
      </div>

      <div class="surface-card rounded-2xl p-5">
        <div class="flex items-center justify-between text-xs text-[var(--ink-2)]">
          <span>全服在线人数</span>
          <Users class="w-4 h-4 text-[var(--ink-3)]" />
        </div>
        <div class="mt-2.5 flex items-baseline gap-2.5 tabular-nums">
          <span class="text-2xl font-semibold font-mono text-[var(--ink)]">{{ totalOnline }}</span>
          <span class="text-xs text-[var(--ink-3)]">单源权威名单</span>
        </div>
      </div>

      <div class="surface-card rounded-2xl p-5">
        <div class="flex items-center justify-between text-xs text-[var(--ink-2)]">
          <span>节点健康与延迟</span>
          <Radio class="w-4 h-4 text-[var(--ink-3)]" />
        </div>
        <div class="mt-2.5 flex flex-wrap gap-1.5">
          <span
            v-for="[name, st] in siteEntries"
            :key="name"
            class="inline-flex items-center gap-1 rounded-md px-2 py-0.5 text-xs font-mono border tabular-nums"
            :class="
              st.ok
                ? 'bg-[var(--ok-soft)] border-[var(--border)] text-[var(--ok)]'
                : 'bg-[var(--pact-soft)] border-[var(--pact-border)] text-[var(--pact)]'
            "
          >
            <Wifi v-if="st.ok" class="w-3 h-3" />
            <WifiOff v-else class="w-3 h-3" />
            {{ name }}
            <span v-if="st.latency_ms != null">{{ st.latency_ms }}ms</span>
          </span>
          <span v-if="!siteEntries.length" class="text-xs text-[var(--ink-3)]">等待节点同步...</span>
        </div>
      </div>

      <div class="surface-card rounded-2xl p-5">
        <div class="flex items-center justify-between text-xs text-[var(--ink-2)]">
          <span>同步序号与版本</span>
          <Activity class="w-4 h-4 text-[var(--ink-3)]" />
        </div>
        <div class="mt-2.5 flex items-baseline gap-2.5 tabular-nums font-mono">
          <span class="text-2xl font-semibold text-[var(--ink)]">#{{ state.seq }}</span>
          <span class="text-xs text-[var(--ink-2)] truncate">{{ state.data_version }}</span>
        </div>
      </div>
    </div>

    <!-- 全服跨房找人框 -->
    <div class="surface-card rounded-2xl p-4 space-y-3">
      <div class="flex flex-wrap items-center gap-3">
        <div class="flex items-center gap-2 text-xs font-semibold text-[var(--ink)] shrink-0">
          <UserSearch class="w-4 h-4 text-[var(--accent)]" />
          <span>全服跨房找人</span>
        </div>
        <div class="relative flex-1 min-w-[220px]">
          <Search class="w-3.5 h-3.5 text-[var(--ink-3)] absolute left-3 top-1/2 -translate-y-1/2" />
          <input
            v-model="globalPlayerSearch"
            type="text"
            placeholder="跨所有房间秒找玩家：支持昵称 / 原名 / 欧根 ID / SteamID / 师名（如 DDR / wei）..."
            class="surface-control w-full rounded-xl pl-9 pr-8 py-2 text-xs text-[var(--ink)] placeholder-[var(--ink-3)] focus:outline-none"
          />
          <button
            v-if="globalPlayerSearch"
            type="button"
            aria-label="清空找人输入"
            class="absolute right-2.5 top-1/2 -translate-y-1/2 text-[var(--ink-3)] hover:text-[var(--ink)] cursor-pointer"
            @click="globalPlayerSearch = ''"
          >
            <X class="w-3.5 h-3.5" />
          </button>
        </div>
        <span
          v-if="globalPlayerSearch.trim()"
          class="text-xs font-mono text-[var(--ink-2)] tabular-nums shrink-0"
        >
          命中 {{ globalPlayerHits.length }} 人
        </span>
      </div>

      <div v-if="globalPlayerSearch.trim()" class="pt-1">
        <div
          v-if="!globalPlayerHits.length"
          class="rounded-xl bg-[var(--bg-subtle)]/60 py-5 text-center text-xs text-[var(--ink-3)]"
        >
          全服在线玩家中未找到「{{ globalPlayerSearch.trim() }}」
        </div>
        <div v-else class="grid grid-cols-1 md:grid-cols-2 xl:grid-cols-3 gap-2 max-h-60 overflow-y-auto">
          <button
            v-for="hit in globalPlayerHits"
            :key="`${hit.room.container}-${hit.player.id || hit.player.name}`"
            type="button"
            class="btn-tactile rounded-xl bg-[var(--bg-subtle)] hover:bg-[var(--bg-hover)] px-3 py-2.5 text-left flex items-center justify-between gap-2.5 cursor-pointer"
            @click="jumpToPlayer(hit.room.container, hit.player)"
          >
            <div class="min-w-0 flex-1 space-y-1">
              <div class="flex items-center gap-1.5 min-w-0">
                <span
                  class="w-2 h-2 rounded-full shrink-0"
                  :class="
                    hit.player.coalition === 0
                      ? 'bg-[var(--nato)]'
                      : hit.player.coalition === 1
                      ? 'bg-[var(--pact)]'
                      : 'bg-[var(--ink-3)]'
                  "
                />
                <span class="text-xs font-semibold text-[var(--ink)] truncate">{{ hit.player.name }}</span>
                <span
                  class="px-1.5 py-0.5 rounded text-[10px] font-medium shrink-0"
                  :class="
                    hit.player.coalition === 0
                      ? 'bg-[var(--nato-soft)] text-[var(--nato)]'
                      : hit.player.coalition === 1
                      ? 'bg-[var(--pact-soft)] text-[var(--pact)]'
                      : 'bg-[var(--bg-surface)] text-[var(--ink-2)]'
                  "
                >
                  {{ hit.player.coalition === 0 ? "北约" : hit.player.coalition === 1 ? "华约" : "未分边" }}
                </span>
              </div>
              <div class="flex items-center gap-1.5 text-[11px] text-[var(--ink-2)] truncate">
                <span class="truncate">{{ hit.divLabel }}</span>
                <span class="text-[var(--ink-3)]">·</span>
                <span class="truncate text-[var(--accent-text)] font-medium" :title="hit.room.container">
                  {{ roomDisplayName(hit.room.container) }}
                </span>
              </div>
            </div>
            <ChevronRight class="w-4 h-4 text-[var(--ink-3)] shrink-0" />
          </button>
        </div>
      </div>
    </div>

    <!-- 主体：左房间卡片网格 + 右实时动态 -->
    <div class="grid grid-cols-1 xl:grid-cols-3 gap-6">
      <div class="xl:col-span-2 space-y-3.5">
        <div class="flex flex-wrap items-center justify-between gap-3">
          <div class="flex flex-wrap items-center gap-3">
            <h2 class="text-sm font-semibold text-[var(--ink)]">房间实时态势</h2>
            <div class="segmented-track inline-flex items-center gap-0.5 text-xs">
              <button
                v-for="tab in STATUS_TABS"
                :key="tab.key"
                type="button"
                class="segmented-item inline-flex items-center gap-1 px-2.5 py-1 text-xs cursor-pointer"
                :class="statusFilter === tab.key ? 'segmented-item-active' : ''"
                @click="statusFilter = tab.key"
              >
                <span>{{ tab.label }}</span>
                <span class="font-mono text-[11px] opacity-70 tabular-nums">{{ tab.count }}</span>
              </button>
            </div>
          </div>

          <div class="relative w-full sm:w-56">
            <Search class="w-3.5 h-3.5 text-[var(--ink-3)] absolute left-3 top-1/2 -translate-y-1/2" />
            <input
              v-model="roomSearch"
              type="text"
              placeholder="搜房名 / 地图..."
              class="surface-control w-full rounded-lg pl-9 pr-8 py-1.5 text-xs text-[var(--ink)] placeholder-[var(--ink-3)] focus:outline-none"
            />
            <button
              v-if="roomSearch"
              type="button"
              aria-label="清空房间搜索"
              class="absolute right-2.5 top-1/2 -translate-y-1/2 text-[var(--ink-3)] hover:text-[var(--ink)] cursor-pointer"
              @click="roomSearch = ''"
            >
              <X class="w-3.5 h-3.5" />
            </button>
          </div>
        </div>

        <div
          v-if="!rooms.length"
          class="rounded-2xl border border-dashed border-[var(--border)] bg-[var(--bg-surface)] p-12 text-center text-xs text-[var(--ink-3)]"
        >
          暂无可访问房间，请联系超级管理员分配权限。
        </div>

        <div
          v-else-if="!filteredRooms.length"
          class="surface-card rounded-2xl p-10 text-center text-xs text-[var(--ink-3)]"
        >
          当前筛选条件下没有匹配的房间
        </div>

        <div v-else class="grid grid-cols-1 md:grid-cols-2 gap-4">
          <div
            v-for="r in filteredRooms"
            :key="r.id"
            class="surface-card rounded-2xl transition hover:bg-[var(--bg-hover)]/35 p-5 flex flex-col justify-between gap-4 cursor-pointer group"
            @click="selectRoom(r.container, 'players')"
          >
            <div class="space-y-3">
              <div class="flex items-start justify-between gap-2">
                <div class="min-w-0">
                  <div class="flex items-center gap-2">
                    <span
                      class="w-2 h-2 rounded-full shrink-0"
                      :class="r.running ? 'bg-[var(--ok)]' : 'bg-[var(--pact)]'"
                    />
                    <h3
                      class="font-semibold text-sm text-[var(--ink)] truncate group-hover:text-[var(--accent-text)] transition-colors"
                      :title="`${roomDisplayName(r.container)} (${r.container})`"
                    >
                      {{ roomDisplayName(r.container) }}
                    </h3>
                  </div>
                  <div class="mt-1 flex items-center gap-2 text-[11px] text-[var(--ink-3)]">
                    <span class="font-mono">{{ r.site }}</span>
                    <span v-if="r.source" class="px-1.5 py-0.5 rounded bg-[var(--bg-subtle)] text-[var(--ink-2)] font-mono">
                      {{ r.source }}
                    </span>
                  </div>
                </div>
                <span
                  class="shrink-0 rounded-md px-2 py-0.5 text-xs font-medium"
                  :class="
                    r.phase_key === 'playing'
                      ? 'bg-[var(--warn-soft)] text-[var(--warn)]'
                      : 'bg-[var(--bg-subtle)] text-[var(--ink-2)]'
                  "
                >
                  {{ r.phase || "未知" }}
                </span>
              </div>

              <!-- 地图与人数进度 -->
              <div class="rounded-xl bg-[var(--bg-subtle)] px-3.5 py-2.5 space-y-2">
                <div class="flex items-center justify-between text-xs gap-2">
                  <span class="text-[var(--ink)] font-medium truncate" :title="r.map">
                    {{ mapLabel(r.map) }}
                  </span>
                  <span class="font-mono text-[var(--ink)] shrink-0 tabular-nums font-semibold">
                    {{ r.players_online }} / {{ r.players_max || 20 }}
                  </span>
                </div>
                <div class="h-1.5 w-full rounded-full bg-[var(--border)] overflow-hidden">
                  <div
                    class="h-full rounded-full transition-all duration-300"
                    :class="
                      r.players_online >= (r.players_max || 20)
                        ? 'bg-[var(--warn)]'
                        : r.players_online > 0
                        ? 'bg-[var(--ok)]'
                        : 'bg-[var(--border-strong)]'
                    "
                    :style="{
                      width: `${Math.min(100, Math.round((r.players_online / Math.max(1, r.players_max || 20)) * 100))}%`,
                    }"
                  />
                </div>
              </div>

              <!-- 玩家胶囊 -->
              <div class="flex flex-wrap gap-1.5 min-h-[24px]">
                <button
                  v-for="p in r.players.slice(0, 6)"
                  :key="p.id || p.name"
                  type="button"
                  class="inline-flex items-center gap-1.5 rounded-md px-2 py-0.5 text-xs bg-[var(--bg-subtle)] hover:bg-[var(--bg-hover)] text-[var(--ink)] cursor-pointer transition"
                  title="点击直达并定位该玩家"
                  @click.stop="jumpToPlayer(r.container, p)"
                >
                  <span
                    class="w-1.5 h-1.5 rounded-full"
                    :class="p.coalition === 0 ? 'bg-[var(--nato)]' : p.coalition === 1 ? 'bg-[var(--pact)]' : 'bg-[var(--ink-3)]'"
                  />
                  {{ p.name }}
                </button>
                <span v-if="r.players.length > 6" class="text-xs text-[var(--ink-3)] px-1 py-0.5 font-mono">
                  +{{ r.players.length - 6 }}
                </span>
                <span v-if="!r.players.length" class="text-xs text-[var(--ink-3)]">空房待命</span>
              </div>
            </div>

            <div class="flex flex-wrap items-center justify-between gap-2 pt-3 border-t border-[var(--border)]">
              <button
                type="button"
                class="btn-tactile inline-flex items-center gap-1.5 rounded-lg bg-[var(--accent-soft)] hover:bg-[var(--accent)] text-[var(--accent-text)] hover:text-white px-3 py-1.5 text-xs font-semibold cursor-pointer"
                @click.stop="selectRoom(r.container, 'players')"
              >
                <Users class="w-3.5 h-3.5" />
                进入大厅
                <ChevronRight class="w-3.5 h-3.5" />
              </button>
              <div class="flex items-center gap-1">
                <button
                  v-if="can('room_ops', r.container)"
                  type="button"
                  class="btn-tactile inline-flex items-center gap-1 rounded-lg hover:bg-[var(--bg-subtle)] text-[var(--ink-2)] hover:text-[var(--ink)] px-2 py-1.5 text-xs cursor-pointer"
                  @click.stop="selectRoom(r.container, 'maps')"
                >
                  <MapIcon class="w-3.5 h-3.5" />换图
                </button>
                <button
                  v-if="can('guard', r.container) || can('view', r.container)"
                  type="button"
                  class="btn-tactile inline-flex items-center gap-1 rounded-lg hover:bg-[var(--bg-subtle)] text-[var(--ink-2)] hover:text-[var(--ink)] px-2 py-1.5 text-xs cursor-pointer"
                  @click.stop="selectRoom(r.container, 'guard')"
                >
                  <ShieldCheck class="w-3.5 h-3.5" />保安
                </button>
                <button
                  v-if="can('room_ops', r.container)"
                  type="button"
                  class="btn-tactile inline-flex items-center gap-1 rounded-lg hover:bg-[var(--bg-subtle)] text-[var(--ink-2)] hover:text-[var(--ink)] px-2 py-1.5 text-xs cursor-pointer"
                  @click.stop="selectRoom(r.container, 'settings')"
                >
                  <Sliders class="w-3.5 h-3.5" />设置
                </button>
                <button
                  v-if="can('room_ops', r.container)"
                  type="button"
                  :disabled="restartingRoom === r.container"
                  class="btn-tactile inline-flex items-center gap-1 rounded-lg hover:bg-[var(--pact-soft)] text-[var(--ink-2)] hover:text-[var(--pact)] px-2 py-1.5 text-xs cursor-pointer disabled:opacity-50"
                  title="重启该房间容器"
                  @click.stop="restartRoomCard(r)"
                >
                  <RotateCcw class="w-3.5 h-3.5" :class="restartingRoom === r.container ? 'animate-spin' : ''" />重启
                </button>
              </div>
            </div>
          </div>
        </div>
      </div>

      <!-- 右侧实时动态 -->
      <div class="surface-card rounded-2xl flex flex-col max-h-[680px]">
        <div class="px-5 py-3.5 border-b border-[var(--border)] flex items-center justify-between">
          <div class="flex items-center gap-2">
            <Activity class="w-4 h-4 text-[var(--ink-2)]" />
            <h2 class="text-sm font-semibold text-[var(--ink)]">实时动态流</h2>
          </div>
          <span class="text-xs font-mono text-[var(--ink-3)] tabular-nums">{{ recentLogs.length }}</span>
        </div>
        <div class="flex-1 overflow-y-auto divide-y divide-[var(--border)] px-4 py-1">
          <div
            v-for="ev in recentLogs"
            :key="`${ev.seq}-${ev.kind}`"
            class="py-2.5 flex items-start gap-2.5 text-xs"
          >
            <span class="font-mono text-[11px] text-[var(--ink-3)] shrink-0 tabular-nums mt-0.5">
              {{ clock((ev.at || Date.now() / 1000) * 1000) }}
            </span>
            <div class="min-w-0 flex-1">
              <span
                v-if="ev.room"
                class="inline-block mr-1.5 px-1.5 py-0.5 rounded bg-[var(--bg-subtle)] text-[11px] text-[var(--ink-2)] max-w-[180px] truncate align-bottom"
                :title="ev.room"
              >
                {{ roomDisplayName(ev.room) }}
              </span>
              <span class="text-[var(--ink)] break-words">{{ describe(ev, maps) }}</span>
            </div>
          </div>
          <div v-if="!recentLogs.length" class="py-12 text-center text-xs text-[var(--ink-3)]">
            等待玩家进出、换图或保安事件推送...
          </div>
        </div>
      </div>
    </div>
  </div>
</template>
