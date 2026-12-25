import { describe, expect, it } from "vitest";
import { GAME_FIELDS } from "./gamefields";

const byVar = (name: string) => GAME_FIELDS.find((f) => f.var === name);

describe("GAME_FIELDS 出生点与加载时间字段", () => {
  it("新增 MustRandomizeStartingPoints 枚举字段与选项", () => {
    const f = byVar("MustRandomizeStartingPoints");
    expect(f).toBeTruthy();
    expect(f?.kind).toBe("enum");
    expect(f?.options).toEqual([
      [0, "0 - 关闭"],
      [1, "1 - 开启（每局随机）"],
    ]);
    expect(f?.hint).toContain("InverseSpawnPoints = 0");
    expect(f?.hint).toContain("InverseSpawnPoints = 1");
    expect(f?.hint).toContain("跳过每局随机出生点");
  });

  it("InverseSpawnPoints 提示区分默认出生点与永久固定反转", () => {
    const f = byVar("InverseSpawnPoints");
    expect(f).toBeTruthy();
    expect(f?.hint).toContain("地图默认阵营出生点");
    expect(f?.hint).toContain("永久固定反转");
    expect(f?.hint).toContain("不会每局自动轮换");
    expect(f?.hint).toContain("MustRandomizeStartingPoints");
  });

  it("LoadingTimeMax 提示明确的 invalid value 拒绝语义", () => {
    const f = byVar("LoadingTimeMax");
    expect(f).toBeTruthy();
    expect(f?.hint).toContain("至少 60 秒");
    expect(f?.hint).toContain("invalid value");
    expect(f?.hint).toContain("120");
  });

  it("IncomeRate 展示原生 WARNO 倍率与征服每跳分值", () => {
    const f = byVar("IncomeRate");
    expect(f).toBeTruthy();
    expect(f?.options).toEqual([
      [0, "0 - 无收入 (x0 · +0分)"],
      [1, "1 - 极低 (x0.5 · +130分)"],
      [2, "2 - 低 (x0.75 · +195分)"],
      [3, "3 - 正常 (x1.0 · +260分)"],
      [4, "4 - 高 (x1.25 · +325分)"],
      [5, "5 - 极高 (x1.5 · +390分)"],
    ]);
  });
});
