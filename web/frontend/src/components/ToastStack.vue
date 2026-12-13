<script setup lang="ts">
import { useAppState } from "../composables/useAppState";
import { CheckCircle2, AlertTriangle, Info, X } from "lucide-vue-next";

const { toasts, dismissToast } = useAppState();
</script>

<template>
  <div class="fixed bottom-5 right-5 z-50 flex flex-col gap-2 max-w-sm w-[calc(100vw-2.5rem)] pointer-events-none">
    <div
      v-for="t in toasts"
      :key="t.id"
      class="pointer-events-auto flex items-start gap-2.5 rounded-xl border border-[var(--border)] bg-[var(--bg-surface)] px-4 py-3 text-xs text-[var(--ink)] shadow-lg"
    >
      <CheckCircle2 v-if="t.type === 'success'" class="w-4 h-4 mt-0.5 text-[var(--ok)] shrink-0" />
      <AlertTriangle v-else-if="t.type === 'error'" class="w-4 h-4 mt-0.5 text-[var(--pact)] shrink-0" />
      <Info v-else class="w-4 h-4 mt-0.5 text-[var(--ink-2)] shrink-0" />
      <span class="flex-1 leading-relaxed break-words">{{ t.text }}</span>
      <button
        type="button"
        class="text-[var(--ink-3)] hover:text-[var(--ink)] p-0.5 cursor-pointer"
        @click="dismissToast(t.id)"
        aria-label="关闭提示"
      >
        <X class="w-3.5 h-3.5" />
      </button>
    </div>
  </div>
</template>
