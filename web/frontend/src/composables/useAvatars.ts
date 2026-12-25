import { reactive } from "vue";
import { api } from "../api";

const STEAM64_RE = /^\d{17}$/;

/** 全局共享的 Steam64 -> 头像 URL 轻量缓存（仅存 80B URL 字符串，零图片内存占用） */
export const avatarUrlCache = reactive<Record<string, string>>({});
const requestedAt = new Map<string, number>();
let pendingBatch = new Set<string>();
let flushTimer: ReturnType<typeof setTimeout> | null = null;

export function setKnownAvatar(steam64?: string | null, url?: string | null) {
  const s = String(steam64 || "").trim();
  const u = String(url || "").trim();
  if (STEAM64_RE.test(s) && u) {
    avatarUrlCache[s] = u;
  }
}

export function prefetchAvatars(ids: Array<string | null | undefined>) {
  const now = Date.now();
  let added = false;
  for (const raw of ids) {
    const s = String(raw || "").trim();
    if (!STEAM64_RE.test(s)) continue;
    if (avatarUrlCache[s]) continue;
    const prev = requestedAt.get(s) || 0;
    // 15 秒内已向服务端查过且未命中则暂缓，等服务端后台拉完再试
    if (now - prev < 15_000) continue;
    pendingBatch.add(s);
    added = true;
  }
  if (!added || flushTimer) return;
  flushTimer = setTimeout(() => {
    flushTimer = null;
    const batch = Array.from(pendingBatch).slice(0, 60);
    pendingBatch = new Set(Array.from(pendingBatch).slice(60));
    const ts = Date.now();
    for (const id of batch) requestedAt.set(id, ts);
    if (!batch.length) return;
    api
      .getAvatars(batch)
      .then((res) => {
        const map = res?.avatars || {};
        for (const [k, v] of Object.entries(map)) {
          if (v) avatarUrlCache[k] = v;
        }
      })
      .catch(() => {
        // 离线或演示模式静默降级为首字母头像
      });
  }, 120);
}
