import type { AppUpdateNotice } from "../types";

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
