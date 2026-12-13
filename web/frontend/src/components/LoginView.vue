<script setup lang="ts">
import { ref } from "vue";
import { Shield, Loader2, AlertCircle, Moon, Sun } from "lucide-vue-next";
import { useAppState } from "../composables/useAppState";
import { ApiError } from "../api";

const { login, theme, toggleTheme } = useAppState();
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
  <div class="min-h-screen flex items-center justify-center px-4 py-12 bg-[var(--bg-canvas)] relative">
    <button
      type="button"
      class="fixed top-5 right-5 inline-flex items-center gap-1.5 rounded-lg border border-[var(--border)] bg-[var(--bg-surface)] hover:bg-[var(--bg-subtle)] px-3 py-1.5 text-xs text-[var(--ink-2)] cursor-pointer"
      @click="toggleTheme"
    >
      <Moon v-if="theme === 'light'" class="w-3.5 h-3.5" />
      <Sun v-else class="w-3.5 h-3.5" />
      <span>{{ theme === "light" ? "深色" : "浅色" }}</span>
    </button>

    <div class="w-full max-w-sm rounded-2xl border border-[var(--border)] bg-[var(--bg-surface)] p-8 shadow-[var(--shadow-card)]">
      <div class="flex items-center gap-3 mb-7">
        <div class="w-10 h-10 rounded-xl bg-[var(--cta-bg)] text-[var(--cta-fg)] flex items-center justify-center">
          <Shield class="w-5 h-5" />
        </div>
        <div>
          <h1 class="text-base font-semibold text-[var(--ink)]">WARNO 战术控制台</h1>
          <p class="text-xs text-[var(--ink-2)] mt-0.5">请使用管理员账号登录</p>
        </div>
      </div>

      <form class="space-y-4" @submit.prevent="onSubmit">
        <div>
          <label class="block text-xs font-medium text-[var(--ink-2)] mb-1.5" for="login-user">管理账号</label>
          <input
            id="login-user"
            v-model="username"
            type="text"
            autocomplete="username"
            placeholder="例如 2779304136"
            class="w-full rounded-lg border border-[var(--border-strong)] bg-[var(--bg-surface)] px-3.5 py-2.5 text-sm text-[var(--ink)] placeholder-[var(--ink-3)] focus:border-[var(--ink)] focus:outline-none"
          />
        </div>

        <div>
          <label class="block text-xs font-medium text-[var(--ink-2)] mb-1.5" for="login-pass">密码</label>
          <input
            id="login-pass"
            v-model="password"
            type="password"
            autocomplete="current-password"
            placeholder="输入密码"
            class="w-full rounded-lg border border-[var(--border-strong)] bg-[var(--bg-surface)] px-3.5 py-2.5 text-sm text-[var(--ink)] placeholder-[var(--ink-3)] focus:border-[var(--ink)] focus:outline-none"
          />
        </div>

        <div
          v-if="errorMsg"
          class="flex items-start gap-2 rounded-lg border border-[var(--pact-border)] bg-[var(--pact-soft)] px-3 py-2.5 text-xs text-[var(--pact)]"
        >
          <AlertCircle class="w-4 h-4 shrink-0 mt-0.5" />
          <span>{{ errorMsg }}</span>
        </div>

        <button
          type="submit"
          :disabled="busy"
          class="w-full flex items-center justify-center gap-2 rounded-lg bg-[var(--cta-bg)] hover:bg-[var(--cta-hover)] disabled:opacity-50 px-4 py-2.5 text-sm font-medium text-[var(--cta-fg)] transition cursor-pointer"
        >
          <Loader2 v-if="busy" class="w-4 h-4 animate-spin" />
          <span>{{ busy ? "正在验证..." : "登录" }}</span>
        </button>
      </form>
    </div>
  </div>
</template>
