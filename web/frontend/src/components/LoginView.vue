<script setup lang="ts">
import { ref } from "vue";
import { Shield, Lock, User, Loader2, AlertCircle } from "lucide-vue-next";
import { useAppState } from "../composables/useAppState";
import { ApiError } from "../api";

const { login } = useAppState();
const username = ref("");
const password = ref("");
const busy = ref(false);
const errorMsg = ref("");

async function onSubmit() {
  if (!username.value.trim() || !password.value) {
    errorMsg.value = "请输入账号和密码";
    return;
  }
  busy.value = true;
  errorMsg.value = "";
  try {
    await login(username.value.trim(), password.value);
  } catch (e: any) {
    if (e instanceof ApiError && e.status === 429 && e.retryAfter) {
      errorMsg.value = `${e.message}（约 ${e.retryAfter} 秒后重试）`;
    } else {
      errorMsg.value = e?.message || "登录失败，请检查账号和密码";
    }
  } finally {
    busy.value = false;
  }
}
</script>

<template>
  <div class="min-h-screen flex items-center justify-center px-4 py-10 bg-[#0d0e10]">
    <div class="w-full max-w-md rounded border border-[#26282e] bg-[#141518] p-7">
      <div class="flex items-center gap-3 pb-5 mb-5 border-b border-[#24262c]">
        <div class="w-10 h-10 rounded border border-[#c8a55a]/40 bg-[#1a1813] flex items-center justify-center text-[#c8a55a]">
          <Shield class="w-5 h-5" />
        </div>
        <div>
          <h1 class="text-base font-semibold text-[#eceef2] tracking-wide">WARNO 战术控制台</h1>
          <p class="text-[11px] text-[#8e939e] tracking-wider uppercase font-mono">
            Direct SSE · Tactical Deck &amp; Room Operations
          </p>
        </div>
      </div>

      <form class="space-y-4" @submit.prevent="onSubmit">
        <div>
          <label class="block text-xs font-medium text-[#b5bac4] mb-1.5" for="login-user">管理账号</label>
          <div class="relative">
            <User class="w-4 h-4 text-[#5b606b] absolute left-3 top-1/2 -translate-y-1/2" />
            <input
              id="login-user"
              v-model="username"
              type="text"
              autocomplete="username"
              placeholder="输入账号（如 2779304136）"
              class="w-full rounded border border-[#2a2d35] bg-[#0f1013] pl-9 pr-3 py-2 text-sm text-[#eceef2] placeholder-[#5b606b] focus:border-[#c8a55a] focus:outline-none"
            />
          </div>
        </div>

        <div>
          <label class="block text-xs font-medium text-[#b5bac4] mb-1.5" for="login-pass">密码</label>
          <div class="relative">
            <Lock class="w-4 h-4 text-[#5b606b] absolute left-3 top-1/2 -translate-y-1/2" />
            <input
              id="login-pass"
              v-model="password"
              type="password"
              autocomplete="current-password"
              placeholder="输入密码"
              class="w-full rounded border border-[#2a2d35] bg-[#0f1013] pl-9 pr-3 py-2 text-sm text-[#eceef2] placeholder-[#5b606b] focus:border-[#c8a55a] focus:outline-none"
            />
          </div>
        </div>

        <div
          v-if="errorMsg"
          class="flex items-start gap-2 rounded border border-[#bf5049]/50 border-l-[3px] border-l-[#bf5049] bg-[#1c1314] px-3 py-2 text-xs text-[#f0b4b0]"
        >
          <AlertCircle class="w-4 h-4 text-[#bf5049] shrink-0 mt-0.5" />
          <span>{{ errorMsg }}</span>
        </div>

        <button
          type="submit"
          :disabled="busy"
          class="w-full flex items-center justify-center gap-2 rounded bg-[#c8a55a] hover:bg-[#d6b56c] disabled:opacity-50 px-4 py-2.5 text-sm font-semibold text-[#14110b] transition cursor-pointer"
        >
          <Loader2 v-if="busy" class="w-4 h-4 animate-spin" />
          <span>{{ busy ? "正在验证..." : "进入控制台" }}</span>
        </button>
      </form>

      <div class="mt-5 pt-4 border-t border-[#22242a] text-[11px] text-[#6d727d] flex items-center justify-between font-mono">
        <span>HTTPONLY SESSION</span>
        <span>RATE-LIMIT ACTIVE</span>
      </div>
    </div>
  </div>
</template>
