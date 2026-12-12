//! Redaction of report text. Pure functions, no state.
//!
//! Order of passes (each is a function below):
//! 1. `flatten`: control, line/paragraph separator and format characters (Cc, Zl, Zp, Cf: newline, U+2028,
//!    U+200B, bidi marks, U+FEFF ...) become spaces.
//! 2. `redact_user_segments`: the user name in a profile path becomes `<user>` (`\Users\x`, `/Users/x`,
//!    `/home/x`, `\Documents and Settings\x`; repeated separators are skipped). The rest of that path stays.
//! 3. `redact_paths`: every other drive, UNC, device, `%VAR%` and registry path is cut down to its root
//!    (`D:\<path>`, `\\<path>`, `HKEY_CURRENT_USER\<path>`). Over-redaction is the safe side: a path runs to the
//!    end of the text or to one of `" ' | * ? ;`.
//! 4. `redact_pairs`: `token=`, `password=`, `key=`, `Authorization:`, `Bearer x` ... keep the name, drop the value.
//! 5. `redact_words`: emails, machine names, SIDs, known key prefixes, JWT parts, long runs of key characters.
//! 6. `cut` to `MAX_DETAIL` characters.
//!
//! NOT covered (residual, documented): relative paths without a drive (`OneDrive - Corp\Finance\q.xlsx`) and
//! free text. The first defence is that probes never put such content in their detail.
//! Also NOT covered (found by review 06/12, low risk, only deliberate obfuscation or rare scripts): bare
//! NetBIOS / `DOMAIN\user` names; combining marks outside the listed blocks (Thai tone marks, Tamil virama,
//! kana dakuten) next to `@`; zero-width characters and fullwidth `＠`/`：` inside a secret or email (they become
//! spaces, not removed); URL userinfo (`https://user:pw@host`); PEM base64 lines split by `/` and `+`; a quoted
//! email local part (`"a b"@x.com`); `Username:`/`login=` keys.

/// Longest detail text in a report line, in characters.
pub const MAX_DETAIL: usize = 300;

const USER: &str = "<user>";
const SECRET: &str = "<redacted>";
const PATH: &str = "<path>";

pub fn redact(input: &str) -> String {
    let s = flatten(input);
    let s = redact_user_segments(&s);
    let s = redact_paths(&s);
    let s = redact_pairs(&s);
    let s = redact_words(&s);
    cut(&s, MAX_DETAIL)
}

// ------------------------------------------------------------------ 1. flatten

/// Unicode format characters (category Cf) that matter for display tricks. `char` has no Cf test in std.
fn is_format(c: char) -> bool {
    matches!(c as u32,
        0x00AD | 0x0600..=0x0605 | 0x061C | 0x06DD | 0x070F | 0x0890..=0x0891 | 0x08E2 | 0x180E
        | 0x200B..=0x200F | 0x202A..=0x202E | 0x2060..=0x2064 | 0x2066..=0x206F | 0xFEFF
        | 0xFFF9..=0xFFFB | 0x110BD | 0x110CD | 0x13430..=0x1343F | 0x1BCA0..=0x1BCA3
        | 0x1D173..=0x1D17A | 0xE0001 | 0xE0020..=0xE007F)
}

fn flatten(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() || is_format(c) || c == '\u{2028}' || c == '\u{2029}' { ' ' } else { c })
        .collect()
}

// ------------------------------------------------------------------ 2. user segments

fn is_sep(c: char) -> bool {
    c == '\\' || c == '/'
}

const PROFILE_MARKERS: [&str; 4] = ["\\users\\", "/users/", "/home/", "\\documents and settings\\"];

/// Replace the segment after a profile marker (any case, either slash type, repeated separators skipped).
fn redact_user_segments(s: &str) -> String {
    // Matching copy: ASCII lowercase keeps byte offsets; `/` is mapped to `\` so both slash types match.
    let probe: String = s.to_ascii_lowercase().chars().map(|c| if c == '/' { '\\' } else { c }).collect();
    let markers: Vec<String> = PROFILE_MARKERS.iter().map(|m| m.replace('/', "\\")).collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        let rest = &probe[i..];
        match markers.iter().find(|m| rest.starts_with(m.as_str())) {
            Some(m) => {
                let mut j = i + m.len();
                // Skip repeated separators (`\Users\\dana`) and dot segments: `\Users\.\dana`, `\Users\..\dana`.
                loop {
                    while let Some(c) = s[j..].chars().next().filter(|c| is_sep(*c)) {
                        j += c.len_utf8();
                    }
                    let dots = s[j..].len() - s[j..].trim_start_matches('.').len();
                    if (1..=2).contains(&dots) && s[j + dots..].chars().next().is_some_and(is_sep) {
                        j += dots;
                    } else {
                        break;
                    }
                }
                out.push_str(&s[i..j]);
                let name_len = s[j..].find(is_sep).unwrap_or(s.len() - j);
                if name_len > 0 {
                    out.push_str(USER);
                }
                i = j + name_len;
            }
            None => {
                let ch = s[i..].chars().next().expect("i < len");
                out.push(ch);
                i += ch.len_utf8();
            }
        }
    }
    out
}

// ------------------------------------------------------------------ 3. other paths

fn ends_path(c: char) -> bool {
    matches!(c, '"' | '\'' | '|' | '*' | '?' | ';')
}

/// Index (in chars) where the path that starts at `from` ends.
fn span_end(chars: &[char], from: usize) -> usize {
    chars[from..].iter().position(|c| ends_path(*c)).map_or(chars.len(), |p| from + p)
}

fn starts_with_ci(chars: &[char], at: usize, pat: &str) -> bool {
    let p: Vec<char> = pat.chars().collect();
    chars.len() >= at + p.len() && chars[at..at + p.len()].iter().zip(&p).all(|(a, b)| a.eq_ignore_ascii_case(b))
}

fn word_before(chars: &[char], i: usize) -> bool {
    i > 0 && (chars[i - 1].is_alphanumeric() || chars[i - 1] == '_')
}

fn redact_paths(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let boundary = !word_before(&chars, i);

        // Registry: keep the root key only.
        if boundary && starts_with_ci(&chars, i, "hkey_") {
            let root_end = chars[i..].iter().position(|c| !(c.is_ascii_alphanumeric() || *c == '_')).map_or(chars.len(), |p| i + p);
            if root_end < chars.len() && is_sep(chars[root_end]) {
                out.extend(&chars[i..root_end]);
                out.push('\\');
                out.push_str(PATH);
                i = span_end(&chars, root_end);
                continue;
            }
        }
        // Environment-variable paths: %USERPROFILE%\x, %APPDATA%\x.
        if c == '%' {
            if let Some(len) = chars[i + 1..].iter().take(32).position(|c| *c == '%') {
                let name: String = chars[i + 1..i + 1 + len].iter().collect();
                if len > 0 && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                    let after = i + len + 2;
                    if after < chars.len() && is_sep(chars[after]) {
                        out.push_str(PATH);
                        i = span_end(&chars, after);
                        continue;
                    }
                    if name.eq_ignore_ascii_case("username") {
                        out.push_str(USER);
                        i = after;
                        continue;
                    }
                }
            }
        }
        // UNC, verbatim (\\?\) and device (\\.\) paths.
        if c == '\\' && i + 1 < chars.len() && chars[i + 1] == '\\' && !word_before(&chars, i) {
            let mut j = i + 2;
            let mut prefix = String::from("\\\\");
            if j + 1 < chars.len() && (chars[j] == '?' || chars[j] == '.') && is_sep(chars[j + 1]) {
                prefix.push(chars[j]);
                prefix.push('\\');
                j += 2;
            }
            let is_drive = j + 2 < chars.len() && chars[j].is_ascii_alphabetic() && chars[j + 1] == ':' && is_sep(chars[j + 2]);
            if !is_drive {
                out.push_str(&prefix);
                out.push_str(PATH);
                i = span_end(&chars, j);
                continue;
            }
            // Verbatim drive path: keep the prefix, let the drive rule below handle the rest.
            out.push_str(&prefix);
            i = j;
            continue;
        }
        // Drive path.
        if boundary && c.is_ascii_alphabetic() && i + 2 < chars.len() && chars[i + 1] == ':' && is_sep(chars[i + 2]) {
            let end = span_end(&chars, i);
            let span: String = chars[i..end].iter().collect();
            if span.contains(USER) {
                out.push_str(&span); // profile path: the name is already gone, the rest stays useful
            } else {
                out.push(c);
                out.push_str(":\\");
                out.push_str(PATH);
            }
            i = end;
            continue;
        }
        out.push(c);
        i += 1;
    }
    out
}

// ------------------------------------------------------------------ 4. name=value pairs

/// (name, accepts ':' as separator, accepts '=' as separator)
const PAIR_NAMES: [(&str, bool, bool); 18] = [
    ("password", true, true),
    ("passwd", true, true),
    ("pwd", true, true),
    ("secret", true, true),
    ("token", true, true),
    ("access_token", true, true),
    ("refresh_token", true, true),
    ("authorization", true, true),
    ("apikey", true, true),
    ("api_key", true, true),
    ("api-key", true, true),
    ("key", false, true),
    ("sessionid", true, true),
    ("cookie", true, true),
    ("client_secret", true, true),
    ("id_token", true, true),
    ("user", false, true),
    ("username", false, true),
];
/// Scheme words followed by a space and a credential: `Bearer abc`, `Basic abc`.
const SCHEMES: [&str; 2] = ["bearer", "basic"];

fn ends_value(c: char) -> bool {
    c.is_whitespace() || matches!(c, ';' | ',' | '&' | '"' | '\'')
}

fn redact_pairs(s: &str) -> String {
    let lower = s.to_ascii_lowercase();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    'outer: while i < s.len() {
        let prev = s[..i].chars().next_back();
        // `_` and `-` are boundaries on purpose: `db_password=x` and `id-token=x` match their suffix name.
        let boundary = prev.is_none_or(|p| !p.is_alphanumeric());
        if boundary {
            for (name, colon, equals) in PAIR_NAMES {
                if !lower[i..].starts_with(name) {
                    continue;
                }
                let mut j = i + name.len();
                // JSON-style key: `"token":"x"` has a closing quote before the separator.
                let quoted_key = s[j..].starts_with('"') || s[j..].starts_with('\'');
                if quoted_key {
                    j += 1;
                }
                j += s[j..].len() - s[j..].trim_start_matches(' ').len();
                let sep = s[j..].chars().next();
                // A quoted key is JSON-like, so `:` is accepted for every name; bare `user: ok` stays untouched.
                let ok = (sep == Some('=') && equals) || (sep == Some(':') && (colon || quoted_key));
                if !ok {
                    continue;
                }
                j += 1;
                j += s[j..].len() - s[j..].trim_start_matches(' ').len();
                // Quoted value: runs to the matching unescaped closing quote (or to the end if there is none).
                let quote = s[j..].chars().next().filter(|c| *c == '"' || *c == '\'');
                let mut vlen;
                if let Some(q) = quote {
                    j += 1;
                    let mut esc = false;
                    vlen = s.len() - j;
                    for (off, c) in s[j..].char_indices() {
                        if esc {
                            esc = false;
                        } else if c == '\\' {
                            esc = true;
                        } else if c == q {
                            vlen = off;
                            break;
                        }
                    }
                } else {
                    vlen = s[j..].find(ends_value).unwrap_or(s.len() - j);
                }
                if vlen == 0 {
                    continue;
                }
                // `Authorization: Bearer abc`: the value is the scheme word and the credential after it.
                if quote.is_none() && SCHEMES.contains(&lower[j..j + vlen].as_ref()) && s[j + vlen..].starts_with(' ') {
                    let k = j + vlen + (s[j + vlen..].len() - s[j + vlen..].trim_start_matches(' ').len());
                    vlen = k - j + s[k..].find(ends_value).unwrap_or(s.len() - k);
                }
                out.push_str(&s[i..j]);
                out.push_str(SECRET);
                i = j + vlen;
                continue 'outer;
            }
            for name in SCHEMES {
                if lower[i..].starts_with(name) && s[i + name.len()..].starts_with(' ') {
                    let mut j = i + name.len();
                    j += s[j..].len() - s[j..].trim_start_matches(' ').len();
                    let vlen = s[j..].find(ends_value).unwrap_or(s.len() - j);
                    if vlen > 0 {
                        out.push_str(&s[i..j]);
                        out.push_str(SECRET);
                        i = j + vlen;
                        continue 'outer;
                    }
                }
            }
        }
        let ch = s[i..].chars().next().expect("i < len");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

// ------------------------------------------------------------------ 5. words

fn is_key_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

/// (prefix, minimum total length). Known API-key and token prefixes; `sk-` is short on purpose.
const KEY_PREFIXES: [(&str, usize); 9] = [
    ("sk-", 4),
    ("aiza", 8),
    ("ghp_", 5),
    ("gho_", 5),
    ("xox", 8),
    ("or-", 8),
    ("key-", 8),
    ("akia", 12),
    ("eyj", 8), // JWT header and payload start with "eyJ"
];

fn looks_like_hostname(run: &str) -> bool {
    let lower = run.to_ascii_lowercase();
    if lower.starts_with("desktop-") || lower.starts_with("laptop-") {
        return true;
    }
    // host.corp.local: three or more labels of 2+ characters, at least one letter.
    let labels: Vec<&str> = run.split('.').collect();
    labels.len() >= 3
        && labels.iter().all(|l| l.len() >= 2 && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
        && run.chars().any(|c| c.is_ascii_alphabetic())
}

fn looks_like_sid(run: &str) -> bool {
    run.len() >= 9 && run.starts_with("S-1-") && run[4..].chars().all(|c| c.is_ascii_digit() || c == '-')
}

fn looks_like_secret(run: &str) -> bool {
    let lower = run.to_ascii_lowercase();
    if KEY_PREFIXES.iter().any(|(p, min)| run.len() >= *min && lower.starts_with(p)) {
        return true;
    }
    // Any long run of key characters is a token, not a word (letters only, digits only, or mixed).
    run.chars().count() >= 32
}

fn is_run_char(c: char) -> bool {
    is_key_char(c) || c == '.'
}

fn redact_words(s: &str) -> String {
    let s = redact_emails(s);
    let mut out = String::with_capacity(s.len());
    let mut run = String::new();
    let flush = |run: &mut String, out: &mut String| {
        if run.is_empty() {
            return;
        }
        // A trailing dot belongs to the sentence, not to the run.
        let trimmed = run.trim_end_matches('.');
        let tail = &run[trimmed.len()..];
        if looks_like_sid(trimmed) {
            out.push_str("<sid>");
        } else if looks_like_hostname(trimmed) {
            out.push_str("<host>");
        } else if looks_like_secret(trimmed) || trimmed.split('.').any(looks_like_secret) {
            out.push_str(SECRET);
        } else {
            out.push_str(trimmed);
        }
        out.push_str(tail);
        run.clear();
    };
    for c in s.chars() {
        if is_run_char(c) {
            run.push(c);
        } else {
            flush(&mut run, &mut out);
            out.push(c);
        }
    }
    flush(&mut run, &mut out);
    out
}

/// Common combining marks (Mn/Mc): Latin, Cyrillic, Hebrew points, Arabic, Thai, Indic, symbols, half marks.
fn is_combining(c: char) -> bool {
    matches!(c as u32,
        0x0300..=0x036F | 0x0483..=0x0489 | 0x0591..=0x05BD | 0x05BF | 0x05C1..=0x05C2 | 0x05C4..=0x05C5 | 0x05C7
        | 0x0610..=0x061A | 0x064B..=0x065F | 0x0670 | 0x06D6..=0x06DC | 0x06DF..=0x06E4 | 0x0900..=0x0903
        | 0x093A..=0x094F | 0x0E31 | 0x0E34..=0x0E3A | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF
        | 0xFE00..=0xFE0F | 0xFE20..=0xFE2F)
}

/// `local@domain.tld` becomes `<email>`. Done on the string before the word pass splits on `@`.
fn redact_emails(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    // Unicode letters and digits count: `דנה@gmail.com` and look-alike scripts are emails too.
    let local = |c: char| c.is_alphanumeric() || is_combining(c) || matches!(c, '.' | '_' | '%' | '+' | '-' | '\'');
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '@' {
            // Bytes of the local part already written to `out` (chars are not always 1 byte).
            let local_bytes: usize = out.chars().rev().take_while(|c| local(*c)).map(char::len_utf8).sum();
            let mut r = 0;
            while i + 1 + r < chars.len() && (chars[i + 1 + r].is_alphanumeric() || is_combining(chars[i + 1 + r]) || matches!(chars[i + 1 + r], '.' | '-')) {
                r += 1;
            }
            let domain: String = chars[i + 1..i + 1 + r].iter().collect();
            if local_bytes > 0 && domain.trim_end_matches('.').contains('.') {
                out.truncate(out.len() - local_bytes);
                out.push_str("<email>");
                i += 1 + r;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

// ------------------------------------------------------------------ 6. cut

fn cut(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    let mut t: String = s.chars().take(max).collect();
    t.push_str("...");
    t
}
