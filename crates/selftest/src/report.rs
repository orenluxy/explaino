//! The report builder. Pure: a list of `ProbeResult` in, text (and a serde view) out.
//!
//! Text format, stable (the owner pastes it; a script may parse it):
//! ```text
//! self-test report v1
//! hotkey: ok - registered
//! uia: unknown - not wired by the app
//! summary: 1 ok, 0 fail, 1 unknown
//! ```
//! One line per probe: `<name>: ok|fail|unknown - <detail>`. The last line is the summary.

use serde::{Deserialize, Serialize};

use crate::redact::redact;
use crate::{ProbeResult, Status};

pub const HEADER: &str = "self-test report v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Summary {
    pub ok: usize,
    pub fail: usize,
    pub unknown: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    results: Vec<ProbeResult>,
}

/// What the UI receives over IPC: the paste-ready text plus the structured lines.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReportDto {
    pub text: String,
    pub results: Vec<ProbeResult>,
    pub summary: Summary,
}

fn clean_name(name: &str) -> String {
    let n: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c.to_ascii_lowercase() } else { '_' })
        .collect();
    if n.is_empty() { "unnamed".to_owned() } else { n }
}

impl Report {
    /// Normalise every line: name to `[a-z0-9_]+`, detail redacted, empty detail replaced.
    pub fn from_results(results: Vec<ProbeResult>) -> Self {
        let results = results
            .into_iter()
            .map(|r| {
                let detail = redact(r.detail.trim());
                ProbeResult {
                    name: clean_name(&r.name),
                    status: r.status,
                    detail: if detail.trim().is_empty() { "no detail".to_owned() } else { detail },
                }
            })
            .collect();
        Self { results }
    }

    pub fn results(&self) -> &[ProbeResult] {
        &self.results
    }

    pub fn summary(&self) -> Summary {
        let count = |s: Status| self.results.iter().filter(|r| r.status == s).count();
        Summary { ok: count(Status::Ok), fail: count(Status::Fail), unknown: count(Status::Unknown) }
    }

    pub fn to_text(&self) -> String {
        let mut out = String::new();
        out.push_str(HEADER);
        out.push('\n');
        for r in &self.results {
            out.push_str(&format!("{}: {} - {}\n", r.name, r.status.as_str(), r.detail));
        }
        let s = self.summary();
        out.push_str(&format!("summary: {} ok, {} fail, {} unknown\n", s.ok, s.fail, s.unknown));
        out
    }

    pub fn to_dto(&self) -> ReportDto {
        ReportDto { text: self.to_text(), results: self.results.clone(), summary: self.summary() }
    }
}
