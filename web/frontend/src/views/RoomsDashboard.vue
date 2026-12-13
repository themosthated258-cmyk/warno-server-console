<script setup lang="ts">
import { computed } from "vue";
import {
  Activity,
  Map as MapIcon,
  Radio,
  Server,
  ShieldCheck,
  Sliders,
  Users,
  Wifi,
  WifiOff,
} from "lucide-vue-next";
import { useAppState } from "../composables/useAppState";
import { clock, describe } from "../model";

const { state, rooms, totalOnline, maps, can, selectRoom } = useAppState();

const runningCount = computed(() => rooms.value.filter((r) => r.running).length);
const siteEntries = computed(() => Object.entries(state.value.status || {}));
const recentLogs = computed(() => [...state.value.log].reverse().slice(0, 40));

function mapLabel(code: string) {
  return maps.value[code] || code || "未知地图";
}
</script>

<template>
  <div class="space-y-6">
    <!-- 顶部指标条 -->
    <div class="grid grid-cols-2 lg:grid-cols-4 gap-4">
      <div class="rounded-xl border border-[var(--border)] bg-[var(--bg-surface)] [box-shadow:var(--shadow-card)] p-5">
        <div class="flex items-center justify-between text-xs text-[var(--ink-2)]">
          <span>授权房间数</span>
          <Server class="w-4 h-4 text-[var(--ink-3)]" />
        </div>
        <div class="mt-2.5 flex items-baseline gap-2.5 tabular-nums">
          <span class="text-2xl font-semibold font-mono text-[var(--ink)]">{{ rooms.length }}</span>
          <span class="text-xs font-medium text-[var(--ok)]">{{ runningCount }} 运行中</span>
        </div>
      </div>

      <div class="rounded-xl border border-[var(--border)] bg-[var(--bg-surface)] [box-shadow:var(--shadow-card)] p-5">
        <div class="flex items-center justify-between text-xs text-[var(--ink-2)]">
          <span>全服在线人数</span>
          <Users class="w-4 h-4 text-[var(--ink-3)]" />
        </div>
        <div class="mt-2.5 flex items-baseline gap-2.5 tabular-nums">
          <span class="text-2xl font-semibold font-mono text-[var(--ink)]">{{ totalOnline }}</span>
          <span class="text-xs text-[var(--ink-3)]">单源权威名单</span>
        </div>
      </div>

      <div class="rounded-xl border border-[var(--border)] bg-[var(--bg-surface)] [box-shadow:var(--shadow-card)] p-5">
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

      <div class="rounded-xl border border-[var(--border)] bg-[var(--bg-surface)] [box-shadow:var(--shadow-card)] p-5">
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

    <!-- 主体：左房间卡片网格 + 右实时动态 -->
    <div class="grid grid-cols-1 xl:grid-cols-3 gap-6">
      <div class="xl:col-span-2 space-y-3">
        <div class="flex items-center justify-between">
          <h2 class="text-sm font-semibold text-[var(--ink)]">房间实时态势</h2>
          <span class="text-xs text-[var(--ink-3)]">点击房间进入阵营双列审核</span>
        </div>

        <div
          v-if="!rooms.length"
          class="rounded-xl border border-dashed border-[var(--border)] bg-[var(--bg-surface)] p-12 text-center text-xs text-[var(--ink-3)]"
        >
          暂无可访问房间，请联系超级管理员分配权限。
        </div>

        <div class="grid grid-cols-1 md:grid-cols-2 gap-4">
          <div
            v-for="r in rooms"
            :key="r.id"
            class="rounded-xl border border-[var(--border)] hover:border-[var(--border-strong)] bg-[var(--bg-surface)] [box-shadow:var(--shadow-card)] transition p-5 flex flex-col justify-between gap-4"
          >
            <div class="space-y-3">
              <div class="flex items-start justify-between gap-2">
                <div class="min-w-0">
                  <div class="flex items-center gap-2">
                    <span
                      class="w-2 h-2 rounded-full shrink-0"
                      :class="r.running ? 'bg-[var(--ok)]' : 'bg-[var(--pact)]'"
                    />
                    <h3 class="font-semibold text-sm text-[var(--ink)] truncate">
                      {{ r.name || r.container }}
                    </h3>
                  </div>
                  <div class="mt-1 flex items-center gap-2 text-xs text-[var(--ink-3)] font-mono">
                    <span>{{ r.container }}</span>
                    <span>·</span>
                    <span>{{ r.site }}</span>
                    <span v-if="r.source" class="px-1.5 py-0.5 rounded bg-[var(--bg-subtle)] text-[var(--ink-2)]">
                      {{ r.source }}
                    </span>
                  </div>
                </div>
                <span
                  class="shrink-0 rounded-md px-2 py-0.5 text-xs font-medium border"
                  :class="
                    r.phase_key === 'playing'
                      ? 'bg-[var(--warn-soft)] border-[var(--border)] text-[var(--warn)]'
                      : 'bg-[var(--bg-subtle)] border-[var(--border)] text-[var(--ink-2)]'
                  "
                >
                  {{ r.phase || "未知" }}
                </span>
              </div>

              <!-- 地图与人数进度 -->
              <div class="rounded-lg bg-[var(--bg-subtle)] border border-[var(--border)] px-3.5 py-2.5 space-y-2">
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
                <span
                  v-for="p in r.players.slice(0, 6)"
                  :key="p.id || p.name"
                  class="inline-flex items-center gap-1.5 rounded-md px-2 py-0.5 text-xs bg-[var(--bg-subtle)] text-[var(--ink)] border border-[var(--border)]"
                >
                  <span
                    class="w-1.5 h-1.5 rounded-full"
                    :class="p.coalition === 0 ? 'bg-[var(--nato)]' : p.coalition === 1 ? 'bg-[var(--pact)]' : 'bg-[var(--ink-3)]'"
                  />
                  {{ p.name }}
                </span>
                <span v-if="r.players.length > 6" class="text-xs text-[var(--ink-3)] px-1 py-0.5 font-mono">
                  +{{ r.players.length - 6 }}
                </span>
                <span v-if="!r.players.length" class="text-xs text-[var(--ink-3)]">空房待命</span>
              </div>
            </div>

            <div class="flex flex-wrap items-center gap-2 pt-3 border-t border-[var(--border)]">
              <button
                type="button"
                class="flex-1 inline-flex items-center justify-center gap-1.5 rounded-lg bg-[var(--cta-bg)] hover:bg-[var(--cta-hover)] text-[var(--cta-fg)] px-3 py-2 text-xs font-semibold transition cursor-pointer"
                @click="selectRoom(r.container, 'players')"
              >
                <Users class="w-3.5 h-3.5" />
                阵营审核 / 卡组
              </button>
              <button
                v-if="can('room_ops', r.container)"
                type="button"
                class="inline-flex items-center gap-1 rounded-lg border border-[var(--border)] bg-[var(--bg-surface)] hover:bg-[var(--bg-subtle)] text-[var(--ink-2)] hover:text-[var(--ink)] px-2.5 py-2 text-xs cursor-pointer transition"
                @click="selectRoom(r.container, 'maps')"
              >
                <MapIcon class="w-3.5 h-3.5" />换图
              </button>
              <button
                v-if="can('guard', r.container) || can('view', r.container)"
                type="button"
                class="inline-flex items-center gap-1 rounded-lg border border-[var(--border)] bg-[var(--bg-surface)] hover:bg-[var(--bg-subtle)] text-[var(--ink-2)] hover:text-[var(--ink)] px-2.5 py-2 text-xs cursor-pointer transition"
                @click="selectRoom(r.container, 'guard')"
              >
                <ShieldCheck class="w-3.5 h-3.5" />保安
              </button>
              <button
                v-if="can('room_ops', r.container)"
                type="button"
                class="inline-flex items-center gap-1 rounded-lg border border-[var(--border)] bg-[var(--bg-surface)] hover:bg-[var(--bg-subtle)] text-[var(--ink-2)] hover:text-[var(--ink)] px-2.5 py-2 text-xs cursor-pointer transition"
                @click="selectRoom(r.container, 'settings')"
              >
                <Sliders class="w-3.5 h-3.5" />设置
              </button>
            </div>
          </div>
        </div>
      </div>

      <!-- 右侧实时动态 -->
      <div class="rounded-xl border border-[var(--border)] bg-[var(--bg-surface)] [box-shadow:var(--shadow-card)] flex flex-col max-h-[680px]">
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
                class="inline-block mr-1.5 px-1.5 py-0.5 rounded bg-[var(--bg-subtle)] border border-[var(--border)] text-[11px] font-mono text-[var(--ink-2)]"
              >
                {{ ev.room }}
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
