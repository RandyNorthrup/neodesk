// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The pictures of a program that draws faster than the screen can show them, and when a picture counts.
//!
//! A game without `VSync` sends thousands of pictures a second, and sixty of them are seen. While a frame is on its way
//! to the screen, only the newest picture matters, so it is held: its commit has been applied, but nothing was done with
//! it yet. The next one replaces it, and the program has the buffer back at once, without an event for every picture.
//! When the frame has arrived, the newest picture is taken, or as soon as the graphics card has finished it.
//!
//! Until a picture is finished, the one before it stays, on every screen as well as in screenshots and recordings. A
//! picture that isn't held waits for that in Smithay's queue of commits.

use std::cell::{RefCell, RefMut};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;

use smithay::backend::renderer::buffer_dimensions;
use smithay::backend::renderer::utils::RendererSurfaceStateUserData;
use smithay::output::Output;
use smithay::reexports::wayland_server::Resource;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::IsAlive;
use smithay::wayland::commit_timing::CommitTimerStateUserData;
use smithay::wayland::compositor::{
    BufferAssignment, CompositorHandler, SurfaceAttributes, SurfaceData, add_blocker, get_children, with_states,
};
use smithay::wayland::drm_syncobj::{DrmSyncPoint, DrmSyncPointBlocker, DrmSyncobjCachedState};
use smithay::wayland::fifo::FifoCachedState;
use smithay::wayland::seat::WaylandFocus;
use smithay::wayland::shell::xdg::SurfaceCachedState;

use crate::state::NeoDeskComp;

/// So many pictures for one frame: the program doesn't wait for the screen.
const FAST: u32 = 2;
/// The graphics card may have so many unfinished pictures of a window when the next one comes. With that it never rests,
/// and the newest picture is never far from finished.
const AHEAD: usize = 2;
/// Pictures are held when the graphics card finishes them within this part of a refresh. With slower ones the newest is
/// often not ready in time, while the one before it is, and there are too few of them for an event each to matter.
const QUICK: u32 = 32;

/// The frames that one screen was given.
#[derive(Debug, Default)]
struct Frames {
    /// The last one isn't on the screen yet.
    under_way: AtomicBool,
    number: AtomicU64,
}

/// `output` was given a frame, or the last one has arrived.
pub(crate) fn frame_under_way(output: &Output, under_way: bool) {
    let frames = output.user_data().get_or_insert_threadsafe(Frames::default);
    if under_way && !frames.under_way.swap(under_way, Ordering::Relaxed) {
        frames.number.fetch_add(1, Ordering::Relaxed);
    }
    frames.under_way.store(under_way, Ordering::Relaxed);
}

/// The number of the frame that is on its way to `output`.
fn frame_on_its_way(output: &Output) -> Option<u64> {
    let frames = output.user_data().get::<Frames>()?;
    frames.under_way.load(Ordering::Relaxed).then(|| frames.number.load(Ordering::Relaxed))
}

/// How the pictures of one window come.
#[derive(Debug, Default)]
struct Pace {
    /// The frame that was under way when the last one came, and how many came while it was.
    frame: u64,
    pictures: u32,
    /// There were as many for the frame before it.
    steady: bool,
    /// The graphics card finishes them soon.
    quick: bool,
    /// Nothing but the picture changes with the last one.
    plain: bool,
    /// The frame that was under way when the last one was taken. Until the next frame shows it, its buffer is in use, and
    /// so are those of the two frames before. To hold another one would leave a program with four buffers without any.
    taken: Option<u64>,
    /// Those that the graphics card is still busy with, the newest last.
    unfinished: VecDeque<DrmSyncPoint>,
    /// The screen waits for this one. Nothing replaces it, or a program that always sends the next picture before the
    /// last one is finished would never be seen.
    due: Option<DrmSyncPoint>,
}

impl Pace {
    /// A picture came while `frame` was under way.
    const fn count(&mut self, frame: u64) {
        if self.frame == frame {
            self.pictures = self.pictures.saturating_add(1);
        } else {
            self.steady = self.pictures >= FAST && frame == self.frame.wrapping_add(1);
            self.frame = frame;
            self.pictures = 1;
        }
    }

    /// Whether the newest picture can be held until `frame` has arrived: the program doesn't wait for the screen.
    fn can_hold(&self, frame: u64) -> bool {
        (self.steady || self.pictures >= FAST) && self.plain && self.taken != Some(frame)
    }

    /// The graphics card starts to draw `picture`. The one that has to be finished before this one may come, if the card
    /// has got too much to do.
    fn draw(&mut self, picture: &DrmSyncPoint) -> Option<DrmSyncPoint> {
        while self.unfinished.pop_front_if(|first| is_finished(first)).is_some() {}
        let first = self.unfinished.len().checked_sub(AHEAD).and_then(|ahead| self.unfinished.get(ahead)).cloned();
        self.unfinished.push_back(picture.clone());
        first
    }

    /// The program waits for the screen.
    const fn slow_down(&mut self) {
        self.pictures = 0;
        self.steady = false;
    }
}

fn pace_of(states: &SurfaceData) -> RefMut<'_, Pace> {
    states.data_map.get_or_insert(RefCell::<Pace>::default).borrow_mut()
}

/// Whether the graphics card has drawn what `point` stands for. Without the card there is nothing to wait for.
fn is_finished(point: &DrmSyncPoint) -> bool {
    point.timeline().query_signalled_point().map_or(true, |reached| reached >= point.point())
}

fn is_same(one: &DrmSyncPoint, other: &DrmSyncPoint) -> bool {
    one.point() == other.point() && one.timeline() == other.timeline()
}

/// The picture that the next commit brings.
fn coming_picture(states: &SurfaceData) -> Option<DrmSyncPoint> {
    if !matches!(states.cached_state.get::<SurfaceAttributes>().pending().buffer, Some(BufferAssignment::NewBuffer(_)))
    {
        return None;
    }
    let mut sync = states.cached_state.get::<DrmSyncobjCachedState>();
    let sync = sync.pending();
    sync.release_point.as_ref()?;
    sync.acquire_point.clone()
}

/// The picture that came with a commit and wasn't taken yet.
fn arrived_picture(states: &SurfaceData) -> Option<DrmSyncPoint> {
    if !matches!(states.cached_state.get::<SurfaceAttributes>().current().buffer, Some(BufferAssignment::NewBuffer(_)))
    {
        return None;
    }
    states.cached_state.get::<DrmSyncobjCachedState>().current().acquire_point.clone()
}

/// Whether the program asked for its next picture to be held back until the screen has shown the last one, or until a
/// certain time.
fn waits_for_the_screen(states: &SurfaceData) -> bool {
    states.cached_state.get::<FifoCachedState>().pending().wait_barrier
        || states.data_map.get::<CommitTimerStateUserData>().is_some_and(|timer| timer.borrow().timestamp.is_some())
}

/// Whether the next commit changes nothing but the picture. Anything else would count before its picture does.
fn is_only_a_picture(states: &SurfaceData) -> bool {
    let coming = match &states.cached_state.get::<SurfaceAttributes>().pending().buffer {
        Some(BufferAssignment::NewBuffer(buffer)) => buffer_dimensions(buffer),
        _ => None,
    };
    let shown = states
        .data_map
        .get::<RendererSurfaceStateUserData>()
        .and_then(|shown| shown.lock().ok())
        .and_then(|shown| shown.buffer().and_then(|buffer| buffer_dimensions(buffer)));
    let mut window = states.cached_state.get::<SurfaceCachedState>();
    let frame = window.pending().geometry;
    coming.is_some() && coming == shown && frame == window.current().geometry
}

impl NeoDeskComp {
    /// The screen with the window `surface`, if a frame is on its way there, and the number of that frame. Nothing for a
    /// window that moves or changes its size, and for what isn't a window or has more parts than one.
    fn screen_under_way(&self, surface: &WlSurface) -> Option<(Output, u64)> {
        let managed =
            self.windows.iter().find(|managed| managed.window.wl_surface().is_some_and(|own| *own == *surface))?;
        if managed.pending_tile_loc.is_some() || managed.transition.is_some() || !get_children(surface).is_empty() {
            return None;
        }
        let output = self.outputs.iter().find(|output| self.window_belongs_to_output(&managed.window, output))?;
        Some((output.clone(), frame_on_its_way(output)?))
    }

    /// A commit is about to bring a new picture for `surface`. It is applied when the graphics card has finished the
    /// picture. One that can be held only waits for the card to catch up.
    pub(crate) fn expect_picture(&self, surface: &WlSurface) {
        let Some(picture) = with_states(surface, coming_picture) else { return };
        let finished = is_finished(&picture);
        let screen = self.screen_under_way(surface);
        let wait_for = with_states(surface, |states| {
            let mut pace = pace_of(states);
            pace.quick |= finished;
            pace.plain = is_only_a_picture(states);
            let mut can_hold = false;
            if waits_for_the_screen(states) {
                pace.slow_down();
            } else if let Some((_, frame)) = screen {
                pace.count(frame);
                can_hold = pace.can_hold(frame) && pace.quick && pace.due.is_none();
            }
            if finished {
                return None;
            }
            let catch_up = pace.draw(&picture);
            if can_hold { catch_up } else { Some(picture.clone()) }
        });
        let Some(wait_for) = wait_for else { return };
        let blocker = self.when_finished(surface, &wait_for, |comp, surface, _| {
            if let Some(client) = surface.client() {
                let display = comp.display_handle.clone();
                comp.client_compositor_state(&client).blocker_cleared(comp, &display);
            }
        });
        if let Some(blocker) = blocker {
            add_blocker(surface, blocker);
        }
    }

    /// A commit of `surface` was applied. Whether its picture isn't taken yet, and the rest of the commit with it.
    pub(crate) fn hold_picture(&mut self, surface: &WlSurface) -> bool {
        let Some(picture) = with_states(surface, arrived_picture) else { return false };
        let finished = is_finished(&picture);
        let screen = self.screen_under_way(surface);
        let frame = screen.as_ref().map(|(_, frame)| *frame);
        let (is_due, can_hold) = with_states(surface, |states| {
            let mut pace = pace_of(states);
            pace.due.take_if(|due| !is_same(due, &picture));
            let is_due = pace.due.is_some();
            let can_hold = frame.is_some_and(|frame| !finished || pace.can_hold(frame));
            if finished && !is_due && !can_hold {
                pace.taken = frame;
            }
            (is_due, can_hold)
        });
        match screen {
            _ if is_due => true,
            Some((output, _)) if can_hold => {
                if !self.held_pictures.iter().any(|(held, _)| held == surface) {
                    self.held_pictures.push((surface.clone(), output));
                }
                true
            }
            _ => !finished && self.take_when_finished(surface, &picture),
        }
    }

    /// Take the pictures that were held for a frame which has arrived since.
    pub(crate) fn take_held_pictures(&mut self) {
        let outputs = &self.outputs;
        let arrived = |output: &Output| !outputs.contains(output) || frame_on_its_way(output).is_none();
        let held: Vec<_> = self.held_pictures.extract_if(.., |(_, output)| arrived(output)).collect();
        for (surface, _) in held.into_iter().filter(|(surface, _)| surface.alive()) {
            let Some(point) = with_states(&surface, arrived_picture) else { continue };
            if is_finished(&point) || !self.take_when_finished(&surface, &point) {
                self.take_commit(&surface);
            }
        }
    }

    /// Take the picture `point` of `surface` when it is finished. Nothing replaces it until then. `false` when nobody
    /// would tell.
    fn take_when_finished(&self, surface: &WlSurface, point: &DrmSyncPoint) -> bool {
        let told = self.when_finished(surface, point, |comp, surface, point| {
            let frame = comp.screen_under_way(surface).map(|(_, frame)| frame);
            let is_due = with_states(surface, |states| {
                let mut pace = pace_of(states);
                let is_due = pace.due.take_if(|due| is_same(due, point)).is_some();
                if is_due {
                    pace.taken = frame;
                }
                is_due && arrived_picture(states).is_some()
            });
            if is_due && surface.alive() {
                comp.take_commit(surface);
            }
        });
        if told.is_some() {
            with_states(surface, |states| pace_of(states).due = Some(point.clone()));
        }
        told.is_some()
    }

    /// Do `then` when the graphics card has finished the picture `point` of `surface`.
    fn when_finished(
        &self,
        surface: &WlSurface,
        point: &DrmSyncPoint,
        then: fn(&mut Self, &WlSurface, &DrmSyncPoint),
    ) -> Option<DrmSyncPointBlocker> {
        let (blocker, source) = point.generate_blocker().ok()?;
        let (surface, point, since) = (surface.clone(), point.clone(), Instant::now());
        self.loop_handle
            .insert_source(source, move |(), &mut (), comp| {
                let quick = since.elapsed() < comp.refresh_with(&surface) / QUICK;
                with_states(&surface, |states| pace_of(states).quick = quick);
                then(comp, &surface, &point);
                Ok(())
            })
            .ok()?;
        Some(blocker)
    }
}

#[cfg(test)]
mod tests {
    use smithay::output::{PhysicalProperties, Subpixel};

    use super::*;

    fn screen() -> Output {
        Output::new(
            "test".to_owned(),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: String::new(),
                model: String::new(),
                serial_number: String::new(),
            },
        )
    }

    #[test]
    fn every_frame_of_a_screen_has_its_own_number() {
        let screen = screen();
        assert_eq!(frame_on_its_way(&screen), None, "a new screen");
        frame_under_way(&screen, false);
        assert_eq!(frame_on_its_way(&screen), None, "nothing was under way");
        for number in 1..4 {
            frame_under_way(&screen, true);
            assert_eq!(frame_on_its_way(&screen), Some(number));
            frame_under_way(&screen, true);
            assert_eq!(frame_on_its_way(&screen), Some(number), "still the same frame");
            frame_under_way(&screen, false);
            assert_eq!(frame_on_its_way(&screen), None);
        }
    }

    /// Another picture while `frame` is under way. Whether it can be held.
    fn holds(pace: &mut Pace, frame: u64) -> bool {
        pace.count(frame);
        pace.can_hold(frame)
    }

    #[test]
    fn only_a_program_that_does_not_wait_for_the_screen_has_its_pictures_held() {
        let mut pace = Pace { plain: true, ..Pace::default() };
        assert!(!holds(&mut pace, 7), "the first picture");
        assert!(holds(&mut pace, 7), "a second one for the same frame");
        assert!(holds(&mut pace, 7));
        assert!(holds(&mut pace, 8), "the program has been fast for the frame before");
        assert!(!holds(&mut pace, 9), "but only one picture came for that one");
        assert!(holds(&mut pace, 9));
    }

    #[test]
    fn a_program_that_rested_starts_anew() {
        let mut pace = Pace { plain: true, ..Pace::default() };
        assert!(!holds(&mut pace, 7));
        assert!(holds(&mut pace, 7));
        assert!(!holds(&mut pace, 9), "nothing came for frame 8");
        assert!(holds(&mut pace, 9));
        pace.slow_down();
        assert!(!holds(&mut pace, 10), "it waited for the screen in between");
    }

    #[test]
    fn no_picture_is_held_next_to_one_that_was_taken() {
        let mut pace = Pace { plain: true, ..Pace::default() };
        assert!(!holds(&mut pace, 7));
        pace.taken = Some(7);
        assert!(!holds(&mut pace, 7), "the one before it is in use until the next frame");
        assert!(holds(&mut pace, 8));
        pace.plain = false;
        assert!(!holds(&mut pace, 8), "more than the picture changes");
    }
}
