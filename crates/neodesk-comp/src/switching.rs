// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Switching windows with a held modifier (`Alt+Tab`).
//!
//! The compositor does the switching itself: the first `Tab` picks the window used before this one, each further
//! `Tab` the next, and letting go of `Alt` switches to it. So it works however quickly the keys are pressed, and
//! while the shell is busy or not running. The shell only draws it: it is told what is picked
//! ([`Event::WindowSwitching`]) and shows the window switcher when the keys are held a moment.
//!
//! Only the window switcher knows what an arrow key, a typed letter or a click does in it. The first of them that
//! comes while its overlay has the keyboard hands the switching over: from then on every key, `Tab` and letting go
//! of `Alt` too, goes to the overlay, in the order they are pressed, and the overlay goes on from the window picked
//! here ([`NeoDeskComp::window_switching`]). Letting go of `Alt` makes it switch to its window and close, or say that
//! it stays because something is typed in it ([`NeoDeskComp::switcher_stays`]). Keys pressed until then wait: they are
//! for that window, for the next `Alt+Tab`, or for the switcher after all.

use std::time::{Duration, Instant};

use neodesk_core::compositor::neodesk::{Event, WindowSwitching};
use neodesk_core::compositor::{is_hidden_away, is_minimised};
use neodesk_core::shortcuts::Modifiers;
use smithay::backend::input::{InputTime, KeyState};
use smithay::desktop::{WindowSurfaceType, layer_map_for_output};
use smithay::input::keyboard::Keycode;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::SERIAL_COUNTER;

use crate::handlers::KeyboardFocusTarget;
use crate::state::NeoDeskComp;

/// The window switcher's layer surface (`neodesk-shell`).
const SWITCHER_LAYER_NAMESPACE: &str = "window-switcher";

/// Layer surfaces that stay until they are answered or done: the administrator prompt, questions such as the one for
/// a network's password, and the installer.
const STAYING_LAYER_NAMESPACES: [&str; 3] = ["neodesk-polkit", "neodesk-prompt", "neodesk-installer"];

/// Keys wait for the window switcher to choose this long at most.
const SWITCHER_CHOOSES_WITHIN: Duration = Duration::from_secs(1);
/// How often it is looked at whether it has.
const HAS_CHOSEN_TICK: Duration = Duration::from_millis(4);

/// The windows being switched through, and the one picked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Switching {
    /// Window handles, most recently used first; never empty.
    windows: Vec<String>,
    /// Index into `windows`.
    selected: usize,
    /// Letting go of one of these keys switches to the picked window.
    held: Modifiers,
    /// The window switcher goes on from the picked window by itself.
    handed_over: bool,
    let_go: LetGo,
}

/// Whether the keys that keep the switching going were let go in the window switcher, and what it does then.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LetGo {
    /// They are held.
    No,
    /// They were let go. It has yet to switch to its window, or to say that it stays.
    Unanswered,
    /// They were let go, and it stays open.
    Stays,
}

/// A key that waits for the window switcher: which, down or up, and when it was pressed.
pub type WaitingKey = (Keycode, KeyState, InputTime);

impl Switching {
    /// Start with the window used before the `active` one, or `back` from it with the one not used for longest.
    /// `None`: there are no windows.
    fn start(windows: Vec<String>, active: Option<&str>, back: bool, held: Modifiers) -> Option<Self> {
        let last = windows.len().checked_sub(1)?;
        // Without an active window (an empty workspace) the most recently used one is already another window.
        let first_other = usize::from(active == Some(windows[0].as_str()));
        let selected = if back { last } else { first_other.min(last) };
        Some(Self { windows, selected, held, handed_over: false, let_go: LetGo::No })
    }

    /// Pick the next window (the one before it when `back`), around the ends; windows that are no longer `open`
    /// are left out. `false`: none is left.
    fn step(&mut self, open: &[String], back: bool) -> bool {
        let gone_before = self.windows[..self.selected].iter().filter(|w| !open.contains(w)).count();
        let selected_gone = !open.contains(&self.windows[self.selected]);
        self.windows.retain(|w| open.contains(w));
        let count = self.windows.len();
        if count == 0 {
            return false;
        }
        let at = self.selected - gone_before;
        self.selected = match (back, selected_gone) {
            (true, _) => (at + count - 1) % count,
            (false, false) => (at + 1) % count,
            (false, true) => at % count, // the next one has moved into its place
        };
        true
    }

    fn selected(&self) -> &str {
        &self.windows[self.selected]
    }

    /// Whether one of the keys that keep it going was let go, `modifiers` being the ones still down.
    pub(crate) fn is_let_go(&self, modifiers: Modifiers) -> bool {
        !modifiers.contains(self.held)
    }
}

impl NeoDeskComp {
    /// Pick the next window to switch to (or the one before it), starting to switch if that is not going on;
    /// letting go of `held` switches to it. With nothing held it switches at once. While a prompt waits for an answer
    /// there is no switching.
    pub fn switch_windows(&mut self, back: bool, held: Modifiers) {
        if self.staying_layer().is_some() {
            self.cancel_window_switching();
            return;
        }
        let open: Vec<String> = self
            .wire_windows()
            .into_iter()
            .map(neodesk_core::compositor::Window::from)
            .filter(|w| !is_minimised(w) && !is_hidden_away(w)) // as the switcher shows them
            .map(|w| w.address)
            .collect();
        self.switching = match self.switching.take() {
            Some(mut switching) => switching.step(&open, back).then_some(switching),
            None => Switching::start(open, self.focused_window_address().as_deref(), back, held),
        };
        if held.is_empty() {
            self.finish_window_switching();
        } else {
            let address = self.switching.as_ref().map(|s| s.selected().to_owned());
            self.emit_event(&Event::WindowSwitching { address });
        }
    }

    /// Switch to the picked window.
    pub fn finish_window_switching(&mut self) {
        let Some(switching) = self.switching.take() else { return };
        self.emit_event(&Event::WindowSwitching { address: None });
        if let Some(prompt) = self.staying_layer() {
            // It came up meanwhile.
            if let Some(keyboard) = self.seat.get_keyboard() {
                keyboard.set_focus(self, Some(KeyboardFocusTarget::Wayland(prompt)), SERIAL_COUNTER.next_serial());
            }
        } else if !self.focus_window_by_address(switching.selected()) {
            self.focus_top_on_active_workspace(); // it closed meanwhile
        }
    }

    /// Stop switching; the active window stays.
    pub fn cancel_window_switching(&mut self) {
        if self.switching.take().is_some() {
            self.emit_event(&Event::WindowSwitching { address: None });
        }
    }

    /// How far the switching is, for the window switcher. `None`: it is over.
    #[must_use]
    pub fn window_switching(&self) -> Option<WindowSwitching> {
        self.switching.as_ref().map(|s| WindowSwitching {
            address: s.selected().to_owned(),
            handed_over: s.handed_over,
            held: s.held.tokens().into_iter().map(str::to_owned).collect(),
        })
    }

    /// The window switcher, if it has taken over, has switched to a window.
    pub(crate) fn switcher_has_chosen(&mut self) {
        self.switching.take_if(|s| s.handed_over);
    }

    /// The window switcher, which has taken over, gets a key; `modifiers` are down after it.
    pub(crate) fn key_reaches_the_switcher(&mut self, key_state: KeyState, modifiers: Modifiers) {
        let Some(switching) = &mut self.switching else { return };
        if !switching.is_let_go(modifiers) {
            switching.let_go = LetGo::No;
        } else if key_state == KeyState::Released && switching.let_go == LetGo::No {
            switching.let_go = LetGo::Unanswered;
        }
    }

    /// The window switcher stays open though the held key was let go.
    pub(crate) fn switcher_stays(&mut self) {
        if let Some(switching) = self.switching.as_mut().filter(|s| s.let_go == LetGo::Unanswered) {
            switching.let_go = LetGo::Stays;
        }
    }

    fn is_switcher_choosing(&mut self) -> bool {
        self.switching.as_ref().is_some_and(|s| s.let_go == LetGo::Unanswered) && self.switcher_goes_on()
    }

    /// Whether a key has to wait until the window switcher has switched to its window (that window gets it then) or says
    /// that it stays. From the first one pressed on, all of them wait: a Shift key that is let go counts for the letter
    /// before it.
    pub(crate) fn key_waits(&mut self, (keycode, key_state, time): WaitingKey) -> bool {
        let goes_first = self.waiting_keys.is_empty();
        if goes_first && (key_state == KeyState::Released || !self.is_switcher_choosing()) {
            return false;
        }
        if goes_first {
            let until = Instant::now() + SWITCHER_CHOOSES_WITHIN;
            let look = Timer::from_duration(HAS_CHOSEN_TICK);
            let looks = self.loop_handle.insert_source(look, move |_, &mut (), comp| {
                if comp.is_switcher_choosing() && Instant::now() < until {
                    return TimeoutAction::ToDuration(HAS_CHOSEN_TICK);
                }
                comp.go_on_with_waiting_keys();
                TimeoutAction::Drop
            });
            if looks.is_err() {
                return false;
            }
        }
        self.waiting_keys.push((keycode, key_state, time));
        true
    }

    fn go_on_with_waiting_keys(&mut self) {
        self.switcher_stays(); // if it has not answered by now, it gets them after all
        for (keycode, key_state, time) in std::mem::take(&mut self.waiting_keys) {
            self.dispatch_keyboard_key_raw(keycode, key_state, time, false, |_| {});
        }
    }

    /// A key or a click only the window switcher knows what to do with: it goes on from the picked window.
    pub(crate) fn hand_over_window_switching(&mut self) {
        if let Some(switching) = &mut self.switching {
            switching.handed_over = true;
        }
    }

    /// Whether the window switcher has taken over and still goes on: until it has the keyboard no longer (a window was
    /// chosen, or it was closed). Letting go of `Alt` does not end it here: the switcher may only then get to the keys
    /// pressed before that, and ask where to go on from.
    pub(crate) fn switcher_goes_on(&mut self) -> bool {
        let goes_on = self.switching.as_ref().is_some_and(|s| s.handed_over) && self.switcher_has_keyboard();
        self.switching.take_if(|s| s.handed_over && !goes_on);
        goes_on
    }

    /// Whether the window switcher has the keyboard.
    pub(crate) fn switcher_has_keyboard(&self) -> bool {
        let focus = self.seat.get_keyboard().and_then(|k| k.current_focus());
        matches!(focus, Some(KeyboardFocusTarget::Wayland(surface)) if self.is_window_switcher(&surface))
    }

    /// Whether `surface` is the window switcher's overlay.
    pub(crate) fn is_window_switcher(&self, surface: &WlSurface) -> bool {
        self.is_layer_named(surface, &[SWITCHER_LAYER_NAMESPACE])
    }

    /// The part of the desktop that has the keyboard to itself, if it is one that stays until it is answered.
    fn staying_layer(&self) -> Option<WlSurface> {
        crate::backend::topmost_exclusive_layer(self)
            .filter(|surface| self.is_layer_named(surface, &STAYING_LAYER_NAMESPACES))
    }

    fn is_layer_named(&self, surface: &WlSurface, names: &[&str]) -> bool {
        self.outputs.iter().any(|output| {
            layer_map_for_output(output)
                .layer_for_surface(surface, WindowSurfaceType::TOPLEVEL)
                .is_some_and(|layer| names.contains(&layer.namespace()))
        })
    }

    /// Take the keyboard from everyone while the keys that switch windows are let go: the app left behind must not
    /// get a lone press and release of `Alt`, which opens the menu bar in many, nor the next one half of it.
    pub(crate) fn drop_keyboard_focus(&mut self) {
        if let Some(keyboard) = self.seat.get_keyboard() {
            keyboard.set_focus(self, None, SERIAL_COUNTER.next_serial());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| (*n).to_owned()).collect()
    }

    fn started(windows: &[&str], active: Option<&str>, back: bool) -> Option<String> {
        Switching::start(names(windows), active, back, Modifiers::ALT).map(|s| s.selected().to_owned())
    }

    #[test]
    fn starts_with_the_window_used_before() {
        assert_eq!(started(&["a", "b", "c"], Some("a"), false).as_deref(), Some("b"));
        assert_eq!(started(&["a", "b", "c"], Some("a"), true).as_deref(), Some("c"));
        assert_eq!(started(&["a"], Some("a"), false).as_deref(), Some("a"));
        assert_eq!(started(&[], None, false), None);
    }

    #[test]
    fn an_empty_workspace_starts_with_the_window_used_last() {
        assert_eq!(started(&["a", "b"], None, false).as_deref(), Some("a"));
        assert_eq!(started(&["a", "b"], None, true).as_deref(), Some("b"));
    }

    #[test]
    fn steps_go_around_both_ends() {
        let open = names(&["a", "b", "c"]);
        let mut switching = Switching::start(open.clone(), Some("a"), false, Modifiers::ALT).expect("windows");
        let mut seen = vec![switching.selected().to_owned()];
        for back in [false, false, false, true, true] {
            assert!(switching.step(&open, back));
            seen.push(switching.selected().to_owned());
        }
        assert_eq!(seen, ["b", "c", "a", "b", "a", "c"]);
    }

    #[test]
    fn windows_that_closed_are_left_out() {
        let all = names(&["a", "b", "c", "d"]);
        let start = || {
            let mut s = Switching::start(all.clone(), Some("a"), false, Modifiers::ALT).expect("windows");
            assert!(s.step(&all, false)); // c
            s
        };
        for (open, back, picked) in [
            (["a", "c", "d"].as_slice(), false, "d"), // one before the picked one closed
            (&["a", "c", "d"], true, "a"),
            (&["a", "b", "d"], false, "d"), // the picked one closed
            (&["a", "b", "d"], true, "b"),
            (&["a", "b"], false, "a"),
        ] {
            let mut switching = start();
            assert!(switching.step(&names(open), back));
            assert_eq!(switching.selected(), picked, "{open:?} back {back}");
        }
        assert!(!start().step(&[], false));
    }

    #[test]
    fn letting_go_of_the_held_key_ends_it() {
        let switching = Switching::start(names(&["a"]), None, false, Modifiers::ALT).expect("a window");
        assert!(!switching.is_let_go(Modifiers::ALT));
        assert!(!switching.is_let_go(Modifiers::ALT | Modifiers::SHIFT));
        assert!(switching.is_let_go(Modifiers::SHIFT));
        assert!(switching.is_let_go(Modifiers::NONE));
    }
}
