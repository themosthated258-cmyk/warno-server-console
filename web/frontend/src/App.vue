<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from "vue";
import {
  Activity,
  AlertTriangle,
  Check,
  ChevronDown,
  CloudDownload,
  Contact,
  KeyRound,
  LayoutGrid,
  Loader2,
  LogOut,
  Moon,
  RefreshCw,
  Search,
  Shield,
  Sliders,
  Sun,
  Type,
  X,
} from "lucide-vue-next";
import ChangePasswordModal from "./components/ChangePasswordModal.vue";
import AppUpgradeModal from "./components/AppUpgradeModal.vue";
import WhatsNewModal from "./components/WhatsNewModal.vue";
import ConfirmModal from "./components/ConfirmModal.vue";
import DeckDrawerModal from "./components/DeckDrawerModal.vue";
import LoginView from "./components/LoginView.vue";
import ToastStack from "./components/ToastStack.vue";
import { useAppState } from "./composables/useAppState";
import type { Player } from "./types";
import { formatUpdateNoticeHeadline } from "./utils/dataUpdateNotice";
import { formatDisplayVersion } from "./utils/uiFreshness";
import { formatBytes } from "./model";
import { matchesFuzzyQuery } from "./utils/playerSearch";
import AdminView from "./views/AdminView.vue";
import PlayerArchiveView from "./views/PlayerArchiveView.vue";
import PlayersView from "./views/PlayersView.vue";
import RoomsDashboard from "./views/RoomsDashboard.vue";
import TelemetryView from "./views/TelemetryView.vue";

const {
  theme,
  toggleTheme,
  authLoading,
  authEnabled,
  user,
  roleLabels,
  activeTab,
  dataUpdateNotice,
  dataSyncBannerJob,
  hasVisibleDataUpdate,
  dismissDataUpdate,
  openDataSyncTab,
  uiUpdatePending,
  reloadToLatestUi,
  appUpdateNotice,
  hasVisibleAppUpdate,
  dismissAppUpdate,
  openAppUpgradeModal,
  serverVersion,
  whatsNewInfo,
  openWhatsNewModal,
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
  isAdminPlus,
  toggleTextOnly,
  selectRoom,
  fetchSnapshot,
  bootstrap,
  logout,
  toast,
  confirmDialog,
} = useAppState();

const deckModal = ref<{ room: string; player: Player } | null>(null);

// 修复查看卡组不随玩家换卡自动刷新：从 rooms 实时查出最新玩家对象，避免传静态快照
const liveDeckPlayer = computed<Player | null>(() => {
  const modal = deckModal.value;
  if (!modal) return null;
  const room = rooms.value.find((r) => r.id === modal.room);
  const live = room?.players?.find((p) => p.id === modal.player.id);
  return live || modal.player;
});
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

const headerDisplayVersion = computed(
  () =>
    formatDisplayVersion(
      whatsNewInfo.value?.app_version || serverVersion.value || "0.8.0-beta.1"
    ) || "0.8 Beta"
);

const dataJobRunning = computed(() => dataSyncBannerJob.value?.state === "running");

const showUnifiedUpdateBanner = computed(
  () =>
    isSuperAdmin.value &&
    (dataJobRunning.value || hasVisibleAppUpdate.value || hasVisibleDataUpdate.value)
);

const showBannerDismiss = computed(
  () => hasVisibleAppUpdate.value || hasVisibleDataUpdate.value
);

const showBothUpdates = computed(
  () =>
    !dataJobRunning.value &&
    hasVisibleAppUpdate.value &&
    Boolean(appUpdateNotice.value) &&
    hasVisibleDataUpdate.value &&
    Boolean(dataUpdateNotice.value)
);

const showAppOnlyUpdate = computed(
  () =>
    !dataJobRunning.value &&
    hasVisibleAppUpdate.value &&
    Boolean(appUpdateNotice.value) &&
    !showBothUpdates.value
);

const showDataOnlyUpdate = computed(
  () =>
    !dataJobRunning.value &&
    hasVisibleDataUpdate.value &&
    Boolean(dataUpdateNotice.value) &&
    !showBothUpdates.value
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
    return roomDisplayName(a.id).localeCompare(roomDisplayName(b.id), "zh-CN");
  })
);

const filteredSwitcherRooms = computed(() => {
  const q = roomFilter.value.trim();
  if (!q) return sortedRooms.value;
  return sortedRooms.value.filter((r) =>
    matchesFuzzyQuery(q, [r.name, r.id, maps.value[r.map], r.map, r.site])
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

function goGlobal(tab: "rooms" | "players" | "archive" | "telemetry" | "admin") {
  deckModal.value = null;
  roomMenuOpen.value = false;
  if (tab === "players") {
    const target = currentRoom.value || sortedRooms.value[0];
    if (target) {
      selectRoom(target.id, "players");
      return;
    }
  }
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

function dismissVisibleUpdates() {
  let dismissed = false;
  if (hasVisibleAppUpdate.value && appUpdateNotice.value?.latest_version) {
    dismissAppUpdate(appUpdateNotice.value.latest_version);
    dismissed = true;
  }
  if (hasVisibleDataUpdate.value && dataUpdateNotice.value?.remote_version) {
    dismissDataUpdate(dataUpdateNotice.value.remote_version);
    dismissed = true;
  }
  if (dismissed) {
    toast("已忽略此版本提醒，下次有更新版本时会自动提示", "info");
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

    <!-- WARNO 游戏大厅主框架（1:1 样稿顶部毛玻璃导航 + 全宽 1440px 舞台） -->
    <div v-else class="min-h-screen flex flex-col">
      <header class="proto-header frosted-bar">
        <div class="proto-header-inner">
          <!-- 左侧：品牌标识 + 数据版本 + 实时状态点 -->
          <button
            type="button"
            class="brand-lockup bg-transparent border-0 p-0 cursor-pointer"
            @click="goGlobal('rooms')"
          >
            <div class="brand-mark">
              <Shield class="w-4 h-4" />
            </div>
            <div class="brand-text">
              <span class="brand-title">WARNO 控制器 2.0</span>
              <span class="brand-version mono hidden sm:inline">{{ state.data_version }}</span>
            </div>
            <span
              class="brand-live-dot"
              :style="{
                backgroundColor:
                  connMode === 'sse'
                    ? 'var(--ok)'
                    : connMode === 'reconnecting'
                    ? 'var(--warn)'
                    : connMode === 'poll'
                    ? 'var(--nato)'
                    : 'var(--danger)',
              }"
              :title="connMode === 'sse' ? 'SSE 实时状态同步中' : connMode === 'poll' ? '轮询兜底同步中' : '重连中'"
            />
          </button>

          <!-- 中间：Apple HIG 主分段导航 -->
          <nav class="proto-nav segmented-track" aria-label="主导航">
            <button
              type="button"
              class="segmented-item"
              :class="!deckModal && activeTab === 'rooms' ? 'segmented-item-active' : ''"
              @click="goGlobal('rooms')"
            >
              <LayoutGrid class="w-3.5 h-3.5" />
              <span>总览大厅</span>
              <span class="nav-badge mono">{{ totalOnline }}</span>
            </button>

            <button
              v-if="rooms.length"
              type="button"
              class="segmented-item"
              :class="isLobbyView || Boolean(deckModal) ? 'segmented-item-active' : ''"
              @click="goGlobal('players')"
            >
              <Sliders class="w-3.5 h-3.5" />
              <span>房间控制</span>
              <span v-if="currentRoom" class="nav-badge hidden lg:inline max-w-[120px] truncate">
                {{ currentRoom.site }} · {{ currentRoom.container.replace(/^warno-/, "") }}
              </span>
            </button>

            <button
              type="button"
              class="segmented-item"
              :class="!deckModal && activeTab === 'archive' ? 'segmented-item-active' : ''"
              @click="goGlobal('archive')"
            >
              <Contact class="w-3.5 h-3.5" />
              <span>玩家档案</span>
            </button>

            <button
              v-if="isAdminPlus"
              type="button"
              class="segmented-item"
              :class="!deckModal && activeTab === 'telemetry' ? 'segmented-item-active' : ''"
              @click="goGlobal('telemetry')"
            >
              <Activity class="w-3.5 h-3.5" />
              <span>节点遥测</span>
            </button>

            <button
              v-if="isSuperAdmin"
              type="button"
              class="segmented-item relative"
              :class="!deckModal && activeTab === 'admin' ? 'segmented-item-active' : ''"
              @click="goGlobal('admin')"
            >
              <Shield class="w-3.5 h-3.5" />
              <span>系统管理</span>
              <span
                v-if="hasVisibleDataUpdate || dataSyncBannerJob?.state === 'running'"
                class="absolute top-1 right-1 w-2 h-2 rounded-full bg-[var(--accent)]"
                title="有可用数据更新或热更任务进行中"
              />
            </button>
          </nav>

          <!-- 右侧：快捷切房 + 主题/纯文字/刷新 + 账号操作 -->
          <div class="proto-header-tools">
            <div v-if="showRoomSwitcher && currentRoom" ref="roomMenuRef" class="hidden md:block relative">
              <button
                type="button"
                class="btn btn-subtle btn-sm max-w-[200px]"
                :title="`${roomDisplayName(currentRoom.id)} (${currentRoom.id})`"
                aria-haspopup="listbox"
                :aria-expanded="roomMenuOpen"
                @click="toggleRoomMenu"
              >
                <span class="status-dot" :class="currentRoom.running ? 'is-ok' : 'is-danger'" />
                <span class="truncate">{{ roomDisplayName(currentRoom.id) }}</span>
                <ChevronDown
                  class="w-3.5 h-3.5 shrink-0 transition-transform duration-150"
                  :class="roomMenuOpen ? 'rotate-180' : ''"
                />
              </button>

              <div
                v-if="roomMenuOpen"
                class="modal-panel surface-elevated fixed inset-x-4 top-16 md:absolute md:inset-x-auto md:right-0 md:top-auto md:mt-2 md:w-80 overflow-hidden z-50"
              >
                <div class="px-3.5 py-2.5 border-b border-[var(--border)] flex items-center justify-between text-xs text-[var(--ink-2)]">
                  <span>切换房间（共 {{ rooms.length }} 房）</span>
                  <span class="mono">在线 {{ totalOnline }}</span>
                </div>

                <div v-if="rooms.length > 5" class="p-2 border-b border-[var(--border)]">
                  <div class="relative">
                    <Search class="w-3.5 h-3.5 text-[var(--ink-3)] absolute left-2.5 top-1/2 -translate-y-1/2" />
                    <input
                      ref="roomSearchInputRef"
                      v-model="roomFilter"
                      type="text"
                      placeholder="过滤房间名 / 地图..."
                      class="field-input pl-8 pr-7"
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
                    :key="r.id"
                    type="button"
                    role="option"
                    :aria-selected="currentRoom.id === r.id"
                    class="w-full flex items-center justify-between gap-2.5 rounded-xl px-2.5 py-2 text-left text-xs cursor-pointer transition"
                    :class="
                      currentRoom.id === r.id
                        ? 'bg-[var(--accent-soft)] text-[var(--ink)] font-semibold'
                        : 'text-[var(--ink-2)] hover:bg-[var(--bg-hover)] hover:text-[var(--ink)]'
                    "
                    :title="`${roomDisplayName(r.id)} (${r.id})`"
                    @click="pickRoom(r.id)"
                  >
                    <div class="flex items-center gap-2 min-w-0 flex-1">
                      <span class="status-dot" :class="r.running ? 'is-ok' : 'is-danger'" />
                      <span class="truncate text-[var(--ink)]">{{ roomDisplayName(r.id) }}</span>
                    </div>
                    <div class="flex items-center gap-2 shrink-0">
                      <span class="mono text-[11px] text-[var(--ink-2)]">
                        {{ r.players_online }}/{{ r.players_max || 20 }}
                      </span>
                      <Check v-if="currentRoom.id === r.id" class="w-3.5 h-3.5 text-[var(--accent)]" />
                    </div>
                  </button>
                  <div v-if="!filteredSwitcherRooms.length" class="py-6 text-center text-xs text-[var(--ink-3)]">
                    无匹配房间
                  </div>
                </div>
              </div>
            </div>

            <button
              type="button"
              class="btn btn-subtle btn-sm mono text-[11px]"
              :title="`查看 ${headerDisplayVersion} 更新公告（原始版本 ${serverVersion || '-'}）`"
              aria-label="查看控制台更新公告"
              @click="openWhatsNewModal()"
            >
              {{ headerDisplayVersion }}
            </button>

            <button
              type="button"
              class="btn btn-subtle btn-icon"
              :title="theme === 'light' ? '切换为曜石纯黑深色模式' : '切换为通透浅色模式'"
              aria-label="切换浅色或深色主题"
              @click="toggleTheme"
            >
              <Moon v-if="theme === 'light'" class="w-4 h-4" />
              <Sun v-else class="w-4 h-4" />
            </button>

            <button
              type="button"
              class="btn btn-sm"
              :class="textOnly ? 'btn-nato' : 'btn-subtle'"
              title="开启后跳过单位卡片和师徽图片加载"
              @click="toggleTextOnly"
            >
              <Type class="w-3.5 h-3.5" />
              <span class="hidden sm:inline">{{ textOnly ? "纯文字：开" : "纯文字" }}</span>
            </button>

            <button
              type="button"
              class="btn btn-subtle btn-icon"
              title="同步最新快照"
              aria-label="同步最新快照"
              @click="manualRefresh"
            >
              <RefreshCw class="w-4 h-4" :class="refreshing ? 'animate-spin' : ''" />
            </button>

            <div v-if="user" class="flex items-center gap-1.5 pl-2 border-l border-[var(--border)]">
              <div class="hidden sm:block text-right leading-tight">
                <div class="text-xs font-semibold text-[var(--ink)] max-w-[96px] truncate">{{ user.display_name || user.username }}</div>
                <div class="text-[11px] text-[var(--ink-3)]">{{ roleLabels[user.role] || user.role }}</div>
              </div>
              <button
                type="button"
                class="btn btn-ghost btn-icon"
                title="修改登录密码"
                aria-label="修改登录密码"
                @click="pwModalOpen = true"
              >
                <KeyRound class="w-4 h-4" />
              </button>
              <button
                type="button"
                class="btn btn-ghost btn-icon"
                title="退出登录"
                aria-label="退出登录"
                @click="logout"
              >
                <LogOut class="w-4 h-4" />
              </button>
            </div>
          </div>
        </div>
      </header>

      <!-- 窄屏/手机端专用房间切换条 -->
      <div
        v-if="showRoomSwitcher && currentRoom"
        class="md:hidden border-b border-[var(--border)] bg-[var(--bg-surface)] px-4 py-2 flex items-center justify-between gap-2"
      >
        <div class="flex items-center gap-2 min-w-0 flex-1">
          <span class="status-dot" :class="currentRoom.running ? 'is-ok' : 'is-danger'" />
          <select
            :value="currentRoom.id"
            aria-label="切换房间"
            class="field-select max-w-[70vw]"
            @change="pickRoom(($event.target as HTMLSelectElement).value)"
          >
            <option v-for="r in sortedRooms" :key="r.id" :value="r.id">
              {{ roomDisplayName(r.id) }} ({{ r.players_online }}/{{ r.players_max || 20 }})
            </option>
          </select>
        </div>
        <span class="mono text-xs text-[var(--ink-2)] shrink-0">共 {{ rooms.length }} 房</span>
      </div>

      <!-- 采集器离线 / 版本过旧非阻塞告警条 -->
      <div
        v-if="degradedSites.length"
        class="border-b border-[var(--border)] bg-[var(--warn-soft)] px-5 py-2.5"
      >
        <div class="max-w-[1440px] mx-auto flex flex-wrap items-center gap-x-5 gap-y-1 text-xs">
          <div
            v-for="item in degradedSites"
            :key="item.name"
            class="inline-flex items-center gap-1.5 font-medium"
            :class="item.offline ? 'text-[var(--danger)]' : 'text-[var(--warn)]'"
          >
            <AlertTriangle class="w-3.5 h-3.5 shrink-0" />
            <span>{{ item.text }}</span>
          </div>
        </div>
      </div>

      <!-- 前端新版挂起提示横幅：正在编辑/弹窗时保护现场，可随时一键刷新 -->
      <div
        v-if="uiUpdatePending"
        class="border-b border-[var(--border)] bg-[var(--warn-soft)] px-5 py-3"
      >
        <div class="max-w-[1440px] mx-auto flex flex-wrap items-center justify-between gap-3 text-xs">
          <div class="flex items-center gap-2 min-w-0 text-[var(--ink)]">
            <RefreshCw class="w-4 h-4 text-[var(--accent)] shrink-0" />
            <span class="font-medium">
              控制台前端已升级至新版，当前为保护你的编辑暂未刷新
            </span>
          </div>
          <button
            type="button"
            class="btn btn-sm bg-[var(--cta-bg)] text-[var(--cta-fg)] shrink-0"
            @click="reloadToLatestUi()"
          >
            立即刷新到新版
          </button>
        </div>
      </div>

      <!-- 统一更新提醒横幅：程序更新 + 数据更新 + 运行中数据任务（仅超级管理员可见） -->
      <div
        v-if="showUnifiedUpdateBanner"
        class="border-b border-[var(--border)] bg-[var(--accent-soft)] px-5 py-3"
      >
        <div class="max-w-[1440px] mx-auto flex flex-wrap items-center justify-between gap-3 text-xs">
          <template v-if="dataJobRunning && dataSyncBannerJob">
            <div class="flex items-center gap-2 min-w-0 flex-1 text-[var(--ink)]">
              <Loader2 class="w-4 h-4 animate-spin text-[var(--accent)] shrink-0" />
              <span class="font-medium truncate">
                {{ dataSyncBannerJob.message || "正在后台热更新游戏数据..." }}
              </span>
              <span
                v-if="dataSyncBannerJob.to_download > 0"
                class="mono text-[11px] text-[var(--ink-2)] shrink-0"
              >
                {{ dataSyncBannerJob.downloaded }} / {{ dataSyncBannerJob.to_download }}
              </span>
              <span
                v-if="dataSyncBannerJob.bytes_downloaded > 0"
                class="mono text-[11px] text-[var(--ink-2)] shrink-0"
              >
                · {{ formatBytes(dataSyncBannerJob.bytes_downloaded) }}
              </span>
            </div>
            <div class="flex flex-wrap items-center gap-1.5 shrink-0">
              <button
                v-if="hasVisibleAppUpdate && appUpdateNotice"
                type="button"
                class="btn btn-sm bg-[var(--cta-bg)] text-[var(--cta-fg)]"
                @click="openAppUpgradeModal()"
              >
                一键更新中心
              </button>
              <button
                type="button"
                class="btn btn-subtle btn-sm"
                @click="openDataSyncTab()"
              >
                查看详情
              </button>
              <button
                v-if="showBannerDismiss"
                type="button"
                class="btn btn-ghost btn-sm"
                @click="dismissVisibleUpdates"
              >
                暂不提醒
              </button>
            </div>
          </template>

          <template v-else-if="showBothUpdates && appUpdateNotice && dataUpdateNotice">
            <div class="flex flex-wrap items-center gap-2 min-w-0 flex-1">
              <CloudDownload class="w-4 h-4 text-[var(--accent)] shrink-0" />
              <span class="font-semibold text-[var(--ink)]">
                发现新版程序（{{ formatDisplayVersion(appUpdateNotice.latest_version) }}）与新版游戏数据（{{ dataUpdateNotice.remote_version }}）
              </span>
            </div>
            <div class="flex flex-wrap items-center gap-1.5 shrink-0">
              <button
                type="button"
                class="btn btn-sm bg-[var(--cta-bg)] text-[var(--cta-fg)]"
                @click="openAppUpgradeModal()"
              >
                一键更新中心
              </button>
              <button
                v-if="showBannerDismiss"
                type="button"
                class="btn btn-ghost btn-sm"
                @click="dismissVisibleUpdates"
              >
                暂不提醒
              </button>
            </div>
          </template>

          <template v-else-if="showAppOnlyUpdate && appUpdateNotice">
            <div class="flex items-center gap-2.5 min-w-0 flex-1">
              <CloudDownload class="w-4 h-4 text-[var(--accent)] shrink-0" />
              <span class="font-semibold text-[var(--ink)] shrink-0">
                发现新版程序（{{ formatDisplayVersion(appUpdateNotice.latest_version) }}）
              </span>
              <span
                v-if="appUpdateNotice.release_name"
                class="text-[var(--ink-2)] truncate"
              >
                {{ appUpdateNotice.release_name }}
              </span>
            </div>
            <div class="flex flex-wrap items-center gap-1.5 shrink-0">
              <button
                type="button"
                class="btn btn-sm bg-[var(--cta-bg)] text-[var(--cta-fg)]"
                @click="openAppUpgradeModal()"
              >
                一键更新中心
              </button>
              <button
                v-if="showBannerDismiss"
                type="button"
                class="btn btn-ghost btn-sm"
                @click="dismissVisibleUpdates"
              >
                暂不提醒
              </button>
            </div>
          </template>

          <template v-else-if="showDataOnlyUpdate && dataUpdateNotice">
            <div class="flex items-center gap-2.5 min-w-0 flex-1">
              <CloudDownload class="w-4 h-4 text-[var(--accent)] shrink-0" />
              <span class="font-semibold text-[var(--ink)] shrink-0">
                发现新版游戏数据（{{ dataUpdateNotice.remote_version }}）
              </span>
              <span class="text-[var(--ink-2)] truncate">
                {{ formatUpdateNoticeHeadline(dataUpdateNotice) }}
                <template v-if="dataUpdateNotice.estimated_download_bytes">
                  · {{ formatBytes(dataUpdateNotice.estimated_download_bytes) }}
                </template>
              </span>
            </div>
            <div class="flex flex-wrap items-center gap-1.5 shrink-0">
              <button
                type="button"
                class="btn btn-sm bg-[var(--cta-bg)] text-[var(--cta-fg)]"
                @click="openAppUpgradeModal()"
              >
                一键更新中心
              </button>
              <button
                type="button"
                class="btn btn-subtle btn-sm"
                @click="openDataSyncTab()"
              >
                查看详情
              </button>
              <button
                v-if="showBannerDismiss"
                type="button"
                class="btn btn-ghost btn-sm"
                @click="dismissVisibleUpdates"
              >
                暂不提醒
              </button>
            </div>
          </template>
        </div>
      </div>

      <!-- 全宽主舞台（1:1 样稿 .proto-main 比例与留白） -->
      <main class="proto-main w-full flex-1">
        <DeckDrawerModal
          v-if="deckModal"
          :room="deckModal.room"
          :player="liveDeckPlayer"
          @close="deckModal = null"
        />
        <RoomsDashboard
          v-else-if="activeTab === 'rooms'"
          @open-deck="(payload) => (deckModal = payload)"
        />
        <PlayerArchiveView v-else-if="activeTab === 'archive'" />
        <TelemetryView v-else-if="activeTab === 'telemetry' && isAdminPlus" />
        <AdminView v-else-if="activeTab === 'admin'" />
        <PlayersView
          v-else
          @open-deck="(payload) => (deckModal = payload)"
        />
      </main>
    </div>

    <ChangePasswordModal :open="pwModalOpen" @close="pwModalOpen = false" />
    <AppUpgradeModal v-if="isSuperAdmin" />
    <WhatsNewModal />
    <ConfirmModal />
    <ToastStack />
  </div>
</template>
