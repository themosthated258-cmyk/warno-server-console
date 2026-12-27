import { describe, expect, it } from "vitest";
import {
  decideUiBuildAction,
  formatDisplayVersion,
  isUserBusyEditing,
  SEEN_WHATS_NEW_KEY,
  shouldShowAppUpdateBanner,
  shouldShowWhatsNewModal,
  whatsNewSignature,
} from "./uiFreshness";
import type { AppUpdateNotice, WhatsNewResponse } from "../types";

function fakeDoc(opts: {
  tagName?: string;
  isContentEditable?: boolean;
  hasDialog?: boolean;
}): Document {
  const active = opts.tagName
    ? ({ tagName: opts.tagName, isContentEditable: Boolean(opts.isContentEditable) } as HTMLElement)
    : null;
  return {
    activeElement: active,
    querySelector: () => (opts.hasDialog ? ({} as Element) : null),
  } as unknown as Document;
}

function notice(overrides: Partial<AppUpdateNotice> = {}): AppUpdateNotice {
  return {
    current_version: "2.2.0",
    latest_version: "v2.3.0",
    has_update: true,
    release_url: "https://example.invalid/releases/v2.3.0",
    release_name: "v2.3.0",
    release_notes: "notes",
    published_at: "2026-01-01T00:00:00Z",
    checked_at: "2026-01-02T00:00:00Z",
    upgrade_command: "echo upgrade",
    error: null,
    ...overrides,
  };
}

describe("isUserBusyEditing", () => {
  it("returns true when confirm dialog is open even without document", () => {
    expect(isUserBusyEditing(true, null)).toBe(true);
    expect(isUserBusyEditing(true, undefined)).toBe(true);
  });

  it("returns false with no confirm and no document", () => {
    expect(isUserBusyEditing(false, null)).toBe(false);
  });

  it("detects input, textarea, select and contenteditable focus", () => {
    expect(isUserBusyEditing(false, fakeDoc({ tagName: "input" }))).toBe(true);
    expect(isUserBusyEditing(false, fakeDoc({ tagName: "TEXTAREA" }))).toBe(true);
    expect(isUserBusyEditing(false, fakeDoc({ tagName: "select" }))).toBe(true);
    expect(isUserBusyEditing(false, fakeDoc({ tagName: "DIV", isContentEditable: true }))).toBe(
      true
    );
  });

  it("detects dialogs in DOM", () => {
    expect(isUserBusyEditing(false, fakeDoc({ hasDialog: true }))).toBe(true);
  });

  it("returns false when focused element is a button and no dialog exists", () => {
    expect(isUserBusyEditing(false, fakeDoc({ tagName: "BUTTON" }))).toBe(false);
    expect(isUserBusyEditing(false, fakeDoc({}))).toBe(false);
  });
});

describe("decideUiBuildAction", () => {
  const base = {
    initialBuildId: "build-a",
    incomingBuildId: "build-b",
    busy: false,
    nowMs: 100_000,
    lastReloadAtMs: 0,
  };

  it("ignores empty or identical build ids", () => {
    expect(decideUiBuildAction({ ...base, initialBuildId: "" })).toBe("ignore");
    expect(decideUiBuildAction({ ...base, incomingBuildId: "" })).toBe("ignore");
    expect(decideUiBuildAction({ ...base, incomingBuildId: "build-a" })).toBe("ignore");
  });

  it("defers when user is busy", () => {
    expect(decideUiBuildAction({ ...base, busy: true })).toBe("defer_banner");
  });

  it("reloads immediately when idle and outside cooldown", () => {
    expect(decideUiBuildAction(base)).toBe("reload_now");
    expect(
      decideUiBuildAction({ ...base, lastReloadAtMs: 89_999, nowMs: 100_000, cooldownMs: 10_000 })
    ).toBe("reload_now");
    expect(
      decideUiBuildAction({ ...base, lastReloadAtMs: 50_000, nowMs: 100_000, cooldownMs: 10_000 })
    ).toBe("reload_now");
  });

  it("defers inside cooldown to guard against reload loops", () => {
    expect(
      decideUiBuildAction({ ...base, lastReloadAtMs: 90_001, nowMs: 100_000 })
    ).toBe("defer_banner");
    expect(
      decideUiBuildAction({ ...base, lastReloadAtMs: 95_000, nowMs: 100_000, cooldownMs: 10_000 })
    ).toBe("defer_banner");
    expect(
      decideUiBuildAction({ ...base, lastReloadAtMs: 99_000, nowMs: 100_000, cooldownMs: 5_000 })
    ).toBe("defer_banner");
  });
});

describe("shouldShowAppUpdateBanner", () => {
  it("shows only for superadmin with newer undismissed version", () => {
    expect(shouldShowAppUpdateBanner(true, notice(), "")).toBe(true);
    expect(shouldShowAppUpdateBanner(true, notice(), "v2.2.9")).toBe(true);
  });

  it("hides for non-superadmin, null notice, no update, or dismissed version", () => {
    expect(shouldShowAppUpdateBanner(false, notice(), "")).toBe(false);
    expect(shouldShowAppUpdateBanner(true, null, "")).toBe(false);
    expect(shouldShowAppUpdateBanner(true, notice({ has_update: false }), "")).toBe(false);
    expect(shouldShowAppUpdateBanner(true, notice({ latest_version: "" }), "")).toBe(false);
    expect(shouldShowAppUpdateBanner(true, notice(), "v2.3.0")).toBe(false);
  });
});

function whatsNew(overrides: Partial<WhatsNewResponse> = {}): WhatsNewResponse {
  return {
    ok: true,
    app_version: "0.8.0-beta.1",
    app_display_version: "0.8 Beta",
    ui_build_id: "build-1",
    release_name: "v0.8.0-beta.1",
    release_notes: "notes",
    release_url: "https://example.invalid/releases/v0.8.0-beta.1",
    published_at: "2026-01-01T00:00:00Z",
    data_version: "r217301",
    data_headline: "new data",
    data_changelog_markdown: "- change",
    data_changelog_generated_at: null,
    ...overrides,
  };
}

describe("formatDisplayVersion", () => {
  it("formats beta versions with and without a zero/missing patch", () => {
    expect(formatDisplayVersion("0.8.0-beta.1")).toBe("0.8 Beta");
    expect(formatDisplayVersion("v0.8-beta.1")).toBe("0.8 Beta");
    expect(formatDisplayVersion("  V0.8.1-BETA.2  ")).toBe("0.8.1 Beta");
  });

  it("strips leading v and trims other versions", () => {
    expect(formatDisplayVersion(" v1.2.3 ")).toBe("1.2.3");
    expect(formatDisplayVersion("0.8.0")).toBe("0.8.0");
    expect(formatDisplayVersion("")).toBe("");
    expect(formatDisplayVersion(null)).toBe("");
  });
});

describe("whatsNewSignature", () => {
  it("joins app and data versions and returns empty for null", () => {
    expect(whatsNewSignature(null)).toBe("");
    expect(whatsNewSignature(whatsNew())).toBe("0.8.0-beta.1|r217301");
    expect(whatsNewSignature(whatsNew({ app_version: "", data_version: "" }))).toBe("|");
  });
});

describe("shouldShowWhatsNewModal", () => {
  it("shows when info has unseen versions or content", () => {
    expect(SEEN_WHATS_NEW_KEY).toBe("warno_seen_whats_new");
    expect(shouldShowWhatsNewModal(whatsNew(), "")).toBe(true);
    expect(shouldShowWhatsNewModal(whatsNew(), "0.8.0-beta.1|r217300")).toBe(true);
    expect(shouldShowWhatsNewModal(whatsNew(), "0.7.0|r217301")).toBe(true);
  });

  it("hides for null, empty content, or already seen signature", () => {
    expect(shouldShowWhatsNewModal(null, "")).toBe(false);
    expect(shouldShowWhatsNewModal(whatsNew(), "0.8.0-beta.1|r217301")).toBe(false);
    expect(
      shouldShowWhatsNewModal(
        whatsNew({
          app_version: "",
          app_display_version: "",
          data_version: "",
          release_name: "",
          release_notes: "",
          data_headline: "",
          data_changelog_markdown: "",
        }),
        ""
      )
    ).toBe(false);
  });
});
