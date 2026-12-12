// Backend contract for the mini menu (T13). Owner: UI side. The Rust side (T9 shell) implements the other end.
//
// Menu lifecycle:
//   1. The shell opens the menu window at the cursor and emits EVENT_OPEN.
//   2. The user picks an item. The UI invokes CMD_CHOOSE with { action }. The shell then closes the menu.
//   3. Escape, or the window losing focus, invokes CMD_DISMISS. The shell closes the menu.
//
// Actions (snake_case, same wire names as crates/prompt QuickAction):
//   explain, translate, summarize, draft_reply  -> QuickAction values
//   mark_region                                 -> starts the region capture (PLAN 21), not a prompt
//
// Commands are called through getBackend() (ui/mock/backend.ts): the mock for ?mock=1, else the Tauri transport.
// UNVERIFIED: the command and event names below are proposed here; T9 must use the same strings.

import { getBackend, type Backend } from "../mock/backend";

export const MENU_ACTIONS = ["explain", "translate", "summarize", "draft_reply", "mark_region"] as const;
export type MenuAction = (typeof MENU_ACTIONS)[number];

export const CMD_CHOOSE = "menu_choose";
export const CMD_DISMISS = "menu_dismiss";
export const CMD_READY = "ui_ready";
export const EVENT_OPEN = "menu_open";

export interface MenuChoosePayload {
  action: MenuAction;
}

export interface MenuOpenPayload {
  /** Physical pixels of the cursor when the menu opened. Informational; the shell places the window. */
  cursorX: number;
  cursorY: number;
}

export interface MenuIpc {
  choose(action: MenuAction): Promise<void>;
  dismiss(): Promise<void>;
  /** The page mounted: tells the shell the UI rendered (optional: test fakes may omit it). */
  ready?(): Promise<void>;
  onOpen(handler: (payload: MenuOpenPayload) => void): Promise<() => void>;
}

export function createMenuIpc(backend: Backend = getBackend()): MenuIpc {
  return {
    async choose(action) {
      const payload: MenuChoosePayload = { action };
      await backend.invoke(CMD_CHOOSE, { ...payload });
    },
    async dismiss() {
      await backend.invoke(CMD_DISMISS);
    },
    async ready() {
      await backend.invoke(CMD_READY);
    },
    onOpen(handler) {
      return backend.listen<MenuOpenPayload>(EVENT_OPEN, handler);
    },
  };
}
