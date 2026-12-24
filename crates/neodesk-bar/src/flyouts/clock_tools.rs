// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Timers and Alarms sub-views plus Fluent UI bottom icon row for the Clock flyout.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use gtk4::prelude::*;
use gtk4::{cairo, glib};
use neodesk_core::paths;
use neodesk_core::theme::model::Theme;
use neodesk_core::theme::recolour;
use neodesk_services::timers::{ClockTools, CountdownTimer, DEFAULT_SNOOZE_MINUTES, TIMER_PRESETS, notify_alert};

use crate::theming;

/// Active tab inside the Clock flyout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ClockTab {
    /// Digital clock + month calendar + synced agenda.
    #[default]
    Clock,
    /// Multiple named countdown timers + quick presets.
    Timers,
    /// Recurring and one-shot alarms with snooze/dismiss.
    Alarms,
}

impl ClockTab {
    /// Stack child name.
    #[must_use]
    pub const fn stack_name(self) -> &'static str {
        match self {
            Self::Clock => "clock",
            Self::Timers => "timers",
            Self::Alarms => "alarms",
        }
    }

    /// Header title for this tab.
    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Clock => "Clock & Calendar",
            Self::Timers => "Timers",
            Self::Alarms => "Alarms",
        }
    }

    /// Tooltip and accessible label for the bottom Fluent UI icon button.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Clock => "Clock & Calendar",
            Self::Timers => "Timers",
            Self::Alarms => "Alarms",
        }
    }
}

/// Extra CSS rules for the Clock flyout's Timers, Alarms, and bottom Fluent UI icon row.
pub const TOOLS_CSS: &str = "
window.dropdown .clock-tools-box { margin-top: 8px; }
window.dropdown .clock-preset-btn {
  min-height: 26px; min-width: 38px; padding: 2px 8px; border-radius: 999px;
  font-size: 9pt; font-weight: 600; color: #f0d4cf;
  background: rgba(224, 191, 184, 0.10); border: 1px solid rgba(224, 191, 184, 0.18);
}
window.dropdown .clock-preset-btn:hover { background: rgba(224, 191, 184, 0.20); }
window.dropdown .clock-tool-row {
  padding: 8px 10px; border-radius: 12px;
  background: rgba(255, 255, 255, 0.05); border: 1px solid rgba(224, 191, 184, 0.14);
}
window.dropdown .clock-tool-row.ringing {
  border-color: #d79aa3; background: rgba(215, 154, 163, 0.18);
}
window.dropdown .clock-timer-readout { font-size: 16pt; font-weight: 700; color: #f0d4cf; }
window.dropdown .clock-tool-sub { font-size: 8.5pt; color: rgba(224, 191, 184, 0.68); }
window.dropdown .clock-day-chip {
  min-width: 24px; min-height: 24px; padding: 0; border-radius: 999px;
  font-size: 8pt; font-weight: 600; color: rgba(224, 191, 184, 0.72);
  background: rgba(255, 255, 255, 0.05); border: 1px solid rgba(224, 191, 184, 0.14);
}
window.dropdown .clock-day-chip:checked {
  background: linear-gradient(180deg, #d79aa3, #b76e79); color: #1a0f12; border-color: transparent;
}
window.dropdown .clock-footer {
  margin-top: 10px; padding-top: 8px; border-top: 1px solid rgba(224, 191, 184, 0.14);
}
window.dropdown button.clock-footer-btn {
  min-width: 34px; min-height: 34px; padding: 0; border-radius: 10px;
  background: transparent; border: 1px solid transparent; box-shadow: none;
}
window.dropdown button.clock-footer-btn:hover { background: rgba(224, 191, 184, 0.12); }
window.dropdown button.clock-footer-btn.active {
  background: rgba(224, 191, 184, 0.18); border-color: rgba(224, 191, 184, 0.35);
}
";

const DAY_LETTERS: [&str; 7] = ["M", "T", "W", "T", "F", "S", "S"];

struct ToolsInner {
    state: RefCell<ClockTools>,
    active_tab: Cell<ClockTab>,
    stack: gtk4::Stack,
    title_label: gtk4::Label,
    timers_list: gtk4::Box,
    alarms_list: gtk4::Box,
    footer_buttons: [(ClockTab, gtk4::Button); 3],
    bg_tick: RefCell<Option<glib::SourceId>>,
    now: Rc<dyn Fn() -> Option<glib::DateTime>>,
}

/// Interactive Timers & Alarms controller embedded inside the Clock flyout.
#[derive(Clone)]
pub struct ClockToolsUi(Rc<ToolsInner>);

impl ClockToolsUi {
    /// Build the Timers page, Alarms page, and Power-flyout-style bottom Fluent UI icon bar, attaching them to
    /// `stack` and `panel`.
    #[must_use]
    pub fn attach(
        panel: &gtk4::Box,
        stack: &gtk4::Stack,
        title_label: &gtk4::Label,
        now: Rc<dyn Fn() -> Option<glib::DateTime>>,
    ) -> Self {
        let state_dir = paths::resolve().map_or_else(|_| std::path::PathBuf::from("/tmp"), |d| d.state_dir());
        let tools = ClockTools::load(&state_dir);

        let (timers_page, timers_list, preset_btns, custom_mins, custom_label, add_timer_btn) = build_timers_page();
        stack.add_named(&timers_page, Some(ClockTab::Timers.stack_name()));

        let (alarms_page, alarms_list, hour_spin, min_spin, alarm_label, day_toggles, add_alarm_btn) =
            build_alarms_page();
        stack.add_named(&alarms_page, Some(ClockTab::Alarms.stack_name()));

        let (footer, footer_buttons) = build_footer_bar();
        panel.append(&footer);

        let ui = Self(Rc::new(ToolsInner {
            state: RefCell::new(tools),
            active_tab: Cell::new(ClockTab::Clock),
            stack: stack.clone(),
            title_label: title_label.clone(),
            timers_list,
            alarms_list,
            footer_buttons,
            bg_tick: RefCell::new(None),
            now,
        }));

        ui.wire_tabs();
        ui.wire_timers(&preset_btns, &custom_mins, &custom_label, &add_timer_btn);
        ui.wire_alarms(&hour_spin, &min_spin, &alarm_label, &day_toggles, &add_alarm_btn);
        ui.render();
        ui.sync_background_tick();
        ui
    }

    /// Switch the Clock flyout to `tab` (`Clock`, `Timers`, or `Alarms`).
    pub fn select_tab(&self, tab: ClockTab) {
        self.0.active_tab.set(tab);
        self.0.stack.set_visible_child_name(tab.stack_name());
        self.0.title_label.set_label(tab.title());
        for (kind, btn) in &self.0.footer_buttons {
            if *kind == tab {
                btn.add_css_class("active");
            } else {
                btn.remove_css_class("active");
            }
        }
        self.render();
    }

    /// Re-render Timers and Alarms lists and footer indicator badges.
    pub fn render(&self) {
        self.render_timers();
        self.render_alarms();
        for (_, btn) in &self.0.footer_buttons {
            if let Some(child) = btn.child() {
                child.queue_draw();
            }
        }
    }

    fn wire_tabs(&self) {
        for (tab, btn) in &self.0.footer_buttons {
            let tab = *tab;
            let weak = Rc::downgrade(&self.0);
            btn.connect_clicked(move |_| {
                if let Some(inner) = weak.upgrade() {
                    Self(inner).select_tab(tab);
                }
            });
            if let Some(area) = btn.child().and_downcast::<gtk4::DrawingArea>() {
                let weak_draw = Rc::downgrade(&self.0);
                area.set_draw_func(move |_, cr, width, height| {
                    let active_dot = weak_draw.upgrade().is_some_and(|inner| match tab {
                        ClockTab::Clock => false,
                        ClockTab::Timers => inner.state.borrow().has_active_timer(),
                        ClockTab::Alarms => inner.state.borrow().has_active_alarm(),
                    });
                    draw_tab_icon(cr, f64::from(width), f64::from(height), tab, active_dot);
                });
            }
        }
        self.select_tab(ClockTab::Clock);
    }

    fn wire_timers(
        &self,
        presets: &[(u64, gtk4::Button)],
        mins: &gtk4::SpinButton,
        label_entry: &gtk4::Entry,
        add_btn: &gtk4::Button,
    ) {
        for &(secs, ref btn) in presets {
            let weak = Rc::downgrade(&self.0);
            btn.connect_clicked(move |_| {
                if let Some(inner) = weak.upgrade() {
                    let ui = Self(inner);
                    ui.0.state.borrow_mut().add_timer("", secs);
                    ui.render();
                    ui.sync_background_tick();
                }
            });
        }
        let weak = Rc::downgrade(&self.0);
        let mins = mins.clone();
        let entry = label_entry.clone();
        add_btn.connect_clicked(move |_| {
            if let Some(inner) = weak.upgrade() {
                let ui = Self(inner);
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let secs = (mins.value().round().max(1.0) as u64).saturating_mul(60);
                let label = entry.text().to_string();
                entry.set_text("");
                ui.0.state.borrow_mut().add_timer(&label, secs);
                ui.render();
                ui.sync_background_tick();
            }
        });
    }

    fn wire_alarms(
        &self,
        hour_spin: &gtk4::SpinButton,
        min_spin: &gtk4::SpinButton,
        label_entry: &gtk4::Entry,
        day_toggles: &[gtk4::ToggleButton; 7],
        add_btn: &gtk4::Button,
    ) {
        let weak = Rc::downgrade(&self.0);
        let hour_spin = hour_spin.clone();
        let min_spin = min_spin.clone();
        let label_entry = label_entry.clone();
        let toggles = day_toggles.clone();
        add_btn.connect_clicked(move |_| {
            if let Some(inner) = weak.upgrade() {
                let ui = Self(inner);
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let hour = hour_spin.value().round().clamp(0.0, 23.0) as u8;
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let minute = min_spin.value().round().clamp(0.0, 59.0) as u8;
                let mut days = [false; 7];
                for (slot, btn) in days.iter_mut().zip(&toggles) {
                    *slot = btn.is_active();
                    btn.set_active(false);
                }
                let label = label_entry.text().to_string();
                label_entry.set_text("");
                ui.0.state.borrow_mut().add_alarm(hour, minute, &label, days);
                ui.render();
                ui.sync_background_tick();
            }
        });
    }

    fn render_timers(&self) {
        clear_box(&self.0.timers_list);
        let timers = self.0.state.borrow().timers().to_vec();
        if timers.is_empty() {
            let empty = gtk4::Label::builder()
                .label("No Active Timers — Pick a Preset Above")
                .css_classes(["agenda-empty"])
                .halign(gtk4::Align::Center)
                .margin_top(16)
                .margin_bottom(16)
                .build();
            self.0.timers_list.append(&empty);
            return;
        }
        for timer in timers {
            let row = gtk4::Box::builder()
                .orientation(gtk4::Orientation::Horizontal)
                .spacing(8)
                .valign(gtk4::Align::Center)
                .css_classes(if timer.ringing { vec!["clock-tool-row", "ringing"] } else { vec!["clock-tool-row"] })
                .build();
            let col = gtk4::Box::builder().orientation(gtk4::Orientation::Vertical).spacing(2).hexpand(true).build();
            let readout = gtk4::Label::builder()
                .label(CountdownTimer::format_duration(timer.remaining_secs))
                .xalign(0.0)
                .css_classes(["clock-timer-readout"])
                .build();
            let sub = gtk4::Label::builder()
                .label(if timer.ringing { format!("{} · Done!", timer.label) } else { timer.label.clone() })
                .use_markup(false)
                .xalign(0.0)
                .css_classes(["clock-tool-sub"])
                .build();
            col.append(&readout);
            col.append(&sub);
            row.append(&col);

            let id = timer.id;
            if timer.ringing {
                let dismiss = gtk4::Button::builder().label("Dismiss").css_classes(["flat-button"]).build();
                let weak = Rc::downgrade(&self.0);
                dismiss.connect_clicked(move |_| {
                    Self::with(&weak, |ui| {
                        ui.0.state.borrow_mut().dismiss_timer(id);
                        ui.render();
                        ui.sync_background_tick();
                    });
                });
                row.append(&dismiss);
            } else {
                let toggle = gtk4::Button::from_icon_name(if timer.running {
                    "media-playback-pause-symbolic"
                } else {
                    "media-playback-start-symbolic"
                });
                toggle.add_css_class("flat-button");
                toggle.set_tooltip_text(Some(if timer.running { "Pause Timer" } else { "Resume Timer" }));
                let weak = Rc::downgrade(&self.0);
                toggle.connect_clicked(move |_| {
                    Self::with(&weak, |ui| {
                        ui.0.state.borrow_mut().toggle_timer(id);
                        ui.render();
                        ui.sync_background_tick();
                    });
                });
                row.append(&toggle);

                let reset = gtk4::Button::from_icon_name("view-refresh-symbolic");
                reset.add_css_class("flat-button");
                reset.set_tooltip_text(Some("Reset Timer"));
                let weak = Rc::downgrade(&self.0);
                reset.connect_clicked(move |_| {
                    Self::with(&weak, |ui| {
                        ui.0.state.borrow_mut().reset_timer(id);
                        ui.render();
                        ui.sync_background_tick();
                    });
                });
                row.append(&reset);
            }

            let del = gtk4::Button::from_icon_name("window-close-symbolic");
            del.add_css_class("flat-button");
            del.set_tooltip_text(Some("Delete Timer"));
            let weak = Rc::downgrade(&self.0);
            del.connect_clicked(move |_| {
                Self::with(&weak, |ui| {
                    ui.0.state.borrow_mut().delete_timer(id);
                    ui.render();
                    ui.sync_background_tick();
                });
            });
            row.append(&del);
            self.0.timers_list.append(&row);
        }
    }

    fn render_alarms(&self) {
        clear_box(&self.0.alarms_list);
        let alarms = self.0.state.borrow().alarms().to_vec();
        if alarms.is_empty() {
            let empty = gtk4::Label::builder()
                .label("No Alarms Scheduled")
                .css_classes(["agenda-empty"])
                .halign(gtk4::Align::Center)
                .margin_top(16)
                .margin_bottom(16)
                .build();
            self.0.alarms_list.append(&empty);
            return;
        }
        for alarm in alarms {
            let row = gtk4::Box::builder()
                .orientation(gtk4::Orientation::Horizontal)
                .spacing(8)
                .valign(gtk4::Align::Center)
                .css_classes(if alarm.ringing { vec!["clock-tool-row", "ringing"] } else { vec!["clock-tool-row"] })
                .build();
            let col = gtk4::Box::builder().orientation(gtk4::Orientation::Vertical).spacing(2).hexpand(true).build();
            let time_lbl = gtk4::Label::builder()
                .label(alarm.formatted_time())
                .xalign(0.0)
                .css_classes(["clock-timer-readout"])
                .build();
            let sub = gtk4::Label::builder()
                .label(format!("{} · {}", alarm.label, alarm.repeat_summary()))
                .use_markup(false)
                .xalign(0.0)
                .css_classes(["clock-tool-sub"])
                .build();
            col.append(&time_lbl);
            col.append(&sub);
            row.append(&col);

            let id = alarm.id;
            if alarm.ringing {
                let snooze = gtk4::Button::builder().label("+5m").css_classes(["flat-button"]).build();
                let weak = Rc::downgrade(&self.0);
                snooze.connect_clicked(move |_| {
                    Self::with(&weak, |ui| {
                        let epoch_min = (ui.0.now)().map_or(0, |dt| dt.to_unix() / 60);
                        ui.0.state.borrow_mut().snooze_alarm(id, epoch_min, DEFAULT_SNOOZE_MINUTES);
                        ui.render();
                        ui.sync_background_tick();
                    });
                });
                let dismiss = gtk4::Button::builder().label("Dismiss").css_classes(["flat-button"]).build();
                let weak = Rc::downgrade(&self.0);
                dismiss.connect_clicked(move |_| {
                    Self::with(&weak, |ui| {
                        ui.0.state.borrow_mut().dismiss_alarm(id);
                        ui.render();
                        ui.sync_background_tick();
                    });
                });
                row.append(&snooze);
                row.append(&dismiss);
            } else {
                let toggle = gtk4::Switch::builder().active(alarm.enabled).valign(gtk4::Align::Center).build();
                let weak = Rc::downgrade(&self.0);
                toggle.connect_state_set(move |_, active| {
                    Self::with(&weak, |ui| {
                        ui.0.state.borrow_mut().set_alarm_enabled(id, active);
                        ui.sync_background_tick();
                    });
                    glib::Propagation::Proceed
                });
                row.append(&toggle);
            }

            let del = gtk4::Button::from_icon_name("window-close-symbolic");
            del.add_css_class("flat-button");
            del.set_tooltip_text(Some("Delete Alarm"));
            let weak = Rc::downgrade(&self.0);
            del.connect_clicked(move |_| {
                Self::with(&weak, |ui| {
                    ui.0.state.borrow_mut().delete_alarm(id);
                    ui.render();
                    ui.sync_background_tick();
                });
            });
            row.append(&del);
            self.0.alarms_list.append(&row);
        }
    }

    fn sync_background_tick(&self) {
        let needed = self.0.state.borrow().needs_background_tick();
        let has_tick = self.0.bg_tick.borrow().is_some();
        if needed && !has_tick {
            let weak = Rc::downgrade(&self.0);
            let source = glib::timeout_add_seconds_local(1, move || {
                let Some(inner) = weak.upgrade() else {
                    return glib::ControlFlow::Break;
                };
                let ui = Self(inner);
                ui.on_second();
                if ui.0.state.borrow().needs_background_tick() {
                    glib::ControlFlow::Continue
                } else {
                    ui.0.bg_tick.borrow_mut().take();
                    glib::ControlFlow::Break
                }
            });
            self.0.bg_tick.replace(Some(source));
        } else if !needed && let Some(source) = self.0.bg_tick.borrow_mut().take() {
            source.remove();
        }
    }

    fn on_second(&self) {
        let completed_timers = self.0.state.borrow_mut().tick_timers(1);
        for (_, label) in completed_timers {
            notify_alert("Timer finished", &label);
        }
        if let Some(now) = (self.0.now)() {
            let hour = u8::try_from(now.hour()).unwrap_or(0);
            let minute = u8::try_from(now.minute()).unwrap_or(0);
            let weekday = usize::try_from(now.day_of_week().saturating_sub(1)).unwrap_or(0);
            let epoch_min = now.to_unix() / 60;
            let fired_alarms = self.0.state.borrow_mut().check_alarms(hour, minute, weekday, epoch_min);
            for (_, msg) in fired_alarms {
                notify_alert("Alarm", &msg);
            }
        }
        if self.0.active_tab.get() != ClockTab::Clock {
            self.render();
        }
    }

    fn with(weak: &Weak<ToolsInner>, f: impl FnOnce(&Self)) {
        if let Some(inner) = weak.upgrade() {
            f(&Self(inner));
        }
    }
}

fn build_timers_page() -> (gtk4::Box, gtk4::Box, Vec<(u64, gtk4::Button)>, gtk4::SpinButton, gtk4::Entry, gtk4::Button)
{
    let page = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(10)
        .css_classes(["clock-tools-box"])
        .build();
    let presets_row =
        gtk4::Box::builder().orientation(gtk4::Orientation::Horizontal).spacing(6).halign(gtk4::Align::Center).build();
    let mut presets = Vec::with_capacity(TIMER_PRESETS.len());
    for &(text, secs) in TIMER_PRESETS {
        let btn = gtk4::Button::builder().label(text).css_classes(["clock-preset-btn"]).build();
        btn.update_property(&[gtk4::accessible::Property::Label(&format!("Start {text} timer"))]);
        presets_row.append(&btn);
        presets.push((secs, btn));
    }
    page.append(&presets_row);

    let custom_row = gtk4::Box::builder().orientation(gtk4::Orientation::Horizontal).spacing(6).build();
    let mins = gtk4::SpinButton::with_range(1.0, 240.0, 1.0);
    mins.set_value(5.0);
    mins.set_width_chars(3);
    mins.set_tooltip_text(Some("Minutes"));
    let label_entry = gtk4::Entry::builder().placeholder_text("Timer Label…").width_chars(8).hexpand(true).build();
    let add_btn = gtk4::Button::builder().label("Start").css_classes(["clock-preset-btn"]).build();
    add_btn.update_property(&[gtk4::accessible::Property::Label("Start custom timer")]);
    custom_row.append(&mins);
    custom_row.append(&label_entry);
    custom_row.append(&add_btn);
    page.append(&custom_row);

    let list = gtk4::Box::builder().orientation(gtk4::Orientation::Vertical).spacing(6).vexpand(true).build();
    page.append(&list);
    (page, list, presets, mins, label_entry, add_btn)
}

#[allow(clippy::type_complexity)]
fn build_alarms_page()
-> (gtk4::Box, gtk4::Box, gtk4::SpinButton, gtk4::SpinButton, gtk4::Entry, [gtk4::ToggleButton; 7], gtk4::Button) {
    let page = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(8)
        .css_classes(["clock-tools-box"])
        .build();
    let time_row =
        gtk4::Box::builder().orientation(gtk4::Orientation::Horizontal).spacing(6).halign(gtk4::Align::Center).build();
    let hour_spin = gtk4::SpinButton::with_range(0.0, 23.0, 1.0);
    hour_spin.set_value(7.0);
    hour_spin.set_width_chars(2);
    hour_spin.set_wrap(true);
    hour_spin.set_tooltip_text(Some("Hour (0-23)"));
    let min_spin = gtk4::SpinButton::with_range(0.0, 59.0, 1.0);
    min_spin.set_value(0.0);
    min_spin.set_width_chars(2);
    min_spin.set_wrap(true);
    min_spin.set_tooltip_text(Some("Minute (0-59)"));
    time_row.append(&hour_spin);
    time_row.append(&gtk4::Label::new(Some(":")));
    time_row.append(&min_spin);
    page.append(&time_row);

    let add_row = gtk4::Box::builder().orientation(gtk4::Orientation::Horizontal).spacing(6).build();
    let label_entry = gtk4::Entry::builder().placeholder_text("Alarm Label…").width_chars(8).hexpand(true).build();
    let add_btn = gtk4::Button::builder().label("Add").css_classes(["clock-preset-btn"]).build();
    add_btn.update_property(&[gtk4::accessible::Property::Label("Add alarm")]);
    add_row.append(&label_entry);
    add_row.append(&add_btn);
    page.append(&add_row);

    let days_row =
        gtk4::Box::builder().orientation(gtk4::Orientation::Horizontal).spacing(4).halign(gtk4::Align::Center).build();
    let day_toggles = std::array::from_fn(|idx| {
        let btn = gtk4::ToggleButton::builder().label(DAY_LETTERS[idx]).css_classes(["clock-day-chip"]).build();
        days_row.append(&btn);
        btn
    });
    page.append(&days_row);

    let list = gtk4::Box::builder().orientation(gtk4::Orientation::Vertical).spacing(6).vexpand(true).build();
    page.append(&list);
    (page, list, hour_spin, min_spin, label_entry, day_toggles, add_btn)
}

fn build_footer_bar() -> (gtk4::Box, [(ClockTab, gtk4::Button); 3]) {
    let row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(12)
        .halign(gtk4::Align::Center)
        .css_classes(["clock-footer"])
        .build();
    let make = |tab: ClockTab| {
        let area = gtk4::DrawingArea::builder().content_width(20).content_height(20).build();
        let btn = gtk4::Button::builder()
            .child(&area)
            .tooltip_text(tab.label())
            .hexpand(false)
            .halign(gtk4::Align::Center)
            .css_classes(["clock-footer-btn"])
            .build();
        btn.update_property(&[gtk4::accessible::Property::Label(tab.label())]);
        row.append(&btn);
        (tab, btn)
    };
    let buttons = [make(ClockTab::Clock), make(ClockTab::Timers), make(ClockTab::Alarms)];
    (row, buttons)
}

fn clear_box(container: &gtk4::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

/// Draw crisp Fluent UI 24px-grid vector icons matching the Power flyout's footer row.
fn draw_tab_icon(cr: &cairo::Context, width: f64, height: f64, tab: ClockTab, active_dot: bool) {
    let (r, g, b) = theming::current().map_or((0.88, 0.75, 0.72), |t| {
        (f64::from(t.hi.r) / 255.0, f64::from(t.hi.g) / 255.0, f64::from(t.hi.b) / 255.0)
    });
    let _ = cr.save();
    cr.scale(width / 24.0, height / 24.0);
    cr.set_source_rgb(r, g, b);
    cr.set_line_width(1.9);
    cr.set_line_cap(cairo::LineCap::Round);
    cr.set_line_join(cairo::LineJoin::Round);

    match tab {
        ClockTab::Clock => {
            cr.arc(12.0, 12.0, 8.5, 0.0, std::f64::consts::TAU);
            let _ = cr.stroke();
            cr.move_to(12.0, 7.0);
            cr.line_to(12.0, 12.0);
            cr.line_to(15.5, 14.0);
            let _ = cr.stroke();
        }
        ClockTab::Timers => {
            // Stopwatch glyph
            cr.move_to(9.5, 3.0);
            cr.line_to(14.5, 3.0);
            let _ = cr.stroke();
            cr.arc(12.0, 13.5, 7.5, 0.0, std::f64::consts::TAU);
            let _ = cr.stroke();
            cr.move_to(12.0, 13.5);
            cr.line_to(15.2, 10.3);
            let _ = cr.stroke();
        }
        ClockTab::Alarms => {
            // Alarm bell glyph
            cr.arc(12.0, 13.0, 7.2, 0.0, std::f64::consts::TAU);
            let _ = cr.stroke();
            cr.move_to(12.0, 9.0);
            cr.line_to(12.0, 13.0);
            cr.line_to(14.5, 14.5);
            let _ = cr.stroke();
            // Twin top bells
            cr.move_to(5.0, 6.8);
            cr.line_to(8.0, 4.2);
            cr.move_to(19.0, 6.8);
            cr.line_to(16.0, 4.2);
            let _ = cr.stroke();
        }
    }

    if active_dot {
        let (dr, dg, db) = active_dot_rgb(theming::current().as_ref());
        cr.set_source_rgb(dr, dg, db);
        cr.arc(20.0, 4.5, 2.5, 0.0, std::f64::consts::TAU);
        let _ = cr.fill();
    }
    let _ = cr.restore();
}

/// Active timer/alarm indicator dot colour derived from the current theme (`#d79aa3` in Rose Gold).
fn active_dot_rgb(theme: Option<&Theme>) -> (f64, f64, f64) {
    let Some(theme) = theme else { return (0.84, 0.60, 0.64) };
    if theme.key == recolour::SOURCE_THEME {
        return (0.84, 0.60, 0.64);
    }
    let c = theme.accent.mix(theme.accent_text, 0.45);
    (f64::from(c.r) / 255.0, f64::from(c.g) / 255.0, f64::from(c.b) / 255.0)
}
