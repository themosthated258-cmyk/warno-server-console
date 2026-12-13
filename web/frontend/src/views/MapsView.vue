<script setup lang="ts">
import { computed, ref } from "vue";
import { Map as MapIcon, Plus, Save, Search, Trash2, Zap } from "lucide-vue-next";
import { api } from "../api";
import { useAppState } from "../composables/useAppState";

const { rooms, currentRoom, selectRoom, mapsList, maps, can, toast } = useAppState();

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

    <div v-if="currentRoom" class="grid grid-cols-1 lg:grid-cols-3 gap-4">
      <div class="lg:col-span-2 rounded border border-[#26282e] bg-[#141518] p-4 space-y-3">
        <div class="flex flex-wrap items-center justify-between gap-2">
          <div>
            <h2 class="text-sm font-semibold text-[#eceef2] flex items-center gap-2">
              <MapIcon class="w-4 h-4 text-[#c8a55a]" />
              官方地图库（{{ filteredMaps.length }} 张）
            </h2>
            <p class="text-xs text-[#8e939e] mt-0.5">
              当前地图：<span class="text-[#c8a55a]">{{ maps[currentRoom.map] || currentRoom.map }}</span>
            </p>
          </div>
          <div class="flex items-center gap-2 flex-wrap">
            <div class="inline-flex rounded border border-[#26282e] bg-[#0f1013] p-0.5 text-xs">
              <button
                v-for="m in (['ALL', 'CONQ', 'DEST'] as const)"
                :key="m"
                type="button"
                class="px-2.5 py-1 rounded-sm cursor-pointer"
                :class="modeFilter === m ? 'bg-[#c8a55a] text-[#14110b] font-semibold' : 'text-[#8e939e] hover:text-[#eceef2]'"
                @click="modeFilter = m"
              >
                {{ m === "ALL" ? "全部" : m === "CONQ" ? "征服 CONQ" : "摧毁 DEST" }}
              </button>
            </div>
            <div class="relative">
              <Search class="w-3.5 h-3.5 text-[#5b606b] absolute left-2.5 top-1/2 -translate-y-1/2" />
              <input
                v-model="search"
                type="text"
                placeholder="搜中文 / 英文 / 代码..."
                class="rounded border border-[#2a2d35] bg-[#0f1013] pl-8 pr-3 py-1.5 text-xs text-[#eceef2] placeholder-[#5b606b] focus:border-[#c8a55a] focus:outline-none w-52"
              />
            </div>
          </div>
        </div>

        <div class="max-h-[520px] overflow-y-auto divide-y divide-[#22242a] border border-[#26282e] rounded-sm">
          <div
            v-for="m in filteredMaps"
            :key="m.code"
            class="px-3 py-2.5 flex items-center justify-between gap-2 hover:bg-[#191b20]"
          >
            <div class="min-w-0">
              <div class="flex items-center gap-2">
                <span class="text-xs font-medium text-[#eceef2]">{{ m.zh }}</span>
                <span class="text-[11px] text-[#8e939e]">{{ m.name }}</span>
                <span
                  v-if="m.mode"
                  class="px-1.5 py-0.2 rounded-sm text-[10px] font-mono border"
                  :class="
                    m.mode === 'CONQ'
                      ? 'bg-[#121a24] border-[#4a80b5]/40 text-[#7da9d4]'
                      : 'bg-[#211c12] border-[#c8a55a]/40 text-[#e4c47a]'
                  "
                >
                  {{ m.mode }}
                </span>
              </div>
              <div class="text-[11px] font-mono text-[#5b606b] truncate">{{ m.code }}</div>
            </div>
            <div v-if="can('room_ops', currentRoom.container)" class="flex items-center gap-1.5 shrink-0">
              <button
                type="button"
                class="inline-flex items-center gap-1 rounded-sm border border-[#2a2d35] bg-[#181a1f] hover:border-[#424652] px-2 py-1 text-xs text-[#cfd3dc] cursor-pointer"
                @click="addToRotation(m.code)"
              >
                <Plus class="w-3.5 h-3.5" />轮换
              </button>
              <button
                type="button"
                :disabled="busy === m.code"
                class="inline-flex items-center gap-1 rounded-sm border border-[#c8a55a]/45 bg-[#1e1a12] hover:bg-[#c8a55a] hover:text-[#14110b] px-2.5 py-1 text-xs text-[#e4c47a] cursor-pointer transition"
                @click="switchNow(m.code)"
              >
                <Zap class="w-3.5 h-3.5" />立即切图
              </button>
            </div>
          </div>
          <div v-if="!filteredMaps.length" class="p-8 text-center text-xs text-[#6d727d]">没有匹配的地图</div>
        </div>
      </div>

      <div class="rounded border border-[#26282e] bg-[#141518] p-4 flex flex-col justify-between gap-3">
        <div class="space-y-3">
          <div>
            <h3 class="text-sm font-semibold text-[#eceef2]">地图轮换池（maps.ini）</h3>
            <p class="text-xs text-[#8e939e] mt-0.5">从左侧加入轮换列表，保存后重启房间生效。</p>
          </div>
          <div class="space-y-1.5 max-h-[420px] overflow-y-auto">
            <div
              v-for="(code, idx) in rotationPool"
              :key="code"
              class="flex items-center justify-between gap-2 rounded-sm border border-[#26282e] bg-[#0f1013] px-2.5 py-2 text-xs"
            >
              <div class="min-w-0">
                <span class="font-mono text-[#6d727d] mr-1.5">{{ idx + 1 }}.</span>
                <span class="text-[#eceef2]">{{ maps[code] || code }}</span>
              </div>
              <button
                type="button"
                class="text-[#6d727d] hover:text-[#bf5049] cursor-pointer"
                @click="removeFromRotation(code)"
              >
                <Trash2 class="w-3.5 h-3.5" />
              </button>
            </div>
            <div
              v-if="!rotationPool.length"
              class="rounded-sm border border-dashed border-[#26282e] p-6 text-center text-xs text-[#5b606b]"
            >
              点击左侧地图行的「+轮换」按钮添加
            </div>
          </div>
        </div>

        <button
          v-if="can('room_ops', currentRoom.container)"
          type="button"
          :disabled="!rotationPool.length || busy === 'save-rot'"
          class="w-full inline-flex items-center justify-center gap-1.5 rounded bg-[#c8a55a] hover:bg-[#d6b56c] disabled:opacity-40 px-4 py-2 text-xs font-semibold text-[#14110b] cursor-pointer"
          @click="saveRotation"
        >
          <Save class="w-3.5 h-3.5" />
          写入 {{ currentRoom.container }} 轮换池（{{ rotationPool.length }} 张）
        </button>
      </div>
    </div>
  </div>
</template>
