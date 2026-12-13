<script setup lang="ts">
import { computed, onMounted, ref, watch } from "vue";
import { CheckCircle2, Plus, Save, Search, ShieldCheck, Trash2 } from "lucide-vue-next";
import { api } from "../api";
import { useAppState } from "../composables/useAppState";
import type { GuardConfig, GuardUnit } from "../types";

const { currentRoom, can, toast, allUnits, ensureAllUnits } = useAppState();

const loading = ref(false);
const saving = ref(false);
const enabled = ref(false);
const banned = ref<GuardUnit[]>([]);
const unitSearch = ref("");
const lastRescan = ref<GuardConfig["rescan"] | null>(null);

const bannedIds = computed(() => new Set(banned.value.map((b) => b.id)));

const searchResults = computed(() => {
  const q = unitSearch.value.trim().toLowerCase();
  if (!q) return allUnits.value.slice(0, 40);
  return allUnits.value
    .filter((u) => u.name.toLowerCase().includes(q) || String(u.id).includes(q) || u.cat_label.includes(q))
    .slice(0, 60);
});

async function loadGuard() {
  const r = currentRoom.value;
  if (!r) return;
  loading.value = true;
  lastRescan.value = null;
  try {
    const res = await api.getGuard(r.container);
    enabled.value = Boolean(res.enabled);
    banned.value = Array.isArray(res.banned) ? [...res.banned] : [];
  } catch (e: any) {
    toast(e?.message || "读取卡组保安配置失败", "error");
  } finally {
    loading.value = false;
  }
}

function addBanned(id: number, name: string) {
  if (bannedIds.value.has(id)) return;
  banned.value = [...banned.value, { id, name }];
}

function removeBanned(id: number) {
  banned.value = banned.value.filter((b) => b.id !== id);
}

async function save() {
  const r = currentRoom.value;
  if (!r) return;
  saving.value = true;
  try {
    const res = await api.saveGuard(r.container, enabled.value, banned.value);
    enabled.value = Boolean(res.enabled);
    banned.value = res.banned || [];
    lastRescan.value = res.rescan || null;
    const pushedCount = res.rescan?.pushed?.length || 0;
    toast(
      enabled.value
        ? `保安配置已保存，已自动复扫并回推 ${pushedCount} 名玩家卡组`
        : "保安配置已保存（当前已关闭拦截）",
      "success"
    );
  } catch (e: any) {
    toast(e?.message || "保存卡组保安配置失败", "error");
  } finally {
    saving.value = false;
  }
}

watch(() => currentRoom.value?.container, () => loadGuard());

onMounted(async () => {
  try {
    await ensureAllUnits();
  } catch {
    // ignore
  }
  await loadGuard();
});
</script>

<template>
  <div v-if="currentRoom" class="grid grid-cols-1 lg:grid-cols-2 gap-6">
    <div class="rounded-xl border border-[var(--border)] bg-[var(--bg-surface)] [box-shadow:var(--shadow-card)] p-5 space-y-5">
      <div class="flex items-center justify-between gap-3 pb-4 border-b border-[var(--border)]">
        <div>
          <h2 class="text-sm font-semibold text-[var(--ink)] flex items-center gap-2">
            <ShieldCheck class="w-4 h-4 text-[var(--ok)]" />
            自动合规卡组保安（{{ currentRoom.container }}）
          </h2>
          <p class="text-xs text-[var(--ink-2)] mt-1">
            开启并保存后，将自动全房复扫在线玩家，剔除违禁单位并立刻回推合规卡组
          </p>
        </div>

        <button
          v-if="can('guard', currentRoom.container)"
          type="button"
          role="switch"
          :aria-checked="enabled"
          class="relative inline-flex h-6 w-11 shrink-0 cursor-pointer rounded-full border-2 border-transparent transition-colors"
          :class="enabled ? 'bg-[var(--ok)]' : 'bg-[var(--border-strong)]'"
          @click="enabled = !enabled"
        >
          <span
            class="pointer-events-none inline-block h-5 w-5 transform rounded-full bg-white shadow transition"
            :class="enabled ? 'translate-x-5' : 'translate-x-0'"
          />
        </button>
        <span
          v-else
          class="px-2.5 py-1 rounded-md text-xs font-medium"
          :class="enabled ? 'bg-[var(--ok-soft)] text-[var(--ok)]' : 'bg-[var(--bg-subtle)] text-[var(--ink-2)]'"
        >
          {{ enabled ? "已开启" : "已关闭" }}
        </span>
      </div>

      <div class="space-y-2.5">
        <div class="flex items-center justify-between text-xs">
          <span class="text-[var(--ink)] font-medium">当前禁用单位黑名单（{{ banned.length }} 项）</span>
          <span v-if="loading" class="text-[var(--ink-3)]">加载中...</span>
        </div>

        <div
          v-if="!banned.length"
          class="rounded-xl border border-dashed border-[var(--border)] p-8 text-center text-xs text-[var(--ink-3)]"
        >
          当前黑名单为空，从右侧单位库点击「+ 禁用」添加。
        </div>

        <div v-else class="flex flex-wrap gap-2 max-h-64 overflow-y-auto">
          <div
            v-for="b in banned"
            :key="b.id"
            class="inline-flex items-center gap-1.5 rounded-lg border border-[var(--pact-border)] bg-[var(--pact-soft)] px-2.5 py-1 text-xs text-[var(--pact)]"
          >
            <span class="font-medium">{{ b.name }}</span>
            <span class="font-mono text-[11px] opacity-75">#{{ b.id }}</span>
            <button
              v-if="can('guard', currentRoom.container)"
              type="button"
              class="hover:opacity-70 cursor-pointer ml-0.5"
              @click="removeBanned(b.id)"
            >
              <Trash2 class="w-3.5 h-3.5" />
            </button>
          </div>
        </div>
      </div>

      <button
        v-if="can('guard', currentRoom.container)"
        type="button"
        :disabled="saving"
        class="w-full inline-flex items-center justify-center gap-2 rounded-lg bg-[var(--cta-bg)] hover:bg-[var(--cta-hover)] disabled:opacity-50 px-4 py-2.5 text-xs font-semibold text-[var(--cta-fg)] cursor-pointer transition"
        @click="save"
      >
        <Save class="w-4 h-4" />
        {{ saving ? "正在保存并全房复扫..." : "保存规则并自动全房复扫推送" }}
      </button>

      <div
        v-if="lastRescan"
        class="rounded-xl border border-[var(--border)] bg-[var(--ok-soft)] p-3.5 text-xs space-y-1.5"
      >
        <div class="flex items-center gap-1.5 font-semibold text-[var(--ok)]">
          <CheckCircle2 class="w-4 h-4" />
          全房复扫完成：扫描 {{ lastRescan.scanned }} 人，回推 {{ lastRescan.pushed?.length || 0 }} 人，跳过 {{ lastRescan.skipped?.length || 0 }} 人
        </div>
        <div v-if="lastRescan.pushed?.length" class="text-[var(--ink)]">
          已回推：{{ lastRescan.pushed.map((x) => `${x.name}(剔除${x.removed ?? 0}张)`).join("、") }}
        </div>
        <div v-if="lastRescan.skipped?.length" class="text-[var(--ink-2)]">
          跳过：{{ lastRescan.skipped.map((x) => `${x.name}(${x.reason})`).join("、") }}
        </div>
      </div>
    </div>

    <div class="rounded-xl border border-[var(--border)] bg-[var(--bg-surface)] [box-shadow:var(--shadow-card)] p-5 space-y-4">
      <div class="flex items-center justify-between gap-3">
        <h3 class="text-sm font-semibold text-[var(--ink)]">添加违禁单位</h3>
        <div class="relative flex-1 max-w-xs">
          <Search class="w-3.5 h-3.5 text-[var(--ink-3)] absolute left-3 top-1/2 -translate-y-1/2" />
          <input
            v-model="unitSearch"
            type="text"
            placeholder="搜单位名 / 分类 / ID..."
            class="w-full rounded-lg border border-[var(--border)] bg-[var(--bg-surface)] pl-9 pr-3 py-1.5 text-xs text-[var(--ink)] placeholder-[var(--ink-3)] focus:border-[var(--border-strong)] focus:outline-none"
          />
        </div>
      </div>

      <div class="max-h-[460px] overflow-y-auto divide-y divide-[var(--border)] border border-[var(--border)] rounded-xl">
        <div
          v-for="u in searchResults"
          :key="u.id"
          class="px-4 py-2.5 flex items-center justify-between gap-3 hover:bg-[var(--bg-hover)] text-xs transition"
        >
          <div class="min-w-0">
            <div class="text-[var(--ink)] font-medium truncate">{{ u.name }}</div>
            <div class="text-[11px] text-[var(--ink-3)] font-mono mt-0.5">
              #{{ u.id }} · {{ u.cat_label || u.cat }} · {{ u.price ?? "-" }} pts
            </div>
          </div>
          <button
            v-if="can('guard', currentRoom.container)"
            type="button"
            :disabled="bannedIds.has(u.id)"
            class="inline-flex items-center gap-1 rounded-lg px-2.5 py-1 text-xs shrink-0 border transition"
            :class="
              bannedIds.has(u.id)
                ? 'bg-[var(--bg-subtle)] border-[var(--border)] text-[var(--ink-3)] cursor-not-allowed'
                : 'bg-[var(--pact-soft)] hover:bg-[var(--pact)] border-[var(--pact-border)] text-[var(--pact)] hover:text-white cursor-pointer'
            "
            @click="addBanned(u.id, u.name)"
          >
            <Plus class="w-3 h-3" />
            {{ bannedIds.has(u.id) ? "已禁用" : "禁用" }}
          </button>
        </div>
      </div>
    </div>
  </div>
</template>
