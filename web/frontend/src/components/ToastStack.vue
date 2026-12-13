<script setup lang="ts">
import { useAppState } from "../composables/useAppState";
import { CheckCircle2, AlertTriangle, Info, X } from "lucide-vue-next";

const { toasts, dismissToast } = useAppState();
</script>

<template>
  <div class="fixed bottom-4 right-4 z-50 flex flex-col gap-2 max-w-sm w-[calc(100vw-2rem)] pointer-events-none">
    <div
      v-for="t in toasts"
      :key="t.id"
      class="pointer-events-auto flex items-start gap-2.5 rounded border border-[#2c2f37] border-l-[3px] bg-[#16181d] px-3.5 py-2.5 text-xs shadow-2xl"
      :class="
        t.type === 'success'
          ? 'border-l-[#63a375] text-[#e1efe5]'
          : t.type === 'error'
          ? 'border-l-[#bf5049] text-[#f5d0ce]'
          : 'border-l-[#c8a55a] text-[#eceef2]'
      "
    >
      <CheckCircle2 v-if="t.type === 'success'" class="w-4 h-4 mt-0.5 text-[#63a375] shrink-0" />
      <AlertTriangle v-else-if="t.type === 'error'" class="w-4 h-4 mt-0.5 text-[#bf5049] shrink-0" />
      <Info v-else class="w-4 h-4 mt-0.5 text-[#c8a55a] shrink-0" />
      <span class="flex-1 leading-snug break-words">{{ t.text }}</span>
      <button
        type="button"
        class="text-[#6d727d] hover:text-[#eceef2] p-0.5 cursor-pointer"
        @click="dismissToast(t.id)"
        aria-label="关闭提示"
      >
        <X class="w-3.5 h-3.5" />
      </button>
    </div>
  </div>
</template>
