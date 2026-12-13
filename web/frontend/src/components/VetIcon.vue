<script setup lang="ts">
import { computed } from "vue";

const props = withDefaults(
  defineProps<{
    xp: number;
    size?: "sm" | "md" | "lg";
    showLabel?: boolean;
  }>(),
  { size: "md", showLabel: false }
);

const META: Record<number, { label: string; rank: string; color: string; bg: string }> = {
  0: { label: "新兵", rank: "列兵（横杠）", color: "#94a3b8", bg: "bg-[var(--bg-subtle)] border-[var(--border)] text-[var(--ink-2)]" },
  1: { label: "受训", rank: "下士（单杠）", color: "#fde047", bg: "bg-[var(--warn-soft)] border-[var(--border)] text-[var(--ink)]" },
  2: { label: "老兵", rank: "中士（双杠）", color: "#fbbf24", bg: "bg-[var(--warn-soft)] border-[var(--border)] text-[var(--ink)]" },
  3: { label: "精英", rank: "上士（三杠）", color: "#f59e0b", bg: "bg-[var(--warn-soft)] border-[var(--border-strong)] text-[var(--ink)]" },
};

const level = computed(() => Math.min(3, Math.max(0, Math.round(Number(props.xp) || 0))));
const info = computed(() => META[level.value] || META[0]);
const svgSize = computed(() => (props.size === "sm" ? 16 : props.size === "lg" ? 26 : 20));
</script>

<template>
  <span
    class="inline-flex items-center gap-1 select-none"
    :class="showLabel ? `px-1.5 py-0.5 rounded border text-xs font-medium ${info.bg}` : ''"
    :title="`老练度：${info.label} · ${info.rank}`"
    :data-vet-level="level"
  >
    <!-- WARYES / WARNO 原生军衔杠 SVG：0=横杠(新兵) / 1=下士单折杠 / 2=中士双折杠 / 3=上士三折杠 -->
    <svg
      :width="svgSize"
      :height="svgSize"
      viewBox="0 0 24 24"
      fill="none"
      xmlns="http://www.w3.org/2000/svg"
      class="shrink-0 drop-shadow-[0_1px_1px_rgba(0,0,0,0.85)]"
      aria-hidden="true"
    >
      <!-- 0: 新兵 单横杠 -->
      <rect
        v-if="level === 0"
        x="4"
        y="10.25"
        width="16"
        height="3.5"
        rx="0.9"
        :fill="info.color"
        stroke="#0f172a"
        stroke-width="0.9"
      />
      <!-- 1: 下士 单折杠 -->
      <path
        v-else-if="level === 1"
        d="M4 15.2L12 8.2L20 15.2V18.4L12 11.4L4 18.4V15.2Z"
        :fill="info.color"
        stroke="#0f172a"
        stroke-width="0.85"
        stroke-linejoin="miter"
      />
      <!-- 2: 中士 双折杠 -->
      <g v-else-if="level === 2">
        <path
          d="M4 12.2L12 5.4L20 12.2V15.1L12 8.3L4 15.1V12.2Z"
          :fill="info.color"
          stroke="#0f172a"
          stroke-width="0.8"
          stroke-linejoin="miter"
        />
        <path
          d="M4 17.5L12 10.7L20 17.5V20.4L12 13.6L4 20.4V17.5Z"
          :fill="info.color"
          stroke="#0f172a"
          stroke-width="0.8"
          stroke-linejoin="miter"
        />
      </g>
      <!-- 3: 上士 三折杠 -->
      <g v-else>
        <path
          d="M4 9.5L12 3.2L20 9.5V12.0L12 5.7L4 12.0V9.5Z"
          :fill="info.color"
          stroke="#0f172a"
          stroke-width="0.75"
          stroke-linejoin="miter"
        />
        <path
          d="M4 14.3L12 8.0L20 14.3V16.8L12 10.5L4 16.8V14.3Z"
          :fill="info.color"
          stroke="#0f172a"
          stroke-width="0.75"
          stroke-linejoin="miter"
        />
        <path
          d="M4 19.1L12 12.8L20 19.1V21.6L12 15.3L4 21.6V19.1Z"
          :fill="info.color"
          stroke="#0f172a"
          stroke-width="0.75"
          stroke-linejoin="miter"
        />
      </g>
    </svg>
    <span v-if="showLabel" class="leading-none">{{ info.label }}</span>
  </span>
</template>
