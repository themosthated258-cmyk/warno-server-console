<script setup lang="ts">
import { computed, onMounted, ref } from "vue";
import {
  LayoutGrid,
  Loader2,
  LogOut,
  Moon,
  RefreshCw,
  Shield,
  Sun,
  Type,
} from "lucide-vue-next";
import DeckDrawerModal from "./components/DeckDrawerModal.vue";
import LoginView from "./components/LoginView.vue";
import ToastStack from "./components/ToastStack.vue";
import { useAppState } from "./composables/useAppState";
import type { Player } from "./types";
import AdminView from "./views/AdminView.vue";
import PlayersView from "./views/PlayersView.vue";
import RoomsDashboard from "./views/RoomsDashboard.vue";

const {
  theme,
  toggleTheme,
  authLoading,
  authEnabled,
  user,
  roleLabels,
  activeTab,
  rooms,
  currentRoom,
  totalOnline,
  textOnly,
  connMode,
  isSuperAdmin,
  toggleTextOnly,
  selectRoom,
  fetchSnapshot,
  bootstrap,
  logout,
  toast,
} = useAppState();

const deckModal = ref<{ room: string; player: Player } | null>(null);
const refreshing = ref(false);

const isLobbyView = computed(
  () => ["players", "maps", "guard", "settings", "rcon"].includes(activeTab.value) && !deckModal.value
);

function pickRoom(container: string) {
  deckModal.value = null;
  selectRoom(container, "players");
}

function goGlobal(tab: "rooms" | "admin") {
  deckModal.value = null;
  activeTab.value = tab;
}

async function manualRefresh() {
  refreshing.value = true;
  try {
    await fetchSnapshot();
    toast("已同步最新快照", "info");
  } catch (e: any) {
    toast(e?.message || "刷新失败", "error");
  } finally {
    refreshing.value = false;
  }
}

onMounted(() => {
  bootstrap();
});
</script>

<template>
  <div class="min-h-screen bg-[var(--bg-canvas)] text-[var(--ink)]">
    <!-- 初始化加载 -->
    <div v-if="authLoading" class="min-h-screen flex items-center justify-center gap-2.5 text-sm text-[var(--ink-2)]">
      <Loader2 class="w-4 h-4 animate-spin" />
      <span>正在连接 WARNO 大厅...</span>
    </div>

    <!-- 登录页 -->
    <LoginView v-else-if="authEnabled && !user" />

    <!-- WARNO 游戏大厅主框架（无左侧栏，顶部房间直切 + 全宽舞台） -->
    <div v-else class="min-h-screen flex flex-col">
      <header class="sticky top-0 z-30 h-14 px-4 sm:px-6 border-b border-[var(--border)] bg-[var(--bg-surface)] flex items-center justify-between gap-3">
        <!-- 左侧：品牌 + 房间直切胶囊 + 总览/权限 -->
        <div class="flex items-center gap-3 min-w-0 overflow-x-auto">
          <div class="flex items-center gap-2 shrink-0 pr-3 border-r border-[var(--border)]">
            <div class="w-7 h-7 rounded-lg bg-[var(--cta-bg)] text-[var(--cta-fg)] flex items-center justify-center">
              <Shield class="w-4 h-4" />
            </div>
            <span class="text-sm font-semibold tracking-tight hidden sm:inline">WARNO 大厅</span>
          </div>

          <nav class="flex items-center gap-1.5 shrink-0">
            <button
              v-for="r in rooms"
              :key="r.container"
              type="button"
              class="inline-flex items-center gap-2 px-3 py-1.5 rounded-lg text-xs font-medium cursor-pointer transition whitespace-nowrap"
              :class="
                isLobbyView && currentRoom?.container === r.container
                  ? 'bg-[var(--cta-bg)] text-[var(--cta-fg)] font-semibold'
                  : 'text-[var(--ink-2)] hover:text-[var(--ink)] hover:bg-[var(--bg-subtle)]'
              "
              @click="pickRoom(r.container)"
            >
              <span
                class="w-1.5 h-1.5 rounded-full shrink-0"
                :class="r.running ? 'bg-[var(--ok)]' : 'bg-[var(--pact)]'"
              />
              <span>{{ r.name || r.container }}</span>
              <span class="font-mono text-xs opacity-75 tabular-nums">{{ r.players_online }}/{{ r.players_max || 20 }}</span>
            </button>

            <button
              type="button"
              class="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-medium cursor-pointer transition whitespace-nowrap"
              :class="
                !deckModal && activeTab === 'rooms'
                  ? 'bg-[var(--cta-bg)] text-[var(--cta-fg)] font-semibold'
                  : 'text-[var(--ink-2)] hover:text-[var(--ink)] hover:bg-[var(--bg-subtle)]'
              "
              @click="goGlobal('rooms')"
            >
              <LayoutGrid class="w-3.5 h-3.5" />
              <span>全服总览</span>
              <span class="font-mono text-xs opacity-75 tabular-nums">{{ totalOnline }}</span>
            </button>

            <button
              v-if="isSuperAdmin"
              type="button"
              class="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-medium cursor-pointer transition whitespace-nowrap"
              :class="
                !deckModal && activeTab === 'admin'
                  ? 'bg-[var(--cta-bg)] text-[var(--cta-fg)] font-semibold'
                  : 'text-[var(--ink-2)] hover:text-[var(--ink)] hover:bg-[var(--bg-subtle)]'
              "
              @click="goGlobal('admin')"
            >
              <Shield class="w-3.5 h-3.5" />
              <span>系统权限</span>
            </button>
          </nav>
        </div>

        <!-- 右侧：实时状态 + 主题/纯文字/刷新 + 用户退出 -->
        <div class="flex items-center gap-2 shrink-0">
          <span
            class="hidden md:inline-flex items-center gap-1.5 text-xs text-[var(--ink-2)] px-2"
            :title="connMode === 'sse' ? 'SSE 实时推送中' : connMode === 'poll' ? '轮询兜底中' : '重连中'"
          >
            <span
              class="w-2 h-2 rounded-full"
              :class="
                connMode === 'sse'
                  ? 'bg-[var(--ok)]'
                  : connMode === 'reconnecting'
                  ? 'bg-[var(--warn)]'
                  : connMode === 'poll'
                  ? 'bg-[var(--nato)]'
                  : 'bg-[var(--pact)]'
              "
            />
            <span>{{ connMode === "sse" ? "实时" : connMode === "poll" ? "轮询" : "重连" }}</span>
          </span>

          <button
            type="button"
            class="surface-control inline-flex items-center gap-1.5 rounded-lg hover:bg-[var(--bg-hover)] px-2.5 py-1.5 text-xs text-[var(--ink)] transition cursor-pointer"
            :title="theme === 'light' ? '切换为无边框纯黑深色模式' : '切换为极简浅色模式'"
            @click="toggleTheme"
          >
            <Moon v-if="theme === 'light'" class="w-3.5 h-3.5" />
            <Sun v-else class="w-3.5 h-3.5" />
            <span class="hidden sm:inline">{{ theme === "light" ? "深色" : "浅色" }}</span>
          </button>

          <button
            type="button"
            class="inline-flex items-center gap-1.5 rounded-lg px-2.5 py-1.5 text-xs transition cursor-pointer"
            :class="
              textOnly
                ? 'bg-[var(--cta-bg)] text-[var(--cta-fg)] font-semibold'
                : 'surface-control hover:bg-[var(--bg-hover)] text-[var(--ink-2)] hover:text-[var(--ink)]'
            "
            title="开启后跳过单位卡片和师徽图片加载"
            @click="toggleTextOnly"
          >
            <Type class="w-3.5 h-3.5" />
            <span class="hidden sm:inline">{{ textOnly ? "纯文字：开" : "纯文字" }}</span>
          </button>

          <button
            type="button"
            class="surface-control rounded-lg hover:bg-[var(--bg-hover)] p-1.5 text-[var(--ink-2)] hover:text-[var(--ink)] transition cursor-pointer"
            title="同步最新快照"
            @click="manualRefresh"
          >
            <RefreshCw class="w-4 h-4" :class="refreshing ? 'animate-spin' : ''" />
          </button>

          <div v-if="user" class="hidden sm:flex items-center gap-2 pl-2 border-l border-[var(--border)]">
            <div class="text-right leading-tight">
              <div class="text-xs font-medium text-[var(--ink)] max-w-[96px] truncate">{{ user.display_name || user.username }}</div>
              <div class="text-[11px] text-[var(--ink-3)]">{{ roleLabels[user.role] || user.role }}</div>
            </div>
            <button
              type="button"
              class="rounded-lg p-1.5 text-[var(--ink-3)] hover:text-[var(--pact)] hover:bg-[var(--bg-subtle)] cursor-pointer transition"
              title="退出登录"
              @click="logout"
            >
              <LogOut class="w-4 h-4" />
            </button>
          </div>
        </div>
      </header>

      <!-- 全宽主舞台 -->
      <main class="flex-1 max-w-[1520px] w-full mx-auto p-4 sm:p-6">
        <DeckDrawerModal
          v-if="deckModal"
          :room="deckModal.room"
          :player="deckModal.player"
          @close="deckModal = null"
        />
        <RoomsDashboard v-else-if="activeTab === 'rooms'" />
        <AdminView v-else-if="activeTab === 'admin'" />
        <PlayersView
          v-else
          @open-deck="(payload) => (deckModal = payload)"
        />
      </main>
    </div>

    <ToastStack />
  </div>
</template>
