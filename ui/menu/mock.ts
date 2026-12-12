// Fake replies for ?mock=1. Registers the menu commands on the shared mock table (ui/mock/backend.ts).
import { mockReplies } from "../mock/backend";
import { CMD_CHOOSE, CMD_DISMISS } from "./ipc";

export function registerMenuMock(): void {
  mockReplies[CMD_CHOOSE] = null;
  mockReplies[CMD_DISMISS] = null;
}
