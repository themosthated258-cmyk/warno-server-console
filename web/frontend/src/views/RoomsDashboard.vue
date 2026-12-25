<script setup lang="ts">
import { computed, ref, watch } from "vue";
import {
  Activity,
  AlertTriangle,
  ChevronRight,
  Clock,
  Copy,
  Eye,
  Lock,
  Map as MapIcon,
  RotateCcw,
  Search,
  Server,
  Shield,
  Users,
} from "lucide-vue-next";
import { api } from "../api";
import SteamAvatar from "../components/SteamAvatar.vue";
import { useAppState } from "../composables/useAppState";
import { prefetchAvatars } from "../composables/useAvatars";
import { clock, describe } from "../model";
import type { Player, Room } from "../types";
import { formatMapTitle } from "../utils/mapMeta";
import { matchesFuzzyQuery } from "../utils/playerSearch";
import { lookupRoomPassword } from "../utils/roomPassword";

const emit = defineEmits<{
  (e: "open-deck", payload: { room: string; player: Player }): void;
}>();

const {
  state,
  rooms,
  totalOnline,
  maps,
  divisions,
  roomDisplayName,
  roomPasswords,
  can,
  selectRoom,
  toast,
  askConfirm,
} = useAppState();

const restartingRoom = ref("");
type StatusFilter = "all" | "active" | "running" | "offline";
const statusFilter = ref<StatusFilter>("all");
const nodeFilter = ref<string>("ALL");
const roomSearch = ref("");
const globalPlayerSearch = ref("");

const divNameMap = computed(() => {
  const m: Record<number, string> = {};
  for (const d of divisions.value) m[d.id] = d.zh || d.name;
  return m;
});

const siteList = computed(() => {
  const set = new Set<string>();
  for (const r of rooms.value) {
    if (r.site) set.add(r.site);
  }
  return Array.from(set).sort();
});

const runningCount = computed(() => rooms.value.filter((r) => r.running).length);
const activeCount = computed(() => rooms.value.filter((r) => r.running && r.players_online > 0).length);
const offlineCount = computed(() => rooms.value.filter((r) => !r.running).length);
const totalObservers = computed(() =>
  rooms.value.reduce((acc, r) => acc + (Number(r.observers_count) || 0), 0)
);
const totalDbTimeouts = computed(() =>
  rooms.value.reduce((acc, r) => acc + (Number(r.db_timeout_count) || 0), 0)
);
const siteEntries = computed(() => Object.entries(state.value.status || {}));
const allSitesOk = computed(() => siteEntries.value.length > 0 && siteEntries.value.every(([, st]) => st.ok));
const recentLogs = computed(() => [...state.value.log].reverse().slice(0, 40));

const STATUS_TABS = computed<Array<{ key: StatusFilter; label: string; count: number }>>(() => [
  { key: "all", label: "全部", count: rooms.value.length },
  { key: "active", label: "有人", count: activeCount.value },
  { key: "running", label: "运行中", count: runningCount.value },
  { key: "offline", label: "已停止", count: offlineCount.value },
]);

function mapLabel(code: string) {
  if (!code) return "未知地图";
  return formatMapTitle(maps.value[code] || code, code);
}

function roomPassword(r: Room) {
  return can("view") ? lookupRoomPassword(roomPasswords.value, r) : "";
}

function calcCoalitionBalance(r: Room) {
  const players = r.players || [];
  let natoCount = 0;
  let pactCount = 0;
  let natoLvSum = 0;
  let natoLvN = 0;
  let pactLvSum = 0;
  let pactLvN = 0;
  for (const p of players) {
    if (p.coalition === 1) {
      pactCount += 1;
      if (typeof p.level === "number" && p.level > 0) {
        pactLvSum += p.level;
        pactLvN += 1;
      }
    } else if (p.coalition === 0) {
      natoCount += 1;
      if (typeof p.level === "number" && p.level > 0) {
        natoLvSum += p.level;
        natoLvN += 1;
      }
    }
  }
  const total = natoCount + pactCount;
  const natoPct = total ? Math.round((natoCount / total) * 100) : 50;
  const natoAvgLv = natoLvN ? Math.round((natoLvSum / natoLvN) * 10) / 10 : null;
  const pactAvgLv = pactLvN ? Math.round((pactLvSum / pactLvN) * 10) / 10 : null;
  const lvDiff =
    natoAvgLv != null && pactAvgLv != null
      ? Math.round(Math.abs(natoAvgLv - pactAvgLv) * 10) / 10
      : null;
  return {
    natoCount,
    pactCount,
    natoPct,
    pactPct: 100 - natoPct,
    natoAvgLv,
    pactAvgLv,
    lvDiff,
  };
}

function capPercent(r: Room) {
  const max = Math.max(1, r.players_max || 20);
  return Math.min(100, Math.round((r.players_online / max) * 100));
}

function eventBadge(kind: string): { cls: string; text: string } {
  switch (kind) {
    case "map":
      return { cls: "is-nato", text: "换图" };
    case "phase":
      return { cls: "is-ok", text: "阶段" };
    case "guard_update":
      return { cls: "is-danger", text: "保安" };
    case "join":
      return { cls: "is-ok", text: "进房" };
    case "leave":
      return { cls: "is-neutral", text: "离房" };
    case "rcon_log":
      return { cls: "is-warn", text: "RCON" };
    default:
      return { cls: "is-neutral", text: "动态" };
  }
}

const filteredRooms = computed(() => {
  const q = roomSearch.value.trim();
  const list = rooms.value.filter((r) => {
    if (nodeFilter.value !== "ALL" && r.site !== nodeFilter.value) return false;
    if (statusFilter.value === "active" && !(r.running && r.players_online > 0)) return false;
    if (statusFilter.value === "running" && !r.running) return false;
    if (statusFilter.value === "offline" && r.running) return false;
    if (!q) return true;
    return matchesFuzzyQuery(q, [
      r.name,
      r.id,
      r.site,
      r.container,
      maps.value[r.map],
      mapLabel(r.map),
      r.map,
      r.phase,
    ]);
  });
  return [...list].sort((a, b) => {
    if (a.running !== b.running) return a.running ? -1 : 1;
    if (b.players_online !== a.players_online) return b.players_online - a.players_online;
    return roomDisplayName(a.id).localeCompare(roomDisplayName(b.id), "zh-CN");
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
  return hits.slice(0, 18);
});

function jumpToPlayer(container: string, p: Player) {
  selectRoom(container, "players", p.name || p.id);
}

async function copyPw(pw: string) {
  if (!pw) return;
  try {
    await navigator.clipboard.writeText(pw);
    toast(`已复制房间密码：${pw}`, "success");
  } catch {
    toast(`房间密码：${pw}`, "info");
  }
}

async function restartRoomCard(r: Room) {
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
  restartingRoom.value = r.id;
  try {
    await api.restartRoom(r.id);
    toast(`已向 ${roomDisplayName(r.id)} 发送重启指令`, "success");
  } catch (e: any) {
    toast(e?.message || "重启房间失败", "error");
  } finally {
    restartingRoom.value = "";
  }
}

watch(
  globalPlayerHits,
  (hits) => {
    if (hits.length) prefetchAvatars(hits.map((h) => h.player.steam_id));
  },
  { immediate: true }
);
</script>

<template>
  <div>
    <!-- 页面标题头（1:1 对齐样稿） -->
    <div class="page-header">
      <div>
        <h1 class="page-title">WARNO 节点总览大厅</h1>
        <p class="page-subtitle">
          实时聚合各节点房间阶段、发车倒计时、观战人数、阵营均等级天平与 Eugen 战绩库链路告警。
        </p>
      </div>
    </div>

    <!-- 4 张 3 行式 Apple HIG KPI 卡片 -->
    <section class="kpi-grid" aria-label="全服核心态势">
      <article class="surface-card kpi-card">
        <div class="kpi-label">
          <span>节点房间总览</span>
          <Server class="w-4 h-4" />
        </div>
        <div class="kpi-value">{{ rooms.length }} 房 · {{ runningCount }} 运行中</div>
        <div class="kpi-meta">
          {{ activeCount }} 间有人在线 · {{ siteList.length ? siteList.join(" / ") : "单节点" }}
        </div>
      </article>

      <article class="surface-card kpi-card">
        <div class="kpi-label">
          <span>全服实时态势</span>
          <Users class="w-4 h-4" />
        </div>
        <div class="kpi-value">{{ totalOnline }} 在线 · {{ totalObservers }} 观战</div>
        <div class="kpi-meta">
          {{ totalDbTimeouts > 0 ? `Eugen 战绩库告警累计 ×${totalDbTimeouts}` : "战绩库写入链路正常" }}
        </div>
      </article>

      <article class="surface-card kpi-card">
        <div class="kpi-label">
          <span>节点链路延迟</span>
          <Activity class="w-4 h-4" />
        </div>
        <div class="kpi-value">
          <template v-if="siteEntries.length">
            {{
              siteEntries
                .map(([name, st]) => `${name} ${st.latency_ms != null ? `${st.latency_ms}ms` : st.ok ? "在线" : "离线"}`)
                .join(" · ")
            }}
          </template>
          <template v-else>等待同步…</template>
        </div>
        <div class="kpi-meta">
          <span class="status-dot" :class="allSitesOk ? 'is-ok' : 'is-warn'" />
          <span>{{ allSitesOk ? "节点 Agent 心跳在线" : "存在节点待重连或初始化中" }}</span>
        </div>
      </article>

      <article class="surface-card kpi-card">
        <div class="kpi-label">
          <span>数据同步版本</span>
          <Shield class="w-4 h-4" />
        </div>
        <div class="kpi-value">{{ state.data_version }}</div>
        <div class="kpi-meta">实时事件序号 #{{ state.seq }} · 单源权威推送</div>
      </article>
    </section>

    <!-- 全服跨房找人 -->
    <section class="surface-card card-pad mb-4" aria-label="跨房找人">
      <div class="flex flex-wrap items-center justify-between gap-3">
        <div class="flex items-center gap-2 flex-wrap">
          <Search class="w-4 h-4 text-[var(--accent)]" />
          <h2 class="section-heading">全服跨房找人</h2>
          <span class="section-sub">支持昵称、历史原名、EugNet ID、Steam64 或师团名</span>
        </div>
        <div class="flex items-center gap-2 flex-1 min-w-[260px] max-w-[460px]">
          <input
            v-model="globalPlayerSearch"
            type="search"
            placeholder="输入昵称、原名、欧根 ID、Steam64 或师团名…"
            class="field-input"
            aria-label="跨房搜索在线玩家"
          />
          <button
            v-if="globalPlayerSearch"
            type="button"
            class="btn btn-subtle btn-sm shrink-0"
            @click="globalPlayerSearch = ''"
          >
            清空
          </button>
        </div>
      </div>

      <div v-if="globalPlayerSearch.trim()" class="mt-3">
        <div v-if="!globalPlayerHits.length" class="section-sub">
          未在当前在线房间中找到「{{ globalPlayerSearch.trim() }}」（可前往「玩家档案」查历史库）。
        </div>
        <div v-else class="grid grid-cols-1 md:grid-cols-2 xl:grid-cols-3 gap-2.5">
          <div
            v-for="hit in globalPlayerHits"
            :key="`${hit.room.id}-${hit.player.id || hit.player.name}`"
            class="surface-subtle card-pad-sm flex items-center justify-between gap-2.5"
          >
            <div class="flex items-center gap-2.5 min-w-0 flex-1">
              <SteamAvatar
                :steam-id="hit.player.steam_id"
                :name="hit.player.name"
                :coalition="hit.player.coalition"
                size="sm"
              />
              <div class="min-w-0 flex-1">
                <div class="flex items-center gap-1.5 flex-wrap">
                  <strong class="text-[13px] text-[var(--ink)] truncate">{{ hit.player.name }}</strong>
                  <span
                    class="status-tag"
                    :class="hit.player.coalition === 0 ? 'is-nato' : hit.player.coalition === 1 ? 'is-pact' : 'is-neutral'"
                  >
                    {{ hit.player.coalition === 0 ? "北约" : hit.player.coalition === 1 ? "华约" : "观战" }}
                  </span>
                  <span v-if="hit.player.level != null" class="mono text-[11px] text-[var(--ink-3)]">
                    Lv.{{ hit.player.level }}
                  </span>
                  <span v-if="(hit.player.hits || 0) > 0" class="status-tag is-danger">
                    禁卡×{{ hit.player.hits }}
                  </span>
                </div>
                <div class="section-sub mono text-[11.5px] truncate mt-0.5">
                  #{{ hit.player.id }} · {{ hit.divLabel }}
                </div>
                <div class="section-sub text-[11.5px] truncate">
                  {{ hit.room.site }} · {{ roomDisplayName(hit.room.id) }}
                </div>
              </div>
            </div>
            <div class="flex flex-col gap-1.5 shrink-0">
              <button
                type="button"
                class="btn btn-sm"
                :class="hit.player.coalition === 1 ? 'btn-pact' : 'btn-nato'"
                @click="emit('open-deck', { room: hit.room.id, player: hit.player })"
              >
                卡组
              </button>
              <button
                type="button"
                class="btn btn-sm"
                @click="jumpToPlayer(hit.room.id, hit.player)"
              >
                进房
              </button>
            </div>
          </div>
        </div>
      </div>
    </section>

    <!-- 主体两栏：左房间卡片网格 + 右实时动态流 -->
    <div class="dashboard-layout">
      <div class="min-w-0">
        <div class="toolbar-row">
          <div class="toolbar-group">
            <div class="segmented-track" role="tablist" aria-label="房间状态筛选">
              <button
                v-for="tab in STATUS_TABS"
                :key="tab.key"
                type="button"
                class="segmented-item"
                :class="statusFilter === tab.key ? 'segmented-item-active' : ''"
                @click="statusFilter = tab.key"
              >
                <span>{{ tab.label }}</span>
                <span class="nav-badge mono">{{ tab.count }}</span>
              </button>
            </div>

            <div v-if="siteList.length > 1" class="segmented-track" role="tablist" aria-label="节点筛选">
              <button
                type="button"
                class="segmented-item"
                :class="nodeFilter === 'ALL' ? 'segmented-item-active' : ''"
                @click="nodeFilter = 'ALL'"
              >
                全部节点
              </button>
              <button
                v-for="site in siteList"
                :key="site"
                type="button"
                class="segmented-item mono"
                :class="nodeFilter === site ? 'segmented-item-active' : ''"
                @click="nodeFilter = site"
              >
                {{ site }}
              </button>
            </div>
          </div>

          <div class="min-w-[220px] flex-1 max-w-[280px]">
            <input
              v-model="roomSearch"
              type="search"
              placeholder="筛选房名 / 地图 / 容器名…"
              class="field-input"
              aria-label="筛选房间"
            />
          </div>
        </div>

        <div v-if="!rooms.length" class="surface-card card-pad text-center section-sub">
          暂无可访问房间，请联系超级管理员分配权限。
        </div>
        <div v-else-if="!filteredRooms.length" class="surface-card card-pad text-center section-sub">
          没有符合当前筛选条件的房间。
        </div>
        <div v-else class="rooms-grid">
          <article
            v-for="r in filteredRooms"
            :key="r.id"
            class="surface-card room-card"
          >
            <div class="room-card-head">
              <div class="min-w-0 flex-1">
                <div class="flex items-center gap-1.5 flex-wrap mb-1.5">
                  <span class="status-tag is-neutral mono">{{ r.site }}</span>
                  <span v-if="!r.running" class="status-tag is-neutral">
                    <span class="status-dot is-neutral" />已停止
                  </span>
                  <span v-else-if="r.launching" class="countdown-badge">
                    <Clock class="w-3.5 h-3.5" />倒计时发车
                  </span>
                  <span v-else-if="r.phase_key === 'playing'" class="status-tag is-ok">
                    <span class="status-dot is-ok" />{{ r.phase || "战斗中" }}
                  </span>
                  <span v-else class="status-tag is-neutral">
                    <span class="status-dot is-ok" />{{ r.phase || "等待大厅" }}
                  </span>
                  <span v-if="roomPassword(r)" class="status-tag is-neutral" title="已设房间密码">
                    <Lock class="w-3 h-3" />有房密
                  </span>
                </div>
                <h3 class="room-card-title" :title="`${roomDisplayName(r.id)} (${r.id})`">
                  {{ roomDisplayName(r.id) }}
                </h3>
                <div class="room-card-meta">
                  <span class="inline-flex items-center gap-1">
                    <MapIcon class="w-3.5 h-3.5" />
                    {{ mapLabel(r.map) }}
                  </span>
                  <span class="mono text-[var(--ink-3)]">{{ r.container }}</span>
                </div>
              </div>
            </div>

            <!-- 容量条 + 阵营人数与均等级天平 -->
            <div class="flex flex-col gap-2">
              <div class="flex items-center justify-between gap-2 text-[12.5px]">
                <span class="tabular-nums">
                  <strong>{{ r.players_online }}</strong> / {{ r.players_max || 20 }} 玩家
                </span>
                <span class="status-tag is-neutral tabular-nums">
                  <Eye class="w-3 h-3" />观战 {{ r.observers_count || 0 }}
                </span>
              </div>
              <div class="progress-track">
                <div
                  class="progress-fill"
                  :class="capPercent(r) >= 90 ? 'is-warn' : r.running ? 'is-ok' : ''"
                  :style="{ width: `${capPercent(r)}%` }"
                />
              </div>
              <div class="flex items-center justify-between gap-2 text-xs text-[var(--ink-2)]">
                <span class="tabular-nums font-semibold text-[var(--nato)]">
                  NATO {{ calcCoalitionBalance(r).natoCount }}
                  <template v-if="calcCoalitionBalance(r).natoAvgLv != null">
                    · Lv.{{ calcCoalitionBalance(r).natoAvgLv }}
                  </template>
                </span>
                <span
                  v-if="calcCoalitionBalance(r).lvDiff != null && calcCoalitionBalance(r).lvDiff! > 0"
                  class="tabular-nums text-[var(--ink-3)]"
                >
                  等级差 {{ calcCoalitionBalance(r).lvDiff }}
                </span>
                <span class="tabular-nums font-semibold text-[var(--pact)]">
                  PACT {{ calcCoalitionBalance(r).pactCount }}
                  <template v-if="calcCoalitionBalance(r).pactAvgLv != null">
                    · Lv.{{ calcCoalitionBalance(r).pactAvgLv }}
                  </template>
                </span>
              </div>
              <div class="balance-bar" aria-label="阵营人数平衡">
                <div class="balance-nato" :style="{ width: `${calcCoalitionBalance(r).natoPct}%` }" />
                <div class="balance-pact" :style="{ width: `${calcCoalitionBalance(r).pactPct}%` }" />
              </div>
            </div>

            <!-- Eugen 战绩库超时提醒 -->
            <div v-if="(r.db_timeout_count || 0) > 0" class="alert-banner is-warn">
              <span class="inline-flex items-center gap-1.5">
                <AlertTriangle class="w-3.5 h-3.5" />
                Eugen 战绩库写入超时 ×{{ r.db_timeout_count }}
              </span>
              <span class="text-[11.5px]">对局仍可继续</span>
            </div>

            <!-- 在线玩家胶囊（点开直达卡组） -->
            <div class="room-card-players">
              <template v-if="r.players.length">
                <button
                  v-for="p in r.players.slice(0, 10)"
                  :key="p.id || p.name"
                  type="button"
                  class="player-chip"
                  :class="(p.hits || 0) > 0 ? 'is-flagged' : ''"
                  :title="`点击查看 ${p.name} 的卡组`"
                  @click="emit('open-deck', { room: r.id, player: p })"
                >
                  <span
                    class="status-dot"
                    :style="{
                      backgroundColor:
                        p.coalition === 0
                          ? 'var(--nato)'
                          : p.coalition === 1
                          ? 'var(--pact)'
                          : 'var(--ink-3)',
                    }"
                  />
                  <span>{{ p.name }}</span>
                  <span v-if="(p.hits || 0) > 0" class="text-[var(--danger)] font-bold">×{{ p.hits }}</span>
                </button>
                <button
                  v-if="r.players.length > 10"
                  type="button"
                  class="player-chip"
                  @click="selectRoom(r.id, 'players')"
                >
                  +{{ r.players.length - 10 }} 人
                </button>
              </template>
              <span v-else class="section-sub text-xs">
                {{ r.running ? "当前无玩家在房间内（空闲运行中）" : "容器维护停机中" }}
              </span>
            </div>

            <!-- 底部操作栏 -->
            <div class="room-card-actions">
              <div class="flex items-center gap-1.5 flex-wrap">
                <button
                  v-if="roomPassword(r)"
                  type="button"
                  class="btn btn-sm"
                  @click="copyPw(roomPassword(r))"
                >
                  <Copy class="w-3.5 h-3.5" />复制密码
                </button>
                <button
                  v-if="can('room_ops', r.id)"
                  type="button"
                  class="btn btn-sm btn-danger"
                  :disabled="restartingRoom === r.id"
                  @click="restartRoomCard(r)"
                >
                  <RotateCcw class="w-3.5 h-3.5" :class="restartingRoom === r.id ? 'animate-spin' : ''" />
                  重启
                </button>
              </div>
              <button
                type="button"
                class="btn btn-primary btn-sm"
                @click="selectRoom(r.id, 'players')"
              >
                进入控制台
                <ChevronRight class="w-3.5 h-3.5" />
              </button>
            </div>
          </article>
        </div>
      </div>

      <!-- 右侧实时动态流 -->
      <aside class="surface-card feed-panel" aria-label="全服实时动态流">
        <div class="flex items-center justify-between gap-2">
          <div class="flex items-center gap-2">
            <Activity class="w-4 h-4 text-[var(--ink-2)]" />
            <h2 class="section-heading">实时动态流</h2>
          </div>
          <span class="status-tag is-ok">
            <span class="status-dot is-ok" />实时推送
          </span>
        </div>
        <div class="feed-list">
          <div
            v-for="ev in recentLogs"
            :key="`${ev.seq}-${ev.kind}`"
            class="feed-item"
          >
            <span class="feed-time">{{ clock((ev.at || Date.now() / 1000) * 1000) }}</span>
            <div class="min-w-0 flex-1">
              <div class="flex items-center gap-1.5 flex-wrap mb-0.5">
                <span class="status-tag" :class="eventBadge(ev.kind).cls">
                  {{ eventBadge(ev.kind).text }}
                </span>
                <button
                  v-if="ev.room"
                  type="button"
                  class="btn btn-ghost btn-sm !min-h-[22px] !px-1.5 !text-[11px] max-w-[160px] truncate"
                  :title="ev.room"
                  @click="selectRoom(ev.room_id || ev.room || '', 'players')"
                >
                  {{ roomDisplayName(ev.room_id || ev.room || "") }}
                </button>
              </div>
              <div class="feed-text">{{ describe(ev, maps) }}</div>
            </div>
          </div>
          <div v-if="!recentLogs.length" class="section-sub text-center py-8">
            等待玩家进出、换图或保安事件推送…
          </div>
        </div>
      </aside>
    </div>
  </div>
</template>
