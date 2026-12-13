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

const { rooms, currentRoom, selectRoom, can, toast } = useAppState();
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

    <div v-if="currentRoom" class="rounded border border-[#26282e] bg-[#141518] p-4 space-y-3">
      <div>
        <h2 class="text-sm font-semibold text-[#eceef2] flex items-center gap-2">
          <Terminal class="w-4 h-4 text-[#c8a55a]" />
          RCON 实时控制台（{{ currentRoom.container }}）
        </h2>
        <p class="text-xs text-[#8e939e] mt-0.5">
          仅允许安全白名单指令；每条指令均绑定当前账号写入 RCON 审计专表（密码自动脱敏）
        </p>
      </div>

      <div class="flex flex-wrap gap-1.5">
        <button
          v-for="tpl in TEMPLATES"
          :key="tpl"
          type="button"
          class="rounded-sm bg-[#0f1013] hover:bg-[#1b1d22] border border-[#2a2d35] px-2.5 py-1 text-[11px] font-mono text-[#cfd3dc] cursor-pointer"
          @click="command = tpl"
        >
          {{ tpl }}
        </button>
      </div>

      <div class="flex gap-2">
        <input
          v-model="command"
          type="text"
          :disabled="!can('rcon', currentRoom.container)"
          placeholder="输入白名单 RCON 指令（如 display_all_clients）..."
          class="flex-1 rounded-sm border border-[#2a2d35] bg-[#0a0b0d] px-3 py-2 text-xs font-mono text-[#c8a55a] placeholder-[#5b606b] focus:border-[#c8a55a] focus:outline-none"
          @keyup.enter="sendCmd"
        />
        <button
          type="button"
          :disabled="busy || !command.trim() || !can('rcon', currentRoom.container)"
          class="inline-flex items-center gap-1.5 rounded-sm bg-[#c8a55a] hover:bg-[#d6b56c] disabled:opacity-40 px-4 py-2 text-xs font-semibold text-[#14110b] cursor-pointer"
          @click="sendCmd"
        >
          <Send class="w-3.5 h-3.5" />
          {{ busy ? "发送中..." : "执行" }}
        </button>
      </div>

      <div class="rounded-sm border border-[#26282e] bg-[#0a0b0d] p-3 font-mono text-xs min-h-[260px] max-h-[420px] overflow-y-auto space-y-2.5">
        <div v-for="item in history" :key="item.id" class="border-b border-[#1d1f25] pb-2 last:border-0">
          <div class="flex items-center gap-2 text-[11px] text-[#6d727d]">
            <span>{{ item.at }}</span>
            <span class="text-[#c8a55a]">[{{ item.room }}]</span>
            <span class="text-[#eceef2]">$ {{ item.cmd }}</span>
          </div>
          <pre
            class="mt-1 whitespace-pre-wrap break-words text-[11px]"
            :class="item.ok ? 'text-[#7cc28f]' : 'text-[#e08984]'"
          >{{ item.reply }}</pre>
        </div>
        <div v-if="!history.length" class="py-12 text-center text-[#5b606b]">
          等待输入 RCON 指令...
        </div>
      </div>
    </div>
  </div>
</template>
