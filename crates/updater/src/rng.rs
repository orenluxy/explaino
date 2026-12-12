//! Randomness behind a trait, so jitter and the rollout bucket are pure functions of an injected source.

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("random source failed: {0}")]
pub struct RngError(pub String);

pub trait Rng {
    fn next_u32(&mut self) -> Result<u32, RngError>;
}

/// The operating system's CSPRNG.
#[derive(Debug, Default, Clone, Copy)]
pub struct OsRng;

impl Rng for OsRng {
    fn next_u32(&mut self) -> Result<u32, RngError> {
        let mut b = [0u8; 4];
        getrandom::getrandom(&mut b).map_err(|e| RngError(e.to_string()))?;
        Ok(u32::from_le_bytes(b))
    }
}

/// Uniform value in `0..bound` (`bound >= 1`) by rejection sampling: no modulo bias.
pub fn uniform(rng: &mut dyn Rng, bound: u32) -> Result<u32, RngError> {
    if bound <= 1 {
        return Ok(0);
    }
    let zone = u32::MAX - (u32::MAX % bound); // values >= zone are rejected
    // Probability of 64 rejections in a row is below 2^-64 for any bound <= 2^31.
    for _ in 0..64 {
        let r = rng.next_u32()?;
        if r < zone {
            return Ok(r % bound);
        }
    }
    Err(RngError("rejection sampling did not finish".into()))
}

/// A rollout bucket 0..=99.
pub fn draw_bucket(rng: &mut dyn Rng) -> Result<u8, RngError> {
    uniform(rng, 100).map(|v| v as u8)
}

#[cfg(test)]
pub(crate) struct SeqRng(pub Vec<u32>, pub usize);

#[cfg(test)]
impl SeqRng {
    pub fn new(v: &[u32]) -> SeqRng {
        SeqRng(v.to_vec(), 0)
    }
}

#[cfg(test)]
impl Rng for SeqRng {
    fn next_u32(&mut self) -> Result<u32, RngError> {
        let v = self.0.get(self.1).copied().ok_or_else(|| RngError("sequence exhausted".into()))?;
        self.1 += 1;
        Ok(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bucket_edges() {
        assert_eq!(draw_bucket(&mut SeqRng::new(&[0])).unwrap(), 0);
        assert_eq!(draw_bucket(&mut SeqRng::new(&[99])).unwrap(), 99);
        assert_eq!(draw_bucket(&mut SeqRng::new(&[100])).unwrap(), 0);
        assert_eq!(draw_bucket(&mut SeqRng::new(&[199])).unwrap(), 99);
    }

    #[test]
    fn rejection_zone_is_skipped_not_wrapped() {
        // u32::MAX = 4294967295; zone = 4294967295 - (4294967295 % 100) = 4294967200 (rejected from there).
        assert_eq!(draw_bucket(&mut SeqRng::new(&[4_294_967_295, 4_294_967_200, 7])).unwrap(), 7);
        assert_eq!(draw_bucket(&mut SeqRng::new(&[4_294_967_199])).unwrap(), 99);
    }

    #[test]
    fn exhausted_source_is_an_error_not_a_panic() {
        assert!(draw_bucket(&mut SeqRng::new(&[])).is_err());
        assert!(draw_bucket(&mut SeqRng::new(&[u32::MAX; 64])).is_err());
    }

    #[test]
    fn os_rng_gives_values_in_range() {
        let mut r = OsRng;
        for _ in 0..50 {
            assert!(draw_bucket(&mut r).unwrap() < 100);
        }
    }

    #[test]
    fn bound_zero_and_one() {
        assert_eq!(uniform(&mut SeqRng::new(&[]), 1).unwrap(), 0);
        assert_eq!(uniform(&mut SeqRng::new(&[]), 0).unwrap(), 0);
    }
}
