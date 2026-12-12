// Limits that MUST equal the constants in crates/settings/src/lib.rs (MAX_*). Backend `save` returns
// `ValueTooLarge(field)` past them. A test pins the numbers against the Rust source file.
import type { Settings } from "./types";

export const LIMITS = {
  aboutMeChars: 20_000,
  blockRules: 1000,
  blockPatternChars: 500,
  hotkeyChars: 100,
  languageChars: 64,
} as const;

/** Rust `chars().count()` counts code points; JS `.length` counts UTF-16 units. Use code points. */
export function countChars(s: string): number {
  let n = 0;
  for (const _ of s) n++;
  return n;
}

export type IssueField = "about_me" | "hotkey" | "region_hotkey" | "language_mode" | "block_rules_count" | "block_rules_pattern";
export interface LimitIssue {
  field: IssueField;
  max: number;
}

/** Same checks, same order as `check_limits` in the settings crate. Empty = the backend will accept it. */
export function checkLimits(s: Settings): LimitIssue[] {
  const out: LimitIssue[] = [];
  if (countChars(s.about_me) > LIMITS.aboutMeChars) out.push({ field: "about_me", max: LIMITS.aboutMeChars });
  if (countChars(s.hotkey) > LIMITS.hotkeyChars) out.push({ field: "hotkey", max: LIMITS.hotkeyChars });
  if (s.region_hotkey !== null && countChars(s.region_hotkey) > LIMITS.hotkeyChars) {
    out.push({ field: "region_hotkey", max: LIMITS.hotkeyChars });
  }
  if (typeof s.language_mode === "object" && countChars(s.language_mode.always) > LIMITS.languageChars) {
    out.push({ field: "language_mode", max: LIMITS.languageChars });
  }
  if (s.block_rules.length > LIMITS.blockRules) out.push({ field: "block_rules_count", max: LIMITS.blockRules });
  if (s.block_rules.some((r) => countChars(r.pattern) > LIMITS.blockPatternChars)) {
    out.push({ field: "block_rules_pattern", max: LIMITS.blockPatternChars });
  }
  return out;
}

/** Cut `s` to at most `max` code points (never inside an emoji). `cut` says whether anything was removed. */
export function clampChars(s: string, max: number): { text: string; cut: boolean } {
  let n = 0;
  let end = 0;
  for (const ch of s) {
    if (n === max) return { text: s.slice(0, end), cut: true };
    n++;
    end += ch.length;
  }
  return { text: s, cut: false };
}
