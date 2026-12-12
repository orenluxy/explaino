//! Best-effort redaction of secrets in text and of rectangles in raw pixel buffers.
//!
//! Pure functions, no I/O, no logging, no network, no dependencies beyond `contracts`.
//! Redaction is best effort and the UI says so: a miss is possible, a false mask is possible.
//!
//! # Public API
//!
//! * [`redact_text`] takes text plus [`RedactOptions`] and returns a [`Redaction`]:
//!   the text with every secret replaced by a typed marker such as `[REDACTED:card]`,
//!   and a list of [`Span`]s (kind + range, never the secret itself) for the preview UI.
//! * [`redact_rgba`] fills or pixelates [`Rect`]s (for example UIA password-field rects)
//!   in a raw RGBA8 buffer, in place. PNG is not handled here: the caller decodes and
//!   encodes, so this crate needs no image dependency.
//!
//! # Offsets are UTF-16 code units
//!
//! The UI is JavaScript, whose string indices are UTF-16 code units. Every `start`/`end`
//! in a [`Span`] counts UTF-16 units (a non-BMP character such as an emoji counts 2),
//! never bytes and never Unicode scalar values. `start..end` refers to the ORIGINAL text.
//! `out_start..out_end` refers to the marker inside the REDACTED text.
//!
//! # What is detected
//!
//! Credit cards (13-19 digits, spaces or dashes, Luhn, plausible first digit), Israeli ID
//! (9 digits with check digit), IBAN (mod 97, known country lengths), API keys and tokens
//! (`sk-`, `ghp_`, `AKIA`, `xox*`, JWT shape, plus long hex / base64 strings that pass an
//! entropy check), PEM private key blocks, values after `password:` / `סיסמה:`, and
//! optionally e-mail addresses (off by default).
//!
//! Password rule: labels `password`, `passwd`, `passphrase`, `passw`, `pwd`, `pass`, `secret`
//! and Hebrew `סיסמה/סיסמא/סיסמת` (with up to three attached prefix letters ה ב ל ש ו כ מ),
//! followed by `:`, `=` or fullwidth `：` (bidi / zero-width marks allowed around it).
//! A quoted value ends at its closing quote (escaped quotes allowed). An unquoted value is the
//! whole rest of the line when the label starts a line or follows a quote, `{`, `,` or `;`;
//! when the label is inside a sentence only the next word is masked. So `Reset your password:
//! click the link` masks `click` (false positive), and a multi-word password written inside a
//! sentence leaks its tail. `Password is X` is not detected (too many false positives).
//!
//! Known limits: a 9-digit number passes the ID checksum 1 time in 10, so some order
//! numbers are masked; a 32+ char hex string such as a full git hash is masked on purpose.
//!
//! # Cost
//!
//! Linear in the input length: no regex engine, no backtracking, every scan advances.

use contracts::Rect;
use thiserror::Error;

// ------------------------------------------------------------------ public API

/// What a masked span was.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Card,
    NationalId,
    Iban,
    ApiKey,
    PrivateKey,
    Password,
    Email,
}

impl Kind {
    /// Short stable name used inside the marker and by the UI.
    pub fn label(self) -> &'static str {
        match self {
            Kind::Card => "card",
            Kind::NationalId => "id",
            Kind::Iban => "iban",
            Kind::ApiKey => "key",
            Kind::PrivateKey => "private_key",
            Kind::Password => "password",
            Kind::Email => "email",
        }
    }
}

/// One masked range. Never contains the secret itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub kind: Kind,
    /// Start in the original text, UTF-16 code units.
    pub start: usize,
    /// End (exclusive) in the original text, UTF-16 code units.
    pub end: usize,
    /// Start of the marker in the redacted text, UTF-16 code units.
    pub out_start: usize,
    /// End (exclusive) of the marker in the redacted text, UTF-16 code units.
    pub out_end: usize,
}

/// Switches for [`redact_text`]. `Default` = everything on except e-mail.
#[derive(Debug, Clone, Copy, Default)]
pub struct RedactOptions {
    /// Also mask e-mail addresses. Off by default.
    pub emails: bool,
}

/// Result of [`redact_text`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Redaction {
    pub text: String,
    pub spans: Vec<Span>,
}

/// Replace secret shapes in `text` with `[REDACTED:<kind>]`, keeping all other text.
pub fn redact_text(text: &str, opts: &RedactOptions) -> Redaction {
    let chars: Vec<char> = text.chars().collect();
    let mut cands: Vec<Cand> = Vec::new();
    find_private_keys(&chars, &mut cands);
    find_passwords(&chars, &mut cands);
    find_numbers(&chars, &mut cands);
    find_ibans(&chars, &mut cands);
    find_tokens(&chars, &mut cands);
    if opts.emails {
        find_emails(&chars, &mut cands);
    }

    // Overlap resolution: earliest start wins, then the longest.
    cands.sort_by(|a, b| a.s.cmp(&b.s).then(b.e.cmp(&a.e)));
    let mut kept: Vec<Cand> = Vec::new();
    let mut end = 0usize;
    for c in cands {
        if c.s >= end {
            end = c.e;
            kept.push(c);
        }
    }

    // UTF-16 offset of every char index.
    let mut off = Vec::with_capacity(chars.len() + 1);
    let mut acc = 0usize;
    for ch in &chars {
        off.push(acc);
        acc += ch.len_utf16();
    }
    off.push(acc);

    let mut out = String::with_capacity(text.len());
    let mut out_units = 0usize;
    let mut spans = Vec::with_capacity(kept.len());
    let mut pos = 0usize;
    for c in &kept {
        for ch in &chars[pos..c.s] {
            out.push(*ch);
            out_units += ch.len_utf16();
        }
        let marker = format!("[REDACTED:{}]", c.kind.label());
        let out_start = out_units;
        out_units += marker.encode_utf16().count();
        out.push_str(&marker);
        spans.push(Span { kind: c.kind, start: off[c.s], end: off[c.e], out_start, out_end: out_units });
        pos = c.e;
    }
    for ch in &chars[pos..] {
        out.push(*ch);
    }
    Redaction { text: out, spans }
}

/// How [`redact_rgba`] hides a rectangle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageMode {
    /// Solid colour, fully opaque. Cannot be reversed.
    Fill([u8; 3]),
    /// Mosaic: block averages with blocks at least 8 px and as tall as the rect.
    /// Glyph shapes are destroyed. A rect that is already one flat colour stays unchanged.
    Pixelate,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ImageError {
    #[error("pixel buffer has {actual} bytes, expected {expected} (width * height * 4)")]
    BadBuffer { expected: usize, actual: usize },
}

/// Redact `rects` in an RGBA8 buffer (row-major, 4 bytes per pixel) in place.
/// Rects are clipped to the image; negative origins are fine. Pixels outside every rect are
/// never touched. Returns how many rects overlapped the image.
pub fn redact_rgba(
    pixels: &mut [u8],
    width: u32,
    height: u32,
    rects: &[Rect],
    mode: ImageMode,
) -> Result<usize, ImageError> {
    let expected = (width as usize).saturating_mul(height as usize).saturating_mul(4);
    if pixels.len() != expected {
        return Err(ImageError::BadBuffer { expected, actual: pixels.len() });
    }
    let mut touched = 0;
    for r in rects {
        let x0 = i64::from(r.x).max(0);
        let y0 = i64::from(r.y).max(0);
        let x1 = (i64::from(r.x) + i64::from(r.width)).min(i64::from(width));
        let y1 = (i64::from(r.y) + i64::from(r.height)).min(i64::from(height));
        if x0 >= x1 || y0 >= y1 {
            continue;
        }
        touched += 1;
        let (x0, y0, x1, y1) = (x0 as usize, y0 as usize, x1 as usize, y1 as usize);
        let stride = width as usize * 4;
        match mode {
            ImageMode::Fill(rgb) => {
                for y in y0..y1 {
                    for x in x0..x1 {
                        let i = y * stride + x * 4;
                        pixels[i] = rgb[0];
                        pixels[i + 1] = rgb[1];
                        pixels[i + 2] = rgb[2];
                        pixels[i + 3] = 255;
                    }
                }
            }
            ImageMode::Pixelate => {
                let block = ((y1 - y0).max(8)).max(8);
                let mut by = y0;
                while by < y1 {
                    let ey = (by + block).min(y1);
                    let mut bx = x0;
                    while bx < x1 {
                        let ex = (bx + block).min(x1);
                        let mut sum = [0u64; 4];
                        for y in by..ey {
                            for x in bx..ex {
                                let i = y * stride + x * 4;
                                for (c, s) in sum.iter_mut().enumerate() {
                                    *s += u64::from(pixels[i + c]);
                                }
                            }
                        }
                        let n = ((ey - by) * (ex - bx)) as u64;
                        let avg = [0, 1, 2, 3].map(|c| (sum[c] / n) as u8);
                        for y in by..ey {
                            for x in bx..ex {
                                let i = y * stride + x * 4;
                                pixels[i..i + 4].copy_from_slice(&avg);
                            }
                        }
                        bx = ex;
                    }
                    by = ey;
                }
            }
        }
    }
    Ok(touched)
}

// ------------------------------------------------------------------ internals

/// Candidate range in char indices (not UTF-16).
#[derive(Debug, Clone, Copy)]
struct Cand {
    kind: Kind,
    s: usize,
    e: usize,
}

fn is_digit(c: char) -> bool {
    c.is_ascii_digit()
}

fn is_ascii_alnum_us(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// Bidi marks and zero-width characters that hide between a label and its value.
fn is_invisible(c: char) -> bool {
    matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}')
}

fn find_seq(chars: &[char], from: usize, to: usize, pat: &[char]) -> Option<usize> {
    let to = to.min(chars.len());
    if pat.is_empty() || to < pat.len() {
        return None;
    }
    let mut i = from;
    while i + pat.len() <= to {
        if chars[i..i + pat.len()] == *pat {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn cs(s: &str) -> Vec<char> {
    s.chars().collect()
}

// ---- private key blocks

fn find_private_keys(chars: &[char], out: &mut Vec<Cand>) {
    let begin = cs("-----BEGIN ");
    let dashes = cs("-----");
    let end_tag = cs("-----END ");
    let n = chars.len();
    let mut i = 0;
    while let Some(b) = find_seq(chars, i, n, &begin) {
        let hs = b + begin.len();
        let header_end = find_seq(chars, hs, (hs + 45).min(n), &dashes);
        let is_private = header_end
            .map(|h| chars[hs..h].iter().collect::<String>().contains("PRIVATE KEY"))
            .unwrap_or(false);
        let Some(h) = header_end.filter(|_| is_private) else {
            i = hs;
            continue;
        };
        let e = match find_seq(chars, h + 5, n, &end_tag) {
            Some(t) => {
                let after = t + end_tag.len();
                find_seq(chars, after, (after + 45).min(n), &dashes).map(|d| d + 5).unwrap_or(n)
            }
            None => n,
        };
        out.push(Cand { kind: Kind::PrivateKey, s: b, e });
        i = e;
        if i >= n {
            break;
        }
    }
}

// ---- password / secret after a label

/// Hebrew one-letter prefixes that glue to a label: ה ב ל ש ו כ מ.
fn is_he_prefix(c: char) -> bool {
    matches!(c, 'ה' | 'ב' | 'ל' | 'ש' | 'ו' | 'כ' | 'מ')
}

fn is_hspace(c: char) -> bool {
    c == ' ' || c == '\t' || is_invisible(c)
}

/// Rule for an UNQUOTED value (a quoted value always ends at its closing quote):
/// * the label starts a line, or follows a quote, `{`, `,` or `;` (a config line or JSON key):
///   the value runs to the end of the line, so a multi-word password is masked whole;
/// * the label sits inside a sentence (`reset your password: click`): only the next word is
///   masked, so prose is not eaten. A multi-word password written mid-sentence leaks its tail.
fn label_starts_entry(chars: &[char], label_start: usize) -> bool {
    let mut k = label_start;
    while k > 0 && (is_hspace(chars[k - 1]) || matches!(chars[k - 1], '-' | '*' | '•')) {
        k -= 1;
    }
    k == 0 || matches!(chars[k - 1], '\n' | '\r' | '"' | '\'' | '{' | ',' | ';')
}

fn find_passwords(chars: &[char], out: &mut Vec<Cand>) {
    const EN: &[&str] = &["password", "passwd", "passphrase", "passw", "pwd", "pass", "secret"];
    const HE: &[&str] = &["סיסמה", "סיסמא", "סיסמת"];
    let kws: Vec<(Vec<char>, bool)> = EN
        .iter()
        .map(|k| (cs(k), false))
        .chain(HE.iter().map(|k| (cs(k), true)))
        .collect();
    let n = chars.len();
    let mut i = 0;
    'outer: while i < n {
        for (kw, hebrew) in &kws {
            if i + kw.len() > n {
                continue;
            }
            let hit = kw.iter().enumerate().all(|(k, &c)| chars[i + k].to_ascii_lowercase() == c);
            if !hit {
                continue;
            }
            // word start: no letter before, except up to three Hebrew prefix letters before a Hebrew label
            let mut label_start = i;
            let left_ok = if i == 0 || !chars[i - 1].is_alphanumeric() {
                true
            } else if *hebrew {
                (1..=3usize).any(|c| {
                    let ok = i >= c
                        && chars[i - c..i].iter().all(|x| is_he_prefix(*x))
                        && (i == c || !chars[i - c - 1].is_alphanumeric());
                    if ok {
                        label_start = i - c;
                    }
                    ok
                })
            } else {
                false
            };
            if !left_ok {
                continue;
            }
            let mut j = i + kw.len();
            // optional closing quote of a JSON key
            if j < n && matches!(chars[j], '"' | '\'') {
                j += 1;
            }
            while j < n && is_hspace(chars[j]) {
                j += 1;
            }
            if j >= n || !matches!(chars[j], ':' | '=' | '\u{FF1A}') {
                continue;
            }
            j += 1;
            while j < n && is_hspace(chars[j]) {
                j += 1;
            }
            let quote = if j < n && matches!(chars[j], '"' | '\'' | '`') { Some(chars[j]) } else { None };
            if quote.is_some() {
                j += 1;
            }
            let vs = j;
            let line_mode = quote.is_none() && label_starts_entry(chars, label_start);
            while j < n {
                let c = chars[j];
                let stop = match quote {
                    Some(q) => c == q || c == '\n',
                    None if line_mode => c == '\n' || c == '\r',
                    None => c.is_whitespace() || is_invisible(c),
                };
                if stop {
                    break;
                }
                if quote.is_some() && c == '\\' && j + 1 < n && chars[j + 1] != '\n' {
                    j += 1; // escaped character, e.g. \" inside the value
                }
                j += 1;
            }
            let mut ve = j.min(n);
            while ve > vs && (chars[ve - 1].is_whitespace() || is_invisible(chars[ve - 1])) {
                ve -= 1;
            }
            let value = &chars[vs..ve];
            let masked_already = value.iter().all(|c| matches!(c, '*' | '•' | '●'));
            let is_marker = value.starts_with(&cs("[REDACTED"));
            if value.is_empty() || masked_already || is_marker {
                continue;
            }
            out.push(Cand { kind: Kind::Password, s: vs, e: ve });
            i = j;
            continue 'outer;
        }
        i += 1;
    }
}

// ---- digit runs: cards and national ID

fn luhn_ok(digits: &[u8]) -> bool {
    let mut sum = 0u32;
    for (k, d) in digits.iter().rev().enumerate() {
        let mut v = u32::from(*d);
        if k % 2 == 1 {
            v *= 2;
            if v > 9 {
                v -= 9;
            }
        }
        sum += v;
    }
    sum % 10 == 0
}

fn israeli_id_ok(digits: &[u8]) -> bool {
    if digits.len() != 9 || digits.iter().all(|d| *d == digits[0]) {
        return false;
    }
    let mut sum = 0u32;
    for (k, d) in digits.iter().enumerate() {
        let mut v = u32::from(*d) * if k % 2 == 0 { 1 } else { 2 };
        if v > 9 {
            v -= 9;
        }
        sum += v;
    }
    sum % 10 == 0
}

/// A digit run must not be glued to a longer token: letters, `_`, or `-./,` followed by a digit.
fn left_blocked(chars: &[char], s: usize) -> bool {
    if s == 0 {
        return false;
    }
    let c = chars[s - 1];
    is_ascii_alnum_us(c) || (matches!(c, '-' | '.' | '/' | ',') && s >= 2 && is_digit(chars[s - 2]))
}

fn right_blocked(chars: &[char], e: usize) -> bool {
    if e >= chars.len() {
        return false;
    }
    let c = chars[e];
    is_ascii_alnum_us(c) || (matches!(c, '-' | '.' | '/' | ',') && e + 1 < chars.len() && is_digit(chars[e + 1]))
}

fn find_numbers(chars: &[char], out: &mut Vec<Cand>) {
    let n = chars.len();
    let mut i = 0;
    while i < n {
        if !is_digit(chars[i]) || (i > 0 && is_digit(chars[i - 1])) {
            i += 1;
            continue;
        }
        // Collect groups of digits joined by one repeated separator (space or dash).
        let mut groups: Vec<(usize, usize)> = Vec::new();
        let mut sep: Option<char> = None;
        let mut j = i;
        loop {
            let gs = j;
            while j < n && is_digit(chars[j]) {
                j += 1;
            }
            groups.push((gs, j));
            if j + 1 < n && matches!(chars[j], ' ' | '-') && is_digit(chars[j + 1]) && sep.is_none_or(|s| s == chars[j]) {
                sep = Some(chars[j]);
                j += 1;
            } else {
                break;
            }
        }
        let run_end = j;

        if groups.len() == 1 {
            let (gs, ge) = groups[0];
            if !left_blocked(chars, gs) && !right_blocked(chars, ge) {
                let d: Vec<u8> = chars[gs..ge].iter().map(|c| *c as u8 - b'0').collect();
                if (13..=19).contains(&d.len()) && card_ok(&d) {
                    out.push(Cand { kind: Kind::Card, s: gs, e: ge });
                } else if d.len() == 9 && israeli_id_ok(&d) {
                    out.push(Cand { kind: Kind::NationalId, s: gs, e: ge });
                }
            }
        } else {
            let mut a = 0;
            while a < groups.len() {
                let mut found = None;
                let mut total = 0usize;
                let mut digits: Vec<u8> = Vec::new();
                for b in a..groups.len() {
                    let (gs, ge) = groups[b];
                    total += ge - gs;
                    if total > 19 {
                        break;
                    }
                    digits.extend(chars[gs..ge].iter().map(|c| *c as u8 - b'0'));
                    let last = b + 1 == groups.len();
                    let ok_left = a > 0 || !left_blocked(chars, groups[a].0);
                    let ok_right = !last || !right_blocked(chars, run_end);
                    if total >= 13 && ok_left && ok_right && card_ok(&digits) {
                        found = Some(b);
                    }
                }
                match found {
                    Some(b) => {
                        out.push(Cand { kind: Kind::Card, s: groups[a].0, e: groups[b].1 });
                        a = b + 1;
                    }
                    None => a += 1,
                }
            }
        }
        i = run_end;
    }
}

fn card_ok(d: &[u8]) -> bool {
    (13..=19).contains(&d.len())
        && (2..=6).contains(&d[0])
        && d.iter().any(|x| *x != d[0])
        && luhn_ok(d)
}

// ---- IBAN

fn iban_len_for(country: &str) -> Option<usize> {
    Some(match country {
        "IL" => 23,
        "GB" | "DE" | "IE" => 22,
        "FR" | "IT" | "GR" => 27,
        "ES" => 24,
        "NL" | "DK" | "FI" => 18,
        "CY" | "PL" => 28,
        "CH" => 21,
        "BE" => 16,
        "AT" | "LU" => 20,
        "PT" => 25,
        "SE" => 24,
        "NO" => 15,
        "TR" => 26,
        "AE" => 23,
        "SA" => 24,
        _ => return None,
    })
}

fn iban_mod97_ok(compact: &[char]) -> bool {
    if compact.len() < 5 {
        return false;
    }
    let mut rem = 0u32;
    for c in compact[4..].iter().chain(compact[..4].iter()) {
        match c {
            '0'..='9' => rem = (rem * 10 + (*c as u32 - '0' as u32)) % 97,
            'A'..='Z' => rem = (rem * 100 + (*c as u32 - 'A' as u32 + 10)) % 97,
            _ => return false,
        }
    }
    rem == 1
}

fn find_ibans(chars: &[char], out: &mut Vec<Cand>) {
    let n = chars.len();
    let up = |c: char| c.is_ascii_uppercase() || c.is_ascii_digit();
    let mut i = 0;
    while i + 4 <= n {
        let shape = chars[i].is_ascii_uppercase()
            && chars[i + 1].is_ascii_uppercase()
            && is_digit(chars[i + 2])
            && is_digit(chars[i + 3])
            && (i == 0 || !chars[i - 1].is_ascii_alphanumeric());
        if !shape {
            i += 1;
            continue;
        }
        let mut compact: Vec<char> = Vec::with_capacity(34);
        let mut best: Option<usize> = None;
        let mut j = i;
        while j < n {
            let c = chars[j];
            if up(c) {
                compact.push(c);
                if compact.len() > 34 {
                    break;
                }
                j += 1;
                let at_end = j >= n || !up(chars[j]);
                if at_end && compact.len() >= 15 {
                    let cc: String = compact[..2].iter().collect();
                    let len_ok = iban_len_for(&cc).is_none_or(|l| l == compact.len());
                    if len_ok && iban_mod97_ok(&compact) && !(j < n && chars[j].is_ascii_lowercase()) {
                        best = Some(j);
                    }
                }
            } else if c == ' ' && j + 1 < n && up(chars[j + 1]) {
                j += 1;
            } else {
                break;
            }
        }
        match best {
            Some(e) => {
                out.push(Cand { kind: Kind::Iban, s: i, e });
                i = e;
            }
            None => i += 1,
        }
    }
}

// ---- API keys and tokens

fn is_token_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '+' | '/' | '.')
}

fn entropy(s: &[char]) -> f64 {
    let mut counts = [0u32; 128];
    for c in s {
        counts[(*c as usize) & 127] += 1;
    }
    let n = s.len() as f64;
    counts.iter().filter(|c| **c > 0).map(|c| {
        let p = f64::from(*c) / n;
        -p * p.log2()
    }).sum()
}

/// `(prefix, min length of the rest)`. The rest must hold a digit and a letter.
const KEY_PREFIXES: &[(&str, usize)] = &[
    ("sk-ant-", 20),
    ("sk-proj-", 20),
    ("sk-", 20),
    ("sk_live_", 16),
    ("sk_test_", 16),
    ("pk_live_", 16),
    ("rk_live_", 16),
    ("ghp_", 30),
    ("gho_", 30),
    ("ghu_", 30),
    ("ghs_", 30),
    ("ghr_", 30),
    ("github_pat_", 30),
    ("glpat-", 16),
    ("npm_", 30),
    ("hf_", 30),
    ("AIza", 30),
];

fn piece_is_key(p: &[char]) -> bool {
    let s: String = p.iter().collect();
    // AWS access key id
    if p.len() == 20
        && (s.starts_with("AKIA") || s.starts_with("ASIA"))
        && p.iter().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
    {
        return true;
    }
    // Slack
    if s.starts_with("xox") && p.len() >= 15 && matches!(p[3], 'a' | 'b' | 'p' | 'o' | 'r' | 's') && p[4] == '-' {
        return true;
    }
    for (prefix, min) in KEY_PREFIXES {
        if let Some(rest) = s.strip_prefix(prefix) {
            if rest.chars().count() >= *min
                && rest.chars().any(|c| c.is_ascii_digit())
                && rest.chars().any(|c| c.is_ascii_alphabetic())
            {
                return true;
            }
        }
    }
    if p.len() >= 32 {
        // long hex secret
        if p.iter().all(|c| c.is_ascii_hexdigit()) {
            let distinct = {
                let mut seen = [false; 128];
                p.iter().for_each(|c| seen[*c as usize & 127] = true);
                seen.iter().filter(|b| **b).count()
            };
            return distinct >= 8 && entropy(p) >= 3.0;
        }
        // long base64-ish secret
        let slashes = p.iter().filter(|c| **c == '/').count();
        let has_lower = p.iter().any(|c| c.is_ascii_lowercase());
        let has_upper = p.iter().any(|c| c.is_ascii_uppercase());
        let has_digit = p.iter().any(|c| c.is_ascii_digit());
        if has_lower && has_upper && has_digit && slashes <= 2 {
            let need = if slashes == 0 { 4.0 } else { 4.3 };
            return entropy(p) >= need;
        }
    }
    false
}

fn find_tokens(chars: &[char], out: &mut Vec<Cand>) {
    let n = chars.len();
    let mut i = 0;
    while i < n {
        if !is_token_char(chars[i]) {
            i += 1;
            continue;
        }
        let ts = i;
        while i < n && is_token_char(chars[i]) {
            i += 1;
        }
        let te = i;
        // trim to alphanumeric ends
        let mut s = ts;
        let mut e = te;
        while s < e && !chars[s].is_ascii_alphanumeric() {
            s += 1;
        }
        while e > s && !chars[e - 1].is_ascii_alphanumeric() {
            e -= 1;
        }
        if e - s < 12 {
            continue;
        }
        let tok = &chars[s..e];
        // JWT: three dot parts, first two start with eyJ
        let parts: Vec<&[char]> = tok.split(|c| *c == '.').collect();
        if parts.len() == 3 && parts[0].starts_with(&['e', 'y', 'J']) && parts[1].starts_with(&['e', 'y', 'J']) && parts[0].len() >= 8 && parts[1].len() >= 8 {
            out.push(Cand { kind: Kind::ApiKey, s, e });
            continue;
        }
        let mut ps = s;
        for part in parts {
            let pe = ps + part.len();
            if piece_is_key(part) {
                out.push(Cand { kind: Kind::ApiKey, s: ps, e: pe });
            }
            ps = pe + 1;
        }
    }
}

// ---- e-mail

fn find_emails(chars: &[char], out: &mut Vec<Cand>) {
    let n = chars.len();
    let local = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '%' | '+' | '-');
    let dom = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-');
    for at in 0..n {
        if chars[at] != '@' {
            continue;
        }
        let mut s = at;
        while s > 0 && local(chars[s - 1]) {
            s -= 1;
        }
        let mut e = at + 1;
        while e < n && dom(chars[e]) {
            e += 1;
        }
        while e > at + 1 && matches!(chars[e - 1], '.' | '-') {
            e -= 1;
        }
        let domain = &chars[at + 1..e];
        let has_dot = domain.contains(&'.');
        let tld_ok = domain.iter().rev().take_while(|c| c.is_ascii_alphabetic()).count() >= 2;
        if s < at && has_dot && tld_ok {
            out.push(Cand { kind: Kind::Email, s, e });
        }
    }
}
