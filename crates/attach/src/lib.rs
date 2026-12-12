//! Attachments: sniffing by magic bytes, provider capability table, size/page guards, downscale.
//!
//! T0 skeleton: no logic. Builders edit only their own modules and this crate's Cargo.toml.

pub mod sniff;
pub mod caps;
pub mod guards;
pub mod downscale;
#[cfg(windows)]
pub mod pdf_render;
