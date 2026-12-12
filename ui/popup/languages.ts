// Language list loader (PLAN 20.4). The data row lives in crates/prompt/data/languages.json;
// adding a language is one data row, no code. Hebrew and English stay first.
import raw from "../../crates/prompt/data/languages.json";
import type { LanguageEntry, LanguageMode } from "./types";

export function loadLanguages(rows: unknown): LanguageEntry[] {
  if (!Array.isArray(rows)) return [];
  const seen = new Set<string>();
  const out: LanguageEntry[] = [];
  for (const r of rows) {
    if (typeof r !== "object" || r === null) continue;
    const o = r as Record<string, unknown>;
    if (typeof o.code !== "string" || o.code === "" || seen.has(o.code)) continue;
    if (typeof o.native_name !== "string" || typeof o.english_name !== "string") continue;
    seen.add(o.code);
    const entry: LanguageEntry = {
      code: o.code,
      english_name: o.english_name,
      native_name: o.native_name,
      dir: o.dir === "rtl" ? "rtl" : "ltr",
    };
    if (typeof o.script_note === "string") entry.script_note = o.script_note;
    out.push(entry);
  }
  const rank = (c: string) => (c === "he" ? 0 : c === "en" ? 1 : 2);
  return out
    .map((e, i) => ({ e, i }))
    .sort((a, b) => rank(a.e.code) - rank(b.e.code) || a.i - b.i)
    .map((x) => x.e);
}

export const LANGUAGES: LanguageEntry[] = loadLanguages(raw);

export function findLanguage(list: LanguageEntry[], code: string | null | undefined): LanguageEntry | undefined {
  return list.find((l) => l.code === code);
}

/**
 * Direction of the answer container. A fixed language takes its `dir` from its entry;
 * "same as text" and "ask each time" before a choice use `auto` (the first strong character decides).
 * An unknown code falls back to ltr.
 */
export function answerDir(mode: LanguageMode, list: LanguageEntry[], chosen?: string | null): "rtl" | "ltr" | "auto" {
  const code = chosen ?? (typeof mode === "object" ? mode.always : null);
  if (code) return findLanguage(list, code)?.dir ?? "ltr";
  return "auto";
}

/** Code shown as the current language in the switch menu ("" when it follows the text). */
export function currentLanguageCode(mode: LanguageMode, chosen?: string | null): string {
  return chosen ?? (typeof mode === "object" ? mode.always : "");
}
