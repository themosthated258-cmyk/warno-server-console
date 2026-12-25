import { reactive } from "vue";
import { api } from "../api";

const STEAM64_RE = /^\d{17}$/;

/** 全局共享的 Steam64 -> 头像 URL 轻量缓存（仅存 80B URL 字符串，零图片内存占用） */
export const avatarUrlCache = reactive<Record<string, string>>({});
const requestedAt = new Map<string, number>();
const retryAttempts = new Map<string, number>();
let pendingBatch = new Set<string>();
let flushTimer: ReturnType<typeof setTimeout> | null = null;

export function setKnownAvatar(steam64?: string | null, url?: string | null) {
  const s = String(steam64 || "").trim();
  const u = String(url || "").trim();
  if (STEAM64_RE.test(s) && u) {
    avatarUrlCache[s] = u;
    retryAttempts.delete(s);
  }
}

function enqueueBatch(ids: string[]) {
  let added = false;
  for (const id of ids) {
    if (!avatarUrlCache[id]) {
      pendingBatch.add(id);
      added = true;
    }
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
          if (v) {
            avatarUrlCache[k] = v;
            retryAttempts.delete(k);
          }
        }
        // 对服务端刚入队还在后台拉取的头像，2.5s / 6s 自动静默补刷 2 次，无需手动刷新页面
        const missing = batch.filter((id) => !avatarUrlCache[id]);
        if (missing.length > 0) {
          const retryNow: string[] = [];
          let maxAttempt = 0;
          for (const id of missing) {
            const n = (retryAttempts.get(id) || 0) + 1;
            if (n <= 2) {
              retryAttempts.set(id, n);
              retryNow.push(id);
              if (n > maxAttempt) maxAttempt = n;
            }
          }
          if (retryNow.length > 0) {
            const delay = maxAttempt <= 1 ? 2500 : 6000;
            setTimeout(() => {
              enqueueBatch(retryNow);
            }, delay);
          }
        }
      })
      .catch(() => {
        // 离线或演示模式静默降级为首字母头像
      });
  }, 100);
}

export function prefetchAvatars(ids: Array<string | null | undefined>) {
  const now = Date.now();
  const toFetch: string[] = [];
  for (const raw of ids) {
    const s = String(raw || "").trim();
    if (!STEAM64_RE.test(s)) continue;
    if (avatarUrlCache[s]) continue;
    const prev = requestedAt.get(s) || 0;
    if (now - prev < 15_000) continue;
    retryAttempts.set(s, 0);
    toFetch.push(s);
  }
  if (toFetch.length > 0) {
    enqueueBatch(toFetch);
  }
}
