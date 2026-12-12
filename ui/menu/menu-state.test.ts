import { describe, expect, it } from "vitest";
import { createMenuGate } from "./menu-state";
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
