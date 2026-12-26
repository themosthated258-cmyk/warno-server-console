<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from "vue";
import {
  AlertTriangle,
  ChevronDown,
  ChevronRight,
  HardDrive,
  History,
  Loader2,
  RefreshCw,
  RotateCcw,
  Trash2,
  X,
} from "lucide-vue-next";
import { api } from "../api";
import { useAppState } from "../composables/useAppState";
import type { RoomBackupItem } from "../types";

type BackupKind = "bans" | "maps" | "variables" | "all";

const props = defineProps<{
  open: boolean;
  roomId: string;
  roomLabel: string;
  kind: BackupKind;
}>();

const emit = defineEmits<{
  (e: "close"): void;
  (e: "restored"): void;
}>();

const { toast, askConfirm, confirmDialog } = useAppState();

const items = ref<RoomBackupItem[]>([]);
const backupDir = ref("");
const settingsDir = ref("");
const loading = ref(false);
const errorMsg = ref("");
const selectedFiles = ref<string[]>([]);
const expandedFiles = ref<Record<string, boolean>>({});
const busyKind = ref<"" | "restore" | "delete" | "batch">("");
const busyFile = ref("");
let reqSeq = 0;

const modalTitle = computed(() => {
  if (props.kind === "bans") return "封禁名单备份与回滚";
  if (props.kind === "maps") return "地图池备份与回滚";
  if (props.kind === "variables") return "永久配置备份与回滚";
  return "全部硬盘备份管理";
});

const livePaths = computed(() => {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const item of items.value) {
    const p = item.live_path || "";
    if (p && !seen.has(p)) {
      seen.add(p);
      out.push(p);
    }
  }
  return out;
});

const allSelected = computed(
  () => items.value.length > 0 && selectedFiles.value.length === items.value.length
);

async function load() {
  if (!props.roomId) {
    items.value = [];
    backupDir.value = "";
    settingsDir.value = "";
    selectedFiles.value = [];
    return;
  }
  const seq = ++reqSeq;
  loading.value = true;
  errorMsg.value = "";
  try {
    const res = await api.listRoomBackups(props.roomId, props.kind);
    if (seq !== reqSeq) return;
    items.value = res.items || [];
    backupDir.value = res.backup_dir || "";
    settingsDir.value = res.settings_dir || "";
    selectedFiles.value = [];
    expandedFiles.value = {};
  } catch (e: any) {
    if (seq !== reqSeq) return;
    items.value = [];
    errorMsg.value = e?.message || "读取硬盘备份失败";
    toast(errorMsg.value, "error");
  } finally {
    if (seq === reqSeq) loading.value = false;
  }
}

watch(
  () => [props.open, props.roomId, props.kind] as const,
  ([open]) => {
    if (open) void load();
  },
  { immediate: true }
);

function toggleAll() {
  selectedFiles.value = allSelected.value ? [] : items.value.map((it) => it.file);
}

function isExpanded(file: string) {
  return expandedFiles.value[file] !== false;
}

function toggleExpanded(file: string) {
  const cur = isExpanded(file);
  expandedFiles.value = { ...expandedFiles.value, [file]: !cur };
}

function formatSize(bytes: number) {
  if (!Number.isFinite(bytes) || bytes < 0) return "-";
  if (bytes < 1024) return `${bytes} B`;
  return `${(bytes / 1024).toFixed(1)} KB`;
}

function itemLabel(val: any): string {
  if (val == null) return "";
  if (typeof val === "string" || typeof val === "number") return String(val);
  if (typeof val === "object") {
    if (val.name) return String(val.name);
    if (val.code) return String(val.code);
    if (val.map) return String(val.map);
    return JSON.stringify(val);
  }
  return String(val);
}

function formatAddItem(item: RoomBackupItem, entry: any): string {
  if (item.kind === "bans" && entry && typeof entry === "object" && entry.id != null) {
    return `#${entry.id}${entry.name ? ` (${entry.name})` : ""}`;
  }
  if (item.kind === "variables" && entry && typeof entry === "object" && entry.key != null) {
    return `${entry.key} = ${entry.backup_value ?? ""}`;
  }
  if (item.kind === "maps") return itemLabel(entry);
  if (entry && typeof entry === "object") {
    if (entry.key != null) return `${entry.key} = ${entry.backup_value ?? entry.live_value ?? ""}`;
    if (entry.id != null) return `#${entry.id}${entry.name ? ` (${entry.name})` : ""}`;
  }
  return itemLabel(entry);
}

function formatRemoveItem(item: RoomBackupItem, entry: any): string {
  if (item.kind === "bans" && entry && typeof entry === "object" && entry.id != null) {
    return `#${entry.id}${entry.name ? ` (${entry.name})` : ""}`;
  }
  if (item.kind === "variables" && entry && typeof entry === "object" && entry.key != null) {
    return `${entry.key} = ${entry.backup_value ?? entry.live_value ?? ""}`;
  }
  if (item.kind === "maps") return itemLabel(entry);
  if (entry && typeof entry === "object") {
    if (entry.key != null) return `${entry.key} = ${entry.live_value ?? entry.backup_value ?? ""}`;
    if (entry.id != null) return `#${entry.id}${entry.name ? ` (${entry.name})` : ""}`;
  }
  return itemLabel(entry);
}

function formatChangeItem(entry: any): string {
  if (entry && typeof entry === "object") {
    if (entry.key != null) {
      const cur = entry.live_value ?? entry.live_ts ?? "-";
      const bak = entry.backup_value ?? entry.backup_ts ?? "-";
      return `${entry.key}：${cur} → ${bak}`;
    }
    if (entry.id != null) {
      const cur = entry.live_ts ?? entry.live_value ?? "-";
      const bak = entry.backup_ts ?? entry.backup_value ?? "-";
      return `#${entry.id}${entry.name ? ` (${entry.name})` : ""}：${cur} → ${bak}`;
    }
    if (entry.name && (entry.live_value !== undefined || entry.backup_value !== undefined)) {
      return `${entry.name}：${entry.live_value ?? "-"} → ${entry.backup_value ?? "-"}`;
    }
  }
  return itemLabel(entry);
}

async function doRestore(item: RoomBackupItem) {
  if (busyKind.value) return;
  const ok = await askConfirm({
    title: "一键回滚硬盘备份",
    message:
      `确定把「${props.roomLabel || props.roomId}」的当前生效配置回滚到备份文件「${item.file}」吗？\n` +
      "回滚前系统会自动先留一份保护备份，确认后立即覆盖当前生效文件。",
    confirmText: "确认一键回滚",
    danger: true,
  });
  if (!ok) return;
  busyKind.value = "restore";
  busyFile.value = item.file;
  try {
    const res = await api.restoreRoomBackup(props.roomId, item.file);
    const extras: string[] = [];
    if (res.pre_rollback_backup) extras.push(`回滚前保护备份：${res.pre_rollback_backup}`);
    if (res.note) extras.push(res.note);
    toast(
      `已回滚备份「${res.file || item.file}」${extras.length ? `（${extras.join("；")}）` : ""}`,
      "success"
    );
    emit("restored");
    await load();
  } catch (e: any) {
    toast(e?.message || "回滚硬盘备份失败", "error");
  } finally {
    busyKind.value = "";
    busyFile.value = "";
  }
}

async function doDelete(item: RoomBackupItem) {
  if (busyKind.value) return;
  const ok = await askConfirm({
    title: "删除硬盘备份",
    message: `确定删除备份文件「${item.file}」吗？删除后无法恢复。`,
    confirmText: "删除备份",
    danger: true,
  });
  if (!ok) return;
  busyKind.value = "delete";
  busyFile.value = item.file;
  try {
    const res = await api.deleteRoomBackups(props.roomId, [item.file]);
    if (res.errors && res.errors.length) {
      toast(`删除失败：${res.errors[0]?.error || "未知错误"}`, "error");
    } else {
      toast(`已删除备份「${item.file}」`, "success");
    }
    await load();
  } catch (e: any) {
    toast(e?.message || "删除硬盘备份失败", "error");
  } finally {
    busyKind.value = "";
    busyFile.value = "";
  }
}

async function deleteSelected() {
  if (busyKind.value || !selectedFiles.value.length) return;
  const files = selectedFiles.value.slice();
  const ok = await askConfirm({
    title: "批量删除硬盘备份",
    message: `确定删除选中的 ${files.length} 份硬盘备份吗？删除后无法恢复。`,
    confirmText: `删除 ${files.length} 份`,
    danger: true,
  });
  if (!ok) return;
  busyKind.value = "batch";
  busyFile.value = "";
  try {
    const res = await api.deleteRoomBackups(props.roomId, files);
    const deletedCount = res.deleted?.length ?? 0;
    const errs = res.errors || [];
    if (errs.length) {
      toast(
        `已删除 ${deletedCount} 份，${errs.length} 份失败：${errs[0]?.error || "未知错误"}`,
        "error"
      );
    } else {
      toast(`已删除 ${deletedCount} 份硬盘备份`, "success");
    }
    selectedFiles.value = [];
    await load();
  } catch (e: any) {
    toast(e?.message || "批量删除硬盘备份失败", "error");
  } finally {
    busyKind.value = "";
  }
}

function handleClose() {
  if (busyKind.value) return;
  emit("close");
}

function onKeydown(e: KeyboardEvent) {
  if (e.key === "Escape" && props.open && !confirmDialog.value) {
    e.preventDefault();
    e.stopImmediatePropagation();
    handleClose();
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
    v-if="open"
    class="modal-backdrop fixed inset-0 z-[60] bg-black/50 flex items-center justify-center p-4"
    role="dialog"
    aria-modal="true"
    :aria-label="modalTitle"
    @click.self="handleClose"
  >
    <div class="modal-panel surface-card w-full max-w-5xl rounded-2xl shadow-2xl flex flex-col max-h-[90vh]">
      <!-- 顶部标题 -->
      <div class="px-5 sm:px-6 py-4 border-b border-[var(--border)] flex items-start justify-between gap-3 shrink-0">
        <div class="flex items-start gap-2.5 min-w-0">
          <div class="w-9 h-9 rounded-xl bg-[var(--accent-soft)] text-[var(--accent-text)] flex items-center justify-center shrink-0">
            <History class="w-4.5 h-4.5" />
          </div>
          <div class="min-w-0">
            <h3 class="text-sm font-semibold text-[var(--ink)]">{{ modalTitle }}</h3>
            <p class="text-[11px] text-[var(--ink-3)] mt-0.5 truncate">
              房间：{{ roomLabel || roomId || "未选择房间" }}
              <span v-if="roomId" class="font-mono">（{{ roomId }}）</span>
            </p>
          </div>
        </div>
        <button
          type="button"
          class="rounded-lg p-1 text-[var(--ink-3)] hover:text-[var(--ink)] hover:bg-[var(--bg-hover)] cursor-pointer shrink-0"
          aria-label="关闭"
          @click="handleClose"
        >
          <X class="w-4 h-4" />
        </button>
      </div>

      <div class="px-5 sm:px-6 py-4 space-y-4 overflow-y-auto">
        <!-- 硬盘路径说明 -->
        <div class="surface-subtle rounded-xl p-3.5 space-y-2 text-xs">
          <div class="flex items-start gap-2">
            <HardDrive class="w-3.5 h-3.5 text-[var(--ink-2)] shrink-0 mt-0.5" />
            <div class="min-w-0 space-y-1.5 flex-1">
              <div class="flex flex-wrap items-baseline gap-x-1.5 gap-y-1">
                <span class="text-[var(--ink-2)] font-medium shrink-0">备份目录：</span>
                <span class="font-mono text-[11px] text-[var(--ink)] break-all">{{ backupDir || "（加载中...）" }}</span>
              </div>
              <div class="flex flex-wrap items-baseline gap-x-1.5 gap-y-1">
                <span class="text-[var(--ink-2)] font-medium shrink-0">服务器配置目录：</span>
                <span class="font-mono text-[11px] text-[var(--ink)] break-all">{{ settingsDir || "（加载中...）" }}</span>
              </div>
              <div v-if="livePaths.length" class="space-y-1">
                <div class="text-[var(--ink-2)] font-medium">当前生效文件：</div>
                <div
                  v-for="p in livePaths"
                  :key="p"
                  class="font-mono text-[11px] text-[var(--ink)] break-all pl-2 border-l-2 border-[var(--border)]"
                >
                  {{ p }}
                </div>
              </div>
              <div v-else class="text-[11px] text-[var(--ink-3)]">
                当前生效文件会显示在下方每条备份卡片里（备份文件全部隔离在 settings/backup/ 目录中）。
              </div>
              <p class="text-[11px] leading-relaxed text-[var(--ink-3)]">
                备份全部隔离在 <code class="font-mono">settings/backup/</code> 里，回滚只会覆盖对应的真实生效文件，不会影响其他配置。
              </p>
            </div>
          </div>
        </div>

        <!-- 工具栏 -->
        <div class="flex flex-wrap items-center justify-between gap-2">
          <div class="flex items-center gap-2 text-xs">
            <label
              v-if="items.length"
              class="inline-flex items-center gap-1.5 text-[var(--ink-2)] cursor-pointer select-none"
            >
              <input type="checkbox" :checked="allSelected" @change="toggleAll" />
              <span>全选</span>
            </label>
            <span class="text-[var(--ink-3)] font-mono">共 {{ items.length }} 份备份</span>
            <span v-if="selectedFiles.length" class="text-[var(--ink-3)] font-mono">
              · 已选 {{ selectedFiles.length }}
            </span>
          </div>
          <div class="flex items-center gap-1.5">
            <button
              type="button"
              :disabled="loading || !!busyKind"
              class="btn btn-sm btn-subtle"
              @click="load"
            >
              <RefreshCw class="w-3 h-3" :class="loading ? 'animate-spin' : ''" />刷新
            </button>
            <button
              type="button"
              :disabled="!selectedFiles.length || !!busyKind"
              class="btn btn-sm btn-danger"
              @click="deleteSelected"
            >
              <Loader2 v-if="busyKind === 'batch'" class="w-3 h-3 animate-spin" />
              <Trash2 v-else class="w-3 h-3" />
              批量删除（{{ selectedFiles.length }}）
            </button>
          </div>
        </div>

        <!-- 加载 / 错误 / 空状态 -->
        <div v-if="loading && !items.length" class="py-10 text-center text-xs text-[var(--ink-3)] flex items-center justify-center gap-2">
          <Loader2 class="w-4 h-4 animate-spin" />正在读取硬盘备份...
        </div>
        <div
          v-else-if="errorMsg && !items.length"
          class="alert-banner is-danger flex-col items-start gap-2"
        >
          <div class="flex items-start gap-2">
            <AlertTriangle class="w-3.5 h-3.5 shrink-0" />
            <span>读取失败：{{ errorMsg }}</span>
          </div>
          <button type="button" class="btn btn-sm btn-subtle" @click="load">重试读取</button>
        </div>
        <div v-else-if="!items.length" class="py-10 text-center text-xs text-[var(--ink-3)]">
          这个房间目前还没有硬盘备份。保存或修改配置时会自动生成。
        </div>

        <!-- 备份卡片列表 -->
        <div v-else class="space-y-3">
          <div
            v-for="item in items"
            :key="item.file"
            class="surface-subtle rounded-xl p-3.5 space-y-2.5 border border-[var(--border)]"
          >
            <div class="flex items-start gap-3">
              <input
                v-model="selectedFiles"
                type="checkbox"
                :value="item.file"
                class="mt-1 shrink-0 cursor-pointer"
                :aria-label="`选择备份 ${item.file}`"
              />
              <div class="min-w-0 flex-1 space-y-1.5">
                <!-- 时间 / 操作人 / 操作说明 -->
                <div class="flex flex-wrap items-center gap-x-2 gap-y-1 text-xs">
                  <span class="font-semibold text-[var(--ink)] tabular-nums">
                    {{ item.created_date || "-" }} {{ item.created_time || "" }}
                  </span>
                  <span class="status-tag is-neutral">操作人：{{ item.actor || "未知" }}</span>
                  <span class="status-tag is-neutral">{{ item.action || "备份" }}</span>
                  <span class="status-tag is-neutral font-mono">{{ formatSize(item.size_bytes) }}</span>
                </div>

                <!-- 文件名与折叠完整路径 -->
                <div class="text-[11px] text-[var(--ink-2)] flex flex-wrap items-center gap-x-2 gap-y-1">
                  <span class="font-mono text-[var(--ink)] break-all" :title="item.path">
                    {{ item.file }}
                  </span>
                </div>
                <details class="text-[10px] text-[var(--ink-3)]">
                  <summary class="cursor-pointer select-none hover:text-[var(--ink-2)]">
                    查看完整 Linux 路径
                  </summary>
                  <div class="mt-1 space-y-1 pl-2 border-l-2 border-[var(--border)]">
                    <div class="font-mono break-all text-[var(--ink-2)]">
                      备份文件：{{ item.path || "-" }}
                    </div>
                    <div class="font-mono break-all text-[var(--ink-2)]">
                      当前生效：{{ item.live_path || "-" }}
                    </div>
                  </div>
                </details>

                <!-- 差异摘要 -->
                <div class="flex flex-wrap items-center gap-2 text-[11px]">
                  <span
                    class="status-tag"
                    :class="item.diff?.same ? 'is-ok' : 'is-warn'"
                  >
                    {{ item.diff?.same ? "与当前生效配置一致" : "与当前生效配置有差异" }}
                  </span>
                  <span class="text-[var(--ink-2)] break-all">
                    {{ item.diff?.summary || "暂无差异摘要" }}
                  </span>
                  <button
                    v-if="item.diff && !item.diff.same"
                    type="button"
                    class="btn btn-sm btn-subtle ml-auto"
                    @click="toggleExpanded(item.file)"
                  >
                    <ChevronDown v-if="isExpanded(item.file)" class="w-3 h-3" />
                    <ChevronRight v-else class="w-3 h-3" />
                    {{ isExpanded(item.file) ? "收起明细" : "展开明细" }}
                  </button>
                </div>

                <!-- 增 / 减 / 改明细 -->
                <div
                  v-if="item.diff && !item.diff.same && isExpanded(item.file)"
                  class="rounded-lg bg-[var(--bg-subtle)] p-2.5 space-y-1.5 text-[11px]"
                >
                  <template v-if="item.diff?.to_rollback_add?.length">
                    <div class="text-[var(--ok)] font-medium">+回滚将新增</div>
                    <div class="flex flex-wrap gap-1.5">
                      <span
                        v-for="(entry, idx) in item.diff?.to_rollback_add"
                        :key="`add-${idx}`"
                        class="rounded px-1.5 py-0.5 bg-[var(--ok-soft)] text-[var(--ok)] font-mono break-all"
                      >
                        {{ formatAddItem(item, entry) }}
                      </span>
                    </div>
                  </template>
                  <template v-if="item.diff?.to_rollback_remove?.length">
                    <div class="text-[var(--pact)] font-medium">-回滚将移除</div>
                    <div class="flex flex-wrap gap-1.5">
                      <span
                        v-for="(entry, idx) in item.diff?.to_rollback_remove"
                        :key="`rm-${idx}`"
                        class="rounded px-1.5 py-0.5 bg-[var(--pact-soft)] text-[var(--pact)] font-mono break-all"
                      >
                        {{ formatRemoveItem(item, entry) }}
                      </span>
                    </div>
                  </template>
                  <template v-if="item.diff?.to_rollback_change?.length">
                    <div class="text-[var(--warn)] font-medium">~回滚将变更（当前 → 备份）</div>
                    <div class="flex flex-wrap gap-1.5">
                      <span
                        v-for="(entry, idx) in item.diff?.to_rollback_change"
                        :key="`chg-${idx}`"
                        class="rounded px-1.5 py-0.5 bg-[var(--warn-soft)] text-[var(--warn)] font-mono break-all"
                      >
                        {{ formatChangeItem(entry) }}
                      </span>
                    </div>
                  </template>
                </div>
              </div>

              <!-- 右侧操作按钮 -->
              <div class="flex flex-col gap-1.5 shrink-0">
                <button
                  type="button"
                  :disabled="!!busyKind"
                  class="btn btn-sm btn-primary"
                  @click="doRestore(item)"
                >
                  <Loader2
                    v-if="busyKind === 'restore' && busyFile === item.file"
                    class="w-3 h-3 animate-spin"
                  />
                  <RotateCcw v-else class="w-3 h-3" />
                  一键回滚
                </button>
                <button
                  type="button"
                  :disabled="!!busyKind"
                  class="btn btn-sm btn-danger"
                  @click="doDelete(item)"
                >
                  <Loader2
                    v-if="busyKind === 'delete' && busyFile === item.file"
                    class="w-3 h-3 animate-spin"
                  />
                  <Trash2 v-else class="w-3 h-3" />
                  删除
                </button>
              </div>
            </div>
          </div>
        </div>
      </div>
    </div>
  </div>
</template>
