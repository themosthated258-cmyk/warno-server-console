import type { DataUpdateNotice } from "../types";

export const DISMISSED_DATA_VERSION_KEY = "warno_dismissed_data_ver";

export function shouldShowDataUpdateBanner(
  isSuperAdmin: boolean,
  notice: DataUpdateNotice | null,
  dismissedVersion: string
): boolean {
  return (
    isSuperAdmin &&
    Boolean(notice?.has_update) &&
    Boolean(notice?.remote_version) &&
    notice!.remote_version !== dismissedVersion
  );
}

export function formatUpdateNoticeHeadline(notice: DataUpdateNotice): string {
  const explicit = notice.headline?.trim();
  if (explicit) return explicit;
  return `元数据 ${notice.changed_meta?.length || 0} 项 / 图片 ${
    notice.changed_images_count || 0
  } 张（共 ${notice.changed_files || 0} 项变动）`;
}

export function formatPollIntervalLabel(secs?: number): string {
  const value =
    typeof secs === "number" && Number.isFinite(secs) && secs > 0 ? secs : 86400;
  if (value < 3600) {
    const minutes = Math.max(1, Math.round(value / 60));
    return `每 ${minutes} 分钟`;
  }
  const hours = Math.max(1, Math.round(value / 3600));
  return `每 ${hours} 小时`;
}
