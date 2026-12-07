// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Live macOS-style top bar privacy indicators (orange dot = active microphone, green dot = active camera).
//!
//! Designed for near-zero idle cost: skips `/dev/video*` checks entirely when no camera hardware exists, reads
//! ALSA capture substream status directly from `/proc/asound` (sub-millisecond, zero subprocess spawns), and stays
//! completely hidden when neither microphone nor camera is active.

use std::cell::RefCell;
use std::fs;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use gtk4::glib;
use gtk4::prelude::*;

/// Polling cadence when privacy hardware exists (lightweight pure-Rust `/proc` read, ~0.2 ms).
const CHECK_INTERVAL: Duration = Duration::from_secs(3);

/// Stylesheet for the privacy indicator dots in the top bar.
pub const CSS: &str = "
window.neodesk-bar .privacy-box { padding: 0 4px; }
window.neodesk-bar label.privacy-dot-mic { color: #f59e0b; font-size: 11px; font-weight: 700; }
window.neodesk-bar label.privacy-dot-cam { color: #22c55e; font-size: 11px; font-weight: 700; }
";

/// Current hardware privacy state observed on the host.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PrivacyState {
    /// Whether any process is actively recording from a microphone.
    pub mic_active: bool,
    /// Process names currently holding a `/dev/video*` capture device open.
    pub camera_apps: Vec<String>,
}

impl PrivacyState {
    /// Whether any camera is currently open by a process.
    #[must_use]
    pub fn camera_active(&self) -> bool {
        !self.camera_apps.is_empty()
    }

    /// Human-readable tooltip describing active microphone / camera access.
    #[must_use]
    pub fn tooltip(&self) -> String {
        let mut parts = Vec::new();
        if self.camera_active() {
            parts.push(format!("Camera in use: {}", self.camera_apps.join(", ")));
        }
        if self.mic_active {
            parts.push("Microphone active".to_owned());
        }
        parts.join("  \u{00b7}  ")
    }
}

/// Detect whether any ALSA capture substream under `asound_root` (usually `/proc/asound`) is `RUNNING`.
#[must_use]
pub fn detect_mic_active(asound_root: &Path) -> bool {
    let Ok(cards) = fs::read_dir(asound_root) else { return false };
    for card in cards.flatten() {
        let name = card.file_name();
        if !name.to_str().is_some_and(|n| n.starts_with("card")) {
            continue;
        }
        let Ok(pcms) = fs::read_dir(card.path()) else { continue };
        for pcm in pcms.flatten() {
            let pname = pcm.file_name();
            if !pname.to_str().is_some_and(|n| n.starts_with("pcm") && n.ends_with('c')) {
                continue;
            }
            let Ok(subs) = fs::read_dir(pcm.path()) else { continue };
            for sub in subs.flatten() {
                if !sub.file_name().to_str().is_some_and(|n| n.starts_with("sub")) {
                    continue;
                }
                if let Ok(status) = fs::read_to_string(sub.path().join("status"))
                    && status.lines().any(|l| l.trim() == "state: RUNNING")
                {
                    return true;
                }
            }
        }
    }
    false
}

/// Return process names holding any `/dev/video*` file descriptor open under `proc_root` (usually `/proc`).
#[must_use]
pub fn detect_camera_apps(proc_root: &Path, has_video_dev: bool) -> Vec<String> {
    if !has_video_dev {
        return Vec::new();
    }
    let Ok(entries) = fs::read_dir(proc_root) else { return Vec::new() };
    let mut apps = Vec::new();
    for entry in entries.flatten() {
        let pid_name = entry.file_name();
        if !pid_name.to_str().is_some_and(|s| s.bytes().all(|b| b.is_ascii_digit())) {
            continue;
        }
        let fd_dir = entry.path().join("fd");
        let Ok(fds) = fs::read_dir(&fd_dir) else { continue };
        let holds_cam = fds
            .flatten()
            .filter_map(|fd| fs::read_link(fd.path()).ok())
            .any(|target| target.to_str().is_some_and(|t| t.starts_with("/dev/video")));
        if holds_cam {
            let comm = fs::read_to_string(entry.path().join("comm"))
                .ok()
                .map_or_else(|| "Camera app".to_owned(), |s| s.trim().to_owned());
            if !apps.contains(&comm) {
                apps.push(comm);
            }
        }
    }
    apps.sort();
    apps
}

/// Sample the current privacy state directly from `/proc`.
#[must_use]
pub fn sample_host() -> PrivacyState {
    let has_cam = Path::new("/dev/video0").exists();
    PrivacyState {
        mic_active: detect_mic_active(Path::new("/proc/asound")),
        camera_apps: detect_camera_apps(Path::new("/proc"), has_cam),
    }
}

struct BarSlots {
    container: glib::WeakRef<gtk4::Box>,
    mic_dot: glib::WeakRef<gtk4::Label>,
    cam_dot: glib::WeakRef<gtk4::Label>,
}

struct Inner {
    state: RefCell<PrivacyState>,
    slots: RefCell<Vec<BarSlots>>,
    timer: RefCell<Option<glib::SourceId>>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        if let Some(id) = self.timer.borrow_mut().take() {
            id.remove();
        }
    }
}

/// Shared privacy indicator tracker attached to every monitor's top bar.
#[derive(Clone)]
pub struct PrivacyIndicators(Rc<Inner>);

impl PrivacyIndicators {
    /// Start lightweight privacy monitoring (skips timer entirely if neither `/proc/asound` nor `/dev/video0` exists).
    #[must_use]
    pub fn new() -> Self {
        let initial = sample_host();
        let inner =
            Rc::new(Inner { state: RefCell::new(initial), slots: RefCell::default(), timer: RefCell::new(None) });
        let has_sources = Path::new("/proc/asound").is_dir() || Path::new("/dev/video0").exists();
        if has_sources {
            let weak = Rc::downgrade(&inner);
            let id = glib::timeout_add_local(CHECK_INTERVAL, move || {
                let Some(inner) = weak.upgrade() else { return glib::ControlFlow::Break };
                let next = sample_host();
                if *inner.state.borrow() != next {
                    inner.state.replace(next);
                    Self(inner).refresh_all();
                }
                glib::ControlFlow::Continue
            });
            inner.timer.replace(Some(id));
        }
        Self(inner)
    }

    /// Attach privacy indicator dots into `right_box` (shown only while mic or camera is active).
    pub fn attach(&self, right_box: &gtk4::Box) {
        let container = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(4)
            .valign(gtk4::Align::Center)
            .css_classes(["privacy-box"])
            .visible(false)
            .build();
        let cam_dot = gtk4::Label::builder().label("\u{25cf}").css_classes(["privacy-dot-cam"]).visible(false).build();
        let mic_dot = gtk4::Label::builder().label("\u{25cf}").css_classes(["privacy-dot-mic"]).visible(false).build();
        container.append(&cam_dot);
        container.append(&mic_dot);
        right_box.prepend(&container);

        self.0.slots.borrow_mut().push(BarSlots {
            container: container.downgrade(),
            mic_dot: mic_dot.downgrade(),
            cam_dot: cam_dot.downgrade(),
        });
        self.refresh_all();
    }

    fn refresh_all(&self) {
        let st = self.0.state.borrow();
        let any = st.mic_active || st.camera_active();
        let tip = st.tooltip();
        let mut slots = self.0.slots.borrow_mut();
        slots.retain(|slot| {
            let (Some(box_), Some(mic), Some(cam)) =
                (slot.container.upgrade(), slot.mic_dot.upgrade(), slot.cam_dot.upgrade())
            else {
                return false;
            };
            mic.set_visible(st.mic_active);
            cam.set_visible(st.camera_active());
            box_.set_visible(any);
            box_.set_tooltip_text(any.then_some(tip.as_str()));
            true
        });
    }
}

impl Default for PrivacyIndicators {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_running_alsa_capture_substream_and_formats_tooltips() {
        let dir = tempfile::tempdir().ok();
        let Some(dir) = dir else { return };
        let sub = dir.path().join("card0/pcm0c/sub0");
        let _ = fs::create_dir_all(&sub);
        let _ = fs::write(sub.join("status"), "closed\n");
        assert!(!detect_mic_active(dir.path()));

        let _ = fs::write(sub.join("status"), "state: RUNNING\nowner_pid: 42\n");
        assert!(detect_mic_active(dir.path()));

        let st = PrivacyState { mic_active: true, camera_apps: vec!["neodesk-camera".to_owned()] };
        assert!(st.camera_active());
        assert_eq!(st.tooltip(), "Camera in use: neodesk-camera  \u{00b7}  Microphone active");
    }
}
