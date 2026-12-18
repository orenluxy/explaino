// Fake replies for ?mock=1. Registers the region commands on the shared mock table (ui/mock/backend.ts).
import { mockReplies } from "../mock/backend";
import { CMD_CANCEL, CMD_DONE, CMD_READY } from "./ipc";

export function registerRegionMock(): void {
  mockReplies[CMD_DONE] = null;
  mockReplies[CMD_CANCEL] = null;
  mockReplies[CMD_READY] = null;
}
