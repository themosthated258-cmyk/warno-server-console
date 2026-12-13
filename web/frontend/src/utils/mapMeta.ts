export type MapSizeFilter = "ALL" | "1v1" | "2v2" | "3v3" | "4v4" | "10v10";

export interface ParsedMapMeta {
  size: Exclude<MapSizeFilter, "ALL"> | "";
  modeKey: "CONQ" | "DEST" | "";
  modeZh: string;
  badgeText: string;
}

export function parseMapMeta(code: string, mode?: string): ParsedMapMeta {
  const c = String(code || "");
  const mSize = c.match(/(\d+)vs(\d+)/i);
  let size: ParsedMapMeta["size"] = "";
  if (mSize) {
    const label = `${mSize[1]}v${mSize[2]}`;
    if (label === "1v1" || label === "2v2" || label === "3v3" || label === "4v4" || label === "10v10") {
      size = label;
    }
  }
  const upMode = String(mode || "").toUpperCase();
  let modeKey: ParsedMapMeta["modeKey"] = "";
  if (upMode === "CONQ" || /_CONQ(?:_|$)/i.test(c)) modeKey = "CONQ";
  else if (upMode === "DEST" || /_DEST(?:_|$)/i.test(c)) modeKey = "DEST";
  const modeZh = modeKey === "CONQ" ? "征服" : modeKey === "DEST" ? "摧毁" : "";
  const parts = [size, modeZh].filter(Boolean);
  return { size, modeKey, modeZh, badgeText: parts.join(" · ") };
}

export function formatMapTitle(zh: string, code: string, mode?: string): string {
  const base = (zh || code || "").trim();
  const { badgeText } = parseMapMeta(code, mode);
  if (!badgeText) return base;
  return `${base}（${badgeText}）`;
}
