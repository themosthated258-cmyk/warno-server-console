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
}

export interface BanDetail {
  expires_at: string;
  original_name: string;
  last_name: string;
  steam_id: string;
  reason: string;
  banned_by: string;
  banned_at: number;
  scope?: "room" | "global";
}

export interface BanSyncPersist {
  ok: boolean;
  total_bans: number;
  expired_pruned: number;
  clamped_overflow: number;
  comments_stripped: number;
  end_timestamp: number;
  merge_all: boolean;
  results: Record<string, string>;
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
  scope: "guard" | "rotation" | "users" | "variables";
  room: string;
  label: string;
  created_by: string;
  auto: boolean;
  summary: string;
  payload: Record<string, any>;
}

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
