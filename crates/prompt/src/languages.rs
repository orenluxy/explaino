//! Explanation-language list, loaded from `data/languages.json` (PLAN 20.4).
//! Adding a language = one data row; nothing here depends on specific codes.

use serde::{Deserialize, Serialize};

use crate::PromptError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Dir {
    Rtl,
    Ltr,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Language {
    pub code: String,
    pub english_name: String,
    pub native_name: String,
    pub dir: Dir,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script_note: Option<String>,
}

/// A validated list of languages. Order is the file order (UI pickers show it as is).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Languages {
    rows: Vec<Language>,
}

const BUILTIN_JSON: &str = include_str!("../data/languages.json");

impl Languages {
    /// The list shipped in the binary. Panics only if the shipped file is invalid (a test guards that).
    pub fn builtin() -> Self {
        Self::from_json(BUILTIN_JSON).expect("shipped languages.json must be valid")
    }

    /// Parse and validate: non-empty list, unique codes (case-insensitive), sane code shape,
    /// non-empty names, `dir` is `rtl` or `ltr` (enforced by the type).
    pub fn from_json(json: &str) -> Result<Self, PromptError> {
        let rows: Vec<Language> = serde_json::from_str(json).map_err(|e| PromptError::Languages(e.to_string()))?;
        if rows.is_empty() {
            return Err(PromptError::Languages("the language list is empty".into()));
        }
        let mut seen: Vec<String> = Vec::new();
        for row in &rows {
            let code_ok = !row.code.is_empty()
                && row.code.len() <= 12
                && row.code.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
                && row.code.chars().next().is_some_and(|c| c.is_ascii_alphabetic());
            if !code_ok {
                return Err(PromptError::Languages(format!("bad language code {:?}", row.code)));
            }
            if row.english_name.trim().is_empty() || row.native_name.trim().is_empty() {
                return Err(PromptError::Languages(format!("empty name in row {:?}", row.code)));
            }
            let key = row.code.to_ascii_lowercase();
            if seen.contains(&key) {
                return Err(PromptError::Languages(format!("duplicate language code {:?}", row.code)));
            }
            seen.push(key);
        }
        Ok(Self { rows })
    }

    pub fn all(&self) -> &[Language] {
        &self.rows
    }

    pub fn get(&self, code: &str) -> Option<&Language> {
        self.rows.iter().find(|l| l.code.eq_ignore_ascii_case(code))
    }
}
