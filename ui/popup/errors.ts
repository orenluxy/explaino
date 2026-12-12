// ProviderError arrives as serde JSON: unit variants as a string ("auth"), data variants as
// {"rate_limited":{"retry_after_secs":3}}, {"network":"msg"}, {"server":{"status":503}}.
import type { ErrorInfo, ErrorKind } from "./types";

const KINDS: readonly ErrorKind[] = ["auth", "rate_limited", "network", "bad_request", "unsupported", "server", "cancelled", "other"];
const MAX_DETAIL = 200;

function clip(s: string): string {
  return s.length > MAX_DETAIL ? s.slice(0, MAX_DETAIL) + "..." : s;
}

export function normalizeProviderError(raw: unknown): ErrorInfo {
  if (typeof raw === "string") {
    return (KINDS as readonly string[]).includes(raw) ? { kind: raw as ErrorKind } : { kind: "other", detail: clip(raw) };
  }
  if (typeof raw === "object" && raw !== null) {
    const entries = Object.entries(raw as Record<string, unknown>);
    const [key, val] = entries[0] ?? [];
    if (key === undefined || !(KINDS as readonly string[]).includes(key)) return { kind: "other" };
    const kind = key as ErrorKind;
    if (kind === "rate_limited") {
      const secs = (val as { retry_after_secs?: unknown } | null)?.retry_after_secs;
      return typeof secs === "number" ? { kind, retryAfterSecs: secs } : { kind };
    }
    if (kind === "server") {
      const status = (val as { status?: unknown } | null)?.status;
      return typeof status === "number" ? { kind, status } : { kind };
    }
    if (typeof val === "string" && val !== "") return { kind, detail: clip(val) };
    return { kind };
  }
  return { kind: "other" };
}

/** Fill `{n}`-style placeholders in a strings-file text. */
export function fill(template: string, vars: Record<string, string | number>): string {
  return template.replace(/\{(\w+)\}/g, (m, k: string) => (k in vars ? String(vars[k]) : m));
}

/** Strings key for the title of an error kind, and whether a retry button makes sense. */
export function errorKeys(info: ErrorInfo): { title: string; body: string; canRetry: boolean; canSettings: boolean } {
  const k = info.kind;
  return {
    title: `err.${k}.title`,
    body: k === "rate_limited" && info.retryAfterSecs !== undefined ? "err.rate_limited.body_wait" : `err.${k}.body`,
    canRetry: k !== "auth" && k !== "unsupported" && k !== "bad_request",
    canSettings: k === "auth" || k === "unsupported",
  };
}
