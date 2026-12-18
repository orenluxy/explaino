// Settings window navigation: one section is visible at a time.
export const SECTIONS = [
  "sec-explain", "sec-hotkeys", "sec-blocklist", "sec-providers", "sec-aboutme", "sec-privacy", "sec-appearance", "sec-about",
] as const;
export type SectionId = (typeof SECTIONS)[number];

export const isSection = (v: unknown): v is SectionId => typeof v === "string" && (SECTIONS as readonly string[]).includes(v);

// The last chosen section lives in module memory (no web storage: the CSP/source rules forbid it).
// It survives a remount of the screen but not a new window or process.
let remembered: SectionId = "sec-explain";
export const rememberedSection = (): SectionId => remembered;
export const rememberSection = (id: SectionId): void => { remembered = id; };

/** Arrow-key target in a tablist. In RTL the first tab is on the right, so ArrowLeft moves forward. */
export function keyTarget(current: SectionId, key: string, rtl: boolean): SectionId | null {
  const i = SECTIONS.indexOf(current);
  const last = SECTIONS.length - 1;
  const fwd = rtl ? "ArrowLeft" : "ArrowRight";
  const back = rtl ? "ArrowRight" : "ArrowLeft";
  if (key === fwd || key === "ArrowDown") return SECTIONS[i === last ? 0 : i + 1]!;
  if (key === back || key === "ArrowUp") return SECTIONS[i === 0 ? last : i - 1]!;
  if (key === "Home") return SECTIONS[0];
  if (key === "End") return SECTIONS[last]!;
  return null;
}

/** Which section holds the problem behind a blocked save (save-logic.ts reasons). */
export function sectionForReason(reason: string): SectionId | null {
  if (reason.startsWith("hotkey")) return "sec-hotkeys";
  if (reason === "rules") return "sec-blocklist";
  if (reason === "limits") return "sec-aboutme";
  return null;
}
