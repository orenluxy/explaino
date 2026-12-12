//! When to check again: about every 12 hours, with random jitter. Pure function of an injected RNG.

use crate::rng::{uniform, Rng, RngError};
use std::time::Duration;

pub const CHECK_INTERVAL_SECS: u64 = 12 * 3600;
/// The delay is `CHECK_INTERVAL_SECS` plus or minus this much.
pub const JITTER_SECS: u64 = 3600;

/// A delay in `[11 h, 13 h]`, inclusive.
pub fn next_check_in(rng: &mut dyn Rng) -> Result<Duration, RngError> {
    let span = 2 * JITTER_SECS + 1;
    let offset = uniform(rng, span as u32)? as u64;
    Ok(Duration::from_secs(CHECK_INTERVAL_SECS - JITTER_SECS + offset))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::SeqRng;

    #[test]
    fn lower_edge_is_eleven_hours() {
        assert_eq!(next_check_in(&mut SeqRng::new(&[0])).unwrap(), Duration::from_secs(11 * 3600));
    }

    #[test]
    fn upper_edge_is_thirteen_hours() {
        // 7200 = last value of 0..=7200
        assert_eq!(next_check_in(&mut SeqRng::new(&[7200])).unwrap(), Duration::from_secs(13 * 3600));
        // 7201 wraps to 0 (still inside the unbiased zone)
        assert_eq!(next_check_in(&mut SeqRng::new(&[7201])).unwrap(), Duration::from_secs(11 * 3600));
    }

    #[test]
    fn middle_is_twelve_hours() {
        assert_eq!(next_check_in(&mut SeqRng::new(&[3600])).unwrap(), Duration::from_secs(12 * 3600));
    }

    #[test]
    fn always_within_bounds_for_many_inputs() {
        for i in (0..u32::MAX - 1_000_000).step_by(97_000_003) {
            let d = next_check_in(&mut SeqRng::new(&[i, i, i])).unwrap().as_secs();
            assert!((11 * 3600..=13 * 3600).contains(&d));
        }
    }
}
