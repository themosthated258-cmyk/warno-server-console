import type { AppUpdateNotice, WhatsNewResponse } from "../types";

export const SEEN_WHATS_NEW_KEY = "warno_seen_whats_new";

export function formatDisplayVersion(raw?: string | null): string {
  const cleaned = String(raw ?? "")
    .trim()
    .replace(/^[vV]/, "");
  if (!cleaned) return "";
  const match = cleaned.match(/^(\d+)\.(\d+)(?:\.(\d+))?-beta/i);
  if (match) {
    const major = match[1];
    const minor = match[2];
    const patch = match[3];
    if (!patch || patch === "0") return `${major}.${minor} Beta`;
    return `${major}.${minor}.${patch} Beta`;
  }
  return cleaned;
}

export function whatsNewSignature(info: WhatsNewResponse | null): string {
  if (!info) return "";
  return `${info.app_version || ""}|${info.data_version || ""}`;
}

export function shouldShowWhatsNewModal(
  info: WhatsNewResponse | null,
  seenSignature: string
): boolean {
  if (!info) return false;
  const sig = whatsNewSignature(info);
  if (!sig || sig === seenSignature) return false;
  return Boolean(
    info.app_version ||
      info.app_display_version ||
      info.data_version ||
      info.release_name ||
      info.release_notes ||
      info.data_headline ||
      info.data_changelog_markdown
  );
}

export function isUserBusyEditing(hasConfirmOpen: boolean, doc?: Document | null): boolean {
  if (hasConfirmOpen) return true;
  if (!doc) return false;
  const active = doc.activeElement as HTMLElement | null;
  if (active) {
    const tag = active.tagName ? active.tagName.toUpperCase() : "";
    if (
      tag === "INPUT" ||
      tag === "TEXTAREA" ||
      tag === "SELECT" ||
      Boolean(active.isContentEditable)
    ) {
      return true;
    }
  }
  if (doc.querySelector('[role="dialog"], [aria-modal="true"], .modal-backdrop')) {
    return true;
  }
  return false;
}

export function decideUiBuildAction(opts: {
  initialBuildId: string;
  incomingBuildId: string;
  busy: boolean;
  nowMs: number;
  lastReloadAtMs: number;
  cooldownMs?: number;
}): "ignore" | "reload_now" | "defer_banner" {
  const { initialBuildId, incomingBuildId, busy, nowMs, lastReloadAtMs, cooldownMs } = opts;
  if (!initialBuildId || !incomingBuildId || initialBuildId === incomingBuildId) {
    return "ignore";
  }
  if (busy) return "defer_banner";
  const cooldown = cooldownMs ?? 10_000;
  if (lastReloadAtMs > 0 && nowMs - lastReloadAtMs < cooldown) {
    return "defer_banner";
  }
  return "reload_now";
}

export function shouldShowAppUpdateBanner(
  isSuperAdmin: boolean,
  notice: AppUpdateNotice | null,
  dismissedVersion: string
): boolean {
  return (
    isSuperAdmin &&
    Boolean(notice?.has_update) &&
    Boolean(notice?.latest_version) &&
    notice!.latest_version !== dismissedVersion
  );
}
