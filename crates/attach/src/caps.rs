//! Provider capability table. The numbers are DATA in `data/caps.json` (filled from PLAN 20.6),
//! never constants in code. The loader validates the table, so a bad edit fails a test, not a user.
//!
//! `None` for a limit means "not found in the provider docs". It does NOT mean "no limit":
//! the guard falls back to a conservative default = the LOWEST known value of that limit across all
//! providers in the table (computed at load, see [`Defaults`]). Only an entry that lists the field in
//! `unlimited` is left unenforced (no entry does today).
//! Names listed in `unverified` are values the docs did not confirm.
//!
//! Unit convention: limits are bytes. Where a doc says "MB" the table writes MiB (1 MiB = 1,048,576 bytes),
//! so a provider that means decimal MB may still refuse a file just under our limit; its own error then
//! reaches the user. The one derived value (Anthropic image 10 MB base64 = 7,500,000 raw) is decimal.
//! PDF limits apply to the RAW file bytes, not to base64: base64 adds about one third, which is not
//! counted here. Image limits quoted as base64 (Anthropic 10 MB) are converted to raw (7.5 MB).
//! A model-conditional capability (OpenRouter native PDF/image, DeepSeek vision on deepseek-flash only)
//! cannot be checked by the guards: the adapter must check the model.

use std::collections::HashMap;

use contracts::ProviderId;
use serde::Deserialize;

use crate::sniff::Format;

const CAPS_JSON: &str = include_str!("../data/caps.json");

/// Every field name that may appear in `unverified`.
const FIELD_NAMES: &[&str] = &[
    "image",
    "pdf_native",
    "image_formats",
    "max_file_bytes",
    "max_image_bytes",
    "max_pdf_pages",
    "max_images",
    "inline_limit",
];

const ALL_PROVIDERS: &[ProviderId] = &[
    ProviderId::Anthropic,
    ProviderId::OpenAI,
    ProviderId::Google,
    ProviderId::DeepSeek,
    ProviderId::OpenRouter,
    ProviderId::ChatGptSignIn,
];

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCaps {
    image: bool,
    pdf_native: bool,
    image_formats: Vec<String>,
    max_file_bytes: Option<u64>,
    max_image_bytes: Option<u64>,
    max_pdf_pages: Option<u32>,
    max_images: Option<u32>,
    inline_limit: Option<u64>,
    source: String,
    checked: String,
    unverified: Vec<String>,
    #[serde(default)]
    unlimited: Vec<String>,
    notes: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTable {
    schema_version: u32,
    #[serde(rename = "_comment")]
    _comment: Option<String>,
    providers: HashMap<String, RawCaps>,
}

/// Conservative fallback for a limit the docs did not give: the lowest known value across providers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Defaults {
    pub max_file_bytes: Option<u64>,
    pub max_image_bytes: Option<u64>,
    pub max_pdf_pages: Option<u32>,
    pub max_images: Option<u32>,
    pub inline_limit: Option<u64>,
}

/// What one provider accepts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderCaps {
    /// Accepts images at all.
    pub image: bool,
    /// Accepts a PDF natively (the provider reads the file itself).
    pub pdf_native: bool,
    /// Image formats accepted.
    pub image_formats: Vec<Format>,
    /// Largest single non-image file (PDF), bytes.
    pub max_file_bytes: Option<u64>,
    /// Largest single image, bytes (raw, not base64).
    pub max_image_bytes: Option<u64>,
    pub max_pdf_pages: Option<u32>,
    /// Most images in one request.
    pub max_images: Option<u32>,
    /// Most inline bytes in one request, all attachments together (files go inline only).
    pub inline_limit: Option<u64>,
    pub source: String,
    /// `YYYY-MM-DD` the source was read.
    pub checked: String,
    /// Field names the docs did not confirm.
    pub unverified: Vec<String>,
    /// Fields explicitly marked as having no limit (none today).
    pub unlimited: Vec<String>,
    pub notes: String,
    /// Fallback for null limits; filled by the loader.
    pub defaults: Defaults,
}

impl ProviderCaps {
    fn eff<T: Copy>(&self, field: &str, own: Option<T>, default: Option<T>) -> Option<T> {
        if own.is_some() {
            own
        } else if self.unlimited.iter().any(|f| f == field) {
            None
        } else {
            default
        }
    }
    /// Effective limits: the table value, else the conservative default, else (unlimited) `None`.
    pub fn limit_file_bytes(&self) -> Option<u64> {
        self.eff("max_file_bytes", self.max_file_bytes, self.defaults.max_file_bytes)
    }
    pub fn limit_image_bytes(&self) -> Option<u64> {
        self.eff("max_image_bytes", self.max_image_bytes, self.defaults.max_image_bytes)
    }
    pub fn limit_pdf_pages(&self) -> Option<u32> {
        self.eff("max_pdf_pages", self.max_pdf_pages, self.defaults.max_pdf_pages)
    }
    pub fn limit_images(&self) -> Option<u32> {
        self.eff("max_images", self.max_images, self.defaults.max_images)
    }
    pub fn limit_inline(&self) -> Option<u64> {
        self.eff("inline_limit", self.inline_limit, self.defaults.inline_limit)
    }
    /// Per-image byte limit: the smaller of the image limit and the file limit.
    pub fn limit_one_image_bytes(&self) -> Option<u64> {
        [self.limit_image_bytes(), self.limit_file_bytes()].into_iter().flatten().min()
    }

    pub fn is_unverified(&self, field: &str) -> bool {
        self.unverified.iter().any(|f| f == field)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CapsError {
    #[error("caps table is not valid JSON: {0}")]
    Json(String),
    #[error("unsupported schema_version {0}")]
    Schema(u32),
    #[error("unknown provider key '{0}'")]
    UnknownProvider(String),
    #[error("provider '{0}' is missing from the table")]
    MissingProvider(&'static str),
    #[error("provider '{provider}': {reason}")]
    Invalid { provider: String, reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapsTable {
    map: HashMap<ProviderId, ProviderCaps>,
}

fn provider_key(id: ProviderId) -> &'static str {
    match id {
        ProviderId::Anthropic => "anthropic",
        ProviderId::OpenAI => "openai",
        ProviderId::Google => "google",
        ProviderId::DeepSeek => "deepseek",
        ProviderId::OpenRouter => "openrouter",
        ProviderId::ChatGptSignIn => "chatgpt_sign_in",
    }
}

fn is_date(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b.iter().enumerate().all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
        && matches!(s[5..7].parse::<u32>(), Ok(1..=12))
        && matches!(s[8..10].parse::<u32>(), Ok(1..=31))
}

impl CapsTable {
    /// The table shipped inside the binary.
    pub fn builtin() -> Result<CapsTable, CapsError> {
        Self::from_json(CAPS_JSON)
    }

    /// Parse and validate a table.
    pub fn from_json(json: &str) -> Result<CapsTable, CapsError> {
        let raw: RawTable = serde_json::from_str(json).map_err(|e| CapsError::Json(e.to_string()))?;
        if raw.schema_version != 1 {
            return Err(CapsError::Schema(raw.schema_version));
        }
        let mut map = HashMap::new();
        for (key, rc) in raw.providers {
            let id = ALL_PROVIDERS
                .iter()
                .copied()
                .find(|p| provider_key(*p) == key)
                .ok_or_else(|| CapsError::UnknownProvider(key.clone()))?;
            let bad = |reason: &str| CapsError::Invalid { provider: key.clone(), reason: reason.to_string() };

            if rc.source.trim().is_empty() {
                return Err(bad("source is empty"));
            }
            if !is_date(&rc.checked) {
                return Err(bad("checked must be YYYY-MM-DD"));
            }
            for u in &rc.unverified {
                if !FIELD_NAMES.contains(&u.as_str()) {
                    return Err(bad(&format!("unknown name '{u}' in unverified")));
                }
            }
            for u in &rc.unlimited {
                if !FIELD_NAMES.contains(&u.as_str()) {
                    return Err(bad(&format!("unknown name '{u}' in unlimited")));
                }
            }
            let mut image_formats = Vec::new();
            for f in &rc.image_formats {
                match Format::from_name(f) {
                    Some(Format::Pdf) | None => return Err(bad(&format!("'{f}' is not an image format"))),
                    Some(fmt) => {
                        if image_formats.contains(&fmt) {
                            return Err(bad(&format!("duplicate image format '{f}'")));
                        }
                        image_formats.push(fmt)
                    }
                }
            }
            if rc.image && image_formats.is_empty() {
                return Err(bad("image is true but image_formats is empty"));
            }
            if !rc.image && (!image_formats.is_empty() || rc.max_images.is_some() || rc.max_image_bytes.is_some()) {
                return Err(bad("image is false but image limits or formats are set"));
            }
            if !rc.pdf_native && (rc.max_pdf_pages.is_some() || rc.max_file_bytes.is_some()) {
                return Err(bad("pdf_native is false but PDF limits are set"));
            }
            for (name, v) in [
                ("max_file_bytes", rc.max_file_bytes),
                ("max_image_bytes", rc.max_image_bytes),
                ("inline_limit", rc.inline_limit),
            ] {
                if v == Some(0) {
                    return Err(bad(&format!("{name} is 0")));
                }
            }
            if rc.max_pdf_pages == Some(0) || rc.max_images == Some(0) {
                return Err(bad("a count limit is 0"));
            }
            // A null limit must be declared unverified, otherwise it reads as "no limit exists".
            for (name, is_null) in [
                ("max_file_bytes", rc.pdf_native && rc.max_file_bytes.is_none()),
                ("max_image_bytes", rc.image && rc.max_image_bytes.is_none()),
                ("max_pdf_pages", rc.pdf_native && rc.max_pdf_pages.is_none()),
                ("max_images", rc.image && rc.max_images.is_none()),
                ("inline_limit", rc.inline_limit.is_none()),
            ] {
                if is_null && !rc.unverified.iter().any(|u| u == name) {
                    return Err(bad(&format!("{name} is null but not listed in unverified")));
                }
            }
            map.insert(
                id,
                ProviderCaps {
                    image: rc.image,
                    pdf_native: rc.pdf_native,
                    image_formats,
                    max_file_bytes: rc.max_file_bytes,
                    max_image_bytes: rc.max_image_bytes,
                    max_pdf_pages: rc.max_pdf_pages,
                    max_images: rc.max_images,
                    inline_limit: rc.inline_limit,
                    source: rc.source,
                    checked: rc.checked,
                    unverified: rc.unverified,
                    unlimited: rc.unlimited,
                    notes: rc.notes,
                    defaults: Defaults::default(),
                },
            );
        }
        for p in ALL_PROVIDERS {
            if !map.contains_key(p) {
                return Err(CapsError::MissingProvider(provider_key(*p)));
            }
        }
        // Conservative fallback = lowest known value across providers.
        let min_u64 = |f: fn(&ProviderCaps) -> Option<u64>| map.values().filter_map(f).min();
        let min_u32 = |f: fn(&ProviderCaps) -> Option<u32>| map.values().filter_map(f).min();
        let defaults = Defaults {
            max_file_bytes: min_u64(|c| c.max_file_bytes),
            max_image_bytes: min_u64(|c| c.max_image_bytes),
            max_pdf_pages: min_u32(|c| c.max_pdf_pages),
            max_images: min_u32(|c| c.max_images),
            inline_limit: min_u64(|c| c.inline_limit),
        };
        for c in map.values_mut() {
            c.defaults = defaults;
        }
        Ok(CapsTable { map })
    }

    pub fn get(&self, id: ProviderId) -> &ProviderCaps {
        // from_json guarantees every ProviderId is present.
        &self.map[&id]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_loads_and_covers_every_provider() {
        let t = CapsTable::builtin().expect("builtin caps.json must validate");
        for p in ALL_PROVIDERS {
            let c = t.get(*p);
            assert!(!c.source.is_empty());
            assert!(is_date(&c.checked));
        }
    }

    #[test]
    fn plan_values() {
        let t = CapsTable::builtin().unwrap();
        let a = t.get(ProviderId::Anthropic);
        assert!(a.pdf_native && a.image);
        assert_eq!(a.max_pdf_pages, Some(100));
        assert_eq!(a.max_images, Some(100));
        assert_eq!(a.max_image_bytes, Some(7_500_000));
        let o = t.get(ProviderId::OpenAI);
        assert_eq!(o.max_file_bytes, Some(50 * 1024 * 1024));
        assert!(o.is_unverified("max_pdf_pages"));
        let g = t.get(ProviderId::Google);
        assert_eq!(g.inline_limit, Some(20 * 1024 * 1024), "Gemini conflict: 20 MB is the inline limit");
        assert_eq!(g.max_pdf_pages, Some(1000));
        assert!(g.image_formats.contains(&Format::Heic) && g.image_formats.contains(&Format::Heif));
        let d = t.get(ProviderId::DeepSeek);
        assert!(d.image && !d.pdf_native);
        let r = t.get(ProviderId::ChatGptSignIn);
        assert!(!r.image && !r.pdf_native);
    }

    fn mutate(f: impl FnOnce(&mut serde_json::Value)) -> Result<CapsTable, CapsError> {
        let mut v: serde_json::Value = serde_json::from_str(CAPS_JSON).unwrap();
        f(&mut v);
        CapsTable::from_json(&v.to_string())
    }

    #[test]
    fn rejects_bad_tables() {
        assert!(matches!(CapsTable::from_json("not json"), Err(CapsError::Json(_))));
        assert!(matches!(mutate(|v| v["schema_version"] = 2.into()), Err(CapsError::Schema(2))));
        assert!(matches!(
            mutate(|v| {
                v["providers"].as_object_mut().unwrap().remove("google");
            }),
            Err(CapsError::MissingProvider("google"))
        ));
        assert!(matches!(
            mutate(|v| {
                let p = v["providers"]["google"].clone();
                v["providers"]["mystery"] = p;
            }),
            Err(CapsError::UnknownProvider(_))
        ));
        assert!(matches!(mutate(|v| v["providers"]["google"]["checked"] = "yesterday".into()), Err(CapsError::Invalid { .. })));
        assert!(matches!(mutate(|v| v["providers"]["google"]["source"] = "  ".into()), Err(CapsError::Invalid { .. })));
        assert!(matches!(mutate(|v| v["providers"]["google"]["max_pdf_pages"] = 0.into()), Err(CapsError::Invalid { .. })));
        assert!(matches!(mutate(|v| v["providers"]["google"]["inline_limit"] = 0.into()), Err(CapsError::Invalid { .. })));
        assert!(matches!(
            mutate(|v| v["providers"]["google"]["image_formats"] = serde_json::json!(["pdf"])),
            Err(CapsError::Invalid { .. })
        ));
        assert!(matches!(
            mutate(|v| v["providers"]["google"]["image_formats"] = serde_json::json!(["bmp"])),
            Err(CapsError::Invalid { .. })
        ));
        assert!(matches!(
            mutate(|v| v["providers"]["google"]["unverified"] = serde_json::json!(["nonsense"])),
            Err(CapsError::Invalid { .. })
        ));
        // PDF limits on a provider without native PDF
        assert!(matches!(mutate(|v| v["providers"]["deepseek"]["max_pdf_pages"] = 10.into()), Err(CapsError::Invalid { .. })));
        // a null limit that is not declared unverified
        assert!(matches!(
            mutate(|v| v["providers"]["openai"]["unverified"] = serde_json::json!([])),
            Err(CapsError::Invalid { .. })
        ));
        // image false with formats still listed
        assert!(matches!(mutate(|v| v["providers"]["deepseek"]["image"] = false.into()), Err(CapsError::Invalid { .. })));
        // unknown name in unlimited
        assert!(matches!(mutate(|v| v["providers"]["google"]["unlimited"] = serde_json::json!(["x"])), Err(CapsError::Invalid { .. })));
        // unknown field
        assert!(matches!(mutate(|v| v["providers"]["google"]["extra"] = 1.into()), Err(CapsError::Json(_))));
    }
}
