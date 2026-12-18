import { describe, expect, it } from "vitest";
import { createClickAway, createFocusGuard, createMenuGate, FOCUS_GRACE_MS } from "./menu-state";
import type { MenuIpc } from "./ipc";

function fakeIpc(fail: boolean[]): { ipc: MenuIpc; calls: string[] } {
  const calls: string[] = [];
  let i = 0;
  const next = async (name: string) => {
    calls.push(name);
    const shouldFail = fail[i++] ?? false;
    if (shouldFail) throw new Error("backend down");
  };
  const ipc: MenuIpc = {
    choose: async (a) => next(`choose:${a}`),
    dismiss: async () => next("dismiss"),
    onOpen: async () => () => {},
  };
  return { ipc, calls };
}

describe("menu gate: one send, recoverable on failure", () => {
  it("a successful choose blocks every later action", async () => {
    const seen: string[] = [];
    const { ipc, calls } = fakeIpc([]);
    const gate = createMenuGate(ipc, (s) => seen.push(s));
    await gate.choose("explain");
    await gate.choose("translate");
    await gate.dismiss();
    expect(calls).toEqual(["choose:explain"]);
    expect(gate.chosen).toBe("explain");
    expect(seen).toEqual(["explain"]);
  });

  it("a rejected choose resets the state and lets the user retry", async () => {
    const seen: string[] = [];
    const { ipc, calls } = fakeIpc([true, false]);
    const gate = createMenuGate(ipc, (s) => seen.push(s));
    await expect(gate.choose("explain")).resolves.toBeUndefined();
    expect(gate.chosen).toBe("");
    await gate.choose("explain");
    expect(calls).toEqual(["choose:explain", "choose:explain"]);
    expect(gate.chosen).toBe("explain");
    expect(seen).toEqual(["explain", "", "explain"]);
  });

  it("after a rejected choose, Escape (dismiss) still works", async () => {
    const { ipc, calls } = fakeIpc([true, false]);
    const gate = createMenuGate(ipc, () => {});
    await gate.choose("summarize");
    await gate.dismiss();
    expect(calls).toEqual(["choose:summarize", "dismiss"]);
    expect(gate.chosen).toBe("dismiss");
  });

  it("a rejected dismiss also resets, so a later choose is possible", async () => {
    const { ipc, calls } = fakeIpc([true, false]);
    const gate = createMenuGate(ipc, () => {});
    await gate.dismiss();
    expect(gate.chosen).toBe("");
    await gate.choose("draft_reply");
    expect(calls).toEqual(["dismiss", "choose:draft_reply"]);
    expect(gate.chosen).toBe("draft_reply");
  });
});

describe("menu reopened in the same page (window hidden, not reloaded)", () => {
  it("choose, reset on open, choose again is sent again", async () => {
    const seen: string[] = [];
    const { ipc, calls } = fakeIpc([]);
    const gate = createMenuGate(ipc, (s) => seen.push(s));
    await gate.choose("explain");
    await gate.choose("translate"); // same open: blocked
    gate.reset(); // the next open event
    expect(gate.chosen).toBe("");
    await gate.choose("translate");
    await gate.dismiss(); // blocked again
    gate.reset();
    await gate.dismiss();
    expect(calls).toEqual(["choose:explain", "choose:translate", "dismiss"]);
  });
});

describe("focus guard: the tray menu closing must not dismiss a fresh menu", () => {
  it("a focusout right after open does not dismiss", () => {
    const g = createFocusGuard(250);
    g.open(1000);
    expect(g.shouldDismiss(1010)).toBe(false); // before any focus
    g.focused();
    expect(g.shouldDismiss(1100)).toBe(false); // focused, still in the grace period
  });
  it("a click-away after focus and grace dismisses", () => {
    const g = createFocusGuard(250);
    g.open(1000);
    g.focused();
    expect(g.shouldDismiss(1300)).toBe(true);
  });
  it("a window that never got focus is not dismissed by focusout", () => {
    const g = createFocusGuard(250);
    g.open(0);
    expect(g.shouldDismiss(5000)).toBe(false);
  });
  it("a new open re-arms the guard", () => {
    const g = createFocusGuard(250);
    g.open(0);
    g.focused();
    g.open(10_000);
    expect(g.shouldDismiss(10_050)).toBe(false);
  });
});

describe("click-away: an early focusout is checked again after the grace period", () => {
  function rig() {
    let t = 1000;
    let focus = true;
    const timers: { fn: () => void; at: number }[] = [];
    const dismissed: number[] = [];
    const guard = createFocusGuard();
    const away = createClickAway({
      guard,
      now: () => t,
      hasFocus: () => focus,
      setTimer: (fn, ms) => void timers.push({ fn, at: t + ms }),
      dismiss: () => void dismissed.push(t),
    });
    const advance = (ms: number) => {
      t += ms;
      for (const x of timers.splice(0).filter((x) => (x.at <= t ? (x.fn(), false) : true))) timers.push(x);
    };
    return { guard, away, dismissed, advance, setFocus: (f: boolean) => (focus = f), now: () => t };
  }

  it("early focusout, window ends unfocused, no later focusout: dismissed by the timer", () => {
    const r = rig();
    r.guard.open(r.now());
    r.guard.focused();
    r.advance(50);
    r.away.focusout(); // inside the grace: ignored for now
    expect(r.dismissed).toEqual([]);
    r.setFocus(false);
    r.advance(FOCUS_GRACE_MS);
    expect(r.dismissed.length).toBe(1);
  });

  it("early focusout, focus came back: stays open", () => {
    const r = rig();
    r.guard.open(r.now());
    r.guard.focused();
    r.advance(50);
    r.away.focusout();
    r.setFocus(true);
    r.advance(FOCUS_GRACE_MS);
    expect(r.dismissed).toEqual([]);
  });

  it("a focusout after the grace dismisses at once", () => {
    const r = rig();
    r.guard.open(r.now());
    r.guard.focused();
    r.advance(FOCUS_GRACE_MS + 10);
    r.away.focusout();
    expect(r.dismissed.length).toBe(1);
  });

  it("a timer from an older open does not dismiss a newer open", () => {
    const r = rig();
    r.guard.open(r.now());
    r.guard.focused();
    r.advance(50);
    r.away.focusout();
    r.guard.open(r.now()); // reopened
    r.setFocus(false);
    r.advance(FOCUS_GRACE_MS);
    expect(r.dismissed).toEqual([]);
  });
});
