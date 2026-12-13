<script setup lang="ts">
import { computed, onMounted, ref } from "vue";
import {
  LayoutGrid,
  Loader2,
  LogOut,
  Menu,
  Moon,
  RefreshCw,
  Shield,
  Sun,
  Type,
  X,
} from "lucide-vue-next";
import DeckDrawerModal from "./components/DeckDrawerModal.vue";
import LoginView from "./components/LoginView.vue";
import ToastStack from "./components/ToastStack.vue";
import { useAppState, type NavTab } from "./composables/useAppState";
import type { Player } from "./types";
import AdminView from "./views/AdminView.vue";
import GuardView from "./views/GuardView.vue";
import MapsView from "./views/MapsView.vue";
import PlayersView from "./views/PlayersView.vue";
import RconView from "./views/RconView.vue";
import RoomsDashboard from "./views/RoomsDashboard.vue";
import SettingsView from "./views/SettingsView.vue";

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
  maps,
  isSuperAdmin,
  can,
  toggleTextOnly,
  selectRoom,
  fetchSnapshot,
  bootstrap,
  logout,
  toast,
} = useAppState();

const mobileMenuOpen = ref(false);
const deckModal = ref<{ room: string; player: Player } | null>(null);
const refreshing = ref(false);

const isRoomView = computed(() =>
  ["players", "maps", "guard", "settings", "rcon"].includes(activeTab.value)
);

const roomTabs = computed<Array<{ key: NavTab; label: string; show: boolean }>>(() => {
  const cname = currentRoom.value?.container;
  return [
    { key: "players", label: "阵营审核与卡组", show: true },
    { key: "maps", label: "地图与轮换", show: true },
    { key: "guard", label: "卡组保安", show: true },
    { key: "settings", label: "游戏设置", show: true },
    { key: "rcon", label: "RCON 控制台", show: can("rcon", cname) },
  ];
});

const pageTitle = computed(() => {
  if (activeTab.value === "rooms") return "全局总览";
  if (activeTab.value === "admin") return "系统与权限";
  return currentRoom.value?.name || currentRoom.value?.container || "房间控制台";
});

function pickRoom(container: string) {
  selectRoom(container);
  mobileMenuOpen.value = false;
}

function goGlobal(tab: "rooms" | "admin") {
  activeTab.value = tab;
  mobileMenuOpen.value = false;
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
      <span>正在连接控制台...</span>
    </div>

    <!-- 登录页 -->
    <LoginView v-else-if="authEnabled && !user" />

    <!-- 主工作台（方案1：左房间列表直达，右单层清爽页签） -->
    <div v-else class="min-h-screen flex">
      <!-- 桌面侧边栏 -->
      <aside class="hidden lg:flex lg:w-60 lg:flex-col border-r border-[var(--border)] bg-[var(--bg-surface)] shrink-0">
        <!-- 品牌头 -->
        <div class="h-14 px-5 flex items-center justify-between border-b border-[var(--border)]">
          <div class="flex items-center gap-2.5">
            <div class="w-7 h-7 rounded-lg bg-[var(--cta-bg)] text-[var(--cta-fg)] flex items-center justify-center">
              <Shield class="w-4 h-4" />
            </div>
            <span class="text-sm font-semibold tracking-tight">WARNO 控制台</span>
          </div>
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
            :title="connMode === 'sse' ? 'SSE 实时推送中' : connMode === 'poll' ? '轮询兜底中' : '重连中'"
          />
        </div>

        <!-- 导航与房间列表 -->
        <div class="flex-1 overflow-y-auto px-3 py-4 space-y-5">
          <div class="space-y-1">
            <button
              type="button"
              class="w-full flex items-center justify-between rounded-lg px-3 py-2 text-[13px] transition cursor-pointer"
              :class="
                activeTab === 'rooms'
                  ? 'bg-[var(--bg-subtle)] text-[var(--ink)] font-semibold'
                  : 'text-[var(--ink-2)] hover:text-[var(--ink)] hover:bg-[var(--bg-hover)]'
              "
              @click="goGlobal('rooms')"
            >
              <span class="flex items-center gap-2.5">
                <LayoutGrid class="w-4 h-4" />
                全局总览
              </span>
              <span class="font-mono text-xs text-[var(--ink-3)] tabular-nums">{{ totalOnline }}</span>
            </button>
          </div>

          <div class="space-y-1">
            <div class="px-3 pb-1 text-[11px] font-medium text-[var(--ink-3)] tracking-wide">
              房间列表 ({{ rooms.length }})
            </div>
            <button
              v-for="r in rooms"
              :key="r.container"
              type="button"
              class="w-full flex items-center justify-between gap-2 rounded-lg px-3 py-2 text-[13px] transition cursor-pointer text-left"
              :class="
                isRoomView && currentRoom?.container === r.container
                  ? 'bg-[var(--bg-subtle)] text-[var(--ink)] font-semibold'
                  : 'text-[var(--ink-2)] hover:text-[var(--ink)] hover:bg-[var(--bg-hover)]'
              "
              @click="pickRoom(r.container)"
            >
              <span class="flex items-center gap-2 min-w-0">
                <span
                  class="w-1.5 h-1.5 rounded-full shrink-0"
                  :class="r.running ? 'bg-[var(--ok)]' : 'bg-[var(--pact)]'"
                />
                <span class="truncate">{{ r.name || r.container }}</span>
              </span>
              <span class="font-mono text-xs text-[var(--ink-3)] tabular-nums shrink-0">
                {{ r.players_online }}/{{ r.players_max || 20 }}
              </span>
            </button>
          </div>
        </div>

        <!-- 底部账号与系统设置 -->
        <div class="p-3 border-t border-[var(--border)] space-y-2">
          <button
            v-if="isSuperAdmin"
            type="button"
            class="w-full flex items-center gap-2.5 rounded-lg px-3 py-2 text-[13px] transition cursor-pointer"
            :class="
              activeTab === 'admin'
                ? 'bg-[var(--bg-subtle)] text-[var(--ink)] font-semibold'
                : 'text-[var(--ink-2)] hover:text-[var(--ink)] hover:bg-[var(--bg-hover)]'
            "
            @click="goGlobal('admin')"
          >
            <Shield class="w-4 h-4" />
            <span>系统与权限</span>
          </button>

          <div v-if="user" class="flex items-center justify-between px-3 py-1.5">
            <div class="min-w-0">
              <div class="text-xs font-medium text-[var(--ink)] truncate">{{ user.display_name || user.username }}</div>
              <div class="text-[11px] text-[var(--ink-3)]">{{ roleLabels[user.role] || user.role }}</div>
            </div>
            <button
              type="button"
              class="rounded-lg p-1.5 text-[var(--ink-3)] hover:text-[var(--pact)] hover:bg-[var(--bg-hover)] cursor-pointer transition"
              title="退出登录"
              @click="logout"
            >
              <LogOut class="w-4 h-4" />
            </button>
          </div>
        </div>
      </aside>

      <!-- 移动端抽屉 -->
      <div
        v-if="mobileMenuOpen"
        class="fixed inset-0 z-30 bg-black/50 lg:hidden"
        @click.self="mobileMenuOpen = false"
      >
        <div class="w-64 h-full bg-[var(--bg-surface)] border-r border-[var(--border)] p-4 flex flex-col justify-between">
          <div class="space-y-4 overflow-y-auto">
            <div class="flex items-center justify-between">
              <span class="text-sm font-semibold">WARNO 控制台</span>
              <button type="button" class="text-[var(--ink-2)] p-1" @click="mobileMenuOpen = false">
                <X class="w-4 h-4" />
              </button>
            </div>
            <button
              type="button"
              class="w-full flex items-center gap-2.5 rounded-lg px-3 py-2 text-sm"
              :class="activeTab === 'rooms' ? 'bg-[var(--bg-subtle)] font-semibold' : 'text-[var(--ink-2)]'"
              @click="goGlobal('rooms')"
            >
              <LayoutGrid class="w-4 h-4" />全局总览
            </button>
            <div class="space-y-1">
              <div class="px-3 text-xs text-[var(--ink-3)]">房间列表</div>
              <button
                v-for="r in rooms"
                :key="r.container"
                type="button"
                class="w-full flex items-center justify-between rounded-lg px-3 py-2 text-sm"
                :class="isRoomView && currentRoom?.container === r.container ? 'bg-[var(--bg-subtle)] font-semibold' : 'text-[var(--ink-2)]'"
                @click="pickRoom(r.container)"
              >
                <span class="truncate">{{ r.name || r.container }}</span>
                <span class="font-mono text-xs text-[var(--ink-3)]">{{ r.players_online }}</span>
              </button>
            </div>
          </div>

          <div class="pt-3 border-t border-[var(--border)] space-y-2">
            <button
              v-if="isSuperAdmin"
              type="button"
              class="w-full flex items-center gap-2.5 rounded-lg px-3 py-2 text-sm text-[var(--ink-2)]"
              @click="goGlobal('admin')"
            >
              <Shield class="w-4 h-4" />系统与权限
            </button>
            <button
              v-if="user"
              type="button"
              class="w-full flex items-center gap-2.5 rounded-lg px-3 py-2 text-sm text-[var(--pact)]"
              @click="logout"
            >
              <LogOut class="w-4 h-4" />退出登录
            </button>
          </div>
        </div>
      </div>

      <!-- 右侧内容区 -->
      <div class="flex-1 flex flex-col min-w-0">
        <!-- 极简顶栏 -->
        <header class="h-14 px-6 border-b border-[var(--border)] bg-[var(--bg-surface)] flex items-center justify-between gap-4 sticky top-0 z-20">
          <div class="flex items-center gap-3 min-w-0">
            <button
              type="button"
              class="lg:hidden rounded-lg border border-[var(--border)] p-1.5 text-[var(--ink-2)]"
              @click="mobileMenuOpen = true"
            >
              <Menu class="w-4 h-4" />
            </button>
            <h1 class="text-base font-semibold text-[var(--ink)] truncate">{{ pageTitle }}</h1>
            <span
              v-if="isRoomView && currentRoom"
              class="hidden sm:inline text-xs text-[var(--ink-2)] truncate"
            >
              {{ maps[currentRoom.map] || currentRoom.map }} · {{ currentRoom.phase }}
            </span>
          </div>

          <div class="flex items-center gap-2 shrink-0">
            <button
              type="button"
              class="inline-flex items-center gap-1.5 rounded-lg border border-[var(--border)] bg-[var(--bg-surface)] hover:bg-[var(--bg-subtle)] px-2.5 py-1.5 text-xs text-[var(--ink-2)] hover:text-[var(--ink)] transition cursor-pointer"
              :title="theme === 'light' ? '切换为纯黑深色模式' : '切换为极简浅色模式'"
              @click="toggleTheme"
            >
              <Moon v-if="theme === 'light'" class="w-3.5 h-3.5" />
              <Sun v-else class="w-3.5 h-3.5" />
              <span class="hidden sm:inline">{{ theme === "light" ? "深色" : "浅色" }}</span>
            </button>

            <button
              type="button"
              class="inline-flex items-center gap-1.5 rounded-lg border px-2.5 py-1.5 text-xs transition cursor-pointer"
              :class="
                textOnly
                  ? 'border-[var(--ink)] bg-[var(--cta-bg)] text-[var(--cta-fg)]'
                  : 'border-[var(--border)] bg-[var(--bg-surface)] hover:bg-[var(--bg-subtle)] text-[var(--ink-2)] hover:text-[var(--ink)]'
              "
              title="开启后跳过单位卡片和师徽图片加载"
              @click="toggleTextOnly"
            >
              <Type class="w-3.5 h-3.5" />
              <span class="hidden sm:inline">{{ textOnly ? "纯文字：开" : "纯文字" }}</span>
            </button>

            <button
              type="button"
              class="rounded-lg border border-[var(--border)] bg-[var(--bg-surface)] hover:bg-[var(--bg-subtle)] p-1.5 text-[var(--ink-2)] hover:text-[var(--ink)] transition cursor-pointer"
              title="同步最新快照"
              @click="manualRefresh"
            >
              <RefreshCw class="w-4 h-4" :class="refreshing ? 'animate-spin' : ''" />
            </button>
          </div>
        </header>

        <!-- 房间内单行下划线页签（绝不叠两层菜单） -->
        <div
          v-if="isRoomView && currentRoom"
          class="px-6 border-b border-[var(--border)] bg-[var(--bg-surface)] flex items-center gap-6 overflow-x-auto"
        >
          <button
            v-for="t in roomTabs.filter((x) => x.show)"
            :key="t.key"
            type="button"
            class="py-3 text-[13px] whitespace-nowrap border-b-2 transition cursor-pointer"
            :class="
              activeTab === t.key
                ? 'border-[var(--ink)] text-[var(--ink)] font-semibold'
                : 'border-transparent text-[var(--ink-2)] hover:text-[var(--ink)]'
            "
            @click="activeTab = t.key"
          >
            {{ t.label }}
          </button>
        </div>

        <!-- 大留白主画布 -->
        <main class="flex-1 p-6 max-w-[1440px] w-full mx-auto">
          <RoomsDashboard v-if="activeTab === 'rooms'" />
          <PlayersView
            v-else-if="activeTab === 'players'"
            @open-deck="(payload) => (deckModal = payload)"
          />
          <MapsView v-else-if="activeTab === 'maps'" />
          <GuardView v-else-if="activeTab === 'guard'" />
          <SettingsView v-else-if="activeTab === 'settings'" />
          <RconView v-else-if="activeTab === 'rcon'" />
          <AdminView v-else-if="activeTab === 'admin'" />
        </main>
      </div>
    </div>

    <DeckDrawerModal
      v-if="deckModal"
      :room="deckModal.room"
      :player="deckModal.player"
      @close="deckModal = null"
    />

    <ToastStack />
  </div>
</template>
