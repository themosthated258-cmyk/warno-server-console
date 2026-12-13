import { describe, expect, it } from "vitest";
import { matchesFuzzyQuery } from "./playerSearch";

describe("matchesFuzzyQuery", () => {
  const fields = ["#DDR Chang Wei", "Chang_Wei_Old", "104829", "76561198012345678", "西德第5装甲师"];

  it("matches #DDR Chang Wei with DDR / CHANG / wei regardless of case or # prefix", () => {
    expect(matchesFuzzyQuery("DDR", fields)).toBe(true);
    expect(matchesFuzzyQuery("ddr", fields)).toBe(true);
    expect(matchesFuzzyQuery("#ddr", fields)).toBe(true);
    expect(matchesFuzzyQuery("CHANG", fields)).toBe(true);
    expect(matchesFuzzyQuery("wei", fields)).toBe(true);
  });

  it("matches multi-token, reordered, compact, and fullwidth queries", () => {
    expect(matchesFuzzyQuery("ddr wei", fields)).toBe(true);
    expect(matchesFuzzyQuery("wei ddr", fields)).toBe(true);
    expect(matchesFuzzyQuery("ddrchang", fields)).toBe(true);
    expect(matchesFuzzyQuery("＃ＤＤＲ", fields)).toBe(true);
    expect(matchesFuzzyQuery("chang 104829", fields)).toBe(true);
  });

  it("matches original name, Eugen ID, SteamID, and division name", () => {
    expect(matchesFuzzyQuery("old", fields)).toBe(true);
    expect(matchesFuzzyQuery("104829", fields)).toBe(true);
    expect(matchesFuzzyQuery("76561198012345678", fields)).toBe(true);
    expect(matchesFuzzyQuery("第5装甲", fields)).toBe(true);
  });

  it("returns false for unrelated query", () => {
    expect(matchesFuzzyQuery("nato_ghost", fields)).toBe(false);
    expect(matchesFuzzyQuery("ddr ghost", fields)).toBe(false);
  });
});
