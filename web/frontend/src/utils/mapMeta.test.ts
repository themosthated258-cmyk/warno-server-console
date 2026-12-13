import { describe, expect, it } from "vitest";
import { formatMapTitle, parseMapMeta } from "./mapMeta";

describe("mapMeta", () => {
  it("uses official WARNO Chinese mode names (征服 / 摧毁)", () => {
    expect(parseMapMeta("_2x2_Hesse_2vs2_CONQ", "CONQ")).toEqual({
      size: "2v2",
      modeKey: "CONQ",
      modeZh: "征服",
      badgeText: "2v2 · 征服",
    });
    expect(parseMapMeta("_3x3_Airport_10vs10_DEST", "DEST")).toEqual({
      size: "10v10",
      modeKey: "DEST",
      modeZh: "摧毁",
      badgeText: "10v10 · 摧毁",
    });
    expect(formatMapTitle("机场", "_3x3_Airport_10vs10_DEST")).toBe("机场（10v10 · 摧毁）");
    expect(formatMapTitle("黑森州", "_2x2_Hesse_1vs1_CONQ_DUEL")).toBe("黑森州（1v1 · 征服）");
  });
});
