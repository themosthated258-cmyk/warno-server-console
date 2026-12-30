<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from "vue";
import { Ban, Check, Copy, Globe, History, Lock, RefreshCw, Search, Unlock, Users, X } from "lucide-vue-next";
import { api } from "../api";
import SteamAvatar from "../components/SteamAvatar.vue";
import { useAppState } from "../composables/useAppState";
import { prefetchAvatars } from "../composables/useAvatars";
import type {
  DecodedDeck,
  PlayerArchiveItem,
  PlayerDeckHistoryItem,
  RegistryLookupResponse,
} from "../types";

const { divisions, isAdminPlus, toast } = useAppState();

const query = ref("");
const banOnly = ref(false);
const loading = ref(false);
const errorMsg = ref("");
const totalPlayers = ref(0);
const items = ref<PlayerArchiveItem[]>([]);
const copiedKey = ref("");
const nowSec = ref(Math.floor(Date.now() / 1000));
const expandedDecks = ref<Record<string, PlayerDeckHistoryItem[] | undefined>>({});
const loadingDecks = ref<Record<string, boolean>>({});
const decodedPreview = ref<Record<string, DecodedDeck | undefined>>({});
const decodingKey = ref("");

// 跨服公益社区速查（Cloudflare 免费库，仅 5 项公开字段，零 IP / 零卡组）
const registryQuery = ref("");
const registryLoading = ref(false);
const registryResult = ref<RegistryLookupResponse | null>(null);

async function runRegistryLookup(preset?: string) {
  const raw = (preset ?? registryQuery.value).trim();
  if (!raw) {
    toast("请输入 EugNet ID 或 17 位 Steam64", "error");
    return;
  }
  if (preset != null) registryQuery.value = raw;
  const isSteam = /^7656\d{13}$/.test(raw);
  const isEugnet = /^\d{1,20}$/.test(raw);
  if (!isSteam && !isEugnet) {
    toast("仅支持纯数字 EugNet ID 或 7656 开头的 17 位 Steam64", "error");
    return;
  }
  registryLoading.value = true;
  try {
    registryResult.value = await api.registryLookup(
      isSteam ? { steam64: raw } : { eugnet_id: raw }
    );
  } catch (e: any) {
    toast(e?.message || "跨服公益速查失败", "error");
  } finally {
    registryLoading.value = false;
  }
}

async function togglePlayerDecks(eid: string) {
  if (expandedDecks.value[eid] !== undefined) {
    const next = { ...expandedDecks.value };
    delete next[eid];
    expandedDecks.value = next;
    return;
  }
  loadingDecks.value = { ...loadingDecks.value, [eid]: true };
  try {
    const res = await api.statsPlayerDecks(eid, 20);
    expandedDecks.value = { ...expandedDecks.value, [eid]: res.items || [] };
  } catch (e: any) {
    toast(e?.message || "读取历史卡组失败", "error");
  } finally {
    loadingDecks.value = { ...loadingDecks.value, [eid]: false };
  }
}

async function previewHistoryDeck(code: string) {
  if (decodedPreview.value[code]) {
    const next = { ...decodedPreview.value };
    delete next[code];
    decodedPreview.value = next;
    return;
  }
  decodingKey.value = code;
  try {
    const dec = await api.decodeDeck(code, []);
    decodedPreview.value = { ...decodedPreview.value, [code]: dec };
  } catch (e: any) {
    toast(e?.message || "解析历史卡组失败", "error");
  } finally {
    if (decodingKey.value === code) decodingKey.value = "";
  }
}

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

    <!-- 跨服公益社区速查（多服交叉印证 EugNet ↔ Steam64，不含 IP 与卡组） -->
    <section class="surface-card card-pad mb-4 space-y-3">
      <div class="flex flex-wrap items-center justify-between gap-2">
        <div class="flex items-center gap-2">
          <Globe class="w-4 h-4 text-[var(--nato)] shrink-0" />
          <span class="text-sm font-semibold text-[var(--ink)]">跨服公益社区速查（EugNet ↔ Steam64 交叉印证）</span>
        </div>
        <span class="text-[11px] text-[var(--ink-3)]">仅汇总公开 ID/昵称/服主公开代号/活跃时间 · 零 IP · 零卡组</span>
      </div>
      <div class="flex flex-wrap items-center gap-2">
        <input
          v-model="registryQuery"
          type="text"
          placeholder="输入被封玩家的 EugNet ID 或 17 位 Steam64 对照跨服记录..."
          class="field-input flex-1 min-w-[240px] max-w-xl font-mono text-xs"
          @keyup.enter="runRegistryLookup()"
        />
        <button
          type="button"
          class="btn btn-primary"
          :disabled="registryLoading || !registryQuery.trim()"
          @click="runRegistryLookup()"
        >
          <Search class="w-3.5 h-3.5" />
          <span>{{ registryLoading ? "查询中..." : "跨服速查" }}</span>
        </button>
        <button
          v-if="registryResult"
          type="button"
          class="btn btn-subtle"
          @click="registryResult = null"
        >
          收起结果
        </button>
      </div>

      <div v-if="registryResult" class="rounded-xl bg-[var(--bg-subtle)] p-3 text-xs space-y-2.5">
        <div v-if="registryResult.disabled" class="text-[var(--ink-2)]">
          当前节点已在「系统管理 → 数据与程序更新」中关闭公益社区速查库同步，未发起任何外网请求。
        </div>
        <div v-else-if="registryResult.degraded" class="text-[var(--warn)]">
          {{ registryResult.error || "公益速查库暂不可达，已静默降级（不影响本机功能）。" }}
        </div>
        <div v-else-if="!registryResult.found" class="text-[var(--ink-2)]">
          社区公益库暂未收录该玩家在其他服务器的出现记录。
        </div>
        <template v-else>
          <div class="flex flex-wrap items-center gap-2">
            <span class="status-tag is-ok">共 {{ registryResult.server_count }} 个社区服印证</span>
            <span
              v-for="cand in registryResult.steam64_candidates"
              :key="cand.steam64"
              class="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-md bg-[var(--bg-surface)] border border-[var(--border)] font-mono"
            >
              <span>Steam64: {{ cand.steam64 }}</span>
              <span class="text-[10px] text-[var(--ok)]">({{ cand.servers_count }}服)</span>
              <button
                type="button"
                class="text-[10px] text-[var(--nato)] hover:underline cursor-pointer bg-transparent border-0 p-0"
                @click="copyValue(cand.steam64 || '', 'Steam64', `reg-${cand.steam64}`)"
              >
                复制
              </button>
            </span>
            <span
              v-for="cand in registryResult.eugnet_candidates"
              :key="cand.eugnet_id"
              class="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-md bg-[var(--bg-surface)] border border-[var(--border)] font-mono"
            >
              <span>EugNet: {{ cand.eugnet_id }}</span>
              <span class="text-[10px] text-[var(--ok)]">({{ cand.servers_count }}服)</span>
            </span>
          </div>
          <div v-if="registryResult.aliases.length" class="text-[var(--ink-2)]">
            曾用名：{{ registryResult.aliases.join(" / ") }}
          </div>
          <div class="grid grid-cols-1 md:grid-cols-2 gap-1.5 max-h-48 overflow-y-auto">
            <div
              v-for="(s, idx) in registryResult.sightings"
              :key="idx"
              class="rounded-lg bg-[var(--bg-surface)] px-2.5 py-1.5 border border-[var(--border)] flex items-center justify-between gap-2"
            >
              <div class="min-w-0 truncate">
                <strong class="text-[var(--ink)]">{{ s.site_alias }}</strong>
                <span class="text-[var(--ink-2)]"> · {{ s.name || "未知昵称" }}</span>
              </div>
              <span class="font-mono text-[10px] text-[var(--ink-3)] shrink-0">{{ formatTs(s.last_seen_at) }}</span>
            </div>
          </div>
        </template>
      </div>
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

        <div class="space-y-2">
          <div class="flex flex-wrap items-center gap-2">
            <button
              type="button"
              class="btn btn-subtle !py-1 !px-2.5 text-xs inline-flex items-center gap-1.5"
              :disabled="loadingDecks[p.eugnet_id]"
              @click="togglePlayerDecks(p.eugnet_id)"
            >
              <History class="w-3.5 h-3.5" />
              <span>
                {{
                  loadingDecks[p.eugnet_id]
                    ? "加载历史卡组..."
                    : expandedDecks[p.eugnet_id] !== undefined
                    ? "收起 90 天历史卡组"
                    : "查看 90 天历史卡组"
                }}
              </span>
            </button>
            <button
              type="button"
              class="btn btn-subtle !py-1 !px-2.5 text-xs inline-flex items-center gap-1.5"
              @click="runRegistryLookup(p.eugnet_id)"
            >
              <Globe class="w-3.5 h-3.5" />
              <span>跨服对照 Steam64</span>
            </button>
          </div>

          <div
            v-if="expandedDecks[p.eugnet_id] !== undefined"
            class="rounded-xl bg-[var(--bg-subtle)] p-2.5 space-y-2 max-h-60 overflow-y-auto"
          >
            <div v-if="!expandedDecks[p.eugnet_id]?.length" class="text-xs text-[var(--ink-3)]">
              暂无 90 天历史卡组记录
            </div>
            <div
              v-for="dk in expandedDecks[p.eugnet_id]"
              :key="dk.deck_code"
              class="rounded-lg bg-[var(--bg-surface)] p-2 space-y-1.5 text-xs border border-[var(--border)]"
            >
              <div class="flex flex-wrap items-center justify-between gap-1.5">
                <div class="min-w-0 flex items-center gap-1.5 flex-wrap">
                  <span class="font-semibold text-[var(--ink)]">
                    {{ dk.division_id ? divLabel(dk.division_id, dk.division_name) : (dk.division_name || "未知师") }}
                  </span>
                  <span class="mono text-[11px] text-[var(--ink-3)]">×{{ dk.seen_count }} · {{ formatTs(dk.last_seen_at) }}</span>
                </div>
                <div class="flex items-center gap-1 shrink-0">
                  <button
                    type="button"
                    class="surface-control rounded px-2 py-0.5 text-[11px] text-[var(--ink)] cursor-pointer"
                    @click="copyValue(dk.deck_code, '卡组代码', `dk-${dk.deck_code.slice(0, 12)}`)"
                  >
                    复制码
                  </button>
                  <button
                    type="button"
                    class="surface-control rounded px-2 py-0.5 text-[11px] text-[var(--ink)] cursor-pointer"
                    :disabled="decodingKey === dk.deck_code"
                    @click="previewHistoryDeck(dk.deck_code)"
                  >
                    {{ decodingKey === dk.deck_code ? "解析中..." : decodedPreview[dk.deck_code] ? "收起明细" : "解析查看" }}
                  </button>
                </div>
              </div>
              <div
                v-if="decodedPreview[dk.deck_code]"
                class="pt-1 border-t border-[var(--border)] text-[11px] text-[var(--ink-2)] space-y-1"
              >
                <div v-if="!decodedPreview[dk.deck_code]?.ok" class="text-[var(--pact)]">
                  {{ decodedPreview[dk.deck_code]?.error || "解析失败" }}
                </div>
                <template v-else>
                  <div class="mono text-[var(--ink)]">
                    AP {{ decodedPreview[dk.deck_code]?.ap_used }}/{{ decodedPreview[dk.deck_code]?.ap_max }} · 共 {{ decodedPreview[dk.deck_code]?.cards?.length || 0 }} 张卡
                  </div>
                  <div class="flex flex-wrap gap-1">
                    <span
                      v-for="c in decodedPreview[dk.deck_code]?.cards || []"
                      :key="`${c.index}-${c.uid}`"
                      class="px-1.5 py-0.5 rounded bg-[var(--bg-subtle)] text-[10px]"
                    >
                      {{ c.name }}<template v-if="c.tid && c.tname">+{{ c.tname }}</template>
                    </span>
                  </div>
                </template>
              </div>
            </div>
          </div>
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
