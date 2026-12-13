<script setup lang="ts">
import { computed, ref, watch } from "vue";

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
watch(() => [props.uid, props.dataVersion], () => {
  failed.value = false;
});

const CAT_BADGE: Record<string, { short: string; cls: string }> = {
  Logistic: { short: "LOG", cls: "text-[#85b38d] border-[#2d4032]" },
  Infantry: { short: "INF", cls: "text-[#7fa7cf] border-[#2d3b4d]" },
  Art: { short: "ART", cls: "text-[#d4b06a] border-[#423823]" },
  Tanks: { short: "TNK", cls: "text-[#cf7b76] border-[#472b29]" },
  Recons: { short: "REC", cls: "text-[#78b3aa] border-[#293d3a]" },
  DCA: { short: "AA", cls: "text-[#a994c9] border-[#373047]" },
  Helis: { short: "HEL", cls: "text-[#cf966b] border-[#453223]" },
  Planes: { short: "AIR", cls: "text-[#8799cf] border-[#2e344a]" },
};

const badge = computed(() => CAT_BADGE[props.cat] || { short: "UNIT", cls: "text-[#8e939e] border-[#2a2d35]" });
const imgSrc = computed(() => `/images/units/${props.uid}.webp?v=${encodeURIComponent(props.dataVersion || "v1")}`);
</script>

<template>
  <div
    class="relative overflow-hidden flex items-center justify-center shrink-0 select-none"
    :class="[
      fill ? 'w-full h-full' : compact ? 'w-11 h-7 rounded-sm border text-[10px]' : 'w-16 h-10 rounded-sm border text-xs',
      textOnly || failed
        ? `bg-[#101114] ${badge.cls}`
        : 'bg-[#0b0c0e] border-[#26282e]',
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
      @error="failed = true"
    />
    <span v-else class="font-mono font-semibold tracking-widest">{{ badge.short }}</span>
  </div>
</template>
