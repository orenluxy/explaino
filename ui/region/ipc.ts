// Backend contract for the region overlay (V6, PLAN 21). The Rust side: src-tauri/src/commands.rs
// (`region_done`, `region_cancel`) and src-tauri/src/host.rs (`start_region_marking`, `finish_region`).
//
// Lifecycle:
//   1. The shell places the window over the monitor under the cursor, emits EVENT_OPEN, shows it and gives it focus.
//   2. The user drags a rectangle. Releasing the left button (or Enter while dragging) confirms:
//      the page draws nothing, waits for a paint, then invokes CMD_DONE with the rectangle and the viewport
//      in CSS pixels. The shell hides the window FIRST, then maps the rectangle to physical screen pixels
//      and starts "explain" for it (the preview-before-send window follows when it is on).
//   3. Escape, a right click or focus loss invokes CMD_CANCEL. The shell hides the window; nothing is captured.

import { getBackend, type Backend, type Unlisten } from "../mock/backend";
import type { Box, Size } from "./selection";

export const CMD_DONE = "region_done";
export const CMD_CANCEL = "region_cancel";
export const CMD_READY = "ui_ready";
export const EVENT_OPEN = "region_open";

export interface RegionIpc {
  done(rect: Box, viewport: Size): Promise<void>;
  cancel(): Promise<void>;
  /** The page mounted: tells the shell the UI rendered (optional: test fakes may omit it). */
  ready?(): Promise<void>;
  onOpen(handler: () => void): Promise<Unlisten>;
}

export function createRegionIpc(backend: Backend = getBackend()): RegionIpc {
  return {
    async done(rect, viewport) {
      await backend.invoke(CMD_DONE, { rect, viewport });
    },
    async cancel() {
      await backend.invoke(CMD_CANCEL);
    },
    async ready() {
      await backend.invoke(CMD_READY);
    },
    onOpen(handler) {
      return backend.listen(EVENT_OPEN, () => handler());
    },
  };
}
