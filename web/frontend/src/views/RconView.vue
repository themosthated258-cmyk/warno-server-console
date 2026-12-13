<script setup lang="ts">
import { ref } from "vue";
import { Send, Terminal } from "lucide-vue-next";
import { api } from "../api";
import { useAppState } from "../composables/useAppState";

interface RconLine {
  id: number;
  at: string;
  room: string;
  cmd: string;
  reply: string;
  ok: boolean;
}

const { currentRoom, can, toast } = useAppState();
const command = ref("");
const busy = ref(false);
const history = ref<RconLine[]>([]);
let lineId = 1;

const TEMPLATES = [
  "display_all_clients",
  "launch_game",
  "cancel_launch",
  "chat 欢迎来到本服务器，请遵守规则",
  "setsvar WarmupCountdown 15",
];

async function sendCmd() {
  const r = currentRoom.value;
  const cmd = command.value.trim();
  if (!r || !cmd) return;
  busy.value = true;
  try {
    const res = await api.rcon(r.container, cmd);
    history.value.unshift({
      id: lineId++,
      at: new Date().toLocaleTimeString("zh-CN"),
      room: r.container,
      cmd: res.command || cmd,
      reply: res.reply || "Ok.",
      ok: res.ok,
    });
    command.value = "";
  } catch (e: any) {
    history.value.unshift({
      id: lineId++,
      at: new Date().toLocaleTimeString("zh-CN"),
      room: r.container,
      cmd,
      reply: e?.message || "执行失败",
      ok: false,
    });
    toast(e?.message || "RCON 执行失败", "error");
  } finally {
    busy.value = false;
  }
}
</script>

<template>
  <div v-if="currentRoom" class="rounded-xl border border-[var(--border)] bg-[var(--bg-surface)] [box-shadow:var(--shadow-card)] p-5 space-y-4">
    <div>
      <h2 class="text-sm font-semibold text-[var(--ink)] flex items-center gap-2">
        <Terminal class="w-4 h-4 text-[var(--ink-2)]" />
        RCON 实时控制台（{{ currentRoom.container }}）
      </h2>
      <p class="text-xs text-[var(--ink-2)] mt-0.5">
        仅允许安全白名单指令；每条指令均绑定当前账号写入 RCON 审计专表（密码自动脱敏）
      </p>
    </div>

    <div class="flex flex-wrap gap-2">
      <button
        v-for="tpl in TEMPLATES"
        :key="tpl"
        type="button"
        class="rounded-lg bg-[var(--bg-subtle)] hover:bg-[var(--bg-hover)] border border-[var(--border)] px-3 py-1.5 text-xs font-mono text-[var(--ink)] cursor-pointer transition"
        @click="command = tpl"
      >
        {{ tpl }}
      </button>
    </div>

    <div class="flex gap-2.5">
      <input
        v-model="command"
        type="text"
        :disabled="!can('rcon', currentRoom.container)"
        placeholder="输入白名单 RCON 指令（如 display_all_clients）..."
        class="flex-1 rounded-lg border border-[var(--border)] bg-[var(--bg-subtle)] px-3.5 py-2 text-xs font-mono text-[var(--ink)] placeholder-[var(--ink-3)] focus:border-[var(--border-strong)] focus:outline-none"
        @keyup.enter="sendCmd"
      />
      <button
        type="button"
        :disabled="busy || !command.trim() || !can('rcon', currentRoom.container)"
        class="inline-flex items-center gap-1.5 rounded-lg bg-[var(--cta-bg)] hover:bg-[var(--cta-hover)] disabled:opacity-40 px-4 py-2 text-xs font-semibold text-[var(--cta-fg)] cursor-pointer transition"
        @click="sendCmd"
      >
        <Send class="w-3.5 h-3.5" />
        {{ busy ? "发送中..." : "执行" }}
      </button>
    </div>

    <div class="rounded-xl border border-[var(--border)] bg-[var(--bg-subtle)] p-4 font-mono text-xs min-h-[280px] max-h-[440px] overflow-y-auto space-y-3">
      <div v-for="item in history" :key="item.id" class="border-b border-[var(--border)] pb-2.5 last:border-0">
        <div class="flex items-center gap-2 text-[11px] text-[var(--ink-3)]">
          <span>{{ item.at }}</span>
          <span class="text-[var(--ink-2)] font-semibold">[{{ item.room }}]</span>
          <span class="text-[var(--ink)]">$ {{ item.cmd }}</span>
        </div>
        <pre
          class="mt-1.5 whitespace-pre-wrap break-words text-xs"
          :class="item.ok ? 'text-[var(--ok)]' : 'text-[var(--pact)]'"
        >{{ item.reply }}</pre>
      </div>
      <div v-if="!history.length" class="py-16 text-center text-[var(--ink-3)]">
        等待输入 RCON 指令...
      </div>
    </div>
  </div>
</template>
