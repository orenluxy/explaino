//! Silent auto-update client (task U1). Pure logic, no UI, no installer execution.
//!
//! # Store build
//! `--features store` compiles the whole client out. What remains is [`about`]: the version text for
//! Settings > About. The Store delivers updates; the Tauri layer must hide "check for updates".
//!
//! # Wire format (contract with the release pipeline, U2)
//! Per channel (`stable`, `beta`) the host serves two static files:
//! * `<base>/<channel>/latest.json`: the manifest, strict JSON, see [`manifest::Manifest`].
//! * `<base>/<channel>/latest.json.minisig`: a minisign signature (prehashed, `ED`) of the exact
//!   bytes of `latest.json`. Its trusted comment must be exactly
//!   `kind=manifest channel=<channel> version=<version> signed_at=<unix seconds>`.
//!
//! The manifest field `signature` is the minisign signature file text of the installer, prehashed, made
//! with the same key. Its trusted comment must be exactly `kind=installer version=<version> sha256=<hex>`.
//! The trusted comments bind the signature to one version, one channel and one installer hash, so a valid
//! signature cannot be replayed on another channel or version.
//!
//! The manifest must be re-signed (new `signed_at`) at least every [`decide::MAX_MANIFEST_AGE_SECS`]
//! seconds, or clients treat it as stale (replay protection).
//! `signed_at` must be the real signing time, never pre-dated and never in the future: clients keep the newest
//! `signed_at` they saw per channel and refuse any older manifest ([`decide::Decision::Replayed`]); the
//! watermark advances only for a manifest signed at most [`client::WATERMARK_MAX_AHEAD_SECS`] (1 h) ahead.
//! Every publish, including a pause or a rollback, gets a `signed_at` newer than all earlier ones.
//!
//! # How the Tauri layer calls this (src-tauri/src/updater.rs, not part of this crate)
//! 1. Build once: `PublicKey::parse(COMPILED_IN_KEY)`, `UreqFetch::new()`, `FileStorage::new(data_dir)`,
//!    `Endpoint::production()`, policy `NetguardPolicy`.
//! 2. Only when the user setting "automatic updates" is on: at launch, then after every
//!    `schedule::next_check_in(&mut OsRng)` (about 12 h), on a background thread, call
//!    `Updater::check(&mut OsRng, now_unix)`. The result is never shown in the UI.
//! 3. At the next launch, before the main window: run one more `Updater::check` (a later `pause`, a
//!    replayed or stale manifest, a channel change or the watchdog pin deletes the pending installer;
//!    with no network the marker stays and `check` returns an error). Then `pending(data_dir)`. If
//!    `Some`, call `Pending::verify(&key)` (minisign check of the installer with the compiled-in key,
//!    not a hash read from the user-writable marker) and run the installer silently (`/S`, per-user)
//!    only if it returns true. On the new version's first successful start call
//!    `Updater::mark_installed(now)`. Right before spawning the installer, `pending(data_dir)` must
//!    still be `Some`.
//! 4. Settings > About: `about::about(version, storage.load()?.last_updated)`.
//!
//! Every request URL goes through `netguard` first: [`policy::UrlPolicy`] yields a `ValidUrl` and
//! [`fetch::Fetch`] accepts only a `ValidUrl`. While the declared update host is a `TBD-` placeholder,
//! every check is refused, so the client is inert until the host is decided.

pub mod about;

/// The update client exists only with feature `client` and without feature `store`.
macro_rules! client_modules {
    ($($m:ident),* $(,)?) => {
        $( #[cfg(all(feature = "client", not(feature = "store")))] pub mod $m; )*
    };
}
client_modules!(client, decide, download, endpoint, error, fetch, http, manifest, pending, policy, revert, rng, schedule, storage, verify);

#[cfg(all(test, feature = "client", not(feature = "store")))]
mod testkit;
#[cfg(all(test, feature = "client", not(feature = "store")))]
mod review_tests;

/// True when this build contains the update client (false in the Store build).
pub const UPDATER_COMPILED_IN: bool = cfg!(all(feature = "client", not(feature = "store")));

#[cfg(all(feature = "client", not(feature = "store")))]
pub use {
    client::{CheckOutcome, Updater},
    decide::{decide, Decision, State},
    error::UpdateError,
    fetch::{Fetch, Sink},
    http::UreqFetch,
    manifest::{Channel, Manifest},
    pending::{pending, Pending},
    policy::{CheckedUrl, NetguardPolicy, UrlPolicy},
    revert::{clear_pin, healthy_due, RevertPlan, Reverter, StartOutcome, Watchdog, WatchdogError, HEALTHY_AFTER_SECS},
    rng::{OsRng, Rng},
    storage::{FileStorage, LocalState, Storage},
    verify::PublicKey,
};

// Store build with the default features still on: the client modules are compiled out, so their
// dependencies are unused. Naming them keeps that build warning-free.
#[cfg(all(feature = "store", feature = "client"))]
use {getrandom as _, minisign_verify as _, netguard as _, serde as _, serde_json as _, sha2 as _, ureq as _};
