<script setup lang="ts">
import { computed, onMounted, onUnmounted, reactive, ref, watch } from "vue";
import {
  Activity,
  AlertTriangle,
  Camera,
  CheckCircle2,
  CloudDownload,
  Edit2,
  History,
  Plus,
  RefreshCw,
  RotateCcw,
  ScrollText,
  Shield,
  Terminal,
  Trash2,
  Users,
} from "lucide-vue-next";
import { api } from "../api";
import { useAppState } from "../composables/useAppState";
import { formatBytes } from "../model";
import { formatPollIntervalLabel } from "../utils/dataUpdateNotice";
import { formatDisplayVersion } from "../utils/uiFreshness";
import BackupManagerModal from "../components/BackupManagerModal.vue";
import type {
  AuditLogItem,
  ConfigSnapshotItem,
  DataSyncCheckResponse,
  DataSyncJobStatus,
  PermKey,
  RconHistoryItem,
  RoleKey,
  TrafficSnapshot,
  UserInfo,
} from "../types";

const {
  rooms,
  roomDisplayName,
  roleLabels,
  permLabels,
  roleDefaults,
  toast,
  confirmDialog,
  askConfirm,
  adminSubTab,
  dataUpdateNotice,
  dataSyncBannerJob,
  dataUpdatePollSecs,
  refreshDataUpdateNotice,
  serverVersion,
  isSuperAdmin,
  appUpdateNotice,
  appUpdatePollSecs,
  refreshAppUpdateNotice,
  openAppUpgradeModal,
} = useAppState();

// 游戏数据增量热更（只读检查补丁差异 + 后台并发 SHA-256 增量拉取与实时进度续接）
const syncFeedUrl = ref("");
const syncChecking = ref(false);
const syncPulling = ref(false);
const syncCheckResult = ref<DataSyncCheckResponse | null>(null);
const syncPullResult = ref<string>("");
const syncPullError = ref<string>("");
const syncJob = ref<DataSyncJobStatus | null>(null);
const syncNoticeExpanded = ref(false);
let syncPollTimer: number | null = null;
const appUpdating = ref(false);
const appReleaseExpanded = ref(false);

const appUpdateIntervalLabel = computed(() => {
  const secs = appUpdatePollSecs.value;
  if (secs > 0 && secs % 3600 === 0) {
    return `每 ${secs / 3600} 小时自动检查一次`;
  }
  return formatPollIntervalLabel(secs);
});

async function checkAppUpdateNow() {
  appUpdating.value = true;
  try {
    await refreshAppUpdateNotice(true);
    const n = appUpdateNotice.value;
    if (n?.error) {
      toast(`检查程序更新失败：${n.error}`, "error");
    } else if (n?.has_update) {
      toast(`发现控制台新版本 ${n.latest_version}`, "info");
    } else {
      toast("当前已是最新版", "success");
    }
  } finally {
    appUpdating.value = false;
  }
}

async function copyAppUpgradeCommand() {
  const cmd = appUpdateNotice.value?.upgrade_command || "";
  if (!cmd) return;
  try {
    if (navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(cmd);
    } else {
      const ta = document.createElement("textarea");
      ta.value = cmd;
      ta.style.position = "fixed";
      ta.style.opacity = "0";
      document.body.appendChild(ta);
      ta.select();
      document.execCommand("copy");
      document.body.removeChild(ta);
    }
    toast("升级命令已复制，可在服务器终端粘贴执行", "success");
  } catch {
    toast("复制失败，请手动选择命令文本复制", "error");
  }
}

const syncProgressPct = computed(() => {
  const j = syncJob.value;
  if (!j || j.state === "idle") return 0;
  if (j.state === "done") return 100;
  if (j.stage === "checking") return 5;
  if (j.stage === "committing") return 98;
  if (j.stage === "downloading") {
    if (j.to_download <= 0) return 95;
    return Math.min(96, Math.max(6, Math.round((j.downloaded / j.to_download) * 90 + 6)));
  }
  return 0;
});

function stopSyncPolling() {
  if (syncPollTimer !== null) {
    window.clearInterval(syncPollTimer);
    syncPollTimer = null;
  }
}

function startSyncPolling() {
  if (syncPollTimer !== null) return;
  syncPollTimer = window.setInterval(() => {
    refreshSyncStatus(true);
  }, 1000);
}

function formatSyncDoneText(j: DataSyncJobStatus): string {
  const r = j.result;
  const ver = r?.data_version || j.remote_version || "最新版";
  const dl = r?.downloaded ?? j.downloaded ?? 0;
  const skip = r?.skipped_unchanged ?? j.skipped_unchanged ?? 0;
  const pushed = r?.meta_push?.ok_count;
  const pushTxt = pushed != null ? ` · 热推节点 ${pushed} 台` : "";
  return `已切换至 ${ver} · 增量下载 ${dl} 项 · 跳过未变 ${skip} 项${pushTxt}`;
}

function fmtCheckedAt(v?: string | null) {
  if (!v) return "尚未检查";
  const d = new Date(v);
  return Number.isNaN(d.getTime()) ? v : d.toLocaleString("zh-CN");
}

async function refreshSyncStatus(fromPoll = false) {
  try {
    const res = await api.getDataSyncStatus();
    if (!res?.ok || !res.job) return;
    const prevState = syncJob.value?.state;
    const job = res.job;
    syncJob.value = job;
    dataSyncBannerJob.value = job;

    if (job.state === "running") {
      syncPulling.value = true;
      syncPullError.value = "";
      startSyncPolling();
      return;
    }

    syncPulling.value = false;
    stopSyncPolling();

    if (job.state === "done") {
      syncPullError.value = "";
      syncPullResult.value = formatSyncDoneText(job);
      if (fromPoll && prevState === "running") {
        toast("游戏数据增量热更完成！", "success");
        await checkDataPatch();
      }
      await refreshDataUpdateNotice(false);
    } else if (job.state === "error") {
      syncPullResult.value = "";
      syncPullError.value = job.error || job.message || "增量热更失败";
      if (fromPoll && prevState === "running") {
        toast(syncPullError.value, "error");
      }
    }
  } catch {
    // 轮询偶发网络抖动不打断状态，下一秒自动重试
  }
}

async function checkDataPatch() {
  syncChecking.value = true;
  try {
    syncCheckResult.value = await api.checkDataSync(syncFeedUrl.value.trim() || undefined);
    if (syncCheckResult.value.up_to_date) {
      toast(`当前已是最新版本 ${syncCheckResult.value.current_version}`, "info");
    } else {
      toast(
        `检测到新补丁 ${syncCheckResult.value.remote_version}（变动 ${syncCheckResult.value.changed_files} 项，跳过 ${syncCheckResult.value.unchanged_files} 项）`,
        "info"
      );
    }
  } catch (e: any) {
    toast(e?.message || "只读检查补丁失败", "error");
  } finally {
    syncChecking.value = false;
    await refreshDataUpdateNotice(false);
  }
}

async function pullDataPatch() {
  if (
    !(await askConfirm({
      title: "一键 SHA-256 增量热更",
      message: "将在后台 16 并发仅下载 SHA-256 有变化的游戏元数据与图片资源，校验后原子切换并自动热推到所有在线节点（刷新页面不中断、绝不重启游戏容器）。确认执行？",
      confirmText: "开始增量热更",
    }))
  ) {
    return;
  }
  syncPulling.value = true;
  syncPullResult.value = "";
  syncPullError.value = "";
  try {
    const res = await api.pullDataSync(syncFeedUrl.value.trim() || undefined);
    if (res.job) {
      syncJob.value = res.job;
      dataSyncBannerJob.value = res.job;
    }
    toast(
      res.already_running ? "后台已有热更任务正在进行，已为你同步实时进度" : "已启动后台并发热更任务，请留意实时进度",
      "info"
    );
    startSyncPolling();
    await refreshSyncStatus(true);
  } catch (e: any) {
    syncPulling.value = false;
    syncPullError.value = e?.message || "启动增量热更失败";
    toast(syncPullError.value, "error");
  }
}

const users = ref<UserInfo[]>([]);
const userModalOpen = ref(false);
const userSaving = ref(false);
const editingUsername = ref<string | null>(null);
const form = reactive({
  username: "",
  display_name: "",
  password: "",
  role: "moderator" as RoleKey,
  permissions: [] as PermKey[],
  allRooms: true,
  selectedRooms: [] as string[],
  enabled: true,
});

const logMode = ref<"audit" | "rcon">("rcon");
const filterUser = ref("");
const filterRoom = ref("");
const filterSource = ref("");
const auditItems = ref<AuditLogItem[]>([]);
const rconItems = ref<RconHistoryItem[]>([]);
const traffic = ref<TrafficSnapshot | null>(null);
const observability = ref<import("../types").ObservabilitySnapshot | null>(null);
const registryStatus = ref<import("../types").RegistryStatus | null>(null);
const registryAliasInput = ref("");
const registrySaving = ref(false);

async function loadRegistryStatus() {
  try {
    const res = await api.adminRegistry();
    registryStatus.value = res.registry;
    registryAliasInput.value = res.registry.site_alias || "";
  } catch {
    // 非超管或暂不可达时静默
  }
}

async function saveRegistryConfig(nextEnabled?: boolean) {
  if (!registryStatus.value) return;
  registrySaving.value = true;
  try {
    const res = await api.updateAdminRegistry({
      enabled: nextEnabled ?? registryStatus.value.enabled,
      site_alias: registryAliasInput.value.trim(),
    });
    registryStatus.value = res.registry;
    registryAliasInput.value = res.registry.site_alias || "";
    toast(
      res.registry.enabled ? "已开启并保存公益社区玩家速查库配置" : "已关闭公益社区玩家速查库（零外网请求）",
      "success"
    );
  } catch (e: any) {
    toast(e?.message || "保存公益速查库配置失败", "error");
  } finally {
    registrySaving.value = false;
  }
}

// 配置快照与回滚（禁限黑名单 / 地图轮换池 / 账号权限 / 永久配置 variables.ini / 封禁名单）
const snapshots = ref<ConfigSnapshotItem[]>([]);
const snapFilterScope = ref<"" | "guard" | "rotation" | "users" | "variables" | "bans">("");
const snapCreateScope = ref<"guard" | "rotation" | "users" | "variables" | "bans">("guard");
const snapCreateRoom = ref("");
const snapCreateLabel = ref("");
const snapBusy = ref(false);
const rollbackBusyId = ref<number | null>(null);
const deleteBusyId = ref<number | null>(null);
const backupModalOpen = ref(false);
const backupRoomId = ref("");

const SNAP_SCOPE_LABELS: Record<string, string> = {
  guard: "卡组禁限",
  rotation: "地图轮换池",
  users: "账号权限",
  variables: "永久配置 (variables.ini)",
  bans: "封禁名单",
};

async function loadSnapshots() {
  try {
    const res = await api.listSnapshots({
      scope: snapFilterScope.value || undefined,
      limit: 60,
    });
    snapshots.value = res.items || [];
    if (!snapCreateRoom.value && rooms.value.length) {
      snapCreateRoom.value = rooms.value[0].id;
    }
  } catch (e: any) {
    toast(e?.message || "读取配置快照失败", "error");
  }
}

async function createManualSnapshot() {
  const sc = snapCreateScope.value;
  const rm = sc === "users" ? "" : snapCreateRoom.value || rooms.value[0]?.id || "";
  if (sc !== "users" && !rm) {
    toast("请先选择要拍快照的房间", "error");
    return;
  }
  snapBusy.value = true;
  try {
    const res = await api.createSnapshot({
      scope: sc,
      room: rm || undefined,
      label: snapCreateLabel.value.trim() || "手动命名快照",
    });
    snapCreateLabel.value = "";
    const sumHint = res.snapshot.summary ? `（${res.snapshot.summary}）` : "";
    toast(`已创建快照 #${res.snapshot.id}${sumHint}`, "success");
    await loadSnapshots();
  } catch (e: any) {
    toast(e?.message || "创建快照失败", "error");
  } finally {
    snapBusy.value = false;
  }
}

async function doRollbackSnapshot(s: ConfigSnapshotItem) {
  const scopeText = SNAP_SCOPE_LABELS[s.scope] || s.scope;
  const roomHint = s.room ? `房间「${roomDisplayName(s.room)}」的` : "";
  const extra =
    s.scope === "guard"
      ? "\n回滚后会自动复扫该房在线玩家卡组。"
      : s.scope === "rotation"
      ? "\n回滚后需重启房间生效（绝不改动 variables.ini）。"
      : s.scope === "variables"
      ? "\n仅写回 variables.ini，不自动重启房间；重启房间后生效。"
      : s.scope === "bans"
      ? "\n仅写回 banned_clients.ini，不自动重启房间；请等待房间重载或手动重载封禁名单。"
      : "\n回滚将恢复账号权限与启停状态（保留密码哈希，且不会锁定您当前超管账号）。";
  const sumText = s.summary ? `（${s.summary}）` : "";
  if (
    !(await askConfirm({
      title: `回滚配置快照 #${s.id}`,
      message: `确定将${roomHint}「${scopeText}」回滚至快照「${s.label || "自动快照"}」${sumText}吗？\n系统会在回滚前先自动备份当前配置。${extra}`,
      confirmText: "确认一键回滚",
      danger: true,
    }))
  ) {
    return;
  }
  rollbackBusyId.value = s.id;
  try {
    await api.rollbackSnapshot(s.id);
    const doneHint =
      s.scope === "variables"
        ? `已将快照 #${s.id} 写回 variables.ini，重启房间后生效`
        : `已成功回滚至快照 #${s.id}（${scopeText}）`;
    toast(doneHint, "success");
    await loadSnapshots();
    if (s.scope === "users") await loadUsers();
  } catch (e: any) {
    toast(e?.message || "回滚失败", "error");
  } finally {
    rollbackBusyId.value = null;
  }
}

async function deleteSnapshot(s: ConfigSnapshotItem) {
  const scopeText = SNAP_SCOPE_LABELS[s.scope] || s.scope;
  const sumText = s.summary ? `（${s.summary}）` : "";
  if (
    !(await askConfirm({
      title: `删除配置快照 #${s.id}`,
      message: `确定删除「${scopeText}」快照「${s.label || "自动快照"}」${sumText}吗？删除后无法恢复。`,
      confirmText: "删除快照",
      danger: true,
    }))
  ) {
    return;
  }
  deleteBusyId.value = s.id;
  try {
    await api.deleteSnapshot(s.id);
    toast(`已删除配置快照 #${s.id}`, "success");
    await loadSnapshots();
  } catch (e: any) {
    toast(e?.message || "删除快照失败", "error");
  } finally {
    deleteBusyId.value = null;
  }
}

function openBackupManager() {
  const rid = snapCreateRoom.value || rooms.value[0]?.id || "";
  if (!rid) {
    toast("请先选择要查看硬盘备份的房间", "error");
    return;
  }
  backupRoomId.value = rid;
  backupModalOpen.value = true;
}

const ALL_PERMS: PermKey[] = [
  "view",
  "moderate",
  "ban",
  "room_ops",
  "guard",
  "deck_edit",
  "rcon",
  "config_edit",
];
const ALL_ROLES: RoleKey[] = ["superadmin", "admin", "moderator", "viewer"];

async function loadUsers() {
  try {
    const res = await api.listUsers();
    users.value = res.users || [];
  } catch (e: any) {
    toast(e?.message || "读取账号列表失败", "error");
  }
}

async function loadLogs() {
  try {
    if (logMode.value === "audit") {
      const res = await api.auditLogs({
        username: filterUser.value.trim() || undefined,
        room: filterRoom.value.trim() || undefined,
        limit: 100,
      });
      auditItems.value = res.items || [];
    } else {
      const res = await api.rconHistory({
        username: filterUser.value.trim() || undefined,
        room: filterRoom.value.trim() || undefined,
        source: filterSource.value.trim() || undefined,
        limit: 100,
      });
      rconItems.value = res.items || [];
    }
  } catch (e: any) {
    toast(e?.message || "读取审计记录失败", "error");
  }
}

async function loadTraffic() {
  try {
    const res = await api.traffic();
    traffic.value = res.traffic;
    observability.value = res.observability ?? null;
  } catch (e: any) {
    toast(e?.message || "读取流量统计失败", "error");
  }
}

function openCreateUser() {
  editingUsername.value = null;
  form.username = "";
  form.display_name = "";
  form.password = "";
  form.role = "moderator";
  form.permissions = [...(roleDefaults.value.moderator || ["view", "moderate", "guard"])];
  form.allRooms = true;
  form.selectedRooms = [];
  form.enabled = true;
  userModalOpen.value = true;
}

function openEditUser(u: UserInfo) {
  editingUsername.value = u.username;
  form.username = u.username;
  form.display_name = u.display_name || "";
  form.password = "";
  form.role = u.role;
  form.permissions = [...(u.permissions || [])];
  form.allRooms = (u.allowed_rooms || []).includes("*");
  form.selectedRooms = form.allRooms ? [] : [...(u.allowed_rooms || [])];
  form.enabled = Boolean(u.enabled);
  userModalOpen.value = true;
}

function onRoleChange() {
  if (!editingUsername.value) {
    form.permissions = [...(roleDefaults.value[form.role] || ["view"])];
  }
}

function togglePerm(p: PermKey) {
  if (form.permissions.includes(p)) {
    form.permissions = form.permissions.filter((x) => x !== p);
  } else {
    form.permissions = [...form.permissions, p];
  }
}

function toggleRoomScope(c: string) {
  if (form.selectedRooms.includes(c)) {
    form.selectedRooms = form.selectedRooms.filter((x) => x !== c);
  } else {
    form.selectedRooms = [...form.selectedRooms, c];
  }
}

async function saveUser() {
  if (userSaving.value) return;
  userSaving.value = true;
  const allowed_rooms = form.allRooms ? ["*"] : form.selectedRooms;
  try {
    if (!editingUsername.value) {
      await api.createUser({
        username: form.username.trim(),
        password: form.password,
        display_name: form.display_name.trim(),
        role: form.role,
        permissions: form.permissions,
        allowed_rooms,
        enabled: form.enabled,
      });
      toast(`已创建账号 ${form.username}`, "success");
    } else {
      const payload: any = {
        display_name: form.display_name.trim(),
        role: form.role,
        permissions: form.permissions,
        allowed_rooms,
        enabled: form.enabled,
      };
      if (form.password) payload.password = form.password;
      await api.updateUser(editingUsername.value, payload);
      toast(`已更新账号 ${editingUsername.value}`, "success");
    }
    userModalOpen.value = false;
    await loadUsers();
  } catch (e: any) {
    toast(e?.message || "保存账号失败", "error");
  } finally {
    userSaving.value = false;
  }
}

async function removeUser(username: string) {
  if (
    !(await askConfirm({
      title: "删除管理账号",
      message: `确定删除账号「${username}」吗？该账号的所有在线会话将立即吊销。`,
      confirmText: "删除账号",
      danger: true,
    }))
  ) {
    return;
  }
  try {
    await api.deleteUser(username);
    toast(`已删除账号 ${username}`, "success");
    await loadUsers();
  } catch (e: any) {
    toast(e?.message || "删除失败", "error");
  }
}

function fmtTs(ts: number) {
  if (!ts) return "-";
  return new Date(ts * 1000).toLocaleString("zh-CN");
}

function onKeydown(e: KeyboardEvent) {
  if (e.key === "Escape" && !confirmDialog.value && userModalOpen.value) {
    userModalOpen.value = false;
  }
}

watch(adminSubTab, (tab) => {
  if (tab === "sync") {
    void refreshSyncStatus();
    void refreshDataUpdateNotice(false);
    void loadRegistryStatus();
  }
});

watch(
  () => dataSyncBannerJob.value?.job_id,
  () => {
    if (dataSyncBannerJob.value?.state === "running") {
      syncJob.value = dataSyncBannerJob.value;
      syncPulling.value = true;
      startSyncPolling();
    }
  }
);

onMounted(() => {
  loadUsers();
  loadLogs();
  loadTraffic();
  refreshSyncStatus();
  refreshDataUpdateNotice(false);
  loadRegistryStatus();
  document.addEventListener("keydown", onKeydown);
});

onUnmounted(() => {
  stopSyncPolling();
  document.removeEventListener("keydown", onKeydown);
});
</script>

<template>
  <div class="space-y-5">
    <div class="flex flex-wrap items-center gap-2 border-b border-[var(--border)] pb-3.5">
      <div class="segmented-track inline-flex flex-wrap items-center gap-0.5 text-xs">
        <button
          type="button"
          class="segmented-item inline-flex items-center gap-1.5 px-3.5 py-2 text-xs font-medium cursor-pointer"
          :class="adminSubTab === 'users' ? 'segmented-item-active' : ''"
          @click="adminSubTab = 'users'; loadUsers()"
        >
          <Users class="w-3.5 h-3.5" />账号与细粒度权限
        </button>
        <button
          type="button"
          class="segmented-item inline-flex items-center gap-1.5 px-3.5 py-2 text-xs font-medium cursor-pointer"
          :class="adminSubTab === 'audit' ? 'segmented-item-active' : ''"
          @click="adminSubTab = 'audit'; loadLogs()"
        >
          <ScrollText class="w-3.5 h-3.5" />操作审计与 RCON 归属
        </button>
        <button
          type="button"
          class="segmented-item inline-flex items-center gap-1.5 px-3.5 py-2 text-xs font-medium cursor-pointer"
          :class="adminSubTab === 'snapshots' ? 'segmented-item-active' : ''"
          @click="adminSubTab = 'snapshots'; loadSnapshots()"
        >
          <History class="w-3.5 h-3.5" />配置快照与回滚
        </button>
        <button
          type="button"
          class="segmented-item inline-flex items-center gap-1.5 px-3.5 py-2 text-xs font-medium cursor-pointer"
          :class="adminSubTab === 'traffic' ? 'segmented-item-active' : ''"
          @click="adminSubTab = 'traffic'; loadTraffic()"
        >
          <Activity class="w-3.5 h-3.5" />VPS1 出站流量监控
        </button>
        <button
          type="button"
          class="segmented-item inline-flex items-center gap-1.5 px-3.5 py-2 text-xs font-medium cursor-pointer"
          :class="adminSubTab === 'sync' ? 'segmented-item-active' : ''"
          @click="adminSubTab = 'sync'; refreshSyncStatus()"
        >
          <CloudDownload class="w-3.5 h-3.5" />游戏数据增量热更
        </button>
      </div>
    </div>

    <div
      v-if="adminSubTab === 'users'"
      class="surface-card rounded-2xl overflow-hidden"
    >
      <div class="px-5 py-4 border-b border-[var(--border)] flex flex-wrap items-center justify-between gap-3">
        <div>
          <h2 class="text-sm font-semibold text-[var(--ink)]">管理员与访客子账号</h2>
          <p class="text-xs text-[var(--ink-2)] mt-0.5">支持 4 级现代风角色、8 项权限复选框及房间级隔离，禁用即刻吊销会话</p>
        </div>
        <button
          type="button"
          class="inline-flex items-center gap-1.5 rounded-lg bg-[var(--cta-bg)] hover:bg-[var(--cta-hover)] px-3.5 py-2 text-xs font-semibold text-[var(--cta-fg)] cursor-pointer transition"
          @click="openCreateUser"
        >
          <Plus class="w-3.5 h-3.5" />新建账号
        </button>
      </div>

      <div class="overflow-x-auto">
        <table class="w-full text-left text-xs">
          <thead class="bg-[var(--bg-subtle)] text-[var(--ink-2)] border-b border-[var(--border)]">
            <tr>
              <th class="px-5 py-3 font-medium">账号 / 昵称</th>
              <th class="px-4 py-3 font-medium">角色</th>
              <th class="px-4 py-3 font-medium">权限</th>
              <th class="px-4 py-3 font-medium">房间范围</th>
              <th class="px-4 py-3 font-medium">状态</th>
              <th class="px-5 py-3 font-medium text-right">操作</th>
            </tr>
          </thead>
          <tbody class="divide-y divide-[var(--border)]">
            <tr v-for="u in users" :key="u.username" class="hover:bg-[var(--bg-hover)] transition">
              <td class="px-5 py-3">
                <div class="font-medium text-sm text-[var(--ink)]">{{ u.display_name || u.username }}</div>
                <div class="font-mono text-[11px] text-[var(--ink-3)]">{{ u.username }}</div>
              </td>
              <td class="px-4 py-3">
                <span
                  class="inline-flex items-center gap-1 rounded-md px-2 py-0.5 text-[11px] font-medium border"
                  :class="
                    u.role === 'superadmin'
                      ? 'bg-[var(--warn-soft)] border-[var(--border)] text-[var(--warn)]'
                      : u.role === 'admin'
                      ? 'bg-[var(--nato-soft)] border-[var(--nato-border)] text-[var(--nato)]'
                      : 'bg-[var(--bg-subtle)] border-[var(--border)] text-[var(--ink-2)]'
                  "
                >
                  <Shield class="w-3 h-3" />
                  {{ roleLabels[u.role] || u.role }}
                </span>
              </td>
              <td class="px-4 py-3">
                <div class="flex flex-wrap gap-1 max-w-xs">
                  <span
                    v-for="p in u.permissions"
                    :key="p"
                    class="px-1.5 py-0.5 rounded bg-[var(--bg-subtle)] border border-[var(--border)] text-[10px] font-mono text-[var(--ink-2)]"
                  >
                    {{ p }}
                  </span>
                </div>
              </td>
              <td class="px-4 py-3 text-xs text-[var(--ink-2)]">
                <span v-if="u.allowed_rooms.includes('*')" class="font-medium text-[var(--ink)]">全部房间 (*)</span>
                <div v-else-if="u.allowed_rooms.length" class="flex flex-wrap gap-1 max-w-xs">
                  <span
                    v-for="c in u.allowed_rooms"
                    :key="c"
                    :title="c"
                    class="px-1.5 py-0.5 rounded bg-[var(--bg-subtle)] text-[11px] text-[var(--ink)]"
                  >
                    {{ roomDisplayName(c) }}
                  </span>
                </div>
                <span v-else class="text-[var(--ink-3)]">无</span>
              </td>
              <td class="px-4 py-3 font-medium">
                <span :class="u.enabled ? 'text-[var(--ok)]' : 'text-[var(--pact)]'">
                  {{ u.enabled ? "启用" : "已禁用" }}
                </span>
              </td>
              <td class="px-5 py-3 text-right space-x-2">
                <button
                  type="button"
                  class="inline-flex items-center gap-1 rounded-lg border border-[var(--border)] bg-[var(--bg-surface)] hover:bg-[var(--bg-subtle)] px-2.5 py-1 text-xs text-[var(--ink)] cursor-pointer transition"
                  @click="openEditUser(u)"
                >
                  <Edit2 class="w-3 h-3" />编辑
                </button>
                <button
                  type="button"
                  class="inline-flex items-center gap-1 rounded-lg border border-[var(--pact-border)] bg-[var(--pact-soft)] hover:bg-[var(--pact)] hover:text-white px-2.5 py-1 text-xs text-[var(--pact)] cursor-pointer transition"
                  @click="removeUser(u.username)"
                >
                  <Trash2 class="w-3 h-3" />删除
                </button>
              </td>
            </tr>
          </tbody>
        </table>
      </div>
    </div>

    <div
      v-if="adminSubTab === 'audit'"
      class="surface-card rounded-2xl p-5 space-y-4"
    >
      <div class="flex flex-wrap items-center justify-between gap-3">
        <div class="segmented-track inline-flex items-center gap-0.5 text-xs">
          <button
            type="button"
            class="segmented-item px-3 py-1.5 cursor-pointer flex items-center gap-1.5"
            :class="logMode === 'rcon' ? 'segmented-item-active' : ''"
            @click="logMode = 'rcon'; loadLogs()"
          >
            <Terminal class="w-3.5 h-3.5" />RCON 指令归属专表
          </button>
          <button
            type="button"
            class="segmented-item px-3 py-1.5 cursor-pointer flex items-center gap-1.5"
            :class="logMode === 'audit' ? 'segmented-item-active' : ''"
            @click="logMode = 'audit'; loadLogs()"
          >
            <ScrollText class="w-3.5 h-3.5" />全量操作审计
          </button>
        </div>

        <div class="flex flex-wrap items-center gap-2 text-xs">
          <input
            v-model="filterUser"
            type="text"
            placeholder="操作账号"
            class="surface-control rounded-lg px-3 py-1.5 text-[var(--ink)] placeholder-[var(--ink-3)] w-32 focus:outline-none"
          />
          <select
            v-model="filterRoom"
            class="surface-control rounded-lg px-3 py-1.5 text-[var(--ink)] max-w-[180px] focus:outline-none"
          >
            <option value="">全部房间</option>
            <option v-for="r in rooms" :key="r.id" :value="r.id">
              {{ roomDisplayName(r.id) }}
            </option>
          </select>
          <input
            v-if="logMode === 'rcon'"
            v-model="filterSource"
            type="text"
            placeholder="来源(action/guard/deck_edit/console)"
            class="surface-control rounded-lg px-3 py-1.5 text-[var(--ink)] placeholder-[var(--ink-3)] w-52 focus:outline-none"
          />
          <button
            type="button"
            class="btn-tactile surface-control inline-flex items-center gap-1.5 rounded-lg hover:bg-[var(--bg-hover)] px-3 py-1.5 text-[var(--ink)] cursor-pointer"
            @click="loadLogs"
          >
            <RefreshCw class="w-3.5 h-3.5" />查询
          </button>
        </div>
      </div>

      <div class="overflow-x-auto max-h-[520px] border border-[var(--border)] rounded-xl">
        <table v-if="logMode === 'rcon'" class="w-full text-left text-xs">
          <thead class="bg-[var(--bg-subtle)] text-[var(--ink-2)] sticky top-0 border-b border-[var(--border)]">
            <tr>
              <th class="px-4 py-2.5 font-medium">时间</th>
              <th class="px-4 py-2.5 font-medium">操作人</th>
              <th class="px-4 py-2.5 font-medium">房间 / 来源</th>
              <th class="px-4 py-2.5 font-medium">下发 RCON 指令</th>
              <th class="px-4 py-2.5 font-medium">返回</th>
            </tr>
          </thead>
          <tbody class="divide-y divide-[var(--border)]">
            <tr v-for="row in rconItems" :key="row.id" class="hover:bg-[var(--bg-hover)]">
              <td class="px-4 py-2.5 font-mono text-[11px] text-[var(--ink-3)] whitespace-nowrap">{{ fmtTs(row.ts) }}</td>
              <td class="px-4 py-2.5">
                <span class="font-medium text-[var(--ink)]">{{ row.username }}</span>
                <span class="text-[11px] text-[var(--ink-3)] ml-1">{{ row.ip }}</span>
              </td>
              <td class="px-4 py-2.5 text-[11px]">
                <span class="text-[var(--ink)]" :title="row.room">{{ row.room ? roomDisplayName(row.room) : "-" }}</span>
                <span class="ml-1.5 px-1.5 py-0.5 rounded bg-[var(--bg-subtle)] font-mono text-[var(--ink-2)]">{{ row.source }}</span>
              </td>
              <td class="px-4 py-2.5 font-mono text-[11px] text-[var(--ink)] break-all max-w-md">{{ row.command }}</td>
              <td class="px-4 py-2.5 text-[11px] font-medium" :class="row.ok ? 'text-[var(--ok)]' : 'text-[var(--pact)]'">
                {{ row.reply || (row.ok ? "Ok" : "Error") }}
              </td>
            </tr>
          </tbody>
        </table>

        <table v-else class="w-full text-left text-xs">
          <thead class="bg-[var(--bg-subtle)] text-[var(--ink-2)] sticky top-0 border-b border-[var(--border)]">
            <tr>
              <th class="px-4 py-2.5 font-medium">时间</th>
              <th class="px-4 py-2.5 font-medium">操作人</th>
              <th class="px-4 py-2.5 font-medium">动作 / 房间</th>
              <th class="px-4 py-2.5 font-medium">目标 / 详情</th>
              <th class="px-4 py-2.5 font-medium">状态</th>
            </tr>
          </thead>
          <tbody class="divide-y divide-[var(--border)]">
            <tr v-for="row in auditItems" :key="row.id" class="hover:bg-[var(--bg-hover)]">
              <td class="px-4 py-2.5 font-mono text-[11px] text-[var(--ink-3)] whitespace-nowrap">{{ fmtTs(row.ts) }}</td>
              <td class="px-4 py-2.5 font-medium text-[var(--ink)]">{{ row.username }}</td>
              <td class="px-4 py-2.5 text-[11px] text-[var(--ink-2)]">
                <span class="font-mono">{{ row.action }}</span>
                <span> · </span>
                <span :title="row.room || ''">{{ row.room ? roomDisplayName(row.room) : "-" }}</span>
              </td>
              <td class="px-4 py-2.5 font-mono text-[11px] text-[var(--ink-2)] break-all max-w-md">
                {{ row.target ? `[${row.target}] ` : "" }}{{ row.detail }}
              </td>
              <td class="px-4 py-2.5 font-medium" :class="row.ok ? 'text-[var(--ok)]' : 'text-[var(--pact)]'">
                {{ row.ok ? "成功" : "失败" }}
              </td>
            </tr>
          </tbody>
        </table>
      </div>
    </div>

    <div v-if="adminSubTab === 'snapshots'" class="space-y-4">
      <!-- 手动拍快照栏 -->
      <div class="surface-card rounded-2xl p-4 sm:px-5 space-y-3">
        <div class="flex flex-wrap items-center justify-between gap-2">
          <div>
            <h2 class="text-sm font-semibold text-[var(--ink)]">配置快照与一键回滚</h2>
            <p class="text-xs text-[var(--ink-2)] mt-0.5">
              每次修改「卡组禁限 / 地图轮换池 / 账号权限 / 永久配置 (variables.ini) / 封禁名单」前都会自动留存快照（每类保留最近 30 份，自动留存 7 天，过期自动清理）；「永久配置」回滚仅写回 variables.ini，「封禁名单」回滚仅写回 banned_clients.ini，均不自动重启房间（其余快照也绝不触碰 variables.ini）。
            </p>
          </div>
          <div class="flex flex-wrap items-center gap-1.5">
            <button
              type="button"
              class="surface-control rounded-lg px-3 py-1.5 text-xs text-[var(--ink-2)] hover:text-[var(--ink)] inline-flex items-center gap-1.5 cursor-pointer"
              @click="openBackupManager"
            >
              <History class="w-3.5 h-3.5" />查看硬盘备份 (settings/backup)
            </button>
            <button
              type="button"
              class="surface-control rounded-lg px-3 py-1.5 text-xs text-[var(--ink-2)] hover:text-[var(--ink)] inline-flex items-center gap-1.5 cursor-pointer"
              @click="loadSnapshots"
            >
              <RefreshCw class="w-3.5 h-3.5" />刷新
            </button>
          </div>
        </div>

        <div class="flex flex-wrap items-center gap-2 text-xs">
          <select
            v-model="snapCreateScope"
            class="surface-control rounded-lg px-3 py-1.5 text-xs text-[var(--ink)]"
          >
            <option value="guard">卡组禁限黑名单</option>
            <option value="rotation">地图轮换池</option>
            <option value="variables">永久配置 (variables.ini)</option>
            <option value="bans">封禁名单 (banned_clients.ini)</option>
            <option value="users">账号权限配置</option>
          </select>

          <select
            v-if="snapCreateScope !== 'users'"
            v-model="snapCreateRoom"
            class="surface-control rounded-lg px-3 py-1.5 text-xs text-[var(--ink)] max-w-[240px]"
          >
            <option v-for="r in rooms" :key="r.id" :value="r.id">
              {{ roomDisplayName(r.id) }}
            </option>
          </select>

          <input
            v-model="snapCreateLabel"
            type="text"
            maxlength="60"
            placeholder="快照备注（如：周末赛事前基线）"
            class="surface-control flex-1 min-w-[180px] rounded-lg px-3 py-1.5 text-xs text-[var(--ink)] placeholder-[var(--ink-3)] focus:outline-none"
            @keyup.enter="createManualSnapshot"
          />

          <button
            type="button"
            :disabled="snapBusy"
            class="btn-tactile inline-flex items-center gap-1.5 rounded-lg bg-[var(--cta-bg)] hover:bg-[var(--cta-hover)] px-3.5 py-1.5 text-xs font-semibold text-[var(--cta-fg)] cursor-pointer disabled:opacity-50"
            @click="createManualSnapshot"
          >
            <Camera class="w-3.5 h-3.5" />
            <span>{{ snapBusy ? "保存中..." : "手动拍快照" }}</span>
          </button>
        </div>
      </div>

      <!-- 快照列表 -->
      <div class="surface-card rounded-2xl overflow-hidden">
        <div class="px-5 py-3 border-b border-[var(--border)] flex flex-wrap items-center justify-between gap-2">
          <div class="segmented-track inline-flex items-center gap-0.5 text-xs">
            <button
              v-for="opt in [
                { k: '', l: '全部' },
                { k: 'guard', l: '卡组禁限' },
                { k: 'rotation', l: '地图轮换池' },
                { k: 'variables', l: '永久配置 (variables.ini)' },
                { k: 'bans', l: '封禁名单' },
                { k: 'users', l: '账号权限' },
              ]"
              :key="opt.k"
              type="button"
              class="segmented-item px-3 py-1 text-xs cursor-pointer"
              :class="snapFilterScope === opt.k ? 'segmented-item-active' : ''"
              @click="snapFilterScope = opt.k as any; loadSnapshots()"
            >
              {{ opt.l }}
            </button>
          </div>
          <span class="text-xs text-[var(--ink-3)] font-mono">共 {{ snapshots.length }} 条</span>
        </div>

        <div class="overflow-x-auto">
          <table class="w-full text-left text-xs">
            <thead class="bg-[var(--bg-subtle)] text-[var(--ink-2)] border-b border-[var(--border)]">
              <tr>
                <th class="px-4 py-3 font-medium">时间</th>
                <th class="px-4 py-3 font-medium">类型 / 房间</th>
                <th class="px-4 py-3 font-medium">备注</th>
                <th class="px-4 py-3 font-medium">内容摘要</th>
                <th class="px-4 py-3 font-medium">来源</th>
                <th class="px-4 py-3 font-medium text-right">操作</th>
              </tr>
            </thead>
            <tbody class="divide-y divide-[var(--border)]">
              <tr v-for="s in snapshots" :key="s.id" class="hover:bg-[var(--bg-hover)] transition">
                <td class="px-4 py-2.5 font-mono text-[var(--ink-2)] whitespace-nowrap">{{ fmtTs(s.at) }}</td>
                <td class="px-4 py-2.5">
                  <div class="flex items-center gap-1.5 flex-wrap">
                    <span class="px-2 py-0.5 rounded bg-[var(--accent-soft)] text-[var(--accent-text)] font-medium">
                      {{ SNAP_SCOPE_LABELS[s.scope] || s.scope }}
                    </span>
                    <span v-if="s.room" class="text-[var(--ink)] font-medium" :title="s.room">
                      {{ roomDisplayName(s.room) }}
                    </span>
                    <span v-else class="text-[var(--ink-3)]">全服</span>
                  </div>
                </td>
                <td class="px-4 py-2.5 text-[var(--ink)]">{{ s.label || "-" }}</td>
                <td class="px-4 py-2.5 font-mono text-[var(--ink-2)]">{{ s.summary || "-" }}</td>
                <td class="px-4 py-2.5 text-[var(--ink-2)]">
                  <span>{{ s.created_by }}</span>
                  <span class="ml-1.5 text-[10px] px-1.5 py-0.5 rounded bg-[var(--bg-subtle)] text-[var(--ink-3)]">
                    {{ s.auto ? "自动" : "手动" }}
                  </span>
                </td>
                <td class="px-4 py-2.5 text-right">
                  <div class="inline-flex items-center justify-end gap-1.5">
                    <button
                      type="button"
                      :disabled="rollbackBusyId !== null || deleteBusyId !== null"
                      class="btn-tactile inline-flex items-center gap-1 rounded-lg bg-[var(--warn-soft)] hover:bg-[var(--cta-bg)] text-[var(--warn)] hover:text-[var(--cta-fg)] px-2.5 py-1 text-xs font-medium cursor-pointer transition disabled:opacity-50"
                      @click="doRollbackSnapshot(s)"
                    >
                      <RotateCcw class="w-3 h-3" :class="rollbackBusyId === s.id ? 'animate-spin' : ''" />
                      <span>回滚</span>
                    </button>
                    <button
                      type="button"
                      :disabled="rollbackBusyId !== null || deleteBusyId !== null"
                      class="btn-tactile inline-flex items-center gap-1 rounded-lg bg-[var(--pact-soft)] hover:bg-[var(--pact)] text-[var(--pact)] hover:text-white px-2.5 py-1 text-xs font-medium cursor-pointer transition disabled:opacity-50"
                      @click="deleteSnapshot(s)"
                    >
                      <Trash2 class="w-3 h-3" :class="deleteBusyId === s.id ? 'animate-pulse' : ''" />
                      <span>删除</span>
                    </button>
                  </div>
                </td>
              </tr>
              <tr v-if="!snapshots.length">
                <td colspan="6" class="px-4 py-10 text-center text-[var(--ink-3)]">
                  暂无配置快照（修改卡组禁限/轮换池/账号/永久配置/封禁名单时会自动保存，也可在上方手动拍快照）
                </td>
              </tr>
            </tbody>
          </table>
        </div>
      </div>
    </div>

    <div v-if="adminSubTab === 'traffic' && traffic" class="space-y-5">
      <div class="grid grid-cols-1 md:grid-cols-3 gap-4">
        <div class="surface-card rounded-2xl p-5">
          <div class="text-xs text-[var(--ink-2)]">今日出站流量</div>
          <div class="mt-2.5 text-2xl font-semibold font-mono text-[var(--ink)] tabular-nums">{{ formatBytes(traffic.today_bytes) }}</div>
        </div>
        <div class="surface-card rounded-2xl p-5">
          <div class="text-xs text-[var(--ink-2)]">本月累计（对比 {{ traffic.budget_gb }} GB 额度）</div>
          <div class="mt-2.5 flex items-baseline gap-2.5 tabular-nums font-mono">
            <span class="text-2xl font-semibold text-[var(--ink)]">{{ formatBytes(traffic.month_bytes) }}</span>
            <span class="text-xs text-[var(--ink-2)]">占比 {{ traffic.month_pct }}%</span>
          </div>
          <div class="mt-3 h-1.5 rounded-full bg-[var(--bg-subtle)] overflow-hidden">
            <div class="h-full bg-[var(--cta-bg)] rounded-full" :style="{ width: `${Math.min(100, Math.max(1, traffic.month_pct))}%` }" />
          </div>
        </div>
        <div class="surface-card rounded-2xl p-5">
          <div class="text-xs text-[var(--ink-2)]">本次启动总请求 / 出站</div>
          <div class="mt-2.5 text-xl font-semibold font-mono text-[var(--ink)] tabular-nums">
            {{ formatBytes(traffic.total_bytes) }}
            <span class="text-xs font-normal text-[var(--ink-2)]">({{ traffic.total_requests }} 次)</span>
          </div>
        </div>
      </div>

      <div v-if="observability" class="surface-card rounded-2xl p-5 space-y-3">
        <div class="flex flex-wrap items-center justify-between gap-2">
          <h3 class="text-sm font-semibold text-[var(--ink)]">API 延迟心率与错误率（近 {{ observability.sample_count }} 次）</h3>
          <span class="font-mono text-xs text-[var(--ink-2)]">
            P50 {{ observability.p50_ms }}ms · P95 {{ observability.p95_ms }}ms · P99 {{ observability.p99_ms }}ms · 5xx {{ observability.err_5xx_rate_pct }}%
          </span>
        </div>
      </div>

      <div class="grid grid-cols-1 md:grid-cols-2 gap-5">
        <div class="surface-card rounded-2xl p-5 space-y-2.5">
          <h3 class="text-sm font-semibold text-[var(--ink)]">按类型分布</h3>
          <div v-for="(val, cat) in traffic.by_category" :key="cat" class="flex justify-between text-xs py-1.5 border-b border-[var(--border)] last:border-0">
            <span class="font-mono text-[var(--ink-2)]">{{ cat }}</span>
            <span class="font-mono font-medium text-[var(--ink)] tabular-nums">{{ formatBytes(val) }}</span>
          </div>
        </div>
        <div class="surface-card rounded-2xl p-5 space-y-2.5">
          <h3 class="text-sm font-semibold text-[var(--ink)]">按账号消耗</h3>
          <div v-for="(stat, uname) in traffic.by_user" :key="uname" class="flex justify-between text-xs py-1.5 border-b border-[var(--border)] last:border-0">
            <span class="text-[var(--ink)] font-medium">{{ uname }}</span>
            <span class="font-mono text-[var(--ok)] tabular-nums">{{ formatBytes(stat.bytes) }} · {{ stat.requests }} 次</span>
          </div>
        </div>
      </div>
    </div>

    <div v-if="adminSubTab === 'sync'" class="space-y-4">
      <!-- 公益社区玩家速查库开关与隐私明示 -->
      <div v-if="registryStatus" class="surface-card rounded-2xl p-5 space-y-3.5">
        <div class="flex flex-wrap items-start justify-between gap-3">
          <div class="space-y-1">
            <div class="flex items-center gap-2 flex-wrap">
              <h2 class="text-sm font-semibold text-[var(--ink)]">公益社区玩家速查库（跨服 EugNet ↔ Steam64 对照）</h2>
              <span
                class="status-tag"
                :class="!registryStatus.enabled ? 'is-neutral' : registryStatus.degraded ? 'is-warn' : 'is-ok'"
              >
                {{
                  !registryStatus.enabled
                    ? "已关闭（0 外网请求）"
                    : registryStatus.degraded
                    ? "已降级（不影响本机）"
                    : "已开启 · 正常"
                }}
              </span>
            </div>
            <p class="text-xs text-[var(--ink-2)]">
              仅共享 5 项公开信息（EugNet ID、Steam64、玩家昵称、下方公开代号、最后出现时间），<strong>绝不上传玩家 IP、卡组码或私密房间名</strong>。每台服务器使用独立随机节点凭据，24 小时变更去重，可随时一键关闭。
            </p>
          </div>
          <button
            type="button"
            role="switch"
            :aria-checked="registryStatus.enabled"
            :disabled="registrySaving"
            class="switch-btn shrink-0"
            :class="registryStatus.enabled ? 'is-on' : ''"
            @click="saveRegistryConfig(!registryStatus.enabled)"
          >
            <span class="switch-thumb" />
          </button>
        </div>

        <div class="flex flex-wrap items-center gap-2.5 text-xs">
          <input
            v-model="registryAliasInput"
            type="text"
            maxlength="48"
            placeholder="公开站点代号（留空自动显示匿名代号，如 服主#a3f9，绝不上报真实房间名）"
            class="surface-control flex-1 min-w-[260px] rounded-xl px-3.5 py-2 text-xs text-[var(--ink)] placeholder-[var(--ink-3)] focus:outline-none"
          />
          <button
            type="button"
            :disabled="registrySaving"
            class="btn btn-primary"
            @click="saveRegistryConfig()"
          >
            {{ registrySaving ? "保存中..." : "保存公开代号" }}
          </button>
        </div>

        <div class="flex flex-wrap items-center gap-x-4 gap-y-1 text-[11px] font-mono text-[var(--ink-3)]">
          <span>当前对外代号：{{ registryStatus.effective_alias }}</span>
          <span>累计增量同步：{{ registryStatus.total_synced }} 条</span>
          <span v-if="registryStatus.last_sync_at">最近同步：{{ fmtTs(registryStatus.last_sync_at) }}</span>
          <span v-if="registryStatus.degraded && registryStatus.last_error" class="text-[var(--warn)]">
            降级原因：{{ registryStatus.last_error }}
          </span>
        </div>
      </div>

      <div class="surface-card rounded-2xl p-5 space-y-4">
        <div class="flex flex-wrap items-start justify-between gap-3">
          <div>
            <h2 class="text-sm font-semibold text-[var(--ink)]">游戏元数据与师徽/兵牌 SHA-256 增量热更</h2>
            <p class="text-xs text-[var(--ink-2)] mt-0.5">
              先点「只读检查更新补丁」比对本地与远端清单差异，再决定是否「一键增量热更」；未变动的文件直接跳过零下载，完成后自动热推到所有在线节点且不重启任何房间。
            </p>
          </div>
        </div>

        <div class="flex flex-wrap items-center gap-2.5 text-xs">
          <input
            v-model="syncFeedUrl"
            type="text"
            placeholder="留空使用默认订阅源（themosthated258-cmyk.github.io/warno-data/manifest.json），也可填自定义 HTTPS URL"
            class="surface-control flex-1 min-w-[260px] rounded-xl px-3.5 py-2 text-xs font-mono text-[var(--ink)] placeholder-[var(--ink-3)] focus:outline-none"
          />
          <button
            type="button"
            :disabled="syncChecking || syncPulling"
            class="btn-tactile surface-control inline-flex items-center gap-1.5 rounded-xl hover:bg-[var(--bg-hover)] px-4 py-2 text-xs font-medium text-[var(--ink)] cursor-pointer disabled:opacity-50"
            @click="checkDataPatch"
          >
            <RefreshCw class="w-3.5 h-3.5" :class="syncChecking ? 'animate-spin' : ''" />
            <span>{{ syncChecking ? "比对中..." : "只读检查更新补丁" }}</span>
          </button>
          <button
            type="button"
            :disabled="syncPulling || syncChecking"
            class="btn-tactile inline-flex items-center gap-1.5 rounded-xl bg-[var(--cta-bg)] hover:bg-[var(--cta-hover)] px-4 py-2 text-xs font-semibold text-[var(--cta-fg)] cursor-pointer disabled:opacity-50"
            @click="pullDataPatch"
          >
            <CloudDownload class="w-3.5 h-3.5" />
            <span>{{ syncPulling ? "增量热更中..." : "一键 SHA-256 增量热更" }}</span>
          </button>
        </div>

        <div class="rounded-xl bg-[var(--accent-soft)] border border-[var(--border)] p-4 space-y-2.5 text-xs">
          <div class="flex flex-wrap items-center justify-between gap-2">
            <div class="flex flex-wrap items-center gap-x-2 gap-y-1 min-w-0 text-[var(--ink)]">
              <CloudDownload class="w-3.5 h-3.5 text-[var(--accent)] shrink-0" />
              <span class="font-semibold">云端自动巡检</span>
              <span class="text-[var(--ink-2)]">· {{ formatPollIntervalLabel(dataUpdatePollSecs) }}自动检查一次</span>
              <span class="text-[var(--ink-3)]">· 上次检查：{{ fmtCheckedAt(dataUpdateNotice?.checked_at) }}</span>
            </div>
            <div class="flex flex-wrap items-center gap-2">
              <span v-if="dataUpdateNotice?.error" class="text-[var(--warn)] font-medium">
                巡检异常：{{ dataUpdateNotice.error }}
              </span>
              <span
                v-else-if="dataUpdateNotice?.has_update"
                class="font-medium text-[var(--accent-text)]"
              >
                发现新版 {{ dataUpdateNotice.remote_version }}（{{ dataUpdateNotice.changed_files }} 项变动）
              </span>
              <span v-else-if="dataUpdateNotice" class="text-[var(--ok)] font-medium">
                当前已是最新数据
              </span>
              <span v-else class="text-[var(--ink-3)]">等待首次巡检</span>
              <button
                v-if="dataUpdateNotice?.changelog_markdown"
                type="button"
                class="btn btn-subtle btn-sm"
                @click="syncNoticeExpanded = !syncNoticeExpanded"
              >
                {{ syncNoticeExpanded ? "收起摘要" : "展开摘要" }}
              </button>
            </div>
          </div>
          <div
            v-if="dataUpdateNotice?.headline || dataUpdateNotice?.changelog_markdown"
            class="rounded-lg bg-[var(--bg-surface)] border border-[var(--border)] px-3 py-2.5 space-y-1.5"
          >
            <div v-if="dataUpdateNotice?.headline" class="font-semibold text-[var(--ink)]">
              {{ dataUpdateNotice.headline }}
            </div>
            <div
              v-if="dataUpdateNotice?.changelog_generated_at"
              class="text-[11px] text-[var(--ink-3)]"
            >
              更新日志生成时间：{{ fmtCheckedAt(dataUpdateNotice.changelog_generated_at) }}
            </div>
            <pre
              v-if="syncNoticeExpanded && dataUpdateNotice?.changelog_markdown"
              class="whitespace-pre-wrap break-words font-sans text-[11px] leading-relaxed text-[var(--ink-2)] max-h-64 overflow-y-auto"
            >{{ dataUpdateNotice.changelog_markdown }}</pre>
          </div>
        </div>

        <div
          v-if="syncJob && syncJob.state === 'running'"
          class="rounded-xl bg-[var(--bg-subtle)] border border-[var(--border)] p-4 space-y-2.5 text-xs"
        >
          <div class="flex flex-wrap items-center justify-between gap-2">
            <div class="flex items-center gap-2 font-semibold text-[var(--ink)]">
              <RefreshCw class="w-3.5 h-3.5 animate-spin text-[var(--accent)]" />
              <span>{{ syncJob.message || "正在执行后台并发热更..." }}</span>
            </div>
            <span class="font-mono text-[11px] text-[var(--ink-2)] tabular-nums">
              {{ syncProgressPct }}%
              <template v-if="syncJob.to_download > 0">
                · {{ syncJob.downloaded }} / {{ syncJob.to_download }} 项
              </template>
              <template v-if="syncJob.bytes_downloaded > 0">
                · {{ formatBytes(syncJob.bytes_downloaded) }}
              </template>
            </span>
          </div>
          <div class="h-2 w-full rounded-full bg-[var(--border)] overflow-hidden">
            <div
              class="h-full rounded-full bg-[var(--cta-bg)] transition-all duration-300"
              :style="{ width: `${syncProgressPct}%` }"
            />
          </div>
          <div class="text-[11px] text-[var(--ink-3)]">
            后台任务运行中（刷新或关闭页面不会中断），完成后自动热推到所有在线节点且绝不重启游戏容器。
          </div>
        </div>

        <div
          v-if="syncPullError"
          class="rounded-xl bg-[var(--danger-soft)] px-3.5 py-2.5 text-xs text-[var(--danger)] flex items-center gap-2 font-medium"
        >
          <AlertTriangle class="w-4 h-4 shrink-0" />
          <span>{{ syncPullError }}</span>
        </div>

        <div
          v-if="syncPullResult"
          class="rounded-xl bg-[var(--ok-soft)] px-3.5 py-2.5 text-xs text-[var(--ok)] flex items-center gap-2 font-medium"
        >
          <CheckCircle2 class="w-4 h-4 shrink-0" />
          <span>{{ syncPullResult }}</span>
        </div>

        <div v-if="syncCheckResult" class="grid grid-cols-2 lg:grid-cols-4 gap-3 pt-1">
          <div class="rounded-xl bg-[var(--bg-subtle)] border border-[var(--border)] p-3.5">
            <div class="text-[11px] text-[var(--ink-3)]">当前版本 → 远端版本</div>
            <div class="mt-1 font-mono text-xs font-semibold text-[var(--ink)]">
              {{ syncCheckResult.current_version }} → {{ syncCheckResult.remote_version }}
            </div>
            <div
              class="mt-1 text-[11px] font-medium"
              :class="syncCheckResult.up_to_date ? 'text-[var(--ok)]' : 'text-[var(--warn)]'"
            >
              {{ syncCheckResult.up_to_date ? "已是最新，无需下载" : "发现可增量更新补丁" }}
            </div>
          </div>

          <div class="rounded-xl bg-[var(--bg-subtle)] border border-[var(--border)] p-3.5">
            <div class="text-[11px] text-[var(--ink-3)]">跳过未变文件</div>
            <div class="mt-1 font-mono text-lg font-semibold text-[var(--ok)] tabular-nums">
              {{ syncCheckResult.unchanged_files }}
            </div>
            <div class="text-[11px] text-[var(--ink-3)]">本地 SHA-256 一致</div>
          </div>

          <div class="rounded-xl bg-[var(--bg-subtle)] border border-[var(--border)] p-3.5">
            <div class="text-[11px] text-[var(--ink-3)]">变动元数据 / 图片</div>
            <div class="mt-1 font-mono text-lg font-semibold text-[var(--ink)] tabular-nums">
              {{ syncCheckResult.changed_meta?.length || 0 }} / {{ syncCheckResult.changed_images_count }}
            </div>
            <div class="text-[11px] text-[var(--ink-3)]">共需拉取 {{ syncCheckResult.changed_files }} 项</div>
          </div>

          <div class="rounded-xl bg-[var(--bg-subtle)] border border-[var(--border)] p-3.5">
            <div class="text-[11px] text-[var(--ink-3)]">预计增量下载</div>
            <div class="mt-1 font-mono text-lg font-semibold text-[var(--ink)] tabular-nums">
              {{ syncCheckResult.estimated_download_bytes != null ? formatBytes(syncCheckResult.estimated_download_bytes) : "按需计算" }}
            </div>
            <div class="text-[11px] text-[var(--ink-3)]">总计清单 {{ syncCheckResult.total_files }} 项</div>
          </div>
        </div>

        <div
          v-if="syncCheckResult?.changed_meta?.length"
          class="rounded-xl bg-[var(--bg-subtle)] border border-[var(--border)] p-3.5 space-y-1.5 text-xs"
        >
          <div class="font-medium text-[var(--ink-2)]">变动元数据文件列表</div>
          <div class="flex flex-wrap gap-1.5">
            <span
              v-for="f in syncCheckResult.changed_meta"
              :key="f"
              class="rounded-md bg-[var(--bg-surface)] border border-[var(--border)] px-2 py-0.5 font-mono text-[11px] text-[var(--ink)]"
            >
              {{ f }}
            </span>
          </div>
        </div>
      </div>

      <div
        v-if="isSuperAdmin"
        class="surface-card rounded-2xl p-5 space-y-4"
      >
        <div>
          <h2 class="text-sm font-semibold text-[var(--ink)]">控制台程序版本与自动巡检</h2>
          <p class="text-xs text-[var(--ink-2)] mt-0.5">
            控制台程序会自动检查 GitHub Releases 是否有新版本；升级仅重启控制台进程（约 0.3 秒），绝不重启任何 WARNO 游戏容器，强校验 SHA-256 并在启动失败时自动回滚。
          </p>
        </div>

        <div class="rounded-xl bg-[var(--accent-soft)] border border-[var(--border)] p-4 space-y-2.5 text-xs">
          <div class="flex flex-wrap items-center justify-between gap-2">
            <div class="flex flex-wrap items-center gap-x-2 gap-y-1 min-w-0 text-[var(--ink)]">
              <CloudDownload class="w-3.5 h-3.5 text-[var(--accent)] shrink-0" />
              <span class="font-semibold">当前版本</span>
              <span class="mono text-[11px] px-1.5 py-0.5 rounded-md bg-[var(--bg-surface)] border border-[var(--border)]">
                {{ formatDisplayVersion(serverVersion || appUpdateNotice?.current_version) || serverVersion }}
              </span>
              <span
                v-if="serverVersion"
                class="mono text-[10px] text-[var(--ink-3)]"
              >
                {{ serverVersion }}
              </span>
              <span class="text-[var(--ink-2)]">· {{ appUpdateIntervalLabel }}</span>
              <span class="text-[var(--ink-3)]">· 上次检查：{{ fmtCheckedAt(appUpdateNotice?.checked_at) }}</span>
            </div>
            <div class="flex flex-wrap items-center gap-2">
              <span v-if="appUpdateNotice?.error" class="text-[var(--warn)] font-medium">
                巡检异常：{{ appUpdateNotice.error }}
              </span>
              <span
                v-else-if="appUpdateNotice?.has_update"
                class="font-medium text-[var(--accent-text)]"
              >
                发现新版 {{ formatDisplayVersion(appUpdateNotice.latest_version) || appUpdateNotice.latest_version }}
              </span>
              <span v-else-if="appUpdateNotice" class="text-[var(--ok)] font-medium">
                当前已是最新版
              </span>
              <span v-else class="text-[var(--ink-3)]">等待首次巡检</span>
            </div>
          </div>

          <div class="flex flex-wrap items-center gap-2">
            <button
              type="button"
              class="btn-tactile inline-flex items-center gap-1.5 rounded-xl bg-[var(--cta-bg)] hover:bg-[var(--cta-hover)] px-3.5 py-2 text-xs font-semibold text-[var(--cta-fg)] cursor-pointer"
              @click="openAppUpgradeModal()"
            >
              <CloudDownload class="w-3.5 h-3.5" />
              <span>一键全量更新中心</span>
            </button>
            <button
              type="button"
              :disabled="appUpdating"
              class="btn-tactile surface-control inline-flex items-center gap-1.5 rounded-xl hover:bg-[var(--bg-hover)] px-3.5 py-2 text-xs font-medium text-[var(--ink)] cursor-pointer disabled:opacity-50"
              @click="checkAppUpdateNow"
            >
              <RefreshCw class="w-3.5 h-3.5" :class="appUpdating ? 'animate-spin' : ''" />
              <span>{{ appUpdating ? "检查中..." : "立即检查程序更新" }}</span>
            </button>
            <button
              type="button"
              :disabled="!appUpdateNotice?.upgrade_command"
              class="btn-tactile surface-control inline-flex items-center gap-1.5 rounded-xl hover:bg-[var(--bg-hover)] px-3.5 py-2 text-xs font-medium text-[var(--ink)] cursor-pointer disabled:opacity-50"
              @click="copyAppUpgradeCommand"
            >
              <Terminal class="w-3.5 h-3.5" />
              <span>复制一行升级命令</span>
            </button>
            <button
              v-if="appUpdateNotice?.release_notes"
              type="button"
              class="btn btn-subtle btn-sm"
              @click="appReleaseExpanded = !appReleaseExpanded"
            >
              {{ appReleaseExpanded ? "收起更新日志" : "展开 GitHub Release 更新日志" }}
            </button>
          </div>

          <div
            v-if="appUpdateNotice?.upgrade_command"
            class="rounded-lg bg-[var(--bg-surface)] border border-[var(--border)] px-3 py-2 font-mono text-[11px] text-[var(--ink-2)] break-all"
          >
            {{ appUpdateNotice.upgrade_command }}
          </div>

          <pre
            v-if="appReleaseExpanded && appUpdateNotice?.release_notes"
            class="whitespace-pre-wrap break-words font-sans text-[11px] leading-relaxed text-[var(--ink-2)] max-h-64 overflow-y-auto rounded-lg bg-[var(--bg-surface)] border border-[var(--border)] px-3 py-2.5"
          >{{ appUpdateNotice.release_notes }}</pre>
        </div>
      </div>
    </div>

    <div
      v-if="userModalOpen"
      class="modal-backdrop fixed inset-0 z-40 bg-black/50 flex items-center justify-center p-4"
      @click.self="userModalOpen = false"
    >
      <div class="modal-panel surface-card w-full max-w-lg rounded-2xl p-6 space-y-4 max-h-[90vh] overflow-y-auto">
        <h3 class="text-base font-semibold text-[var(--ink)]">
          {{ editingUsername ? `编辑账号：${editingUsername}` : "创建新管理员 / 观察员账号" }}
        </h3>

        <div class="grid grid-cols-2 gap-3 text-xs">
          <div>
            <label class="block text-[var(--ink-2)] mb-1">登录账号</label>
            <input
              v-model="form.username"
              :disabled="Boolean(editingUsername)"
              type="text"
              placeholder="2-32位字母/数字"
              class="w-full rounded-lg border border-[var(--border)] bg-[var(--bg-subtle)] px-3 py-2 text-[var(--ink)] disabled:opacity-50"
            />
          </div>
          <div>
            <label class="block text-[var(--ink-2)] mb-1">显示昵称</label>
            <input
              v-model="form.display_name"
              type="text"
              placeholder="如：协管小王"
              class="w-full rounded-lg border border-[var(--border)] bg-[var(--bg-subtle)] px-3 py-2 text-[var(--ink)]"
            />
          </div>
          <div>
            <label class="block text-[var(--ink-2)] mb-1">{{ editingUsername ? "重置密码（留空不改）" : "初始密码（≥6位）" }}</label>
            <input
              v-model="form.password"
              type="password"
              class="w-full rounded-lg border border-[var(--border)] bg-[var(--bg-subtle)] px-3 py-2 text-[var(--ink)]"
            />
          </div>
          <div>
            <label class="block text-[var(--ink-2)] mb-1">角色定位</label>
            <select
              v-model="form.role"
              class="w-full rounded-lg border border-[var(--border)] bg-[var(--bg-subtle)] px-3 py-2 text-[var(--ink)]"
              @change="onRoleChange"
            >
              <option v-for="r in ALL_ROLES" :key="r" :value="r">{{ roleLabels[r] || r }}</option>
            </select>
          </div>
        </div>

        <div class="space-y-2 text-xs">
          <label class="block text-[var(--ink-2)] font-medium">8 项细粒度权限勾选</label>
          <div class="grid grid-cols-1 sm:grid-cols-2 gap-2">
            <label
              v-for="p in ALL_PERMS"
              :key="p"
              class="flex items-center gap-2 rounded-lg border border-[var(--border)] bg-[var(--bg-subtle)] px-3 py-2 cursor-pointer"
            >
              <input type="checkbox" :checked="form.permissions.includes(p)" @change="togglePerm(p)" />
              <span class="text-[var(--ink)]">{{ permLabels[p] || p }}</span>
            </label>
          </div>
        </div>

        <div class="space-y-2 text-xs">
          <div class="flex items-center justify-between">
            <label class="text-[var(--ink-2)] font-medium">可操作房间范围</label>
            <label class="flex items-center gap-1.5 text-[var(--ink)] font-medium cursor-pointer">
              <input v-model="form.allRooms" type="checkbox" />
              全部房间 (*)
            </label>
          </div>
          <div v-if="!form.allRooms" class="flex flex-wrap gap-1.5">
            <button
              v-for="r in rooms"
              :key="r.id"
              type="button"
              class="btn-tactile rounded-lg px-2.5 py-1.5 cursor-pointer"
              :class="
                form.selectedRooms.includes(r.id)
                  ? 'bg-[var(--accent-soft)] text-[var(--accent-text)] font-semibold'
                  : 'surface-control text-[var(--ink-2)] hover:text-[var(--ink)]'
              "
              :title="r.id"
              @click="toggleRoomScope(r.id)"
            >
              <span class="opacity-70 mr-1">{{ r.site }}</span>{{ roomDisplayName(r.id) }}
            </button>
          </div>
        </div>

        <label class="flex items-center gap-2 text-xs text-[var(--ink)] cursor-pointer">
          <input v-model="form.enabled" type="checkbox" />
          账号启用中（取消勾选立即强制下线）
        </label>

        <div class="flex justify-end gap-2 pt-2">
          <button
            type="button"
            class="rounded-lg border border-[var(--border)] bg-[var(--bg-surface)] px-3.5 py-2 text-xs text-[var(--ink-2)] cursor-pointer"
            @click="userModalOpen = false"
          >
            取消
          </button>
          <button
            type="button"
            :disabled="userSaving"
            class="rounded-lg bg-[var(--cta-bg)] hover:bg-[var(--cta-hover)] px-4 py-2 text-xs font-semibold text-[var(--cta-fg)] cursor-pointer disabled:opacity-50"
            @click="saveUser"
          >
            {{ userSaving ? "保存中..." : "保存账号" }}
          </button>
        </div>
      </div>
    </div>

    <BackupManagerModal
      :open="backupModalOpen"
      :room-id="backupRoomId"
      :room-label="backupRoomId ? roomDisplayName(backupRoomId) : ''"
      kind="all"
      @close="backupModalOpen = false"
    />
  </div>
</template>
