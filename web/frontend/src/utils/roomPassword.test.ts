import { describe, expect, it } from "vitest";
import {
  applyRoomPasswordUpdate,
  lookupRoomPassword,
  normalizeRoomPasswords,
  resolveRoomPasswordState,
} from "./roomPassword";

describe("normalizeRoomPasswords", () => {
  it("全量快照替换本地映射并清掉已清空的房间密码", () => {
    expect(
      normalizeRoomPasswords({
        "VPS1/warno-server1": "abc",
        "VPS1/warno-server2": "new",
      })
    ).toEqual({ "VPS1/warno-server1": "abc", "VPS1/warno-server2": "new" });
    expect(normalizeRoomPasswords({})).toEqual({});
  });

  it("丢弃空密码/空键并兼容 null/undefined", () => {
    expect(
      normalizeRoomPasswords({
        "VPS1/warno-server1": "  ",
        "VPS1/warno-server2": "pw2",
        "": "bad",
      })
    ).toEqual({ "VPS1/warno-server2": "pw2" });
    expect(normalizeRoomPasswords(null)).toEqual({});
    expect(normalizeRoomPasswords(undefined)).toEqual({});
  });
});

describe("lookupRoomPassword", () => {
  it("优先按全局唯一 room.id 命中，兼容单节点裸容器名键", () => {
    const map = { "VPS1/warno-server1": "id-pw", "warno-server2": "bare-pw" };
    expect(lookupRoomPassword(map, { id: "VPS1/warno-server1", container: "warno-server1" })).toBe("id-pw");
    expect(lookupRoomPassword(map, { id: "VPS1/warno-server2", container: "warno-server2" })).toBe("bare-pw");
    expect(lookupRoomPassword(map, { id: "VPS2/warno-server1", container: "warno-server1" })).toBe("");
    expect(lookupRoomPassword(null, { id: "VPS1/warno-server1" })).toBe("");
  });
});

describe("applyRoomPasswordUpdate", () => {
  it("设置与清除会同步更新/清理已有别名键", () => {
    const base = { "VPS1/warno-server1": "old", "warno-server1": "old" };
    const set = applyRoomPasswordUpdate(base, {
      roomKey: "VPS1/warno-server1",
      container: "warno-server1",
      password: "new",
    });
    expect(set).toEqual({ "VPS1/warno-server1": "new", "warno-server1": "new" });

    const cleared = applyRoomPasswordUpdate(set, {
      roomKey: "VPS1/warno-server1",
      container: "warno-server1",
      password: "",
    });
    expect(cleared).toEqual({});
  });

  it("多节点同名容器下清空/设置互不影响", () => {
    const base = { "VPS1/warno-server1": "a", "VPS2/warno-server1": "b" };
    const cleared = applyRoomPasswordUpdate(base, {
      roomKey: "VPS1/warno-server1",
      container: "warno-server1",
      password: "",
    });
    expect(cleared).toEqual({ "VPS2/warno-server1": "b" });

    const set = applyRoomPasswordUpdate(base, {
      roomKey: "VPS1/warno-server1",
      container: "warno-server1",
      password: "a2",
    });
    expect(set).toEqual({ "VPS1/warno-server1": "a2", "VPS2/warno-server1": "b" });
  });
});

describe("resolveRoomPasswordState", () => {
  it("态 A：明文可见，有复制；清除按钮取决于 room_ops 权限", () => {
    const viewer = resolveRoomPasswordState({
      plainPassword: "pw123",
      passwordSet: true,
      canRoomOps: false,
      canViewPlain: true,
    });
    expect(viewer).toEqual({
      state: "plain",
      plainText: "pw123",
      canCopy: true,
      canClear: false,
    });
    const admin = resolveRoomPasswordState({
      plainPassword: "pw123",
      passwordSet: true,
      canRoomOps: true,
      canViewPlain: true,
    });
    expect(admin.canCopy).toBe(true);
    expect(admin.canClear).toBe(true);
  });

  it("态 B：明文不可见但已设房密，仅 room_ops 可清除", () => {
    const viewer = resolveRoomPasswordState({
      plainPassword: "",
      passwordSet: true,
      canRoomOps: false,
      canViewPlain: true,
    });
    expect(viewer).toMatchObject({ state: "set_hidden", canCopy: false, canClear: false });
    const admin = resolveRoomPasswordState({
      plainPassword: "",
      passwordSet: true,
      canRoomOps: true,
      canViewPlain: true,
    });
    expect(admin).toMatchObject({ state: "set_hidden", canCopy: false, canClear: true });
  });

  it("态 C：未设置房密", () => {
    expect(
      resolveRoomPasswordState({
        plainPassword: "",
        passwordSet: false,
        canRoomOps: true,
        canViewPlain: true,
      })
    ).toEqual({ state: "unset", plainText: "", canCopy: false, canClear: false });
  });

  it("未登录/无权看明文时不泄露明文", () => {
    const hidden = resolveRoomPasswordState({
      plainPassword: "secret",
      passwordSet: true,
      canRoomOps: false,
      canViewPlain: false,
    });
    expect(hidden.state).toBe("set_hidden");
    expect(hidden.plainText).toBe("");
    expect(hidden.canCopy).toBe(false);
    expect(hidden.canClear).toBe(false);
  });
});
