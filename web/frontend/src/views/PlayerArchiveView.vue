<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from "vue";
import { Ban, Check, Copy, Lock, RefreshCw, Search, Unlock, Users, X } from "lucide-vue-next";
import { api } from "../api";
import SteamAvatar from "../components/SteamAvatar.vue";
import { useAppState } from "../composables/useAppState";
import { prefetchAvatars } from "../composables/useAvatars";
import type { PlayerArchiveItem } from "../types";

const { divisions, isAdminPlus, toast } = useAppState();

const query = ref("");
const banOnly = ref(false);
const loading = ref(false);
const errorMsg = ref("");
const totalPlayers = ref(0);
const items = ref<PlayerArchiveItem[]>([]);
const copiedKey = ref("");
const nowSec = ref(Math.floor(Date.now() / 1000));

let debounceTimer: ReturnType<typeof setTimeout> | null = null;
let tickTimer: ReturnType<typeof setInterval> | null = null;

const divZhMap = computed(() => {
  const m: Record<number, { name: string; zh: string; coal: number | null }> = {};
  for (const d of divisions.value) {
    m[d.id] = { name: d.name, zh: d.zh, coal: d.coal };
  }
  return m;
});

async function loadPlayers() {
  loading.value = true;
  errorMsg.value = "";
  try {
    const res = await api.statsPlayers({
      q: query.value.trim() || undefined,
      ban_only: banOnly.value,
      limit: 100,
      offset: 0,
    });
    totalPlayers.value = res.total_players || 0;
    items.value = res.items || [];
    prefetchAvatars(items.value.map((p) => p.steam64));
  } catch (e: any) {
    errorMsg.value = e?.message || "加载玩家档案失败";
  } finally {
    loading.value = false;
  }
}

watch(query, () => {
  if (debounceTimer) clearTimeout(debounceTimer);
  debounceTimer = setTimeout(() => {
    loadPlayers();
  }, 240);
});

watch(banOnly, () => {
  loadPlayers();
});

const visibleItems = computed(() => {
  if (!banOnly.value) return items.value;
  return items.value.filter((p) => p.ban && p.ban.active);
});

function formatTs(ts: number | null | undefined): string {
  if (!ts) return "—";
  const d = new Date(ts * 1000);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

function formatRemaining(until: number | null | undefined): string {
  if (until == null) return "永久封禁";
  const rem = Math.max(0, Math.floor(until - nowSec.value));
  if (rem <= 0) return "已到期";
  const d = Math.floor(rem / 86400);
  const h = Math.floor((rem % 86400) / 3600);
  const m = Math.floor((rem % 3600) / 60);
  const s = rem % 60;
  const pad = (n: number) => String(n).padStart(2, "0");
  if (d > 0) return `剩余 ${d}天 ${pad(h)}:${pad(m)}:${pad(s)}`;
  if (h > 0) return `剩余 ${pad(h)}:${pad(m)}:${pad(s)}`;
  return `剩余 ${pad(m)}:${pad(s)}`;
}

function historyAliases(p: PlayerArchiveItem): string[] {
  const cur = (p.current_name || "").trim();
  return (p.aliases || [])
    .map((a) => a.name)
    .filter((n) => n && n !== cur);
}

function divLabel(id: number, fallback: string): string {
  const meta = divZhMap.value[id];
  if (meta?.zh) return `${meta.zh} (${meta.name})`;
  return meta?.name || fallback || `Division #${id}`;
}

async function copyValue(val: string, label: string, key: string) {
  if (!val) return;
  try {
    await navigator.clipboard.writeText(val);
    copiedKey.value = key;
    toast(`已复制 ${label}`, "success");
    setTimeout(() => {
      if (copiedKey.value === key) copiedKey.value = "";
    }, 1500);
  } catch {
    toast("复制失败，请手动选中复制", "error");
  }
}

onMounted(() => {
  loadPlayers();
  tickTimer = setInterval(() => {
    nowSec.value = Math.floor(Date.now() / 1000);
  }, 1000);
});

onUnmounted(() => {
  if (debounceTimer) clearTimeout(debounceTimer);
  if (tickTimer) clearInterval(tickTimer);
});
</script>

<template>
  <div>
    <!-- 顶部标题与检索条（1:1 样稿 .page-header） -->
    <div class="page-header">
      <div>
        <h1 class="page-title">玩家档案</h1>
        <p class="page-subtitle">
          以 EugNet ID 与 Steam64 双主键追踪历史曾用名、玩过的师团、出现时间及当前有效封禁。
        </p>
      </div>
      <div class="flex items-center gap-2 flex-wrap">
        <span class="status-tag" :class="isAdminPlus ? 'is-ok' : 'is-neutral'">
          <Unlock v-if="isAdminPlus" class="w-3.5 h-3.5" />
          <Lock v-else class="w-3.5 h-3.5" />
          <span>{{ isAdminPlus ? "管理员视角 · 含最近 IP" : "普通视角 · 已脱敏" }}</span>
        </span>
        <button
          type="button"
          class="btn btn-subtle"
          :disabled="loading"
          @click="loadPlayers"
        >
          <RefreshCw class="w-3.5 h-3.5" :class="loading ? 'animate-spin' : ''" />
          <span>刷新</span>
        </button>
      </div>
    </div>

    <!-- 极简搜索栏（无“全部师团”下拉框） -->
    <section class="surface-card card-pad mb-4 flex flex-wrap items-center justify-between gap-3">
      <div class="flex flex-wrap items-center gap-3 flex-1 min-w-[260px]">
        <div class="relative flex-1 min-w-[240px] max-w-xl">
          <Search class="w-4 h-4 text-[var(--ink-3)] absolute left-3 top-1/2 -translate-y-1/2" />
          <input
            v-model="query"
            type="search"
            placeholder="搜当前名 / 曾用名 / EugNet ID / Steam64…"
            class="field-input pl-9 pr-8"
          />
          <button
            v-if="query"
            type="button"
            aria-label="清空搜索"
            class="absolute right-2.5 top-1/2 -translate-y-1/2 text-[var(--ink-3)] hover:text-[var(--ink)] cursor-pointer"
            @click="query = ''"
          >
            <X class="w-3.5 h-3.5" />
          </button>
        </div>

        <div class="segmented-track">
          <button
            type="button"
            class="segmented-item"
            :class="!banOnly ? 'segmented-item-active' : ''"
            @click="banOnly = false"
          >
            全部玩家
          </button>
          <button
            type="button"
            class="segmented-item"
            :class="banOnly ? 'segmented-item-active' : ''"
            @click="banOnly = true"
          >
            仅封禁中
          </button>
        </div>
      </div>

      <span class="mono text-xs text-[var(--ink-2)]">
        显示 {{ visibleItems.length }} / 库内共 {{ totalPlayers }} 人
      </span>
    </section>

    <div v-if="errorMsg" class="alert-banner is-danger mb-4">
      {{ errorMsg }}
    </div>

    <div v-else-if="!loading && !visibleItems.length" class="surface-card card-pad-lg text-center space-y-2">
      <Users class="w-7 h-7 mx-auto text-[var(--ink-3)]" />
      <div class="section-heading">暂无匹配的玩家档案</div>
      <div class="section-sub">玩家进入服务器后会自动沉淀双 ID、曾用名与常用师团。</div>
    </div>

    <!-- 1:1 样稿 .archive-grid / .archive-card / .id-grid / .id-box -->
    <div v-else class="archive-grid">
      <article
        v-for="p in visibleItems"
        :key="p.eugnet_id"
        class="surface-card archive-card"
      >
        <div class="flex items-start justify-between gap-3">
          <div class="flex items-center gap-3 min-w-0">
            <SteamAvatar
              :steam-id="p.steam64"
              :avatar-url="p.avatar_url"
              :name="p.current_name || p.eugnet_id"
              size="lg"
            />
            <div class="min-w-0">
              <h2 class="section-heading truncate" :title="p.current_name">
                {{ p.current_name || `玩家 #${p.eugnet_id}` }}
              </h2>
              <div class="mt-1 flex flex-wrap items-center gap-1.5">
                <template v-if="historyAliases(p).length">
                  <span class="text-xs text-[var(--ink-3)]">曾用名:</span>
                  <span
                    v-for="al in historyAliases(p).slice(0, 4)"
                    :key="al"
                    class="status-tag is-neutral max-w-[160px] truncate"
                  >
                    {{ al }}
                  </span>
                  <span v-if="historyAliases(p).length > 4" class="text-xs text-[var(--ink-3)]">
                    +{{ historyAliases(p).length - 4 }}
                  </span>
                </template>
                <span v-else class="text-xs text-[var(--ink-3)]">暂无曾用名变化</span>
              </div>
            </div>
          </div>

          <span v-if="p.ban && p.ban.active" class="status-tag is-danger shrink-0">
            <Ban class="w-3.5 h-3.5" />已封禁
          </span>
        </div>

        <div class="id-grid">
          <div class="id-box">
            <div class="id-box-text">
              <div class="id-box-label">EugNet ID</div>
              <div class="id-box-val">{{ p.eugnet_id }}</div>
            </div>
            <button
              type="button"
              class="btn btn-ghost btn-icon !w-7 !min-w-[28px] !min-h-[28px]"
              title="复制 EugNet ID"
              @click="copyValue(p.eugnet_id, 'EugNet ID', `e-${p.eugnet_id}`)"
            >
              <Check v-if="copiedKey === `e-${p.eugnet_id}`" class="w-3.5 h-3.5 text-[var(--ok)]" />
              <Copy v-else class="w-3.5 h-3.5" />
            </button>
          </div>

          <div class="id-box">
            <div class="id-box-text">
              <div class="id-box-label">Steam64</div>
              <div class="id-box-val">{{ p.steam64 || "—" }}</div>
            </div>
            <button
              v-if="p.steam64"
              type="button"
              class="btn btn-ghost btn-icon !w-7 !min-w-[28px] !min-h-[28px]"
              title="复制 Steam64"
              @click="copyValue(p.steam64, 'Steam64', `s-${p.eugnet_id}`)"
            >
              <Check v-if="copiedKey === `s-${p.eugnet_id}`" class="w-3.5 h-3.5 text-[var(--ok)]" />
              <Copy v-else class="w-3.5 h-3.5" />
            </button>
          </div>

          <div v-if="p.last_ip !== undefined" class="id-box sm:col-span-2">
            <div class="id-box-text">
              <div class="id-box-label">最近 IP（仅管理员可见）</div>
              <div class="id-box-val">{{ p.last_ip || "—" }}</div>
            </div>
            <button
              v-if="p.last_ip"
              type="button"
              class="btn btn-ghost btn-icon !w-7 !min-w-[28px] !min-h-[28px]"
              title="复制 IP"
              @click="copyValue(p.last_ip, 'IP', `ip-${p.eugnet_id}`)"
            >
              <Check v-if="copiedKey === `ip-${p.eugnet_id}`" class="w-3.5 h-3.5 text-[var(--ok)]" />
              <Copy v-else class="w-3.5 h-3.5" />
            </button>
          </div>
        </div>

        <div>
          <div class="text-xs font-semibold text-[var(--ink-2)] mb-1.5">
            玩过的师团（{{ p.divisions?.length || 0 }}）
          </div>
          <div v-if="p.divisions?.length" class="flex flex-wrap gap-1.5">
            <span
              v-for="d in p.divisions.slice(0, 6)"
              :key="d.id"
              class="status-tag is-neutral"
              :title="divLabel(d.id, d.name)"
            >
              <span class="truncate max-w-[180px]">{{ divLabel(d.id, d.name) }}</span>
              <span class="mono text-[var(--ink-3)]">×{{ d.count }}</span>
            </span>
          </div>
          <div v-else class="section-sub text-xs">暂无师团记录</div>
        </div>

        <div class="pt-3 border-t border-[var(--border)] space-y-2.5 mt-auto">
          <div class="flex flex-wrap items-center justify-between gap-2 text-xs text-[var(--ink-2)] tabular-nums">
            <span>首次出现：{{ formatTs(p.first_seen_at) }}</span>
            <span>最近出现：{{ formatTs(p.last_seen_at) }}</span>
          </div>

          <div v-if="p.ban && p.ban.active" class="alert-banner is-danger flex-col !items-stretch gap-1">
            <div class="flex items-center justify-between gap-2">
              <strong>当前封禁生效中</strong>
              <span class="mono font-semibold">{{ formatRemaining(p.ban.until) }}</span>
            </div>
            <div class="text-[var(--ink)] break-words">原因：{{ p.ban.reason || "未填原因" }}</div>
            <div class="text-xs text-[var(--ink-2)] tabular-nums">
              封禁时间：{{ formatTs(p.ban.at) }}
              <template v-if="p.ban.until"> · 截止：{{ formatTs(p.ban.until) }}</template>
            </div>
          </div>
        </div>
      </article>
    </div>
  </div>
</template>
