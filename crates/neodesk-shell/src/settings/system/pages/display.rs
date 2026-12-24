// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Settings, Display page: resolution, scale, brightness, night light; refresh, layout, rotation, mirroring, VRR
//! (`neodesk.settings.pages.display`).
//!
//! Every monitor change is applied at once and must be kept within [`REVERT_S`] seconds, or it is undone: a mode
//! the screen cannot show must never leave the user stuck.

use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::time::Duration;

use neodesk_core::compositor::Monitor;
use neodesk_core::pyvalue;
use serde_json::Value;

use crate::settings::context::OnAnswer;
use crate::settings::controls::build::{choice, interactive_arrangement, slider, toggle};
use crate::settings::controls::{
    Control, Get, Options, PageSpec, Res, Screen, Section, Set, SettingError, always, fmt_g, get, set,
};
use crate::settings::system::backends::display::{
    self as dsp, Change, Display, Fields, MAX_KELVIN, MIN_KELVIN, NightLight, REVERT_S, SCALES, Sunset, TRANSFORMS,
};
use crate::settings::view::{QuestionId, QuestionView};

/// The colour temperature slider's range ([`MIN_KELVIN`] to [`MAX_KELVIN`]).
#[allow(clippy::cast_precision_loss)] // kelvin, far inside f64's range
const KELVIN_RANGE: (f64, f64) = (MIN_KELVIN as f64, MAX_KELVIN as f64);
/// The colour temperature slider's step.
pub const KELVIN_STEP: f64 = 100.0;
const PERCENT: f64 = 100.0;
const BRIGHTNESS_MIN: f64 = 1.0;
const BRIGHTNESS_STEP: f64 = 1.0;

/// Distinct sizes, largest first (each at its fastest refresh rate).
#[must_use]
pub fn resolutions(monitor: &Monitor) -> Options {
    let mut best: Vec<((i64, i64), f64)> = Vec::new();
    for mode in &monitor.available_modes {
        let size = (mode.width, mode.height);
        match best.iter_mut().find(|(s, _)| *s == size) {
            Some(entry) => entry.1 = entry.1.max(mode.refresh_hz),
            None => best.push((size, mode.refresh_hz.max(0.0))),
        }
    }
    best.sort_by_key(|((w, h), _)| (-(w * h), -w));
    best.into_iter().map(|((w, h), hz)| (dsp::mode_text(w, h, hz), format!("{w} × {h}"))).collect()
}

/// The Resolution option matching the current size.
#[must_use]
pub fn resolution(monitor: &Monitor) -> String {
    let prefix = format!("{}x{}@", monitor.mode.width, monitor.mode.height);
    resolutions(monitor)
        .into_iter()
        .map(|(value, _)| value)
        .find(|value| value.starts_with(&prefix))
        .unwrap_or_default()
}

/// Format a refresh rate cleanly (`60 Hz`, `144 Hz`, or `59.94 Hz` when fractional).
#[must_use]
fn format_hz(hz: f64) -> String {
    if (hz - hz.round()).abs() < 0.05 { format!("{:.0} Hz", hz.round()) } else { format!("{hz:.2} Hz") }
}

/// Refresh rates offered at the current size.
#[must_use]
pub fn rates(monitor: &Monitor) -> Options {
    let (width, height) = (monitor.mode.width, monitor.mode.height);
    let mut found: Vec<f64> = Vec::new();
    for mode in monitor.available_modes.iter().filter(|m| (m.width, m.height) == (width, height)) {
        if !found.contains(&mode.refresh_hz) {
            found.push(mode.refresh_hz);
        }
    }
    found.sort_by(|a, b| b.total_cmp(a));
    found.into_iter().map(|hz| (dsp::mode_text(width, height, hz), format_hz(hz))).collect()
}

/// 30-minute schedule dropdown options for Night Light start/end times (preserving any custom saved time).
fn time_options(current: &str, hours: &[u8]) -> Options {
    let mut opts: Options = Vec::with_capacity(hours.len() * 2 + 1);
    for &h in hours {
        for m in [0_u8, 30] {
            let val = format!("{h:02}:{m:02}");
            let label = match h {
                0 => format!("12:{m:02} AM"),
                1..=11 => format!("{h}:{m:02} AM"),
                12 => format!("12:{m:02} PM"),
                _ => format!("{}:{m:02} PM", h - 12),
            };
            opts.push((val, label));
        }
    }
    if !current.is_empty() && !opts.iter().any(|(v, _)| v == current) {
        opts.push((current.to_owned(), current.to_owned()));
    }
    opts
}

/// Shows a question; its answer goes to the callback (the desktop's prompt).
pub type Ask = Rc<dyn Fn(QuestionView, OnAnswer) -> QuestionId>;
/// Drops a question unanswered.
pub type Withdraw = Rc<dyn Fn(QuestionId)>;

#[derive(Default)]
struct State {
    selected: String,
    pending: Option<Change>,
    question: Option<QuestionId>,
    timer: Option<glib::JoinHandle<()>>,
}

/// The page's settings, its backends and the keep-or-revert question.
pub struct DisplayPage {
    display: Display,
    sunset: Sunset,
    ask: Ask,
    withdraw: Withdraw,
    revert_after: Duration,
    state: RefCell<State>,
    me: Weak<DisplayPage>,
}

/// One hl.monitor field.
fn field(key: &str, value: Value) -> Fields {
    let mut fields = Fields::new();
    fields.insert(key.to_owned(), value);
    fields
}

/// The Brightness slider, its row shown while `shown` says the chosen screen is the one it lights.
fn brightness(read: Get<f64>, change: Set<f64>, shown: Get<bool>) -> Control {
    match slider("Brightness", BRIGHTNESS_MIN, PERCENT, BRIGHTNESS_STEP, read, change, " %", "") {
        Control::Slider(slider) => slider.shown_when(shown),
        other => other,
    }
}

impl DisplayPage {
    /// `ask`/`withdraw` show and drop the keep-or-revert question; a change waits `revert_after` to be kept
    /// ([`REVERT_S`] seconds; tests shorten it).
    #[must_use]
    pub fn new(display: Display, sunset: Sunset, ask: Ask, withdraw: Withdraw, revert_after: Duration) -> Rc<Self> {
        Rc::new_cyclic(|me| Self {
            display,
            sunset,
            ask,
            withdraw,
            revert_after,
            state: RefCell::new(State::default()),
            me: me.clone(),
        })
    }

    /// The backend.
    #[must_use]
    pub fn display(&self) -> &Display {
        &self.display
    }

    /// The output being changed (the first one until another is chosen).
    ///
    /// # Errors
    /// No screen is connected, or the compositor did not answer.
    pub fn screen(&self) -> Res<Monitor> {
        let monitors = self.display.monitors()?;
        let selected = self.state.borrow().selected.clone();
        let chosen = monitors.iter().position(|m| m.name == selected).unwrap_or(0);
        monitors.into_iter().nth(chosen).ok_or_else(|| SettingError::new("no screen is connected"))
    }

    /// Change another output.
    pub fn select(&self, name: &str) {
        name.clone_into(&mut self.state.borrow_mut().selected);
    }

    /// Whether a change waits to be kept.
    #[must_use]
    pub fn pending(&self) -> Option<Change> {
        self.state.borrow().pending.clone()
    }

    /// Whether the revert timer runs.
    #[must_use]
    pub fn timing(&self) -> bool {
        self.state.borrow().timer.is_some()
    }

    /// Apply a change to the chosen output, then ask whether to keep it.
    ///
    /// # Errors
    /// The change is refused (nothing is asked then).
    pub fn change(&self, fields: &Fields) -> Res<()> {
        let mut change = self.display.change(&self.screen()?.name, fields)?;
        if let Some(pending) = self.state.borrow().pending.as_ref()
            && pending.output == change.output
        {
            change = pending.clone(); // keep the last known-good settings as what a revert goes back to
        }
        self.close_question();
        self.state.borrow_mut().pending = Some(change);
        let question = QuestionView {
            title: "Keep these display settings?".to_owned(),
            message: format!("They are undone in {REVERT_S} seconds unless you keep them."),
            fields: Vec::new(),
            confirm_label: "Keep".to_owned(),
            remember_label: None,
        };
        let (page, wait) = (self.me.clone(), self.revert_after);
        let timer = glib::MainContext::ref_thread_default().spawn_local(async move {
            glib::timeout_future(wait).await;
            if let Some(page) = page.upgrade() {
                page.expired();
            }
        });
        self.state.borrow_mut().timer = Some(timer);
        let page = self.me.clone();
        let id = (self.ask)(
            question,
            Box::new(move |answer| {
                if let Some(page) = page.upgrade() {
                    page.answered(answer.is_some());
                }
            }),
        );
        self.state.borrow_mut().question = Some(id);
        Ok(())
    }

    fn stop_timer(&self) {
        if let Some(timer) = self.state.borrow_mut().timer.take() {
            timer.abort();
        }
    }

    fn close_question(&self) {
        self.stop_timer();
        let question = self.state.borrow_mut().question.take();
        if let Some(question) = question {
            (self.withdraw)(question);
        }
    }

    fn answered(&self, kept: bool) {
        self.state.borrow_mut().question = None;
        self.stop_timer();
        if !kept {
            self.revert();
        }
        self.state.borrow_mut().pending = None;
    }

    fn expired(&self) {
        self.state.borrow_mut().timer = None;
        self.close_question();
        self.revert();
        self.state.borrow_mut().pending = None;
    }

    fn revert(&self) {
        let pending = self.state.borrow().pending.clone();
        if let Some(pending) = pending
            && let Err(err) = self.display.revert(&pending)
        {
            // The Python reference let this through to GTK, which logged it.
            glib::g_warning!("neodesk-shell", "the display settings were not undone: {err}");
        }
    }

    /// Mark or clear the selected screen as the primary (main) display without starting the mode-revert timer.
    ///
    /// # Errors
    /// The display is disabled, disconnected, or the compositor refused the change.
    pub fn set_primary(&self, primary: bool) -> Res<()> {
        let _ = self.display.change(&self.screen()?.name, &field("primary", Value::Bool(primary)))?;
        Ok(())
    }

    /// Change part of the night light settings.
    ///
    /// # Errors
    /// The new settings are refused, or cannot be applied.
    pub fn night(&self, change: impl FnOnce(&mut NightLight)) -> Res<()> {
        let mut light = self.sunset.read();
        change(&mut light);
        self.sunset.write(&light)
    }

    /// Show its own picture, or copy another screen.
    ///
    /// # Errors
    /// As [`Self::screen`].
    pub fn mirror_options(&self) -> Res<Options> {
        let name = self.screen()?.name;
        let mut options = vec![(String::new(), "Off".to_owned())];
        for m in self.display.monitors()? {
            if m.name != name && m.enabled {
                options.push((m.name.clone(), format!("Copy {}", described(&m))));
            }
        }
        Ok(options)
    }

    /// Enabled screens in logical pixels with rich metadata for the macOS/Windows drag-and-drop canvas.
    ///
    /// # Errors
    /// The compositor did not answer.
    #[allow(clippy::cast_possible_truncation)]
    pub fn arrangement(&self) -> Res<Vec<Screen>> {
        let monitors = self.display.monitors()?;
        let selected_name = self.state.borrow().selected.clone();
        let active_name = monitors
            .iter()
            .find(|m| m.name == selected_name)
            .or_else(|| monitors.first())
            .map_or_default(|m| m.name.clone());
        Ok(monitors
            .into_iter()
            .filter(|m| m.enabled)
            .map(|m| {
                let (width, height) = m.logical_size();
                Screen {
                    selected: m.name == active_name,
                    description: m.description,
                    name: m.name,
                    x: m.x,
                    y: m.y,
                    width,
                    height,
                    physical_width: m.mode.width,
                    physical_height: m.mode.height,
                    refresh_mhz: (m.mode.refresh_hz * 1000.0).round() as i64,
                    scale_percent: (m.scale * 100.0).round() as i64,
                    primary: m.primary,
                    mirror_of: m.mirror_of,
                }
            })
            .collect())
    }

    /// Place a screen (from the arrangement).
    ///
    /// # Errors
    /// As [`Self::change`].
    pub fn place(&self, name: &str, x: i64, y: i64) -> Res<()> {
        self.select(name);
        self.change(&field("position", Value::String(format!("{x}x{y}"))))
    }

    /// Basic settings: interactive drag-and-drop monitor positioning + hardware-adaptive display controls (`H238`).
    /// Multi-monitor controls (`Display`, `Display mode`, `Primary display`, `Use this display`) hide cleanly
    /// when only a single screen is attached.
    #[must_use]
    #[allow(clippy::too_many_lines)]
    pub fn basic(self: &Rc<Self>) -> Vec<Section> {
        let multi_display = self.display.monitors().is_ok_and(|m| m.len() > 1);
        let p = |page: &Rc<Self>| Rc::clone(page);
        let (sa1, sa2, sa3) = (p(self), p(self), p(self));
        let (s1, s2, s3, s4, s5, s6, s7, s8) = (p(self), p(self), p(self), p(self), p(self), p(self), p(self), p(self));
        let (s9, s10, s11, s12, s13, s14, s15, s16) =
            (p(self), p(self), p(self), p(self), p(self), p(self), p(self), p(self));
        let (s17, s18, s19, s20, s21, s22, s23, s24, s25, s26) =
            (p(self), p(self), p(self), p(self), p(self), p(self), p(self), p(self), p(self), p(self));
        let mut display_controls = Vec::new();
        if multi_display {
            display_controls.push(choice(
                "Display",
                get(move || Ok(s1.display.monitors()?.iter().map(|m| (m.name.clone(), described(m))).collect())),
                get(move || Ok(s2.screen()?.name)),
                set(move |name: String| {
                    s3.select(&name);
                    Ok(())
                }),
                "Choose which connected display the settings below apply to",
            ));
        }
        display_controls.extend([
            choice(
                "Resolution",
                get(move || Ok(resolutions(&s4.screen()?))),
                get(move || Ok(resolution(&s5.screen()?))),
                set(move |mode: String| s6.change(&field("mode", Value::String(mode)))),
                "Display pixel resolution",
            ),
            choice(
                "Refresh rate",
                get(move || Ok(rates(&s15.screen()?))),
                get(move || {
                    let mode = s16.screen()?.mode;
                    Ok(dsp::mode_text(mode.width, mode.height, mode.refresh_hz))
                }),
                set(move |mode: String| s17.change(&field("mode", Value::String(mode)))),
                "Frames per second for the selected resolution",
            ),
            choice(
                "Scale",
                always(|| SCALES.iter().map(|s| (fmt_g(*s), format!("{}%", fmt_g(s * PERCENT)))).collect()),
                get(move || Ok(fmt_g(s7.screen()?.scale))),
                set(move |scale: String| {
                    let scale = pyvalue::to_float(&Value::String(scale)).map_err(SettingError)?;
                    s8.change(&field("scale", dsp::float(scale)))
                }),
                "Interface and text HiDPI scaling",
            ),
            choice(
                "Orientation",
                always(|| TRANSFORMS.iter().map(|(k, v)| (k.to_string(), (*v).to_owned())).collect()),
                get(move || Ok(s18.screen()?.transform.to_string())),
                set(move |value: String| {
                    let transform = pyvalue::to_int(&Value::String(value)).map_err(SettingError)?;
                    s19.change(&field("transform", Value::from(transform)))
                }),
                "Screen rotation",
            ),
        ]);
        if multi_display {
            display_controls.extend([
                choice(
                    "Display mode",
                    get(move || s20.mirror_options()),
                    get(move || Ok(s21.screen()?.mirror_of.unwrap_or_default())),
                    set(move |name: String| s22.change(&field("mirror", Value::String(name)))),
                    "Extend independently or mirror another screen",
                ),
                toggle(
                    "Primary display",
                    get(move || Ok(s13.screen()?.primary)),
                    set(move |on: bool| s14.set_primary(on)),
                    "Show the top bar menu, lock screen, and login screen on this display",
                ),
            ]);
        }
        display_controls.push(toggle(
            "Variable refresh rate (VRR)",
            get(move || Ok(s23.screen()?.vrr)),
            set(move |on: bool| s24.change(&field("vrr", Value::from(i64::from(on))))),
            "Adaptive sync for tear-free games and video on VRR-capable displays",
        ));
        if multi_display {
            display_controls.push(toggle(
                "Use this display",
                get(move || Ok(s25.screen()?.enabled)),
                set(move |on: bool| s26.change(&if on { Fields::new() } else { field("disabled", Value::Bool(true)) })),
                "Turn this output on or off",
            ));
        }
        display_controls.push(brightness(
            #[allow(clippy::cast_precision_loss)] // a percentage
            always(move || s9.display.brightness().filter(|b| *b != 0).map_or(PERCENT, |b| b as f64)),
            set(move |percent: f64| s10.display.set_brightness(percent)),
            get(move || Ok(s12.display.backlit_screen()? == Some(s12.screen()?.name))),
        ));
        vec![
            Section::new(
                "Arrangement",
                vec![interactive_arrangement(
                    "Display arrangement",
                    get(move || sa1.arrangement()),
                    Rc::new(move |name: String, x: i64, y: i64| sa2.place(&name, x, y)),
                    set(move |name: String| {
                        sa3.select(&name);
                        Ok(())
                    }),
                    "Click any display to configure it, or drag monitors to match your desk",
                )],
            ),
            Section::new("Display settings", display_controls),
            Section::new(
                "Night light",
                vec![
                    toggle(
                        "Night light",
                        always(move || s11.sunset.read().enabled),
                        {
                            let page = p(self);
                            set(move |on: bool| page.night(|n| n.enabled = on))
                        },
                        "Shift display colours warmer in the evening to reduce eye strain",
                    ),
                    slider(
                        "Colour temperature",
                        KELVIN_RANGE.0,
                        KELVIN_RANGE.1,
                        KELVIN_STEP,
                        {
                            let page = p(self);
                            #[allow(clippy::cast_precision_loss)]
                            always(move || page.sunset.read().temperature as f64)
                        },
                        {
                            let page = p(self);
                            #[allow(clippy::cast_possible_truncation)]
                            set(move |value: f64| page.night(|n| n.temperature = value.trunc() as i64))
                        },
                        " K",
                        "Lower values are warmer amber; higher values are neutral white",
                    ),
                ],
            ),
        ]
    }

    /// Advanced settings: Night Light schedule dropdowns.
    #[must_use]
    pub fn advanced(self: &Rc<Self>) -> Vec<Section> {
        let p = |page: &Rc<Self>| Rc::clone(page);
        let (s0a, s0b, s1, s2, s3, s4, s5, s6) =
            (p(self), p(self), p(self), p(self), p(self), p(self), p(self), p(self));
        vec![Section::new(
            "Night light schedule",
            vec![
                toggle(
                    "Follow schedule",
                    always(move || s0a.sunset.read().schedule),
                    set(move |on: bool| s0b.night(|n| n.schedule = on)),
                    "Only warm the display between Starts at and Ends at (off warms immediately whenever Night light is on)",
                ),
                choice(
                    "Starts at",
                    always(move || time_options(&s1.sunset.read().start, &[16, 17, 18, 19, 20, 21, 22, 23])),
                    always(move || s2.sunset.read().start),
                    set(move |value: String| s3.night(|n| value.clone_into(&mut n.start))),
                    "When warm evening colours turn on",
                ),
                choice(
                    "Ends at",
                    always(move || time_options(&s4.sunset.read().end, &[4, 5, 6, 7, 8, 9, 10, 11])),
                    always(move || s5.sunset.read().end),
                    set(move |value: String| s6.night(|n| value.clone_into(&mut n.end))),
                    "When normal daytime colours return",
                ),
            ],
        )]
    }

    /// The page.
    #[must_use]
    pub fn spec(self: &Rc<Self>) -> PageSpec {
        let (basic, advanced) = (Rc::clone(self), Rc::clone(self));
        PageSpec::new(
            "display",
            "Display",
            "video-display-symbolic",
            move || basic.basic(),
            move || advanced.advanced(),
        )
    }
}

/// A monitor as the menus name it (its description, else its connector).
fn described(monitor: &Monitor) -> String {
    if monitor.description.is_empty() { monitor.name.clone() } else { monitor.description.clone() }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::path::Path;

    use neodesk_core::compositor::Mode;
    use neodesk_services::backlight::Backlight;
    use serde_json::json;

    use super::*;
    use crate::settings::context::OnAnswer;
    use crate::settings::controls::{Control, options};
    use crate::settings::structure;
    use crate::settings::system::backends::test_support::NoBus;
    use crate::settings::view::Answer;

    const FAST: Mode = Mode { width: 2560, height: 1600, refresh_hz: 120.0 };
    const SLOW: Mode = Mode { width: 2560, height: 1600, refresh_hz: 60.0 };
    const SMALL: Mode = Mode { width: 1280, height: 800, refresh_hz: 60.0 };

    fn screen(name: &str, x: i64, mode: Mode) -> Monitor {
        Monitor {
            name: name.to_owned(),
            description: format!("{name} panel"),
            mode,
            available_modes: vec![FAST, SLOW, SMALL],
            x,
            y: 0,
            scale: 2.0,
            transform: 0,
            focused: false,
            enabled: true,
            vrr: false,
            mirror_of: None,
            primary: false,
        }
    }

    /// The golden test's PANEL: the built-in screen alone.
    fn panel() -> Monitor {
        Monitor {
            name: "eDP-1".to_owned(),
            description: "Built-in panel".to_owned(),
            mode: SLOW,
            available_modes: vec![SLOW, SMALL],
            x: 0,
            y: 0,
            scale: 2.0,
            transform: 0,
            focused: true,
            enabled: true,
            vrr: false,
            mirror_of: None,
            primary: true,
        }
    }

    type Applied = Rc<RefCell<Vec<(String, Value)>>>;
    /// The tests' backlight folder, under each test's scratch folder.
    const LIGHTS: &str = "backlight";

    /// A backlight's sysfs folder at half its range.
    fn light(folder: &Path) {
        std::fs::create_dir_all(folder).unwrap();
        std::fs::write(folder.join("max_brightness"), "400\n").unwrap();
        std::fs::write(folder.join("brightness"), "200\n").unwrap();
    }

    fn display_of(monitors: Vec<Monitor>, root: &Path) -> (Display, Applied) {
        let applied: Applied = Rc::new(RefCell::new(Vec::new()));
        let seen = Rc::clone(&applied);
        let display = Display::new(
            Box::new(move || Ok(monitors.clone())),
            Box::new(move |name, fields| {
                seen.borrow_mut().push((name.to_owned(), Value::Object(fields)));
                Ok(())
            }),
            Box::new(Backlight::new("backlight", &root.join(LIGHTS), "", NoBus, 1)), // none unless a test adds one
        );
        (display, applied)
    }

    /// Questions asked and withdrawn; the answers are given by the test.
    #[derive(Default)]
    struct Asker {
        asked: RefCell<Vec<(QuestionId, QuestionView)>>,
        answers: RefCell<Vec<OnAnswer>>,
        withdrawn: RefCell<Vec<QuestionId>>,
        next: Cell<QuestionId>,
    }

    impl Asker {
        fn answer(&self, answer: Option<Answer>) {
            let on_answer = self.answers.borrow_mut().pop().unwrap();
            on_answer(answer);
        }

        fn ids(&self) -> Vec<QuestionId> {
            self.asked.borrow().iter().map(|(id, _)| *id).collect()
        }
    }

    fn page_with(monitors: Vec<Monitor>, wait: Duration) -> (Rc<DisplayPage>, Applied, Rc<Asker>, tempfile::TempDir) {
        let root = tempfile::tempdir().unwrap();
        let (display, applied) = display_of(monitors, root.path());
        let asker = Rc::new(Asker::default());
        let (asking, withdrawing) = (Rc::clone(&asker), Rc::clone(&asker));
        let page = DisplayPage::new(
            display,
            Sunset::new(root.path()),
            Rc::new(move |question, on_answer| {
                let id = asking.next.get() + 1;
                asking.next.set(id);
                asking.asked.borrow_mut().push((id, question));
                asking.answers.borrow_mut().push(on_answer);
                id
            }),
            Rc::new(move |id| withdrawing.withdrawn.borrow_mut().push(id)),
            wait,
        );
        (page, applied, asker, root)
    }

    fn scale(value: f64) -> Fields {
        field("scale", dsp::float(value))
    }

    /// Run `context` until `done` (the revert timer fires on it), or fail after a while: a deadline source on the
    /// same context wakes the loop, so a timer that never comes fails the test instead of hanging it.
    fn spin_until(context: &glib::MainContext, done: impl Fn() -> bool) {
        let expired = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let marking = std::sync::Arc::clone(&expired);
        let deadline = glib::timeout_source_new(Duration::from_secs(5), None, glib::Priority::DEFAULT, move || {
            marking.store(true, std::sync::atomic::Ordering::SeqCst);
            glib::ControlFlow::Break
        });
        deadline.attach(Some(context));
        while !done() {
            assert!(!expired.load(std::sync::atomic::Ordering::SeqCst), "it did not happen in time");
            context.iteration(true);
        }
        deadline.destroy();
    }

    #[test]
    fn the_page_matches_its_reviewed_structure() {
        let (page, _, _, _root) = page_with(vec![panel()], Duration::from_secs(REVERT_S));
        assert_eq!(structure::render(&page.spec()), structure::golden("display"));
    }

    #[test]
    fn unkept_changes_are_undone_and_the_question_goes_away() {
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                let (page, applied, asker, _root) =
                    page_with(vec![screen("eDP-1", 0, SLOW)], Duration::from_millis(50));
                page.change(&scale(1.5)).unwrap();
                page.change(&scale(1.25)).unwrap(); // before answering: a revert still goes back to the original
                assert_eq!(asker.ids(), [1, 2]);
                assert_eq!(*asker.withdrawn.borrow(), [1]);
                let question = asker.asked.borrow()[0].1.clone();
                assert_eq!(question.title, "Keep these display settings?");
                assert_eq!(question.message, "They are undone in 15 seconds unless you keep them.");
                assert_eq!(question.confirm_label, "Keep");
                spin_until(&context, || applied.borrow().len() == 3);
                assert_eq!(applied.borrow()[2].1["scale"], json!(2.0));
                assert_eq!(*asker.withdrawn.borrow(), [1, 2], "the question goes away when the time is up");
                assert!(page.pending().is_none());
            })
            .unwrap();
    }

    #[test]
    fn kept_changes_stay_and_cancel_reverts_at_once() {
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                let (page, applied, asker, _root) =
                    page_with(vec![screen("eDP-1", 0, SLOW)], Duration::from_millis(50));
                page.change(&scale(1.5)).unwrap();
                asker.answer(Some(Answer { values: Vec::new(), remember: false }));
                assert!(!page.timing(), "kept: no revert is waiting");
                page.change(&field("transform", json!(1))).unwrap();
                asker.answer(None);
                assert_eq!(applied.borrow().last().unwrap().1["transform"], json!(0));
                assert!(!page.timing());
                assert_eq!(applied.borrow().len(), 3);
            })
            .unwrap();
    }

    #[test]
    fn choices_list_what_the_screens_offer() {
        let monitors = vec![screen("eDP-1", 0, FAST), screen("HDMI-A-1", 1280, SLOW)];
        let (page, applied, _, _root) = page_with(monitors.clone(), Duration::from_secs(REVERT_S));
        let menu = |items: &[(&str, &str)]| -> Options { options(items) };
        assert_eq!(
            resolutions(&monitors[0]),
            menu(&[("2560x1600@120.00", "2560 × 1600"), ("1280x800@60.00", "1280 × 800")])
        );
        assert_eq!(resolution(&monitors[0]), "2560x1600@120.00");
        assert_eq!(rates(&monitors[0]), menu(&[("2560x1600@120.00", "120 Hz"), ("2560x1600@60.00", "60 Hz")]));
        assert_eq!(page.mirror_options().unwrap(), menu(&[("", "Off"), ("HDMI-A-1", "Copy HDMI-A-1 panel")]));
        let screens = page.arrangement().unwrap();
        assert_eq!(screens[1].name, "HDMI-A-1");
        assert_eq!((screens[1].x, screens[1].y, screens[1].width, screens[1].height), (1280, 0, 1280, 800));
        let context = glib::MainContext::new();
        context.with_thread_default(|| page.place("HDMI-A-1", -1280, 0).unwrap()).unwrap();
        let mut expected = dsp::fields_of(&monitors[1]);
        expected.insert("position".to_owned(), json!("-1280x0"));
        assert_eq!(applied.borrow().last().unwrap(), &("HDMI-A-1".to_owned(), Value::Object(expected)));
        page.select("nothing");
        assert_eq!(page.screen().unwrap().name, "eDP-1");
    }

    #[test]
    fn a_refused_change_asks_nothing() {
        let (page, applied, asker, _root) = page_with(vec![panel()], Duration::from_secs(REVERT_S));
        let controls: Vec<Control> = page.basic().into_iter().flat_map(|s| s.controls).collect();
        let find = |label: &str| controls.iter().find(|c| c.label() == label).unwrap_or_else(|| panic!("no {label}"));
        let Control::Choice(scales) = find("Scale") else { panic!("Scale is a menu") };
        let refused = SettingError::new("scale is one of 1, 1.25, 1.5, 1.75, 2, 2.25, 2.5, 3");
        assert_eq!((scales.set)("1.1".to_owned()), Err(refused));
        assert_eq!((scales.set)("big".to_owned()), Err(SettingError::new("could not convert string to float: 'big'")));
        assert!(applied.borrow().is_empty() && asker.asked.borrow().is_empty());
        // Single-display systems hide multi-monitor-only controls (H238).
        assert!(!controls.iter().any(|c| c.label() == "Display"), "single display hides Display switcher");
        assert!(!controls.iter().any(|c| c.label() == "Display mode"), "single display hides Display mode");
        assert!(!controls.iter().any(|c| c.label() == "Primary display"), "single display hides Primary display");
        assert!(!controls.iter().any(|c| c.label() == "Use this display"), "single display hides Use this display");
        let Control::Slider(brightness) = find("Brightness") else { panic!("Brightness is a slider") };
        assert!(((brightness.get)().unwrap() - 100.0).abs() < f64::EPSILON, "no backlight: shown full");
        assert_eq!(brightness.set.clone()(50.0), Err(SettingError::new("this light cannot be adjusted")));

        // Multi-monitor systems expose Display switcher, Display mode, Primary display, and Use this display.
        let (dual, _, _, _root2) =
            page_with(vec![panel(), screen("HDMI-A-1", 1280, SLOW)], Duration::from_secs(REVERT_S));
        let dual_controls: Vec<Control> = dual.basic().into_iter().flat_map(|s| s.controls).collect();
        let Control::Toggle(primary) =
            dual_controls.iter().find(|c| c.label() == "Primary display").expect("multi-monitor shows Primary display")
        else {
            panic!("Primary display is a toggle");
        };
        assert_eq!((primary.get)(), Ok(true), "panel() is primary");
    }

    #[test]
    fn brightness_shows_only_with_the_screen_it_lights() {
        // The Screen section changes the screen chosen in it: Brightness is there only for the screen it lights.
        let monitors = vec![screen("eDP-1", 0, SLOW), screen("DP-1", 1280, SLOW)];
        let (page, _, _, root) = page_with(monitors, Duration::from_secs(REVERT_S));
        light(&root.path().join(LIGHTS).join("acpi_video0"));
        let controls: Vec<Control> = page.basic().into_iter().flat_map(|s| s.controls).collect();
        let Control::Slider(brightness) =
            controls.iter().find(|c| c.label() == "Brightness").expect("Brightness exists")
        else {
            panic!("Brightness is a slider");
        };
        let shown = brightness.shown.clone().expect("Brightness shows for some screens only");
        assert_eq!(shown(), Ok(true), "the built-in screen is chosen first");
        page.select("DP-1");
        assert_eq!(shown(), Ok(false), "the Acer's brightness is not the backlight's");
        page.select("eDP-1");
        assert_eq!(shown(), Ok(true));
    }
}
