//! Hotkey glue as pure functions: which combination is "ours", and how a Win32 error code reads.
//! The Win32 calls are in `os.rs`; the parsing and the conflict rules are in `shell::hotkey`.

use appcore::ports::ProbeResult;
use appcore::wire::HotkeySlot;
use shell::hotkey::{Hotkey, HotkeyConfig};

/// `ERROR_HOTKEY_ALREADY_REGISTERED` (winerror.h).
pub const ERROR_HOTKEY_ALREADY_REGISTERED: u32 = 1409;

/// How a failed `RegisterHotKey` reads for `HotkeyProbe`: 1409 = another program owns it.
pub fn probe_from_error(code: u32) -> ProbeResult {
    if code == ERROR_HOTKEY_ALREADY_REGISTERED {
        ProbeResult::InUse
    } else {
        ProbeResult::Os(code)
    }
}

/// The probe contract (`appcore::ports::HotkeyProbe`): the combination this app registered for `slot`
/// is FREE, because it is ours. `registered` is what the running service holds right now.
pub fn is_own_combo(registered: &HotkeyConfig, slot: HotkeySlot, hotkey: &Hotkey) -> bool {
    let held = match slot {
        HotkeySlot::Main => registered.main,
        HotkeySlot::Region => registered.region,
    };
    held.as_ref() == Some(hotkey)
}

/// How long to wait before restarting the hotkey service after it died. A thread that dies again
/// and again (a broken message loop) must not be restarted in a tight loop: the pause doubles
/// (1 s, 2 s, 4 s ... up to [`BACKOFF_MAX_SECS`]) while deaths follow within [`BACKOFF_RESET_SECS`]
/// of each other, and starts again at 0 after a quiet minute.
#[derive(Debug, Default)]
pub struct RestartBackoff {
    last_death: Option<u64>,
    streak: u32,
}

pub const BACKOFF_MAX_SECS: u64 = 60;
pub const BACKOFF_RESET_SECS: u64 = 60;

impl RestartBackoff {
    /// `now` in seconds (any monotonic-enough clock). Returns the pause before the restart.
    pub fn on_death(&mut self, now: u64) -> std::time::Duration {
        let quiet = self.last_death.is_none_or(|t| now.saturating_sub(t) > BACKOFF_RESET_SECS);
        self.streak = if quiet { 0 } else { self.streak.saturating_add(1) };
        self.last_death = Some(now);
        if self.streak == 0 {
            return std::time::Duration::ZERO;
        }
        std::time::Duration::from_secs((1u64 << (self.streak - 1).min(6)).min(BACKOFF_MAX_SECS))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shell::hotkey::parse;

    fn hk(s: &str) -> Hotkey {
        parse(s).expect("test hotkey parses")
    }

    #[test]
    fn error_1409_is_in_use_and_others_keep_their_code() {
        assert_eq!(probe_from_error(1409), ProbeResult::InUse);
        assert_eq!(probe_from_error(5), ProbeResult::Os(5));
        assert_eq!(probe_from_error(0), ProbeResult::Os(0));
    }

    #[test]
    fn our_own_combination_is_free_only_in_its_own_slot() {
        let cfg = HotkeyConfig { main: Some(hk("Ctrl+Shift+E")), region: Some(hk("Ctrl+Shift+R")) };
        assert!(is_own_combo(&cfg, HotkeySlot::Main, &hk("Ctrl+Shift+E")));
        assert!(is_own_combo(&cfg, HotkeySlot::Region, &hk("Ctrl+Shift+R")));
        // The region combination is not "ours" for the main slot: the settings screen must see the clash.
        assert!(!is_own_combo(&cfg, HotkeySlot::Main, &hk("Ctrl+Shift+R")));
        assert!(!is_own_combo(&cfg, HotkeySlot::Main, &hk("Ctrl+Shift+Q")));
    }

    #[test]
    fn nothing_is_ours_when_nothing_is_registered() {
        assert!(!is_own_combo(&HotkeyConfig::default(), HotkeySlot::Main, &hk("Ctrl+Shift+E")));
    }

    #[test]
    fn the_restart_pause_doubles_while_deaths_repeat_and_resets_after_a_quiet_minute() {
        let mut b = RestartBackoff::default();
        let secs = |d: std::time::Duration| d.as_secs();
        assert_eq!(secs(b.on_death(100)), 0); // first death: restart at once
        assert_eq!(secs(b.on_death(101)), 1);
        assert_eq!(secs(b.on_death(103)), 2);
        assert_eq!(secs(b.on_death(107)), 4);
        let mut t = 107;
        let mut last = 4;
        for _ in 0..10 {
            t += 30;
            last = secs(b.on_death(t));
        }
        assert_eq!(last, BACKOFF_MAX_SECS, "capped");
        assert_eq!(secs(b.on_death(t + BACKOFF_RESET_SECS + 1)), 0, "a quiet minute starts over");
    }
}
