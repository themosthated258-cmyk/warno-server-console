<script setup lang="ts">
import { computed, onMounted, onUnmounted } from "vue";
import {
  ArrowUpCircle,
  Database,
  ExternalLink,
  Loader2,
  Sparkles,
  X,
} from "lucide-vue-next";
import { useAppState } from "../composables/useAppState";
import { formatDisplayVersion } from "../utils/uiFreshness";

const {
  whatsNewModalOpen,
  whatsNewInfo,
  whatsNewLoading,
  isSuperAdmin,
  appUpdateNotice,
  serverVersion,
  dismissWhatsNewModal,
  openAppUpgradeModal,
} = useAppState();

const displayVersion = computed(() =>
  formatDisplayVersion(
    whatsNewInfo.value?.app_display_version ||
      whatsNewInfo.value?.app_version ||
      appUpdateNotice.value?.current_version ||
      serverVersion.value ||
      "0.8 Beta"
  )
);

const appVersionRaw = computed(
  () =>
    whatsNewInfo.value?.app_version ||
    appUpdateNotice.value?.current_version ||
    serverVersion.value ||
    ""
);

const dataVersion = computed(() => whatsNewInfo.value?.data_version || "");

const hasProgramDetails = computed(() => {
  const w = whatsNewInfo.value;
  return Boolean(w?.release_name || w?.release_notes || w?.release_url);
});

const hasDataDetails = computed(() => {
  const w = whatsNewInfo.value;
  return Boolean(
    w?.data_version || w?.data_headline || w?.data_changelog_markdown
  );
});

function openUpgradeCenter() {
  dismissWhatsNewModal();
  openAppUpgradeModal();
}

function onKeydown(e: KeyboardEvent) {
  if (e.key === "Escape" && whatsNewModalOpen.value) {
    e.preventDefault();
    e.stopImmediatePropagation();
    dismissWhatsNewModal();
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
    v-if="whatsNewModalOpen"
    class="modal-backdrop fixed inset-0 z-[70] bg-black/50 flex items-center justify-center p-4"
    role="dialog"
    aria-modal="true"
    aria-label="控制台更新公告"
    @click.self="dismissWhatsNewModal"
  >
    <div
      class="modal-panel surface-card w-full max-w-2xl rounded-2xl p-6 space-y-4 shadow-2xl max-h-[90vh] overflow-y-auto"
    >
      <div class="flex items-start justify-between gap-3">
        <div class="flex items-center gap-2.5 min-w-0">
          <div
            class="w-9 h-9 rounded-xl bg-[var(--accent-soft)] text-[var(--accent-text)] flex items-center justify-center shrink-0"
          >
            <Sparkles class="w-4 h-4" />
          </div>
          <div class="min-w-0">
            <h3 class="text-sm font-semibold text-[var(--ink)]">
              控制台已更新至 {{ displayVersion }}
            </h3>
            <p class="text-[11px] text-[var(--ink-3)]">
              本次更新包含控制台程序与游戏数据更新
            </p>
          </div>
        </div>
        <button
          type="button"
          class="rounded-lg p-1 text-[var(--ink-3)] hover:text-[var(--ink)] hover:bg-[var(--bg-hover)] cursor-pointer"
          aria-label="关闭"
          @click="dismissWhatsNewModal"
        >
          <X class="w-4 h-4" />
        </button>
      </div>

      <div
        class="rounded-2xl bg-[var(--accent-soft)] border border-[var(--border)] p-4 flex flex-wrap items-center justify-between gap-3"
      >
        <div class="min-w-0 space-y-1">
          <div class="text-xl font-bold tracking-tight text-[var(--ink)]">
            {{ displayVersion }}
          </div>
          <div class="flex flex-wrap items-center gap-2 text-[11px]">
            <span
              v-if="appVersionRaw"
              class="mono px-1.5 py-0.5 rounded-md bg-[var(--bg-surface)] border border-[var(--border)] text-[var(--ink-2)]"
            >
              {{ appVersionRaw }}
            </span>
            <span
              v-if="dataVersion"
              class="mono px-1.5 py-0.5 rounded-md bg-[var(--bg-surface)] border border-[var(--border)] text-[var(--ink-2)]"
            >
              数据 {{ dataVersion }}
            </span>
          </div>
        </div>
        <div
          class="rounded-xl bg-[var(--bg-surface)] border border-[var(--border)] px-3 py-2 text-[11px] text-[var(--ink-2)] max-w-xs leading-relaxed"
        >
          一键全量更新中心现已支持程序与数据统一更新，自动备份留存 7 天。
        </div>
      </div>

      <div class="space-y-3">
        <section
          class="rounded-xl border border-[var(--border)] bg-[var(--bg-subtle)] p-4 space-y-2.5"
        >
          <div class="flex items-center gap-2">
            <ArrowUpCircle class="w-4 h-4 text-[var(--accent-text)] shrink-0" />
            <h4 class="text-xs font-semibold text-[var(--ink)]">控制台程序更新内容</h4>
            <span
              v-if="appVersionRaw"
              class="mono ml-auto text-[10px] text-[var(--ink-3)]"
            >
              {{ appVersionRaw }}
            </span>
          </div>

          <template v-if="hasProgramDetails">
            <div
              v-if="whatsNewInfo?.release_name"
              class="text-xs font-medium text-[var(--ink)]"
            >
              {{ whatsNewInfo.release_name }}
            </div>
            <p
              v-if="whatsNewInfo?.release_notes"
              class="text-xs leading-relaxed text-[var(--ink-2)] whitespace-pre-wrap break-words"
            >
              {{ whatsNewInfo.release_notes }}
            </p>
            <a
              v-if="whatsNewInfo?.release_url"
              :href="whatsNewInfo.release_url"
              target="_blank"
              rel="noopener noreferrer"
              class="inline-flex items-center gap-1 text-[11px] font-medium text-[var(--accent-text)] hover:underline break-all"
            >
              查看 GitHub 发布页
              <ExternalLink class="w-3 h-3 shrink-0" />
            </a>
          </template>
          <p
            v-else-if="whatsNewLoading && !hasProgramDetails"
            class="flex items-center gap-1.5 text-xs leading-relaxed text-[var(--ink-3)]"
          >
            <Loader2 class="w-3.5 h-3.5 animate-spin shrink-0" />
            正在加载当前版本更新说明...
          </p>
          <p
            v-else
            class="text-xs leading-relaxed text-[var(--ink-2)]"
          >
            当前运行 {{ displayVersion }}，支持一键全量更新与 7 天备份自动清理
          </p>
        </section>

        <section
          class="rounded-xl border border-[var(--border)] bg-[var(--bg-subtle)] p-4 space-y-2.5"
        >
          <div class="flex items-center gap-2">
            <Database class="w-4 h-4 text-[var(--ok)] shrink-0" />
            <h4 class="text-xs font-semibold text-[var(--ink)]">最新游戏数据变动</h4>
            <span
              v-if="dataVersion"
              class="mono ml-auto text-[10px] text-[var(--ink-3)]"
            >
              {{ dataVersion }}
            </span>
          </div>

          <template v-if="hasDataDetails">
            <div
              v-if="whatsNewInfo?.data_headline"
              class="text-xs font-medium text-[var(--ink)]"
            >
              {{ whatsNewInfo.data_headline }}
            </div>
            <div
              v-if="whatsNewInfo?.data_changelog_markdown"
              class="text-xs leading-relaxed text-[var(--ink-2)] whitespace-pre-wrap break-words"
            >
              {{ whatsNewInfo.data_changelog_markdown }}
            </div>
            <p
              v-if="!whatsNewInfo?.data_headline && !whatsNewInfo?.data_changelog_markdown"
              class="text-xs leading-relaxed text-[var(--ink-2)]"
            >
              当前数据包版本 {{ dataVersion || "—" }}，可在更新中心查看并热更新游戏数据。
            </p>
          </template>
          <p
            v-else
            class="text-xs leading-relaxed text-[var(--ink-2)]"
          >
            当前数据包已是最新，控制台会自动检查游戏数据更新
          </p>
        </section>
      </div>

      <div class="flex flex-wrap items-center justify-between gap-2 pt-1">
        <button
          v-if="isSuperAdmin"
          type="button"
          class="btn btn-subtle btn-sm"
          @click="openUpgradeCenter"
        >
          打开一键更新中心
        </button>
        <button
          type="button"
          class="btn btn-sm ml-auto bg-[var(--cta-bg)] text-[var(--cta-fg)]"
          @click="dismissWhatsNewModal"
        >
          我知道了
        </button>
      </div>
    </div>
  </div>
</template>
