<script setup lang="ts">
import { onMounted, reactive, ref } from "vue";
import { Activity, Edit2, Plus, RefreshCw, ScrollText, Shield, Terminal, Trash2, Users } from "lucide-vue-next";
import { api } from "../api";
import { useAppState } from "../composables/useAppState";
import { formatBytes } from "../model";
import type { AuditLogItem, PermKey, RconHistoryItem, RoleKey, TrafficSnapshot, UserInfo } from "../types";

const { rooms, roleLabels, permLabels, roleDefaults, toast } = useAppState();

const subTab = ref<"users" | "audit" | "traffic">("users");

const users = ref<UserInfo[]>([]);
const userModalOpen = ref(false);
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

const ALL_PERMS: PermKey[] = ["view", "moderate", "ban", "room_ops", "guard", "deck_edit", "rcon"];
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
  }
}

async function removeUser(username: string) {
  if (!confirm(`确定删除账号「${username}」吗？该账号会话将立即吊销。`)) return;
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

onMounted(() => {
  loadUsers();
  loadLogs();
  loadTraffic();
});
</script>

<template>
  <div class="space-y-5">
    <div class="flex flex-wrap items-center gap-2 border-b border-[var(--border)] pb-3.5">
      <button
        type="button"
        class="inline-flex items-center gap-1.5 rounded-lg px-3.5 py-2 text-xs font-medium cursor-pointer border transition"
        :class="
          subTab === 'users'
            ? 'bg-[var(--cta-bg)] border-[var(--cta-bg)] text-[var(--cta-fg)] font-semibold'
            : 'bg-[var(--bg-surface)] border-[var(--border)] text-[var(--ink-2)] hover:text-[var(--ink)]'
        "
        @click="subTab = 'users'; loadUsers()"
      >
        <Users class="w-3.5 h-3.5" />账号与细粒度权限
      </button>
      <button
        type="button"
        class="inline-flex items-center gap-1.5 rounded-lg px-3.5 py-2 text-xs font-medium cursor-pointer border transition"
        :class="
          subTab === 'audit'
            ? 'bg-[var(--cta-bg)] border-[var(--cta-bg)] text-[var(--cta-fg)] font-semibold'
            : 'bg-[var(--bg-surface)] border-[var(--border)] text-[var(--ink-2)] hover:text-[var(--ink)]'
        "
        @click="subTab = 'audit'; loadLogs()"
      >
        <ScrollText class="w-3.5 h-3.5" />操作审计与 RCON 归属
      </button>
      <button
        type="button"
        class="inline-flex items-center gap-1.5 rounded-lg px-3.5 py-2 text-xs font-medium cursor-pointer border transition"
        :class="
          subTab === 'traffic'
            ? 'bg-[var(--cta-bg)] border-[var(--cta-bg)] text-[var(--cta-fg)] font-semibold'
            : 'bg-[var(--bg-surface)] border-[var(--border)] text-[var(--ink-2)] hover:text-[var(--ink)]'
        "
        @click="subTab = 'traffic'; loadTraffic()"
      >
        <Activity class="w-3.5 h-3.5" />VPS1 出站流量监控
      </button>
    </div>

    <div
      v-if="subTab === 'users'"
      class="rounded-xl border border-[var(--border)] bg-[var(--bg-surface)] [box-shadow:var(--shadow-card)] overflow-hidden"
    >
      <div class="px-5 py-4 border-b border-[var(--border)] flex flex-wrap items-center justify-between gap-3">
        <div>
          <h2 class="text-sm font-semibold text-[var(--ink)]">管理员与访客子账号</h2>
          <p class="text-xs text-[var(--ink-2)] mt-0.5">支持 4 级现代风角色、7 项权限复选框及房间级隔离，禁用即刻吊销会话</p>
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
              <td class="px-4 py-3 font-mono text-xs text-[var(--ink-2)]">
                {{ u.allowed_rooms.includes("*") ? "全部房间 (*)" : u.allowed_rooms.join(", ") || "无" }}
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
      v-if="subTab === 'audit'"
      class="rounded-xl border border-[var(--border)] bg-[var(--bg-surface)] [box-shadow:var(--shadow-card)] p-5 space-y-4"
    >
      <div class="flex flex-wrap items-center justify-between gap-3">
        <div class="inline-flex rounded-lg border border-[var(--border)] bg-[var(--bg-subtle)] p-1 text-xs">
          <button
            type="button"
            class="px-3 py-1.5 rounded-md cursor-pointer flex items-center gap-1.5 transition"
            :class="
              logMode === 'rcon'
                ? 'bg-[var(--bg-surface)] text-[var(--ink)] font-semibold shadow-xs'
                : 'text-[var(--ink-2)] hover:text-[var(--ink)]'
            "
            @click="logMode = 'rcon'; loadLogs()"
          >
            <Terminal class="w-3.5 h-3.5" />RCON 指令归属专表
          </button>
          <button
            type="button"
            class="px-3 py-1.5 rounded-md cursor-pointer flex items-center gap-1.5 transition"
            :class="
              logMode === 'audit'
                ? 'bg-[var(--bg-surface)] text-[var(--ink)] font-semibold shadow-xs'
                : 'text-[var(--ink-2)] hover:text-[var(--ink)]'
            "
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
            class="rounded-lg border border-[var(--border)] bg-[var(--bg-subtle)] px-3 py-1.5 text-[var(--ink)] placeholder-[var(--ink-3)] w-32 focus:outline-none"
          />
          <input
            v-model="filterRoom"
            type="text"
            placeholder="房间名"
            class="rounded-lg border border-[var(--border)] bg-[var(--bg-subtle)] px-3 py-1.5 text-[var(--ink)] placeholder-[var(--ink-3)] w-32 focus:outline-none"
          />
          <input
            v-if="logMode === 'rcon'"
            v-model="filterSource"
            type="text"
            placeholder="来源(action/guard/deck_edit/console)"
            class="rounded-lg border border-[var(--border)] bg-[var(--bg-subtle)] px-3 py-1.5 text-[var(--ink)] placeholder-[var(--ink-3)] w-52 focus:outline-none"
          />
          <button
            type="button"
            class="inline-flex items-center gap-1.5 rounded-lg border border-[var(--border)] bg-[var(--bg-surface)] hover:bg-[var(--bg-subtle)] px-3 py-1.5 text-[var(--ink)] cursor-pointer transition"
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
              <td class="px-4 py-2.5 font-mono text-[11px]">
                <span class="text-[var(--ink)]">{{ row.room }}</span>
                <span class="ml-1.5 px-1.5 py-0.5 rounded bg-[var(--bg-subtle)] border border-[var(--border)] text-[var(--ink-2)]">{{ row.source }}</span>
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
              <td class="px-4 py-2.5 font-mono text-[11px] text-[var(--ink-2)]">{{ row.action }} · {{ row.room || "-" }}</td>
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

    <div v-if="subTab === 'traffic' && traffic" class="space-y-5">
      <div class="grid grid-cols-1 md:grid-cols-3 gap-4">
        <div class="rounded-xl border border-[var(--border)] bg-[var(--bg-surface)] [box-shadow:var(--shadow-card)] p-5">
          <div class="text-xs text-[var(--ink-2)]">今日出站流量</div>
          <div class="mt-2.5 text-2xl font-semibold font-mono text-[var(--ink)] tabular-nums">{{ formatBytes(traffic.today_bytes) }}</div>
        </div>
        <div class="rounded-xl border border-[var(--border)] bg-[var(--bg-surface)] [box-shadow:var(--shadow-card)] p-5">
          <div class="text-xs text-[var(--ink-2)]">本月累计（对比 {{ traffic.budget_gb }} GB 额度）</div>
          <div class="mt-2.5 flex items-baseline gap-2.5 tabular-nums font-mono">
            <span class="text-2xl font-semibold text-[var(--ink)]">{{ formatBytes(traffic.month_bytes) }}</span>
            <span class="text-xs text-[var(--ink-2)]">占比 {{ traffic.month_pct }}%</span>
          </div>
          <div class="mt-3 h-1.5 rounded-full bg-[var(--bg-subtle)] overflow-hidden">
            <div class="h-full bg-[var(--cta-bg)] rounded-full" :style="{ width: `${Math.min(100, Math.max(1, traffic.month_pct))}%` }" />
          </div>
        </div>
        <div class="rounded-xl border border-[var(--border)] bg-[var(--bg-surface)] [box-shadow:var(--shadow-card)] p-5">
          <div class="text-xs text-[var(--ink-2)]">本次启动总请求 / 出站</div>
          <div class="mt-2.5 text-xl font-semibold font-mono text-[var(--ink)] tabular-nums">
            {{ formatBytes(traffic.total_bytes) }}
            <span class="text-xs font-normal text-[var(--ink-2)]">({{ traffic.total_requests }} 次)</span>
          </div>
        </div>
      </div>

      <div class="grid grid-cols-1 md:grid-cols-2 gap-5">
        <div class="rounded-xl border border-[var(--border)] bg-[var(--bg-surface)] [box-shadow:var(--shadow-card)] p-5 space-y-2.5">
          <h3 class="text-sm font-semibold text-[var(--ink)]">按类型分布</h3>
          <div v-for="(val, cat) in traffic.by_category" :key="cat" class="flex justify-between text-xs py-1.5 border-b border-[var(--border)] last:border-0">
            <span class="font-mono text-[var(--ink-2)]">{{ cat }}</span>
            <span class="font-mono font-medium text-[var(--ink)] tabular-nums">{{ formatBytes(val) }}</span>
          </div>
        </div>
        <div class="rounded-xl border border-[var(--border)] bg-[var(--bg-surface)] [box-shadow:var(--shadow-card)] p-5 space-y-2.5">
          <h3 class="text-sm font-semibold text-[var(--ink)]">按账号消耗</h3>
          <div v-for="(stat, uname) in traffic.by_user" :key="uname" class="flex justify-between text-xs py-1.5 border-b border-[var(--border)] last:border-0">
            <span class="text-[var(--ink)] font-medium">{{ uname }}</span>
            <span class="font-mono text-[var(--ok)] tabular-nums">{{ formatBytes(stat.bytes) }} · {{ stat.requests }} 次</span>
          </div>
        </div>
      </div>
    </div>

    <div
      v-if="userModalOpen"
      class="fixed inset-0 z-40 bg-black/50 flex items-center justify-center p-4"
      @click.self="userModalOpen = false"
    >
      <div class="w-full max-w-lg rounded-2xl border border-[var(--border)] bg-[var(--bg-surface)] shadow-xl p-6 space-y-4 max-h-[90vh] overflow-y-auto">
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
          <label class="block text-[var(--ink-2)] font-medium">7 项细粒度权限勾选</label>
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
              :key="r.container"
              type="button"
              class="rounded-lg px-2.5 py-1 border cursor-pointer transition"
              :class="
                form.selectedRooms.includes(r.container)
                  ? 'bg-[var(--cta-bg)] border-[var(--cta-bg)] text-[var(--cta-fg)] font-medium'
                  : 'bg-[var(--bg-subtle)] border-[var(--border)] text-[var(--ink-2)]'
              "
              @click="toggleRoomScope(r.container)"
            >
              {{ r.container }}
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
            class="rounded-lg bg-[var(--cta-bg)] hover:bg-[var(--cta-hover)] px-4 py-2 text-xs font-semibold text-[var(--cta-fg)] cursor-pointer"
            @click="saveUser"
          >
            保存账号
          </button>
        </div>
      </div>
    </div>
  </div>
</template>
