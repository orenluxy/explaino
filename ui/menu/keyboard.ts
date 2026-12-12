// Pure keyboard logic for the mini menu. No DOM, no Svelte: tested in keyboard.test.ts.
// Items are addressed by index 0..count-1. Number keys "1".."6" pick item 1..6 when it exists.

export type MenuKeyIntent =
  | { kind: "move"; index: number }
  | { kind: "choose"; index: number }
  | { kind: "dismiss" }
  | { kind: "none" };

/** Index after an arrow, Home or End key. Wraps at both ends. Null when the key does not move focus. */
export function nextIndex(current: number, key: string, count: number): number | null {
  if (count <= 0) return null;
  switch (key) {
    case "ArrowDown":
      return (current + 1) % count;
    case "ArrowUp":
      return (current - 1 + count) % count;
    case "Home":
      return 0;
    case "End":
      return count - 1;
    default:
      return null;
  }
}

/** Index for a number key "1".."6", or -1 when the key is not a number or is past the last item. */
export function numberKeyIndex(key: string, count: number): number {
  if (!/^[1-6]$/.test(key)) return -1;
  const index = Number(key) - 1;
  return index < count ? index : -1;
}

/** The parts of a KeyboardEvent the menu reads. KeyboardEvent satisfies it structurally. */
export interface KeyLike {
  key: string;
  ctrlKey: boolean;
  altKey: boolean;
  metaKey: boolean;
  isComposing: boolean;
  repeat: boolean;
}

/**
 * Full key decision: focus move, choose the focused item (Enter or a digit), dismiss (Escape), or nothing.
 * Ctrl, Alt and Meta combinations and IME composition are never menu keys. Auto-repeat never chooses,
 * so holding Enter cannot fire an action twice.
 */
export function keyIntent(event: KeyLike, current: number, count: number): MenuKeyIntent {
  if (event.ctrlKey || event.altKey || event.metaKey || event.isComposing) return { kind: "none" };
  const key = event.key;
  if (key === "Escape") return { kind: "dismiss" };
  if (key === "Enter") return event.repeat ? { kind: "none" } : { kind: "choose", index: current };
  const moved = nextIndex(current, key, count);
  if (moved !== null) return { kind: "move", index: moved };
  const numbered = numberKeyIndex(key, count);
  if (numbered >= 0) return event.repeat ? { kind: "none" } : { kind: "choose", index: numbered };
  return { kind: "none" };
}
