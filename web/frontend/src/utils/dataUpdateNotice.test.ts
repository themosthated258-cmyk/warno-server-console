import { describe, expect, it } from "vitest";
import type { DataUpdateNotice } from "../types";
import {
  formatPollIntervalLabel,
  formatUpdateNoticeHeadline,
  shouldShowDataUpdateBanner,
} from "./dataUpdateNotice";

function makeNotice(overrides: Partial<DataUpdateNotice> = {}): DataUpdateNotice {
  return {
    checked_at: "2026-12-27T00:00:00Z",
    has_update: true,
    current_version: "r1",
    remote_version: "r2",
    remote_revision: 2,
    total_files: 10,
    changed_files: 3,
    unchanged_files: 7,
    changed_meta: ["meta/a.json", "meta/b.json"],
    changed_images_count: 1,
    estimated_download_bytes: 2048,
    headline: "",
    changelog_generated_at: null,
    changelog_summary: null,
    changelog_markdown: "",
    error: null,
    ...overrides,
  };
}

describe("dataUpdateNotice", () => {
  it("非超管恒不显示横幅", () => {
    expect(shouldShowDataUpdateBanner(false, makeNotice(), "")).toBe(false);
  });

  it("有新版且未忽略时显示", () => {
    expect(shouldShowDataUpdateBanner(true, makeNotice(), "")).toBe(true);
    expect(shouldShowDataUpdateBanner(true, makeNotice(), "r1")).toBe(true);
  });

  it("忽略旧版后隐藏，但推送更新版本后自动重新显示", () => {
    expect(shouldShowDataUpdateBanner(true, makeNotice({ remote_version: "r2" }), "r2")).toBe(
      false
    );
    expect(shouldShowDataUpdateBanner(true, makeNotice({ remote_version: "r3" }), "r2")).toBe(
      true
    );
  });

  it("has_update=false 时不显示", () => {
    expect(
      shouldShowDataUpdateBanner(true, makeNotice({ has_update: false }), "")
    ).toBe(false);
    expect(shouldShowDataUpdateBanner(true, null, "")).toBe(false);
  });

  it("格式化更新摘要与巡检周期", () => {
    expect(formatUpdateNoticeHeadline(makeNotice({ headline: "  新赛季更新  " }))).toBe(
      "新赛季更新"
    );
    expect(formatUpdateNoticeHeadline(makeNotice())).toBe(
      "元数据 2 项 / 图片 1 张（共 3 项变动）"
    );
    expect(formatPollIntervalLabel(86400)).toBe("每 24 小时");
    expect(formatPollIntervalLabel(300)).toBe("每 5 分钟");
    expect(formatPollIntervalLabel(undefined)).toBe("每 24 小时");
  });
});
