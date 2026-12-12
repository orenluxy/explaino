//! The decision: given local state and a verified manifest, what to do. A pure function.

use crate::manifest::{Channel, Manifest};
use semver::Version;

/// A manifest older than this is not trusted (replay protection). The release pipeline must re-sign.
pub const MAX_MANIFEST_AGE_SECS: u64 = 14 * 24 * 3600;
/// A manifest signed this far in the future is refused (clock skew allowance).
pub const MAX_FUTURE_SKEW_SECS: u64 = 24 * 3600;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct State {
    /// The running version.
    pub installed: Version,
    pub channel: Channel,
    /// Per-install random bucket 0..=99, drawn once, kept locally, never sent.
    pub bucket: u8,
    /// Set by the revert watchdog (U3): do not offer this version or anything below it again.
    pub blocked_up_to: Option<Version>,
    /// Newest `signed_at` of any verified manifest already seen on this channel (replay watermark).
    pub last_signed_at: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// Manifest version is not higher than the installed one. Never a downgrade.
    UpToDate,
    /// The manifest belongs to another channel.
    WrongChannel,
    /// `signed_at` is older than [`MAX_MANIFEST_AGE_SECS`].
    Stale,
    /// `signed_at` is more than [`MAX_FUTURE_SKEW_SECS`] ahead of `now`.
    FromFuture,
    /// Kill switch: `pause` is true. Wins over everything except `UpToDate`/`WrongChannel`/staleness.
    Paused,
    /// Older than a manifest already seen on this channel (replay).
    Replayed,
    /// The revert watchdog pinned this version or lower.
    Blocked,
    /// Update, in the background. `urgent` = installed version is below `min_safe_version`, so the
    /// rollout bucket is ignored.
    Download { urgent: bool },
    /// This install's bucket is not inside `rollout_percent` yet.
    RolloutNotYet,
}

/// Order of checks (first match wins): same-or-lower version, channel, replay watermark, signed-at window, pause,
/// watchdog block, urgent (below `min_safe_version`), rollout bucket (`bucket < rollout_percent`).
pub fn decide(state: &State, m: &Manifest, now: u64) -> Decision {
    if m.version <= state.installed {
        return Decision::UpToDate;
    }
    if m.channel != state.channel {
        return Decision::WrongChannel;
    }
    if state.last_signed_at.is_some_and(|w| m.signed_at < w) {
        return Decision::Replayed;
    }
    if m.signed_at > now.saturating_add(MAX_FUTURE_SKEW_SECS) {
        return Decision::FromFuture;
    }
    if now.saturating_sub(m.signed_at) > MAX_MANIFEST_AGE_SECS {
        return Decision::Stale;
    }
    if m.pause {
        return Decision::Paused;
    }
    if state.blocked_up_to.as_ref().is_some_and(|b| m.version <= *b) {
        return Decision::Blocked;
    }
    if state.installed < m.min_safe_version {
        return Decision::Download { urgent: true };
    }
    if state.bucket < m.rollout_percent {
        Decision::Download { urgent: false }
    } else {
        Decision::RolloutNotYet
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{manifest, testkit::*};

    const NOW: u64 = 10_000_000;

    fn mk(f: impl FnOnce(&mut Release)) -> Manifest {
        let key = TestKey::new(7);
        let mut r = Release::new("1.2.3");
        r.signed_at = NOW;
        f(&mut r);
        manifest::parse(r.manifest_json(&key).as_bytes(), &test_guard()).unwrap()
    }

    fn st(installed: &str, bucket: u8) -> State {
        State { installed: installed.parse().unwrap(), channel: Channel::Stable, bucket, blocked_up_to: None, last_signed_at: None }
    }

    #[test]
    fn newer_version_downloads() {
        assert_eq!(decide(&st("1.2.2", 0), &mk(|_| {}), NOW), Decision::Download { urgent: false });
    }

    #[test]
    fn same_or_lower_version_is_ignored_never_downgrade() {
        assert_eq!(decide(&st("1.2.3", 0), &mk(|_| {}), NOW), Decision::UpToDate);
        assert_eq!(decide(&st("1.3.0", 0), &mk(|_| {}), NOW), Decision::UpToDate);
        assert_eq!(decide(&st("2.0.0", 0), &mk(|_| {}), NOW), Decision::UpToDate);
        // prerelease sorts below its release
        assert_eq!(decide(&st("1.2.3", 0), &mk(|r| { r.version = "1.2.3-beta.1".into(); r.channel = "beta"; }), NOW), Decision::UpToDate);
        assert_eq!(decide(&st("1.2.3-beta.1", 0), &mk(|_| {}), NOW), Decision::Download { urgent: false });
    }

    #[test]
    fn up_to_date_wins_even_when_paused_or_stale() {
        assert_eq!(decide(&st("1.2.3", 0), &mk(|r| r.pause = true), NOW), Decision::UpToDate);
        assert_eq!(decide(&st("1.2.3", 0), &mk(|_| {}), NOW + MAX_MANIFEST_AGE_SECS + 1), Decision::UpToDate);
    }

    #[test]
    fn wrong_channel() {
        let m = mk(|r| r.channel = "beta");
        assert_eq!(decide(&st("1.0.0", 0), &m, NOW), Decision::WrongChannel);
        let mut s = st("1.0.0", 0);
        s.channel = Channel::Beta;
        assert_eq!(decide(&s, &m, NOW), Decision::Download { urgent: false });
    }

    #[test]
    fn pause_stops_everything_including_urgent() {
        assert_eq!(decide(&st("1.0.0", 0), &mk(|r| r.pause = true), NOW), Decision::Paused);
        assert_eq!(decide(&st("1.0.0", 0), &mk(|r| { r.pause = true; r.min_safe = "1.1.0".into(); }), NOW), Decision::Paused);
    }

    #[test]
    fn min_safe_version_makes_it_urgent_and_skips_the_rollout() {
        let m = mk(|r| { r.min_safe = "1.1.0".into(); r.rollout = 0; });
        assert_eq!(decide(&st("1.0.9", 99), &m, NOW), Decision::Download { urgent: true });
        // exactly at the floor is not below it
        assert_eq!(decide(&st("1.1.0", 99), &m, NOW), Decision::RolloutNotYet);
        assert_eq!(decide(&st("1.1.1", 99), &m, NOW), Decision::RolloutNotYet);
    }

    #[test]
    fn rollout_bucket_boundaries() {
        let at = |p: u64, bucket: u8| decide(&st("1.0.0", bucket), &mk(|r| r.rollout = p), NOW);
        let yes = Decision::Download { urgent: false };
        let no = Decision::RolloutNotYet;
        // percent 0: nobody, not even bucket 0
        assert_eq!(at(0, 0), no);
        assert_eq!(at(0, 99), no);
        // percent 100: everybody, including bucket 99
        assert_eq!(at(100, 0), yes);
        assert_eq!(at(100, 99), yes);
        // strict `<`: bucket == percent stays out
        assert_eq!(at(1, 0), yes);
        assert_eq!(at(1, 1), no);
        assert_eq!(at(50, 49), yes);
        assert_eq!(at(50, 50), no);
        assert_eq!(at(99, 98), yes);
        assert_eq!(at(99, 99), no);
    }

    #[test]
    fn replay_old_manifest_is_stale() {
        let m = mk(|_| {});
        assert_eq!(decide(&st("1.0.0", 0), &m, NOW + MAX_MANIFEST_AGE_SECS), Decision::Download { urgent: false });
        assert_eq!(decide(&st("1.0.0", 0), &m, NOW + MAX_MANIFEST_AGE_SECS + 1), Decision::Stale);
    }

    #[test]
    fn replayed_unpaused_manifest_cannot_undo_a_newer_pause() {
        // An attacker replays an old valid unpaused manifest after a pause was published: it is stale by then.
        let old = mk(|r| r.signed_at = NOW - MAX_MANIFEST_AGE_SECS - 10);
        assert_eq!(decide(&st("1.0.0", 0), &old, NOW), Decision::Stale);
    }

    #[test]
    fn manifest_from_the_future_is_refused() {
        let m = mk(|r| r.signed_at = NOW + MAX_FUTURE_SKEW_SECS + 1);
        assert_eq!(decide(&st("1.0.0", 0), &m, NOW), Decision::FromFuture);
        let m = mk(|r| r.signed_at = NOW + MAX_FUTURE_SKEW_SECS);
        assert_eq!(decide(&st("1.0.0", 0), &m, NOW), Decision::Download { urgent: false });
    }

    #[test]
    fn extreme_clock_values_do_not_overflow() {
        let m = mk(|r| r.signed_at = u64::MAX);
        assert_eq!(decide(&st("1.0.0", 0), &m, u64::MAX), Decision::Download { urgent: false });
        assert_eq!(decide(&st("1.0.0", 0), &m, 0), Decision::FromFuture);
        let m = mk(|r| r.signed_at = 0);
        assert_eq!(decide(&st("1.0.0", 0), &m, u64::MAX), Decision::Stale);
    }

    #[test]
    fn watchdog_block_holds_until_a_newer_version() {
        let mut s = st("1.0.0", 0);
        s.blocked_up_to = Some("1.2.3".parse().unwrap());
        assert_eq!(decide(&s, &mk(|_| {}), NOW), Decision::Blocked);
        assert_eq!(decide(&s, &mk(|r| r.version = "1.2.2".into()), NOW), Decision::Blocked);
        assert_eq!(decide(&s, &mk(|r| r.version = "1.2.4".into()), NOW), Decision::Download { urgent: false });
    }

    #[test]
    fn replay_watermark_boundaries() {
        let mut s = st("1.0.0", 0);
        s.last_signed_at = Some(NOW);
        assert_eq!(decide(&s, &mk(|r| r.signed_at = NOW - 1), NOW), Decision::Replayed);
        assert_eq!(decide(&s, &mk(|r| r.signed_at = NOW), NOW), Decision::Download { urgent: false });
        assert_eq!(decide(&s, &mk(|r| r.signed_at = NOW + 1), NOW), Decision::Download { urgent: false });
        // a replayed paused manifest is also a replay, not a pause
        assert_eq!(decide(&s, &mk(|r| { r.signed_at = NOW - 1; r.pause = true; }), NOW), Decision::Replayed);
    }

    #[test]
    fn block_also_beats_urgent() {
        let mut s = st("1.0.0", 0);
        s.blocked_up_to = Some("1.2.3".parse().unwrap());
        assert_eq!(decide(&s, &mk(|r| r.min_safe = "1.1.0".into()), NOW), Decision::Blocked);
    }
}
