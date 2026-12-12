//! Text hygiene: length cap, NUL removal, UTF-16 decoding. No logging of text, ever.

use std::fmt;

/// Most characters (Unicode scalar values) a selection may carry. Longer text is cut and marked.
pub const MAX_SELECTION_CHARS: usize = 20_000;

/// Longest URL we accept from a browser address bar.
pub const MAX_URL_CHARS: usize = 2_048;

/// Text read from the user's selection, already cleaned. `Debug` never prints the text.
#[derive(Clone, PartialEq, Eq)]
pub struct CapturedText {
    text: String,
    truncated: bool,
}

impl CapturedText {
    pub fn as_str(&self) -> &str {
        &self.text
    }
    /// True when the original selection was longer than the cap.
    pub fn truncated(&self) -> bool {
        self.truncated
    }
    pub fn into_string(self) -> String {
        self.text
    }
    pub fn char_count(&self) -> usize {
        self.text.chars().count()
    }
}

impl fmt::Debug for CapturedText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CapturedText")
            .field("chars", &self.char_count())
            .field("truncated", &self.truncated)
            .finish()
    }
}

/// Removes every NUL, cuts to `cap` characters, and returns `None` for empty or
/// whitespace-only text.
pub fn clean_text(raw: &str, cap: usize) -> Option<CapturedText> {
    clean_inner(raw, cap, false)
}

fn clean_inner(raw: &str, cap: usize, already_cut: bool) -> Option<CapturedText> {
    let mut text = String::with_capacity(raw.len().min(cap.saturating_mul(4)));
    let mut kept = 0usize;
    let mut truncated = already_cut;
    for c in raw.chars() {
        if c == '\0' {
            continue;
        }
        if kept == cap {
            truncated = true;
            break;
        }
        text.push(c);
        kept += 1;
    }
    if text.trim().is_empty() {
        return None;
    }
    Some(CapturedText { text, truncated })
}

/// The part of a NUL-terminated UTF-16 buffer before the first NUL (clipboard `CF_UNICODETEXT`
/// semantics: bytes after the terminator are not text).
pub fn utf16_until_nul(units: &[u16]) -> &[u16] {
    match units.iter().position(|&u| u == 0) {
        Some(i) => &units[..i],
        None => units,
    }
}

/// How many UTF-16 units are enough to fill `cap` characters (a character takes at most two)
/// plus a margin that proves the text was longer.
pub fn units_needed(cap: usize) -> usize {
    cap.saturating_mul(2).saturating_add(2)
}

/// Decodes UTF-16 (unpaired surrogates become U+FFFD), reading at most `units_needed(cap)` units,
/// then applies `clean_text`. Embedded NULs are removed, not treated as a terminator; call
/// `utf16_until_nul` first for clipboard data.
pub fn decode_utf16_capped(units: &[u16], cap: usize) -> Option<CapturedText> {
    let limit = units_needed(cap);
    let cut = units.len() > limit;
    let slice = if cut { &units[..limit] } else { units };
    let decoded = String::from_utf16_lossy(slice);
    clean_inner(&decoded, cap, cut)
}
