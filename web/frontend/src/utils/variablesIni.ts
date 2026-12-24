import type { VariableEntry } from "../types";

/** 变量名规则：字母开头，仅字母/数字/下划线，最长 64 位（与后端一致） */
export const VARIABLE_KEY_RE = /^[A-Za-z][A-Za-z0-9_]{0,63}$/;
export const VARIABLE_MAX_ENTRIES = 200;

/** Eugen 服务端 5 条硬下限 / 硬范围（与 agent/warno_agent.py & web/ops_bridge.py 一致） */
export const EUGEN_HARD_LIMITS: Array<{
  key: string;
  min: number;
  max: number | null;
  desc: string;
}> = [
  { key: "LoadingTimeMax", min: 60, max: null, desc: ">= 60" },
  { key: "WarmupCountdown", min: 10, max: null, desc: ">= 10" },
  { key: "DeploiementTimeMax", min: 10, max: null, desc: ">= 10" },
  { key: "IncomeRate", min: 0, max: 5, desc: "0..5" },
  { key: "DeltaTimeCheckAutoFillAI", min: 10, max: null, desc: ">= 10" },
];

const STRICT_INT_RE = /^[+-]?\d+$/;

/** 后端 KNOWN_SERVER_VARS 的前端兜底副本（接口返回 known_vars 时优先用接口值） */
export const KNOWN_SERVER_VARS: string[] = [
  "ServerName",
  "Password",
  "NbMaxPlayer",
  "NbMinPlayer",
  "MaxTeamSize",
  "DeltaMaxTeamSize",
  "GameType",
  "CombatRule",
  "InitMoney",
  "IncomeRate",
  "Upkeep",
  "TimeLimit",
  "ScoreLimit",
  "WarmupCountdown",
  "LoadingTimeMax",
  "DeploiementTimeMax",
  "DebriefingTimeMax",
  "AllowObservers",
  "ObserverDelay",
  "MapRotationType",
  "InverseSpawnPoints",
  "Map",
  "AutoFillAI",
  "NbIA",
  "CoopVsAI",
  "DeltaTimeCheckAutoFillAI",
  "Private",
  "NeedPassword",
  "Seed",
  "WithHost",
  "TickRate",
  "ModList",
  "ModTagList",
  "ServerTag",
  "IsNetworkMode",
  "EnvironmentSettings",
  "GameMode",
  "DeploymentMode",
  "MapSelection",
  "MustRandomizeStartingPoints",
  "DivisionTagFilter",
  "PlayerMinLevel",
  "PlayerMaxLevel",
];

export interface VariableDraftInput {
  key: string;
  value?: string | null;
}

export interface VariableDraftError {
  index: number;
  key: string;
  field: "entries" | "key" | "value";
  message: string;
}

export interface VariablesDraftValidation {
  /** true 表示无阻断错误（未知键、自动引号、Map 告警只提示不阻断） */
  ok: boolean;
  errors: VariableDraftError[];
  errorMessages: string[];
  duplicateKeys: string[];
  /** 值含 =、首尾空格或双引号，保存时后端会自动套外层双引号的键 */
  autoQuoteKeys: string[];
  /** 不在后端已知列表中的自定义键（温和提示，不阻断） */
  unknownKeys: string[];
  warnings: string[];
  /** MapRotationType=0 但未设置 Map */
  missingMapForFixedRotation: boolean;
}

/** 是否会被后端 serialize_variable_value 自动套双引号（与 ops_bridge.py 规则一致） */
export function willAutoQuoteValue(raw: string | null | undefined): boolean {
  const v = raw == null ? "" : String(raw);
  if (v.length >= 2 && v[0] === '"' && v[v.length - 1] === '"') return false;
  return v.includes("=") || v !== v.trim() || v.includes('"');
}

/** 去除已写入文件的外层双引号并还原转义双引号（与后端 normalize_variable_value 一致） */
export function stripOuterQuotes(raw: string | null | undefined): string {
  const s = raw == null ? "" : String(raw);
  if (s.length >= 2 && s[0] === '"' && s[s.length - 1] === '"') {
    return s.slice(1, -1).replace(/\\"/g, '"');
  }
  return s;
}

/**
 * 前端实时校验永久配置草稿（规则与后端 validate_variable_entries 对齐）：
 * - 键名 ^[A-Za-z][A-Za-z0-9_]{0,63}$、重复键、空键名
 * - 值不能含换行 / 空字符
 * - ServerName 禁止 [ 或 ]
 * - 标出会自动套双引号的键、不在 knownVars 中的未知自定义键（温和提示，不阻断）
 * - MapRotationType=0 但未设置 Map 告警
 */
export function validateVariableEntriesDraft(
  entries: VariableDraftInput[],
  knownVars?: string[] | null
): VariablesDraftValidation {
  const list = Array.isArray(entries) ? entries : [];
  const errors: VariableDraftError[] = [];
  const duplicateKeys: string[] = [];
  const autoQuoteKeys: string[] = [];
  const unknownKeys: string[] = [];
  const warnings: string[] = [];
  const known = new Set(
    Array.isArray(knownVars) && knownVars.length ? knownVars : KNOWN_SERVER_VARS
  );

  if (list.length === 0) {
    errors.push({
      index: -1,
      key: "",
      field: "entries",
      message: "至少需要保留 1 项永久参数",
    });
  } else if (list.length > VARIABLE_MAX_ENTRIES) {
    errors.push({
      index: -1,
      key: "",
      field: "entries",
      message: `永久参数最多 ${VARIABLE_MAX_ENTRIES} 项`,
    });
  }

  const seen = new Set<string>();
  const kv = new Map<string, string>();

  list.forEach((item, idx) => {
    const rawKey = item && item.key != null ? String(item.key) : "";
    const rawVal = item && item.value != null ? String(item.value) : "";
    kv.set(rawKey, rawVal);

    if (!rawKey) {
      errors.push({ index: idx, key: rawKey, field: "key", message: "变量名不能为空" });
    } else if (!VARIABLE_KEY_RE.test(rawKey)) {
      errors.push({
        index: idx,
        key: rawKey,
        field: "key",
        message: `变量名不合法：${rawKey}（需字母开头，仅含字母/数字/下划线，最长 64 位）`,
      });
    }

    if (rawKey && seen.has(rawKey)) {
      if (!duplicateKeys.includes(rawKey)) duplicateKeys.push(rawKey);
      errors.push({
        index: idx,
        key: rawKey,
        field: "key",
        message: `出现重复变量名：${rawKey}`,
      });
    }
    if (rawKey) seen.add(rawKey);

    if (/[\r\n\x00]/.test(rawVal)) {
      errors.push({
        index: idx,
        key: rawKey,
        field: "value",
        message: `变量值不能包含换行或空字符：${rawKey}`,
      });
    }
    if (rawKey === "ServerName" && /[\[\]]/.test(rawVal)) {
      errors.push({
        index: idx,
        key: rawKey,
        field: "value",
        message: "ServerName 不能包含方括号 [ 或 ]",
      });
    }

    const hardLimit = EUGEN_HARD_LIMITS.find((l) => l.key === rawKey);
    if (hardLimit) {
      const trimmed = rawVal.trim();
      if (!STRICT_INT_RE.test(trimmed)) {
        errors.push({
          index: idx,
          key: rawKey,
          field: "value",
          message: `${hardLimit.key} 必须是整数且允许范围 ${hardLimit.desc}（收到: ${rawVal}）`,
        });
      } else {
        const iv = Number(trimmed);
        if (iv < hardLimit.min || (hardLimit.max != null && iv > hardLimit.max)) {
          errors.push({
            index: idx,
            key: rawKey,
            field: "value",
            message: `${hardLimit.key} 超出允许范围 ${hardLimit.desc}（收到: ${rawVal}）`,
          });
        }
      }
    }

    if (rawKey && willAutoQuoteValue(rawVal) && !autoQuoteKeys.includes(rawKey)) {
      autoQuoteKeys.push(rawKey);
    }
    if (rawKey && !known.has(rawKey) && !unknownKeys.includes(rawKey)) {
      unknownKeys.push(rawKey);
    }
  });

  let missingMapForFixedRotation = false;
  if (String(kv.get("MapRotationType") ?? "").trim() === "0") {
    const mv = stripOuterQuotes(String(kv.get("Map") ?? "")).trim();
    if (!mv) {
      missingMapForFixedRotation = true;
      warnings.push("MapRotationType=0（关闭轮换）但未设置 Map，重启后房间初始地图可能为空");
    }
  }
  if (
    String(kv.get("InverseSpawnPoints") ?? "").trim() === "1" &&
    String(kv.get("MustRandomizeStartingPoints") ?? "").trim() === "1"
  ) {
    warnings.push(
      "InverseSpawnPoints = 1 与 MustRandomizeStartingPoints = 1 同时设置：InverseSpawnPoints = 1 会跳过每局随机出生点，建议设 InverseSpawnPoints = 0"
    );
  }

  return {
    ok: errors.length === 0,
    errors,
    errorMessages: errors.map((e) => e.message),
    duplicateKeys,
    autoQuoteKeys,
    unknownKeys,
    warnings,
    missingMapForFixedRotation,
  };
}

export type VariablePresetKey = "no_ai" | "lock_current_map" | "seq_rotation" | "std_10v10" | "random_spawn";

export interface VariablePresetDef {
  key: VariablePresetKey;
  label: string;
  description: string;
  /** 静态预设键值；lock_current_map 的 Map 由 ctx.currentMap 动态决定 */
  entries: Array<{ key: string; value: string }>;
}

export const VARIABLE_PRESETS: VariablePresetDef[] = [
  {
    key: "no_ai",
    label: "禁止自动补 AI",
    description: "AutoFillAI=0 / NbIA=0 / CoopVsAI=0",
    entries: [
      { key: "AutoFillAI", value: "0" },
      { key: "NbIA", value: "0" },
      { key: "CoopVsAI", value: "0" },
    ],
  },
  {
    key: "lock_current_map",
    label: "锁定当前地图",
    description: "MapRotationType=0 并固定为当前地图",
    entries: [
      { key: "MapRotationType", value: "0" },
      { key: "Map", value: "" },
    ],
  },
  {
    key: "seq_rotation",
    label: "顺序轮换地图",
    description: "MapRotationType=1",
    entries: [{ key: "MapRotationType", value: "1" }],
  },
  {
    key: "std_10v10",
    label: "10v10 征服标准",
    description: "20 人征服标准规则（IncomeRate=2，0.75x 低收入）",
    entries: [
      { key: "NbMaxPlayer", value: "20" },
      { key: "NbMinPlayer", value: "20" },
      { key: "MaxTeamSize", value: "10" },
      { key: "DeltaMaxTeamSize", value: "10" },
      { key: "GameType", value: "0" },
      { key: "CombatRule", value: "2" },
      { key: "InitMoney", value: "1500" },
      { key: "TimeLimit", value: "3600" },
      { key: "ScoreLimit", value: "2500" },
      { key: "IncomeRate", value: "2" },
      { key: "Upkeep", value: "0" },
      { key: "LoadingTimeMax", value: "120" },
      { key: "AutoFillAI", value: "0" },
      { key: "NbIA", value: "0" },
      { key: "CoopVsAI", value: "0" },
      { key: "InverseSpawnPoints", value: "0" },
      { key: "MustRandomizeStartingPoints", value: "1" },
    ],
  },
  {
    key: "random_spawn",
    label: "每局随机出生点",
    description:
      "InverseSpawnPoints=0 + MustRandomizeStartingPoints=1，配合服务端动态种子实现每局随机红蓝出生点",
    entries: [
      { key: "InverseSpawnPoints", value: "0" },
      { key: "MustRandomizeStartingPoints", value: "1" },
    ],
  },
];

export interface ApplyVariablePresetResult {
  entries: VariableEntry[];
  presetKey: VariablePresetKey;
  notice: string;
  updatedKeys: string[];
  addedKeys: string[];
}

/**
 * 套用内置常用永久参数快捷预设：
 * - 保留其他已有键及顺序
 * - 已有预设键原地更新值，缺失预设键按预设顺序追加到末尾
 * - lock_current_map 若未提供 currentMap：仅设置 MapRotationType=0，保留/不写入 Map 并给出提示
 */
export function applyVariablePreset(
  entries: VariableDraftInput[],
  presetKey: VariablePresetKey,
  ctx?: { currentMap?: string }
): ApplyVariablePresetResult {
  const list = Array.isArray(entries) ? entries : [];
  const preset = VARIABLE_PRESETS.find((p) => p.key === presetKey);
  const targetPairs: Array<{ key: string; value: string }> = [];
  let lockNoMap = false;
  const currentMap = String(ctx?.currentMap ?? "").trim();

  if (preset) {
    if (presetKey === "lock_current_map") {
      targetPairs.push({ key: "MapRotationType", value: "0" });
      if (currentMap) {
        targetPairs.push({ key: "Map", value: currentMap });
      } else {
        lockNoMap = true;
      }
    } else {
      for (const e of preset.entries) targetPairs.push({ key: e.key, value: e.value });
    }
  }

  const targetMap = new Map(targetPairs.map((p) => [p.key, p.value]));
  const updatedKeys: string[] = [];
  const presentKeys = new Set<string>();
  const out: VariableEntry[] = [];

  for (const item of list) {
    const key = item && item.key != null ? String(item.key) : "";
    const val = item && item.value != null ? String(item.value) : "";
    if (key && targetMap.has(key)) {
      presentKeys.add(key);
      if (!updatedKeys.includes(key)) updatedKeys.push(key);
      out.push({ key, value: targetMap.get(key) as string });
    } else {
      out.push({ key, value: val });
    }
  }

  const addedKeys: string[] = [];
  for (const pair of targetPairs) {
    if (!presentKeys.has(pair.key)) {
      out.push({ key: pair.key, value: pair.value });
      addedKeys.push(pair.key);
    }
  }

  const presetLabel = preset?.label || presetKey;
  let notice = `已套用「${presetLabel}」预设（更新 ${updatedKeys.length} 项、新增 ${addedKeys.length} 项），点击保存后写入 variables.ini`;
  if (lockNoMap) {
    notice =
      "已套用「锁定当前地图」预设，但未获取到当前地图：已仅切换为固定地图模式，请手动补全 Map 后再保存";
  }

  return { entries: out, presetKey, notice, updatedKeys, addedKeys };
}
