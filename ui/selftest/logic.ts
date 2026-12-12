// Self-test screen logic. Pure: no DOM, no Svelte (tested in selftest.test.ts).
// Errors from the backend are never shown or logged: they could carry user content.

import { STATUSES, type ProbeResult, type ReportDto, type SelfTestIpc, type Status } from "./ipc";

export type Phase = "idle" | "running" | "done" | "error";
export type CopyState = "none" | "copied" | "failed";

export interface ViewState {
  phase: Phase;
  report: ReportDto | null;
  copy: CopyState;
}

export interface Clipboard {
  writeText(text: string): Promise<void>;
}

function isStatus(v: unknown): v is Status {
  return typeof v === "string" && (STATUSES as readonly string[]).includes(v);
}

/** Validate the backend answer. A wrong shape is an error, never a half-rendered report. */
export function parseReport(raw: unknown): ReportDto | null {
  if (typeof raw !== "object" || raw === null) return null;
  const r = raw as Record<string, unknown>;
  if (typeof r.text !== "string" || !Array.isArray(r.results)) return null;
  const results: ProbeResult[] = [];
  for (const item of r.results) {
    if (typeof item !== "object" || item === null) return null;
    const i = item as Record<string, unknown>;
    if (typeof i.name !== "string" || typeof i.detail !== "string" || !isStatus(i.status)) return null;
    results.push({ name: i.name, status: i.status, detail: i.detail });
  }
  const count = (s: Status) => results.filter((x) => x.status === s).length;
  // The summary is recomputed from the lines: one source of truth for what the screen shows.
  return { text: r.text, results, summary: { ok: count("ok"), fail: count("fail"), unknown: count("unknown") } };
}

export interface SelfTestController {
  run(): Promise<void>;
  copy(): Promise<void>;
  readonly state: ViewState;
}

export function createSelfTest(
  ipc: SelfTestIpc,
  clipboard: Clipboard | null,
  onChange: (s: ViewState) => void,
): SelfTestController {
  let state: ViewState = { phase: "idle", report: null, copy: "none" };
  const set = (patch: Partial<ViewState>) => {
    state = { ...state, ...patch };
    onChange(state);
  };

  return {
    async run() {
      if (state.phase === "running") return;
      set({ phase: "running", copy: "none" });
      try {
        const report = parseReport(await ipc.run());
        if (report) set({ phase: "done", report });
        else set({ phase: "error", report: null });
      } catch {
        set({ phase: "error", report: null });
      }
    },
    async copy() {
      const text = state.report?.text;
      if (!text) return;
      try {
        if (!clipboard) throw new Error("no clipboard");
        await clipboard.writeText(text);
        set({ copy: "copied" });
        return;
      } catch {
        // fall through to the backend clipboard
      }
      try {
        await ipc.copy(text);
        set({ copy: "copied" });
      } catch {
        set({ copy: "failed" });
      }
    },
    get state() {
      return state;
    },
  };
}
