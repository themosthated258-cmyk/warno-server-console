<script setup lang="ts">
import { onMounted, onUnmounted, ref } from "vue";
import { KeyRound, Loader2, ShieldCheck, X } from "lucide-vue-next";
import { api } from "../api";
import { useAppState } from "../composables/useAppState";

const props = defineProps<{
  open: boolean;
}>();

const emit = defineEmits<{
  (e: "close"): void;
}>();

const { user, toast, confirmDialog } = useAppState();

const oldPassword = ref("");
const newPassword = ref("");
const confirmPassword = ref("");
const errorMsg = ref("");
const busy = ref(false);

function resetForm() {
  oldPassword.value = "";
  newPassword.value = "";
  confirmPassword.value = "";
  errorMsg.value = "";
}

function handleClose() {
  if (busy.value) return;
  resetForm();
  emit("close");
}

async function submit() {
  errorMsg.value = "";
  if (!oldPassword.value) {
    errorMsg.value = "请输入当前密码";
    return;
  }
  if (newPassword.value.length < 6 || newPassword.value.length > 128) {
    errorMsg.value = "新密码长度需为 6 ~ 128 位";
    return;
  }
  if (newPassword.value === oldPassword.value) {
    errorMsg.value = "新密码不能与当前密码相同";
    return;
  }
  if (newPassword.value !== confirmPassword.value) {
    errorMsg.value = "两次输入的新密码不一致";
    return;
  }
  busy.value = true;
  try {
    const res = await api.changePassword(oldPassword.value, newPassword.value);
    const tip =
      res.revoked_other_sessions > 0
        ? `密码修改成功，已自动下线其他 ${res.revoked_other_sessions} 台设备`
        : "密码修改成功（当前设备保持登录）";
    toast(tip, "success");
    resetForm();
    emit("close");
  } catch (e: any) {
    errorMsg.value = e?.message || "修改密码失败";
  } finally {
    busy.value = false;
  }
}

function onKeydown(e: KeyboardEvent) {
  if (e.key === "Escape" && props.open && !confirmDialog.value) {
    e.preventDefault();
    e.stopImmediatePropagation();
    handleClose();
  }
}

onMounted(() => {
  document.addEventListener("keydown", onKeydown, true);
});

onUnmounted(() => {
  document.removeEventListener("keydown", onKeydown, true);
});
</script>

<template>
  <div
    v-if="open"
    class="modal-backdrop fixed inset-0 z-[60] bg-black/50 flex items-center justify-center p-4"
    role="dialog"
    aria-modal="true"
    aria-label="修改个人密码"
    @click.self="handleClose"
  >
    <div class="modal-panel surface-card w-full max-w-sm rounded-2xl p-6 space-y-4 shadow-2xl">
      <div class="flex items-center justify-between gap-2">
        <div class="flex items-center gap-2.5 min-w-0">
          <div class="w-8 h-8 rounded-xl bg-[var(--accent-soft)] text-[var(--accent-text)] flex items-center justify-center shrink-0">
            <KeyRound class="w-4 h-4" />
          </div>
          <div class="min-w-0">
            <h3 class="text-sm font-semibold text-[var(--ink)]">修改登录密码</h3>
            <p v-if="user" class="text-[11px] text-[var(--ink-3)] truncate">
              账号：{{ user.username }}
            </p>
          </div>
        </div>
        <button
          type="button"
          class="rounded-lg p-1 text-[var(--ink-3)] hover:text-[var(--ink)] hover:bg-[var(--bg-hover)] cursor-pointer"
          aria-label="关闭"
          @click="handleClose"
        >
          <X class="w-4 h-4" />
        </button>
      </div>

      <form class="space-y-3" @submit.prevent="submit">
        <div class="space-y-1">
          <label class="text-xs font-medium text-[var(--ink-2)]">当前密码</label>
          <input
            v-model="oldPassword"
            type="password"
            autocomplete="current-password"
            placeholder="输入当前使用的密码"
            class="surface-control w-full rounded-lg px-3 py-2 text-sm text-[var(--ink)] placeholder-[var(--ink-3)] focus:outline-none"
          />
        </div>

        <div class="space-y-1">
          <label class="text-xs font-medium text-[var(--ink-2)]">新密码（6 ~ 128 位）</label>
          <input
            v-model="newPassword"
            type="password"
            autocomplete="new-password"
            placeholder="建议字母 + 数字组合"
            class="surface-control w-full rounded-lg px-3 py-2 text-sm text-[var(--ink)] placeholder-[var(--ink-3)] focus:outline-none"
          />
        </div>

        <div class="space-y-1">
          <label class="text-xs font-medium text-[var(--ink-2)]">确认新密码</label>
          <input
            v-model="confirmPassword"
            type="password"
            autocomplete="new-password"
            placeholder="再次输入新密码"
            class="surface-control w-full rounded-lg px-3 py-2 text-sm text-[var(--ink)] placeholder-[var(--ink-3)] focus:outline-none"
          />
        </div>

        <div
          v-if="errorMsg"
          class="rounded-lg bg-[var(--pact-soft)] px-3 py-2 text-xs text-[var(--pact)]"
        >
          {{ errorMsg }}
        </div>

        <div class="rounded-lg bg-[var(--bg-subtle)] px-3 py-2 text-[11px] text-[var(--ink-2)] flex items-start gap-2">
          <ShieldCheck class="w-3.5 h-3.5 text-[var(--ok)] shrink-0 mt-0.5" />
          <span>修改成功后，本设备保持登录，其他设备上的会话会自动失效。</span>
        </div>

        <div class="flex items-center justify-end gap-2 pt-1">
          <button
            type="button"
            class="btn-tactile surface-control rounded-lg px-3.5 py-2 text-xs font-medium text-[var(--ink-2)] hover:text-[var(--ink)] cursor-pointer"
            @click="handleClose"
          >
            取消
          </button>
          <button
            type="submit"
            :disabled="busy"
            class="btn-tactile inline-flex items-center gap-1.5 rounded-lg bg-[var(--cta-bg)] hover:bg-[var(--cta-hover)] px-4 py-2 text-xs font-semibold text-[var(--cta-fg)] cursor-pointer disabled:opacity-60"
          >
            <Loader2 v-if="busy" class="w-3.5 h-3.5 animate-spin" />
            <span>{{ busy ? "保存中..." : "确认修改" }}</span>
          </button>
        </div>
      </form>
    </div>
  </div>
</template>
