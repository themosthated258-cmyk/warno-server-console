<script setup lang="ts">
import { reactive, ref } from "vue";
import { AlertTriangle, RotateCcw, Send, Sliders } from "lucide-vue-next";
import { api } from "../api";
import { GAME_FIELDS, type GameFieldSpec } from "../gamefields";
import { useAppState } from "../composables/useAppState";

const { rooms, currentRoom, selectRoom, can, toast } = useAppState();

const values = reactive<Record<string, string | number>>(
  Object.fromEntries(GAME_FIELDS.map((f) => [f.var, f.defaultVal]))
);
const busyVar = ref("");
const restarting = ref(false);

async function applyField(f: GameFieldSpec) {
  const r = currentRoom.value;
  if (!r) return;
  const val = values[f.var];
  if (f.kind === "int") {
    const n = Number(val);
    if (!Number.isInteger(n) || (f.lo != null && n < f.lo) || (f.hi != null && n > f.hi)) {
      toast(`${f.label} 必须是 ${f.lo} ~ ${f.hi} 之间的整数`, "error");
      return;
    }
  }
  if (f.risky && !confirm(`「${f.label}」属于实测高风险设置，改错可能导致房间中断，确定继续吗？`)) {
    return;
  }
  busyVar.value = f.var;
  try {
    await api.applySetting(r.container, f.var, val);
    toast(`已下发 setsvar ${f.var}（立即生效，重启恢复默认）`, "success");
  } catch (e: any) {
    toast(e?.message || `设置 ${f.label} 失败`, "error");
  } finally {
    busyVar.value = "";
  }
}

async function doRestart() {
  const r = currentRoom.value;
  if (!r) return;
  if (!confirm(`确定要重启房间 ${r.container} 吗？当前房内玩家会断开连接。`)) return;
  restarting.value = true;
  try {
    await api.restartRoom(r.container);
    toast(`已向 ${r.container} 发送重启指令`, "success");
  } catch (e: any) {
    toast(e?.message || "重启房间失败", "error");
  } finally {
    restarting.value = false;
  }
}
</script>

<template>
  <div class="space-y-4">
    <div class="flex flex-wrap items-center justify-between gap-2">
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
      <button
        v-if="currentRoom && can('room_ops', currentRoom.container)"
        type="button"
        :disabled="restarting"
        class="inline-flex items-center gap-1.5 rounded border border-[#4f2624] bg-[#211314] hover:bg-[#bf5049] hover:text-white px-3 py-1.5 text-xs font-medium text-[#e08984] cursor-pointer transition"
        @click="doRestart"
      >
        <RotateCcw class="w-3.5 h-3.5" :class="restarting ? 'animate-spin' : ''" />
        重启当前房间
      </button>
    </div>

    <div class="rounded border border-[#4a3a1e] border-l-[3px] border-l-[#c8a55a] bg-[#1a1711] px-4 py-3 flex items-start gap-2.5 text-xs text-[#e7d19d]">
      <AlertTriangle class="w-4 h-4 text-[#c8a55a] shrink-0 mt-0.5" />
      <div>
        <span class="font-semibold">安全铁律（BUG-022 防护）：</span>
        本页全部 21 项设置严格通过 RCON <code class="px-1 rounded bg-black/40">setsvar</code> 实时下发，<strong>绝不修改服务器 variables.ini 文件</strong>。改动立即生效，重启房间后自动恢复安全默认配置。
      </div>
    </div>

    <div v-if="currentRoom" class="grid grid-cols-1 md:grid-cols-2 xl:grid-cols-3 gap-3">
      <div
        v-for="f in GAME_FIELDS"
        :key="f.var"
        class="rounded border p-3.5 flex flex-col justify-between gap-2.5"
        :class="f.risky ? 'border-[#4f2624] bg-[#181314]' : 'border-[#26282e] bg-[#141518]'"
      >
        <div class="space-y-1">
          <div class="flex items-center justify-between gap-2">
            <label class="text-xs font-semibold text-[#eceef2] flex items-center gap-1.5">
              <Sliders class="w-3.5 h-3.5 text-[#c8a55a]" />
              {{ f.label }}
            </label>
            <span class="font-mono text-[10px] text-[#6d727d]">{{ f.var }}</span>
          </div>
          <p v-if="f.hint" class="text-[11px]" :class="f.risky ? 'text-[#d67a74]' : 'text-[#8e939e]'">
            {{ f.hint }}
          </p>
        </div>

        <div class="flex items-center gap-2">
          <select
            v-if="f.kind === 'enum'"
            v-model.number="values[f.var]"
            class="flex-1 rounded-sm border border-[#2a2d35] bg-[#0f1013] px-2.5 py-1.5 text-xs text-[#eceef2] focus:border-[#c8a55a] focus:outline-none"
          >
            <option v-for="[optVal, optLabel] in f.options" :key="optVal" :value="optVal">
              {{ optLabel }}
            </option>
          </select>
          <input
            v-else-if="f.kind === 'int'"
            v-model.number="values[f.var]"
            type="number"
            :min="f.lo"
            :max="f.hi"
            class="flex-1 rounded-sm border border-[#2a2d35] bg-[#0f1013] px-2.5 py-1.5 text-xs text-[#eceef2] font-mono tabular-nums focus:border-[#c8a55a] focus:outline-none"
          />
          <input
            v-else
            v-model="values[f.var]"
            :type="f.secret ? 'password' : 'text'"
            :placeholder="f.secret ? '留空取消密码' : '输入文本'"
            class="flex-1 rounded-sm border border-[#2a2d35] bg-[#0f1013] px-2.5 py-1.5 text-xs text-[#eceef2] focus:border-[#c8a55a] focus:outline-none"
          />
          <button
            v-if="can('room_ops', currentRoom.container)"
            type="button"
            :disabled="busyVar === f.var"
            class="inline-flex items-center gap-1 rounded-sm border border-[#c8a55a]/45 bg-[#1e1a12] hover:bg-[#c8a55a] hover:text-[#14110b] px-2.5 py-1.5 text-xs text-[#e4c47a] shrink-0 cursor-pointer transition"
            @click="applyField(f)"
          >
            <Send class="w-3 h-3" />应用
          </button>
        </div>
      </div>
    </div>
  </div>
</template>
