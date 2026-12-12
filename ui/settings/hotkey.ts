// Hotkey picker logic: turn a keydown into the string stored in settings, and sanity-check it.
// Format: modifiers in fixed order `Ctrl+Alt+Shift+Win+` then one key name, e.g. `Ctrl+Shift+E`, `Alt+F9`.
// UNVERIFIED: the shell crate (T9) owns the real parser. The backend `hotkey_check` is the authority;
// this module only produces canonical text and rejects what can never work.
import { LIMITS, countChars } from "./limits";

export interface KeyInfo {
  code: string;
  key: string;
  ctrlKey: boolean;
  altKey: boolean;
  shiftKey: boolean;
  metaKey: boolean;
}

const MODIFIER_CODES = /^(Control|Shift|Alt|Meta|OS)(Left|Right)?$/;

/** KeyboardEvent.code to the key name used in the string. `null` = not usable as the main key. */
export function keyName(code: string): string | null {
  if (MODIFIER_CODES.test(code)) return null;
  let m = /^Key([A-Z])$/.exec(code);
  if (m) return m[1]!;
  m = /^Digit([0-9])$/.exec(code);
  if (m) return m[1]!;
  m = /^Numpad([0-9])$/.exec(code);
  if (m) return `Num${m[1]}`;
  if (/^F([1-9]|1[0-9]|2[0-4])$/.test(code)) return code;
  const map: Record<string, string> = {
    Space: "Space", Enter: "Enter", Insert: "Insert", Delete: "Delete", Home: "Home", End: "End",
    PageUp: "PageUp", PageDown: "PageDown", ArrowUp: "Up", ArrowDown: "Down", ArrowLeft: "Left", ArrowRight: "Right",
    Minus: "-", Equal: "=", BracketLeft: "[", BracketRight: "]", Semicolon: ";", Quote: "'", Comma: ",",
    Period: ".", Slash: "/", Backslash: "\\", Backquote: "`",
  };
  return map[code] ?? null;
}

export type CaptureResult =
  | { kind: "pending" } // only modifiers so far
  | { kind: "cancel" } // Escape or Tab: leave recording, keyboard users must never get stuck
  | { kind: "need_modifier"; text: string }
  | { kind: "reserved"; text: string }
  | { kind: "ok"; text: string };

/** Combinations the OS or every program already uses. Same message as the backend's `os_reserved`. */
const RESERVED = new Set(
  ["Ctrl+C", "Ctrl+V", "Ctrl+X", "Ctrl+Z", "Ctrl+A", "Ctrl+S", "Ctrl+Alt+Delete", "Alt+F4", "Alt+Tab", "Win+L", "Win+D"].map((x) => x.toLowerCase()),
);
export function isReserved(text: string): boolean {
  return RESERVED.has(text.toLowerCase());
}

export function captureHotkey(ev: KeyInfo): CaptureResult {
  if (ev.code === "Escape" || ev.code === "Tab") return { kind: "cancel" };
  const name = keyName(ev.code);
  if (name === null) return { kind: "pending" };
  const text = formatHotkey({ ctrl: ev.ctrlKey, alt: ev.altKey, shift: ev.shiftKey, win: ev.metaKey }, name);
  // A global hotkey needs Ctrl, Alt or Win. Shift alone types capitals; a bare F-key fires while you type or use other programs.
  if (!(ev.ctrlKey || ev.altKey || ev.metaKey)) return { kind: "need_modifier", text };
  if (isReserved(text)) return { kind: "reserved", text };
  return { kind: "ok", text };
}

export function formatHotkey(mods: { ctrl: boolean; alt: boolean; shift: boolean; win: boolean }, key: string): string {
  const parts: string[] = [];
  if (mods.ctrl) parts.push("Ctrl");
  if (mods.alt) parts.push("Alt");
  if (mods.shift) parts.push("Shift");
  if (mods.win) parts.push("Win");
  parts.push(key);
  return parts.join("+");
}

export type HotkeyProblem = "too_long" | "no_key" | "need_modifier" | "unknown_modifier" | "reserved";

/** Check a stored string (also used for values that did not come from the picker). Empty = not set = fine. */
export function validateHotkeyText(text: string): HotkeyProblem | null {
  if (text === "") return null;
  if (countChars(text) > LIMITS.hotkeyChars) return "too_long";
  const parts = text.split("+");
  const key = parts[parts.length - 1] ?? "";
  if (key === "") return "no_key";
  const mods = parts.slice(0, -1);
  if (mods.some((m) => !["Ctrl", "Alt", "Shift", "Win"].includes(m))) return "unknown_modifier";
  if (!mods.some((m) => m === "Ctrl" || m === "Alt" || m === "Win")) return "need_modifier";
  if (isReserved(text)) return "reserved";
  return null;
}

export function sameHotkey(a: string | null, b: string | null): boolean {
  return a !== null && b !== null && a !== "" && a.toLowerCase() === b.toLowerCase();
}

/** Pieces to draw as key caps. */
export function hotkeyParts(text: string): string[] {
  return text === "" ? [] : text.split("+").filter((p) => p !== "");
}
