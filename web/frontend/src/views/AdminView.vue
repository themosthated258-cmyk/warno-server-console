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
  <div class="space-y-4">
    <div class="flex flex-wrap items-center gap-2 border-b border-[#24262c] pb-3">
      <button
        type="button"
        class="inline-flex items-center gap-1.5 rounded-sm px-3 py-1.5 text-xs font-medium cursor-pointer border"
        :class="
          subTab === 'users'
            ? 'bg-[#c8a55a] border-[#c8a55a] text-[#14110b] font-semibold'
            : 'bg-[#141518] border-[#26282e] text-[#9ea4af] hover:text-[#eceef2]'
        "
        @click="subTab = 'users'; loadUsers()"
      >
        <Users class="w-3.5 h-3.5" />账号与细粒度权限
      </button>
      <button
        type="button"
        class="inline-flex items-center gap-1.5 rounded-sm px-3 py-1.5 text-xs font-medium cursor-pointer border"
        :class="
          subTab === 'audit'
            ? 'bg-[#c8a55a] border-[#c8a55a] text-[#14110b] font-semibold'
            : 'bg-[#141518] border-[#26282e] text-[#9ea4af] hover:text-[#eceef2]'
        "
        @click="subTab = 'audit'; loadLogs()"
      >
        <ScrollText class="w-3.5 h-3.5" />操作审计与 RCON 归属
      </button>
      <button
        type="button"
        class="inline-flex items-center gap-1.5 rounded-sm px-3 py-1.5 text-xs font-medium cursor-pointer border"
        :class="
          subTab === 'traffic'
            ? 'bg-[#c8a55a] border-[#c8a55a] text-[#14110b] font-semibold'
            : 'bg-[#141518] border-[#26282e] text-[#9ea4af] hover:text-[#eceef2]'
        "
        @click="subTab = 'traffic'; loadTraffic()"
      >
        <Activity class="w-3.5 h-3.5" />VPS1 出站流量监控
      </button>
    </div>

    <div v-if="subTab === 'users'" class="rounded border border-[#26282e] bg-[#141518] overflow-hidden">
      <div class="px-4 py-3 border-b border-[#24262c] flex items-center justify-between">
        <div>
          <h2 class="text-sm font-semibold text-[#eceef2]">管理员与访客子账号</h2>
          <p class="text-xs text-[#8e939e]">支持 4 级现代风角色、7 项权限复选框及房间级隔离，禁用即刻吊销会话</p>
        </div>
        <button
          type="button"
          class="inline-flex items-center gap-1.5 rounded-sm bg-[#c8a55a] hover:bg-[#d6b56c] px-3 py-1.5 text-xs font-semibold text-[#14110b] cursor-pointer"
          @click="openCreateUser"
        >
          <Plus class="w-3.5 h-3.5" />新建账号
        </button>
      </div>

      <div class="overflow-x-auto">
        <table class="w-full text-left text-xs">
          <thead class="bg-[#101114] text-[#8e939e] border-b border-[#26282e]">
            <tr>
              <th class="px-4 py-2.5">账号 / 昵称</th>
              <th class="px-3 py-2.5">角色</th>
              <th class="px-3 py-2.5">权限</th>
              <th class="px-3 py-2.5">房间范围</th>
              <th class="px-3 py-2.5">状态</th>
              <th class="px-4 py-2.5 text-right">操作</th>
            </tr>
          </thead>
          <tbody class="divide-y divide-[#22242a]">
            <tr v-for="u in users" :key="u.username" class="hover:bg-[#191b20]">
              <td class="px-4 py-2.5">
                <div class="font-medium text-[#eceef2]">{{ u.display_name || u.username }}</div>
                <div class="font-mono text-[11px] text-[#6d727d]">{{ u.username }}</div>
              </td>
              <td class="px-3 py-2.5">
                <span
                  class="inline-flex items-center gap-1 rounded-sm px-2 py-0.5 text-[11px] font-medium border"
                  :class="
                    u.role === 'superadmin'
                      ? 'bg-[#211c12] border-[#c8a55a]/50 text-[#e4c47a]'
                      : u.role === 'admin'
                      ? 'bg-[#121a24] border-[#4a80b5]/50 text-[#7da9d4]'
                      : 'bg-[#181a1f] border-[#2a2d35] text-[#cfd3dc]'
                  "
                >
                  <Shield class="w-3 h-3" />
                  {{ roleLabels[u.role] || u.role }}
                </span>
              </td>
              <td class="px-3 py-2.5">
                <div class="flex flex-wrap gap-1 max-w-xs">
                  <span
                    v-for="p in u.permissions"
                    :key="p"
                    class="px-1.5 py-0.2 rounded-sm bg-[#1c1e24] text-[10px] font-mono text-[#9ea4af]"
                  >
                    {{ p }}
                  </span>
                </div>
              </td>
              <td class="px-3 py-2.5 font-mono text-[11px] text-[#cfd3dc]">
                {{ u.allowed_rooms.includes("*") ? "全部房间 (*)" : u.allowed_rooms.join(", ") || "无" }}
              </td>
              <td class="px-3 py-2.5">
                <span :class="u.enabled ? 'text-[#63a375]' : 'text-[#bf5049]'">
                  {{ u.enabled ? "启用" : "已禁用" }}
                </span>
              </td>
              <td class="px-4 py-2.5 text-right space-x-1.5">
                <button
                  type="button"
                  class="inline-flex items-center gap-1 rounded-sm border border-[#2a2d35] bg-[#181a1f] hover:border-[#424652] px-2 py-1 text-[#cfd3dc] cursor-pointer"
                  @click="openEditUser(u)"
                >
                  <Edit2 class="w-3 h-3" />编辑
                </button>
                <button
                  type="button"
                  class="inline-flex items-center gap-1 rounded-sm border border-[#4f2624] bg-[#211314] hover:bg-[#bf5049] hover:text-white px-2 py-1 text-[#e08984] cursor-pointer"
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

    <div v-if="subTab === 'audit'" class="rounded border border-[#26282e] bg-[#141518] p-4 space-y-3">
      <div class="flex flex-wrap items-center justify-between gap-2">
        <div class="inline-flex rounded border border-[#26282e] bg-[#0f1013] p-0.5 text-xs">
          <button
            type="button"
            class="px-3 py-1 rounded-sm cursor-pointer flex items-center gap-1"
            :class="logMode === 'rcon' ? 'bg-[#c8a55a] text-[#14110b] font-semibold' : 'text-[#8e939e]'"
            @click="logMode = 'rcon'; loadLogs()"
          >
            <Terminal class="w-3.5 h-3.5" />RCON 指令归属专表
          </button>
          <button
            type="button"
            class="px-3 py-1 rounded-sm cursor-pointer flex items-center gap-1"
            :class="logMode === 'audit' ? 'bg-[#c8a55a] text-[#14110b] font-semibold' : 'text-[#8e939e]'"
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
            class="rounded-sm border border-[#2a2d35] bg-[#0f1013] px-2.5 py-1 text-[#eceef2] w-32"
          />
          <input
            v-model="filterRoom"
            type="text"
            placeholder="房间名"
            class="rounded-sm border border-[#2a2d35] bg-[#0f1013] px-2.5 py-1 text-[#eceef2] w-32"
          />
          <input
            v-if="logMode === 'rcon'"
            v-model="filterSource"
            type="text"
            placeholder="来源(action/guard/deck_edit/console)"
            class="rounded-sm border border-[#2a2d35] bg-[#0f1013] px-2.5 py-1 text-[#eceef2] w-48"
          />
          <button
            type="button"
            class="inline-flex items-center gap-1 rounded-sm border border-[#2a2d35] bg-[#181a1f] hover:border-[#424652] px-3 py-1 text-[#cfd3dc] cursor-pointer"
            @click="loadLogs"
          >
            <RefreshCw class="w-3.5 h-3.5" />查询
          </button>
        </div>
      </div>

      <div class="overflow-x-auto max-h-[500px] border border-[#26282e] rounded-sm">
        <table v-if="logMode === 'rcon'" class="w-full text-left text-xs">
          <thead class="bg-[#101114] text-[#8e939e] sticky top-0">
            <tr>
              <th class="px-3 py-2">时间</th>
              <th class="px-3 py-2">操作人</th>
              <th class="px-3 py-2">房间 / 来源</th>
              <th class="px-3 py-2">下发 RCON 指令</th>
              <th class="px-3 py-2">返回</th>
            </tr>
          </thead>
          <tbody class="divide-y divide-[#22242a]">
            <tr v-for="row in rconItems" :key="row.id" class="hover:bg-[#191b20]">
              <td class="px-3 py-2 font-mono text-[11px] text-[#6d727d] whitespace-nowrap">{{ fmtTs(row.ts) }}</td>
              <td class="px-3 py-2">
                <span class="font-medium text-[#eceef2]">{{ row.username }}</span>
                <span class="text-[10px] text-[#6d727d] ml-1">{{ row.ip }}</span>
              </td>
              <td class="px-3 py-2 font-mono text-[11px]">
                <span class="text-[#cfd3dc]">{{ row.room }}</span>
                <span class="ml-1.5 px-1.5 py-0.2 rounded-sm bg-[#1c1e24] text-[#8e939e]">{{ row.source }}</span>
              </td>
              <td class="px-3 py-2 font-mono text-[11px] text-[#e4c47a] break-all max-w-md">{{ row.command }}</td>
              <td class="px-3 py-2 text-[11px]" :class="row.ok ? 'text-[#63a375]' : 'text-[#bf5049]'">
                {{ row.reply || (row.ok ? "Ok" : "Error") }}
              </td>
            </tr>
          </tbody>
        </table>

        <table v-else class="w-full text-left text-xs">
          <thead class="bg-[#101114] text-[#8e939e] sticky top-0">
            <tr>
              <th class="px-3 py-2">时间</th>
              <th class="px-3 py-2">操作人</th>
              <th class="px-3 py-2">动作 / 房间</th>
              <th class="px-3 py-2">目标 / 详情</th>
              <th class="px-3 py-2">状态</th>
            </tr>
          </thead>
          <tbody class="divide-y divide-[#22242a]">
            <tr v-for="row in auditItems" :key="row.id" class="hover:bg-[#191b20]">
              <td class="px-3 py-2 font-mono text-[11px] text-[#6d727d] whitespace-nowrap">{{ fmtTs(row.ts) }}</td>
              <td class="px-3 py-2 font-medium text-[#eceef2]">{{ row.username }}</td>
              <td class="px-3 py-2 font-mono text-[11px] text-[#cfd3dc]">{{ row.action }} · {{ row.room || "-" }}</td>
              <td class="px-3 py-2 font-mono text-[11px] text-[#8e939e] break-all max-w-md">
                {{ row.target ? `[${row.target}] ` : "" }}{{ row.detail }}
              </td>
              <td class="px-3 py-2" :class="row.ok ? 'text-[#63a375]' : 'text-[#bf5049]'">
                {{ row.ok ? "成功" : "失败" }}
              </td>
            </tr>
          </tbody>
        </table>
      </div>
    </div>

    <div v-if="subTab === 'traffic' && traffic" class="space-y-4">
      <div class="grid grid-cols-1 md:grid-cols-3 gap-3">
        <div class="rounded border border-[#26282e] bg-[#141518] p-4">
          <div class="text-xs text-[#8e939e]">今日出站流量</div>
          <div class="mt-2 text-2xl font-bold font-mono text-[#eceef2] tabular-nums">{{ formatBytes(traffic.today_bytes) }}</div>
        </div>
        <div class="rounded border border-[#26282e] bg-[#141518] p-4">
          <div class="text-xs text-[#8e939e]">本月累计（对比 {{ traffic.budget_gb }} GB 额度）</div>
          <div class="mt-2 flex items-baseline gap-2 tabular-nums font-mono">
            <span class="text-2xl font-bold text-[#c8a55a]">{{ formatBytes(traffic.month_bytes) }}</span>
            <span class="text-xs text-[#8e939e]">占比 {{ traffic.month_pct }}%</span>
          </div>
          <div class="mt-2 h-1.5 bg-[#1e2026] overflow-hidden">
            <div class="h-full bg-[#c8a55a]" :style="{ width: `${Math.min(100, Math.max(1, traffic.month_pct))}%` }" />
          </div>
        </div>
        <div class="rounded border border-[#26282e] bg-[#141518] p-4">
          <div class="text-xs text-[#8e939e]">本次启动总请求 / 出站</div>
          <div class="mt-2 text-xl font-bold font-mono text-[#eceef2] tabular-nums">
            {{ formatBytes(traffic.total_bytes) }}
            <span class="text-xs font-normal text-[#8e939e]">({{ traffic.total_requests }} 次)</span>
          </div>
        </div>
      </div>

      <div class="grid grid-cols-1 md:grid-cols-2 gap-4">
        <div class="rounded border border-[#26282e] bg-[#141518] p-4 space-y-2">
          <h3 class="text-xs font-semibold text-[#eceef2]">按类型分布</h3>
          <div v-for="(val, cat) in traffic.by_category" :key="cat" class="flex justify-between text-xs py-1 border-b border-[#22242a]">
            <span class="font-mono text-[#cfd3dc]">{{ cat }}</span>
            <span class="font-mono text-[#c8a55a] tabular-nums">{{ formatBytes(val) }}</span>
          </div>
        </div>
        <div class="rounded border border-[#26282e] bg-[#141518] p-4 space-y-2">
          <h3 class="text-xs font-semibold text-[#eceef2]">按账号消耗</h3>
          <div v-for="(stat, uname) in traffic.by_user" :key="uname" class="flex justify-between text-xs py-1 border-b border-[#22242a]">
            <span class="text-[#eceef2]">{{ uname }}</span>
            <span class="font-mono text-[#63a375] tabular-nums">{{ formatBytes(stat.bytes) }} · {{ stat.requests }} 次</span>
          </div>
        </div>
      </div>
    </div>

    <div
      v-if="userModalOpen"
      class="fixed inset-0 z-40 bg-black/75 flex items-center justify-center p-4"
      @click.self="userModalOpen = false"
    >
      <div class="w-full max-w-lg rounded border border-[#323640] bg-[#141518] p-5 space-y-4 max-h-[90vh] overflow-y-auto">
        <h3 class="text-sm font-semibold text-[#eceef2]">
          {{ editingUsername ? `编辑账号：${editingUsername}` : "创建新管理员 / 观察员账号" }}
        </h3>

        <div class="grid grid-cols-2 gap-3 text-xs">
          <div>
            <label class="block text-[#b5bac4] mb-1">登录账号</label>
            <input
              v-model="form.username"
              :disabled="Boolean(editingUsername)"
              type="text"
              placeholder="2-32位字母/数字"
              class="w-full rounded-sm border border-[#2a2d35] bg-[#0f1013] px-3 py-1.5 text-[#eceef2] disabled:opacity-50"
            />
          </div>
          <div>
            <label class="block text-[#b5bac4] mb-1">显示昵称</label>
            <input
              v-model="form.display_name"
              type="text"
              placeholder="如：协管小王"
              class="w-full rounded-sm border border-[#2a2d35] bg-[#0f1013] px-3 py-1.5 text-[#eceef2]"
            />
          </div>
          <div>
            <label class="block text-[#b5bac4] mb-1">{{ editingUsername ? "重置密码（留空不改）" : "初始密码（≥6位）" }}</label>
            <input
              v-model="form.password"
              type="password"
              class="w-full rounded-sm border border-[#2a2d35] bg-[#0f1013] px-3 py-1.5 text-[#eceef2]"
            />
          </div>
          <div>
            <label class="block text-[#b5bac4] mb-1">角色定位</label>
            <select
              v-model="form.role"
              class="w-full rounded-sm border border-[#2a2d35] bg-[#0f1013] px-3 py-1.5 text-[#eceef2]"
              @change="onRoleChange"
            >
              <option v-for="r in ALL_ROLES" :key="r" :value="r">{{ roleLabels[r] || r }}</option>
            </select>
          </div>
        </div>

        <div class="space-y-1.5 text-xs">
          <label class="block text-[#b5bac4] font-medium">7 项细粒度权限勾选</label>
          <div class="grid grid-cols-1 sm:grid-cols-2 gap-1.5">
            <label
              v-for="p in ALL_PERMS"
              :key="p"
              class="flex items-center gap-2 rounded-sm border border-[#26282e] bg-[#0f1013] px-2.5 py-1.5 cursor-pointer"
            >
              <input type="checkbox" :checked="form.permissions.includes(p)" @change="togglePerm(p)" />
              <span class="text-[#eceef2]">{{ permLabels[p] || p }}</span>
            </label>
          </div>
        </div>

        <div class="space-y-1.5 text-xs">
          <div class="flex items-center justify-between">
            <label class="text-[#b5bac4] font-medium">可操作房间范围</label>
            <label class="flex items-center gap-1.5 text-[#c8a55a] cursor-pointer">
              <input v-model="form.allRooms" type="checkbox" />
              全部房间 (*)
            </label>
          </div>
          <div v-if="!form.allRooms" class="flex flex-wrap gap-1.5">
            <button
              v-for="r in rooms"
              :key="r.container"
              type="button"
              class="rounded-sm px-2.5 py-1 border cursor-pointer"
              :class="
                form.selectedRooms.includes(r.container)
                  ? 'bg-[#211c12] border-[#c8a55a] text-[#e4c47a]'
                  : 'bg-[#0f1013] border-[#2a2d35] text-[#8e939e]'
              "
              @click="toggleRoomScope(r.container)"
            >
              {{ r.container }}
            </button>
          </div>
        </div>

        <label class="flex items-center gap-2 text-xs text-[#eceef2] cursor-pointer">
          <input v-model="form.enabled" type="checkbox" />
          账号启用中（取消勾选立即强制下线）
        </label>

        <div class="flex justify-end gap-2 pt-2">
          <button
            type="button"
            class="rounded-sm border border-[#2a2d35] bg-[#181a1f] px-3 py-1.5 text-xs text-[#b5bac4] cursor-pointer"
            @click="userModalOpen = false"
          >
            取消
          </button>
          <button
            type="button"
            class="rounded-sm bg-[#c8a55a] hover:bg-[#d6b56c] px-4 py-1.5 text-xs font-semibold text-[#14110b] cursor-pointer"
            @click="saveUser"
          >
            保存账号
          </button>
        </div>
      </div>
    </div>
  </div>
</template>
