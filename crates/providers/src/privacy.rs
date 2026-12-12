// Owner: S3
//! Provider privacy profiles (PLAN section 6, decision D14).
//!
//! Data lives in `data/privacy.json`, embedded with `include_str!` and validated on load.
//! Facts checked on 2026-12-05; see each profile's `sources`, `checked_on`, `unverified`.
//! Re-read on 2026-12-05 by S3: OpenAI (30-day abuse logs, no training by default, ZDR by
//! approval) confirmed; OpenRouter `data_collection:deny` merge rule still NOT stated.

use std::sync::OnceLock;

use contracts::ProviderId;
use serde::Deserialize;

const PRIVACY_JSON: &str = include_str!("../data/privacy.json");

/// Days after which a policy check counts as stale.
pub const STALE_AFTER_DAYS: i64 = 90;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum Rating {
    High,
    MediumHigh,
    Medium,
    Low,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TrainsOnApiData {
    No,
    Yes,
    /// Depends on the downstream provider (OpenRouter).
    Varies,
    Unknown,
}

/// Gemini tier as declared by the user. The app cannot detect it.
/// Settings UI contract: when the provider is Google, ask "Is this a paid Gemini key
/// (billing enabled)?" with answers Paid / Free / "I don't know"; "I don't know" is passed
/// as `None` and is treated as Free (the worst case) so the warning is not skipped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GeminiTier {
    Paid,
    Free,
}

/// One privacy profile per connection kind. Gemini has two.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrivacyKey {
    Anthropic,
    #[serde(rename = "openai")]
    OpenAi,
    GeminiPaid,
    GeminiFree,
    #[serde(rename = "deepseek")]
    DeepSeek,
    #[serde(rename = "openrouter")]
    OpenRouter,
    #[serde(rename = "chatgpt_sign_in")]
    ChatGptSignIn,
}

impl PrivacyKey {
    pub const ALL: [PrivacyKey; 7] = [
        PrivacyKey::Anthropic,
        PrivacyKey::OpenAi,
        PrivacyKey::GeminiPaid,
        PrivacyKey::GeminiFree,
        PrivacyKey::DeepSeek,
        PrivacyKey::OpenRouter,
        PrivacyKey::ChatGptSignIn,
    ];

    /// Map (provider, user-declared tier) to a profile key. `declared_tier` matters only
    /// for Google; `None` there means unknown and maps to the free (worst-case) profile.
    pub fn from_provider(id: ProviderId, declared_tier: Option<GeminiTier>) -> PrivacyKey {
        match id {
            ProviderId::Anthropic => PrivacyKey::Anthropic,
            ProviderId::OpenAI => PrivacyKey::OpenAi,
            ProviderId::Google => match declared_tier {
                Some(GeminiTier::Paid) => PrivacyKey::GeminiPaid,
                Some(GeminiTier::Free) | None => PrivacyKey::GeminiFree,
            },
            ProviderId::DeepSeek => PrivacyKey::DeepSeek,
            ProviderId::OpenRouter => PrivacyKey::OpenRouter,
            ProviderId::ChatGptSignIn => PrivacyKey::ChatGptSignIn,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            PrivacyKey::Anthropic => "anthropic",
            PrivacyKey::OpenAi => "openai",
            PrivacyKey::GeminiPaid => "gemini_paid",
            PrivacyKey::GeminiFree => "gemini_free",
            PrivacyKey::DeepSeek => "deepseek",
            PrivacyKey::OpenRouter => "openrouter",
            PrivacyKey::ChatGptSignIn => "chatgpt_sign_in",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrivacyProfile {
    pub key: PrivacyKey,
    pub rating: Rating,
    pub trains_on_api_data: TrainsOnApiData,
    pub retention: String,
    pub zero_retention_route: String,
    pub per_request_controls: Vec<String>,
    pub warn: bool,
    pub confirm_once_per_session: bool,
    pub sources: Vec<String>,
    /// ISO date `YYYY-MM-DD`.
    pub checked_on: String,
    pub unverified: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PrivacyFile {
    profiles: Vec<PrivacyProfile>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrivacyError {
    Json(String),
    MissingProfile(PrivacyKey),
    DuplicateProfile(PrivacyKey),
    NoSources(PrivacyKey),
    BadSource(PrivacyKey),
    BadDate(PrivacyKey),
    EmptyText(PrivacyKey),
    /// `warn` / `confirm_once_per_session` must be true exactly for gemini_free and deepseek (D14).
    BadWarnFlags(PrivacyKey),
}

impl std::fmt::Display for PrivacyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "privacy data invalid: {self:?}")
    }
}
impl std::error::Error for PrivacyError {}

/// A calendar date (UTC). Injectable clock for `staleness`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Date {
    pub year: i32,
    pub month: u32,
    pub day: u32,
}

impl Date {
    pub fn new(year: i32, month: u32, day: u32) -> Option<Date> {
        let d = Date { year, month, day };
        if (1..=12).contains(&month) && day >= 1 && day <= days_in_month(year, month) {
            Some(d)
        } else {
            None
        }
    }

    /// Parse strict `YYYY-MM-DD`.
    pub fn parse(s: &str) -> Option<Date> {
        let b = s.as_bytes();
        if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
            return None;
        }
        if !s.bytes().enumerate().all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit()) {
            return None;
        }
        Date::new(s[0..4].parse().ok()?, s[5..7].parse().ok()?, s[8..10].parse().ok()?)
    }

    /// Today in UTC from the system clock.
    pub fn today_utc() -> Date {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        Date::from_days(secs.div_euclid(86_400))
    }

    /// Days since 1970-01-01 (civil-from-days algorithm, H. Hinnant).
    pub fn days(self) -> i64 {
        let y = i64::from(self.year) - i64::from(self.month <= 2);
        let era = y.div_euclid(400);
        let yoe = y - era * 400;
        let m = i64::from(self.month);
        let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(self.day) - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        era * 146_097 + doe - 719_468
    }

    fn from_days(z: i64) -> Date {
        let z = z + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z - era * 146_097;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
        let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
        let y = (yoe + era * 400 + i64::from(m <= 2)) as i32;
        Date { year: y, month: m, day: d }
    }
}

fn days_in_month(y: i32, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ => {
            if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 {
                29
            } else {
                28
            }
        }
    }
}

/// `https://` + non-empty host (letters, digits, `.`, `-`, optional `:port`), no whitespace.
fn is_https_url(s: &str) -> bool {
    let Some(rest) = s.strip_prefix("https://") else { return false };
    if s.chars().any(char::is_whitespace) {
        return false;
    }
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = host.split(':').next().unwrap_or("");
    !host.is_empty()
        && host.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
        && !host.starts_with(['.', '-'])
        && !host.ends_with(['.', '-'])
}

/// Validate a profile list: every key exactly once, sources non-empty https URLs,
/// `checked_on` parses, retention text present.
pub fn validate(profiles: &[PrivacyProfile]) -> Result<(), PrivacyError> {
    for key in PrivacyKey::ALL {
        match profiles.iter().filter(|p| p.key == key).count() {
            0 => return Err(PrivacyError::MissingProfile(key)),
            1 => {}
            _ => return Err(PrivacyError::DuplicateProfile(key)),
        }
    }
    for p in profiles {
        if p.sources.is_empty() {
            return Err(PrivacyError::NoSources(p.key));
        }
        if p.sources.iter().any(|s| !is_https_url(s)) {
            return Err(PrivacyError::BadSource(p.key));
        }
        if Date::parse(&p.checked_on).is_none() {
            return Err(PrivacyError::BadDate(p.key));
        }
        let low = matches!(p.key, PrivacyKey::GeminiFree | PrivacyKey::DeepSeek);
        if p.warn != low || p.confirm_once_per_session != low {
            return Err(PrivacyError::BadWarnFlags(p.key));
        }
        if p.retention.trim().is_empty() || p.zero_retention_route.trim().is_empty() {
            return Err(PrivacyError::EmptyText(p.key));
        }
    }
    Ok(())
}

/// Parse and validate a JSON document in the shipped format.
pub fn parse_and_validate(json: &str) -> Result<Vec<PrivacyProfile>, PrivacyError> {
    let file: PrivacyFile = serde_json::from_str(json).map_err(|e| PrivacyError::Json(e.to_string()))?;
    validate(&file.profiles)?;
    Ok(file.profiles)
}

/// The embedded profiles. Panics only if the shipped JSON is invalid (a unit test guards it).
pub fn all_profiles() -> &'static [PrivacyProfile] {
    static CELL: OnceLock<Vec<PrivacyProfile>> = OnceLock::new();
    // Rating note: OpenRouter is MediumHigh ONLY because the app always sends
    // `provider.data_collection:"deny"`; without it the plan rates it Medium.
    CELL.get_or_init(|| parse_and_validate(PRIVACY_JSON).expect("embedded privacy.json is valid"))
}

pub fn profile_for_key(key: PrivacyKey) -> &'static PrivacyProfile {
    all_profiles().iter().find(|p| p.key == key).expect("validated: every key present")
}

/// Profile for a provider. `declared_tier` is the user's answer for Google keys (see
/// [`GeminiTier`]); ignored for other providers.
pub fn profile_for(id: ProviderId, declared_tier: Option<GeminiTier>) -> &'static PrivacyProfile {
    profile_for_key(PrivacyKey::from_provider(id, declared_tier))
}

/// D14: ask once per app session before sending a screenshot (the setting that turns this
/// off belongs to the settings layer, not here).
pub fn needs_confirmation(profile: &PrivacyProfile) -> bool {
    profile.confirm_once_per_session
}

/// i18n keys only. Hebrew and English texts live in the UI strings. Stable order:
/// rating, trains, [warn], [confirm], checked_on, [unverified].
pub fn warning_text_keys(profile: &PrivacyProfile) -> Vec<String> {
    let rating = match profile.rating {
        Rating::High => "high",
        Rating::MediumHigh => "medium_high",
        Rating::Medium => "medium",
        Rating::Low => "low",
        Rating::Unknown => "unknown",
    };
    let trains = match profile.trains_on_api_data {
        TrainsOnApiData::No => "no",
        TrainsOnApiData::Yes => "yes",
        TrainsOnApiData::Varies => "varies",
        TrainsOnApiData::Unknown => "unknown",
    };
    let mut keys = vec![format!("privacy.rating.{rating}"), format!("privacy.trains.{trains}")];
    if profile.warn {
        keys.push(format!("privacy.warn.{}", profile.key.as_str()));
    }
    if profile.confirm_once_per_session {
        keys.push("privacy.confirm.once_per_session".to_string());
    }
    keys.push("privacy.checked_on".to_string());
    if !profile.unverified.is_empty() {
        keys.push("privacy.unverified".to_string());
    }
    keys
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Staleness {
    Fresh { age_days: i64 },
    Stale { age_days: i64 },
    /// `checked_on` is after `now`: a typo or a wrong clock. Always a problem.
    FutureDate { days_ahead: i64 },
}

impl Staleness {
    pub fn is_stale(self) -> bool {
        matches!(self, Staleness::Stale { .. })
    }
    /// Stale or future-dated: the CI check must fail.
    pub fn is_problem(self) -> bool {
        !matches!(self, Staleness::Fresh { .. })
    }
}

/// Stale when `checked_on` is MORE than [`STALE_AFTER_DAYS`] days before `now`
/// (exactly 90 days is still fresh). A date after `now` is `FutureDate`.
pub fn staleness(profile: &PrivacyProfile, now: Date) -> Staleness {
    let checked = Date::parse(&profile.checked_on).expect("validated date");
    let age_days = now.days() - checked.days();
    if age_days < 0 {
        Staleness::FutureDate { days_ahead: -age_days }
    } else if age_days > STALE_AFTER_DAYS {
        Staleness::Stale { age_days }
    } else {
        Staleness::Fresh { age_days }
    }
}

/// Keys of profiles that are stale or future-dated at `now`. CI fails when this is non-empty.
pub fn stale_profiles(now: Date) -> Vec<PrivacyKey> {
    all_profiles().iter().filter(|p| staleness(p, now).is_problem()).map(|p| p.key).collect()
}
