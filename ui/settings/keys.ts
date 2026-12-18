// API-key input handling. A key lives in the input box until "save", then it is gone from the UI:
// never echoed back, never written to any browser storage, the URL or the log (a test greps for that).
import type { ProviderId } from "./types";

export const KEY_MIN = 8;
export const KEY_MAX = 512;

export type KeyProblem = "empty" | "whitespace" | "too_short" | "too_long" | "non_ascii" | "wrong_kind";

/** Text that is a known non-API-key credential of the provider. Same rule as appcore `key_kind_problem`:
 *  Anthropic `sk-ant-oat` / `sk-ant-ort` (Claude subscription sign-in token), `sk-ant-admin` (admin key). */
export function isWrongKeyKind(provider: ProviderId, raw: string): boolean {
  const k = cleanKey(raw);
  return provider === "anthropic" && ["sk-ant-oat", "sk-ant-ort", "sk-ant-admin"].some((p) => k.startsWith(p));
}

/** Pasted keys often carry a trailing newline or space: trim the ends, reject spaces inside. */
export function cleanKey(raw: string): string {
  return raw.trim();
}

export function validateKey(raw: string, provider?: ProviderId): KeyProblem | null {
  const k = cleanKey(raw);
  if (provider && k !== "" && isWrongKeyKind(provider, k)) return "wrong_kind";
  if (k === "") return "empty";
  if (/\s/.test(k)) return "whitespace";
  if (!/^[\x21-\x7e]+$/.test(k)) return "non_ascii";
  if (k.length < KEY_MIN) return "too_short";
  if (k.length > KEY_MAX) return "too_long";
  return null;
}

/** Soft hint, never blocks: does the text look like the provider's usual key shape? */
export function looksLikeProviderKey(provider: ProviderId, raw: string): boolean {
  const k = cleanKey(raw);
  switch (provider) {
    case "anthropic": return k.startsWith("sk-ant-");
    case "openai": return k.startsWith("sk-");
    case "google": return k.startsWith("AIza");
    default: return true; // DeepSeek / OpenRouter: no reliable shape to check
  }
}
