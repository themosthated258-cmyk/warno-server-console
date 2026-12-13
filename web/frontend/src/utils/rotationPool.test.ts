import { describe, expect, it } from "vitest";
import { droppedMaps, normalizeRotation, sameRotation } from "./rotationPool";

describe("normalizeRotation", () => {
  it("去空白、去重并保持顺序", () => {
    expect(normalizeRotation([" Hesse ", "DarkStream", "Hesse", ""])).toEqual([
      "Hesse",
      "DarkStream",
    ]);
  });

  it("非数组或非字符串项按空处理", () => {
    expect(normalizeRotation(undefined)).toEqual([]);
    expect(normalizeRotation(null)).toEqual([]);
    expect(normalizeRotation([1, null, "Hesse"])).toEqual(["Hesse"]);
  });
});

describe("sameRotation", () => {
  it("顺序不同视为不同", () => {
    expect(sameRotation(["A", "B"], ["B", "A"])).toBe(false);
  });

  it("忽略空白与重复", () => {
    expect(sameRotation(["A", " A ", "B"], ["A", "B"])).toBe(true);
  });

  it("空值与空数组等价", () => {
    expect(sameRotation(undefined, [])).toBe(true);
  });
});

describe("droppedMaps", () => {
  it("列出保存后会从服务器移除的地图", () => {
    expect(droppedMaps(["A", "B", "C"], ["C", "D"])).toEqual(["A", "B"]);
  });

  it("只增不删时为空", () => {
    expect(droppedMaps(["A"], ["A", "B"])).toEqual([]);
  });

  it("基准为空时为空", () => {
    expect(droppedMaps(undefined, ["A"])).toEqual([]);
  });
});
