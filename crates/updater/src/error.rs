//! One error type for the update client. Every failure is typed; nothing panics.

use crate::{download::DownloadError, fetch::FetchError, manifest::ManifestError, rng::RngError, storage::StorageError, verify::SignatureError};
use netguard::NetguardError;

#[derive(Debug, thiserror::Error)]
pub enum UpdateError {
    #[error("{0}")]
    Netguard(#[from] NetguardError),
    #[error("fetch: {0}")]
    Fetch(#[from] FetchError),
    #[error("manifest: {0}")]
    Manifest(#[from] ManifestError),
    #[error("signature: {0}")]
    Signature(#[from] SignatureError),
    #[error("download: {0}")]
    Download(#[from] DownloadError),
    #[error("storage: {0}")]
    Storage(#[from] StorageError),
    #[error("random source: {0}")]
    Rng(#[from] RngError),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}
