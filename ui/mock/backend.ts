// Shared backend for every page: the mock (?mock=1) and the real Tauri 2 transport.
// No @tauri-apps/api import: withGlobalTauri is false, so the page talks to `window.__TAURI_INTERNALS__`
// with the same wire calls @tauri-apps/api makes. UNVERIFIED without a Windows run.

export type Unlisten = () => void;

export interface Backend {
  invoke<T = unknown>(cmd: string, args?: Record<string, unknown>): Promise<T>;
  listen<T = unknown>(event: string, handler: (payload: T) => void): Promise<Unlisten>;
}

export function isMockRequested(search: string = globalThis.location?.search ?? ""): boolean {
  return new URLSearchParams(search).get("mock") === "1";
}

/** Canned replies by command name. Screens add entries as they need them. */
export const mockReplies: Record<string, unknown> = {};

export function createMockBackend(): Backend {
  const handlers = new Map<string, Set<(payload: unknown) => void>>();
  return {
    async invoke<T>(cmd: string): Promise<T> {
      if (cmd in mockReplies) return mockReplies[cmd] as T;
      throw new Error(`mock backend: no reply for command "${cmd}"`);
    },
    async listen<T>(event: string, handler: (payload: T) => void): Promise<Unlisten> {
      const set = handlers.get(event) ?? new Set();
      set.add(handler as (payload: unknown) => void);
      handlers.set(event, set);
      return () => set.delete(handler as (payload: unknown) => void);
    },
  };
}

// ---- real backend: Tauri 2 internals.
export interface TauriInternals {
  invoke(cmd: string, args?: Record<string, unknown>): Promise<unknown>;
  transformCallback(cb: (e: { payload: unknown }) => void, once?: boolean): number;
  unregisterCallback?(id: number): void;
  metadata?: { currentWebview?: { label?: string } };
}
export interface TauriEventInternals {
  unregisterListener?(event: string, eventId: number): void;
}
export type TauriGlobals = { __TAURI_INTERNALS__?: TauriInternals; __TAURI_EVENT_PLUGIN_INTERNALS__?: TauriEventInternals };

export function hasTauriInternals(g: TauriGlobals = globalThis as never): boolean {
  return typeof g.__TAURI_INTERNALS__?.invoke === "function";
}

export function createTauriBackend(g: TauriGlobals = globalThis as never): Backend {
  const t = g.__TAURI_INTERNALS__;
  if (!t) throw new Error("not running inside Tauri and no ?mock=1");
  return {
    invoke: <T>(cmd: string, args?: Record<string, unknown>) => t.invoke(cmd, args) as Promise<T>,
    async listen<T>(event: string, handler: (p: T) => void): Promise<Unlisten> {
      const cb = t.transformCallback((e) => handler(e.payload as T));
      // A listener bound to this webview's own label: an event aimed at another webview is never delivered here.
      const label = t.metadata?.currentWebview?.label;
      const target = label ? { kind: "AnyLabel", label } : { kind: "Any" };
      const id = (await t.invoke("plugin:event|listen", { event, target, handler: cb })) as number;
      return () => {
        // Same steps @tauri-apps/api takes: drop the JS-side callback (else it leaks), then tell the Rust side.
        // Which of the two JS hooks exists depends on the Tauri 2 minor; both are optional. UNVERIFIED on Windows.
        g.__TAURI_EVENT_PLUGIN_INTERNALS__?.unregisterListener?.(event, id);
        t.unregisterCallback?.(cb);
        void t.invoke("plugin:event|unlisten", { event, eventId: id });
      };
    },
  };
}

/** ?mock=1 wins; else the Tauri transport when its internals exist; else a clear error. */
export function getBackend(search?: string, g: TauriGlobals = globalThis as never): Backend {
  if (isMockRequested(search)) return createMockBackend();
  if (hasTauriInternals(g)) return createTauriBackend(g);
  throw new Error("no backend: not running inside Tauri and no ?mock=1");
}
