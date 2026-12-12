// Never-capture rule patterns: validation and a UI-only guess of what a pattern targets.
// Dialect: `*` = any text, `?` = one character, everything else literal, case-insensitive.
// UNVERIFIED: the matcher lives in crates/capture (T8b); if it supports more syntax this stays a safe subset.
import type { BlockAction, BlockRule } from "./types";
import { LIMITS, countChars } from "./limits";

export type PatternProblem = "empty" | "too_long" | "control_chars" | "matches_everything";
export type RuleProblem = PatternProblem | "duplicate";

// eslint-disable-next-line no-control-regex
const CONTROL = /[\u0000-\u001f\u007f]/;

export function validatePattern(raw: string): PatternProblem | null {
  const p = raw.trim();
  if (p === "") return "empty";
  if (countChars(p) > LIMITS.blockPatternChars) return "too_long";
  if (CONTROL.test(p)) return "control_chars";
  if (/^[*?.]+$/.test(p)) return "matches_everything"; // `*`, `?*`, and `*.*` (any name with a dot)
  return null;
}

/** Problems per rule (same index). A second rule with the same pattern (ignoring case) is a duplicate. */
export function validateRules(rules: readonly BlockRule[]): (RuleProblem | null)[] {
  const seen = new Set<string>();
  return rules.map((r) => {
    const own = validatePattern(r.pattern);
    if (own) return own;
    const key = r.pattern.trim().toLowerCase();
    if (seen.has(key)) return "duplicate";
    seen.add(key);
    return null;
  });
}

export type RuleKind = "url" | "process" | "title" | "any";

/** Display hint only: the stored rule has no kind, the capture code tries process, title and URL. */
export function guessKind(pattern: string): RuleKind {
  const p = pattern.trim().toLowerCase();
  if (p.includes("://") || p.startsWith("www.") || /^[^\s/]*\.[a-z]{2,}[^\s]*\//.test(p)) return "url";
  if (/\.exe\*?$/.test(p)) return "process";
  if (/\s/.test(p) || /[^\x00-\x7f]/.test(p)) return "title";
  return "any";
}

/** A new rule starts as "never capture": the safe choice if the user adds a pattern and moves on. */
export const DEFAULT_NEW_RULE_ACTION: BlockAction = "never";

/** Pure "add rule": trims, validates, rejects duplicates and a full list. */
export function addRule(
  rules: readonly BlockRule[], pattern: string, action: BlockAction = DEFAULT_NEW_RULE_ACTION,
): { rules: BlockRule[]; problem: RuleProblem | "limit" | null } {
  if (rules.length >= LIMITS.blockRules) return { rules: [...rules], problem: "limit" };
  const own = validatePattern(pattern);
  if (own) return { rules: [...rules], problem: own };
  const p = pattern.trim();
  if (rules.some((r) => r.pattern.trim().toLowerCase() === p.toLowerCase())) return { rules: [...rules], problem: "duplicate" };
  return { rules: [...rules, { pattern: p, action }], problem: null };
}
