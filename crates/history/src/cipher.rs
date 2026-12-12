//! Encryption behind a trait. Real app: DPAPI (Windows only). Tests: a keyed fake.
//!
//! Why DPAPI user scope and not AES-GCM with a key in Credential Manager (decision, S1):
//! - Credential Manager itself protects its blobs with DPAPI under the same user. A key kept
//!   there has the SAME threat boundary as DPAPI used directly: another process of the same
//!   user can read both, another user and a stolen disk cannot read either.
//! - The key route adds a second secret to create, rotate, back up and delete, and a new failure
//!   mode: key lost or wiped while the files remain, so the whole history becomes unreadable.
//!   It also adds a crypto crate and nonce handling for no gain in the threat model (PLAN 4 row 3).
//! - DPAPI ciphertext stays valid across package updates (PLAN 22.2, UNVERIFIED until St2 runs
//!   on a real packaged install).
//!
//! A portable AES-GCM `Cipher` can be added later behind the same trait without touching the store.

use thiserror::Error;

/// Cipher failure. Carries no data from the plaintext or the ciphertext.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CipherError {
    /// The data was not produced by this cipher/user, or was damaged.
    #[error("data could not be decrypted (wrong key, other user, or damaged file)")]
    Rejected,
    /// The operating system call failed. `code` is the OS error code only.
    #[error("encryption backend failed (code {code:#010x})")]
    Backend { code: u32 },
}

pub trait Cipher: Send + Sync {
    fn encrypt(&self, plain: &[u8]) -> Result<Vec<u8>, CipherError>;
    fn decrypt(&self, sealed: &[u8]) -> Result<Vec<u8>, CipherError>;
}

/// Only compiled for tests or with the `test-util` feature (other crates enable it in their
/// `[dev-dependencies]`). The real app injects `DpapiCipher` under `cfg(windows)`.
///
/// NOT secure and NOT authenticated: a flipped bit in the body is accepted. A keyed XOR with a tag, so tests can prove: ciphertext differs from plaintext,
/// and a different key is rejected. Never use it outside tests and mock runs.
#[cfg(any(test, feature = "test-util"))]
#[derive(Debug, Clone)]
pub struct FakeCipher {
    key: u64,
}

#[cfg(any(test, feature = "test-util"))]
const FAKE_MAGIC: &[u8; 4] = b"FAKE";

#[cfg(any(test, feature = "test-util"))]
impl FakeCipher {
    pub fn new(key: u64) -> Self {
        Self { key }
    }

    fn stream(&self) -> impl Iterator<Item = u8> {
        let mut s = self.key | 1;
        std::iter::from_fn(move || {
            s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            Some((s >> 33) as u8 | 1) // never 0, so every byte is changed
        })
    }

    fn tag(&self) -> [u8; 8] {
        self.key.rotate_left(17).wrapping_mul(0x9E37_79B9_7F4A_7C15).to_le_bytes()
    }
}

#[cfg(any(test, feature = "test-util"))]
impl Cipher for FakeCipher {
    fn encrypt(&self, plain: &[u8]) -> Result<Vec<u8>, CipherError> {
        let mut out = Vec::with_capacity(plain.len() + 12);
        out.extend_from_slice(FAKE_MAGIC);
        out.extend_from_slice(&self.tag());
        out.extend(plain.iter().zip(self.stream()).map(|(b, k)| b ^ k));
        Ok(out)
    }

    fn decrypt(&self, sealed: &[u8]) -> Result<Vec<u8>, CipherError> {
        if sealed.len() < 12 || &sealed[..4] != FAKE_MAGIC || sealed[4..12] != self.tag() {
            return Err(CipherError::Rejected);
        }
        Ok(sealed[12..].iter().zip(self.stream()).map(|(b, k)| b ^ k).collect())
    }
}

#[cfg(windows)]
pub use dpapi::DpapiCipher;

#[cfg(windows)]
mod dpapi {
    //! DPAPI, current-user scope (flags: no UI; NOT `CRYPTPROTECT_LOCAL_MACHINE`).
    //! API names checked against the `windows` 0.62.2 sources, never compiled or run on Windows
    //! by this lane: UNVERIFIED until Windows CI runs the round-trip test below.

    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    use super::{Cipher, CipherError};

    /// App-specific entropy: another program calling DPAPI blindly as the same user cannot open our
    /// files by accident. It is not a secret.
    const ENTROPY: &[u8] = b"screen-explain/history/v1";

    #[derive(Debug, Default, Clone, Copy)]
    pub struct DpapiCipher;

    impl DpapiCipher {
        pub fn new() -> Self {
            Self
        }
    }

    fn blob(data: &[u8]) -> CRYPT_INTEGER_BLOB {
        CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 }
    }

    fn backend(e: windows::core::Error) -> CipherError {
        CipherError::Backend { code: e.code().0 as u32 }
    }

    /// Copy the OS-allocated output into a Vec and free it.
    ///
    /// SAFETY: `out` was filled by a successful Crypt call: `pbData` points to `cbData` bytes
    /// allocated by the OS, to be released with `LocalFree`.
    unsafe fn take(out: CRYPT_INTEGER_BLOB) -> Vec<u8> {
        if out.pbData.is_null() {
            return Vec::new();
        }
        let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        let _ = LocalFree(Some(HLOCAL(out.pbData as *mut core::ffi::c_void)));
        v
    }

    impl Cipher for DpapiCipher {
        fn encrypt(&self, plain: &[u8]) -> Result<Vec<u8>, CipherError> {
            let input = blob(plain);
            let entropy = blob(ENTROPY);
            let mut out = CRYPT_INTEGER_BLOB::default();
            // SAFETY: input/entropy point to live slices for the call; `out` is a valid out-pointer.
            unsafe {
                CryptProtectData(&input, PCWSTR::null(), Some(&entropy), None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out)
                    .map_err(backend)?;
                Ok(take(out))
            }
        }

        fn decrypt(&self, sealed: &[u8]) -> Result<Vec<u8>, CipherError> {
            let input = blob(sealed);
            let entropy = blob(ENTROPY);
            let mut out = CRYPT_INTEGER_BLOB::default();
            // SAFETY: as above.
            unsafe {
                match CryptUnprotectData(&input, None, Some(&entropy), None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out) {
                    Ok(()) => Ok(take(out)),
                    // Damaged data or another user: report as Rejected, keep the OS code out of the text.
                    Err(_) => Err(CipherError::Rejected),
                }
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn dpapi_round_trip() {
            let c = DpapiCipher::new();
            let plain = b"explain this sentence please \xd7\xa9\xd7\x9c\xd7\x95\xd7\x9d";
            let sealed = c.encrypt(plain).unwrap();
            assert_ne!(&sealed[..], &plain[..]);
            assert!(!sealed.windows(plain.len()).any(|w| w == plain));
            assert_eq!(c.decrypt(&sealed).unwrap(), plain);
            let mut bad = sealed.clone();
            let last = bad.len() - 1;
            bad[last] ^= 0xFF;
            assert_eq!(c.decrypt(&bad), Err(CipherError::Rejected));
            assert_eq!(c.decrypt(b"not dpapi data"), Err(CipherError::Rejected));
        }
    }
}
