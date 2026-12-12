import { describe, expect, it } from "vitest";
import { keyIntent, nextIndex, numberKeyIndex, type KeyLike } from "./keyboard";

function ev(key: string, mods: Partial<KeyLike> = {}): KeyLike {
  return { key, ctrlKey: false, altKey: false, metaKey: false, isComposing: false, repeat: false, ...mods };
}

describe("mini menu keyboard logic", () => {
  it("digit bound is 1 to 6: 0 and 7 to 9 never choose, even with 9 items", () => {
    expect(numberKeyIndex("0", 9)).toBe(-1);
    expect(numberKeyIndex("7", 9)).toBe(-1);
    expect(numberKeyIndex("8", 9)).toBe(-1);
    expect(numberKeyIndex("9", 9)).toBe(-1);
    expect(keyIntent(ev("7"), 0, 9)).toEqual({ kind: "none" });
    expect(keyIntent(ev("9"), 0, 5)).toEqual({ kind: "none" });
  });

  it("digit keys 6 to 9 do nothing for a 5-item list", () => {
    for (const k of ["6", "7", "8", "9", "0"]) {
      expect(numberKeyIndex(k, 5)).toBe(-1);
      expect(keyIntent(ev(k), 0, 5)).toEqual({ kind: "none" });
    }
  });

  it("ignores Ctrl, Alt and Meta combinations (no choose, no move)", () => {
    expect(keyIntent(ev("1", { ctrlKey: true }), 0, 5)).toEqual({ kind: "none" });
    expect(keyIntent(ev("2", { altKey: true }), 0, 5)).toEqual({ kind: "none" });
    expect(keyIntent(ev("3", { metaKey: true }), 0, 5)).toEqual({ kind: "none" });
    expect(keyIntent(ev("Enter", { ctrlKey: true }), 2, 5)).toEqual({ kind: "none" });
    expect(keyIntent(ev("ArrowDown", { altKey: true }), 0, 5)).toEqual({ kind: "none" });
    expect(keyIntent(ev("Home", { ctrlKey: true }), 3, 5)).toEqual({ kind: "none" });
    expect(keyIntent(ev("Escape", { ctrlKey: true }), 3, 5)).toEqual({ kind: "none" });
  });

  it("ignores key events during IME composition", () => {
    expect(keyIntent(ev("Enter", { isComposing: true }), 2, 5)).toEqual({ kind: "none" });
    expect(keyIntent(ev("2", { isComposing: true }), 0, 5)).toEqual({ kind: "none" });
    expect(keyIntent(ev("ArrowDown", { isComposing: true }), 0, 5)).toEqual({ kind: "none" });
  });

  it("ignores auto-repeat for choose (Enter and digits), keeps arrows", () => {
    expect(keyIntent(ev("Enter", { repeat: true }), 2, 5)).toEqual({ kind: "none" });
    expect(keyIntent(ev("1", { repeat: true }), 0, 5)).toEqual({ kind: "none" });
    expect(keyIntent(ev("ArrowDown", { repeat: true }), 0, 5)).toEqual({ kind: "move", index: 1 });
  });

  it("arrows move and wrap", () => {
    expect(nextIndex(0, "ArrowDown", 5)).toBe(1);
    expect(nextIndex(4, "ArrowDown", 5)).toBe(0);
    expect(nextIndex(0, "ArrowUp", 5)).toBe(4);
    expect(nextIndex(2, "ArrowUp", 5)).toBe(1);
  });

  it("Home and End jump to the ends", () => {
    expect(nextIndex(3, "Home", 5)).toBe(0);
    expect(nextIndex(1, "End", 5)).toBe(4);
  });

  it("other keys and empty menus do not move focus", () => {
    expect(nextIndex(0, "a", 5)).toBeNull();
    expect(nextIndex(0, "ArrowDown", 0)).toBeNull();
  });

  it("number keys pick items 1 to 6 only when the item exists", () => {
    expect(numberKeyIndex("1", 5)).toBe(0);
    expect(numberKeyIndex("5", 5)).toBe(4);
    expect(numberKeyIndex("6", 5)).toBe(-1);
    expect(numberKeyIndex("6", 6)).toBe(5);
    expect(numberKeyIndex("0", 6)).toBe(-1);
    expect(numberKeyIndex("Enter", 6)).toBe(-1);
  });

  it("Enter chooses the focused item, Escape dismisses", () => {
    expect(keyIntent(ev("Enter"), 2, 5)).toEqual({ kind: "choose", index: 2 });
    expect(keyIntent(ev("Escape"), 2, 5)).toEqual({ kind: "dismiss" });
    expect(keyIntent(ev("ArrowDown"), 2, 5)).toEqual({ kind: "move", index: 3 });
    expect(keyIntent(ev("3"), 0, 5)).toEqual({ kind: "choose", index: 2 });
    expect(keyIntent(ev("Tab"), 0, 5)).toEqual({ kind: "none" });
  });
});
