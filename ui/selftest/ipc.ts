// Backend contract for the self-test screen (T15). The Rust side is crates/selftest; the Tauri layer
// glues the two commands below to it (see the T15 report for the exact calls).
//
// Lifecycle:
//   1. The page opens (menu entry, or the owner's "self-test" button) and invokes CMD_RUN.
//   2. CMD_RUN resolves with a ReportDto: the paste-ready `text` plus the structured `results`.
//      The text and the results are built by Rust (selftest::run(&env).to_dto()); the UI never builds the text.
//   3. "Copy report": the UI writes `text` to the clipboard itself (navigator.clipboard). If the webview
//      refuses, it invokes CMD_COPY with { text } and the Tauri layer writes the clipboard.
//
// Wire shapes mirror crates/selftest (serde, snake_case): Status = "ok" | "fail" | "unknown".
// THREADING (Tauri layer): selftest_run is synchronous Rust and can take seconds (each probe has a 5 s limit,
// but several run in a row). Run it on tauri::async_runtime::spawn_blocking, NEVER on the main/UI thread.
// UNVERIFIED: the command names are proposed here; the Tauri layer must use the same strings.

import { createMockBackend, createTauriBackend, isMockRequested, type Backend } from "../mock/backend";

export const CMD_RUN = "selftest_run";
export const CMD_COPY = "selftest_copy";

export const STATUSES = ["ok", "fail", "unknown"] as const;
export type Status = (typeof STATUSES)[number];

export interface ProbeResult {
  name: string;
  status: Status;
  detail: string;
}

export interface Summary {
  ok: number;
  fail: number;
  unknown: number;
}

export interface ReportDto {
  text: string;
  results: ProbeResult[];
  summary: Summary;
}

export interface SelfTestIpc {
  run(): Promise<unknown>;
  copy(text: string): Promise<void>;
}

export function createSelfTestIpc(backend: Backend): SelfTestIpc {
  return {
    run: () => backend.invoke(CMD_RUN),
    async copy(text) {
      await backend.invoke(CMD_COPY, { text });
    },
  };
}

/** No backend (plain browser): the screen shows its error state instead of a blank page. */
function failingIpc(): SelfTestIpc {
  return { run: () => Promise.reject(new Error("no backend")), copy: () => Promise.reject(new Error("no backend")) };
}

/**
 * ?mock=1 works only in a development-mode build. The DEV test sits right here so the bundler removes the
 * branch and the whole mock chunk from a production build (scripts/check-dist.mjs fails if a fixture ships).
 */
export async function openSelfTestIpc(search: string = globalThis.location?.search ?? ""): Promise<SelfTestIpc> {
  if (import.meta.env.DEV && isMockRequested(search)) {
    const { registerSelfTestMock } = await import("./mock");
    registerSelfTestMock();
    return createSelfTestIpc(createMockBackend());
  }
  try {
    return createSelfTestIpc(createTauriBackend());
  } catch {
    return failingIpc();
  }
}
