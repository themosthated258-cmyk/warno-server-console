import { describe, expect, it } from "vitest";
import { PERMANENT_TS, formatRemainingDays } from "./banTime";

const NOW = 1_700_000_000; // 固定「现在」，避免测试随时间漂移

describe("formatRemainingDays (BUG-040)", () => {
  it("2038 钳制上限按永久显示", () => {
    expect(formatRemainingDays(PERMANENT_TS, NOW)).toEqual({ text: "永久", tone: "permanent" });
    expect(formatRemainingDays(2147483647, NOW)).toEqual({ text: "永久", tone: "permanent" });
  });

  it("已过期的封禁显示已过期", () => {
    expect(formatRemainingDays(NOW - 1, NOW)).toEqual({ text: "已过期", tone: "expired" });
    expect(formatRemainingDays(NOW, NOW)).toEqual({ text: "已过期", tone: "expired" });
  });

  it("不足 24 小时显示剩余小时", () => {
    expect(formatRemainingDays(NOW + 3600 * 5, NOW)).toEqual({ text: "剩余 5 小时", tone: "soon" });
    // 不足 1 小时也至少显示 1 小时，不出现「剩余 0 小时」
    expect(formatRemainingDays(NOW + 600, NOW)).toEqual({ text: "剩余 1 小时", tone: "soon" });
  });

  it("满 24 小时以上显示剩余天数", () => {
    expect(formatRemainingDays(NOW + 86400 * 81, NOW)).toEqual({ text: "剩余 81 天", tone: "normal" });
    expect(formatRemainingDays(NOW + 86400, NOW)).toEqual({ text: "剩余 1 天", tone: "normal" });
  });

  it("非法或零值不会崩", () => {
    expect(formatRemainingDays("abc", NOW)).toEqual({ text: "未知", tone: "normal" });
    expect(formatRemainingDays(0, NOW)).toEqual({ text: "未知", tone: "normal" });
    expect(formatRemainingDays("", NOW)).toEqual({ text: "未知", tone: "normal" });
  });

  it("字符串时间戳与数字等价（后端下发的是字符串）", () => {
    expect(formatRemainingDays(String(NOW + 86400 * 3), NOW)).toEqual({
      text: "剩余 3 天",
      tone: "normal",
    });
  });
});
