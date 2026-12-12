// Full fake backend for ?mock=1 (T14). Stateful: records decisions and the setting.
// Only bundled in dev or when built with VITE_PREVIEW_MOCK=1 (see main.ts). Browser run only.
// Scenarios by query: scenario=normal|confirm|region|empty|evil|badimage|brokenimage|bidi|longnames  (default normal)
// Extras: failsave=1 (setting write fails), decidedelay=<ms> (decide settles late), and the page hook
// window.__t14MockEmit(requestId) that pushes a preview_show event (used by dom-check).
import type { Backend, Unlisten } from "../mock/backend";
import { CMD, EVT, type PreviewPayload } from "./ipc";

export const EVIL = '<img src=x onerror="window.__pwned=1">&lt;b&gt;bold&lt;/b&gt; <script>window.__pwned=1</script>';
const TINY_PNG = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

/** A sample screenshot as a PNG data URL. Drawn on a canvas in the browser; a 1x1 PNG where there is no canvas (node tests). */
export function makeShot(): string {
  if (typeof document === "undefined") return TINY_PNG;
  const c = document.createElement("canvas");
  c.width = 960; c.height = 600;
  const g = c.getContext("2d");
  if (!g) return TINY_PNG;
  g.fillStyle = "#e9edf3"; g.fillRect(0, 0, 960, 600);
  g.fillStyle = "#2b3a55"; g.fillRect(0, 0, 960, 36);
  g.fillStyle = "#9aa7bd"; g.fillRect(40, 70, 560, 22);
  g.fillStyle = "#c3cbd9";
  for (const y of [110, 134, 158]) g.fillRect(40, y, 640, 12);
  g.fillStyle = "#ffffff"; g.fillRect(40, 200, 420, 150); g.fillRect(500, 200, 380, 300);
  g.fillStyle = "#1b1b1b"; g.fillRect(60, 256, 340, 28);
  g.fillStyle = "#0a5fd0"; g.fillRect(60, 300, 120, 30);
  g.strokeStyle = "#0a5fd0"; g.lineWidth = 4; g.beginPath();
  [[520, 460], [590, 400], [650, 430], [720, 330], [790, 360], [860, 250]].forEach(([x, y], i) => (i ? g.lineTo(x!, y!) : g.moveTo(x!, y!)));
  g.stroke();
  return c.toDataURL("image/png");
}

export function scenarioPayload(name: string, shot: string = makeShot()): PreviewPayload {
  const common: PreviewPayload = {
    request_id: "mock-1",
    segments: [
      { kind: "text", text: "Please explain the following setting:\n  retry_budget = 3\nAuthorization header uses key " },
      { kind: "masked", mask: "api_key" },
      { kind: "text", text: " and the card " },
      { kind: "masked", mask: "card" },
      { kind: "text", text: " was charged twice. ה-timeout קצר מדי?" },
    ],
    window_title: "billing-service — Settings (שירות חיוב)",
    process_name: "Code.exe",
    url: "example.com/dashboard/settings?tab=api", // no scheme on purpose: check-dist bans remote URLs in built js
    image: { src: shot, origin: "screenshot", width: 960, height: 600, bytes_len: 183_420, masked_areas: 2 },
    attachments: [{ kind: "pdf", mime: "application/pdf", origin: "file", bytes_len: 2_411_008, name: "contract-draft.pdf" }],
    provider: { id: "anthropic", name: "Claude (Anthropic)", rating: "high" },
    preview_before_send: true,
    confirm_low_privacy: true,
    confirmed_this_session: false,
  };
  switch (name) {
    case "confirm":
      return { ...common, preview_before_send: false, provider: { id: "deepseek", name: "DeepSeek", rating: "low" } };
    case "region":
      return { ...common, image: { ...common.image!, origin: "region", width: 420, height: 180, bytes_len: 31_200, masked_areas: 0 }, attachments: [] };
    case "empty":
      return { ...common, segments: [], url: null, image: null, attachments: [] };
    case "badimage":
      return { ...common, image: { ...common.image!, src: "data:image/svg+xml;base64,PHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciLz4=" } };
    case "brokenimage":
      return { ...common, image: { ...common.image!, src: "data:image/png;base64,AAAA" } };
    case "bidi": // a right-to-left override in the page text, between two masked chips
      return { ...common, segments: [
        { kind: "text", text: "first ‮" }, { kind: "masked", mask: "api_key" },
        { kind: "text", text: " middle ⁦x⁩ " }, { kind: "masked", mask: "card" }, { kind: "text", text: " last" },
      ] };
    case "longnames": {
      const long = "A".repeat(5000);
      return { ...common, window_title: long, process_name: long, provider: { ...common.provider, name: long },
        attachments: [{ kind: "zip" as never, mime: "x", origin: "weird" as never, bytes_len: 5, name: long }] };
    }
    case "evil":
      return { ...common, segments: [{ kind: "text", text: EVIL }, { kind: "masked", mask: "bogus" as never }], window_title: EVIL, process_name: EVIL, url: "javascript:window.__pwned=1", provider: { ...common.provider, name: EVIL } };
    default:
      return common;
  }
}

export interface MockPreviewBackend extends Backend {
  readonly log: { cmd: string; args?: Record<string, unknown> }[];
}

export function createPreviewMock(search: string = globalThis.location?.search ?? ""): MockPreviewBackend {
  const q = new URLSearchParams(search);
  const payload = scenarioPayload(q.get("scenario") ?? "normal");
  const failSave = q.get("failsave") === "1";
  const decideDelay = Number(q.get("decidedelay") ?? 0);
  const log: MockPreviewBackend["log"] = [];
  const decisions: string[] = [];
  const handlers = new Map<string, Set<(p: unknown) => void>>();
  (globalThis as Record<string, unknown>).__t14MockEmit = (requestId: string) => {
    for (const h of handlers.get(EVT.show) ?? []) h({ ...payload, request_id: requestId });
  };
  return {
    log,
    async invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
      log.push({ cmd, args });
      if (cmd === CMD.get) return payload as T;
      if (cmd === CMD.setAlways) {
        if (failSave) throw new Error("mock: save failed");
        payload.preview_before_send = Boolean(args?.value);
        document.documentElement.dataset.mockAlways = String(payload.preview_before_send);
        return undefined as T;
      }
      if (cmd === CMD.decide) {
        // Visible to the Chromium DOM check without a test hook in the UI itself.
        decisions.push(`${String(args?.request_id)}:${String(args?.decision)}:${String(args?.variant)}`);
        document.documentElement.dataset.mockDecision = `${String(args?.decision)}:${String(args?.variant)}`;
        document.documentElement.dataset.mockDecisions = JSON.stringify(decisions);
        if (decideDelay > 0) await new Promise((r) => setTimeout(r, decideDelay));
        return undefined as T;
      }
      throw new Error(`mock backend: unknown command "${cmd}"`);
    },
    async listen<T>(event: string, handler: (p: T) => void): Promise<Unlisten> {
      const set = handlers.get(event) ?? new Set();
      set.add(handler as (p: unknown) => void);
      handlers.set(event, set);
      return () => set.delete(handler as (p: unknown) => void);
    },
  };
}
export { EVT };
