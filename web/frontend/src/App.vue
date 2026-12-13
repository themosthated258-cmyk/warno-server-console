<script setup lang="ts">
import { computed, onMounted, ref } from "vue";
import {
  LayoutDashboard,
  Loader2,
  LogOut,
  Map as MapIcon,
  Menu,
  RefreshCw,
  Shield,
  ShieldCheck,
  Sliders,
  Terminal,
  Type,
  Users,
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
  authLoading,
  authEnabled,
  user,
  roleLabels,
  activeTab,
  totalOnline,
  textOnly,
  connMode,
  serverVersion,
  isSuperAdmin,
  can,
  toggleTextOnly,
  fetchSnapshot,
  bootstrap,
  logout,
  toast,
} = useAppState();

const mobileMenuOpen = ref(false);
const deckModal = ref<{ room: string; player: Player } | null>(null);
const refreshing = ref(false);

const navItems = computed<Array<{ key: NavTab; label: string; icon: any; show: boolean }>>(() => [
  { key: "rooms", label: "房间总览", icon: LayoutDashboard, show: true },
  { key: "players", label: "玩家与卡组", icon: Users, show: true },
  { key: "maps", label: "地图与轮换", icon: MapIcon, show: true },
  { key: "settings", label: "游戏设置", icon: Sliders, show: true },
  { key: "guard", label: "卡组保安", icon: ShieldCheck, show: true },
  { key: "rcon", label: "RCON 控制台", icon: Terminal, show: can("rcon") },
  { key: "admin", label: "超级管理", icon: Shield, show: isSuperAdmin.value },
]);

function switchTab(tab: NavTab) {
  activeTab.value = tab;
  mobileMenuOpen.value = false;
}

async function manualRefresh() {
  refreshing.value = true;
  try {
    await fetchSnapshot();
    toast("已同步最新全量快照", "info");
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
  <div class="min-h-screen bg-[#0d0e10] text-[#eceef2]">
    <div v-if="authLoading" class="min-h-screen flex items-center justify-center gap-2 text-xs text-[#8e939e]">
      <Loader2 class="w-4 h-4 animate-spin text-[#c8a55a]" />
      <span class="font-mono tracking-wider uppercase">Connecting to WARNO Tactical Console...</span>
    </div>

    <LoginView v-else-if="authEnabled && !user" />

    <div v-else class="min-h-screen flex flex-col lg:flex-row">
      <!-- 桌面侧边栏：哑光炭黑建筑风 -->
      <aside class="hidden lg:flex lg:w-52 lg:flex-col border-r border-[#22242a] bg-[#111215] shrink-0">
        <div class="h-12 px-4 border-b border-[#22242a] flex items-center gap-2.5">
          <div class="w-7 h-7 rounded border border-[#c8a55a]/45 bg-[#1b1812] flex items-center justify-center text-[#c8a55a]">
            <Shield class="w-3.5 h-3.5" />
          </div>
          <div class="min-w-0">
            <div class="text-xs font-semibold text-[#eceef2] tracking-wide truncate">WARNO 战术控制台</div>
            <div class="text-[10px] text-[#6d727d] font-mono">REV {{ serverVersion }}</div>
          </div>
        </div>

        <nav class="flex-1 py-2.5 px-2 space-y-0.5">
          <button
            v-for="item in navItems.filter((n) => n.show)"
            :key="item.key"
            type="button"
            class="w-full flex items-center gap-2.5 rounded-sm px-3 py-2 text-xs font-medium transition cursor-pointer border-l-2"
            :class="
              activeTab === item.key
                ? 'border-l-[#c8a55a] bg-[#1a1c21] text-[#eceef2]'
                : 'border-l-transparent text-[#8e939e] hover:text-[#eceef2] hover:bg-[#16181c]'
            "
            @click="switchTab(item.key)"
          >
            <component
              :is="item.icon"
              class="w-3.5 h-3.5 shrink-0"
              :class="activeTab === item.key ? 'text-[#c8a55a]' : ''"
            />
            <span>{{ item.label }}</span>
          </button>
        </nav>

        <div class="p-3 border-t border-[#22242a] text-[10px] text-[#5b606b] font-mono space-y-0.5">
          <div>DIRECT VPS1 LINK</div>
          <div>LAZY WEBP · LOW BANDWIDTH</div>
        </div>
      </aside>

      <!-- 移动端抽屉导航 -->
      <div
        v-if="mobileMenuOpen"
        class="fixed inset-0 z-30 bg-black/70 lg:hidden"
        @click.self="mobileMenuOpen = false"
      >
        <div class="w-56 h-full bg-[#111215] border-r border-[#26282e] p-3 space-y-1.5">
          <div class="flex items-center justify-between pb-2 border-b border-[#22242a]">
            <span class="text-xs font-semibold text-[#eceef2]">导航菜单</span>
            <button type="button" class="text-[#8e939e] p-1" @click="mobileMenuOpen = false">
              <X class="w-4 h-4" />
            </button>
          </div>
          <button
            v-for="item in navItems.filter((n) => n.show)"
            :key="item.key"
            type="button"
            class="w-full flex items-center gap-2.5 rounded-sm px-3 py-2 text-xs font-medium border-l-2"
            :class="
              activeTab === item.key
                ? 'border-l-[#c8a55a] bg-[#1a1c21] text-[#eceef2]'
                : 'border-l-transparent text-[#8e939e]'
            "
            @click="switchTab(item.key)"
          >
            <component :is="item.icon" class="w-4 h-4" />
            <span>{{ item.label }}</span>
          </button>
        </div>
      </div>

      <!-- 主区 -->
      <div class="flex-1 flex flex-col min-w-0">
        <header class="h-12 px-4 border-b border-[#22242a] bg-[#111215]/95 backdrop-blur-sm flex items-center justify-between gap-2 sticky top-0 z-20">
          <div class="flex items-center gap-3">
            <button
              type="button"
              class="lg:hidden rounded border border-[#2a2d35] bg-[#17191d] p-1.5 text-[#b5bac4]"
              @click="mobileMenuOpen = true"
            >
              <Menu class="w-4 h-4" />
            </button>

            <div class="inline-flex items-center gap-2 text-[11px] font-mono">
              <span
                class="w-2 h-2 rounded-full shrink-0"
                :class="
                  connMode === 'sse'
                    ? 'bg-[#63a375]'
                    : connMode === 'reconnecting'
                    ? 'bg-[#c8a55a]'
                    : connMode === 'poll'
                    ? 'bg-[#4a80b5]'
                    : 'bg-[#bf5049]'
                "
              />
              <span class="text-[#b5bac4]">
                {{
                  connMode === "sse"
                    ? "SSE 实时"
                    : connMode === "reconnecting"
                    ? "重连中"
                    : connMode === "poll"
                    ? "轮询兜底"
                    : "已断开"
                }}
              </span>
              <span class="text-[#3a3d46]">|</span>
              <span class="text-[#8e939e] tabular-nums">在线 {{ totalOnline }} 人</span>
            </div>
          </div>

          <div class="flex items-center gap-2">
            <button
              type="button"
              class="inline-flex items-center gap-1 rounded border px-2.5 py-1 text-[11px] cursor-pointer transition"
              :class="
                textOnly
                  ? 'bg-[#1f1b12] border-[#c8a55a]/60 text-[#e4c47a]'
                  : 'bg-[#17191d] border-[#2a2d35] text-[#9ea4af] hover:text-[#eceef2]'
              "
              title="开启后不加载单位图片与师徽，极限省流"
              @click="toggleTextOnly"
            >
              <Type class="w-3.5 h-3.5" />
              <span class="hidden sm:inline">{{ textOnly ? "纯文字省流：开" : "纯文字" }}</span>
            </button>

            <button
              type="button"
              class="rounded border border-[#2a2d35] bg-[#17191d] hover:bg-[#1e2127] p-1.5 text-[#9ea4af] hover:text-[#eceef2] cursor-pointer"
              title="强制同步快照"
              @click="manualRefresh"
            >
              <RefreshCw class="w-3.5 h-3.5" :class="refreshing ? 'animate-spin' : ''" />
            </button>

            <div v-if="user" class="flex items-center gap-2 pl-2 border-l border-[#24262c]">
              <div class="hidden sm:block text-right leading-tight">
                <div class="text-xs font-medium text-[#eceef2]">{{ user.display_name || user.username }}</div>
                <div class="text-[10px] text-[#c8a55a] font-mono">{{ roleLabels[user.role] || user.role }}</div>
              </div>
              <button
                type="button"
                class="inline-flex items-center rounded border border-[#2a2d35] bg-[#17191d] hover:border-[#bf5049]/60 hover:text-[#e38b86] p-1.5 text-[#9ea4af] cursor-pointer"
                title="退出登录"
                @click="logout"
              >
                <LogOut class="w-3.5 h-3.5" />
              </button>
            </div>
            <span v-else class="rounded border border-[#2a2d35] bg-[#17191d] px-2 py-0.5 text-[11px] text-[#8e939e]">
              只读模式
            </span>
          </div>
        </header>

        <main class="flex-1 p-4 sm:p-5 max-w-[1640px] w-full mx-auto">
          <RoomsDashboard v-if="activeTab === 'rooms'" />
          <PlayersView
            v-else-if="activeTab === 'players'"
            @open-deck="(payload) => (deckModal = payload)"
          />
          <MapsView v-else-if="activeTab === 'maps'" />
          <SettingsView v-else-if="activeTab === 'settings'" />
          <GuardView v-else-if="activeTab === 'guard'" />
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
