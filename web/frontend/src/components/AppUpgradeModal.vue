<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from "vue";
import {
  AlertTriangle,
  CheckCircle2,
  CloudDownload,
  Loader2,
  RefreshCw,
  ShieldCheck,
  X,
} from "lucide-vue-next";
import { api } from "../api";
import { useAppState } from "../composables/useAppState";
import type {
  AppUpgradeNode,
  AppUpgradeNodeResult,
  AppUpgradeNodesResponse,
} from "../types";

interface HealthInfo {
  ok?: boolean;
  version?: string;
  ui_build_id?: string;
}

const {
  appUpgradeModalOpen,
  closeAppUpgradeModal,
  appUpdateNotice,
  toast,
  reloadToLatestUi,
  refreshAppUpdateNotice,
} = useAppState();

const loading = ref(false);
const loadError = ref("");
const nodesRes = ref<AppUpgradeNodesResponse | null>(null);
const selectedIds = ref<string[]>([]);
const applying = ref(false);
const applyError = ref("");
const resultById = ref<Record<string, AppUpgradeNodeResult>>({});
const progressById = ref<Record<string, string>>({});
const nodeMsgKind = ref<Record<string, "ok" | "wait" | "error">>({});
const pollActive = ref(false);
const pollElapsed = ref(0);
const successDone = ref(false);
const timeoutReached = ref(false);
const selfTriggered = ref(false);
const statusMessage = ref("");
const statusType = ref<"info" | "success" | "error">("info");

let pollTimer: ReturnType<typeof setTimeout> | null = null;
let reloadTimer: ReturnType<typeof setTimeout> | null = null;
let pollStartedAt = 0;
let baselineSelfVersion = "";
let baselineSelfBuildId = "";
let openSeq = 0;

const nodes = computed<AppUpgradeNode[]>(() => nodesRes.value?.nodes || []);

const targetVersion = computed(
  () => nodesRes.value?.latest_version || appUpdateNotice.value?.latest_version || ""
);

const selectableNodes = computed(() =>
  nodes.value.filter((n) => !isSameHostLocalAgent(n))
);

const sameHostAgents = computed(() => nodes.value.filter((n) => isSameHostLocalAgent(n)));

const confirmButtonText = computed(() => {
  if (applying.value) return "正在下发升级指令...";
  if (pollActive.value) return "升级执行中...";
  if (successDone.value) return "升级已完成";
  return "确认一键升级";
});

const applyDisabled = computed(
  () =>
    applying.value ||
    pollActive.value ||
    successDone.value ||
    loading.value ||
    !nodesRes.value ||
    selectedIds.value.length === 0
);

function normVer(v: string | null | undefined): string {
  return String(v || "").trim().replace(/^v/i, "");
}

function isSameHostLocalAgent(n: AppUpgradeNode): boolean {
  return n.shares_host_with_web && !n.is_self;
}

function isSelectable(n: AppUpgradeNode): boolean {
  return !isSameHostLocalAgent(n) && n.online && n.upgrade_capable;
}

function rowMessage(n: AppUpgradeNode): string {
  return progressById.value[n.id] || resultById.value[n.id]?.message || "";
}

function rowMsgKind(n: AppUpgradeNode): "ok" | "wait" | "error" | "" {
  return nodeMsgKind.value[n.id] || "";
}

function cleanupTimers() {
  if (pollTimer !== null) {
    clearTimeout(pollTimer);
    pollTimer = null;
  }
  if (reloadTimer !== null) {
    clearTimeout(reloadTimer);
    reloadTimer = null;
  }
}

function resetState() {
  cleanupTimers();
  openSeq += 1;
  loading.value = false;
  loadError.value = "";
  nodesRes.value = null;
  selectedIds.value = [];
  applying.value = false;
  applyError.value = "";
  resultById.value = {};
  progressById.value = {};
  nodeMsgKind.value = {};
  pollActive.value = false;
  pollElapsed.value = 0;
  successDone.value = false;
  timeoutReached.value = false;
  selfTriggered.value = false;
  statusMessage.value = "";
  statusType.value = "info";
  pollStartedAt = 0;
  baselineSelfVersion = "";
  baselineSelfBuildId = "";
}

async function fetchHealth(): Promise<HealthInfo> {
  const resp = await fetch("/api/health", { cache: "no-store" });
  if (!resp.ok) throw new Error(`HTTP ${resp.status}`);
  return (await resp.json()) as HealthInfo;
}

async function loadNodes(autoSelect = false) {
  const seq = openSeq;
  loading.value = true;
  loadError.value = "";
  try {
    const res = await api.getAppUpgradeNodes();
    if (seq !== openSeq) return;
    nodesRes.value = res;
    if (autoSelect) {
      selectedIds.value = (res.nodes || [])
        .filter(
          (n) => n.online && n.upgrade_capable && (!n.shares_host_with_web || n.is_self)
        )
        .map((n) => n.id);
    } else {
      selectedIds.value = selectedIds.value.filter((id) =>
        (res.nodes || []).some((n) => n.id === id && isSelectable(n))
      );
    }
  } catch (e: any) {
    if (seq !== openSeq) return;
    loadError.value = e?.message || "读取全集群节点版本失败";
  } finally {
    if (seq === openSeq) loading.value = false;
  }
}

function toggleNode(n: AppUpgradeNode) {
  if (!isSelectable(n) || applying.value || pollActive.value || successDone.value) return;
  if (selectedIds.value.includes(n.id)) {
    selectedIds.value = selectedIds.value.filter((id) => id !== n.id);
  } else {
    selectedIds.value = [...selectedIds.value, n.id];
  }
}

function schedulePoll() {
  if (!appUpgradeModalOpen.value || !pollActive.value) return;
  if (pollTimer !== null) clearTimeout(pollTimer);
  pollTimer = setTimeout(() => {
    pollTimer = null;
    void pollTick();
  }, 2000);
}

function scheduleReload() {
  if (reloadTimer !== null) return;
  reloadTimer = setTimeout(() => {
    reloadTimer = null;
    reloadToLatestUi();
  }, 1500);
}

function startPolling() {
  pollActive.value = true;
  pollStartedAt = Date.now();
  pollElapsed.value = 0;
  statusType.value = "info";
  statusMessage.value = selfTriggered.value
    ? "主控机正在安全重启（约 3–5 秒），自动重连中…"
    : "已下发升级指令，正在等待各节点安全重启并切换版本…";
  void pollTick();
}

async function pollTick() {
  if (!appUpgradeModalOpen.value || !pollActive.value) return;
  const seq = openSeq;
  pollElapsed.value = Math.min(
    45,
    Math.max(1, Math.round((Date.now() - pollStartedAt) / 1000))
  );

  let health: HealthInfo | null = null;
  try {
    health = await fetchHealth();
  } catch {
    if (seq !== openSeq || !appUpgradeModalOpen.value || !pollActive.value) return;
    statusType.value = "info";
    statusMessage.value = "主控机正在安全重启（约 3–5 秒），自动重连中…";
    schedulePoll();
    return;
  }
  if (seq !== openSeq || !appUpgradeModalOpen.value || !pollActive.value) return;

  let latestRes: AppUpgradeNodesResponse | null = null;
  try {
    latestRes = await api.getAppUpgradeNodes();
  } catch {
    if (seq !== openSeq || !appUpgradeModalOpen.value || !pollActive.value) return;
    statusType.value = "info";
    statusMessage.value = "主控机已恢复连接，正在刷新各节点实时版本状态…";
    schedulePoll();
    return;
  }
  if (seq !== openSeq || !appUpgradeModalOpen.value || !pollActive.value) return;

  nodesRes.value = latestRes;
  const latestNodes = latestRes.nodes || [];
  const target = targetVersion.value || "";
  const triggeredResults = Object.values(resultById.value).filter((r) => r.ok && r.triggered);
  const triggeredIds = triggeredResults.map((r) => r.id);
  const selfWasTriggered =
    selfTriggered.value ||
    triggeredResults.some((r) => r.is_self || r.id === "__self__");

  const nonSelfTriggered = triggeredResults.filter(
    (r) => !r.is_self && r.id !== "__self__"
  );
  const nonSelfDone = nonSelfTriggered.every((r) => {
    const node = latestNodes.find((n) => n.id === r.id);
    return Boolean(node && target && normVer(node.current_version) === normVer(target));
  });

  let selfDone = true;
  const selfNode = latestNodes.find((n) => n.is_self);
  const healthVersion = String(health.version || "");
  const selfNodeVersion = String(selfNode?.current_version || "");
  const nowMainVersion = healthVersion || selfNodeVersion;
  const mainVersionChanged = Boolean(
    baselineSelfVersion &&
      nowMainVersion &&
      normVer(nowMainVersion) !== normVer(baselineSelfVersion)
  );
  const mainBuildChanged = Boolean(
    baselineSelfBuildId &&
      health.ui_build_id &&
      health.ui_build_id !== baselineSelfBuildId
  );
  if (selfWasTriggered) {
    const atTarget = Boolean(target && normVer(nowMainVersion) === normVer(target));
    selfDone = mainVersionChanged || atTarget || mainBuildChanged;
  }

  if (nonSelfDone && selfDone) {
    successDone.value = true;
    pollActive.value = false;
    pollElapsed.value = Math.min(
      45,
      Math.max(1, Math.round((Date.now() - pollStartedAt) / 1000))
    );
    statusType.value = "success";
    statusMessage.value = `升级完成：控制台已更新至 ${target || "目标版本"}`;
    for (const id of triggeredIds) {
      progressById.value = {
        ...progressById.value,
        [id]: `已升级至 ${target || "目标版本"}`,
      };
      nodeMsgKind.value = { ...nodeMsgKind.value, [id]: "ok" };
    }
    toast("全集群控制台升级完成，已切换至目标版本", "success");
    void refreshAppUpdateNotice(false);
    if (mainVersionChanged || mainBuildChanged) {
      scheduleReload();
    }
    return;
  }

  if (pollElapsed.value >= 45) {
    timeoutReached.value = true;
    pollActive.value = false;
    statusType.value = "error";
    statusMessage.value =
      "等待超过 45 秒仍未检测到版本变化，请检查服务器日志：journalctl -u warno-upgrade -n 50";
    for (const id of triggeredIds) {
      progressById.value = {
        ...progressById.value,
        [id]: "等待超时，请检查服务器日志 journalctl -u warno-upgrade -n 50",
      };
      nodeMsgKind.value = { ...nodeMsgKind.value, [id]: "error" };
    }
    return;
  }

  statusType.value = "info";
  statusMessage.value = `主控机已恢复连接，正在等待各节点完成安全重启并切换至 ${
    target || "目标版本"
  }（已等待 ${pollElapsed.value} 秒 / 45 秒）…`;
  schedulePoll();
}

async function confirmUpgrade() {
  if (applyDisabled.value) return;
  applying.value = true;
  applyError.value = "";
  const targets = [...selectedIds.value];

  let baselineHealth: HealthInfo | null = null;
  try {
    baselineHealth = await fetchHealth();
  } catch {
    baselineHealth = null;
  }
  if (!appUpgradeModalOpen.value) return;
  baselineSelfVersion =
    baselineHealth?.version ||
    nodesRes.value?.current_version ||
    nodes.value.find((n) => n.is_self)?.current_version ||
    "";
  baselineSelfBuildId = baselineHealth?.ui_build_id || "";

  try {
    const res = await api.applyAppUpgrade(targets);
    if (!appUpgradeModalOpen.value) return;
    selfTriggered.value = Boolean(res.self_triggered);
    const results = res.results || [];
    const resultMap: Record<string, AppUpgradeNodeResult> = {};
    const progress: Record<string, string> = {};
    const kinds: Record<string, "ok" | "wait" | "error"> = {};
    for (const r of results) {
      resultMap[r.id] = r;
      if (r.ok && r.triggered) {
        progress[r.id] = r.message || "已触发升级，正在等待安全重启与版本切换…";
        kinds[r.id] = "wait";
      } else {
        progress[r.id] = r.message || (r.ok ? "升级任务未触发" : "升级触发失败");
        kinds[r.id] = "error";
      }
    }
    resultById.value = resultMap;
    progressById.value = progress;
    nodeMsgKind.value = kinds;

    const anyTriggered =
      Boolean(res.self_triggered) || results.some((r) => r.ok && r.triggered);
    if (!anyTriggered) {
      applyError.value = res.error || "没有节点成功触发升级，请查看各节点返回信息";
      statusType.value = "error";
      statusMessage.value = applyError.value;
      return;
    }

    applying.value = false;
    startPolling();
  } catch (e: any) {
    if (!appUpgradeModalOpen.value) return;
    applyError.value = e?.message || "下发一键升级指令失败";
    statusType.value = "error";
    statusMessage.value = applyError.value;
    toast(applyError.value, "error");
  } finally {
    applying.value = false;
  }
}

function handleClose() {
  cleanupTimers();
  pollActive.value = false;
  closeAppUpgradeModal();
}

function onKeydown(e: KeyboardEvent) {
  if (e.key === "Escape" && appUpgradeModalOpen.value) {
    e.preventDefault();
    e.stopImmediatePropagation();
    handleClose();
  }
}

watch(
  appUpgradeModalOpen,
  (open) => {
    if (open) {
      resetState();
      void loadNodes(true);
    } else {
      cleanupTimers();
      pollActive.value = false;
    }
  },
  { immediate: true }
);

onMounted(() => {
  document.addEventListener("keydown", onKeydown, true);
});

onUnmounted(() => {
  cleanupTimers();
  pollActive.value = false;
  document.removeEventListener("keydown", onKeydown, true);
});
</script>

<template>
  <div
    v-if="appUpgradeModalOpen"
    class="modal-backdrop fixed inset-0 z-[65] bg-black/50 flex items-center justify-center p-4"
    role="dialog"
    aria-modal="true"
    aria-label="全集群一键安全升级"
    @click.self="handleClose"
  >
    <div
      class="modal-panel surface-card w-full max-w-2xl rounded-2xl p-6 space-y-4 shadow-2xl max-h-[90vh] overflow-y-auto"
    >
      <div class="flex items-start justify-between gap-3">
        <div class="flex items-center gap-2.5 min-w-0">
          <div
            class="w-8 h-8 rounded-xl bg-[var(--accent-soft)] text-[var(--accent-text)] flex items-center justify-center shrink-0"
          >
            <CloudDownload class="w-4 h-4" />
          </div>
          <div class="min-w-0">
            <h3 class="text-sm font-semibold text-[var(--ink)]">全集群一键安全升级</h3>
            <p class="text-[11px] text-[var(--ink-3)]">
              一键将控制台程序升级到目标版本，全程不触碰任何游戏房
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

      <div class="rounded-xl bg-[var(--accent-soft)] border border-[var(--border)] p-4 space-y-2.5 text-xs">
        <div class="flex flex-wrap items-center gap-2">
          <span class="font-semibold text-[var(--ink)]">目标版本</span>
          <span
            class="mono text-[11px] px-1.5 py-0.5 rounded-md bg-[var(--bg-surface)] border border-[var(--border)] text-[var(--ink)]"
          >
            {{ targetVersion || "未知" }}
          </span>
          <span
            v-if="nodesRes && !nodesRes.has_update"
            class="text-[var(--ok)] font-medium"
          >
            当前已是最新版，可检查或维护各节点版本
          </span>
          <span
            v-else-if="nodesRes?.has_update"
            class="text-[var(--accent-text)] font-medium"
          >
            发现新版本 {{ targetVersion }}
          </span>
        </div>
        <div
          class="rounded-lg bg-[var(--bg-surface)] border border-[var(--border)] px-3 py-2.5 flex items-start gap-2 text-[11px] leading-relaxed text-[var(--ink-2)]"
        >
          <ShieldCheck class="w-4 h-4 text-[var(--ok)] shrink-0 mt-0.5" />
          <span>
            仅重启控制台进程约 3–5 秒，<strong class="text-[var(--ink)]">绝不重启任何 WARNO 游戏房</strong>；强校验 SHA-256，10 秒内启动异常自动回滚
          </span>
        </div>
      </div>

      <div class="space-y-2.5">
        <div class="flex items-center justify-between gap-2">
          <div class="text-xs font-semibold text-[var(--ink)]">
            全集群节点（已选 {{ selectedIds.length }} 台）
          </div>
          <button
            v-if="!applying && !pollActive && !successDone"
            type="button"
            class="btn btn-ghost btn-sm"
            :disabled="loading"
            @click="loadNodes(true)"
          >
            <RefreshCw class="w-3.5 h-3.5" :class="loading ? 'animate-spin' : ''" />
            刷新节点
          </button>
        </div>

        <div
          v-if="loading"
          class="rounded-xl bg-[var(--bg-subtle)] border border-[var(--border)] px-3.5 py-6 flex items-center justify-center gap-2 text-xs text-[var(--ink-2)]"
        >
          <Loader2 class="w-4 h-4 animate-spin" />
          <span>正在读取全集群节点版本状态...</span>
        </div>

        <div
          v-else-if="loadError"
          class="rounded-xl bg-[var(--danger-soft)] px-3.5 py-2.5 text-xs text-[var(--danger)] flex flex-wrap items-center justify-between gap-2 font-medium"
        >
          <span class="flex items-center gap-2">
            <AlertTriangle class="w-4 h-4 shrink-0" />
            <span>{{ loadError }}</span>
          </span>
          <button type="button" class="btn btn-subtle btn-sm" @click="loadNodes(true)">
            重试
          </button>
        </div>

        <template v-else>
          <div
            v-for="n in selectableNodes"
            :key="n.id"
            class="rounded-xl border border-[var(--border)] bg-[var(--bg-subtle)] px-3.5 py-3"
          >
            <div class="flex flex-wrap items-center justify-between gap-2">
              <label
                class="flex items-center gap-2.5 min-w-0 flex-1"
                :class="isSelectable(n) ? 'cursor-pointer' : 'cursor-not-allowed'"
              >
                <input
                  type="checkbox"
                  class="w-4 h-4 accent-[var(--accent)] shrink-0"
                  :checked="selectedIds.includes(n.id)"
                  :disabled="
                    !isSelectable(n) || applying || pollActive || successDone
                  "
                  @change="toggleNode(n)"
                />
                <div class="min-w-0">
                  <div class="flex flex-wrap items-center gap-1.5">
                    <span class="text-sm font-semibold text-[var(--ink)]">
                      {{ n.name }}
                    </span>
                    <span
                      class="px-1.5 py-0.5 rounded-md text-[10px] font-medium border"
                      :class="
                        n.is_self
                          ? 'bg-[var(--accent-soft)] text-[var(--accent-text)] border-[var(--border)]'
                          : 'bg-[var(--bg-surface)] text-[var(--ink-2)] border-[var(--border)]'
                      "
                    >
                      {{ n.is_self ? "主控机" : "从节点" }}
                    </span>
                  </div>
                  <div class="mt-0.5 text-[11px] font-mono text-[var(--ink-2)]">
                    {{ n.current_version || "未知版本" }}
                    <span class="font-sans text-[var(--ink-3)]">→</span>
                    {{ targetVersion || "目标版本" }}
                  </div>
                </div>
              </label>

              <div class="shrink-0">
                <span
                  v-if="!n.online"
                  class="inline-block rounded-md px-2 py-0.5 text-[11px] font-medium bg-[var(--bg-subtle)] text-[var(--ink-3)] border border-[var(--border)]"
                >
                  节点离线
                </span>
                <span
                  v-else-if="n.upgrade_capable"
                  class="inline-block rounded-md px-2 py-0.5 text-[11px] font-medium bg-[var(--ok-soft)] text-[var(--ok)] border border-[var(--border)]"
                >
                  一键升级已就绪
                </span>
                <span
                  v-else
                  class="inline-block rounded-md px-2 py-0.5 text-[11px] font-medium bg-[var(--warn-soft)] text-[var(--warn)] border border-[var(--border)]"
                >
                  需先在终端跑一次
                  <code class="mono">sudo bash /usr/local/sbin/warno-install.sh upgrade</code>
                  激活
                </span>
              </div>
            </div>

            <div
              v-if="rowMessage(n)"
              class="mt-2 pl-6 flex items-start gap-1.5 text-[11px] font-medium"
              :class="
                rowMsgKind(n) === 'ok'
                  ? 'text-[var(--ok)]'
                  : rowMsgKind(n) === 'error'
                  ? 'text-[var(--danger)]'
                  : 'text-[var(--warn)]'
              "
            >
              <Loader2
                v-if="rowMsgKind(n) === 'wait'"
                class="w-3.5 h-3.5 animate-spin shrink-0 mt-0.5"
              />
              <CheckCircle2
                v-else-if="rowMsgKind(n) === 'ok'"
                class="w-3.5 h-3.5 shrink-0 mt-0.5"
              />
              <AlertTriangle
                v-else-if="rowMsgKind(n) === 'error'"
                class="w-3.5 h-3.5 shrink-0 mt-0.5"
              />
              <span class="break-words">{{ rowMessage(n) }}</span>
            </div>
          </div>

          <div
            v-if="sameHostAgents.length"
            class="rounded-xl border border-[var(--border)] bg-[var(--bg-surface)] px-3.5 py-2.5 space-y-1.5 text-[11px] text-[var(--ink-2)]"
          >
            <div class="font-medium text-[var(--ink-2)]">同机节点说明</div>
            <div
              v-for="n in sameHostAgents"
              :key="n.id"
              class="flex flex-wrap items-center gap-2"
            >
              <span class="font-medium text-[var(--ink)]">{{ n.name }}</span>
              <span
                class="px-1.5 py-0.5 rounded-md bg-[var(--accent-soft)] text-[var(--accent-text)] font-medium"
              >
                随主控机一并升级
              </span>
              <span class="font-mono text-[var(--ink-3)]">
                {{ n.current_version || "未知版本" }}
              </span>
            </div>
          </div>

          <div
            v-if="!selectableNodes.length && !sameHostAgents.length"
            class="rounded-xl border border-[var(--border)] bg-[var(--bg-subtle)] px-3.5 py-6 text-center text-xs text-[var(--ink-3)]"
          >
            未发现可管理的节点
          </div>
        </template>
      </div>

      <div
        v-if="statusMessage"
        class="rounded-xl px-3.5 py-2.5 text-xs flex items-start gap-2 font-medium"
        :class="
          statusType === 'success'
            ? 'bg-[var(--ok-soft)] text-[var(--ok)]'
            : statusType === 'error'
            ? 'bg-[var(--danger-soft)] text-[var(--danger)]'
            : 'bg-[var(--accent-soft)] text-[var(--accent-text)]'
        "
      >
        <Loader2 v-if="pollActive" class="w-4 h-4 animate-spin shrink-0 mt-0.5" />
        <CheckCircle2
          v-else-if="statusType === 'success'"
          class="w-4 h-4 shrink-0 mt-0.5"
        />
        <AlertTriangle
          v-else-if="statusType === 'error'"
          class="w-4 h-4 shrink-0 mt-0.5"
        />
        <ShieldCheck v-else class="w-4 h-4 shrink-0 mt-0.5" />
        <span class="break-words">{{ statusMessage }}</span>
      </div>

      <div
        v-if="applyError && applyError !== statusMessage"
        class="rounded-xl bg-[var(--danger-soft)] px-3.5 py-2.5 text-xs text-[var(--danger)] flex items-start gap-2 font-medium"
      >
        <AlertTriangle class="w-4 h-4 shrink-0 mt-0.5" />
        <span class="break-words">{{ applyError }}</span>
      </div>

      <div class="flex flex-wrap items-center justify-between gap-2 pt-1">
        <div class="text-[11px] text-[var(--ink-3)]">
          <template v-if="timeoutReached">
            可关闭弹窗，稍后刷新页面查看版本。
          </template>
          <template v-else>
            仅超级管理员可用，升级操作将自动记入审计日志。
          </template>
        </div>
        <div class="flex items-center gap-2">
          <button type="button" class="btn btn-subtle btn-sm" @click="handleClose">
            {{ successDone || timeoutReached ? "关闭" : "取消" }}
          </button>
          <button
            type="button"
            :disabled="applyDisabled"
            class="btn btn-sm bg-[var(--cta-bg)] text-[var(--cta-fg)] inline-flex items-center gap-1.5 disabled:opacity-50"
            @click="confirmUpgrade"
          >
            <Loader2
              v-if="applying || pollActive"
              class="w-3.5 h-3.5 animate-spin"
            />
            <CheckCircle2 v-else-if="successDone" class="w-3.5 h-3.5" />
            <span>{{ confirmButtonText }}</span>
          </button>
        </div>
      </div>
    </div>
  </div>
</template>
