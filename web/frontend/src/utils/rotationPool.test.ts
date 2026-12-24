import { describe, expect, it } from "vitest";
import {
  canSaveRotationFile,
  droppedMaps,
  formatRotationRefreshToast,
  isFileRotationSource,
  isRotationMissingFileError,
  normalizeRotation,
  resolveRotationFileName,
  rotationExpectForSave,
  sameRotation,
} from "./rotationPool";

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

describe("isFileRotationSource", () => {
  it("maps.txt 与 maps.ini 为真实文件来源", () => {
    expect(isFileRotationSource("maps.txt")).toBe(true);
    expect(isFileRotationSource("maps.ini")).toBe(true);
  });

  it("demo / log / 空值不是文件来源", () => {
    expect(isFileRotationSource("demo")).toBe(false);
    expect(isFileRotationSource("log")).toBe(false);
    expect(isFileRotationSource(null)).toBe(false);
    expect(isFileRotationSource(undefined)).toBe(false);
  });
});

describe("resolveRotationFileName", () => {
  it("默认返回 maps.txt", () => {
    expect(resolveRotationFileName("maps.txt", "maps.txt")).toBe("maps.txt");
    expect(resolveRotationFileName("log")).toBe("maps.txt");
    expect(resolveRotationFileName(undefined, undefined)).toBe("maps.txt");
  });

  it("mapsFile 或 source 为 maps.ini 时返回 maps.ini", () => {
    expect(resolveRotationFileName("maps.txt", "maps.ini")).toBe("maps.ini");
    expect(resolveRotationFileName("maps.ini")).toBe("maps.ini");
    expect(resolveRotationFileName("log", "maps.ini")).toBe("maps.ini");
  });
});

describe("isRotationMissingFileError", () => {
  it("识别 maps.txt / maps.ini 不存在", () => {
    expect(isRotationMissingFileError("maps.txt 不存在")).toBe(true);
    expect(isRotationMissingFileError("maps.ini 不存在")).toBe(true);
  });

  it("目录缺失、读取权限异常、空值均不视为文件不存在", () => {
    expect(isRotationMissingFileError("找不到 settings 目录")).toBe(false);
    expect(isRotationMissingFileError("maps.txt 读取权限不足")).toBe(false);
    expect(isRotationMissingFileError("permission denied")).toBe(false);
    expect(isRotationMissingFileError("")).toBe(false);
    expect(isRotationMissingFileError(null)).toBe(false);
    expect(isRotationMissingFileError(undefined)).toBe(false);
  });
});

describe("canSaveRotationFile", () => {
  it("文件不存在时允许保存", () => {
    expect(canSaveRotationFile(false, "maps.txt 不存在")).toBe(true);
    expect(canSaveRotationFile(false, "maps.ini 不存在")).toBe(true);
  });

  it("目录缺失 / 读取失败时禁止保存", () => {
    expect(canSaveRotationFile(false, "找不到 settings 目录")).toBe(false);
    expect(canSaveRotationFile(false, "maps.txt 读取失败")).toBe(false);
  });

  it("mapsIniOk 非 false 或错误为空时允许保存", () => {
    expect(canSaveRotationFile(true, "任意错误")).toBe(true);
    expect(canSaveRotationFile(undefined, "任意错误")).toBe(true);
    expect(canSaveRotationFile(false, "")).toBe(true);
    expect(canSaveRotationFile(false, null)).toBe(true);
  });
});

describe("rotationExpectForSave", () => {
  it("文件不存在时 expect 为空数组", () => {
    expect(
      rotationExpectForSave({
        source: "log",
        mapsIniOk: false,
        mapsIniError: "maps.txt 不存在",
        baseline: [" A ", "B", "A"],
      })
    ).toEqual([]);
  });

  it("正常情况返回归一化后的 baseline", () => {
    expect(
      rotationExpectForSave({
        source: "maps.ini",
        mapsIniOk: true,
        mapsIniError: "",
        baseline: [" A ", "B", "A"],
      })
    ).toEqual(["A", "B"]);
  });

  it("读取失败（非文件不存在）仍返回归一化 baseline", () => {
    expect(
      rotationExpectForSave({
        source: "log",
        mapsIniOk: false,
        mapsIniError: "找不到 settings 目录",
        baseline: ["A", "B"],
      })
    ).toEqual(["A", "B"]);
  });
});

describe("formatRotationRefreshToast", () => {
  it("maps.txt 成功读取", () => {
    expect(
      formatRotationRefreshToast({
        count: 3,
        source: "maps.txt",
        mapsFile: "maps.txt",
        mapsIniOk: true,
      })
    ).toEqual({ message: "已重新读取服务器 maps.txt（3 张）", kind: "success" });
  });

  it("maps.ini 成功读取", () => {
    expect(
      formatRotationRefreshToast({
        count: 2,
        source: "maps.ini",
        mapsFile: "maps.ini",
        mapsIniOk: true,
      })
    ).toEqual({ message: "已重新读取服务器 maps.ini（2 张）", kind: "success" });
  });

  it("demo 来源", () => {
    expect(
      formatRotationRefreshToast({ count: 4, source: "demo", mapsIniOk: true })
    ).toEqual({ message: "已刷新演示轮换池（4 张）", kind: "success" });
  });

  it("文件尚未创建", () => {
    expect(
      formatRotationRefreshToast({
        count: 5,
        source: "log",
        mapsFile: "maps.txt",
        mapsIniOk: false,
        warning: "maps.txt 不存在",
      })
    ).toEqual({
      message: "服务器尚未创建 maps.txt（当前列表 5 张，保存后将自动创建）",
      kind: "info",
    });
  });

  it("旧采集器日志推导且无 warning", () => {
    expect(
      formatRotationRefreshToast({
        count: 1,
        source: "log",
        mapsIniOk: false,
        warning: "",
      })
    ).toEqual({
      message: "已刷新轮换池（1 张，采集器未返回真实地图池文件）",
      kind: "info",
    });
  });

  it("非文件来源但有 warning 且 mapsIniOk 非 false 时为 success", () => {
    expect(
      formatRotationRefreshToast({
        count: 2,
        source: "log",
        mapsIniOk: true,
        warning: "旧版采集器 /maps 404",
      })
    ).toEqual({
      message: "已刷新轮换池（2 张，旧版采集器 /maps 404）",
      kind: "success",
    });
  });
});
