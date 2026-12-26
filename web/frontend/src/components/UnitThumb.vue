<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { effectiveImageBaseUrl, handleImageError } from "../composables/useAppState";

const props = withDefaults(
  defineProps<{
    uid: number;
    cat?: string;
    name?: string;
    dataVersion?: string;
    textOnly?: boolean;
    compact?: boolean;
    fill?: boolean;
  }>(),
  { cat: "", name: "", dataVersion: "v1", textOnly: false, compact: false, fill: false }
);

const failed = ref(false);
watch(() => [props.uid, props.dataVersion, effectiveImageBaseUrl.value], () => {
  failed.value = false;
});

function onImgError(ev: Event) {
  if (handleImageError(ev)) return;
  failed.value = true;
}

const CAT_SHORT: Record<string, string> = {
  Logistic: "LOG",
  Infantry: "INF",
  Art: "ART",
  Tanks: "TNK",
  Recons: "REC",
  DCA: "AA",
  Helis: "HEL",
  Planes: "AIR",
};

const shortCode = computed(() => CAT_SHORT[props.cat] || "UNIT");
// 卡图走独立 CDN 子域（服务端下发 image_base_url）时零源站流量；未配置则退回相对路径
const imgSrc = computed(() => {
  const base = effectiveImageBaseUrl.value;
  return `${base}/images/units/${props.uid}.webp?v=${encodeURIComponent(props.dataVersion || "v1")}`;
});
</script>

<template>
  <div
    class="relative overflow-hidden flex items-center justify-center shrink-0 select-none"
    :class="[
      fill ? 'w-full h-full' : compact ? 'w-12 h-7 rounded-md border text-[10px]' : 'w-16 h-10 rounded-md border text-xs',
      textOnly || failed
        ? 'bg-[var(--bg-subtle)] text-[var(--ink-2)] border-[var(--border)]'
        : 'bg-[#111318] border-[var(--border)]',
    ]"
    :title="name"
  >
    <img
      v-if="!textOnly && !failed && uid > 0"
      :src="imgSrc"
      :alt="name"
      loading="lazy"
      decoding="async"
      class="w-full h-full object-cover"
      @error="onImgError"
    />
    <span v-else class="font-mono font-semibold tracking-wider">{{ shortCode }}</span>
  </div>
</template>
