<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from "vue";
import {
  Activity,
  AlertTriangle,
  Cpu,
  HardDrive,
  History,
  MemoryStick,
  RefreshCw,
  Server,
  Users,
} from "lucide-vue-next";
import { api } from "../api";
import { useAppState } from "../composables/useAppState";
import type {
  MatchHistoryItem,
  ObservabilitySnapshot,
  SiteTelemetryEntry,
  StatsOverviewResponse,
} from "../types";
import { formatMapTitle } from "../utils/mapMeta";

const { maps, divisions, roomDisplayName } = useAppState();

const loading = ref(false);
const errorMsg = ref("");
const sites = ref<Record<string, SiteTelemetryEntry>>({});
const observability = ref<ObservabilitySnapshot | null>(null);
const overview = ref<StatsOverviewResponse | null>(null);
const matches = ref<MatchHistoryItem[]>([]);
const lastRefreshedAt = ref<number>(0);
let telemetryTimer: ReturnType<typeof setInterval> | null = null;
let statsTimer: ReturnType<typeof setInterval> | null = null;

const siteList = computed(() => Object.entries(sites.value));
const divZhMap = computed(() => {
  const m: Record<number, string> = {};
  for (const d of divisions.value) m[d.id] = d.zh || d.name;
  return m;
});

const totalAlerts = computed(() => {
  let n = 0;
  for (const [, entry] of siteList.value) {
    n += entry.telemetry?.alerts?.length || 0;
  }
  return n;
});

const onlineSitesCount = computed(() => siteList.value.filter(([, e]) => e.ok).length);

async function loadTelemetryOnly(live = false) {
  try {
    const res = await api.telemetry(live ? { live: true } : undefined);
    sites.value = res.sites || {};
    if (res.observability) observability.value = res.observability;
    lastRefreshedAt.value = Math.floor(Date.now() / 1000);
    errorMsg.value = "";
  } catch (e: any) {
    errorMsg.value = e?.message || "读取节点遥测失败";
  }
}

async function loadAll(opts: { live?: boolean } = {}) {
  loading.value = true;
  errorMsg.value = "";
  try {
    const [telRes, ovRes, mRes] = await Promise.allSettled([
      api.telemetry(opts.live ? { live: true } : undefined),
      api.statsOverview(7),
      api.statsMatches({ limit: 24 }),
    ]);
    if (telRes.status === "fulfilled") {
      sites.value = telRes.value.sites || {};
      if (telRes.value.observability) observability.value = telRes.value.observability;
      lastRefreshedAt.value = Math.floor(Date.now() / 1000);
    } else {
      errorMsg.value = (telRes.reason as any)?.message || "读取节点遥测失败";
    }
    if (ovRes.status === "fulfilled") {
      overview.value = ovRes.value;
    }
    if (mRes.status === "fulfilled") {
      matches.value = mRes.value.items || [];
    }
  } finally {
    loading.value = false;
  }
}

function formatUptime(sec?: number | null): string {
  if (!sec || sec <= 0) return "—";
  const d = Math.floor(sec / 86400);
  const h = Math.floor((sec % 86400) / 3600);
  if (d > 0) return `${d} 天 ${h} 小时`;
  return `${h} 小时`;
}

function fmtNum(val: number | null | undefined, digits = 1): string {
  if (val == null || !Number.isFinite(Number(val))) return "—";
  return Number(val).toFixed(digits);
}

function hostLoadText(host?: {
  load_1m?: number | null;
  load_5m?: number | null;
  load_15m?: number | null;
  load1?: number | null;
  load5?: number | null;
  load15?: number | null;
}): string {
  if (!host) return "— / — / —";
  const l1 = host.load_1m ?? host.load1;
  const l5 = host.load_5m ?? host.load5;
  const l15 = host.load_15m ?? host.load15;
  return `${fmtNum(l1, 2)} / ${fmtNum(l5, 2)} / ${fmtNum(l15, 2)}`;
}

function normalizeContainers(raw: any): Array<{
  name: string;
  running: boolean;
  mem_mb: number | null;
  restarts: number;
  oom: boolean;
  ext_conns: number;
  observers: number;
  db_timeout_count: number;
}> {
  if (!raw) return [];
  if (Array.isArray(raw)) {
    return raw.map((c: any) => ({
      name: String(c?.name || ""),
      running: Boolean(c?.running),
      mem_mb: typeof c?.mem_mb === "number" ? c.mem_mb : null,
      restarts: Number(c?.restart_count ?? c?.restarts ?? 0),
      oom: Boolean(c?.oom_killed ?? c?.oom),
      ext_conns: Number(c?.external_conns ?? c?.ext_conns ?? 0),
      observers: Number(c?.observers_count ?? c?.observers ?? 0),
      db_timeout_count: Number(c?.db_timeout_count ?? 0),
    }));
  }
  if (typeof raw === "object") {
    return Object.entries(raw).map(([cname, c]: [string, any]) => ({
      name: cname,
      running: Boolean(c?.running),
      mem_mb: typeof c?.mem_mb === "number" ? c.mem_mb : null,
      restarts: Number(c?.restart_count ?? c?.restarts ?? 0),
      oom: Boolean(c?.oom_killed ?? c?.oom),
      ext_conns: Number(c?.external_conns ?? c?.ext_conns ?? 0),
      observers: Number(c?.observers_count ?? c?.observers ?? 0),
      db_timeout_count: Number(c?.db_timeout_count ?? 0),
    }));
  }
  return [];
}

function formatDuration(sec: number): string {
  const m = Math.floor(Math.max(0, sec) / 60);
  const s = Math.floor(Math.max(0, sec) % 60);
  return `${m}分${String(s).padStart(2, "0")}秒`;
}

function formatTs(ts: number): string {
  if (!ts) return "—";
  const d = new Date(ts * 1000);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

function formatClock(ts?: number | null): string {
  if (!ts || !Number.isFinite(Number(ts))) return "—";
  const d = new Date(Number(ts) * 1000);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
}

function mapTitle(code: string): string {
  if (!code) return "未知地图";
  return formatMapTitle(maps.value[code] || code, code);
}

function barColor(pct: number): string {
  if (pct >= 85) return "bg-[var(--pact)]";
  if (pct >= 70) return "bg-[var(--warn)]";
  return "bg-[var(--accent)]";
}

const occupancySvg = computed(() => {
  const pts = overview.value?.occupancy || [];
  if (pts.length < 2) return null;
  const maxVal = Math.max(10, ...pts.map((p) => p.online_players));
  const w = 640;
  const h = 150;
  const padX = 12;
  const padY = 14;
  const stepX = (w - padX * 2) / Math.max(1, pts.length - 1);
  const coords = pts.map((p, idx) => {
    const x = padX + idx * stepX;
    const y = h - padY - (p.online_players / maxVal) * (h - padY * 2);
    return { x, y, val: p.online_players, ts: p.ts };
  });
  const line = coords.map((c) => `${c.x.toFixed(1)},${c.y.toFixed(1)}`).join(" ");
  const area = `${padX},${h - padY} ${line} ${(padX + (pts.length - 1) * stepX).toFixed(1)},${h - padY}`;
  return { w, h, line, area, maxVal, first: pts[0], last: pts[pts.length - 1] };
});

const maxMapCount = computed(() =>
  Math.max(1, ...(overview.value?.top_maps || []).map((m) => m.count))
);
const maxDivCount = computed(() =>
  Math.max(1, ...(overview.value?.top_divisions || []).map((d) => d.count))
);

onMounted(() => {
  loadAll({ live: true });
  // 停留遥测页时每 5 秒轻拉硬件指标（后台无感更新，不刷统计大表）；统计大表每 30 秒刷一次
  telemetryTimer = setInterval(() => {
    void loadTelemetryOnly(false);
  }, 5_000);
  statsTimer = setInterval(() => {
    void Promise.allSettled([api.statsOverview(7), api.statsMatches({ limit: 24 })]).then(
      ([ovRes, mRes]) => {
        if (ovRes.status === "fulfilled") overview.value = ovRes.value;
        if (mRes.status === "fulfilled") matches.value = mRes.value.items || [];
      }
    );
  }, 30_000);
});

onUnmounted(() => {
  if (telemetryTimer) clearInterval(telemetryTimer);
  if (statsTimer) clearInterval(statsTimer);
});
</script>

<template>
  <div>
    <!-- 顶部栏（1:1 样稿 .page-header） -->
    <div class="page-header">
      <div>
        <h1 class="page-title">节点遥测与 7 天对局统计</h1>
        <p class="page-subtitle">
          零子进程宿主机与容器硬件遥测（/proc + cgroup），叠加 7 天活跃人数、热门地图/师团与完赛流水。
        </p>
      </div>
      <div class="flex items-center gap-2.5">
        <span v-if="lastRefreshedAt" class="text-xs mono text-[var(--ink-3)]">
          每 5s 自动刷新 · {{ formatClock(lastRefreshedAt) }}
        </span>
        <button type="button" class="btn btn-subtle" :disabled="loading" @click="loadAll({ live: true })">
          <RefreshCw class="w-3.5 h-3.5" :class="loading ? 'animate-spin' : ''" />
          <span>立即刷新</span>
        </button>
      </div>
    </div>

    <div v-if="errorMsg" class="alert-banner is-danger mb-4">{{ errorMsg }}</div>

    <!-- 4 枚 1:1 样稿 .kpi-grid / .kpi-card -->
    <section class="kpi-grid">
      <article class="surface-card kpi-card">
        <div class="kpi-label"><span>在线节点</span><Server class="w-4 h-4" /></div>
        <div class="kpi-value">{{ onlineSitesCount }} / {{ siteList.length }}</div>
        <div class="kpi-meta">实时心跳与 cgroup 硬件采集</div>
      </article>

      <article class="surface-card kpi-card">
        <div class="kpi-label"><span>7 天活跃玩家</span><Users class="w-4 h-4" /></div>
        <div class="kpi-value">{{ overview?.recent_active_players ?? "—" }}</div>
        <div class="kpi-meta">历史累计归档 {{ overview?.total_players ?? "—" }} 人</div>
      </article>

      <article class="surface-card kpi-card">
        <div class="kpi-label"><span>7 天完赛对局</span><Activity class="w-4 h-4" /></div>
        <div class="kpi-value">{{ overview?.total_matches ?? "—" }} 场</div>
        <div class="kpi-meta">自动按对局结束事件归档</div>
      </article>

      <article class="surface-card kpi-card">
        <div class="kpi-label"><span>当前健康提醒</span><AlertTriangle class="w-4 h-4" /></div>
        <div class="kpi-value" :style="{ color: totalAlerts > 0 ? 'var(--warn)' : 'var(--ok)' }">
          {{ totalAlerts }}
        </div>
        <div class="kpi-meta">{{ totalAlerts > 0 ? "条阈值告警待关注" : "全部节点指标健康" }}</div>
      </article>
    </section>

    <!-- API 接口延迟心率与错误率（仅管理员登录可见，公开 /api/health 零暴露） -->
    <section v-if="observability" class="surface-card card-pad mb-5 space-y-3">
      <div class="flex flex-wrap items-center justify-between gap-2">
        <div>
          <h2 class="section-heading">主控 API 延迟心率与错误率</h2>
          <p class="section-sub text-xs">
            固定滑动窗口最近 {{ observability.sample_count }} / {{ observability.window_size }} 次 API 请求（仅管理员可见；出错弹窗自动附带追踪单号）
          </p>
        </div>
        <span
          class="status-tag mono"
          :class="observability.err_5xx_rate_pct > 1 || observability.p95_ms > 500 ? 'is-warn' : 'is-ok'"
        >
          5xx {{ observability.err_5xx_rate_pct }}% · 慢请求 {{ observability.slow_count }}
        </span>
      </div>
      <div class="grid grid-cols-2 sm:grid-cols-5 gap-3">
        <div class="surface-subtle card-pad-sm">
          <div class="text-xs text-[var(--ink-2)]">P50 中位延迟</div>
          <div class="mt-1 text-lg font-semibold mono text-[var(--ink)] tabular-nums">{{ observability.p50_ms }} ms</div>
        </div>
        <div class="surface-subtle card-pad-sm">
          <div class="text-xs text-[var(--ink-2)]">P95 延迟</div>
          <div class="mt-1 text-lg font-semibold mono tabular-nums" :class="observability.p95_ms > 500 ? 'text-[var(--warn)]' : 'text-[var(--ink)]'">
            {{ observability.p95_ms }} ms
          </div>
        </div>
        <div class="surface-subtle card-pad-sm">
          <div class="text-xs text-[var(--ink-2)]">P99 尾延迟</div>
          <div class="mt-1 text-lg font-semibold mono tabular-nums" :class="observability.p99_ms > 1000 ? 'text-[var(--pact)]' : 'text-[var(--ink)]'">
            {{ observability.p99_ms }} ms
          </div>
        </div>
        <div class="surface-subtle card-pad-sm">
          <div class="text-xs text-[var(--ink-2)]">累计 5xx / 4xx</div>
          <div class="mt-1 text-lg font-semibold mono text-[var(--ink)] tabular-nums">
            {{ observability.err_5xx }} / {{ observability.err_4xx }}
          </div>
        </div>
        <div class="surface-subtle card-pad-sm">
          <div class="text-xs text-[var(--ink-2)]">累计 API 请求</div>
          <div class="mt-1 text-lg font-semibold mono text-[var(--ink)] tabular-nums">{{ observability.total_requests }}</div>
        </div>
      </div>
      <div v-if="observability.recent_issues?.length" class="pt-2 border-t border-[var(--border)] space-y-1.5">
        <div class="text-xs font-medium text-[var(--ink-2)]">最近慢请求 / 5xx 追踪单号（最新 {{ observability.recent_issues.length }} 条）</div>
        <div class="max-h-36 overflow-y-auto space-y-1 text-xs mono">
          <div
            v-for="it in observability.recent_issues.slice(0, 8)"
            :key="`${it.req_id}-${it.at}`"
            class="flex flex-wrap items-center justify-between gap-2 px-2.5 py-1 rounded-lg bg-[var(--bg-subtle)]"
          >
            <span class="text-[var(--ink)]">{{ it.req_id }} · {{ it.method }} {{ it.path }}</span>
            <span :class="it.status >= 500 ? 'text-[var(--pact)] font-semibold' : 'text-[var(--warn)]'">
              HTTP {{ it.status }} · {{ it.elapsed_ms }}ms
            </span>
          </div>
        </div>
      </div>
    </section>

    <!-- 节点硬件与容器遥测（1:1 .telemetry-nodes-grid） -->
    <div class="telemetry-nodes-grid">
      <section
        v-for="[siteName, entry] in siteList"
        :key="siteName"
        class="surface-card card-pad space-y-4"
      >
        <div class="flex items-start justify-between gap-3">
          <div>
            <div class="flex items-center gap-2">
              <span class="status-dot" :class="entry.ok ? 'is-ok' : 'is-danger'" />
              <h2 class="section-heading">{{ siteName }}</h2>
              <span v-if="entry.agent_version" class="status-tag is-neutral mono">
                v{{ entry.agent_version }}
              </span>
            </div>
            <div v-if="entry.telemetry?.host" class="mt-1 section-sub mono text-xs">
              Load {{ hostLoadText(entry.telemetry.host) }} · 运行 {{ formatUptime(entry.telemetry.host.uptime_s) }}
              <template v-if="entry.telemetry?.sampled_at"> · 采样 {{ formatClock(entry.telemetry.sampled_at) }}</template>
            </div>
          </div>
          <span class="status-tag" :class="entry.ok ? 'is-ok' : 'is-danger'">
            {{ entry.ok ? "在线" : "离线" }}
          </span>
        </div>

        <template v-if="entry.telemetry?.host">
          <div class="grid grid-cols-1 sm:grid-cols-3 gap-3">
            <div class="surface-subtle card-pad-sm space-y-1.5">
              <div class="flex items-center justify-between text-xs text-[var(--ink-2)]">
                <span class="inline-flex items-center gap-1"><Cpu class="w-3.5 h-3.5" />CPU</span>
                <span class="mono font-semibold text-[var(--ink)]">
                  {{ entry.telemetry.host.cpu_pct != null ? `${entry.telemetry.host.cpu_pct.toFixed(1)}%` : "—" }}
                </span>
              </div>
              <div class="progress-track">
                <div
                  class="progress-fill"
                  :class="barColor(entry.telemetry.host.cpu_pct || 0)"
                  :style="{ width: `${Math.min(100, entry.telemetry.host.cpu_pct || 0)}%` }"
                />
              </div>
            </div>

            <div class="surface-subtle card-pad-sm space-y-1.5">
              <div class="flex items-center justify-between text-xs text-[var(--ink-2)]">
                <span class="inline-flex items-center gap-1"><MemoryStick class="w-3.5 h-3.5" />内存</span>
                <span class="mono font-semibold text-[var(--ink)]">
                  {{ entry.telemetry.host.mem_pct != null ? `${fmtNum(entry.telemetry.host.mem_pct, 1)}%` : "—" }}
                </span>
              </div>
              <div class="progress-track">
                <div
                  class="progress-fill"
                  :class="barColor(entry.telemetry.host.mem_pct || 0)"
                  :style="{ width: `${Math.min(100, entry.telemetry.host.mem_pct || 0)}%` }"
                />
              </div>
              <div class="text-[11px] mono text-[var(--ink-3)]">
                {{ entry.telemetry.host.mem_used_mb != null ? Math.round(entry.telemetry.host.mem_used_mb) : "—" }} /
                {{ entry.telemetry.host.mem_total_mb != null ? Math.round(entry.telemetry.host.mem_total_mb) : "—" }} MB
              </div>
            </div>

            <div
              v-for="d in (entry.telemetry.host.disks || []).slice(0, 1)"
              :key="d.path || d.mount || '/'"
              class="surface-subtle card-pad-sm space-y-1.5"
            >
              <div class="flex items-center justify-between text-xs text-[var(--ink-2)]">
                <span class="inline-flex items-center gap-1"><HardDrive class="w-3.5 h-3.5" />磁盘 {{ d.path || d.mount || "/" }}</span>
                <span class="mono font-semibold text-[var(--ink)]">{{ fmtNum(d.used_pct, 1) }}%</span>
              </div>
              <div class="progress-track">
                <div
                  class="progress-fill"
                  :class="barColor(d.used_pct || 0)"
                  :style="{ width: `${Math.min(100, d.used_pct || 0)}%` }"
                />
              </div>
              <div class="text-[11px] mono text-[var(--ink-3)]">
                余 {{ fmtNum(d.free_gb, 1) }} / {{ fmtNum(d.total_gb, 1) }} GB
              </div>
            </div>
          </div>

          <div v-if="entry.telemetry.alerts?.length" class="space-y-2">
            <div
              v-for="(al, idx) in entry.telemetry.alerts"
              :key="idx"
              class="alert-banner"
              :class="al.level === 'critical' || al.level === 'error' ? 'is-danger' : 'is-warn'"
            >
              <span class="inline-flex items-center gap-2">
                <AlertTriangle class="w-3.5 h-3.5 shrink-0" />
                <span v-if="al.target || al.room" class="mono text-xs">[{{ al.target || al.room }}]</span>
                <span>{{ al.message }}</span>
              </span>
            </div>
          </div>

          <div
            v-if="normalizeContainers(entry.telemetry.containers).length"
            class="data-table-wrap surface-subtle"
          >
            <table class="data-table">
              <thead>
                <tr>
                  <th>容器</th>
                  <th>状态</th>
                  <th class="text-right">内存</th>
                  <th class="text-right">连接 / 观战</th>
                  <th class="text-right">重启 / 超时</th>
                </tr>
              </thead>
              <tbody class="mono">
                <tr v-for="c in normalizeContainers(entry.telemetry.containers)" :key="c.name">
                  <td class="font-semibold text-[var(--ink)]">{{ c.name }}</td>
                  <td>
                    <span class="status-tag" :class="c.running ? 'is-ok' : 'is-danger'">
                      {{ c.running ? "运行" : "停止" }}
                    </span>
                    <span v-if="c.oom" class="status-tag is-danger ml-1">OOM</span>
                  </td>
                  <td class="text-right">{{ c.mem_mb != null ? `${fmtNum(c.mem_mb, 0)} MB` : "—" }}</td>
                  <td class="text-right text-[var(--ink-2)]">{{ c.ext_conns }} / {{ c.observers }}</td>
                  <td class="text-right">
                    <span :class="c.restarts > 0 ? 'text-[var(--warn)]' : 'text-[var(--ink-3)]'">{{ c.restarts }}</span>
                    <span class="text-[var(--ink-3)]"> / </span>
                    <span :class="c.db_timeout_count > 0 ? 'text-[var(--warn)]' : 'text-[var(--ink-3)]'">{{ c.db_timeout_count }}</span>
                  </td>
                </tr>
              </tbody>
            </table>
          </div>
        </template>
        <div v-else class="surface-subtle card-pad text-center section-sub">
          该节点暂未上报硬件遥测（升级 Rust `warno-agent` 后自动显示）
        </div>
      </section>
    </div>

    <!-- 7 天上座率曲线 + 热门地图/师团（1:1 .telemetry-charts-grid） -->
    <div class="telemetry-charts-grid">
      <section class="surface-card card-pad space-y-3">
        <div class="flex items-center justify-between">
          <h2 class="section-heading">近 7 天在线人数曲线</h2>
          <span v-if="occupancySvg" class="status-tag is-neutral mono">峰值 {{ occupancySvg.maxVal }} 人</span>
        </div>
        <div v-if="occupancySvg" class="w-full overflow-hidden">
          <svg
            :viewBox="`0 0 ${occupancySvg.w} ${occupancySvg.h}`"
            class="w-full h-44"
            preserveAspectRatio="none"
          >
            <polygon :points="occupancySvg.area" fill="var(--accent-soft)" />
            <polyline
              :points="occupancySvg.line"
              fill="none"
              stroke="var(--accent)"
              stroke-width="2.2"
              stroke-linecap="round"
              stroke-linejoin="round"
            />
          </svg>
          <div class="flex items-center justify-between text-xs mono text-[var(--ink-3)] mt-1">
            <span>{{ formatTs(occupancySvg.first.ts) }}</span>
            <span>{{ formatTs(occupancySvg.last.ts) }}</span>
          </div>
        </div>
        <div v-else class="py-10 text-center section-sub">
          暂无足够的 5 分钟采样点，运行一段时间后自动生成趋势图。
        </div>
      </section>

      <section class="surface-card card-pad space-y-4">
        <div>
          <h2 class="section-heading mb-2.5">热门地图 Top 6</h2>
          <div v-if="overview?.top_maps?.length" class="space-y-2.5">
            <div v-for="m in overview.top_maps.slice(0, 6)" :key="m.map" class="space-y-1">
              <div class="flex items-center justify-between text-xs gap-2">
                <span class="truncate text-[var(--ink)] font-medium">{{ mapTitle(m.map) }}</span>
                <span class="mono text-[var(--ink-2)] shrink-0">{{ m.count }} 场</span>
              </div>
              <div class="progress-track">
                <div class="progress-fill" :style="{ width: `${Math.round((m.count / maxMapCount) * 100)}%` }" />
              </div>
            </div>
          </div>
          <div v-else class="section-sub">暂无对局数据</div>
        </div>

        <hr class="divider-hairline" />

        <div>
          <h2 class="section-heading mb-2.5">热门师团 Top 6</h2>
          <div v-if="overview?.top_divisions?.length" class="space-y-2.5">
            <div v-for="d in overview.top_divisions.slice(0, 6)" :key="d.id" class="space-y-1">
              <div class="flex items-center justify-between text-xs gap-2">
                <span class="truncate text-[var(--ink)] font-medium">{{ divZhMap[d.id] || d.name }}</span>
                <span class="mono text-[var(--ink-2)] shrink-0">{{ d.count }} 次</span>
              </div>
              <div class="progress-track">
                <div class="progress-fill is-ok" :style="{ width: `${Math.round((d.count / maxDivCount) * 100)}%` }" />
              </div>
            </div>
          </div>
          <div v-else class="section-sub">暂无师团数据</div>
        </div>
      </section>
    </div>

    <!-- 近期完赛对局流水 -->
    <section class="surface-card card-pad space-y-3">
      <div class="flex items-center justify-between">
        <div class="flex items-center gap-2">
          <History class="w-4 h-4 text-[var(--ink-2)]" />
          <h2 class="section-heading">近期完赛对局记录</h2>
        </div>
        <span class="status-tag is-neutral mono">{{ matches.length }} 条</span>
      </div>

      <div v-if="matches.length" class="data-table-wrap surface-subtle">
        <table class="data-table">
          <thead>
            <tr>
              <th>结束时间</th>
              <th>房间</th>
              <th>地图</th>
              <th class="text-right">时长</th>
              <th class="text-right">峰值人数</th>
              <th class="text-right">战绩库</th>
            </tr>
          </thead>
          <tbody>
            <tr v-for="m in matches" :key="m.id">
              <td class="mono text-[var(--ink-2)]">{{ formatTs(m.ended_at) }}</td>
              <td class="font-medium text-[var(--ink)]">{{ roomDisplayName(m.room_id) }}</td>
              <td class="text-[var(--ink-2)]">{{ mapTitle(m.map) }}</td>
              <td class="text-right mono text-[var(--ink-2)]">{{ formatDuration(m.duration_s) }}</td>
              <td class="text-right mono font-semibold text-[var(--ink)]">{{ m.peak_players }}</td>
              <td class="text-right">
                <span v-if="m.db_timeout" class="status-tag is-warn">写入超时</span>
                <span v-else class="status-tag is-ok">正常</span>
              </td>
            </tr>
          </tbody>
        </table>
      </div>
      <div v-else class="py-8 text-center section-sub">暂无完赛记录</div>
    </section>
  </div>
</template>
