export type RoleKey = "superadmin" | "admin" | "moderator" | "viewer";

export type PermKey =
  | "view"
  | "moderate"
  | "ban"
  | "room_ops"
  | "guard"
  | "deck_edit"
  | "rcon"
  | "config_edit";

export interface UserInfo {
  username: string;
  display_name: string;
  role: RoleKey;
  role_label?: string;
  permissions: PermKey[];
  allowed_rooms: string[];
  enabled: boolean;
  created_at?: number;
  created_by?: string;
  last_login_at?: number | null;
}

export interface AuthMeResponse {
  ok: boolean;
  auth_enabled: boolean;
  user: UserInfo | null;
  role_labels?: Record<RoleKey, string>;
  permission_labels?: Record<PermKey, string>;
  role_defaults?: Record<RoleKey, PermKey[]>;
}

export interface Player {
  id: string;
  name: string;
  original_name?: string;
  steam_id?: string;
  level: number | null;
  elo: number | null;
  division: number | null;
  coalition: number | null;
  ready: boolean;
  hits?: number | null;
  deck_sig?: string | null;
}

export interface BanDetail {
  expires_at: string;
  original_name: string;
  last_name: string;
  steam_id: string;
  avatar_url?: string;
  reason: string;
  banned_by: string;
  banned_at: number;
  scope?: "room" | "global";
}

export type BanRoomResult = {
  room: string;
  rcon_ok?: boolean;
  rcon_note?: string;
  file_ok?: boolean;
  file_note?: string;
};

export type BanSyncDiffItem = {
  id: string;
  name?: string;
  ts?: number | string;
};

export type BanSyncPartialId = {
  id: string;
  name?: string;
  expires_at: number;
  present_rooms: string[];
  missing_rooms: string[];
};

export type BanSyncRoomPlan = {
  room: string;
  current_count: number;
  target_count: number;
  will_add: BanSyncDiffItem[];
  will_remove: BanSyncDiffItem[];
  expired_pruned: number;
  clamped_overflow: number;
  online_players: number;
  changed: boolean;
  updated: boolean;
  status: string;
  rcon_ok?: boolean;
  rcon_note?: string;
  file_ok?: boolean;
  ts_changed?: number;
};

export type BansDiffSummary = {
  ok: boolean;
  room: string;
  room_count: number;
  total_rooms: number;
  failed_rooms?: number;
  synced_rooms: number;
  diff_rooms: number;
  union_count: number;
  missing_in_this_room: number;
  extra_in_this_room: number;
  missing_ids?: string[];
  extra_ids?: string[];
};

export interface BanSyncPersist {
  ok: boolean;
  total_bans: number;
  rooms_count?: number;
  updated_rooms?: number;
  skipped_rooms?: number;
  expired_pruned: number;
  clamped_overflow: number;
  comments_stripped?: number;
  partial_ids?: BanSyncPartialId[];
  per_room?: BanSyncRoomPlan[];
  end_timestamp?: number;
  merge_all?: boolean;
  results?: unknown[];
  rcon_ok_rooms?: number;
}

export interface DeckPinItem {
  player_id: string;
  player_name: string;
  mode: "any_division" | "by_division" | "alliance_only";
  target_division: number;
  target_coalition: number | null;
  division_name: string;
  deck_code?: string;
  lock_alliance: number | null;
  scope?: string;
  persistent?: boolean;
  expires_at?: number | null;
  created_at: number;
  created_by: string;
  conflict_alliance: boolean;
  enforce_count: number;
}

export interface Room {
  id: string;
  site: string;
  container: string;
  name: string;
  map: string;
  phase: string;
  phase_key: string | number | null;
  running: boolean;
  log_ok: boolean;
  players_max: number;
  players_online: number;
  source: string;
  checked_at: number | null;
  updated_at: number;
  players: Player[];
  /** 当前房间生效中的强制卡组锁摘要（实时经 SSE 推送，不含原始卡组码） */
  deck_pins?: DeckPinItem[];
  /** 房间实时参数（variables.ini + RCON 实时值），房密已剔除 */
  settings?: Record<string, string | number>;
  /** 是否设置了房密（明文不外泄） */
  password_set?: boolean;
  /** 采集器观察到的服务器启动次数，增长即代表房间重启过 */
  boot_count?: number;
  /** BUG-042：服务器真实 maps.ini 里的地图轮换池（采集器解析后下发） */
  rotation?: string[];
  /** rotation 的来源：maps.txt / maps.ini = 直接读落盘文件；demo = 演示模式；log = 旧采集器按日志推导 */
  rotation_source?: string;
  rotation_at?: number | null;
  maps_ini_ok?: boolean;
  maps_ini_error?: string;
  /** 实际读取/写入的轮换池文件名（maps.txt / maps.ini） */
  maps_file?: string;
  /** 实时观战人数 */
  observers_count?: number;
  /** 是否处于倒计时发车状态 */
  launching?: boolean;
  launch_cancel_count?: number;
  /** Eugen 战绩库写入超时次数 */
  db_timeout_count?: number;
  last_db_timeout_at?: number | null;
  banlist_reloaded_at?: number | null;
  recent_conn_anomalies?: number;
}

export interface SiteStatus {
  ok: boolean;
  error: string;
  rooms?: number;
  latency_ms: number | null;
  at: number;
  last_ok_at?: number;
  agent_version?: string;
  version_warning?: string;
}

export interface Snapshot {
  seq: number;
  sites: Record<string, Room[]>;
  status: Record<string, SiteStatus>;
  updated_at: number | null;
  data_version?: string;
}

export interface Ev {
  seq: number;
  kind: string;
  at: number;
  site?: string;
  room?: string;
  /** 全局唯一房间键 site/container（房间事件必带），展示与权限都按它精确区分节点 */
  room_id?: string;
  player?: Player;
  frm?: string;
  to?: string;
  reason?: string;
  snapshot?: Snapshot;
  room_passwords?: Record<string, string>;
  room_data?: Room;
  running?: boolean;
  log_ok?: boolean;
  status?: SiteStatus;
  enabled?: boolean;
  banned?: GuardUnit[];
  data_version?: string;
  password?: string;
  username?: string;
  source?: string;
  command?: string;
  reply?: string;
  ok?: boolean;
}

export interface RoomRconItem {
  id?: number;
  at: number;
  room: string;
  username: string;
  source: string;
  command: string;
  reply: string;
  ok: boolean;
}

export interface MapItem {
  code: string;
  name: string;
  zh: string;
  mode: string;
}

export interface UnitBrief {
  id: number;
  name: string;
  cat: string;
  cat_label: string;
  price: number | null;
}

export interface GuardUnit {
  id: number;
  name: string;
}

export interface GuardConfig {
  ok: boolean;
  room: string;
  enabled: boolean;
  banned: GuardUnit[];
  rescan?: {
    scanned: number;
    pushed: Array<{ id: string; name: string; removed?: number }>;
    skipped: Array<{ id: string; name: string; reason: string }>;
    errors: Array<{ id: string; name: string; error: string }>;
  };
}

export interface DivisionSummary {
  id: number;
  name: string;
  zh: string;
  country: string;
  coal: number | null;
  coal_label: string;
  max_ap: number;
}

export interface CategoryRule {
  key: string;
  label: string;
  slot_costs: number[];
  max_slots: number;
}

export interface DivisionUnit {
  uid: number;
  descriptor: string;
  name: string;
  cat: string;
  cat_label: string;
  price: number | null;
  base_n: number | null;
  mult: number[];
  vet_counts: [number, number, number, number];
  max_cards: number | null;
  transports: number[] | null;
}

export interface DivisionCatalog {
  id: number;
  name: string;
  zh: string;
  country: string;
  coal: number | null;
  coal_label: string;
  playable: boolean;
  max_ap: number;
  categories: CategoryRule[];
  units: DivisionUnit[];
}

export interface DecodedCard {
  index: number;
  uid: number;
  descriptor: string;
  name: string;
  cat: string;
  cat_label: string;
  price: number | null;
  xp: 0 | 1 | 2 | 3;
  xp_label: string;
  qty: number | null;
  slot_cost: number;
  tid: number;
  tname: string;
  tprice: number | null;
  hit: boolean;
  hit_reason: string;
}

export interface DecodedDeck {
  ok: boolean;
  error?: string;
  code: string;
  version: number;
  modded: number;
  division: number;
  div_name: string;
  div_zh: string;
  country: string;
  coal: number | null;
  coal_label: string;
  playable: boolean;
  complex_tail: boolean;
  ap_used: number;
  ap_max: number;
  cat_slots: Record<string, number>;
  cat_ap: Record<string, number>;
  hits: number;
  cards: DecodedCard[];
}

export interface AuditLogItem {
  id: number;
  ts: number;
  username: string;
  role: string;
  ip: string;
  action: string;
  room: string;
  target: string;
  detail: string;
  ok: number;
  result: string;
}

export interface RconHistoryItem {
  id: number;
  ts: number;
  username: string;
  role: string;
  ip: string;
  room: string;
  command: string;
  reply: string;
  source: string;
  ok: number;
}

export interface TrafficSnapshot {
  started_at: number;
  uptime_s: number;
  total_bytes: number;
  total_mb: number;
  total_requests: number;
  today_bytes: number;
  today_mb: number;
  month_bytes: number;
  month_mb: number;
  budget_gb: number;
  month_pct: number;
  by_category: Record<string, number>;
  by_user: Record<string, { bytes: number; requests: number }>;
  by_day: Record<string, number>;
}

export interface ConfigSnapshotItem {
  id: number;
  at: number;
  scope: "guard" | "rotation" | "users" | "variables" | "bans";
  room: string;
  label: string;
  created_by: string;
  auto: boolean;
  summary: string;
  payload: Record<string, any>;
}

export type BackupDiffBanItem = {
  id: string;
  backup_ts?: string;
  live_ts?: string;
  name?: string;
};

export type BackupDiffVarItem = {
  key: string;
  backup_value?: string;
  live_value?: string;
};

export type BackupDiff = {
  to_rollback_add: any[];
  to_rollback_remove: any[];
  to_rollback_change: any[];
  backup_count: number;
  live_count: number;
  same: boolean;
  summary: string;
};

export type RoomBackupItem = {
  file: string;
  target: string;
  kind: "bans" | "maps" | "variables" | "admins" | "other";
  created_at: number;
  created_date: string;
  created_time: string;
  actor: string;
  action: string;
  size_bytes: number;
  path: string;
  live_path: string;
  diff: BackupDiff;
};

export interface VariableEntry {
  key: string;
  value: string;
  quoted?: boolean;
  masked?: boolean;
}

export interface RoomVariablesResponse {
  ok: boolean;
  exists?: boolean;
  entries: VariableEntry[];
  sha256: string;
  mtime?: number;
  writable?: boolean;
  path?: string;
  warnings?: string[];
  can_edit: boolean;
  known_vars?: string[];
  masked?: boolean;
  error?: string;
}

export interface SaveVariablesResponse {
  ok: boolean;
  sha256?: string;
  count?: number;
  auto_quoted_keys?: string[];
  unknown_keys?: string[];
  warnings?: string[];
  backup?: string;
  rcon_applied?: Array<{ key: string; ok: boolean; reply?: string }>;
  rcon_applied_keys?: string[];
  note?: string;
  code?: string;
  error?: string;
  current_sha256?: string;
}

export interface PlayerArchiveAlias {
  name: string;
  first_at: number;
  last_at: number;
}

export interface PlayerArchiveDivision {
  id: number;
  name: string;
  count: number;
  last_at: number;
}

export interface PlayerArchiveBan {
  at: number;
  until: number | null;
  reason: string;
  active: boolean;
  remaining_s: number | null;
}

export interface PlayerArchiveItem {
  eugnet_id: string;
  steam64: string;
  current_name: string;
  avatar_url?: string;
  aliases: PlayerArchiveAlias[];
  divisions: PlayerArchiveDivision[];
  first_seen_at: number;
  last_seen_at: number;
  last_ip?: string;
  ban: PlayerArchiveBan | null;
}

export interface PlayerDeckHistoryItem {
  deck_code: string;
  division_id: number | null;
  division_name: string;
  room_id: string;
  first_seen_at: number;
  last_seen_at: number;
  seen_count: number;
}

export interface MatchHistoryItem {
  id: number;
  room_id: string;
  map: string;
  started_at: number;
  ended_at: number;
  duration_s: number;
  peak_players: number;
  divisions: number[];
  db_timeout: boolean;
}

export interface StatsOverviewResponse {
  ok: boolean;
  days: number;
  total_players: number;
  recent_active_players: number;
  total_matches: number;
  top_maps: Array<{ map: string; count: number }>;
  top_divisions: Array<{ id: number; name: string; count: number }>;
  occupancy: Array<{
    ts: number;
    online_players: number;
    active_rooms: number;
    total_rooms: number;
  }>;
}

export interface TelemetryDisk {
  path?: string;
  mount?: string;
  free_gb: number;
  total_gb: number;
  used_pct: number;
}

export interface TelemetryContainer {
  name?: string;
  running: boolean;
  mem_mb: number | null;
  restart_count?: number;
  restarts?: number;
  oom_killed?: boolean;
  oom?: boolean;
  external_conns?: number;
  ext_conns?: number;
  observers_count?: number;
  observers?: number;
  recent_conn_anomalies?: number;
  db_timeout_count?: number;
}

export interface TelemetryAlert {
  level: string;
  target?: string;
  room?: string;
  code?: string;
  message: string;
}

export interface SiteTelemetryEntry {
  ok: boolean;
  agent_version?: string;
  last_ok_at?: number | null;
  telemetry: {
    ok?: boolean;
    sampled_at?: number;
    collected_at?: number;
    host?: {
      cpu_pct: number | null;
      mem_used_mb: number | null;
      mem_total_mb: number | null;
      mem_pct: number | null;
      load_1m?: number | null;
      load_5m?: number | null;
      load_15m?: number | null;
      load1?: number | null;
      load5?: number | null;
      load15?: number | null;
      uptime_s?: number | null;
      disks?: TelemetryDisk[];
    };
    containers?: TelemetryContainer[] | Record<string, TelemetryContainer>;
    alerts?: TelemetryAlert[];
  } | null;
}

export interface ObservabilityIssue {
  req_id: string;
  at: number;
  method: string;
  path: string;
  status: number;
  elapsed_ms: number;
  kind: string;
}

export interface ObservabilitySnapshot {
  window_size: number;
  sample_count: number;
  slow_threshold_ms: number;
  total_requests: number;
  err_4xx: number;
  err_5xx: number;
  err_4xx_rate_pct: number;
  err_5xx_rate_pct: number;
  slow_count: number;
  avg_ms: number;
  p50_ms: number;
  p95_ms: number;
  p99_ms: number;
  max_ms: number;
  recent_issues: ObservabilityIssue[];
}

export interface TelemetryResponse {
  ok: boolean;
  sites: Record<string, SiteTelemetryEntry>;
  observability?: ObservabilitySnapshot;
}

export interface DataSyncCheckResponse {
  ok: boolean;
  feed_url?: string;
  current_version: string;
  remote_version: string;
  remote_revision?: number;
  up_to_date: boolean;
  total_files: number;
  changed_files: number;
  unchanged_files: number;
  changed_meta: string[];
  changed_images_count: number;
  estimated_download_bytes?: number;
  error?: string;
}

export interface DataUpdateNotice {
  checked_at?: string | null;
  has_update: boolean;
  current_version: string;
  remote_version: string;
  remote_revision?: number;
  total_files: number;
  changed_files: number;
  unchanged_files: number;
  changed_meta: string[];
  changed_images_count: number;
  estimated_download_bytes?: number;
  headline?: string;
  changelog_generated_at?: string | null;
  changelog_summary?: Record<string, any> | null;
  changelog_markdown?: string;
  error?: string | null;
}

export interface DataUpdateNoticeResponse {
  ok: boolean;
  poll_interval_secs: number;
  feed_configured: boolean;
  notice: DataUpdateNotice;
  job: DataSyncJobStatus;
}

export interface DataSyncJobStatus {
  state: "idle" | "running" | "done" | "error";
  job_id: string;
  feed_url: string;
  stage: "idle" | "checking" | "downloading" | "committing" | "done" | "error";
  started_at?: string | null;
  finished_at?: string | null;
  remote_version: string;
  total_files: number;
  to_download: number;
  downloaded: number;
  skipped_unchanged: number;
  bytes_downloaded: number;
  message: string;
  error?: string | null;
  result?: {
    ok?: boolean;
    data_version?: string;
    applied?: number;
    downloaded?: number;
    skipped_unchanged?: number;
    bytes_downloaded?: number;
    meta_push?: { ok_count?: number; fail_count?: number };
  } | null;
}

export interface DataSyncStatusResponse {
  ok: boolean;
  job: DataSyncJobStatus;
}

export interface DataSyncPullAsyncResponse {
  ok: boolean;
  started?: boolean;
  already_running?: boolean;
  job?: DataSyncJobStatus;
  error?: string;
}

export interface AppUpdateNotice {
  current_version: string;
  latest_version: string;
  has_update: boolean;
  release_url: string;
  release_name: string;
  release_notes: string;
  published_at: string;
  checked_at: string;
  upgrade_command: string;
  error?: string | null;
}

export interface AppUpdateNoticeResponse {
  ok: boolean;
  current_version: string;
  ui_build_id: string;
  poll_interval_secs: number;
  notice: AppUpdateNotice | null;
  self_upgrade_capable?: boolean;
  app_display_version?: string;
  self_force_upgrade_capable?: boolean;
}

export interface AppUpgradeNode {
  id: string;
  name: string;
  is_self: boolean;
  shares_host_with_web: boolean;
  online: boolean;
  current_version: string;
  upgrade_capable: boolean;
  display_version?: string;
  force_upgrade_capable?: boolean;
  error?: string | null;
  instance_id?: string | null;
  started_at?: number | null;
}

export interface AppUpgradeNodesResponse {
  ok: boolean;
  current_version: string;
  latest_version: string;
  has_update: boolean;
  nodes: AppUpgradeNode[];
  app_display_version?: string;
  latest_display_version?: string;
  release_name?: string;
  release_notes?: string;
  release_url?: string;
  published_at?: string;
}

export interface AppUpgradeNodeResult {
  id: string;
  name: string;
  is_self: boolean;
  ok: boolean;
  triggered: boolean;
  message: string;
}

export interface AppUpgradeApplyResponse {
  ok: boolean;
  self_triggered: boolean;
  results: AppUpgradeNodeResult[];
  error?: string | null;
}

export interface AppUpgradeLogResponse {
  ok: boolean;
  node?: string;
  exists?: boolean;
  updated_at?: string | null;
  lines?: string[];
  text?: string;
  byte_len?: number;
  error?: string;
}

export interface WhatsNewResponse {
  ok: boolean;
  app_version: string;
  app_display_version: string;
  ui_build_id: string;
  release_name: string;
  release_notes: string;
  release_url: string;
  published_at: string;
  data_version: string;
  data_headline: string;
  data_changelog_markdown: string;
  data_changelog_generated_at: string | null;
}

export interface RegistryStatus {
  enabled: boolean;
  site_alias: string;
  effective_alias: string;
  endpoint_url: string;
  registered: boolean;
  node_id: string;
  degraded: boolean;
  last_error: string;
  last_sync_at: number | null;
  last_sync_count: number;
  total_synced: number;
  consecutive_fails: number;
  privacy_fields: string[];
  excluded_fields: string[];
}

export interface RegistryLookupCandidate {
  steam64?: string;
  eugnet_id?: string;
  servers_count: number;
  last_seen_at: number;
}

export interface RegistrySighting {
  eugnet_id: string;
  steam64: string;
  name: string;
  site_alias: string;
  last_seen_at: number;
}

export interface RegistryLookupResponse {
  ok: boolean;
  enabled?: boolean;
  disabled?: boolean;
  degraded?: boolean;
  error?: string;
  found: boolean;
  server_count: number;
  steam64_candidates: RegistryLookupCandidate[];
  eugnet_candidates: RegistryLookupCandidate[];
  aliases: string[];
  sightings: RegistrySighting[];
}
