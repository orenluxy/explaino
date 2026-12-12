//! Window info, screenshot, selection, blocklist, redaction.
//!
//! T0 skeleton: no logic. Builders edit only their own modules and this crate's Cargo.toml.

#[cfg(windows)]
pub mod screen;
#[cfg(windows)]
pub mod window;
#[cfg(windows)]
pub mod selection;
#[cfg(windows)]
pub mod uia;
pub mod selection_core;
pub mod blocklist;
pub mod geometry;
pub mod redact;
