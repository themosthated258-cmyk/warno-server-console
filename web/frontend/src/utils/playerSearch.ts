/**
 * 玩家/封禁记录模糊搜索工具。
 *
 * 解决历史桌面端与简单 includes() 搜索的漏命中问题：
 * 例如玩家名为 `#DDR Chang Wei`、`[DDR] Chang_Wei` 或含全角字符/零宽字符时，
 * 搜索 `DDR`、`CHANG`、`wei`、`ddr wei`、`#ddr`、`＃ＤＤＲ`、`ddrchang` 均可稳定命中。
 */

const ZERO_WIDTH_RE = /[\u200B-\u200D\uFEFF]/g;
const SEP_SYMBOLS_RE = /[#\[\](){}<>_.,/\\|·:：~!@$%^&*+=`'"?-]+/g;

export function normalizeSearchRaw(input: unknown): string {
  if (input === null || input === undefined) return "";
  return String(input)
    .normalize("NFKC")
    .replace(ZERO_WIDTH_RE, "")
    .toLowerCase()
    .trim();
}

export function normalizeSearchClean(input: unknown): string {
  return normalizeSearchRaw(input)
    .replace(SEP_SYMBOLS_RE, " ")
    .replace(/\s+/g, " ")
    .trim();
}

export function normalizeSearchCompact(input: unknown): string {
  return normalizeSearchClean(input).replace(/\s+/g, "");
}

/**
 * 判断候选字段集合是否命中查询串。
 * - 支持忽略大小写、全角/半角 NFKC 归一、零宽字符清理；
 * - 支持多关键词拆词（空格或标点分隔的每个词都命中即可，不要求连续）；
 * - 支持带或不带 `#`、`[]`、`_`、`-` 等前缀/符号，以及去空格紧凑匹配。
 */
export function matchesFuzzyQuery(
  query: string,
  fields: Array<string | number | null | undefined>
): boolean {
  const rawQ = normalizeSearchRaw(query);
  if (!rawQ) return true;

  const cleanQ = normalizeSearchClean(query);
  const compactQ = normalizeSearchCompact(query);

  const rawValues: string[] = [];
  const cleanValues: string[] = [];
  const compactValues: string[] = [];

  for (const f of fields) {
    if (f === null || f === undefined || f === "") continue;
    const r = normalizeSearchRaw(f);
    if (!r) continue;
    rawValues.push(r);
    const c = normalizeSearchClean(f);
    if (c) cleanValues.push(c);
    const cp = c.replace(/\s+/g, "");
    if (cp) compactValues.push(cp);
  }

  if (!rawValues.length) return false;

  const joinedRaw = rawValues.join(" ");
  const joinedClean = cleanValues.join(" ");
  const joinedCompact = compactValues.join("");

  // 1. 整体直配（raw / clean / compact）
  if (joinedRaw.includes(rawQ)) return true;
  if (cleanQ && joinedClean.includes(cleanQ)) return true;
  if (compactQ && joinedCompact.includes(compactQ)) return true;

  // 2. 多词拆词全命中（如 "#DDR Chang Wei" 搜 "ddr wei" 或 "chang ddr"）
  const tokens = (cleanQ || rawQ).split(/\s+/).filter(Boolean);
  if (tokens.length > 1) {
    return tokens.every(
      (tok) =>
        joinedRaw.includes(tok) ||
        joinedClean.includes(tok) ||
        joinedCompact.includes(tok)
    );
  }

  return false;
}
