<script setup lang="ts">
import { reactive, ref } from "vue";
import { AlertTriangle, RotateCcw, Send, Sliders } from "lucide-vue-next";
import { api } from "../api";
import { GAME_FIELDS, type GameFieldSpec } from "../gamefields";
import { useAppState } from "../composables/useAppState";

const { currentRoom, roomDisplayName, can, toast, askConfirm } = useAppState();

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
  if (
    f.risky &&
    !(await askConfirm({
      title: "高风险房间参数",
      message: `「${f.label}」属于实测高风险设置，改错可能导致房间中断，确定继续下发吗？`,
      confirmText: "继续下发",
      danger: true,
    }))
  ) {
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
  if (
    !(await askConfirm({
      title: "重启房间",
      message: `确定要重启房间「${roomDisplayName(r.container)}」吗？当前房内玩家会断开连接。`,
      confirmText: "确认重启",
      danger: true,
    }))
  ) {
    return;
  }
  restarting.value = true;
  try {
    await api.restartRoom(r.container);
    toast(`已向 ${roomDisplayName(r.container)} 发送重启指令`, "success");
  } catch (e: any) {
    toast(e?.message || "重启房间失败", "error");
  } finally {
    restarting.value = false;
  }
}
</script>

<template>
  <div v-if="currentRoom" class="space-y-5">
    <div class="rounded-xl border border-[var(--border)] border-l-[3px] border-l-[var(--warn)] bg-[var(--warn-soft)] px-5 py-3.5 flex flex-wrap items-center justify-between gap-3 text-xs">
      <div class="flex items-start gap-2.5 text-[var(--ink)] flex-1 min-w-[260px]">
        <AlertTriangle class="w-4 h-4 text-[var(--warn)] shrink-0 mt-0.5" />
        <div>
          <span class="font-semibold">安全铁律（BUG-022 防护）：</span>
          本页全部 21 项设置严格通过 RCON <code class="px-1.5 py-0.5 rounded bg-[var(--bg-surface)] border border-[var(--border)]">setsvar</code> 实时下发，<strong>绝不修改服务器 variables.ini 文件</strong>。改动立即生效，重启房间后恢复安全默认。
        </div>
      </div>

      <button
        v-if="can('room_ops', currentRoom.container)"
        type="button"
        :disabled="restarting"
        class="inline-flex items-center gap-1.5 rounded-lg border border-[var(--pact-border)] bg-[var(--pact-soft)] hover:bg-[var(--pact)] hover:text-white px-3.5 py-2 text-xs font-semibold text-[var(--pact)] cursor-pointer transition shrink-0"
        @click="doRestart"
      >
        <RotateCcw class="w-3.5 h-3.5" :class="restarting ? 'animate-spin' : ''" />
        重启当前房间
      </button>
    </div>

    <div class="grid grid-cols-1 md:grid-cols-2 xl:grid-cols-3 gap-4">
      <div
        v-for="f in GAME_FIELDS"
        :key="f.var"
        class="rounded-xl border p-4 flex flex-col justify-between gap-3 [box-shadow:var(--shadow-card)]"
        :class="
          f.risky
            ? 'border-[var(--pact-border)] bg-[var(--pact-soft)]'
            : 'border-[var(--border)] bg-[var(--bg-surface)]'
        "
      >
        <div class="space-y-1">
          <div class="flex items-center justify-between gap-2">
            <label class="text-xs font-semibold text-[var(--ink)] flex items-center gap-1.5">
              <Sliders class="w-3.5 h-3.5 text-[var(--ink-2)]" />
              {{ f.label }}
            </label>
            <span class="font-mono text-[11px] text-[var(--ink-3)]">{{ f.var }}</span>
          </div>
          <p v-if="f.hint" class="text-xs" :class="f.risky ? 'text-[var(--pact)]' : 'text-[var(--ink-2)]'">
            {{ f.hint }}
          </p>
        </div>

        <div class="flex items-center gap-2">
          <select
            v-if="f.kind === 'enum'"
            v-model.number="values[f.var]"
            class="flex-1 rounded-lg border border-[var(--border)] bg-[var(--bg-subtle)] px-3 py-1.5 text-xs text-[var(--ink)] focus:border-[var(--border-strong)] focus:outline-none"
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
            class="flex-1 rounded-lg border border-[var(--border)] bg-[var(--bg-subtle)] px-3 py-1.5 text-xs text-[var(--ink)] font-mono tabular-nums focus:border-[var(--border-strong)] focus:outline-none"
          />
          <input
            v-else
            v-model="values[f.var]"
            :type="f.secret ? 'password' : 'text'"
            :placeholder="f.secret ? '留空取消密码' : '输入文本'"
            class="flex-1 rounded-lg border border-[var(--border)] bg-[var(--bg-subtle)] px-3 py-1.5 text-xs text-[var(--ink)] focus:border-[var(--border-strong)] focus:outline-none"
          />
          <button
            v-if="can('room_ops', currentRoom.container)"
            type="button"
            :disabled="busyVar === f.var"
            class="inline-flex items-center gap-1 rounded-lg bg-[var(--cta-bg)] hover:bg-[var(--cta-hover)] px-3 py-1.5 text-xs font-medium text-[var(--cta-fg)] shrink-0 cursor-pointer transition"
            @click="applyField(f)"
          >
            <Send class="w-3 h-3" />应用
          </button>
        </div>
      </div>
    </div>
  </div>
</template>
