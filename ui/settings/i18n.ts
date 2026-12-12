// Tiny string lookup. Flat keys, `{name}` placeholders. A missing key shows the key (never throws).
export type Strings = Record<string, string>;

export function fill(template: string, vars: Record<string, string | number> = {}): string {
  return template.replace(/\{(\w+)\}/g, (m, name: string) => (name in vars ? String(vars[name]) : m));
}

export function makeT(strings: Strings): (key: string, vars?: Record<string, string | number>) => string {
  return (key, vars) => fill(strings[key] ?? key, vars);
}

/** `2026-11-30` to a localized medium date. Bad input returns the input. */
export function formatDate(iso: string, lang: string): string {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(iso);
  if (!m) return iso;
  const d = new Date(Date.UTC(Number(m[1]), Number(m[2]) - 1, Number(m[3])));
  if (Number.isNaN(d.getTime())) return iso;
  return new Intl.DateTimeFormat(lang === "he" ? "he-IL" : "en-GB", { dateStyle: "medium", timeZone: "UTC" }).format(d);
}

/** Does the typed text equal the confirm phrase? Ignores case and surrounding spaces. */
export function confirmMatches(typed: string, phrase: string): boolean {
  return typed.trim().toLocaleLowerCase() === phrase.trim().toLocaleLowerCase() && phrase.trim() !== "";
}
