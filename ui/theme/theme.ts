// Appearance logic (G1). Plain TypeScript, no imports, no network. Safe to read without a bundler
// (types are erased by any TS tool; test/test.js mirrors the same DOM contract in plain JS).

export type Appearance = "light" | "dark" | "system";
export type GlassMode = "full" | "reduced" | "off";
export type LangDir = "rtl" | "ltr";

const root = (): HTMLElement => document.documentElement;

/** light/dark set data-theme; system removes it so prefers-color-scheme decides. */
export function applyAppearance(mode: Appearance): void {
  if (mode === "light" || mode === "dark") root().setAttribute("data-theme", mode);
  else root().removeAttribute("data-theme");
}

/** full = default look; reduced = small blur, higher opacity; off = solid surfaces. */
export function applyGlass(mode: GlassMode): void {
  if (mode === "reduced" || mode === "off") root().setAttribute("data-glass", mode);
  else root().removeAttribute("data-glass");
}

/** The OS says "no transparency" (Rust pushes it): toggles the class `no-glass` on <html>. */
export function applyNoGlass(on: boolean): void {
  root().classList.toggle("no-glass", on);
}

/** Direction from the language entry (languages.json `dir`). Anything else falls back to ltr. */
export function applyDir(langDir: LangDir | string, langCode?: string): void {
  const dir = langDir === "rtl" ? "rtl" : "ltr";
  root().setAttribute("dir", dir);
  if (langCode) root().setAttribute("lang", langCode);
}
