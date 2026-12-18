// Send-once gate for the mini menu. Pure: no DOM, no Svelte, so it is tested in menu-state.test.ts.
// The first choose or dismiss wins. If the backend call rejects, the gate resets, so the user can retry
// or press Escape. The error is not logged or shown: it can carry user text.

import type { MenuAction, MenuIpc } from "./ipc";

export type MenuResult = "" | "dismiss" | MenuAction;

export interface MenuGate {
  choose(action: MenuAction): Promise<void>;
  dismiss(): Promise<void>;
  /** A new open of the same page: forget the last choice so the next one is accepted. */
  reset(): void;
  readonly chosen: MenuResult;
}

/** Click-away guard. A focusout counts as a dismiss only when the window really had focus after this open
 *  and the grace period is over. Opened from the tray, the native tray menu closing steals focus right
 *  after the window is shown; that first focusout is not the user clicking away. */
export const FOCUS_GRACE_MS = 250;

export interface FocusGuard {
  /** The menu was (re)opened at `now` (ms). */
  open(now: number): void;
  /** The window received focus after the last open. */
  focused(): void;
  /** True when a focusout at `now` is a real click-away. */
  shouldDismiss(now: number): boolean;
  /** Ms left of the grace period at `now`, or null when it is over. */
  graceLeft(now: number): number | null;
  /** Changes on every open: a late timer from an older open must not act on a newer one. */
  epoch(): number;
}

export function createFocusGuard(graceMs: number = FOCUS_GRACE_MS): FocusGuard {
  let openedAt = 0;
  let hadFocus = false;
  let round = 0;
  return {
    open(now) {
      openedAt = now;
      hadFocus = false;
      round++;
    },
    graceLeft(now) {
      const left = graceMs - (now - openedAt);
      return left > 0 ? left : null;
    },
    epoch: () => round,
    focused() {
      hadFocus = true;
    },
    shouldDismiss(now) {
      return hadFocus && now - openedAt >= graceMs;
    },
  };
}

export interface ClickAwayDeps {
  guard: FocusGuard;
  now(): number;
  hasFocus(): boolean;
  setTimer(fn: () => void, ms: number): unknown;
  dismiss(): void;
}

/** What to do when focus leaves the menu. A focusout after the grace period dismisses at once. One INSIDE the grace
 *  period is not trusted (the tray menu closing steals focus), but it may be the only one: no later focusout comes
 *  when the window stays unfocused. So the check runs again when the grace is over, and a window that still has no
 *  focus is dismissed. Without this the menu stays on screen until the user opens it again. */
export function createClickAway(d: ClickAwayDeps): { focusout(): void } {
  return {
    focusout() {
      const now = d.now();
      if (d.guard.shouldDismiss(now)) {
        d.dismiss();
        return;
      }
      const wait = d.guard.graceLeft(now);
      if (wait === null) return; // late, and the window never had focus after this open: nothing to dismiss
      const round = d.guard.epoch();
      d.setTimer(() => {
        if (round === d.guard.epoch() && !d.hasFocus()) d.dismiss();
      }, wait + 1);
    },
  };
}

export function createMenuGate(ipc: MenuIpc, onChange: (result: MenuResult) => void): MenuGate {
  let chosen: MenuResult = "";

  async function send(result: Exclude<MenuResult, "">, call: () => Promise<void>): Promise<void> {
    if (chosen !== "") return;
    chosen = result;
    onChange(result);
    try {
      await call();
    } catch {
      chosen = "";
      onChange("");
    }
  }

  return {
    choose: (action) => send(action, () => ipc.choose(action)),
    dismiss: () => send("dismiss", () => ipc.dismiss()),
    reset() {
      chosen = "";
      onChange("");
    },
    get chosen() {
      return chosen;
    },
  };
}
