//! In-app diagnostics report. Owner: T15.
//!
//! One `Probe` per check. `run(&dyn Env)` runs every probe the environment lists and builds a
//! `Report`; `Report::to_text()` is the plain text the owner pastes into chat.
//!
//! Rules of the report (PLAN T15):
//! - a probe that cannot run says `unknown` with the reason, never `ok`;
//! - a probe that panics or errors never aborts the report (it becomes `unknown`);
//! - the text never carries secrets, window titles, user text, or a user name in a path
//!   (see `redact`); the redaction runs on every line at build time, not in each probe.

mod env;
mod probes;
mod redact;
mod report;
#[cfg(windows)]
mod win;

pub use env::{AppHooks, Env, FakeEnv, HostEnv};
pub use probes::{CredentialStoreProbe, FakeProbe, HookProbe, StaticProbe, UnsupportedProbe};
pub use redact::redact;
pub use report::{Report, ReportDto, Summary};

use std::sync::{mpsc, Arc};
use std::thread;
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// Result state of one probe. Wire form: `ok`, `fail`, `unknown`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Ok,
    Fail,
    Unknown,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Ok => "ok",
            Status::Fail => "fail",
            Status::Unknown => "unknown",
        }
    }
}

/// What a probe returns. `detail` is a short plain sentence or value (version, count, reason).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outcome {
    pub status: Status,
    pub detail: String,
}

impl Outcome {
    pub fn ok(detail: impl Into<String>) -> Self {
        Self { status: Status::Ok, detail: detail.into() }
    }
    pub fn fail(detail: impl Into<String>) -> Self {
        Self { status: Status::Fail, detail: detail.into() }
    }
    pub fn unknown(reason: impl Into<String>) -> Self {
        Self { status: Status::Unknown, detail: reason.into() }
    }
}

/// One named check. `run` may be slow-ish but must not need user input.
/// It must never put window titles, user text, keys or user-name paths into the detail
/// (the report redacts as a second line of defence, not the first).
pub trait Probe: Send + Sync {
    /// Stable machine name, `[a-z0-9_]+`. It is the line label in the report.
    fn name(&self) -> &'static str;
    fn run(&self) -> Outcome;
}

/// One finished line of the report. Name and detail are already redacted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeResult {
    pub name: String,
    pub status: Status,
    pub detail: String,
}

/// Longest time one probe may take. A probe that is still running after this is reported `unknown`.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// Run every probe of the environment, in order, and build the report.
/// Each probe runs on its own thread, so a probe that hangs cannot hang the report: after `PROBE_TIMEOUT`
/// the line becomes `unknown - timed out` and the next probe starts. The stuck thread is left behind (it cannot
/// be killed safely) and ends with the process. A panicking probe becomes `unknown` too; the panic text is
/// dropped on purpose because it can quote content.
///
/// Blocking call: the Tauri command must run it on `spawn_blocking`, never on the main thread.
pub fn run(env: &dyn Env) -> Report {
    run_with_timeout(env, PROBE_TIMEOUT)
}

pub fn run_with_timeout(env: &dyn Env, timeout: Duration) -> Report {
    let results = env
        .probes()
        .into_iter()
        .map(|boxed| {
            let probe: Arc<dyn Probe> = Arc::from(boxed);
            let name = probe.name();
            let outcome = run_one(probe, timeout);
            ProbeResult { name: name.to_owned(), status: outcome.status, detail: outcome.detail }
        })
        .collect();
    Report::from_results(results)
}

fn run_one(probe: Arc<dyn Probe>, timeout: Duration) -> Outcome {
    let (tx, rx) = mpsc::channel();
    let spawned = thread::Builder::new().name("selftest-probe".to_owned()).spawn(move || {
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| probe.run()))
            .unwrap_or_else(|_| Outcome::unknown("probe crashed (panic); details dropped"));
        let _ = tx.send(outcome); // the receiver may be gone after a timeout
    });
    if spawned.is_err() {
        return Outcome::unknown("could not start a thread for this check");
    }
    match rx.recv_timeout(timeout) {
        Ok(o) => o,
        Err(mpsc::RecvTimeoutError::Timeout) => Outcome::unknown(format!("timed out after {} s", timeout.as_secs_f32())),
        Err(mpsc::RecvTimeoutError::Disconnected) => Outcome::unknown("probe thread ended without a result"),
    }
}

#[cfg(test)]
mod tests;
