<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from "vue";
import {
  AlertTriangle,
  Check,
  ChevronDown,
  KeyRound,
  LayoutGrid,
  Loader2,
  LogOut,
  Moon,
  RefreshCw,
  Search,
  Shield,
  Sun,
  Type,
  X,
} from "lucide-vue-next";
import ChangePasswordModal from "./components/ChangePasswordModal.vue";
import ConfirmModal from "./components/ConfirmModal.vue";
import DeckDrawerModal from "./components/DeckDrawerModal.vue";
import LoginView from "./components/LoginView.vue";
import ToastStack from "./components/ToastStack.vue";
import { useAppState } from "./composables/useAppState";
import type { Player } from "./types";
import { matchesFuzzyQuery } from "./utils/playerSearch";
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
  state,
  rooms,
  currentRoom,
  roomDisplayName,
  maps,
  totalOnline,
  textOnly,
  connMode,
  lastHeartbeatAt,
  isSuperAdmin,
  toggleTextOnly,
  selectRoom,
  fetchSnapshot,
  bootstrap,
  logout,
  toast,
  confirmDialog,
} = useAppState();

const deckModal = ref<{ room: string; player: Player } | null>(null);
const pwModalOpen = ref(false);
const refreshing = ref(false);
const roomMenuOpen = ref(false);
const roomFilter = ref("");
const roomMenuRef = ref<HTMLElement | null>(null);
const roomSearchInputRef = ref<HTMLInputElement | null>(null);

const isLobbyView = computed(
  () => ["players", "maps", "guard", "settings", "rcon"].includes(activeTab.value) && !deckModal.value
);

const showRoomSwitcher = computed(
  () => Boolean(currentRoom.value) && (isLobbyView.value || Boolean(deckModal.value))
);

const degradedSites = computed(() => {
  // 依赖 lastHeartbeatAt 确保心跳/轮询时离线分钟数实时刷新
  const nowSec = Math.max(Date.now(), lastHeartbeatAt.value || 0) / 1000;
  const entries = Object.entries(state.value.status || {});
  const out: Array<{ name: string; offline: boolean; text: string }> = [];
  for (const [name, st] of entries) {
    if (!st.ok) {
      const ago = st.last_ok_at ? Math.max(1, Math.round((nowSec - st.last_ok_at) / 60)) : null;
      const tail = ago ? `（已离线约 ${ago} 分钟，保留离线前快照，写操作暂不可用）` : "（采集器离线，写操作暂不可用）";
      out.push({ name, offline: true, text: `${name}：${st.error || "采集器失联"}${tail}` });
    } else if (st.version_warning) {
      out.push({ name, offline: false, text: `${name}：${st.version_warning}` });
    }
  }
  return out;
});

watch(user, (u) => {
  if (!u) {
    deckModal.value = null;
    pwModalOpen.value = false;
    roomMenuOpen.value = false;
  }
});

const sortedRooms = computed(() =>
  [...rooms.value].sort((a, b) => {
    if (a.running !== b.running) return a.running ? -1 : 1;
    if (b.players_online !== a.players_online) return b.players_online - a.players_online;
    return roomDisplayName(a.container).localeCompare(roomDisplayName(b.container), "zh-CN");
  })
);

const filteredSwitcherRooms = computed(() => {
  const q = roomFilter.value.trim();
  if (!q) return sortedRooms.value;
  return sortedRooms.value.filter((r) =>
    matchesFuzzyQuery(q, [r.name, r.container, maps.value[r.map], r.map, r.site])
  );
});

function toggleRoomMenu() {
  roomMenuOpen.value = !roomMenuOpen.value;
  if (roomMenuOpen.value) {
    roomFilter.value = "";
    if (rooms.value.length > 5) {
      nextTick(() => roomSearchInputRef.value?.focus());
    }
  }
}

function onDocClick(e: MouseEvent) {
  if (!roomMenuOpen.value) return;
  const el = roomMenuRef.value;
  if (el && !el.contains(e.target as Node)) {
    roomMenuOpen.value = false;
  }
}

function onDocKeydown(e: KeyboardEvent) {
  if (e.key === "Escape" && !confirmDialog.value && !pwModalOpen.value && roomMenuOpen.value) {
    roomMenuOpen.value = false;
  }
}

function pickRoom(container: string) {
  deckModal.value = null;
  roomMenuOpen.value = false;
  selectRoom(container, "players");
}

function goGlobal(tab: "rooms" | "admin") {
  deckModal.value = null;
  roomMenuOpen.value = false;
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
  document.addEventListener("click", onDocClick);
  document.addEventListener("keydown", onDocKeydown);
});

onUnmounted(() => {
  document.removeEventListener("click", onDocClick);
  document.removeEventListener("keydown", onDocKeydown);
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

    <!-- WARNO 游戏大厅主框架（顶部毛玻璃导航 + 紧凑房间下拉切换器 + 全宽舞台） -->
    <div v-else class="min-h-screen flex flex-col">
      <header class="sticky top-0 z-30 h-14 px-4 sm:px-6 border-b border-[var(--border)] frosted-bar flex items-center justify-between gap-3">
        <!-- 左侧：品牌 + 固定两项全局导航 + 进入房间后的紧凑下拉切换器 -->
        <div class="flex items-center gap-2.5 sm:gap-3 min-w-0">
          <button
            type="button"
            class="flex items-center gap-2 shrink-0 pr-3 border-r border-[var(--border)] cursor-pointer"
            @click="goGlobal('rooms')"
          >
            <div class="w-7 h-7 rounded-lg bg-[var(--cta-bg)] text-[var(--cta-fg)] flex items-center justify-center">
              <Shield class="w-4 h-4" />
            </div>
            <span class="text-sm font-semibold tracking-tight hidden sm:inline">WARNO 大厅</span>
          </button>

          <nav class="segmented-track inline-flex items-center gap-0.5 shrink-0" aria-label="主导航">
            <button
              type="button"
              class="segmented-item inline-flex items-center gap-1.5 px-2.5 sm:px-3 py-1.5 text-xs font-medium cursor-pointer whitespace-nowrap"
              :class="!deckModal && activeTab === 'rooms' ? 'segmented-item-active' : ''"
              @click="goGlobal('rooms')"
            >
              <LayoutGrid class="w-3.5 h-3.5" />
              <span>总览</span>
              <span class="font-mono text-[11px] opacity-75 tabular-nums">{{ totalOnline }}</span>
            </button>

            <button
              v-if="isSuperAdmin"
              type="button"
              class="segmented-item inline-flex items-center gap-1.5 px-2.5 sm:px-3 py-1.5 text-xs font-medium cursor-pointer whitespace-nowrap"
              :class="!deckModal && activeTab === 'admin' ? 'segmented-item-active' : ''"
              @click="goGlobal('admin')"
            >
              <Shield class="w-3.5 h-3.5" />
              <span class="hidden sm:inline">系统权限</span>
              <span class="sm:hidden">权限</span>
            </button>
          </nav>

          <!-- 桌面端（md+）：导航右侧 1 枚紧凑当前房间下拉切换器 -->
          <div v-if="showRoomSwitcher && currentRoom" ref="roomMenuRef" class="hidden md:block relative min-w-0">
            <button
              type="button"
              class="btn-tactile surface-control inline-flex items-center gap-2 rounded-lg hover:bg-[var(--bg-hover)] px-3 py-1.5 text-xs font-medium text-[var(--ink)] cursor-pointer max-w-[200px] sm:max-w-[280px]"
              :title="`${roomDisplayName(currentRoom.container)} (${currentRoom.container})`"
              aria-haspopup="listbox"
              :aria-expanded="roomMenuOpen"
              @click="toggleRoomMenu"
            >
              <span
                class="w-2 h-2 rounded-full shrink-0"
                :class="currentRoom.running ? 'bg-[var(--ok)]' : 'bg-[var(--pact)]'"
              />
              <span class="truncate font-semibold">{{ roomDisplayName(currentRoom.container) }}</span>
              <span class="font-mono text-[11px] text-[var(--ink-2)] tabular-nums shrink-0">
                {{ currentRoom.players_online }}/{{ currentRoom.players_max || 20 }}
              </span>
              <ChevronDown
                class="w-3.5 h-3.5 text-[var(--ink-3)] shrink-0 transition-transform duration-150"
                :class="roomMenuOpen ? 'rotate-180' : ''"
              />
            </button>

            <div
              v-if="roomMenuOpen"
              class="modal-panel surface-card fixed inset-x-4 top-16 md:absolute md:inset-x-auto md:left-0 md:top-auto md:mt-2 md:w-80 rounded-2xl border border-[var(--border-strong)] shadow-xl overflow-hidden z-50"
            >
              <div class="px-3 py-2.5 border-b border-[var(--border)] flex items-center justify-between text-[11px] text-[var(--ink-2)]">
                <span>切换房间（共 {{ rooms.length }} 房）</span>
                <span class="font-mono tabular-nums">在线 {{ totalOnline }}</span>
              </div>

              <div v-if="rooms.length > 5" class="p-2 border-b border-[var(--border)]">
                <div class="relative">
                  <Search class="w-3.5 h-3.5 text-[var(--ink-3)] absolute left-2.5 top-1/2 -translate-y-1/2" />
                  <input
                    ref="roomSearchInputRef"
                    v-model="roomFilter"
                    type="text"
                    placeholder="过滤房间名 / 地图..."
                    class="surface-control w-full rounded-lg pl-8 pr-7 py-1.5 text-xs text-[var(--ink)] placeholder-[var(--ink-3)] focus:outline-none"
                  />
                  <button
                    v-if="roomFilter"
                    type="button"
                    aria-label="清空过滤"
                    class="absolute right-2 top-1/2 -translate-y-1/2 text-[var(--ink-3)] hover:text-[var(--ink)] cursor-pointer"
                    @click="roomFilter = ''"
                  >
                    <X class="w-3.5 h-3.5" />
                  </button>
                </div>
              </div>

              <div class="max-h-72 overflow-y-auto p-1.5 space-y-0.5" role="listbox">
                <button
                  v-for="r in filteredSwitcherRooms"
                  :key="r.container"
                  type="button"
                  role="option"
                  :aria-selected="currentRoom.container === r.container"
                  class="w-full flex items-center justify-between gap-2.5 rounded-xl px-2.5 py-2 text-left text-xs cursor-pointer transition"
                  :class="
                    currentRoom.container === r.container
                      ? 'bg-[var(--accent-soft)] text-[var(--ink)] font-semibold'
                      : 'text-[var(--ink-2)] hover:bg-[var(--bg-hover)] hover:text-[var(--ink)]'
                  "
                  :title="`${roomDisplayName(r.container)} (${r.container})`"
                  @click="pickRoom(r.container)"
                >
                  <div class="flex items-center gap-2 min-w-0 flex-1">
                    <span
                      class="w-2 h-2 rounded-full shrink-0"
                      :class="r.running ? 'bg-[var(--ok)]' : 'bg-[var(--pact)]'"
                    />
                    <span class="truncate text-[var(--ink)]">{{ roomDisplayName(r.container) }}</span>
                  </div>
                  <div class="flex items-center gap-2 shrink-0">
                    <span class="font-mono text-[11px] text-[var(--ink-2)] tabular-nums">
                      {{ r.players_online }}/{{ r.players_max || 20 }}
                    </span>
                    <Check
                      v-if="currentRoom.container === r.container"
                      class="w-3.5 h-3.5 text-[var(--accent)]"
                    />
                  </div>
                </button>
                <div
                  v-if="!filteredSwitcherRooms.length"
                  class="py-6 text-center text-xs text-[var(--ink-3)]"
                >
                  无匹配房间
                </div>
              </div>
            </div>
          </div>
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
            class="btn-tactile inline-flex items-center gap-1.5 rounded-lg px-2.5 py-1.5 text-xs cursor-pointer"
            :class="
              textOnly
                ? 'bg-[var(--accent-soft)] text-[var(--accent-text)] font-semibold'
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

          <div v-if="user" class="flex items-center gap-1 sm:gap-2 pl-2 border-l border-[var(--border)]">
            <div class="hidden sm:block text-right leading-tight">
              <div class="text-xs font-medium text-[var(--ink)] max-w-[96px] truncate">{{ user.display_name || user.username }}</div>
              <div class="text-[11px] text-[var(--ink-3)]">{{ roleLabels[user.role] || user.role }}</div>
            </div>
            <button
              type="button"
              class="rounded-lg p-1.5 text-[var(--ink-3)] hover:text-[var(--ink)] hover:bg-[var(--bg-subtle)] cursor-pointer transition"
              title="修改登录密码"
              aria-label="修改登录密码"
              @click="pwModalOpen = true"
            >
              <KeyRound class="w-4 h-4" />
            </button>
            <button
              type="button"
              class="rounded-lg p-1.5 text-[var(--ink-3)] hover:text-[var(--pact)] hover:bg-[var(--bg-subtle)] cursor-pointer transition"
              title="退出登录"
              aria-label="退出登录"
              @click="logout"
            >
              <LogOut class="w-4 h-4" />
            </button>
          </div>
        </div>
      </header>

      <!-- 窄屏/手机端专用房间切换条（防止顶栏横向溢出） -->
      <div
        v-if="showRoomSwitcher && currentRoom"
        class="md:hidden border-b border-[var(--border)] bg-[var(--bg-surface)] px-4 py-2 flex items-center justify-between gap-2"
      >
        <div class="flex items-center gap-2 min-w-0">
          <span
            class="w-2 h-2 rounded-full shrink-0"
            :class="currentRoom.running ? 'bg-[var(--ok)]' : 'bg-[var(--pact)]'"
          />
          <select
            :value="currentRoom.container"
            aria-label="切换房间"
            class="surface-control rounded-lg px-2.5 py-1 text-xs font-semibold text-[var(--ink)] max-w-[70vw] truncate"
            @change="pickRoom(($event.target as HTMLSelectElement).value)"
          >
            <option v-for="r in sortedRooms" :key="r.container" :value="r.container">
              {{ roomDisplayName(r.container) }} ({{ r.players_online }}/{{ r.players_max || 20 }})
            </option>
          </select>
        </div>
        <span class="font-mono text-[11px] text-[var(--ink-2)] tabular-nums shrink-0">
          共 {{ rooms.length }} 房
        </span>
      </div>

      <!-- 采集器离线 / 版本过旧非阻塞告警条（全部正常时不占位） -->
      <div
        v-if="degradedSites.length"
        class="border-b border-[var(--border)] bg-[var(--warn-soft)] px-4 sm:px-6 py-2"
      >
        <div class="max-w-[1520px] mx-auto flex flex-wrap items-center gap-x-5 gap-y-1 text-xs">
          <div
            v-for="item in degradedSites"
            :key="item.name"
            class="inline-flex items-center gap-1.5 font-medium"
            :class="item.offline ? 'text-[var(--pact)]' : 'text-[var(--warn)]'"
          >
            <AlertTriangle class="w-3.5 h-3.5 shrink-0" />
            <span>{{ item.text }}</span>
          </div>
        </div>
      </div>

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

    <ChangePasswordModal :open="pwModalOpen" @close="pwModalOpen = false" />
    <ConfirmModal />
    <ToastStack />
  </div>
</template>
