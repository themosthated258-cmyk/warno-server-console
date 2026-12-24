// BUG-042：地图轮换池的纯函数工具。
// 页面上的 rotationPool 是「用户正在编辑的草稿」，rotationBaseline 是
// 「打开页面时服务器 maps.txt / maps.ini 里的真实值」。保存时把 baseline 作为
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

/** 两个轮换池是否完全一致（顺序敏感，因为 maps.txt / maps.ini 顺序就是轮换顺序） */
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

/** 轮换池来源是否为服务器真实落盘文件（maps.txt / maps.ini） */
export function isFileRotationSource(source?: string | null): boolean {
  return source === "maps.txt" || source === "maps.ini";
}

/** 解析本轮要读取/写入的轮换池文件名，默认 maps.txt */
export function resolveRotationFileName(
  source?: string | null,
  mapsFile?: string | null
): "maps.txt" | "maps.ini" {
  if (mapsFile === "maps.ini" || source === "maps.ini") return "maps.ini";
  return "maps.txt";
}

/**
 * 判断采集器返回的错误是否只是「轮换池文件尚未创建」（可新建写入），
 * 用于区别于找不到 settings 目录 / 读取权限异常（必须禁止覆盖）。
 */
export function isRotationMissingFileError(error?: string | null): boolean {
  if (typeof error !== "string" || !error.trim()) return false;
  return error.includes("不存在") && error.includes("maps.");
}

/** 只有目录缺失 / 读取失败等非「文件不存在」错误才禁止保存 */
export function canSaveRotationFile(
  mapsIniOk?: boolean,
  mapsIniError?: string | null
): boolean {
  if (
    mapsIniOk === false &&
    Boolean(mapsIniError) &&
    !isRotationMissingFileError(mapsIniError)
  ) {
    return false;
  }
  return true;
}

/**
 * 计算保存时传给后端的 expect：
 * 房间尚无 maps.txt 但列表来自日志推导时 expect 必须为空，
 * 否则新建文件会触发 agent 409 conflict 死循环。
 */
export function rotationExpectForSave(opts: {
  source?: string | null;
  mapsIniOk?: boolean;
  mapsIniError?: string | null;
  baseline: readonly string[];
}): string[] {
  if (opts.mapsIniOk === false && isRotationMissingFileError(opts.mapsIniError)) {
    return [];
  }
  return normalizeRotation(opts.baseline);
}

/** 刷新轮换池后统一生成 toast 文案与样式 */
export function formatRotationRefreshToast(opts: {
  count: number;
  source?: string | null;
  mapsFile?: string | null;
  mapsIniOk?: boolean;
  warning?: string | null;
}): { message: string; kind: "success" | "info" } {
  const file = resolveRotationFileName(opts.source, opts.mapsFile);
  if (isFileRotationSource(opts.source) && opts.mapsIniOk !== false) {
    return { message: `已重新读取服务器 ${file}（${opts.count} 张）`, kind: "success" };
  }
  if (opts.source === "demo") {
    return { message: `已刷新演示轮换池（${opts.count} 张）`, kind: "success" };
  }
  if (isRotationMissingFileError(opts.warning)) {
    return {
      message: `服务器尚未创建 ${file}（当前列表 ${opts.count} 张，保存后将自动创建）`,
      kind: "info",
    };
  }
  return {
    message: `已刷新轮换池（${opts.count} 张，${
      opts.warning || "采集器未返回真实地图池文件"
    }）`,
    kind: opts.mapsIniOk === false ? "info" : "success",
  };
}
