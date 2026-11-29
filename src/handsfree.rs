//! Hands-free dictation: double-tap the dictation key (fn, or Ctrl+Win on Windows) to talk
//! without holding it. The Swift helper mirrors these numbers in `FunctionKeyWatcher`.

/// A press shorter than the hold delay is a tap.
pub const TAP_MS: u64 = 200;
/// The second tap must start this soon after the first one ended.
pub const DOUBLE_TAP_MS: u64 = 350;
/// Hands-free dictation finishes by itself after 5 minutes, like recordings.
pub const LIMIT_MS: u32 = 5 * 60 * 1000;

/// Remembers the last quick tap of the dictation key.
#[derive(Debug, Default)]
pub struct Taps {
    last_tap: Option<u64>,
}

impl Taps {
    /// The key went down at `now`; true when this is the second press of a double tap.
    pub fn pressed(&mut self, now: u64) -> bool {
        self.last_tap
            .take()
            .is_some_and(|tap| now.saturating_sub(tap) <= DOUBLE_TAP_MS)
    }

    /// The key came up at `now` after going down at `down_at`; `clean` means no other key
    /// was pressed with it. Only a quick, clean tap can start a double tap.
    pub fn released(&mut self, down_at: u64, now: u64, clean: bool) {
        self.last_tap = (clean && now.saturating_sub(down_at) < TAP_MS).then_some(now);
    }
}

#[cfg(test)]
mod tests {
    use super::{DOUBLE_TAP_MS, TAP_MS, Taps};

    #[test]
    fn two_quick_taps_start_hands_free() {
        let mut taps = Taps::default();
        assert!(!taps.pressed(1000), "the first press is an ordinary one");
        taps.released(1000, 1080, true);
        assert!(taps.pressed(1080 + DOUBLE_TAP_MS));
        assert!(!taps.pressed(1500), "a third press starts over");
    }

    #[test]
    fn slow_holds_combos_and_late_taps_do_not() {
        let mut taps = Taps::default();
        taps.released(0, TAP_MS, true);
        assert!(!taps.pressed(TAP_MS + 50), "a hold, not a tap");
        taps.released(0, 50, false);
        assert!(!taps.pressed(100), "fn+arrow isn't a tap");
        taps.released(0, 50, true);
        assert!(!taps.pressed(50 + DOUBLE_TAP_MS + 1), "too slow");
    }
}
