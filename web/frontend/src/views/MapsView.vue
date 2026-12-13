<script setup lang="ts">
import { computed, ref } from "vue";
import { Map as MapIcon, Plus, Save, Search, Trash2, Zap } from "lucide-vue-next";
import { api } from "../api";
import { useAppState } from "../composables/useAppState";

const { currentRoom, mapsList, maps, can, toast } = useAppState();

const search = ref("");
const modeFilter = ref<"ALL" | "CONQ" | "DEST">("ALL");
const rotationPool = ref<string[]>([]);
const busy = ref("");

const filteredMaps = computed(() => {
  const q = search.value.trim().toLowerCase();
  return mapsList.value.filter((m) => {
    if (modeFilter.value !== "ALL" && m.mode !== modeFilter.value) return false;
    if (!q) return true;
    return (
      m.zh.toLowerCase().includes(q) ||
      m.name.toLowerCase().includes(q) ||
      m.code.toLowerCase().includes(q)
    );
  });
});

async function switchNow(code: string) {
  const r = currentRoom.value;
  if (!r) return;
  busy.value = code;
  try {
    await api.changeMap(r.container, code);
    toast(`已向 ${r.container} 下发换图指令：${maps.value[code] || code}`, "success");
  } catch (e: any) {
    toast(e?.message || "换图失败", "error");
  } finally {
    busy.value = "";
  }
}

function addToRotation(code: string) {
  if (!rotationPool.value.includes(code)) {
    rotationPool.value = [...rotationPool.value, code];
  }
}

function removeFromRotation(code: string) {
  rotationPool.value = rotationPool.value.filter((x) => x !== code);
}

async function saveRotation() {
  const r = currentRoom.value;
  if (!r || !rotationPool.value.length) return;
  busy.value = "save-rot";
  try {
    const res = await api.setRotation(r.container, rotationPool.value);
    toast(`已保存 ${res.count} 张轮换地图（${res.note || "重启房间后生效"}）`, "success");
  } catch (e: any) {
    toast(e?.message || "保存轮换池失败", "error");
  } finally {
    busy.value = "";
  }
}
</script>

<template>
  <div v-if="currentRoom" class="grid grid-cols-1 lg:grid-cols-3 gap-6">
    <div class="lg:col-span-2 rounded-xl border border-[var(--border)] bg-[var(--bg-surface)] [box-shadow:var(--shadow-card)] p-5 space-y-4">
      <div class="flex flex-wrap items-center justify-between gap-3">
        <div>
          <h2 class="text-sm font-semibold text-[var(--ink)] flex items-center gap-2">
            <MapIcon class="w-4 h-4 text-[var(--ink-2)]" />
            官方地图库（{{ filteredMaps.length }} 张）
          </h2>
          <p class="text-xs text-[var(--ink-2)] mt-0.5">
            当前地图：<span class="font-medium text-[var(--ink)]">{{ maps[currentRoom.map] || currentRoom.map }}</span>
          </p>
        </div>

        <div class="flex items-center gap-2 flex-wrap">
          <div class="inline-flex rounded-lg border border-[var(--border)] bg-[var(--bg-subtle)] p-1 text-xs">
            <button
              v-for="m in (['ALL', 'CONQ', 'DEST'] as const)"
              :key="m"
              type="button"
              class="px-2.5 py-1 rounded-md cursor-pointer transition"
              :class="
                modeFilter === m
                  ? 'bg-[var(--bg-surface)] text-[var(--ink)] font-semibold shadow-xs'
                  : 'text-[var(--ink-2)] hover:text-[var(--ink)]'
              "
              @click="modeFilter = m"
            >
              {{ m === "ALL" ? "全部" : m === "CONQ" ? "征服 CONQ" : "摧毁 DEST" }}
            </button>
          </div>
          <div class="relative">
            <Search class="w-3.5 h-3.5 text-[var(--ink-3)] absolute left-3 top-1/2 -translate-y-1/2" />
            <input
              v-model="search"
              type="text"
              placeholder="搜中文 / 英文 / 代码..."
              class="rounded-lg border border-[var(--border)] bg-[var(--bg-surface)] pl-9 pr-3 py-1.5 text-xs text-[var(--ink)] placeholder-[var(--ink-3)] focus:border-[var(--border-strong)] focus:outline-none w-52"
            />
          </div>
        </div>
      </div>

      <div class="max-h-[560px] overflow-y-auto divide-y divide-[var(--border)] border border-[var(--border)] rounded-xl">
        <div
          v-for="m in filteredMaps"
          :key="m.code"
          class="px-4 py-3 flex items-center justify-between gap-3 hover:bg-[var(--bg-hover)] transition"
        >
          <div class="min-w-0">
            <div class="flex items-center gap-2">
              <span class="text-xs font-semibold text-[var(--ink)]">{{ m.zh }}</span>
              <span class="text-xs text-[var(--ink-2)]">{{ m.name }}</span>
              <span
                v-if="m.mode"
                class="px-1.5 py-0.5 rounded text-[10px] font-mono border"
                :class="
                  m.mode === 'CONQ'
                    ? 'bg-[var(--nato-soft)] border-[var(--nato-border)] text-[var(--nato)]'
                    : 'bg-[var(--warn-soft)] border-[var(--border)] text-[var(--warn)]'
                "
              >
                {{ m.mode }}
              </span>
            </div>
            <div class="text-[11px] font-mono text-[var(--ink-3)] truncate mt-0.5">{{ m.code }}</div>
          </div>
          <div v-if="can('room_ops', currentRoom.container)" class="flex items-center gap-2 shrink-0">
            <button
              type="button"
              class="inline-flex items-center gap-1 rounded-lg border border-[var(--border)] bg-[var(--bg-surface)] hover:bg-[var(--bg-subtle)] px-2.5 py-1.5 text-xs text-[var(--ink-2)] hover:text-[var(--ink)] cursor-pointer transition"
              @click="addToRotation(m.code)"
            >
              <Plus class="w-3.5 h-3.5" />轮换
            </button>
            <button
              type="button"
              :disabled="busy === m.code"
              class="inline-flex items-center gap-1 rounded-lg bg-[var(--cta-bg)] hover:bg-[var(--cta-hover)] px-3 py-1.5 text-xs font-medium text-[var(--cta-fg)] cursor-pointer transition"
              @click="switchNow(m.code)"
            >
              <Zap class="w-3.5 h-3.5" />立即切图
            </button>
          </div>
        </div>
        <div v-if="!filteredMaps.length" class="p-10 text-center text-xs text-[var(--ink-3)]">没有匹配的地图</div>
      </div>
    </div>

    <div class="rounded-xl border border-[var(--border)] bg-[var(--bg-surface)] [box-shadow:var(--shadow-card)] p-5 flex flex-col justify-between gap-4">
      <div class="space-y-3">
        <div>
          <h3 class="text-sm font-semibold text-[var(--ink)]">地图轮换池（maps.ini）</h3>
          <p class="text-xs text-[var(--ink-2)] mt-0.5">从左侧加入轮换列表，保存后重启房间生效。</p>
        </div>
        <div class="space-y-2 max-h-[450px] overflow-y-auto">
          <div
            v-for="(code, idx) in rotationPool"
            :key="code"
            class="flex items-center justify-between gap-2 rounded-lg border border-[var(--border)] bg-[var(--bg-subtle)] px-3 py-2 text-xs"
          >
            <div class="min-w-0">
              <span class="font-mono text-[var(--ink-3)] mr-1.5">{{ idx + 1 }}.</span>
              <span class="text-[var(--ink)] font-medium">{{ maps[code] || code }}</span>
            </div>
            <button
              type="button"
              class="text-[var(--ink-3)] hover:text-[var(--pact)] cursor-pointer"
              @click="removeFromRotation(code)"
            >
              <Trash2 class="w-3.5 h-3.5" />
            </button>
          </div>
          <div
            v-if="!rotationPool.length"
            class="rounded-xl border border-dashed border-[var(--border)] p-8 text-center text-xs text-[var(--ink-3)]"
          >
            点击左侧地图行的「+ 轮换」按钮添加
          </div>
        </div>
      </div>

      <button
        v-if="can('room_ops', currentRoom.container)"
        type="button"
        :disabled="!rotationPool.length || busy === 'save-rot'"
        class="w-full inline-flex items-center justify-center gap-1.5 rounded-lg bg-[var(--cta-bg)] hover:bg-[var(--cta-hover)] disabled:opacity-40 px-4 py-2.5 text-xs font-semibold text-[var(--cta-fg)] cursor-pointer transition"
        @click="saveRotation"
      >
        <Save class="w-3.5 h-3.5" />
        写入 {{ currentRoom.container }} 轮换池（{{ rotationPool.length }} 张）
      </button>
    </div>
  </div>
</template>
