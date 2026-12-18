// Glue between the DOM events, the pure state (selection.ts) and the shell (ipc.ts). No DOM types:
// main.ts hands in a Surface, tests hand in a fake (controller.test.ts).
import type { RegionIpc } from "./ipc";
import * as sel from "./selection";

export interface Surface {
  render(v: sel.View): void;
  viewport(): sel.Size;
  /** Resolves after the page painted what `render` drew (two animation frames in the browser). */
  afterPaint(): Promise<void>;
}

export interface RegionController {
  pointerDown(p: sel.Point, button: number): void;
  pointerMove(p: sel.Point): void;
  pointerUp(p: sel.Point, button: number): void;
  key(e: sel.KeyLike): boolean;
  contextMenu(): void;
  blur(): void;
  /** The overlay was shown (window focus or visible). A no-op while a session is open. */
  opened(): void;
  /** The overlay was hidden: forget a half-drawn session. */
  hidden(): void;
  state(): sel.RegionState;
  /** Resolves when the last confirm or cancel finished talking to the shell (tests). */
  settled(): Promise<void>;
}

export function createRegionController(ipc: RegionIpc, surface: Surface): RegionController {
  let s = sel.initialState();
  let pending: Promise<void> = Promise.resolve();

  const draw = () => surface.render(sel.view(s));

  async function confirm(rect: sel.Box): Promise<void> {
    // Clear first and let it paint: the overlay must not be in the image, even for the one frame
    // before the shell hides the window.
    draw();
    let failed = false;
    try {
      await surface.afterPaint();
      await ipc.done(rect, surface.viewport());
    } catch {
      failed = true;
      // The shell could not take it (for example the window did not hide in time). Show the dim again so the
      // user sees the overlay and can draw again or press Escape: never leave an invisible window on the screen.
    } finally {
      // After a failure the overlay is still on screen: keep it "open" so losing focus cancels it (an
      // initial state would leave it stuck). After a success the window is hidden and `opened()` starts the next round.
      s = failed ? sel.openedState() : sel.initialState();
      draw();
    }
  }

  async function cancel(): Promise<void> {
    draw();
    try {
      await ipc.cancel();
    } catch {
      // Nothing to undo: the page is already reset.
    }
  }

  function apply([next, intent]: [sel.RegionState, sel.Intent]): boolean {
    s = next;
    switch (intent.kind) {
      case "none":
        return false;
      case "redraw":
        draw();
        return true;
      case "confirm":
        pending = confirm(intent.rect);
        return true;
      case "cancel":
        pending = cancel();
        return true;
    }
  }

  return {
    pointerDown: (p, button) => void apply(sel.pointerDown(s, p, button, surface.viewport())),
    pointerMove: (p) => void apply(sel.pointerMove(s, p, surface.viewport())),
    pointerUp: (p, button) => void apply(sel.pointerUp(s, p, button, surface.viewport())),
    key: (e) => apply(sel.key(s, e)),
    contextMenu: () => void apply(sel.contextMenu(s)),
    blur: () => void apply(sel.blur(s)),
    opened() {
      // A confirm still talking to the shell keeps its state; its `finally` resets the page.
      // An open session keeps its drag: a second focus event must not wipe it.
      if (s.phase === "sending" || s.open) return;
      s = sel.openedState();
      draw();
    },
    hidden() {
      if (s.phase === "sending") return;
      s = sel.initialState();
      draw();
    },
    state: () => s,
    settled: () => pending,
  };
}
