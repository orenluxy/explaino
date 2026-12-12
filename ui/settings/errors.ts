// Turn whatever the backend rejects with into one shape. Never carries a key.
import type { ProviderId } from "./types";

export interface IpcError {
  code: string;
  /** For `value_too_large`: the field name the settings crate reported (`about_me`, `hotkey`, `block_rules count`...). */
  field?: string;
  message?: string;
}

/**
 * Accepts: `{code, field?, message?}`; a plain string such as the Display text
 * `settings value too large: about_me`; an Error; anything else.
 */
export function toIpcError(e: unknown): IpcError {
  if (e && typeof e === "object") {
    const o = e as Record<string, unknown>;
    if (typeof o.code === "string") {
      return { code: o.code, field: typeof o.field === "string" ? o.field : undefined, message: typeof o.message === "string" ? o.message : undefined };
    }
    if (e instanceof Error) return fromText(e.message);
  }
  return fromText(typeof e === "string" ? e : "");
}

function fromText(text: string): IpcError {
  const m = /value too large: (.+)$/.exec(text.trim());
  if (m) return { code: "value_too_large", field: m[1] };
  return { code: "other", message: text || undefined };
}

/** Field name from the Rust error to the key suffix used in strings (`field.<x>`). */
export function fieldKey(field: string): string {
  return field.trim().replace(/\s+/g, "_");
}

const PROVIDER_WORDS: [RegExp, ProviderId][] = [
  [/anthropic|claude/i, "anthropic"],
  [/openai|chatgpt|gpt/i, "openai"],
  [/google|gemini/i, "google"],
  [/deepseek/i, "deepseek"],
  [/openrouter/i, "openrouter"],
];

/** Which provider cards to flag from dropped field names. Names that match nothing stay unmatched. */
export function droppedProviders(fields: readonly string[]): { providers: ProviderId[]; unmatched: string[] } {
  const providers = new Set<ProviderId>();
  const unmatched: string[] = [];
  for (const f of fields) {
    const hit = PROVIDER_WORDS.find(([re]) => re.test(f));
    if (hit) providers.add(hit[1]);
    else unmatched.push(f);
  }
  return { providers: [...providers], unmatched };
}
