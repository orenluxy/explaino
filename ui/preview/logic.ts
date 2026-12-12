// Pure logic for the preview window (T14). No DOM: unit-tested in logic.test.ts.
import { MASK_KINDS, type MaskKind, type PreviewPayload, type PrivacyRating } from "./ipc";

export type RenderSeg = { kind: "text"; text: string } | { kind: "masked"; mask: MaskKind };

/** Defensive read of backend segments: drops junk, merges neighbouring text, unknown mask kind -> "other". */
export function normalizeSegments(raw: unknown): RenderSeg[] {
  const out: RenderSeg[] = [];
  if (!Array.isArray(raw)) return out;
  for (const item of raw) {
    if (typeof item !== "object" || item === null) continue;
    const r = item as Record<string, unknown>;
    if (r.kind === "text" && typeof r.text === "string") {
      if (r.text === "") continue;
      const last = out[out.length - 1];
      if (last && last.kind === "text") last.text += r.text;
      else out.push({ kind: "text", text: r.text });
    } else if (r.kind === "masked") {
      const mask = MASK_KINDS.includes(r.mask as MaskKind) ? (r.mask as MaskKind) : "other";
      out.push({ kind: "masked", mask });
    }
  }
  return out;
}

export function countMasked(segs: RenderSeg[]): number {
  return segs.reduce((n, s) => n + (s.kind === "masked" ? 1 : 0), 0);
}

export type Variant = "preview" | "confirm_once";

/**
 * Which wording the window uses.
 * - Setting ON: normal preview (D4), whatever the provider.
 * - Setting OFF, low-privacy provider, D14 rule ON, not yet confirmed this session, and an image goes out:
 *   the "confirm once per session" variant (D14).
 * - Otherwise null: the backend should not have opened this window. The UI then shows the normal preview.
 */
export function selectVariant(p: Pick<PreviewPayload, "preview_before_send" | "confirm_low_privacy" | "confirmed_this_session" | "image" | "provider">): Variant | null {
  if (p.preview_before_send) return "preview";
  const low = p.provider.rating === "low";
  if (low && p.confirm_low_privacy && !p.confirmed_this_session && p.image !== null) return "confirm_once";
  return null;
}

/** The variant the component renders (null from selectVariant falls back to the normal preview). */
export function effectiveVariant(p: Parameters<typeof selectVariant>[0]): Variant {
  return selectVariant(p) ?? "preview";
}

/** The low-privacy warning shows whenever the provider is rated low, in either variant. */
export function showsLowWarning(rating: PrivacyRating): boolean {
  return rating === "low";
}

export type KeyAction = "send" | "cancel" | "close_lightbox" | null;

const OWN_ENTER_TAGS = new Set(["BUTTON", "A", "SUMMARY", "INPUT", "TEXTAREA", "SELECT"]);

/**
 * Enter = send, Esc = cancel (Esc closes the enlarged image first).
 * Enter is left alone on controls that handle it themselves (buttons, links, inputs, selects, editable text).
 * Held keys (`repeat`) never act.
 */
export function keyAction(
  e: { key: string; shiftKey?: boolean; ctrlKey?: boolean; altKey?: boolean; metaKey?: boolean; isComposing?: boolean; repeat?: boolean },
  ctx: { targetTag: string; editable?: boolean; lightboxOpen: boolean; busy: boolean },
): KeyAction {
  if (e.isComposing || e.repeat || e.ctrlKey || e.altKey || e.metaKey) return null;
  if (e.key === "Escape") return ctx.lightboxOpen ? "close_lightbox" : ctx.busy ? null : "cancel";
  if (e.key === "Enter" && !e.shiftKey) {
    if (ctx.lightboxOpen || ctx.busy || ctx.editable) return null;
    if (OWN_ENTER_TAGS.has(ctx.targetTag)) return null;
    return "send";
  }
  return null;
}

/**
 * The only image sources the UI will load: base64 data URLs of png, jpeg or webp (the CSP allows img-src 'self' data:).
 * Refused: svg, http(s), file, blob, javascript, anything else.
 */
export function isAllowedImageSrc(src: unknown): boolean {
  return typeof src === "string" && /^data:image\/(png|jpeg|webp);base64,[A-Za-z0-9+/]+={0,2}$/.test(src);
}

const BIDI_CONTROLS = /[\u200E\u200F\u061C\u202A-\u202E\u2066-\u2069]/g;

/** Text for DISPLAY only. Direction-control characters become a visible marker, so the user sees something odd is there. */
export function displayText(s: string): string {
  return s.replace(BIDI_CONTROLS, (c) => `\u27EAU+${c.charCodeAt(0).toString(16).toUpperCase().padStart(4, "0")}\u27EB`);
}

/** The value if it is one of the known keys, else the fallback. Used so an unknown backend value never reaches a label key. */
export function knownOr<T extends string>(value: unknown, known: readonly T[], fallback: T): T {
  return known.includes(value as T) ? (value as T) : fallback;
}

/** Tab wrapping for the focus trap. Returns the index to focus, or null to let the browser move on. */
export function trapTab(count: number, current: number, shift: boolean): number | null {
  if (count <= 0) return null;
  if (current < 0) return shift ? count - 1 : 0;
  if (!shift && current === count - 1) return 0;
  if (shift && current === 0) return count - 1;
  return null;
}

export function formatBytes(n: number): string {
  if (!Number.isFinite(n) || n < 0) return "?";
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(n < 10240 ? 1 : 0)} KB`;
  return `${(n / (1024 * 1024)).toFixed(1)} MB`;
}

/** Replace {name} placeholders. Text only: the result is always rendered as text, never as HTML. */
export function fill(template: string, vars: Record<string, string | number>): string {
  return template.replace(/\{(\w+)\}/g, (m, k: string) => (k in vars ? String(vars[k]) : m));
}

export type Part = { text: string; ltr: boolean };

/** Like fill(), but returns parts; the values named in `ltrKeys` are flagged so the view wraps them in <bdi dir="ltr">. No control characters. */
export function fillParts(template: string, vars: Record<string, string | number>, ltrKeys: readonly string[] = []): Part[] {
  const out: Part[] = [];
  for (const [i, piece] of template.split(/\{(\w+)\}/).entries()) {
    if (i % 2 === 0) { if (piece) out.push({ text: piece, ltr: false }); }
    else out.push(piece in vars ? { text: String(vars[piece]), ltr: ltrKeys.includes(piece) } : { text: `{${piece}}`, ltr: false });
  }
  return out;
}
