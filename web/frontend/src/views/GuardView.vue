<script setup lang="ts">
import { computed, onMounted, ref, watch } from "vue";
import { CheckCircle2, Plus, Save, Search, ShieldCheck, Trash2 } from "lucide-vue-next";
import { api } from "../api";
import { useAppState } from "../composables/useAppState";
import type { GuardConfig, GuardUnit } from "../types";

const { rooms, currentRoom, selectRoom, can, toast, allUnits, ensureAllUnits } = useAppState();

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
  <div class="space-y-4">
    <div class="flex flex-wrap items-center gap-1.5">
      <button
        v-for="r in rooms"
        :key="r.container"
        type="button"
        class="px-3 py-1.5 rounded text-xs font-medium border transition cursor-pointer"
        :class="
          currentRoom?.container === r.container
            ? 'bg-[#1b1d22] border-[#c8a55a]/70 text-[#eceef2]'
            : 'bg-[#141518] border-[#26282e] text-[#8e939e] hover:border-[#3a3d46]'
        "
        @click="selectRoom(r.container)"
      >
        {{ r.name || r.container }}
      </button>
    </div>

    <div v-if="currentRoom" class="grid grid-cols-1 lg:grid-cols-2 gap-4">
      <div class="rounded border border-[#26282e] bg-[#141518] p-4 space-y-4">
        <div class="flex items-center justify-between gap-3 pb-3 border-b border-[#24262c]">
          <div>
            <h2 class="text-sm font-semibold text-[#eceef2] flex items-center gap-2">
              <ShieldCheck class="w-4 h-4 text-[#63a375]" />
              自动合规卡组保安（{{ currentRoom.container }}）
            </h2>
            <p class="text-xs text-[#8e939e] mt-0.5">
              开启并保存后，将自动全房复扫在线玩家，剔除违禁单位并立刻回推合规卡组
            </p>
          </div>

          <button
            v-if="can('guard', currentRoom.container)"
            type="button"
            role="switch"
            :aria-checked="enabled"
            class="relative inline-flex h-6 w-11 shrink-0 cursor-pointer rounded-full border-2 border-transparent transition-colors"
            :class="enabled ? 'bg-[#63a375]' : 'bg-[#2c2f37]'"
            @click="enabled = !enabled"
          >
            <span
              class="pointer-events-none inline-block h-5 w-5 transform rounded-full bg-white shadow transition"
              :class="enabled ? 'translate-x-5' : 'translate-x-0'"
            />
          </button>
          <span
            v-else
            class="px-2.5 py-1 rounded-sm text-xs font-medium"
            :class="enabled ? 'bg-[#121b15] text-[#7cc28f]' : 'bg-[#181a1f] text-[#8e939e]'"
          >
            {{ enabled ? "已开启" : "已关闭" }}
          </span>
        </div>

        <div class="space-y-2">
          <div class="flex items-center justify-between text-xs">
            <span class="text-[#cfd3dc] font-medium">当前禁用单位黑名单（{{ banned.length }} 项）</span>
            <span v-if="loading" class="text-[#6d727d]">加载中...</span>
          </div>

          <div v-if="!banned.length" class="rounded-sm border border-dashed border-[#26282e] p-6 text-center text-xs text-[#5b606b]">
            当前黑名单为空，从右侧单位库点击「+ 禁用」添加。
          </div>

          <div v-else class="flex flex-wrap gap-1.5 max-h-64 overflow-y-auto">
            <div
              v-for="b in banned"
              :key="b.id"
              class="inline-flex items-center gap-1.5 rounded-sm border border-[#4f2624] bg-[#211314] px-2.5 py-1 text-xs text-[#f0b4b0]"
            >
              <span>{{ b.name }}</span>
              <span class="font-mono text-[10px] text-[#bf5049]">#{{ b.id }}</span>
              <button
                v-if="can('guard', currentRoom.container)"
                type="button"
                class="text-[#d67a74] hover:text-white cursor-pointer"
                @click="removeBanned(b.id)"
              >
                <Trash2 class="w-3 h-3" />
              </button>
            </div>
          </div>
        </div>

        <button
          v-if="can('guard', currentRoom.container)"
          type="button"
          :disabled="saving"
          class="w-full inline-flex items-center justify-center gap-2 rounded bg-[#c8a55a] hover:bg-[#d6b56c] disabled:opacity-50 px-4 py-2 text-xs font-semibold text-[#14110b] cursor-pointer"
          @click="save"
        >
          <Save class="w-4 h-4" />
          {{ saving ? "正在保存并全房复扫..." : "保存规则并自动全房复扫推送" }}
        </button>

        <div
          v-if="lastRescan"
          class="rounded-sm border border-[#2e4c36] bg-[#121b15] p-3 text-xs space-y-1.5"
        >
          <div class="flex items-center gap-1.5 font-semibold text-[#7cc28f]">
            <CheckCircle2 class="w-4 h-4" />
            全房复扫完成：扫描 {{ lastRescan.scanned }} 人，回推 {{ lastRescan.pushed?.length || 0 }} 人，跳过 {{ lastRescan.skipped?.length || 0 }} 人
          </div>
          <div v-if="lastRescan.pushed?.length" class="text-[#b8dcc2]">
            已回推：{{ lastRescan.pushed.map((x) => `${x.name}(剔除${x.removed ?? 0}张)`).join("、") }}
          </div>
          <div v-if="lastRescan.skipped?.length" class="text-[#8e939e]">
            跳过：{{ lastRescan.skipped.map((x) => `${x.name}(${x.reason})`).join("、") }}
          </div>
        </div>
      </div>

      <div class="rounded border border-[#26282e] bg-[#141518] p-4 space-y-3">
        <div class="flex items-center justify-between gap-2">
          <h3 class="text-sm font-semibold text-[#eceef2]">添加违禁单位</h3>
          <div class="relative flex-1 max-w-xs">
            <Search class="w-3.5 h-3.5 text-[#5b606b] absolute left-2.5 top-1/2 -translate-y-1/2" />
            <input
              v-model="unitSearch"
              type="text"
              placeholder="搜单位名 / 分类 / ID..."
              class="w-full rounded border border-[#2a2d35] bg-[#0f1013] pl-8 pr-3 py-1.5 text-xs text-[#eceef2] placeholder-[#5b606b] focus:border-[#c8a55a] focus:outline-none"
            />
          </div>
        </div>

        <div class="max-h-[430px] overflow-y-auto divide-y divide-[#22242a] border border-[#26282e] rounded-sm">
          <div
            v-for="u in searchResults"
            :key="u.id"
            class="px-3 py-2 flex items-center justify-between gap-2 hover:bg-[#191b20] text-xs"
          >
            <div class="min-w-0">
              <div class="text-[#eceef2] font-medium truncate">{{ u.name }}</div>
              <div class="text-[11px] text-[#6d727d] font-mono">
                #{{ u.id }} · {{ u.cat_label || u.cat }} · {{ u.price ?? "-" }} pts
              </div>
            </div>
            <button
              v-if="can('guard', currentRoom.container)"
              type="button"
              :disabled="bannedIds.has(u.id)"
              class="inline-flex items-center gap-1 rounded-sm px-2.5 py-1 text-xs shrink-0 cursor-pointer border"
              :class="
                bannedIds.has(u.id)
                  ? 'bg-[#181a1f] border-[#26282e] text-[#5b606b] cursor-not-allowed'
                  : 'bg-[#211314] hover:bg-[#bf5049] border-[#4f2624] text-[#e08984] hover:text-white'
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
  </div>
</template>
