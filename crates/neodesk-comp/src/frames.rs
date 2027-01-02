// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! What a program hears after its picture was on the screen: its frame callbacks, and that its next picture may follow.
//!
//! A program can send its next picture early and ask the compositor to hold it back: until the one before was shown
//! (`wp_fifo_v1`, which is `VSync` in Vulkan programs), or until a certain time (`wp_commit_timing_v1`). Smithay keeps
//! such a commit in a queue of the client. Releasing its barrier is not enough: the queue has to be told to go on.

use std::collections::HashMap;
use std::time::Duration;

use smithay::desktop::utils::send_frames_surface_tree;
use smithay::desktop::{PopupManager, Window, WindowSurfaceType, find_popup_root_surface, layer_map_for_output};
use smithay::input::pointer::CursorImageStatus;
use smithay::output::{Output, PhysicalProperties, Subpixel};
use smithay::reexports::calloop::RegistrationToken;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::rustix::time::Timespec;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{Client, Resource};
use smithay::utils::{Clock, IsAlive, Monotonic, Time};
use smithay::wayland::commit_timing::{CommitTimerBarrierStateUserData, CommitTimerStateUserData, Timestamp};
use smithay::wayland::compositor::{
    CompositorHandler, TraversalAction, get_parent, with_states, with_surface_tree_downward,
};
use smithay::wayland::fifo::FifoBarrierCachedState;
use smithay::wayland::seat::WaylandFocus;

use crate::state::NeoDeskComp;

/// The timers set the pace, so every callback goes out.
const NO_THROTTLE: Option<Duration> = Some(Duration::ZERO);
/// Windows that nobody sees keep running, but slowly.
const UNSEEN_PACE: Duration = Duration::from_millis(120);
/// A picture for later is looked at this often, so that nothing stays behind when its window is gone.
const LATER: Duration = Duration::from_secs(1);

/// What tells the programs about the next frame when no screen does.
#[derive(Default)]
pub struct FrameTimers {
    /// When each screen last told its programs about a frame, by the clock that programs read too.
    told: HashMap<String, Duration>,
    /// Screens with nothing new to show: they tell their programs at the time of their next refresh.
    quiet: HashMap<String, RegistrationToken>,
    /// Runs while a window that nobody sees may wait for a frame.
    unseen: Option<RegistrationToken>,
}

/// The time on the clock that Wayland programs share with the compositor (`CLOCK_MONOTONIC`).
fn now() -> Duration {
    Clock::<Monotonic>::new().now().into()
}

/// `at` as a time on that clock. `None` for a time that no clock can show.
fn time_of(at: Timestamp) -> Option<Duration> {
    const NANOS_IN_A_SECOND: u32 = 1_000_000_000;
    let Timespec { tv_sec, tv_nsec } = Time::<Monotonic>::from(at).into();
    let nanos = u32::try_from(tv_nsec).ok().filter(|nanos| *nanos < NANOS_IN_A_SECOND)?;
    Some(Duration::new(u64::try_from(tv_sec).ok()?, nanos))
}

/// How long it is until the next refresh of a screen that shows a new picture every `refresh`, `since` after one.
fn until_next_refresh(since: Duration, refresh: Duration) -> Duration {
    let into = since.as_nanos() % refresh.as_nanos().max(1);
    refresh.saturating_sub(Duration::from_nanos(u64::try_from(into).unwrap_or(0)))
}

/// When to take a picture that must not be on the screen before `due`: right after the last refresh before that time.
/// Earlier and it is shown one refresh too early, later and it misses its own.
fn take_at(due: Duration, told: Duration, refresh: Duration) -> Duration {
    /// This part of a refresh later even slow hardware has said that it was.
    const SETTLED: u32 = 16;
    let Some(last) = due.saturating_sub(told).as_nanos().checked_sub(1) else { return told };
    let Some(whole) = last.checked_div(refresh.as_nanos()) else { return due };
    let before = u64::try_from(whole * refresh.as_nanos()).map_or(Duration::MAX, Duration::from_nanos);
    told.saturating_add(before).saturating_add(refresh / SETTLED)
}

/// The time between two pictures of `output`.
fn refresh_of(output: &Output) -> Duration {
    const MILLIHERTZ: f64 = 1_000.0;
    output
        .current_mode()
        .filter(|mode| mode.refresh > 0)
        .map_or(crate::FRAME_INTERVAL, |mode| Duration::from_secs_f64(MILLIHERTZ / f64::from(mode.refresh)))
}

/// The programs whose next picture may be taken now.
struct Waiting {
    programs: Vec<Client>,
    /// When a picture that is taken now will be on the screen.
    shown: Timestamp,
}

impl Waiting {
    fn new(shown: Duration) -> Self {
        Self { programs: Vec::new(), shown: Time::<Monotonic>::from(shown).into() }
    }

    /// Let go of what holds back the next picture of `root`, of everything in it, and of its menus.
    fn release(&mut self, root: &WlSurface) {
        self.release_tree(root);
        for (popup, _) in PopupManager::popups_for_surface(root) {
            self.release_tree(popup.wl_surface());
        }
    }

    fn release_tree(&mut self, root: &WlSurface) {
        with_surface_tree_downward(
            root,
            (),
            |_, _, ()| TraversalAction::DoChildren(()),
            |surface, states, ()| {
                let barrier = states.cached_state.get::<FifoBarrierCachedState>().current().barrier.take();
                if let Some(barrier) = &barrier {
                    barrier.signal();
                }
                let timed = states.data_map.get::<CommitTimerBarrierStateUserData>();
                let due = timed.and_then(|held| held.lock().ok()).is_some_and(|mut held| held.signal_until(self.shown));
                if barrier.is_some() || due {
                    self.add(surface);
                }
            },
            |_, _, ()| true,
        );
    }

    fn add(&mut self, surface: &WlSurface) {
        if let Some(client) = surface.client()
            && !self.programs.iter().any(|known| known.id() == client.id())
        {
            self.programs.push(client);
        }
    }
}

impl NeoDeskComp {
    /// Tell everything on `output` that a frame was shown there.
    ///
    /// Only what belongs to `output` hears it, so that two screens with different refresh rates don't set each other's
    /// pace. A mirror stays silent: the screen that it shows already told them.
    pub fn send_output_frames(&mut self, output: &Output) {
        self.frame_is_coming(output);
        let (source, _, _) = self.render_target_for_output(output);
        if source != *output {
            return;
        }
        let told = now();
        self.frame_timers.told.insert(output.name(), told);
        let time = self.start_time.elapsed();
        let here = || Some(output.clone());
        let mut waiting = Waiting::new(told + self.until_a_new_picture_shows(output));
        for window in self.space.elements().filter(|window| self.is_seen_on(window, output)) {
            if let Some(surface) = window.wl_surface() {
                waiting.release(&surface);
            }
            window.send_frame(output, time, NO_THROTTLE, |_, _| here());
        }
        for layer in layer_map_for_output(output).layers() {
            waiting.release(layer.wl_surface());
            layer.send_frame(output, time, NO_THROTTLE, |_, _| here());
        }
        let geometry = self.space.output_geometry(output);
        let drag_picture = geometry.and_then(|geo| self.drag_picture_on(geo)).map(|(surface, _)| surface);
        let lock = self.lock_surfaces.get(&output.name()).map(smithay::wayland::session_lock::LockSurface::wl_surface);
        let cursor = match &self.cursor_status {
            CursorImageStatus::Surface(surface)
                if geometry.is_some_and(|geo| geo.to_f64().contains(self.pointer_location)) =>
            {
                Some(surface)
            }
            _ => None,
        };
        for surface in [drag_picture, lock, cursor].into_iter().flatten() {
            waiting.release(surface);
            send_frames_surface_tree(surface, output, time, NO_THROTTLE, |_, _| here());
        }
        self.take_next_pictures(waiting);
    }

    /// `output` had nothing new to show, so its hardware won't say when the next refresh is. Its programs hear of it at
    /// that time all the same: a program with `VSync` whose window is covered would otherwise run as fast as it can.
    pub(crate) fn send_output_frames_at_next_refresh(&mut self, output: &Output) {
        let name = output.name();
        if self.frame_timers.quiet.contains_key(&name) {
            return;
        }
        let refresh = refresh_of(output);
        let told = self.frame_timers.told.get(&name);
        let wait = told.map_or(refresh, |told| until_next_refresh(now().saturating_sub(*told), refresh));
        let output = output.clone();
        let timer = self.loop_handle.insert_source(Timer::from_duration(wait), move |_, &mut (), comp| {
            comp.frame_timers.quiet.remove(&output.name());
            comp.send_output_frames(&output);
            TimeoutAction::Drop
        });
        match timer {
            Ok(token) => {
                self.frame_timers.quiet.insert(name, token);
            }
            Err(err) => crate::log_line(&format!("no timer for the next refresh of {name}: {err}")),
        }
    }

    /// `output` shows a new picture, so the hardware says when that is done.
    pub(crate) fn frame_is_coming(&mut self, output: &Output) {
        if let Some(timer) = self.frame_timers.quiet.remove(&output.name()) {
            self.loop_handle.remove(timer);
        }
    }

    /// How long after one refresh of `output` the picture that is drawn next is on the screen.
    fn until_a_new_picture_shows(&self, output: &Output) -> Duration {
        if self.game_mode.vrr_active { Duration::ZERO } else { refresh_of(output) }
    }

    /// Whether `window` is on `output`, and not behind the lock screen.
    fn is_seen_on(&self, window: &Window, output: &Output) -> bool {
        !self.is_locked() && self.window_belongs_to_output(window, output)
    }

    /// The screen that shows `surface`, be it a window, a panel, or a part or a menu of one.
    pub(crate) fn output_with(&self, surface: &WlSurface) -> Option<&Output> {
        let mut root = surface.clone();
        while let Some(parent) = get_parent(&root) {
            root = parent;
        }
        if let Some(owner) = self.popups.find_popup(&root).and_then(|popup| find_popup_root_surface(&popup).ok()) {
            root = owner;
        }
        let window = self.windows.iter().find(|managed| managed.window.wl_surface().is_some_and(|own| *own == root));
        self.outputs
            .iter()
            .find(|output| match window {
                Some(managed) => self.window_belongs_to_output(&managed.window, output),
                None => layer_map_for_output(output).layer_for_surface(&root, WindowSurfaceType::TOPLEVEL).is_some(),
            })
            .or_else(|| self.outputs.first())
    }

    /// The time between two pictures of the screen that shows `surface`.
    pub(crate) fn refresh_with(&self, surface: &WlSurface) -> Duration {
        self.output_with(surface).map_or(crate::FRAME_INTERVAL, refresh_of)
    }

    /// The windows that no lit screen shows: minimized, on another workspace, locked away, or all screens are off.
    fn unseen_windows(&self) -> impl Iterator<Item = &Window> {
        let unmanaged =
            self.space.elements().filter(|window| !self.windows.iter().any(|managed| managed.window == **window));
        self.windows.iter().map(|managed| &managed.window).chain(unmanaged).filter(|window| {
            !self
                .outputs
                .iter()
                .filter(|output| !self.protocols.is_output_powered_off(&output.name()))
                .any(|output| self.is_seen_on(window, output))
        })
    }

    /// Something changed. No screen will tell the windows that nobody sees about a frame, so a timer does: a program
    /// that waits for one must not stop, be it a player with its music or a game that waits for other players.
    pub(crate) fn watch_unseen_windows(&mut self) {
        if self.frame_timers.unseen.is_some() || self.unseen_windows().next().is_none() {
            return;
        }
        let timer = self.loop_handle.insert_source(Timer::from_duration(UNSEEN_PACE), |_, &mut (), comp| {
            comp.frame_timers.unseen = None;
            comp.send_unseen_frames();
            TimeoutAction::Drop
        });
        match timer {
            Ok(token) => self.frame_timers.unseen = Some(token),
            Err(err) => crate::log_line(&format!("no timer for the windows that nobody sees: {err}")),
        }
    }

    fn send_unseen_frames(&mut self) {
        let nowhere = Output::new(
            "nowhere".to_owned(),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: String::new(),
                model: String::new(),
                serial_number: String::new(),
            },
        );
        let time = self.start_time.elapsed();
        let mut waiting = Waiting::new(now());
        for window in self.unseen_windows() {
            if let Some(surface) = window.wl_surface() {
                waiting.release(&surface);
            }
            window.send_frame(&nowhere, time, NO_THROTTLE, |_, _| Some(nowhere.clone()));
        }
        self.take_next_pictures(waiting);
    }

    /// Take the pictures that the programs in `waiting` sent already. Each one is a commit, which asks for a new frame.
    fn take_next_pictures(&mut self, waiting: Waiting) {
        let display = self.display_handle.clone();
        for client in waiting.programs {
            self.client_compositor_state(&client).blocker_cleared(self, &display);
        }
    }

    /// A picture that is for a certain time is taken in time for it, also when nothing else happens on the screen.
    pub(crate) fn wake_for_timed_picture(&self, surface: &WlSurface) {
        let at = with_states(surface, |states| {
            states.data_map.get::<CommitTimerStateUserData>().and_then(|timer| timer.borrow().timestamp)
        });
        let Some(at) = at else { return };
        // A time that no clock can show is not waited for.
        let due = time_of(at).unwrap_or_default();
        let take = self.output_with(surface).map_or(due, |output| {
            let told = self.frame_timers.told.get(&output.name()).copied().unwrap_or_default();
            take_at(due, told, self.until_a_new_picture_shows(output))
        });
        let surface = surface.clone();
        let timer = Timer::from_duration(take.saturating_sub(now()).min(LATER));
        let timer = self.loop_handle.insert_source(timer, move |_, &mut (), comp| {
            if !surface.alive() {
                return TimeoutAction::Drop;
            }
            let left = take.saturating_sub(now());
            if !left.is_zero() {
                return TimeoutAction::ToDuration(left.min(LATER));
            }
            let waited = with_states(&surface, |states| {
                let held = states.data_map.get::<CommitTimerBarrierStateUserData>();
                held.and_then(|held| held.lock().ok()).is_some_and(|mut held| held.signal_until(at))
            });
            if waited {
                let mut waiting = Waiting::new(due);
                waiting.add(&surface);
                comp.take_next_pictures(waiting);
            }
            TimeoutAction::Drop
        });
        if let Err(err) = timer {
            crate::log_line(&format!("no timer for a picture with a time: {err}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn ms(millis: u64) -> Duration {
        Duration::from_millis(millis)
    }

    #[test]
    fn the_next_refresh_follows_the_rhythm_of_the_screen() {
        for (since, wait) in [(0, 10), (3, 7), (9, 1), (10, 10), (1_234, 6)] {
            assert_eq!(until_next_refresh(ms(since), ms(10)), ms(wait), "{since}");
        }
        assert_eq!(until_next_refresh(ms(5), Duration::ZERO), Duration::ZERO);
    }

    #[test]
    fn a_picture_for_a_certain_time_is_taken_after_the_refresh_before_it() {
        // The screen shows a picture at 100, 116, 132, 148. What is for 132 is taken after 116, and so is what is for a
        // moment before that.
        for (due, taken) in [(132, 117), (131, 117), (117, 117), (116, 101), (101, 101), (148, 133)] {
            assert_eq!(take_at(ms(due), ms(100), ms(16)), ms(taken), "{due}");
        }
        assert_eq!(take_at(ms(40), ms(100), ms(16)), ms(100), "what is late is taken at once");
        assert_eq!(take_at(ms(140), ms(100), Duration::ZERO), ms(140), "a screen that waits for the picture");
        assert!(take_at(Duration::MAX, ms(100), ms(16)) > Duration::from_secs(1 << 32), "no time is too far away");
    }

    #[test]
    fn a_time_that_no_clock_shows_is_no_time() {
        let at = |tv_sec, tv_nsec| time_of(Time::<Monotonic>::from(Timespec { tv_sec, tv_nsec }).into());
        assert_eq!(at(3, 5), Some(Duration::new(3, 5)));
        assert_eq!([at(-1, 0), at(-1, 4_000_000_000), at(3, 1_000_000_000), at(3, -1)], [None; 4]);
    }
}
