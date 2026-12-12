// Pure helpers for the attachment UI: size classes, formatting, base64, batch planning.
// Units: everything the user sees is MiB (1024*1024 bytes). The UI cap is 50 MiB = 52.4 MB, a little above the
// 50 MB provider limits of PLAN 20.6: it only stops obviously huge reads. The backend's per-provider guard
// (crates/attach) is the authority and answers `too_large` for anything over the real limit.
export const MIB = 1024 * 1024;
export const BIG_FILE_BYTES = 5 * MIB; // from here on: "add this big file?" (cost/size confirm)
export const MAX_UI_BYTES = 50 * MIB; // above this the UI does not even read the file
export const MAX_FILES = 10; // pending + queued files per question
export const ACCEPT = "image/png,image/jpeg,image/webp,application/pdf,.png,.jpg,.jpeg,.webp,.pdf";

export type SizeClass = "empty" | "ok" | "confirm" | "too_large";

export function classifySize(bytes: number): SizeClass {
  if (bytes <= 0) return "empty";
  if (bytes > MAX_UI_BYTES) return "too_large";
  return bytes >= BIG_FILE_BYTES ? "confirm" : "ok";
}

export function formatSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < MIB) return `${(bytes / 1024).toFixed(bytes < 10 * 1024 ? 1 : 0)} KiB`;
  return `${(bytes / MIB).toFixed(1)} MiB`;
}

export function bytesToBase64(bytes: Uint8Array): string {
  let bin = "";
  const step = 0x8000;
  for (let i = 0; i < bytes.length; i += step) bin += String.fromCharCode(...bytes.subarray(i, i + step));
  return btoa(bin);
}

/** One-line preview of long source text for the chip (the full text stays in the strip's enlarge view). */
export function clipText(s: string, max = 90): string {
  const one = s.replace(/\s+/g, " ").trim();
  return one.length > max ? one.slice(0, max - 1) + "…" : one;
}

/** Thumbnails come from the backend as data: URLs. Anything else (http, javascript, blob) is dropped. */
export function safeDataImage(u: string | null | undefined): string | null {
  return typeof u === "string" && /^data:image\/(png|jpe?g|webp|svg\+xml|gif);/i.test(u) ? u : null;
}

const KNOWN_REJECTIONS = new Set(["unsupported", "too_large", "provider_no_pdf", "empty", "other"]);
/** Strings key suffix for a rejection. An unknown string from the backend becomes the generic "other". */
export function rejectionKey(r: string | undefined): string {
  return r !== undefined && KNOWN_REJECTIONS.has(r) ? r : "other";
}

export interface PlannedFile { index: number; action: "add" | "confirm" }
export interface FilePlan {
  files: PlannedFile[];
  rejected: { index: number; rejection: "empty" | "too_large" }[];
  /** How many files were left out because of MAX_FILES. */
  overflow: number;
}

/** Decide what happens to a batch of dropped files before anything is read. */
export function planFiles(sizes: number[], alreadyHeld: number): FilePlan {
  const plan: FilePlan = { files: [], rejected: [], overflow: 0 };
  let room = Math.max(0, MAX_FILES - alreadyHeld);
  sizes.forEach((size, index) => {
    const c = classifySize(size);
    if (c === "empty" || c === "too_large") { plan.rejected.push({ index, rejection: c }); return; }
    if (room <= 0) { plan.overflow++; return; }
    room--;
    plan.files.push({ index, action: c === "confirm" ? "confirm" : "add" });
  });
  return plan;
}
