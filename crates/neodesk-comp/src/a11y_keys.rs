// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native compositor keyboard accessibility filters (**Sticky Keys**, **Slow Keys**, **Bounce Keys**)
//! running directly in `neodesk-comp`'s Wayland keyboard pipeline with zero idle CPU overhead.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use smithay::backend::input::InputTime;

use crate::backend::later;
use crate::input_prefs::InputPreferences;

/// Standard Linux evdev modifier keycodes (before XKB's `+8` offset).
const EVDEV_MODIFIERS: &[u32] = &[
    29,  // KEY_LEFTCTRL
    42,  // KEY_LEFTSHIFT
    54,  // KEY_RIGHTSHIFT
    56,  // KEY_LEFTALT
    97,  // KEY_RIGHTCTRL
    100, // KEY_RIGHTALT
    125, // KEY_LEFTMETA
    126, // KEY_RIGHTMETA
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StickyState {
    /// Held down physically right now; will latch on release if no non-modifier key was pressed.
    Held { used_with_key: bool },
    /// Latched for the next non-modifier key (auto-released after that key releases).
    Latched,
    /// Double-tapped to lock until tapped a third time.
    Locked,
}

#[derive(Debug, Clone, Copy)]
struct PendingSlow {
    pressed_at: Instant,
    time: InputTime,
    delay: Duration,
}

/// Output of filtering one physical key transition through Sticky/Slow/Bounce Keys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyFilterResult {
    /// Keycode transitions `(xkb_keycode, pressed)` to forward immediately to XKB & clients.
    pub emit: Vec<(u32, bool)>,
    /// Optional delay after which the compositor should call [`KeyboardA11yFilter::poll_slow_keys`].
    pub arm_slow_timer: Option<Duration>,
}

/// Stateful keyboard accessibility filter owned by `NeoDeskComp`.
#[derive(Debug, Default)]
pub struct KeyboardA11yFilter {
    /// Last release instant per XKB keycode (for Bounce Keys).
    last_release: HashMap<u32, Instant>,
    /// Keycodes whose press was suppressed by Bounce Keys (so their matching release is suppressed too).
    bounce_suppressed: HashSet<u32>,
    /// Keycodes waiting for the Slow Keys hold interval before press is accepted.
    pending_slow: HashMap<u32, PendingSlow>,
    /// Active Sticky Keys state per modifier XKB keycode.
    sticky: HashMap<u32, StickyState>,
}

impl KeyboardA11yFilter {
    /// Whether `xkb_keycode` (`evdev + 8`) is one of the standard modifier keys.
    #[must_use]
    pub fn is_modifier_xkb(xkb_keycode: u32) -> bool {
        let evdev = xkb_keycode.saturating_sub(8);
        EVDEV_MODIFIERS.contains(&evdev)
    }

    /// Filter one physical key transition `(xkb_keycode, pressed)` at `now` (`time`).
    pub fn process(
        &mut self,
        xkb_keycode: u32,
        pressed: bool,
        now: Instant,
        time: InputTime,
        prefs: &InputPreferences,
    ) -> KeyFilterResult {
        if !prefs.bounce_keys && !prefs.slow_keys && !prefs.sticky_keys {
            return KeyFilterResult { emit: vec![(xkb_keycode, pressed)], arm_slow_timer: None };
        }

        // 1. Bounce Keys: suppress accidental rapid re-press after release.
        if prefs.bounce_keys {
            let min_gap = Duration::from_millis(u64::from(prefs.bounce_keys_delay_ms));
            if pressed {
                if self.last_release.get(&xkb_keycode).is_some_and(|t| now.saturating_duration_since(*t) < min_gap) {
                    self.bounce_suppressed.insert(xkb_keycode);
                    return KeyFilterResult { emit: Vec::new(), arm_slow_timer: None };
                }
            } else {
                if self.bounce_suppressed.remove(&xkb_keycode) {
                    return KeyFilterResult { emit: Vec::new(), arm_slow_timer: None };
                }
                self.last_release.insert(xkb_keycode, now);
            }
        }

        // 2. Slow Keys: require holding a key for `slow_keys_delay_ms` before accepting its press.
        if prefs.slow_keys {
            let delay = Duration::from_millis(u64::from(prefs.slow_keys_delay_ms));
            if pressed {
                self.pending_slow.insert(xkb_keycode, PendingSlow { pressed_at: now, time, delay });
                return KeyFilterResult { emit: Vec::new(), arm_slow_timer: Some(delay) };
            }
            if self.pending_slow.remove(&xkb_keycode).is_some() {
                // Released before the Slow Keys hold interval elapsed: discard silently.
                return KeyFilterResult { emit: Vec::new(), arm_slow_timer: None };
            }
        }

        // 3. Sticky Keys: latch single-tapped modifiers, double-tap to lock, auto-release after next key.
        let emit = self.apply_sticky(xkb_keycode, pressed, prefs.sticky_keys);
        KeyFilterResult { emit, arm_slow_timer: None }
    }

    /// Release any Slow Keys presses whose hold duration has elapsed by `now`.
    /// Returns `(events_to_emit_with_time, next_timer_delay)`.
    pub fn poll_slow_keys(
        &mut self,
        now: Instant,
        prefs: &InputPreferences,
    ) -> (Vec<(u32, bool, InputTime)>, Option<Duration>) {
        if !prefs.slow_keys {
            self.pending_slow.clear();
            return (Vec::new(), None);
        }
        let mut ready: Vec<(u32, InputTime)> = Vec::new();
        let mut next_wait: Option<Duration> = None;
        self.pending_slow.retain(|&kc, pending| {
            let elapsed = now.saturating_duration_since(pending.pressed_at);
            if elapsed >= pending.delay {
                ready.push((kc, later(pending.time, elapsed)));
                false
            } else {
                let remaining = pending.delay.saturating_sub(elapsed);
                next_wait = Some(next_wait.map_or(remaining, |cur| cur.min(remaining)));
                true
            }
        });
        let mut out = Vec::new();
        for (kc, ts) in ready {
            for (emitted_kc, emitted_pressed) in self.apply_sticky(kc, true, prefs.sticky_keys) {
                out.push((emitted_kc, emitted_pressed, ts));
            }
        }
        (out, next_wait)
    }

    /// Release any latched/locked sticky modifiers and clear pending slow/bounce state
    /// (called when accessibility toggles are turned off or the session locks).
    pub fn reset(&mut self) -> Vec<(u32, bool)> {
        self.last_release.clear();
        self.bounce_suppressed.clear();
        self.pending_slow.clear();
        let mut releases = Vec::new();
        for (kc, state) in self.sticky.drain() {
            if matches!(state, StickyState::Latched | StickyState::Locked) {
                releases.push((kc, false));
            }
        }
        releases
    }

    fn apply_sticky(&mut self, xkb_keycode: u32, pressed: bool, enabled: bool) -> Vec<(u32, bool)> {
        if !enabled {
            return vec![(xkb_keycode, pressed)];
        }
        if Self::is_modifier_xkb(xkb_keycode) {
            if pressed {
                match self.sticky.get(&xkb_keycode).copied() {
                    Some(StickyState::Latched) => {
                        // Second tap locks the modifier (already logically pressed in XKB).
                        self.sticky.insert(xkb_keycode, StickyState::Locked);
                        Vec::new()
                    }
                    Some(StickyState::Locked) => {
                        // Third tap unlocks and releases the modifier.
                        self.sticky.remove(&xkb_keycode);
                        vec![(xkb_keycode, false)]
                    }
                    Some(StickyState::Held { .. }) => Vec::new(),
                    None => {
                        self.sticky.insert(xkb_keycode, StickyState::Held { used_with_key: false });
                        vec![(xkb_keycode, true)]
                    }
                }
            } else {
                match self.sticky.get(&xkb_keycode).copied() {
                    Some(StickyState::Held { used_with_key: false }) => {
                        // Clean single tap without another key: latch and keep logically pressed.
                        self.sticky.insert(xkb_keycode, StickyState::Latched);
                        Vec::new()
                    }
                    Some(StickyState::Held { used_with_key: true }) => {
                        // Modifier was chorded physically with another key: release normally.
                        self.sticky.remove(&xkb_keycode);
                        vec![(xkb_keycode, false)]
                    }
                    Some(StickyState::Latched | StickyState::Locked) => Vec::new(),
                    None => vec![(xkb_keycode, false)],
                }
            }
        } else if pressed {
            for state in self.sticky.values_mut() {
                if let StickyState::Held { used_with_key } = state {
                    *used_with_key = true;
                }
            }
            vec![(xkb_keycode, true)]
        } else {
            // Normal key released: forward release, then unlatch all Latched (non-Locked) modifiers.
            let mut events = vec![(xkb_keycode, false)];
            let to_unlatch: Vec<u32> =
                self.sticky.iter().filter_map(|(&kc, &st)| (st == StickyState::Latched).then_some(kc)).collect();
            for kc in to_unlatch {
                self.sticky.remove(&kc);
                events.push((kc, false));
            }
            events
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const XKB_LSHIFT: u32 = 42 + 8;
    const XKB_KEY_A: u32 = 30 + 8;

    fn ms(time: u32) -> InputTime {
        InputTime::from_millis(time)
    }

    #[test]
    fn bounce_keys_suppresses_rapid_repress_and_accepts_deliberate_tap() {
        let mut filter = KeyboardA11yFilter::default();
        let prefs = InputPreferences { bounce_keys: true, bounce_keys_delay_ms: 250, ..InputPreferences::default() };
        let t0 = Instant::now();

        assert_eq!(filter.process(XKB_KEY_A, true, t0, ms(0), &prefs).emit, vec![(XKB_KEY_A, true)]);
        assert_eq!(
            filter.process(XKB_KEY_A, false, t0 + Duration::from_millis(40), ms(40), &prefs).emit,
            vec![(XKB_KEY_A, false)]
        );
        // Accidental bounce 80 ms after release is dropped (both press and matching release).
        assert_eq!(filter.process(XKB_KEY_A, true, t0 + Duration::from_millis(120), ms(120), &prefs).emit, Vec::new());
        assert_eq!(filter.process(XKB_KEY_A, false, t0 + Duration::from_millis(150), ms(150), &prefs).emit, Vec::new());
        // Deliberate re-press 300 ms after release passes through.
        assert_eq!(
            filter.process(XKB_KEY_A, true, t0 + Duration::from_millis(340), ms(340), &prefs).emit,
            vec![(XKB_KEY_A, true)]
        );
    }

    #[test]
    fn slow_keys_discards_brief_tap_and_accepts_held_key() {
        let mut filter = KeyboardA11yFilter::default();
        let prefs = InputPreferences { slow_keys: true, slow_keys_delay_ms: 300, ..InputPreferences::default() };
        let t0 = Instant::now();

        let res = filter.process(XKB_KEY_A, true, t0, ms(10), &prefs);
        assert_eq!(res.emit, Vec::new());
        assert_eq!(res.arm_slow_timer, Some(Duration::from_millis(300)));
        // Brief tap released at 100 ms is silently discarded.
        assert_eq!(filter.process(XKB_KEY_A, false, t0 + Duration::from_millis(100), ms(110), &prefs).emit, Vec::new());
        let (emitted, next) = filter.poll_slow_keys(t0 + Duration::from_millis(400), &prefs);
        assert_eq!(emitted, Vec::new());
        assert!(next.is_none());

        // Held key fires cleanly after 300 ms and releases normally afterwards.
        let t1 = t0 + Duration::from_millis(500);
        let _ = filter.process(XKB_KEY_A, true, t1, ms(500), &prefs);
        let (early, remaining) = filter.poll_slow_keys(t1 + Duration::from_millis(100), &prefs);
        assert_eq!(early, Vec::new());
        assert_eq!(remaining, Some(Duration::from_millis(200)));
        let (accepted, next2) = filter.poll_slow_keys(t1 + Duration::from_millis(305), &prefs);
        assert_eq!(accepted, vec![(XKB_KEY_A, true, ms(805))]);
        assert!(next2.is_none());
        assert_eq!(
            filter.process(XKB_KEY_A, false, t1 + Duration::from_millis(360), ms(860), &prefs).emit,
            vec![(XKB_KEY_A, false)]
        );
    }

    #[test]
    fn sticky_keys_latches_single_tap_locks_double_tap_and_releases_on_third() {
        let mut filter = KeyboardA11yFilter::default();
        let prefs = InputPreferences { sticky_keys: true, ..InputPreferences::default() };
        let t0 = Instant::now();

        // Single tap Shift: press forwarded, release suppressed (latched).
        assert_eq!(filter.process(XKB_LSHIFT, true, t0, ms(0), &prefs).emit, vec![(XKB_LSHIFT, true)]);
        assert_eq!(filter.process(XKB_LSHIFT, false, t0, ms(10), &prefs).emit, Vec::new());
        // Next key 'a' sees Shift held, then automatically releases Shift after 'a' releases.
        assert_eq!(filter.process(XKB_KEY_A, true, t0, ms(20), &prefs).emit, vec![(XKB_KEY_A, true)]);
        assert_eq!(
            filter.process(XKB_KEY_A, false, t0, ms(30), &prefs).emit,
            vec![(XKB_KEY_A, false), (XKB_LSHIFT, false)]
        );

        // Double tap Shift locks it across multiple keys until a 3rd tap unlocks it.
        assert_eq!(filter.process(XKB_LSHIFT, true, t0, ms(40), &prefs).emit, vec![(XKB_LSHIFT, true)]);
        assert_eq!(filter.process(XKB_LSHIFT, false, t0, ms(50), &prefs).emit, Vec::new());
        assert_eq!(filter.process(XKB_LSHIFT, true, t0, ms(60), &prefs).emit, Vec::new());
        assert_eq!(filter.process(XKB_LSHIFT, false, t0, ms(70), &prefs).emit, Vec::new());
        assert_eq!(filter.process(XKB_KEY_A, true, t0, ms(80), &prefs).emit, vec![(XKB_KEY_A, true)]);
        assert_eq!(filter.process(XKB_KEY_A, false, t0, ms(90), &prefs).emit, vec![(XKB_KEY_A, false)]);
        // Third tap releases locked Shift.
        assert_eq!(filter.process(XKB_LSHIFT, true, t0, ms(100), &prefs).emit, vec![(XKB_LSHIFT, false)]);
    }
}
