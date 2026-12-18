import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { createRegionController, type Surface } from "./controller";
import { CMD_CANCEL, CMD_DONE, createRegionIpc, type RegionIpc } from "./ipc";
import * as sel from "./selection";
import type { Backend } from "../mock/backend";

const VP: sel.Size = { width: 1920, height: 1080 };
const key = (k: string, extra: Partial<sel.KeyLike> = {}): sel.KeyLike => ({ key: k, isComposing: false, repeat: false, ...extra });

describe("region minimum size", () => {
  it("the page's minimum drag is the shell's minimum physical size, so no accepted drag is refused later", () => {
    const rs = readFileSync(new URL("../../crates/shell/src/region.rs", import.meta.url), "utf8");
    const m = /pub const MIN_SIDE_PHYSICAL: u32 = (\d+);/.exec(rs);
    expect(m).not.toBeNull();
    expect(sel.MIN_SIDE_CSS).toBe(Number(m![1]));
    // A drag of 6 CSS px was accepted at 4 and silently dropped by the shell: now it is a click.
    let [s] = sel.pointerDown(sel.openedState(), { x: 10, y: 10 }, sel.MOUSE_LEFT, VP);
    const [, intent] = sel.pointerUp(s, { x: 16, y: 60 }, sel.MOUSE_LEFT, VP);
    expect(intent).toEqual({ kind: "redraw" });
  });
});

describe("region selection logic", () => {
  it("drag then release confirms the normalised rectangle (any direction)", () => {
    let [s] = sel.pointerDown(sel.openedState(), { x: 400, y: 300 }, sel.MOUSE_LEFT, VP);
    [s] = sel.pointerMove(s, { x: 100, y: 120 }, VP);
    const [after, intent] = sel.pointerUp(s, { x: 100, y: 100 }, sel.MOUSE_LEFT, VP);
    expect(intent).toEqual({ kind: "confirm", rect: { x: 100, y: 100, width: 300, height: 200 } });
    expect(after.phase).toBe("sending");
    expect(sel.view(after)).toEqual({ dimAll: false, box: null, clear: true });
  });

  it("points outside the viewport are clamped to it", () => {
    let [s] = sel.pointerDown(sel.initialState(), { x: -50, y: 10 }, sel.MOUSE_LEFT, VP);
    const [, intent] = sel.pointerUp(s, { x: 5000, y: 2000 }, sel.MOUSE_LEFT, VP);
    expect(intent).toEqual({ kind: "confirm", rect: { x: 0, y: 10, width: 1920, height: 1070 } });
    [s] = sel.pointerDown(sel.initialState(), { x: Number.NaN, y: 10 }, sel.MOUSE_LEFT, VP);
    expect(s.start).toEqual({ x: 0, y: 10 });
  });

  it("a click (tiny drag) draws nothing and keeps the overlay open", () => {
    const [s] = sel.pointerDown(sel.openedState(), { x: 10, y: 10 }, sel.MOUSE_LEFT, VP);
    const [after, intent] = sel.pointerUp(s, { x: 12, y: 30 }, sel.MOUSE_LEFT, VP);
    expect(intent).toEqual({ kind: "redraw" });
    expect(after.phase).toBe("idle");
    expect(after.open).toBe(true);
    expect(sel.view(after).dimAll).toBe(true);
  });

  it("Escape, right click and the context menu cancel", () => {
    const [dragging] = sel.pointerDown(sel.openedState(), { x: 10, y: 10 }, sel.MOUSE_LEFT, VP);
    expect(sel.key(dragging, key("Escape"))[1]).toEqual({ kind: "cancel" });
    expect(sel.key(sel.openedState(), key("Escape"))[1]).toEqual({ kind: "cancel" });
    expect(sel.pointerDown(dragging, { x: 1, y: 1 }, sel.MOUSE_RIGHT, VP)[1]).toEqual({ kind: "cancel" });
    expect(sel.contextMenu(dragging)[1]).toEqual({ kind: "cancel" });
    expect(sel.key(dragging, key("Escape"))[0]).toEqual(sel.initialState());
  });

  it("Escape cancels even when the open event never came (no stuck overlay)", () => {
    expect(sel.key(sel.initialState(), key("Escape"))[1]).toEqual({ kind: "cancel" });
  });

  it("Enter confirms while dragging; not when nothing is drawn, not on auto-repeat or IME", () => {
    let [s] = sel.pointerDown(sel.openedState(), { x: 10, y: 10 }, sel.MOUSE_LEFT, VP);
    [s] = sel.pointerMove(s, { x: 110, y: 60 }, VP);
    expect(sel.key(s, key("Enter"))[1]).toEqual({ kind: "confirm", rect: { x: 10, y: 10, width: 100, height: 50 } });
    expect(sel.key(s, key("Enter", { repeat: true }))[1]).toEqual({ kind: "none" });
    expect(sel.key(s, key("Escape", { isComposing: true }))[1]).toEqual({ kind: "none" });
    expect(sel.key(sel.openedState(), key("Enter"))[1]).toEqual({ kind: "none" });
  });

  it("focus loss cancels only an open overlay, and nothing interrupts a confirm in flight", () => {
    expect(sel.blur(sel.openedState())[1]).toEqual({ kind: "cancel" });
    expect(sel.blur(sel.initialState())[1]).toEqual({ kind: "none" });
    let [s] = sel.pointerDown(sel.openedState(), { x: 0, y: 0 }, sel.MOUSE_LEFT, VP);
    [s] = sel.pointerUp(s, { x: 100, y: 100 }, sel.MOUSE_LEFT, VP);
    expect(s.phase).toBe("sending");
    for (const [, i] of [sel.blur(s), sel.key(s, key("Escape")), sel.contextMenu(s), sel.pointerDown(s, { x: 1, y: 1 }, 0, VP)]) {
      expect(i).toEqual({ kind: "none" });
    }
  });

  it("middle button and moves without a press do nothing", () => {
    expect(sel.pointerDown(sel.openedState(), { x: 1, y: 1 }, 1, VP)[1]).toEqual({ kind: "none" });
    expect(sel.pointerMove(sel.openedState(), { x: 1, y: 1 }, VP)[1]).toEqual({ kind: "none" });
    expect(sel.pointerUp(sel.openedState(), { x: 1, y: 1 }, 0, VP)[1]).toEqual({ kind: "none" });
  });
});

function fakes(opts: { failDone?: boolean } = {}) {
  const log: string[] = [];
  const views: sel.View[] = [];
  const ipc: RegionIpc = {
    async done(rect, viewport) {
      // The page must be clear (painted) before the shell is told: the overlay is hidden before the capture.
      log.push(`done ${JSON.stringify(rect)} ${viewport.width}x${viewport.height} clear=${views.at(-1)?.clear}`);
      if (opts.failDone) throw new Error("hide timed out");
    },
    async cancel() {
      log.push("cancel");
    },
  };
  const surface: Surface = {
    render: (v) => void views.push(v),
    viewport: () => VP,
    afterPaint: async () => void log.push(`painted clear=${views.at(-1)?.clear}`),
  };
  return { log, views, ctl: createRegionController(ipc, surface) };
}

describe("region controller", () => {
  it("confirm: clear, paint, then region_done with CSS rect and viewport, then reset", async () => {
    const { log, views, ctl } = fakes();
    ctl.opened();
    ctl.pointerDown({ x: 10, y: 20 }, 0);
    ctl.pointerMove({ x: 60, y: 90 });
    ctl.pointerUp({ x: 110, y: 220 }, 0);
    await ctl.settled();
    expect(log).toEqual(["painted clear=true", 'done {"x":10,"y":20,"width":100,"height":200} 1920x1080 clear=true']);
    expect(ctl.state()).toEqual(sel.initialState());
    expect(views.at(-1)).toEqual({ dimAll: true, box: null, clear: false });
  });

  it("a failed region_done shows the dim again (never an invisible window)", async () => {
    const { views, ctl } = fakes({ failDone: true });
    ctl.opened();
    ctl.pointerDown({ x: 0, y: 0 }, 0);
    ctl.pointerUp({ x: 100, y: 100 }, 0);
    await ctl.settled();
    expect(views.at(-1)).toEqual({ dimAll: true, box: null, clear: false });
    // And Escape still works afterwards.
    expect(ctl.key(key("Escape"))).toBe(true);
  });

  it("after a failed region_done the overlay stays open, so losing focus cancels it (no stuck window)", async () => {
    const { log, ctl } = fakes({ failDone: true });
    ctl.opened();
    ctl.pointerDown({ x: 0, y: 0 }, 0);
    ctl.pointerUp({ x: 100, y: 100 }, 0);
    await ctl.settled();
    expect(ctl.state().open).toBe(true);
    ctl.blur();
    await ctl.settled();
    expect(log.at(-1)).toBe("cancel");
  });

  it("a focus event in the middle of a drag does not wipe the drag; hiding resets it", () => {
    const { ctl } = fakes();
    ctl.opened();
    ctl.pointerDown({ x: 10, y: 10 }, 0);
    ctl.pointerMove({ x: 50, y: 50 });
    ctl.opened();
    expect(ctl.state().phase).toBe("dragging");
    ctl.hidden();
    expect(ctl.state()).toEqual(sel.initialState());
    ctl.opened();
    expect(ctl.state().open).toBe(true);
  });

  it("Escape and right click call region_cancel, never region_done", async () => {
    const { log, ctl } = fakes();
    ctl.opened();
    ctl.pointerDown({ x: 0, y: 0 }, 0);
    expect(ctl.key(key("Escape"))).toBe(true);
    await ctl.settled();
    ctl.opened();
    ctl.pointerDown({ x: 5, y: 5 }, 2);
    await ctl.settled();
    expect(log).toEqual(["cancel", "cancel"]);
  });

  it("the blur caused by hiding after a cancel does not cancel twice", async () => {
    const { log, ctl } = fakes();
    ctl.opened();
    ctl.key(key("Escape"));
    ctl.blur();
    await ctl.settled();
    expect(log).toEqual(["cancel"]);
  });
});

describe("region ipc wire", () => {
  it("uses the command and event names the Rust side registers, with snake_case argument names", async () => {
    const calls: [string, unknown][] = [];
    const listened: string[] = [];
    const backend: Backend = {
      invoke: async (cmd, args) => void calls.push([cmd, args]) as never,
      listen: async (ev) => {
        listened.push(ev);
        return () => undefined;
      },
    };
    const ipc = createRegionIpc(backend);
    await ipc.done({ x: 1, y: 2, width: 3, height: 4 }, { width: 5, height: 6 });
    await ipc.cancel();
    expect(calls).toEqual([
      [CMD_DONE, { rect: { x: 1, y: 2, width: 3, height: 4 }, viewport: { width: 5, height: 6 } }],
      [CMD_CANCEL, undefined],
    ]);
    expect([CMD_DONE, CMD_CANCEL]).toEqual(["region_done", "region_cancel"]);
    // The region window has no listen permission: the page must never subscribe to anything.
    expect(listened).toEqual([]);
  });
});
