<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from "vue";
import {
  AlertTriangle,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  CloudDownload,
  Database,
  FileText,
  Loader2,
  RefreshCw,
  ShieldCheck,
  Terminal,
  X,
} from "lucide-vue-next";
import { api } from "../api";
import { useAppState } from "../composables/useAppState";
import { formatUpdateNoticeHeadline } from "../utils/dataUpdateNotice";
import { formatDisplayVersion } from "../utils/uiFreshness";
import type {
  AppUpgradeLogResponse,
  AppUpgradeNode,
  AppUpgradeNodeResult,
  AppUpgradeNodesResponse,
  DataSyncJobStatus,
} from "../types";

interface HealthInfo {
  ok?: boolean;
  version?: string;
  ui_build_id?: string;
  instance_id?: string;
  started_at?: number;
}

const POLL_TIMEOUT_SECS = 120;

const {
  appUpgradeModalOpen,
  closeAppUpgradeModal,
  appUpdateNotice,
  dataUpdateNotice,
  refreshDataUpdateNotice,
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

const includeDataUpdate = ref(false);
const dataJob = ref<DataSyncJobStatus | null>(null);
const runPhase = ref<"idle" | "data" | "nodes" | "done">("idle");
const dataUpdatedThisRun = ref(false);

const releaseNotesOpen = ref(false);
const changelogOpen = ref(false);
const advancedOpen = ref(false);
const forceMode = ref(false);

const logsOpenById = ref<Record<string, boolean>>({});
const logsLoadingById = ref<Record<string, boolean>>({});
const logsErrorById = ref<Record<string, string>>({});
const logsTextById = ref<Record<string, string>>({});
const logsUpdatedById = ref<Record<string, string>>({});
const logsExistsById = ref<Record<string, boolean>>({});

let pollTimer: ReturnType<typeof setTimeout> | null = null;
let reloadTimer: ReturnType<typeof setTimeout> | null = null;
let pollStartedAt = 0;
let baselineSelfVersion = "";
let baselineSelfBuildId = "";
let baselineSelfInstanceId = "";
let baselineNodeInstanceId: Record<string, string> = {};
let baselineLogByteLen: Record<string, number> = {};
let baselineNodeAtTarget: Record<string, boolean> = {};
let pollRound = 0;
let failedNodeIds = new Set<string>();
let openSeq = 0;
let dataChoiceInitialized = false;

const nodes = computed<AppUpgradeNode[]>(() => nodesRes.value?.nodes || []);

const targetVersion = computed(
  () => nodesRes.value?.latest_version || appUpdateNotice.value?.latest_version || ""
);

const previewDisplayVersion = computed(() =>
  formatDisplayVersion(
    nodesRes.value?.latest_display_version ||
      nodesRes.value?.app_display_version ||
      targetVersion.value ||
      appUpdateNotice.value?.latest_version ||
      ""
  )
);

const releaseNotes = computed(
  () => nodesRes.value?.release_notes || appUpdateNotice.value?.release_notes || ""
);

const releaseUrl = computed(
  () => nodesRes.value?.release_url || appUpdateNotice.value?.release_url || ""
);

const dataHasUpdate = computed(() => Boolean(dataUpdateNotice.value?.has_update));

const dataHeadline = computed(() =>
  dataUpdateNotice.value ? formatUpdateNoticeHeadline(dataUpdateNotice.value) : ""
);

const pendingDataUpdate = computed(
  () => dataHasUpdate.value && includeDataUpdate.value
);

const hasPendingActions = computed(
  () => selectedIds.value.length > 0 || pendingDataUpdate.value
);

const selectableNodes = computed(() =>
  nodes.value.filter((n) => !isSameHostLocalAgent(n))
);

const sameHostAgents = computed(() => nodes.value.filter((n) => isSameHostLocalAgent(n)));

const confirmButtonText = computed(() => {
  if (applying.value) {
    if (runPhase.value === "data") return "正在热更新游戏数据...";
    return "正在下发升级指令...";
  }
  if (pollActive.value) {
    return runPhase.value === "data" ? "正在热更新游戏数据..." : "升级执行中...";
  }
  if (successDone.value) return "更新已完成";
  if (pendingDataUpdate.value && selectedIds.value.length > 0) {
    return "一键更新数据并升级控制台";
  }
  if (pendingDataUpdate.value) return "一键热更新游戏数据";
  if (selectedIds.value.length > 0) {
    return forceMode.value ? "强制重装选中节点" : "一键安全升级控制台";
  }
  return "一键安全升级控制台";
});

const applyDisabled = computed(
  () =>
    applying.value ||
    pollActive.value ||
    successDone.value ||
    loading.value ||
    !hasPendingActions.value ||
    (!nodesRes.value && !dataUpdateNotice.value)
);

function normVer(v: string | null | undefined): string {
  return String(v || "").trim().replace(/^v/i, "");
}

function isNodeUpToDate(n: AppUpgradeNode): boolean {
  const cur = normVer(n.current_version);
  const tgt = normVer(targetVersion.value);
  return Boolean(cur && tgt && cur === tgt);
}

const allUpToDate = computed(
  () =>
    selectableNodes.value.length > 0 &&
    selectableNodes.value.every((n) => !n.online || isNodeUpToDate(n)) &&
    !nodesRes.value?.has_update
);

function isSameHostLocalAgent(n: AppUpgradeNode): boolean {
  return n.shares_host_with_web && !n.is_self;
}

function isSelectable(n: AppUpgradeNode): boolean {
  if (isSameHostLocalAgent(n) || !n.online) return false;
  if (isNodeUpToDate(n)) {
    return forceMode.value && n.force_upgrade_capable === true;
  }
  return n.upgrade_capable;
}

function isForceUnsupported(n: AppUpgradeNode): boolean {
  return (
    !isSameHostLocalAgent(n) &&
    forceMode.value &&
    n.online &&
    isNodeUpToDate(n) &&
    n.force_upgrade_capable !== true
  );
}

function rowMessage(n: AppUpgradeNode): string {
  return progressById.value[n.id] || resultById.value[n.id]?.message || "";
}

function rowMsgKind(n: AppUpgradeNode): "ok" | "wait" | "error" | "" {
  return nodeMsgKind.value[n.id] || "";
}

function formatBytes(bytes?: number | null): string {
  const raw = Number(bytes || 0);
  if (!Number.isFinite(raw) || raw <= 0) return "0 B";
  if (raw < 1024) return `${Math.round(raw)} B`;
  const units = ["KB", "MB", "GB"];
  let value = raw / 1024;
  let idx = 0;
  while (value >= 1024 && idx < units.length - 1) {
    value /= 1024;
    idx += 1;
  }
  return `${value >= 10 ? value.toFixed(0) : value.toFixed(1)} ${units[idx]}`;
}

function dataStageLabel(job: DataSyncJobStatus | null): string {
  if (!job) return "正在准备热更新游戏数据";
  switch (job.stage) {
    case "checking":
      return "正在检查游戏数据版本";
    case "downloading":
      return "正在下载游戏数据文件";
    case "committing":
      return "正在提交并应用游戏数据";
    case "done":
      return "游戏数据更新完成";
    case "error":
      return "游戏数据更新失败";
    default:
      return job.state === "running" ? "正在准备热更新游戏数据" : "等待开始热更新游戏数据";
  }
}

function updateDataStatusMessage(job: DataSyncJobStatus | null) {
  const label = dataStageLabel(job);
  if (!job) {
    statusMessage.value = `${label}…`;
    return;
  }
  let detail = "";
  if (job.stage === "downloading" && job.to_download > 0) {
    detail = `（${job.downloaded}/${job.to_download}，${formatBytes(job.bytes_downloaded)}）`;
  } else if (job.stage !== "done" && job.stage !== "error" && job.message) {
    detail = `：${job.message}`;
  }
  statusMessage.value = `${label}${detail}${job.stage === "done" ? "" : "…"}`;
}

function extractLatestRunLog(text: string): string {
  const raw = String(text || "");
  const marker = "========== WARNO 升级日志";
  const idx = raw.lastIndexOf(marker);
  return idx >= 0 ? raw.slice(idx) : raw;
}

async function fetchNodeLog(
  nodeId: string,
  lines = 20
): Promise<{ text: string; byteLen: number; updatedAt: string } | null> {
  try {
    const res: AppUpgradeLogResponse = await api.getAppUpgradeLogs(nodeId, lines);
    const text =
      res.text || (Array.isArray(res.lines) ? res.lines.join("\n") : "");
    return {
      text: text || "",
      byteLen: Number(res.byte_len || 0),
      updatedAt: res.updated_at || "",
    };
  } catch {
    return null;
  }
}

function isNetworkDisconnectError(e: any): boolean {
  if (typeof TypeError !== "undefined" && e instanceof TypeError) return true;
  const name = String(e?.name || "");
  if (name === "TypeError" || name === "NetworkError") return true;
  const msg = String(e?.message || e || "");
  return /Failed to fetch|NetworkError|Load failed|fetch/i.test(msg);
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
  includeDataUpdate.value = false;
  dataJob.value = null;
  runPhase.value = "idle";
  dataUpdatedThisRun.value = false;
  releaseNotesOpen.value = false;
  changelogOpen.value = false;
  advancedOpen.value = false;
  forceMode.value = false;
  logsOpenById.value = {};
  logsLoadingById.value = {};
  logsErrorById.value = {};
  logsTextById.value = {};
  logsUpdatedById.value = {};
  logsExistsById.value = {};
  pollStartedAt = 0;
  baselineSelfVersion = "";
  baselineSelfBuildId = "";
  baselineSelfInstanceId = "";
  baselineNodeInstanceId = {};
  baselineLogByteLen = {};
  baselineNodeAtTarget = {};
  pollRound = 0;
  failedNodeIds = new Set<string>();
  dataChoiceInitialized = false;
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
    if (res.has_update && (res.release_notes || appUpdateNotice.value?.release_notes)) {
      releaseNotesOpen.value = true;
    }
    if (autoSelect) {
      const target = normVer(res.latest_version || appUpdateNotice.value?.latest_version || "");
      selectedIds.value = (res.nodes || [])
        .filter((n) => {
          if (!(n.online && n.upgrade_capable && (!n.shares_host_with_web || n.is_self))) {
            return false;
          }
          const cur = normVer(n.current_version);
          return !(cur && target && cur === target);
        })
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

async function loadNodeLog(nodeId: string) {
  logsLoadingById.value = { ...logsLoadingById.value, [nodeId]: true };
  logsErrorById.value = { ...logsErrorById.value, [nodeId]: "" };
  try {
    const res: AppUpgradeLogResponse = await api.getAppUpgradeLogs(nodeId, 80);
    const text =
      res.text ||
      (Array.isArray(res.lines) ? res.lines.slice(-80).join("\n") : "");
    logsTextById.value = { ...logsTextById.value, [nodeId]: text || "" };
    logsExistsById.value = { ...logsExistsById.value, [nodeId]: res.exists !== false };
    logsUpdatedById.value = { ...logsUpdatedById.value, [nodeId]: res.updated_at || "" };
    if (res.error && !text) {
      logsErrorById.value = { ...logsErrorById.value, [nodeId]: res.error };
    }
  } catch (e: any) {
    logsErrorById.value = {
      ...logsErrorById.value,
      [nodeId]: e?.message || "读取升级日志失败",
    };
  } finally {
    logsLoadingById.value = { ...logsLoadingById.value, [nodeId]: false };
  }
}

function toggleNodeLog(nodeId: string) {
  const open = !logsOpenById.value[nodeId];
  logsOpenById.value = { ...logsOpenById.value, [nodeId]: open };
  if (open && logsTextById.value[nodeId] === undefined) {
    void loadNodeLog(nodeId);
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
  runPhase.value = "nodes";
  pollStartedAt = Date.now();
  pollElapsed.value = 0;
  pollRound = 0;
  failedNodeIds = new Set<string>();
  statusType.value = "info";
  statusMessage.value = selfTriggered.value
    ? "主控机正在安全重启（约 3–5 秒），自动重连中…"
    : "已下发升级指令，正在等待各节点安全重启并切换版本…";
  void pollTick();
}

async function pollTick() {
  if (!appUpgradeModalOpen.value || !pollActive.value) return;
  const seq = openSeq;
  pollRound += 1;
  pollElapsed.value = Math.min(
    POLL_TIMEOUT_SECS,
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
  const atTarget = Boolean(target && normVer(nowMainVersion) === normVer(target));
  const baselineAtTarget = Boolean(
    target && baselineSelfVersion && normVer(baselineSelfVersion) === normVer(target)
  );
  const versionReachedTarget = Boolean(atTarget && !baselineAtTarget);
  const healthInstanceId = String(health.instance_id || "");
  const selfIdChanged = Boolean(
    baselineSelfInstanceId &&
      healthInstanceId &&
      healthInstanceId !== baselineSelfInstanceId
  );
  const selfIds = selfWasTriggered
    ? triggeredIds.filter(
        (id) => id === "__self__" || Boolean(resultById.value[id]?.is_self)
      )
    : [];
  if (selfWasTriggered && selfIds.length === 0) {
    selfIds.push("__self__");
    if (!triggeredIds.includes("__self__")) triggeredIds.push("__self__");
  }

  const doneById: Record<string, boolean> = {};
  for (const id of triggeredIds) {
    if (failedNodeIds.has(id)) continue;
    const isSelf = id === "__self__" || Boolean(resultById.value[id]?.is_self);
    if (isSelf) {
      if (baselineSelfInstanceId && healthInstanceId) {
        doneById[id] = healthInstanceId !== baselineSelfInstanceId;
      } else {
        doneById[id] = mainVersionChanged || versionReachedTarget || mainBuildChanged;
      }
    }
  }

  for (const r of nonSelfTriggered) {
    const id = r.id;
    if (failedNodeIds.has(id)) continue;
    const node = latestNodes.find((n) => n.id === id);
    const nodeAtTarget = Boolean(
      node && target && normVer(node.current_version) === normVer(target)
    );
    const nodeInstanceId = String(node?.instance_id || "");
    const baselineInstanceId = baselineNodeInstanceId[id] || "";
    if (baselineInstanceId && nodeInstanceId) {
      if (forceMode.value) {
        doneById[id] = nodeInstanceId !== baselineInstanceId;
      } else {
        doneById[id] =
          nodeInstanceId !== baselineInstanceId ||
          (nodeAtTarget && !baselineNodeAtTarget[id]);
      }
    } else if (forceMode.value) {
      let okInNewLog = false;
      const logInfo = await fetchNodeLog(id, 20);
      if (seq !== openSeq || !appUpgradeModalOpen.value || !pollActive.value) return;
      if (logInfo) {
        const baselineBytes = baselineLogByteLen[id] || 0;
        if (logInfo.byteLen > baselineBytes) {
          okInNewLog = extractLatestRunLog(logInfo.text).includes("[WARNO_UPGRADE_OK]");
        }
      }
      doneById[id] = okInNewLog;
    } else {
      doneById[id] = nodeAtTarget;
    }
  }

  // 每 3 轮（约 6 秒）检查一次未完成且在线节点的升级日志，基于字节偏移基线提前感知失败
  if (pollRound % 3 === 0) {
    for (const id of triggeredIds) {
      if (failedNodeIds.has(id) || doneById[id]) continue;
      const isSelf = id === "__self__" || Boolean(resultById.value[id]?.is_self);
      const node =
        latestNodes.find((n) => n.id === id) || (isSelf ? selfNode : undefined);
      const online = isSelf ? true : Boolean(node?.online);
      if (!online) continue;
      const logInfo = await fetchNodeLog(id, 20);
      if (seq !== openSeq || !appUpgradeModalOpen.value || !pollActive.value) return;
      if (!logInfo) continue;
      const baselineBytes = baselineLogByteLen[id] || 0;
      if (logInfo.byteLen > baselineBytes) {
        if (extractLatestRunLog(logInfo.text).includes("[WARNO_UPGRADE_FAIL]")) {
          failedNodeIds.add(id);
          progressById.value = {
            ...progressById.value,
            [id]: "升级失败并已保护现场/自动回滚，请查看下方升级日志",
          };
          nodeMsgKind.value = { ...nodeMsgKind.value, [id]: "error" };
          logsOpenById.value = { ...logsOpenById.value, [id]: true };
          logsTextById.value = { ...logsTextById.value, [id]: logInfo.text };
          logsUpdatedById.value = {
            ...logsUpdatedById.value,
            [id]: logInfo.updatedAt || "",
          };
          logsExistsById.value = { ...logsExistsById.value, [id]: true };
          logsErrorById.value = { ...logsErrorById.value, [id]: "" };
        }
      }
    }
  }

  let allSuccess = true;
  for (const id of triggeredIds) {
    if (!doneById[id]) {
      allSuccess = false;
      break;
    }
  }
  let allEnded = true;
  for (const id of triggeredIds) {
    if (!doneById[id] && !failedNodeIds.has(id)) {
      allEnded = false;
      break;
    }
  }

  if (allSuccess) {
    successDone.value = true;
    pollActive.value = false;
    runPhase.value = "done";
    pollElapsed.value = Math.min(
      POLL_TIMEOUT_SECS,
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
    toast(
      dataUpdatedThisRun.value
        ? "游戏数据已热更新，全集群控制台升级完成"
        : "全集群控制台升级完成，已切换至目标版本",
      "success"
    );
    void refreshAppUpdateNotice(false);
    if (dataUpdatedThisRun.value) void refreshDataUpdateNotice(false);
    if (
      selfIdChanged ||
      mainVersionChanged ||
      mainBuildChanged ||
      versionReachedTarget
    ) {
      scheduleReload();
    }
    return;
  }

  if (allEnded) {
    pollActive.value = false;
    successDone.value = false;
    timeoutReached.value = false;
    runPhase.value = "done";
    pollElapsed.value = Math.min(
      POLL_TIMEOUT_SECS,
      Math.max(1, Math.round((Date.now() - pollStartedAt) / 1000))
    );
    const failedCount = triggeredIds.filter((id) =>
      failedNodeIds.has(id)
    ).length;
    statusType.value = "error";
    statusMessage.value = `升级结束：${failedCount} 个节点失败，请查看节点升级日志`;
    for (const id of triggeredIds) {
      if (failedNodeIds.has(id)) continue;
      progressById.value = {
        ...progressById.value,
        [id]: `已升级至 ${target || "目标版本"}`,
      };
      nodeMsgKind.value = { ...nodeMsgKind.value, [id]: "ok" };
    }
    toast("部分节点升级失败，请查看升级日志", "error");
    if (
      selfWasTriggered &&
      selfIds.every((id) => Boolean(doneById[id])) &&
      (selfIdChanged || mainVersionChanged || mainBuildChanged || versionReachedTarget)
    ) {
      scheduleReload();
    }
    return;
  }

  if (pollElapsed.value >= POLL_TIMEOUT_SECS) {
    timeoutReached.value = true;
    pollActive.value = false;
    statusType.value = "error";
    statusMessage.value =
      `等待超过 ${POLL_TIMEOUT_SECS} 秒仍未检测到版本变化，请点开对应节点的“查看日志”排查升级日志`;
    for (const id of triggeredIds) {
      if (failedNodeIds.has(id)) continue;
      progressById.value = {
        ...progressById.value,
        [id]: '等待超时，请点开“查看日志”排查升级日志',
      };
      nodeMsgKind.value = { ...nodeMsgKind.value, [id]: "error" };
    }
    return;
  }

  statusType.value = "info";
  statusMessage.value = `主控机已恢复连接，正在等待各节点完成安全重启并切换至 ${
    target || "目标版本"
  }（已等待 ${pollElapsed.value} 秒 / ${POLL_TIMEOUT_SECS} 秒）…`;
  schedulePoll();
}

async function runDataUpdate(seq: number): Promise<boolean> {
  statusType.value = "info";
  updateDataStatusMessage(dataJob.value);
  try {
    const start = await api.pullDataSync();
    if (seq !== openSeq || !appUpgradeModalOpen.value) return false;
    if (start.job) dataJob.value = start.job;
    if (!start.ok || start.error) {
      throw new Error(start.error || "启动游戏数据热更新失败");
    }
    while (seq === openSeq && appUpgradeModalOpen.value) {
      const job = dataJob.value;
      updateDataStatusMessage(job);
      if (job?.state === "done") return true;
      if (job?.state === "error") {
        throw new Error(job.error || job.message || "游戏数据热更新失败");
      }
      await new Promise<void>((resolve) => setTimeout(resolve, 1500));
      if (seq !== openSeq || !appUpgradeModalOpen.value) return false;
      const status = await api.getDataSyncStatus();
      if (seq !== openSeq || !appUpgradeModalOpen.value) return false;
      if (status?.job) {
        dataJob.value = status.job;
        updateDataStatusMessage(status.job);
        if (status.job.state === "done") return true;
        if (status.job.state === "error") {
          throw new Error(
            status.job.error || status.job.message || "游戏数据热更新失败"
          );
        }
      }
    }
    return false;
  } catch (e: any) {
    const msg = e?.message || "游戏数据热更新失败";
    if (seq === openSeq && appUpgradeModalOpen.value) {
      statusType.value = "error";
      statusMessage.value = msg;
      applyError.value = msg;
      toast(msg, "error");
      void refreshDataUpdateNotice(false);
    }
    return false;
  }
}

async function confirmUpgrade() {
  if (applyDisabled.value) return;
  const seq = openSeq;
  const targets = [...selectedIds.value];
  const shouldData = pendingDataUpdate.value;
  const force = forceMode.value;

  applying.value = true;
  applyError.value = "";
  resultById.value = {};
  progressById.value = {};
  nodeMsgKind.value = {};
  dataUpdatedThisRun.value = false;
  pollRound = 0;
  failedNodeIds = new Set<string>();

  if (shouldData) {
    runPhase.value = "data";
    const dataOk = await runDataUpdate(seq);
    if (seq !== openSeq || !appUpgradeModalOpen.value) return;
    if (!dataOk) {
      applying.value = false;
      return;
    }
    dataUpdatedThisRun.value = true;

    if (targets.length === 0) {
      successDone.value = true;
      runPhase.value = "done";
      statusType.value = "success";
      const ver =
        dataJob.value?.result?.data_version || dataUpdateNotice.value?.remote_version || "";
      statusMessage.value = `游戏数据已热更新完成${ver ? `（${ver}）` : ""}`;
      toast("游戏数据热更新完成", "success");
      void refreshDataUpdateNotice(false);
      applying.value = false;
      return;
    }
    statusType.value = "info";
    statusMessage.value = "游戏数据已更新，正在准备下发控制台升级指令…";
  }

  if (targets.length === 0) {
    applying.value = false;
    return;
  }

  runPhase.value = "nodes";
  let baselineHealth: HealthInfo | null = null;
  try {
    baselineHealth = await fetchHealth();
  } catch {
    baselineHealth = null;
  }
  if (seq !== openSeq || !appUpgradeModalOpen.value) return;
  baselineSelfVersion =
    baselineHealth?.version ||
    nodesRes.value?.current_version ||
    nodes.value.find((n) => n.is_self)?.current_version ||
    "";
  baselineSelfBuildId = baselineHealth?.ui_build_id || "";
  baselineSelfInstanceId =
    baselineHealth?.instance_id ||
    nodes.value.find((n) => n.is_self)?.instance_id ||
    "";
  baselineNodeInstanceId = {};
  baselineLogByteLen = {};
  baselineNodeAtTarget = {};
  for (const id of targets) {
    const node = nodes.value.find((n) => n.id === id);
    baselineNodeAtTarget[id] = node ? isNodeUpToDate(node) : false;
    baselineNodeInstanceId[id] =
      (node?.instance_id || "") ||
      (id === "__self__" ? baselineSelfInstanceId : "");
  }
  await Promise.all(
    targets.map(async (id) => {
      try {
        const log = await api.getAppUpgradeLogs(id, 20);
        baselineLogByteLen[id] = Number(log.byte_len || 0);
      } catch {
        baselineLogByteLen[id] = 0;
      }
    })
  );
  if (seq !== openSeq || !appUpgradeModalOpen.value) return;

  try {
    const res = await api.applyAppUpgrade(targets, { force });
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
    if (targets.includes("__self__") && isNetworkDisconnectError(e)) {
      const selfProgress = "主控机连接已断开，可能正在安全重启，自动重连检测中…";
      selfTriggered.value = true;
      resultById.value = {
        ...resultById.value,
        __self__: {
          id: "__self__",
          name: "本机主控面板",
          is_self: true,
          ok: true,
          triggered: true,
          message: selfProgress,
        },
      };
      progressById.value = { ...progressById.value, __self__: selfProgress };
      nodeMsgKind.value = { ...nodeMsgKind.value, __self__: "wait" };
      applyError.value = "";
      applying.value = false;
      startPolling();
      return;
    }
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
  forceMode,
  (val) => {
    if (!val) {
      selectedIds.value = selectedIds.value.filter((id) => {
        const node = nodes.value.find((n) => n.id === id);
        return Boolean(node && !isNodeUpToDate(node));
      });
    }
  }
);

watch(dataUpdateNotice, (notice) => {
  if (!appUpgradeModalOpen.value || dataChoiceInitialized) return;
  if (notice?.has_update) {
    includeDataUpdate.value = true;
    dataChoiceInitialized = true;
  }
});

watch(
  appUpgradeModalOpen,
  (open) => {
    if (open) {
      resetState();
      if (dataUpdateNotice.value?.has_update) {
        includeDataUpdate.value = true;
        dataChoiceInitialized = true;
      }
      void loadNodes(true);
      void refreshDataUpdateNotice(false);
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
    aria-label="一键全量更新中心"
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
            <h3 class="text-sm font-semibold text-[var(--ink)]">一键全量更新中心</h3>
            <p class="text-[11px] text-[var(--ink-3)]">
              一次点击即可同时更新游戏数据与全集群控制台程序，全程绝不触碰任何游戏房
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

      <section class="rounded-xl bg-[var(--accent-soft)] border border-[var(--border)] p-4 space-y-2.5 text-xs">
        <div class="flex flex-wrap items-center gap-2">
          <span class="font-semibold text-[var(--ink)]">本次更新内容预览（更新前一眼看清更新了什么）</span>
          <span
            v-if="previewDisplayVersion"
            class="px-2 py-0.5 rounded-lg bg-[var(--bg-surface)] border border-[var(--border)] text-[var(--accent-text)] font-semibold"
          >
            {{ previewDisplayVersion }}
          </span>
          <span
            class="mono text-[11px] px-1.5 py-0.5 rounded-md bg-[var(--bg-surface)] border border-[var(--border)] text-[var(--ink)]"
          >
            {{ targetVersion || "未知版本" }}
          </span>
          <span
            v-if="nodesRes && !nodesRes.has_update"
            class="text-[var(--ok)] font-medium ml-auto"
          >
            当前已是最新版
          </span>
          <span
            v-else-if="nodesRes?.has_update"
            class="text-[var(--accent-text)] font-medium ml-auto"
          >
            发现新版本 {{ previewDisplayVersion || targetVersion }}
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

        <div v-if="releaseNotes || releaseUrl" class="space-y-2">
          <button
            type="button"
            class="inline-flex items-center gap-1 text-[11px] font-medium text-[var(--accent-text)] hover:underline cursor-pointer"
            @click="releaseNotesOpen = !releaseNotesOpen"
          >
            <component :is="releaseNotesOpen ? ChevronDown : ChevronRight" class="w-3.5 h-3.5" />
            {{ releaseNotesOpen ? "收起更新说明" : "查看更新说明" }}
          </button>
          <div
            v-if="releaseNotesOpen"
            class="rounded-lg bg-[var(--bg-surface)] border border-[var(--border)] px-3 py-2.5 space-y-2 text-[11px] leading-relaxed text-[var(--ink-2)]"
          >
            <p v-if="releaseNotes" class="whitespace-pre-wrap break-words">
              {{ releaseNotes }}
            </p>
            <a
              v-if="releaseUrl"
              :href="releaseUrl"
              target="_blank"
              rel="noopener noreferrer"
              class="inline-flex items-center gap-1 text-[var(--accent-text)] hover:underline break-all"
            >
              <FileText class="w-3 h-3 shrink-0" />
              查看 GitHub Release
            </a>
          </div>
        </div>
      </section>

      <section class="rounded-xl border border-[var(--border)] bg-[var(--bg-subtle)] p-4 space-y-3">
        <div class="flex flex-wrap items-center gap-2">
          <div class="flex items-center gap-2 min-w-0">
            <Database class="w-4 h-4 text-[var(--ok)] shrink-0" />
            <h4 class="text-xs font-semibold text-[var(--ink)]">游戏数据热更新</h4>
          </div>
          <span
            v-if="dataUpdateNotice?.has_update"
            class="ml-auto inline-flex items-center gap-1 rounded-md px-2 py-0.5 text-[11px] font-medium bg-[var(--warn-soft)] text-[var(--warn)] border border-[var(--border)]"
          >
            发现数据更新
          </span>
          <span
            v-else-if="dataUpdateNotice"
            class="ml-auto inline-flex items-center gap-1 rounded-md px-2 py-0.5 text-[11px] font-medium bg-[var(--ok-soft)] text-[var(--ok)] border border-[var(--border)]"
          >
            <CheckCircle2 class="w-3 h-3" />
            游戏数据已是最新{{ dataUpdateNotice.current_version ? `（${dataUpdateNotice.current_version}）` : "" }}
          </span>
        </div>

        <template v-if="dataUpdateNotice">
          <div
            v-if="dataUpdateNotice.has_update"
            class="space-y-2.5"
          >
            <div class="flex flex-wrap items-center gap-2 text-[11px]">
              <span class="text-[var(--ink-3)]">当前数据版本</span>
              <span class="mono px-1.5 py-0.5 rounded-md bg-[var(--bg-surface)] border border-[var(--border)] text-[var(--ink-2)]">
                {{ dataUpdateNotice.current_version || "未知" }}
              </span>
              <span class="text-[var(--ink-3)]">→</span>
              <span class="mono px-1.5 py-0.5 rounded-md bg-[var(--accent-soft)] border border-[var(--border)] text-[var(--accent-text)]">
                {{ dataUpdateNotice.remote_version || "远程版本" }}
              </span>
              <span
                v-if="dataUpdateNotice.estimated_download_bytes"
                class="text-[var(--ink-3)] ml-auto"
              >
                预计下载 {{ formatBytes(dataUpdateNotice.estimated_download_bytes) }}
              </span>
            </div>
            <div class="text-xs font-medium text-[var(--ink)]">
              {{ dataHeadline }}
            </div>
            <label
              class="inline-flex items-center gap-2 text-xs font-medium text-[var(--ink)] cursor-pointer"
              :class="applying || pollActive || successDone ? 'opacity-60 cursor-not-allowed' : ''"
            >
              <input
                v-model="includeDataUpdate"
                type="checkbox"
                class="w-4 h-4 accent-[var(--accent)] shrink-0"
                :disabled="applying || pollActive || successDone"
              />
              同时热更新游戏数据
            </label>
            <div v-if="dataUpdateNotice.changelog_markdown" class="space-y-2">
              <button
                type="button"
                class="inline-flex items-center gap-1 text-[11px] font-medium text-[var(--accent-text)] hover:underline cursor-pointer"
                @click="changelogOpen = !changelogOpen"
              >
                <component :is="changelogOpen ? ChevronDown : ChevronRight" class="w-3.5 h-3.5" />
                {{ changelogOpen ? "收起数据变更说明" : "查看数据变更说明" }}
              </button>
              <pre
                v-if="changelogOpen"
                class="mono text-[11px] leading-relaxed text-[var(--ink-2)] bg-[var(--bg-surface)] border border-[var(--border)] rounded-lg p-3 max-h-56 overflow-auto whitespace-pre-wrap break-words"
              >{{ dataUpdateNotice.changelog_markdown }}</pre>
            </div>
          </div>

          <div v-else class="space-y-2 text-[11px] text-[var(--ink-2)]">
            <div class="flex flex-wrap items-center gap-2">
              <span class="text-[var(--ok)] font-medium">游戏数据已是最新</span>
              <span
                v-if="dataUpdateNotice.remote_version || dataUpdateNotice.current_version"
                class="mono px-1.5 py-0.5 rounded-md bg-[var(--bg-surface)] border border-[var(--border)] text-[var(--ink-2)]"
              >
                {{ dataUpdateNotice.remote_version || dataUpdateNotice.current_version }}
              </span>
            </div>
            <div v-if="dataUpdateNotice.headline || dataUpdateNotice.changelog_markdown" class="space-y-2">
              <div v-if="dataUpdateNotice.headline" class="font-medium text-[var(--ink)]">
                {{ dataUpdateNotice.headline }}
              </div>
              <button
                v-if="dataUpdateNotice.changelog_markdown"
                type="button"
                class="inline-flex items-center gap-1 text-[11px] font-medium text-[var(--accent-text)] hover:underline cursor-pointer"
                @click="changelogOpen = !changelogOpen"
              >
                <component :is="changelogOpen ? ChevronDown : ChevronRight" class="w-3.5 h-3.5" />
                {{ changelogOpen ? "收起数据变更说明" : "查看数据变更说明" }}
              </button>
              <pre
                v-if="changelogOpen && dataUpdateNotice.changelog_markdown"
                class="mono text-[11px] leading-relaxed text-[var(--ink-2)] bg-[var(--bg-surface)] border border-[var(--border)] rounded-lg p-3 max-h-56 overflow-auto whitespace-pre-wrap break-words"
              >{{ dataUpdateNotice.changelog_markdown }}</pre>
            </div>
          </div>
        </template>
        <div
          v-else
          class="rounded-lg bg-[var(--bg-surface)] border border-[var(--border)] px-3 py-2.5 text-[11px] text-[var(--ink-3)]"
        >
          正在读取游戏数据更新状态...
        </div>

        <div
          v-if="dataJob && (dataJob.state === 'running' || runPhase === 'data')"
          class="rounded-lg bg-[var(--accent-soft)] border border-[var(--border)] px-3 py-2.5 text-[11px] text-[var(--accent-text)] space-y-1"
        >
          <div class="flex flex-wrap items-center gap-2 font-medium">
            <Loader2 v-if="dataJob.state === 'running'" class="w-3.5 h-3.5 animate-spin shrink-0" />
            <CheckCircle2 v-else-if="dataJob.state === 'done'" class="w-3.5 h-3.5 shrink-0" />
            <span>{{ dataStageLabel(dataJob) }}</span>
            <span v-if="dataJob.to_download > 0" class="ml-auto">
              {{ dataJob.downloaded }}/{{ dataJob.to_download }} · {{ formatBytes(dataJob.bytes_downloaded) }}
            </span>
          </div>
          <div v-if="dataJob.message" class="text-[var(--ink-2)] break-words">
            {{ dataJob.message }}
          </div>
        </div>
      </section>

      <section class="space-y-2.5">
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
            <div class="flex flex-col sm:flex-row sm:items-center sm:justify-between gap-2">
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
                    <span class="text-sm font-semibold text-[var(--ink)] whitespace-nowrap">
                      {{ n.name }}
                    </span>
                    <span
                      class="px-1.5 py-0.5 rounded-md text-[10px] font-medium border whitespace-nowrap"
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
                    <template v-if="isNodeUpToDate(n)">
                      <span>{{ formatDisplayVersion(n.display_version || n.current_version) }}</span>
                      <span class="font-sans text-[var(--ok)] ml-1.5">已是最新</span>
                    </template>
                    <template v-else>
                      {{ formatDisplayVersion(n.current_version) || "未知版本" }}
                      <span class="font-sans text-[var(--ink-3)]">→</span>
                      {{ formatDisplayVersion(targetVersion) || "目标版本" }}
                    </template>
                  </div>
                </div>
              </label>

              <div class="shrink-0 pl-6 sm:pl-0">
                <span
                  v-if="!n.online"
                  class="inline-block rounded-md px-2 py-0.5 text-[11px] font-medium bg-[var(--bg-subtle)] text-[var(--ink-3)] border border-[var(--border)] whitespace-nowrap"
                >
                  节点离线
                </span>
                <span
                  v-else-if="isNodeUpToDate(n) && forceMode && n.force_upgrade_capable"
                  class="inline-block rounded-md px-2 py-0.5 text-[11px] font-medium bg-[var(--warn-soft)] text-[var(--warn)] border border-[var(--border)] whitespace-nowrap"
                >
                  可强制重装
                </span>
                <span
                  v-else-if="n.upgrade_capable"
                  class="inline-block rounded-md px-2 py-0.5 text-[11px] font-medium bg-[var(--ok-soft)] text-[var(--ok)] border border-[var(--border)] whitespace-nowrap"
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
              v-if="isForceUnsupported(n)"
              class="mt-2 pl-6 text-[11px] font-medium text-[var(--warn)]"
            >
              需先升级到 0.8 Beta 才支持强制重装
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

            <div class="mt-2 pl-6 space-y-2">
              <div class="flex flex-wrap items-center gap-2">
                <button
                  type="button"
                  class="btn btn-ghost btn-sm"
                  @click="toggleNodeLog(n.id)"
                >
                  <Terminal class="w-3.5 h-3.5" />
                  {{ logsOpenById[n.id] ? "收起日志" : "查看日志" }}
                </button>
                <button
                  v-if="logsOpenById[n.id]"
                  type="button"
                  class="btn btn-ghost btn-sm"
                  :disabled="logsLoadingById[n.id]"
                  @click="loadNodeLog(n.id)"
                >
                  <RefreshCw
                    class="w-3.5 h-3.5"
                    :class="logsLoadingById[n.id] ? 'animate-spin' : ''"
                  />
                  刷新日志
                </button>
                <span
                  v-if="logsOpenById[n.id] && logsUpdatedById[n.id]"
                  class="text-[10px] text-[var(--ink-3)]"
                >
                  更新于 {{ logsUpdatedById[n.id] }}
                </span>
              </div>
              <div
                v-if="logsOpenById[n.id]"
                class="rounded-lg bg-[var(--bg-surface)] border border-[var(--border)] p-2.5"
              >
                <div
                  v-if="logsLoadingById[n.id]"
                  class="flex items-center gap-1.5 text-[11px] text-[var(--ink-3)]"
                >
                  <Loader2 class="w-3.5 h-3.5 animate-spin" />
                  正在读取升级日志...
                </div>
                <div
                  v-else-if="logsErrorById[n.id]"
                  class="text-[11px] text-[var(--danger)] break-words"
                >
                  {{ logsErrorById[n.id] }}
                </div>
                <pre
                  v-else
                  class="mono text-[10px] leading-relaxed text-[var(--ink-2)] max-h-48 overflow-auto whitespace-pre-wrap break-words"
                >{{ logsExistsById[n.id] === false || !logsTextById[n.id] ? "暂无升级日志" : logsTextById[n.id] }}</pre>
              </div>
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
              class="space-y-1.5"
            >
              <div class="flex flex-wrap items-center gap-2">
                <span class="font-medium text-[var(--ink)]">{{ n.name }}</span>
                <span
                  class="px-1.5 py-0.5 rounded-md bg-[var(--accent-soft)] text-[var(--accent-text)] font-medium"
                >
                  随主控机一并升级
                </span>
                <span class="font-mono text-[var(--ink-3)]">
                  {{ n.current_version || "未知版本" }}
                </span>
                <button
                  type="button"
                  class="btn btn-ghost btn-sm ml-auto"
                  @click="toggleNodeLog(n.id)"
                >
                  <Terminal class="w-3 h-3" />
                  {{ logsOpenById[n.id] ? "收起日志" : "查看日志" }}
                </button>
              </div>
              <div
                v-if="logsOpenById[n.id]"
                class="rounded-lg bg-[var(--bg-subtle)] border border-[var(--border)] p-2.5"
              >
                <div class="flex items-center gap-2 mb-1.5">
                  <button
                    type="button"
                    class="btn btn-ghost btn-sm"
                    :disabled="logsLoadingById[n.id]"
                    @click="loadNodeLog(n.id)"
                  >
                    <RefreshCw
                      class="w-3 h-3"
                      :class="logsLoadingById[n.id] ? 'animate-spin' : ''"
                    />
                    刷新日志
                  </button>
                  <span
                    v-if="logsUpdatedById[n.id]"
                    class="text-[10px] text-[var(--ink-3)]"
                  >
                    更新于 {{ logsUpdatedById[n.id] }}
                  </span>
                </div>
                <div
                  v-if="logsLoadingById[n.id]"
                  class="flex items-center gap-1.5 text-[11px] text-[var(--ink-3)]"
                >
                  <Loader2 class="w-3.5 h-3.5 animate-spin" />
                  正在读取升级日志...
                </div>
                <div
                  v-else-if="logsErrorById[n.id]"
                  class="text-[11px] text-[var(--danger)] break-words"
                >
                  {{ logsErrorById[n.id] }}
                </div>
                <pre
                  v-else
                  class="mono text-[10px] leading-relaxed text-[var(--ink-2)] max-h-48 overflow-auto whitespace-pre-wrap break-words"
                >{{ logsExistsById[n.id] === false || !logsTextById[n.id] ? "暂无升级日志" : logsTextById[n.id] }}</pre>
              </div>
            </div>
          </div>

          <div
            v-if="!selectableNodes.length && !sameHostAgents.length"
            class="rounded-xl border border-[var(--border)] bg-[var(--bg-subtle)] px-3.5 py-6 text-center text-xs text-[var(--ink-3)]"
          >
            未发现可管理的节点
          </div>
        </template>
      </section>

      <section class="rounded-xl border border-[var(--border)] bg-[var(--bg-subtle)]">
        <button
          type="button"
          class="w-full px-3.5 py-2.5 flex items-center justify-between gap-2 text-left cursor-pointer"
          @click="advancedOpen = !advancedOpen"
        >
          <span class="flex items-center gap-2 text-xs font-semibold text-[var(--ink)]">
            <ShieldCheck class="w-4 h-4 text-[var(--ink-3)]" />
            高级选项：强制重装 / 修复当前版本
          </span>
          <component
            :is="advancedOpen ? ChevronDown : ChevronRight"
            class="w-4 h-4 text-[var(--ink-3)] shrink-0"
          />
        </button>
        <div
          v-if="advancedOpen"
          class="px-3.5 pb-3.5 pt-3 border-t border-[var(--border)] space-y-2.5"
        >
          <div class="flex items-start justify-between gap-3">
            <div class="min-w-0 space-y-1">
              <div class="text-xs font-medium text-[var(--ink)]">强制重装模式</div>
              <p class="text-[11px] leading-relaxed text-[var(--ink-3)]">
                开启后允许勾选“已是最新”的在线节点；仅对支持强制重装的节点生效。
              </p>
            </div>
            <button
              type="button"
              role="switch"
              :aria-checked="forceMode"
              :disabled="applying || pollActive || successDone"
              class="relative inline-flex h-5 w-9 shrink-0 items-center rounded-full border border-[var(--border)] transition-colors cursor-pointer disabled:opacity-50"
              :class="forceMode ? 'bg-[var(--accent)]' : 'bg-[var(--bg-surface)]'"
              @click="forceMode = !forceMode"
            >
              <span
                class="inline-block h-3.5 w-3.5 rounded-full bg-white shadow transition-transform"
                :class="forceMode ? 'translate-x-[18px]' : 'translate-x-[3px]'"
              ></span>
            </button>
          </div>
          <p
            v-if="forceMode"
            class="rounded-lg bg-[var(--warn-soft)] px-3 py-2 text-[11px] leading-relaxed text-[var(--warn)]"
          >
            强制重装只对支持该能力的节点生效。需先升级到 0.8 Beta 才支持强制重装；关闭后将自动取消勾选已是最新的节点。
          </p>
        </div>
      </section>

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
        <Loader2
          v-if="applying || pollActive"
          class="w-4 h-4 animate-spin shrink-0 mt-0.5"
        />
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
            可点开节点“查看日志”排查，或关闭弹窗稍后刷新页面查看版本。
          </template>
          <template v-else-if="successDone">
            更新已完成，可关闭弹窗。
          </template>
          <template
            v-else-if="allUpToDate && selectedIds.length === 0 && !pendingDataUpdate && !successDone"
          >
            所有在线节点均已是最新版本，无需重复升级。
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
