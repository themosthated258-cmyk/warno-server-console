import { describe, expect, it } from "vitest";
import {
  KNOWN_SERVER_VARS,
  applyVariablePreset,
  stripOuterQuotes,
  validateVariableEntriesDraft,
  willAutoQuoteValue,
} from "./variablesIni";

const KNOWN = ["ServerName", "Password", "Map", "MapRotationType", "AutoFillAI", "NbIA", "CoopVsAI"];

describe("willAutoQuoteValue / stripOuterQuotes", () => {
  it("含 =、首尾空格或双引号会触发自动套双引号", () => {
    expect(willAutoQuoteValue("a=b")).toBe(true);
    expect(willAutoQuoteValue(" a")).toBe(true);
    expect(willAutoQuoteValue('say "hi"')).toBe(true);
    expect(willAutoQuoteValue("Normal Name 123")).toBe(false);
    expect(willAutoQuoteValue("")).toBe(false);
  });

  it("已带外层双引号不会被再次套引号", () => {
    expect(willAutoQuoteValue('"a=b"')).toBe(false);
  });

  it("stripOuterQuotes 还原外层引号与转义引号", () => {
    expect(stripOuterQuotes('"a=b"')).toBe("a=b");
    expect(stripOuterQuotes('"say \\"hi\\""')).toBe('say "hi"');
    expect(stripOuterQuotes("plain")).toBe("plain");
  });
});

describe("validateVariableEntriesDraft 基础校验", () => {
  it("合法条目通过校验", () => {
    const v = validateVariableEntriesDraft(
      [
        { key: "ServerName", value: "WARNO 公开房" },
        { key: "MapRotationType", value: "1" },
      ],
      KNOWN
    );
    expect(v.ok).toBe(true);
    expect(v.errors).toEqual([]);
    expect(v.unknownKeys).toEqual([]);
    expect(v.autoQuoteKeys).toEqual([]);
    expect(v.warnings).toEqual([]);
    expect(v.missingMapForFixedRotation).toBe(false);
  });

  it("空列表与超长列表阻断", () => {
    const empty = validateVariableEntriesDraft([], KNOWN);
    expect(empty.ok).toBe(false);
    expect(empty.errorMessages[0]).toContain("至少需要保留 1 项");
    const many = Array.from({ length: 201 }, (_, i) => ({ key: `K${i}`, value: "1" }));
    const over = validateVariableEntriesDraft(many, KNOWN);
    expect(over.ok).toBe(false);
    expect(over.errorMessages.some((m) => m.includes("最多 200 项"))).toBe(true);
  });

  it("键名必须符合 ^[A-Za-z][A-Za-z0-9_]{0,63}$", () => {
    const bad = ["1abc", "a-b", "a b", "_abc", "", "A".repeat(65)];
    for (const key of bad) {
      const v = validateVariableEntriesDraft([{ key, value: "1" }], KNOWN);
      expect(v.ok).toBe(false);
      expect(v.errors.some((e) => e.field === "key" && e.index === 0)).toBe(true);
    }
    const okKey = validateVariableEntriesDraft([{ key: "A" + "b_1".repeat(21).slice(0, 63), value: "1" }], KNOWN);
    expect(okKey.ok).toBe(true);
  });

  it("重复键阻断并列出 duplicateKeys", () => {
    const v = validateVariableEntriesDraft(
      [
        { key: "ServerName", value: "A" },
        { key: "ServerName", value: "B" },
      ],
      KNOWN
    );
    expect(v.ok).toBe(false);
    expect(v.duplicateKeys).toEqual(["ServerName"]);
    expect(v.errors.some((e) => e.message.includes("重复变量名"))).toBe(true);
  });

  it("值不允许换行或空字符", () => {
    for (const value of ["a\nb", "a\rb", "a\x00b"]) {
      const v = validateVariableEntriesDraft([{ key: "ServerName", value }], KNOWN);
      expect(v.ok).toBe(false);
      expect(v.errors.some((e) => e.field === "value" && e.message.includes("换行或空字符"))).toBe(true);
    }
  });

  it("ServerName 禁止方括号", () => {
    const v1 = validateVariableEntriesDraft([{ key: "ServerName", value: "[CN] Room" }], KNOWN);
    expect(v1.ok).toBe(false);
    expect(v1.errorMessages.some((m) => m.includes("方括号"))).toBe(true);
    const v2 = validateVariableEntriesDraft([{ key: "ServerName", value: "Room]X" }], KNOWN);
    expect(v2.ok).toBe(false);
  });
});

describe("validateVariableEntriesDraft 防呆提示", () => {
  it("含 = 的键标出将自动套双引号，但仍可保存", () => {
    const v = validateVariableEntriesDraft(
      [
        { key: "ServerName", value: "Auto Balance point=ban" },
        { key: "Password", value: "abc=def" },
      ],
      KNOWN
    );
    expect(v.ok).toBe(true);
    expect(v.autoQuoteKeys).toEqual(["ServerName", "Password"]);
  });

  it("未知自定义键只温和提示，不阻断保存", () => {
    const v = validateVariableEntriesDraft(
      [
        { key: "ServerName", value: "Room" },
        { key: "CustomThing", value: "x" },
        { key: "AnotherCustom", value: "y" },
      ],
      KNOWN
    );
    expect(v.ok).toBe(true);
    expect(v.unknownKeys).toEqual(["CustomThing", "AnotherCustom"]);
  });

  it("缺失 knownVars 时回退到内置 KNOWN_SERVER_VARS", () => {
    expect(KNOWN_SERVER_VARS).toContain("AutoFillAI");
    expect(KNOWN_SERVER_VARS).toContain("CoopVsAI");
    expect(KNOWN_SERVER_VARS).toContain("Map");
    const v = validateVariableEntriesDraft(
      [
        { key: "AutoFillAI", value: "0" },
        { key: "Map", value: "_4x2_DarkStream_10vs10_CONQ" },
        { key: "WeirdCustomKey", value: "1" },
      ],
      null
    );
    expect(v.ok).toBe(true);
    expect(v.unknownKeys).toEqual(["WeirdCustomKey"]);
  });

  it("MapRotationType=0 未设 Map 时告警并给出标记", () => {
    const v = validateVariableEntriesDraft(
      [
        { key: "ServerName", value: "Room" },
        { key: "MapRotationType", value: "0" },
      ],
      KNOWN
    );
    expect(v.ok).toBe(true);
    expect(v.missingMapForFixedRotation).toBe(true);
    expect(v.warnings.some((w) => w.includes("MapRotationType=0"))).toBe(true);
  });

  it("MapRotationType=0 且 Map 为空字符串或空引号仍告警", () => {
    for (const mv of ["", '""', "   "]) {
      const v = validateVariableEntriesDraft(
        [
          { key: "MapRotationType", value: "0" },
          { key: "Map", value: mv },
        ],
        KNOWN
      );
      expect(v.missingMapForFixedRotation).toBe(true);
    }
  });

  it("MapRotationType=0 且设置了 Map 不告警", () => {
    const v = validateVariableEntriesDraft(
      [
        { key: "MapRotationType", value: "0" },
        { key: "Map", value: "_4x2_DarkStream_10vs10_CONQ" },
      ],
      KNOWN
    );
    expect(v.missingMapForFixedRotation).toBe(false);
    expect(v.warnings).toEqual([]);
  });

  it("MapRotationType 非 0 时未设 Map 不告警", () => {
    const v = validateVariableEntriesDraft([{ key: "MapRotationType", value: "1" }], KNOWN);
    expect(v.missingMapForFixedRotation).toBe(false);
    expect(v.warnings).toEqual([]);
  });
});

describe("applyVariablePreset 内置 4 个快捷预设", () => {
  it("no_ai 设置 AutoFillAI=0 NbIA=0 CoopVsAI=0 并保留其他键", () => {
    const res = applyVariablePreset(
      [
        { key: "ServerName", value: "Room" },
        { key: "AutoFillAI", value: "1" },
      ],
      "no_ai"
    );
    expect(res.entries).toEqual([
      { key: "ServerName", value: "Room" },
      { key: "AutoFillAI", value: "0" },
      { key: "NbIA", value: "0" },
      { key: "CoopVsAI", value: "0" },
    ]);
    expect(res.updatedKeys).toEqual(["AutoFillAI"]);
    expect(res.addedKeys).toEqual(["NbIA", "CoopVsAI"]);
    expect(res.notice).toContain("禁止自动补 AI");
  });

  it("seq_rotation 仅设置 MapRotationType=1 且不改变其他键顺序", () => {
    const res = applyVariablePreset(
      [
        { key: "ServerName", value: "Room" },
        { key: "MapRotationType", value: "0" },
        { key: "Map", value: "MapA" },
      ],
      "seq_rotation"
    );
    expect(res.entries).toEqual([
      { key: "ServerName", value: "Room" },
      { key: "MapRotationType", value: "1" },
      { key: "Map", value: "MapA" },
    ]);
    expect(res.updatedKeys).toEqual(["MapRotationType"]);
    expect(res.addedKeys).toEqual([]);
  });

  it("seq_rotation 缺少 MapRotationType 时追加到末尾", () => {
    const res = applyVariablePreset([{ key: "ServerName", value: "Room" }], "seq_rotation");
    expect(res.entries).toEqual([
      { key: "ServerName", value: "Room" },
      { key: "MapRotationType", value: "1" },
    ]);
    expect(res.addedKeys).toEqual(["MapRotationType"]);
  });

  it("lock_current_map 有 currentMap 时设置 MapRotationType=0 与 Map=当前图", () => {
    const res = applyVariablePreset(
      [
        { key: "ServerName", value: "Room" },
        { key: "MapRotationType", value: "2" },
        { key: "Map", value: "OldMap" },
      ],
      "lock_current_map",
      { currentMap: "_4x2_DarkStream_10vs10_CONQ" }
    );
    expect(res.entries).toEqual([
      { key: "ServerName", value: "Room" },
      { key: "MapRotationType", value: "0" },
      { key: "Map", value: "_4x2_DarkStream_10vs10_CONQ" },
    ]);
    expect(res.updatedKeys).toEqual(["MapRotationType", "Map"]);
    expect(res.addedKeys).toEqual([]);
    expect(res.notice).toContain("锁定当前地图");
    expect(res.notice).not.toContain("未获取到当前地图");
  });

  it("lock_current_map 无 currentMap 时仅设 MapRotationType=0 并给出提示", () => {
    const res = applyVariablePreset(
      [{ key: "ServerName", value: "Room" }],
      "lock_current_map",
      { currentMap: "" }
    );
    expect(res.entries).toEqual([
      { key: "ServerName", value: "Room" },
      { key: "MapRotationType", value: "0" },
    ]);
    expect(res.addedKeys).toEqual(["MapRotationType"]);
    expect(res.notice).toContain("未获取到当前地图");
  });

  it("lock_current_map 无 currentMap 时保留已有 Map 不覆盖", () => {
    const res = applyVariablePreset(
      [
        { key: "MapRotationType", value: "1" },
        { key: "Map", value: "KeepMe" },
      ],
      "lock_current_map"
    );
    expect(res.entries).toEqual([
      { key: "MapRotationType", value: "0" },
      { key: "Map", value: "KeepMe" },
    ]);
    expect(res.notice).toContain("未获取到当前地图");
  });

  it("std_10v10 完整写入 14 项征服标准并保留其他键", () => {
    const res = applyVariablePreset(
      [
        { key: "ServerName", value: "Room" },
        { key: "NbMaxPlayer", value: "8" },
      ],
      "std_10v10"
    );
    const map = Object.fromEntries(res.entries.map((e) => [e.key, e.value]));
    expect(res.entries[0]).toEqual({ key: "ServerName", value: "Room" });
    expect(res.entries[1]).toEqual({ key: "NbMaxPlayer", value: "20" });
    expect(map).toMatchObject({
      NbMaxPlayer: "20",
      NbMinPlayer: "20",
      MaxTeamSize: "10",
      DeltaMaxTeamSize: "10",
      GameType: "0",
      CombatRule: "2",
      InitMoney: "1500",
      TimeLimit: "3600",
      ScoreLimit: "2500",
      IncomeRate: "2",
      Upkeep: "0",
      AutoFillAI: "0",
      NbIA: "0",
      CoopVsAI: "0",
    });
    expect(res.entries).toHaveLength(15);
    expect(res.updatedKeys).toEqual(["NbMaxPlayer"]);
    expect(res.addedKeys).toHaveLength(13);
    expect(res.notice).toContain("10v10 征服标准");
  });

  it("套用预设不修改传入的原数组", () => {
    const input = [{ key: "AutoFillAI", value: "1" }];
    applyVariablePreset(input, "no_ai");
    expect(input).toEqual([{ key: "AutoFillAI", value: "1" }]);
  });
});
