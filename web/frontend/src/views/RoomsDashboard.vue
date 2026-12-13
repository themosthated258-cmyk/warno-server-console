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
  <div class="space-y-4">
    <!-- 顶部指标条 -->
    <div class="grid grid-cols-2 lg:grid-cols-4 gap-3">
      <div class="rounded border border-[#26282e] bg-[#141518] p-3.5">
        <div class="flex items-center justify-between text-[11px] text-[#8e939e]">
          <span>授权房间数</span>
          <Server class="w-3.5 h-3.5 text-[#c8a55a]" />
        </div>
        <div class="mt-2 flex items-baseline gap-2 tabular-nums">
          <span class="text-xl font-bold font-mono text-[#eceef2]">{{ rooms.length }}</span>
          <span class="text-[11px] text-[#63a375]">{{ runningCount }} 运行中</span>
        </div>
      </div>

      <div class="rounded border border-[#26282e] bg-[#141518] p-3.5">
        <div class="flex items-center justify-between text-[11px] text-[#8e939e]">
          <span>全服在线人数</span>
          <Users class="w-3.5 h-3.5 text-[#63a375]" />
        </div>
        <div class="mt-2 flex items-baseline gap-2 tabular-nums">
          <span class="text-xl font-bold font-mono text-[#eceef2]">{{ totalOnline }}</span>
          <span class="text-[11px] text-[#6d727d]">单源权威名单</span>
        </div>
      </div>

      <div class="rounded border border-[#26282e] bg-[#141518] p-3.5">
        <div class="flex items-center justify-between text-[11px] text-[#8e939e]">
          <span>节点健康与延迟</span>
          <Radio class="w-3.5 h-3.5 text-[#c8a55a]" />
        </div>
        <div class="mt-2 flex flex-wrap gap-1.5">
          <span
            v-for="[name, st] in siteEntries"
            :key="name"
            class="inline-flex items-center gap-1 rounded-sm px-2 py-0.5 text-[11px] font-mono border tabular-nums"
            :class="
              st.ok
                ? 'bg-[#121b15] border-[#2e4c36] text-[#7cc28f]'
                : 'bg-[#211314] border-[#4f2624] text-[#e08984]'
            "
          >
            <Wifi v-if="st.ok" class="w-3 h-3" />
            <WifiOff v-else class="w-3 h-3" />
            {{ name }}
            <span v-if="st.latency_ms != null">{{ st.latency_ms }}ms</span>
          </span>
          <span v-if="!siteEntries.length" class="text-xs text-[#5b606b]">等待节点同步...</span>
        </div>
      </div>

      <div class="rounded border border-[#26282e] bg-[#141518] p-3.5">
        <div class="flex items-center justify-between text-[11px] text-[#8e939e]">
          <span>同步序号与版本</span>
          <Activity class="w-3.5 h-3.5 text-[#8e939e]" />
        </div>
        <div class="mt-2 flex items-baseline gap-2 tabular-nums font-mono">
          <span class="text-xl font-bold text-[#eceef2]">#{{ state.seq }}</span>
          <span class="text-[11px] text-[#c8a55a] truncate">{{ state.data_version }}</span>
        </div>
      </div>
    </div>

    <!-- 主体：左房间卡片网格 + 右实时动态 -->
    <div class="grid grid-cols-1 xl:grid-cols-3 gap-4">
      <div class="xl:col-span-2 space-y-2.5">
        <div class="flex items-center justify-between">
          <h2 class="text-xs font-semibold text-[#cfd3dc] tracking-wider uppercase font-mono">
            Active Rooms · 房间实时态势
          </h2>
          <span class="text-[11px] text-[#6d727d]">点击房间进入阵营双列审核</span>
        </div>

        <div
          v-if="!rooms.length"
          class="rounded border border-dashed border-[#26282e] bg-[#111215] p-10 text-center text-xs text-[#6d727d]"
        >
          暂无可访问房间，请联系超级管理员分配权限。
        </div>

        <div class="grid grid-cols-1 md:grid-cols-2 gap-3">
          <div
            v-for="r in rooms"
            :key="r.id"
            class="rounded border border-[#26282e] hover:border-[#3c404a] bg-[#141518] transition p-3.5 flex flex-col justify-between gap-3"
          >
            <div class="space-y-2.5">
              <div class="flex items-start justify-between gap-2">
                <div class="min-w-0">
                  <div class="flex items-center gap-2">
                    <span
                      class="w-2 h-2 rounded-full shrink-0"
                      :class="r.running ? 'bg-[#63a375]' : 'bg-[#bf5049]'"
                    />
                    <h3 class="font-semibold text-sm text-[#eceef2] truncate">
                      {{ r.name || r.container }}
                    </h3>
                  </div>
                  <div class="mt-0.5 flex items-center gap-2 text-[11px] text-[#6d727d] font-mono">
                    <span>{{ r.container }}</span>
                    <span>·</span>
                    <span>{{ r.site }}</span>
                    <span v-if="r.source" class="px-1 rounded-sm bg-[#1b1d22] text-[#9ea4af]">
                      {{ r.source }}
                    </span>
                  </div>
                </div>
                <span
                  class="shrink-0 rounded-sm px-2 py-0.5 text-[11px] font-medium border"
                  :class="
                    r.phase_key === 'playing'
                      ? 'bg-[#211c12] border-[#c8a55a]/50 text-[#e4c47a]'
                      : 'bg-[#17191d] border-[#2a2d35] text-[#9ea4af]'
                  "
                >
                  {{ r.phase || "未知" }}
                </span>
              </div>

              <!-- 地图与人数进度 -->
              <div class="rounded-sm bg-[#0f1013] border border-[#22242a] px-3 py-2 space-y-1.5">
                <div class="flex items-center justify-between text-xs gap-2">
                  <span class="text-[#cfd3dc] font-medium truncate" :title="r.map">
                    {{ mapLabel(r.map) }}
                  </span>
                  <span class="font-mono text-[#c8a55a] shrink-0 tabular-nums font-semibold">
                    {{ r.players_online }} / {{ r.players_max || 20 }}
                  </span>
                </div>
                <div class="h-1 w-full bg-[#1e2026] overflow-hidden">
                  <div
                    class="h-full transition-all duration-300"
                    :class="
                      r.players_online >= (r.players_max || 20)
                        ? 'bg-[#c8a55a]'
                        : r.players_online > 0
                        ? 'bg-[#63a375]'
                        : 'bg-[#32353e]'
                    "
                    :style="{
                      width: `${Math.min(100, Math.round((r.players_online / Math.max(1, r.players_max || 20)) * 100))}%`,
                    }"
                  />
                </div>
              </div>

              <!-- 玩家胶囊 -->
              <div class="flex flex-wrap gap-1 min-h-[22px]">
                <span
                  v-for="p in r.players.slice(0, 6)"
                  :key="p.id || p.name"
                  class="inline-flex items-center gap-1 rounded-sm px-1.5 py-0.5 text-[11px] bg-[#191b20] text-[#cfd3dc] border border-[#26282e]"
                >
                  <span
                    class="w-1.5 h-1.5 rounded-full"
                    :class="p.coalition === 0 ? 'bg-[#4a80b5]' : p.coalition === 1 ? 'bg-[#bf5049]' : 'bg-[#5b606b]'"
                  />
                  {{ p.name }}
                </span>
                <span v-if="r.players.length > 6" class="text-[11px] text-[#6d727d] px-1 py-0.5 font-mono">
                  +{{ r.players.length - 6 }}
                </span>
                <span v-if="!r.players.length" class="text-[11px] text-[#5b606b]">空房待命</span>
              </div>
            </div>

            <div class="flex flex-wrap items-center gap-1.5 pt-2.5 border-t border-[#22242a]">
              <button
                type="button"
                class="flex-1 inline-flex items-center justify-center gap-1.5 rounded-sm bg-[#1e1a12] hover:bg-[#c8a55a] border border-[#c8a55a]/45 text-[#e4c47a] hover:text-[#14110b] px-2.5 py-1.5 text-xs font-medium transition cursor-pointer"
                @click="selectRoom(r.container, 'players')"
              >
                <Users class="w-3.5 h-3.5" />
                阵营审核 / 卡组
              </button>
              <button
                v-if="can('room_ops', r.container)"
                type="button"
                class="inline-flex items-center gap-1 rounded-sm border border-[#2a2d35] bg-[#181a1f] hover:border-[#424652] text-[#cfd3dc] px-2.5 py-1.5 text-xs cursor-pointer"
                @click="selectRoom(r.container, 'maps')"
              >
                <MapIcon class="w-3.5 h-3.5" />换图
              </button>
              <button
                v-if="can('guard', r.container) || can('view', r.container)"
                type="button"
                class="inline-flex items-center gap-1 rounded-sm border border-[#2a2d35] bg-[#181a1f] hover:border-[#424652] text-[#cfd3dc] px-2.5 py-1.5 text-xs cursor-pointer"
                @click="selectRoom(r.container, 'guard')"
              >
                <ShieldCheck class="w-3.5 h-3.5" />保安
              </button>
              <button
                v-if="can('room_ops', r.container)"
                type="button"
                class="inline-flex items-center gap-1 rounded-sm border border-[#2a2d35] bg-[#181a1f] hover:border-[#424652] text-[#cfd3dc] px-2.5 py-1.5 text-xs cursor-pointer"
                @click="selectRoom(r.container, 'settings')"
              >
                <Sliders class="w-3.5 h-3.5" />设置
              </button>
            </div>
          </div>
        </div>
      </div>

      <!-- 右侧实时动态 -->
      <div class="rounded border border-[#26282e] bg-[#141518] flex flex-col max-h-[640px]">
        <div class="px-4 py-2.5 border-b border-[#24262c] flex items-center justify-between">
          <div class="flex items-center gap-2">
            <Activity class="w-3.5 h-3.5 text-[#c8a55a]" />
            <h2 class="text-xs font-semibold text-[#eceef2] tracking-wide">实时动态流</h2>
          </div>
          <span class="text-[11px] font-mono text-[#6d727d] tabular-nums">{{ recentLogs.length }}</span>
        </div>
        <div class="flex-1 overflow-y-auto divide-y divide-[#1f2127] px-3 py-1">
          <div
            v-for="ev in recentLogs"
            :key="`${ev.seq}-${ev.kind}`"
            class="py-2 flex items-start gap-2 text-xs"
          >
            <span class="font-mono text-[10px] text-[#6d727d] shrink-0 tabular-nums mt-0.5">
              {{ clock((ev.at || Date.now() / 1000) * 1000) }}
            </span>
            <div class="min-w-0 flex-1">
              <span
                v-if="ev.room"
                class="inline-block mr-1.5 px-1.5 py-0.2 rounded-sm bg-[#1c1e24] text-[10px] font-mono text-[#c8a55a]"
              >
                {{ ev.room }}
              </span>
              <span class="text-[#cfd3dc] break-words">{{ describe(ev, maps) }}</span>
            </div>
          </div>
          <div v-if="!recentLogs.length" class="py-12 text-center text-xs text-[#5b606b]">
            等待玩家进出、换图或保安事件推送...
          </div>
        </div>
      </div>
    </div>
  </div>
</template>
