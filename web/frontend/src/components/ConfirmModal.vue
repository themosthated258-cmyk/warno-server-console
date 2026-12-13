<script setup lang="ts">
import { onMounted, onUnmounted } from "vue";
import { AlertTriangle } from "lucide-vue-next";
import { useAppState } from "../composables/useAppState";

const { confirmDialog, resolveConfirm } = useAppState();

function onKeydown(e: KeyboardEvent) {
  if (!confirmDialog.value) return;
  if (e.key === "Escape") {
    e.preventDefault();
    e.stopImmediatePropagation();
    resolveConfirm(false);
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
    v-if="confirmDialog"
    class="modal-backdrop fixed inset-0 z-[70] bg-black/50 flex items-center justify-center p-4"
    role="alertdialog"
    aria-modal="true"
    :aria-label="confirmDialog.title || '请确认操作'"
    @click.self="resolveConfirm(false)"
  >
    <div class="modal-panel surface-card w-full max-w-sm rounded-2xl p-6 space-y-4 shadow-2xl">
      <div class="flex items-start gap-3">
        <div
          class="w-9 h-9 rounded-xl flex items-center justify-center shrink-0"
          :class="
            confirmDialog.danger
              ? 'bg-[var(--pact-soft)] text-[var(--pact)]'
              : 'bg-[var(--warn-soft)] text-[var(--warn)]'
          "
        >
          <AlertTriangle class="w-4.5 h-4.5" />
        </div>
        <div class="min-w-0 space-y-1.5">
          <h3 class="text-sm font-semibold text-[var(--ink)]">
            {{ confirmDialog.title || "请确认操作" }}
          </h3>
          <p class="text-xs leading-relaxed text-[var(--ink-2)] whitespace-pre-line">
            {{ confirmDialog.message }}
          </p>
        </div>
      </div>

      <div class="flex items-center justify-end gap-2 pt-1">
        <button
          type="button"
          class="btn-tactile surface-control rounded-lg px-3.5 py-2 text-xs font-medium text-[var(--ink-2)] hover:text-[var(--ink)] hover:bg-[var(--bg-hover)] cursor-pointer"
          @click="resolveConfirm(false)"
        >
          {{ confirmDialog.cancelText || "取消" }}
        </button>
        <button
          type="button"
          class="btn-tactile rounded-lg px-4 py-2 text-xs font-semibold cursor-pointer"
          :class="
            confirmDialog.danger
              ? 'bg-[var(--pact)] hover:opacity-90 text-white'
              : 'bg-[var(--cta-bg)] hover:bg-[var(--cta-hover)] text-[var(--cta-fg)]'
          "
          @click="resolveConfirm(true)"
        >
          {{ confirmDialog.confirmText || "确认" }}
        </button>
      </div>
    </div>
  </div>
</template>
