// BUG-042：地图轮换池的纯函数工具。
// 页面上的 rotationPool 是「用户正在编辑的草稿」，rotationBaseline 是
// 「打开页面时服务器 maps.ini 里的真实值」。保存时把 baseline 作为
// expect 发给后端，服务器上的值变了就会 409，避免用旧页面覆盖别人的修改。

/** 去空白、去重、保持顺序；非法输入按空数组处理 */
export function normalizeRotation(maps?: readonly unknown[] | null): string[] {
  const out: string[] = [];
  for (const raw of maps || []) {
    if (typeof raw !== "string") continue;
    const code = raw.trim();
    if (!code || out.includes(code)) continue;
    out.push(code);
  }
  return out;
}

/** 两个轮换池是否完全一致（顺序敏感，因为 maps.ini 顺序就是轮换顺序） */
export function sameRotation(
  a?: readonly unknown[] | null,
  b?: readonly unknown[] | null
): boolean {
  const left = normalizeRotation(a);
  const right = normalizeRotation(b);
  if (left.length !== right.length) return false;
  return left.every((code, i) => code === right[i]);
}

/** 以服务器现有轮换池为基准，算出这次保存会移除哪些地图 */
export function droppedMaps(
  baseline?: readonly unknown[] | null,
  next?: readonly unknown[] | null
): string[] {
  const nextSet = new Set(normalizeRotation(next));
  return normalizeRotation(baseline).filter((code) => !nextSet.has(code));
}
