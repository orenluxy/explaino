//! App crate: the thin Tauri layer over `crates/appcore` and `crates/updater`.
//!
//! All logic lives in the pure crates. This crate only wires: one `#[tauri::command]` per appcore
//! command, the window and tray plumbing behind `appcore::ports::HostActions`, the timer that calls
//! `App::tick`, and the update hook ([`updater`]).
//!
//! Pure, tested on Linux: [`contract`] (command and event tables), [`lifecycle`] (launch and exit
//! rules), [`hotkeys`] (probe mapping), [`updater`] (hook over the updater crate).
//! Windows only (compiled by the Windows target, checked from Linux with
//! `cargo check -p app --target x86_64-pc-windows-gnu`): `host`, `commands`, `os`, `run`.

pub mod contract;
pub mod hotkeys;
pub mod lifecycle;
pub mod probe;
pub mod updater;

#[cfg(windows)]
mod commands;
#[cfg(windows)]
mod host;
#[cfg(windows)]
mod os;
#[cfg(windows)]
mod run;

#[cfg(windows)]
pub use run::run;

#[cfg(not(windows))]
pub fn run() {
    // Linux exists only for tests of the pure crates; the app is Windows-only.
    eprintln!("this app runs on Windows only");
}
