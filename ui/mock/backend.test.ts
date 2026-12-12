import { describe, expect, it, vi } from "vitest";
import { createMockBackend, createTauriBackend, getBackend, hasTauriInternals, mockReplies } from "./backend";

function fakeInternals() {
  const calls: Array<[string, Record<string, unknown> | undefined]> = [];
  const callbacks = new Map<number, (e: { payload: unknown }) => void>();
  let next = 1;
  const internals = {
    invoke: vi.fn(async (cmd: string, args?: Record<string, unknown>) => {
      calls.push([cmd, args]);
      return cmd === "plugin:event|listen" ? 77 : undefined;
    }),
    transformCallback: (cb: (e: { payload: unknown }) => void) => {
      const id = next++;
      callbacks.set(id, cb);
      return id;
    },
    unregisterCallback: vi.fn(),
  };
  return { internals, calls, callbacks };
}

describe("getBackend", () => {
  it("uses the mock with ?mock=1, even when Tauri internals exist", async () => {
    mockReplies["__probe__"] = 5;
    const { internals } = fakeInternals();
    const b = getBackend("?mock=1", { __TAURI_INTERNALS__: internals });
    expect(await b.invoke("__probe__")).toBe(5);
    expect(internals.invoke).not.toHaveBeenCalled();
    delete mockReplies["__probe__"];
  });

  it("uses the Tauri transport when internals exist and mock is not requested", async () => {
    const { internals, calls } = fakeInternals();
    const b = getBackend("", { __TAURI_INTERNALS__: internals });
    await b.invoke("menu_choose", { action: "explain" });
    expect(calls).toEqual([["menu_choose", { action: "explain" }]]);
  });

  it("throws a clear error with neither", () => {
    expect(() => getBackend("", {})).toThrow(/not running inside Tauri and no \?mock=1/);
    expect(hasTauriInternals({})).toBe(false);
  });

  it("the mock has no reply for an unknown command", async () => {
    await expect(createMockBackend().invoke("nope")).rejects.toThrow(/no reply/);
  });
});

describe("Tauri transport wire calls", () => {
  it("listen registers through the event plugin and delivers payloads", async () => {
    const { internals, calls, callbacks } = fakeInternals();
    const b = createTauriBackend({ __TAURI_INTERNALS__: internals });
    const got: unknown[] = [];
    const un = await b.listen("menu_open", (p) => got.push(p));
    expect(calls[0]).toEqual(["plugin:event|listen", { event: "menu_open", target: { kind: "Any" }, handler: 1 }]);
    callbacks.get(1)?.({ payload: { cursorX: 1 } });
    expect(got).toEqual([{ cursorX: 1 }]);
    un();
    expect(internals.unregisterCallback).toHaveBeenCalledWith(1);
    expect(calls[1]).toEqual(["plugin:event|unlisten", { event: "menu_open", eventId: 77 }]);
  });

  it("listen binds to the webview's own label when the metadata names it", async () => {
    const { internals, calls } = fakeInternals();
    const b = createTauriBackend({ __TAURI_INTERNALS__: { ...internals, metadata: { currentWebview: { label: "popup" } } } });
    await b.listen("popup://turn", () => {});
    expect(calls[0]).toEqual(["plugin:event|listen", { event: "popup://turn", target: { kind: "AnyLabel", label: "popup" }, handler: 1 }]);
  });
});
