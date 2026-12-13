/** BUG-040：把封禁到期时间戳换成人话「剩余 X 天 / 剩余 X 小时 / 永久 / 已过期」 */

/** 2038 上限附近的钳制值，一律按永久显示 */
export const PERMANENT_TS = 2147000000;

export type RemainingTone = "permanent" | "expired" | "soon" | "normal";

export interface RemainingInfo {
  text: string;
  tone: RemainingTone;
}

export function formatRemainingDays(
  endTs: string | number,
  nowSec: number = Date.now() / 1000
): RemainingInfo {
  const n = Number(endTs);
  if (!Number.isFinite(n) || n <= 0) return { text: "未知", tone: "normal" };
  if (n >= PERMANENT_TS) return { text: "永久", tone: "permanent" };
  if (n <= nowSec) return { text: "已过期", tone: "expired" };
  const diff = n - nowSec;
  if (diff < 86400) {
    const h = Math.max(1, Math.floor(diff / 3600));
    return { text: `剩余 ${h} 小时`, tone: "soon" };
  }
  const d = Math.floor(diff / 86400);
  return { text: `剩余 ${d} 天`, tone: "normal" };
}
