// Send-once gate for the mini menu. Pure: no DOM, no Svelte, so it is tested in menu-state.test.ts.
// The first choose or dismiss wins. If the backend call rejects, the gate resets, so the user can retry
// or press Escape. The error is not logged or shown: it can carry user text.

import type { MenuAction, MenuIpc } from "./ipc";

export type MenuResult = "" | "dismiss" | MenuAction;

export interface MenuGate {
  choose(action: MenuAction): Promise<void>;
  dismiss(): Promise<void>;
  readonly chosen: MenuResult;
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
    get chosen() {
      return chosen;
    },
  };
}
