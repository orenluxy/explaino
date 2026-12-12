// Link safety. The model's label is never trusted: it is cleaned of invisible/bidi characters, the REAL host
// is always shown next to it, and a mismatch or hidden character forces a visible confirm with the full URL.

/** U+202A-202E, U+2066-2069 (bidi), U+200B-200F, U+2060, U+FEFF (zero width, marks). */
const HIDDEN = /[‪-‮⁦-⁩​-‏⁠﻿]/g;

export interface LinkInfo {
  url: string;
  /** Label with hidden characters removed (may be empty). */
  label: string;
  /** Real host of `url`; internationalised names are in punycode (xn--) exactly as the URL parser gives them. */
  host: string;
  hadHidden: boolean;
  /** The label looks like a URL or host and that host is not the target's host. */
  mismatch: boolean;
  punycode: boolean;
  needsConfirm: boolean;
}

export function stripHidden(s: string): string {
  return s.replace(HIDDEN, "");
}

const norm = (h: string) => h.toLowerCase().replace(/\.$/, "").replace(/^www\./, "");

/** U+3002, U+FF0E, U+FF61 read as a dot to a human and are mapped to one by the URL parser. */
const DOTS = /[\u3002\uFF0E\uFF61]/g;

/** Host a label claims to point at, or null when the label does not look like a URL or host. */
export function labelHost(label: string): string | null {
  const t = label.trim().replace(DOTS, ".");
  try {
    if (/^https?:\/\//i.test(t)) return new URL(t).hostname;
    // [userinfo@]host[:port][/path]: userinfo, port and a trailing dot are not part of the host a person reads
    const m = /^(?:[^\s/@?#]*@)?([^\s/@:?#]+)(?::\d{1,5})?(?:[/?#]\S*)?$/.exec(t);
    if (m) {
      const host = (m[1] as string).replace(/\.+$/, "");
      if (/^[^\s/.]+(?:\.[^\s/.]+)*\.[^\s/.]{2,}$/.test(host)) return new URL("https://" + host).hostname;
    }
  } catch {
    return t; // unparsable host-like label: treat as a mismatch
  }
  return null;
}

export function linkInfo(rawLabel: string, url: string): LinkInfo {
  const label = stripHidden(rawLabel);
  const hadHidden = label !== rawLabel;
  let host = "";
  try {
    host = new URL(url).hostname;
  } catch {
    host = "";
  }
  const claimed = labelHost(label);
  const mismatch = claimed !== null && norm(claimed) !== norm(host);
  const punycode = host.split(".").some((p) => p.startsWith("xn--"));
  return { url, label, host, hadHidden, mismatch, punycode, needsConfirm: hadHidden || mismatch || punycode || host === "" };
}
