<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { avatarUrlCache, prefetchAvatars, setKnownAvatar } from "../composables/useAvatars";
import { useAppState } from "../composables/useAppState";

const props = withDefaults(
  defineProps<{
    steamId?: string | null;
    avatarUrl?: string | null;
    name?: string | null;
    coalition?: number | null;
    size?: "xs" | "sm" | "md" | "lg";
  }>(),
  {
    steamId: "",
    avatarUrl: "",
    name: "",
    coalition: null,
    size: "sm",
  }
);

const { textOnly } = useAppState();
// 0 = 优先走服务端代理 /api/avatar/<steam64>（VPS 7天磁盘缓存 + CF 边缘缓存，彻底避开国内直连 Steam CDN 卡顿）；
// 1 = 代理失败时退回直连 Steam CDN；2 = 退回首字母头像
const stage = ref<0 | 1 | 2>(0);

const cleanSteamId = computed(() => {
  const s = String(props.steamId || "").trim();
  return /^\d{17}$/.test(s) ? s : "";
});

watch(
  () => [cleanSteamId.value, props.avatarUrl] as const,
  ([sid, url]) => {
    stage.value = 0;
    if (sid && url) {
      setKnownAvatar(sid, url);
    } else if (sid) {
      prefetchAvatars([sid]);
    }
  },
  { immediate: true }
);

const directUrl = computed(() => {
  if (props.avatarUrl) return props.avatarUrl;
  if (cleanSteamId.value && avatarUrlCache[cleanSteamId.value]) {
    return avatarUrlCache[cleanSteamId.value];
  }
  return "";
});

const imgSrc = computed(() => {
  if (textOnly.value || stage.value === 2) return "";
  if (stage.value === 0) {
    if (cleanSteamId.value && directUrl.value) {
      return `/api/avatar/${encodeURIComponent(cleanSteamId.value)}`;
    }
    if (directUrl.value) return directUrl.value;
    return "";
  }
  if (stage.value === 1 && directUrl.value) {
    return directUrl.value;
  }
  return "";
});

function onError() {
  if (stage.value === 0 && directUrl.value) {
    stage.value = 1;
  } else {
    stage.value = 2;
  }
}

const initial = computed(() => {
  const raw = String(props.name || props.steamId || "?").trim();
  return raw ? raw.slice(0, 1).toUpperCase() : "?";
});

const sizeClass = computed(() => {
  switch (props.size) {
    case "xs":
      return "w-4 h-4 text-[9px] rounded";
    case "md":
      return "w-9 h-9 text-xs rounded-xl";
    case "lg":
      return "w-11 h-11 text-sm rounded-xl";
    default:
      return "w-7 h-7 text-[11px] rounded-lg";
  }
});

const fallbackBgClass = computed(() => {
  if (props.coalition === 0) return "bg-[var(--nato-soft)] text-[var(--nato)] border border-[var(--nato-border)]";
  if (props.coalition === 1) return "bg-[var(--pact-soft)] text-[var(--pact)] border border-[var(--pact-border)]";
  return "bg-[var(--bg-subtle)] text-[var(--ink-2)] border border-[var(--border)]";
});
</script>

<template>
  <span
    class="inline-flex items-center justify-center shrink-0 overflow-hidden select-none font-semibold"
    :class="[sizeClass, imgSrc ? 'bg-[var(--bg-subtle)]' : fallbackBgClass]"
  >
    <img
      v-if="imgSrc"
      :src="imgSrc"
      :alt="name || 'Steam 头像'"
      loading="lazy"
      decoding="async"
      referrerpolicy="no-referrer"
      class="w-full h-full object-cover"
      @error="onError"
    />
    <span v-else>{{ initial }}</span>
  </span>
</template>
