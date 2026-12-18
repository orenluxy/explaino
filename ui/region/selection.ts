// Pure logic of the region overlay (V6, PLAN 21). No DOM: tested in selection.test.ts.
// Coordinates are CSS pixels of the overlay viewport. The Rust side maps them to physical screen
// pixels with the window's real size (crates/shell/src/region.rs), so nothing here knows the DPI.

export interface Point {
  x: number;
  y: number;
}
export interface Size {
  width: number;
  height: number;
}
/** Same wire names as `shell::region::CssRect`. */
export interface Box {
  x: number;
  y: number;
  width: number;
  height: number;
}

/**
 * idle: the screen is dimmed, nothing drawn yet. dragging: the left button is down.
 * sending: the region was confirmed; the page clears itself so the overlay is not in the image.
 */
export type Phase = "idle" | "dragging" | "sending";

export interface RegionState {
  phase: Phase;
  start: Point | null;
  current: Point | null;
  /** The shell opened the overlay (event) and no confirm or cancel came since. Only then does focus loss cancel. */
  open: boolean;
}

export type Intent =
  | { kind: "none" }
  | { kind: "redraw" }
  | { kind: "confirm"; rect: Box }
  | { kind: "cancel" };

/** A smaller drag (CSS pixels, either side) is a click: it draws nothing and the overlay stays.
 *  Same number as `MIN_SIDE_PHYSICAL` in crates/shell/src/region.rs (a test compares them): at 100% scale one CSS
 *  pixel is one physical pixel, and at a higher scale a drag this big is at least as big in physical pixels. A drag
 *  the page accepts is therefore never refused by the shell, which would hide the overlay with nothing captured. */
export const MIN_SIDE_CSS = 8;

export const MOUSE_LEFT = 0;
export const MOUSE_RIGHT = 2;

export function initialState(): RegionState {
  return { phase: "idle", start: null, current: null, open: false };
}

/** The state right after the shell showed the overlay. */
export function openedState(): RegionState {
  return { ...initialState(), open: true };
}

function clamp(v: number, lo: number, hi: number): number {
  if (!Number.isFinite(v)) return lo;
  return Math.min(Math.max(v, lo), hi);
}

export function clampPoint(p: Point, vp: Size): Point {
  return { x: clamp(p.x, 0, Math.max(0, vp.width)), y: clamp(p.y, 0, Math.max(0, vp.height)) };
}

/** The rectangle between two corners, any drag direction. */
export function normalize(a: Point, b: Point): Box {
  const x = Math.min(a.x, b.x);
  const y = Math.min(a.y, b.y);
  return { x, y, width: Math.abs(a.x - b.x), height: Math.abs(a.y - b.y) };
}

export function isBigEnough(b: Box): boolean {
  return b.width >= MIN_SIDE_CSS && b.height >= MIN_SIDE_CSS;
}

/** The rectangle being drawn, or null. */
export function currentBox(s: RegionState): Box | null {
  return s.start && s.current ? normalize(s.start, s.current) : null;
}

const NONE: Intent = { kind: "none" };
const cancelled = (): [RegionState, Intent] => [initialState(), { kind: "cancel" }];

function confirmOrStay(s: RegionState): [RegionState, Intent] {
  const box = currentBox(s);
  if (!box || !isBigEnough(box)) return [{ ...s, phase: "idle", start: null, current: null }, { kind: "redraw" }];
  return [{ ...s, phase: "sending", open: false }, { kind: "confirm", rect: box }];
}

export function pointerDown(s: RegionState, p: Point, button: number, vp: Size): [RegionState, Intent] {
  if (s.phase === "sending") return [s, NONE];
  if (button === MOUSE_RIGHT) return cancelled();
  if (button !== MOUSE_LEFT) return [s, NONE];
  const at = clampPoint(p, vp);
  return [{ ...s, phase: "dragging", start: at, current: at }, { kind: "redraw" }];
}

export function pointerMove(s: RegionState, p: Point, vp: Size): [RegionState, Intent] {
  if (s.phase !== "dragging") return [s, NONE];
  return [{ ...s, current: clampPoint(p, vp) }, { kind: "redraw" }];
}

/** Releasing the left button confirms the drawn rectangle (a click draws nothing and keeps the overlay). */
export function pointerUp(s: RegionState, p: Point, button: number, vp: Size): [RegionState, Intent] {
  if (s.phase !== "dragging" || button !== MOUSE_LEFT) return [s, NONE];
  return confirmOrStay({ ...s, current: clampPoint(p, vp) });
}

/** The parts of a KeyboardEvent the overlay reads. */
export interface KeyLike {
  key: string;
  isComposing: boolean;
  repeat: boolean;
}

/** Escape cancels in any phase but sending. Enter confirms the rectangle being drawn. */
export function key(s: RegionState, e: KeyLike): [RegionState, Intent] {
  if (s.phase === "sending" || e.isComposing) return [s, NONE];
  if (e.key === "Escape" || e.key === "Esc") return cancelled();
  if (e.key === "Enter" && !e.repeat && s.phase === "dragging") return confirmOrStay(s);
  return [s, NONE];
}

/** The context menu (right click) cancels; it never opens a menu here. */
export function contextMenu(s: RegionState): [RegionState, Intent] {
  if (s.phase === "sending") return [s, NONE];
  return cancelled();
}

/** Focus went to another window while the overlay was open: cancel, so no invisible window is left in the way. */
export function blur(s: RegionState): [RegionState, Intent] {
  if (s.phase === "sending" || !s.open) return [s, NONE];
  return cancelled();
}

/** What the page draws. */
export interface View {
  /** Dim the whole screen (nothing drawn yet). */
  dimAll: boolean;
  /** The rectangle, shown clear inside a dimmed screen. */
  box: Box | null;
  /** Draw nothing at all: the overlay is about to be hidden and the screen captured. */
  clear: boolean;
}

export function view(s: RegionState): View {
  if (s.phase === "sending") return { dimAll: false, box: null, clear: true };
  const box = s.phase === "dragging" ? currentBox(s) : null;
  return { dimAll: box === null, box, clear: false };
}
