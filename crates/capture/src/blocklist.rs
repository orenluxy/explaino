//! Capture blocklist. Pure logic: window info arrives as plain structs, so every rule is
//! testable on Linux. Checked BEFORE any pixel or text is read (PLAN 4, 20.1).
//!
//! Matching: one glob pattern is tested against the process name (case-insensitive,
//! directory part dropped, `.exe` ignored on both sides), the window title and the URL.
//! Subjects AND patterns are folded first (see `fold`): width/compat folding, invisible
//! format characters and Hebrew niqqud removed, trimmed, lowercased. `*` matches any run of
//! characters, `?` exactly one character. No regex, no recursion, O(pattern x text).
//!
//! Default URL patterns come in two forms per host (`*://host*` and `*://*.host*`) so a missing
//! path slash, a port or a query cannot bypass them. Known over-block, accepted as fail-closed:
//! `https://chase.com.evil.test` also matches.
//!
//! Precedence (highest first):
//! 1. Block (action `never`) from a default OR a user rule. A user cannot override a default block.
//! 2. AskFirst from a user rule.
//! 3. AskFirst from a default rule, UNLESS a user `allow` rule also matches: then Allow.
//! 4. Allow.

use contracts::{BlockAction, BlockRule, Rect};
use serde::Deserialize;

const DEFAULT_JSON: &str = include_str!("../data/default-blocklist.json");

/// Facts about one window. `url` is `None` when the browser URL is unknown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowInfo {
    pub process_name: String,
    pub title: String,
    pub url: Option<String>,
}

/// A window of a captured frame. `rect` is `None` when its rectangle could not be determined.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowInfoWithRect {
    pub info: WindowInfo,
    pub rect: Option<Rect>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Allow,
    AskFirst(String),
    Block(String),
}

/// One entry of the shipped default list (`data/default-blocklist.json`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DefaultEntry {
    pub pattern: String,
    pub action: BlockAction,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BlocklistError {
    #[error("blocklist pattern is empty")]
    EmptyPattern,
    #[error("blocklist pattern would match every process (a bare wildcard with .exe)")]
    ExeOnlyWildcard,
    #[error("default blocklist is invalid: {0}")]
    DefaultList(String),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BlockedRectError {
    /// A blocked window has no known rectangle. Callers must refuse the region.
    #[error("window {index} is blocked but its rectangle is unknown")]
    UnknownRect { index: usize },
}

/// Parse the shipped default list.
pub fn default_entries() -> Result<Vec<DefaultEntry>, BlocklistError> {
    serde_json::from_str(DEFAULT_JSON).map_err(|e| BlocklistError::DefaultList(e.to_string()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    Default,
    User,
}

#[derive(Debug, Clone)]
struct Entry {
    /// Lowercased pattern, tested against title and URL.
    pattern: Vec<char>,
    /// Lowercased pattern without `.exe`, tested against the process name.
    pattern_process: Vec<char>,
    action: BlockAction,
    source: Source,
    reason: String,
}

impl Entry {
    fn new(raw: &str, action: BlockAction, source: Source, reason: String) -> Result<Self, BlocklistError> {
        let lower = fold(raw);
        if lower.is_empty() {
            return Err(BlocklistError::EmptyPattern);
        }
        // Decision: a pattern like `*.exe` strips to `*` for the process match and would block
        // every process. Refuse it loudly instead of silently blocking everything.
        if let Some(stem) = lower.strip_suffix(".exe") {
            if !stem.is_empty() && stem.chars().all(|c| c == '*') {
                return Err(BlocklistError::ExeOnlyWildcard);
            }
        }
        Ok(Self {
            pattern: lower.chars().collect(),
            pattern_process: process_pattern(&lower).chars().collect(),
            action,
            source,
            reason,
        })
    }
}

/// The checked blocklist. Built once; `check` is pure.
#[derive(Debug, Clone)]
pub struct Blocklist {
    entries: Vec<Entry>,
}

/// Lowercased facts of one window, prepared once per check.
struct Subjects {
    process: Vec<char>,
    title: Vec<char>,
    url: Option<Vec<char>>,
}

impl Blocklist {
    /// Defaults plus user rules. Defaults are always active; user rules add to them.
    /// An empty user pattern is an error, never silently ignored.
    pub fn from_rules(user: &[BlockRule]) -> Result<Self, BlocklistError> {
        let mut entries = Vec::new();
        for d in default_entries()? {
            entries.push(Entry::new(&d.pattern, d.action, Source::Default, d.reason)?);
        }
        for r in user {
            entries.push(Entry::new(
                &r.pattern,
                r.action,
                Source::User,
                format!("user rule: {}", r.pattern.trim()),
            )?);
        }
        Ok(Self { entries })
    }

    pub fn check(&self, w: &WindowInfo) -> Decision {
        let s = Subjects {
            process: process_key(&w.process_name).chars().collect(),
            title: fold(&w.title).chars().collect(),
            url: w.url.as_ref().map(|u| fold(u).chars().collect()),
        };
        let hits: Vec<&Entry> = self.entries.iter().filter(|e| e.matches(&s)).collect();

        if let Some(e) = hits.iter().find(|e| e.action == BlockAction::Never) {
            return Decision::Block(e.reason.clone());
        }
        if let Some(e) = hits.iter().find(|e| e.action == BlockAction::AskFirst && e.source == Source::User) {
            return Decision::AskFirst(e.reason.clone());
        }
        if let Some(e) = hits.iter().find(|e| e.action == BlockAction::AskFirst) {
            let user_allows = hits.iter().any(|h| h.action == BlockAction::Allow && h.source == Source::User);
            return if user_allows { Decision::Allow } else { Decision::AskFirst(e.reason.clone()) };
        }
        Decision::Allow
    }

    /// Rectangles of every window whose decision is `Block`, in frame order.
    /// A blocked window with an unknown rectangle fails the whole call: the caller must refuse.
    pub fn blocked_rects(&self, frame: &[WindowInfoWithRect]) -> Result<Vec<Rect>, BlockedRectError> {
        let mut out = Vec::new();
        for (index, w) in frame.iter().enumerate() {
            if matches!(self.check(&w.info), Decision::Block(_)) {
                match w.rect {
                    Some(r) if rect_is_usable(&r) => out.push(r),
                    _ => return Err(BlockedRectError::UnknownRect { index }),
                }
            }
        }
        Ok(out)
    }
}

impl Entry {
    fn matches(&self, s: &Subjects) -> bool {
        glob_match(&self.pattern_process, &s.process)
            || glob_match(&self.pattern, &s.title)
            || s.url.as_ref().is_some_and(|u| glob_match(&self.pattern, u))
    }
}

/// A rectangle is usable when it has area and its far edges fit in i32 (checked arithmetic).
fn rect_is_usable(r: &Rect) -> bool {
    if r.width == 0 || r.height == 0 {
        return false;
    }
    let edge = |origin: i32, len: u32| i32::try_from(len).ok().and_then(|l| origin.checked_add(l));
    edge(r.x, r.width).is_some() && edge(r.y, r.height).is_some()
}

/// Process key: folded, directory part dropped (after the last `\` or `/`), trimmed, `.exe` removed.
fn process_key(raw: &str) -> String {
    let folded = fold(raw);
    let base = folded.rsplit(['\\', '/']).next().unwrap_or("").trim();
    strip_exe(base).to_string()
}

/// Minimal normalization, applied identically to subjects and patterns:
/// 1. compat-fold what NFKC would: full-width ASCII (U+FF01..FF5E) and ideographic / no-break /
///    typographic spaces become their ASCII form;
/// 2. drop invisible format characters (category Cf: soft hyphen, ZWSP/ZWNJ/ZWJ, LRM/RLM, bidi
///    controls, word joiner, invisible operators, BOM, ...), the combining grapheme joiner and
///    variation selectors;
/// 3. drop Hebrew points and cantillation marks U+0591..U+05C7 (niqqud);
/// 4. trim, then lowercase.
///
/// Not covered (out of scope): Cyrillic/Greek lookalikes (homoglyphs), and the rest of NFKC
/// (ligatures, Hebrew presentation forms U+FB1D..FB4F). No new dependency was added for this.
fn fold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut last_space = false;
    for c in s.chars() {
        let cp = c as u32;
        let mapped = match cp {
            0x00AD | 0x034F | 0x061C | 0x06DD | 0x070F | 0x180E | 0x200B..=0x200F | 0x202A..=0x202E
            | 0x2060..=0x2064 | 0x2066..=0x206F | 0xFE00..=0xFE0F | 0xFEFF | 0xFFF9..=0xFFFB
            | 0x0600..=0x0605 | 0xE0001 | 0xE0020..=0xE007F | 0x0591..=0x05C7 => continue,
            0xFF01..=0xFF5E => char::from_u32(cp - 0xFEE0).unwrap_or(c),
            _ => c,
        };
        // Any run of Unicode whitespace (space, tab, newline, NBSP, ideographic space, ...)
        // collapses to one ASCII space.
        if mapped.is_whitespace() {
            if !last_space {
                out.push(' ');
            }
            last_space = true;
        } else {
            out.push(mapped);
            last_space = false;
        }
    }
    out.trim().to_lowercase()
}

/// A user process pattern written with a path (`C:\Tools\foo.exe`) is reduced to its basename,
/// like the process subject. Only when the part before the last separator has no wildcard and no
/// `://` (so URL-style patterns such as `*://x.test*` are left alone).
fn process_pattern(folded: &str) -> String {
    if let Some(i) = folded.rfind(['\\', '/']) {
        let prefix = &folded[..i];
        if !prefix.contains(['*', '?']) && !folded.contains("://") {
            return strip_exe(folded[i + 1..].trim()).to_string();
        }
    }
    strip_exe(folded).to_string()
}

fn strip_exe(s: &str) -> &str {
    s.strip_suffix(".exe").unwrap_or(s)
}

/// Glob with `*` (any run, incl. empty) and `?` (exactly one char). Iterative two-pointer
/// algorithm with one backtrack point: linear-ish, no exponential blow-up.
fn glob_match(pat: &[char], text: &[char]) -> bool {
    let (mut p, mut t) = (0usize, 0usize);
    let mut star: Option<usize> = None;
    let mut star_t = 0usize;
    while t < text.len() {
        if p < pat.len() && pat[p] == '*' {
            star = Some(p);
            star_t = t;
            p += 1;
        } else if p < pat.len() && (pat[p] == '?' || pat[p] == text[t]) {
            p += 1;
            t += 1;
        } else if let Some(sp) = star {
            p = sp + 1;
            star_t += 1;
            t = star_t;
        } else {
            return false;
        }
    }
    while p < pat.len() && pat[p] == '*' {
        p += 1;
    }
    p == pat.len()
}
