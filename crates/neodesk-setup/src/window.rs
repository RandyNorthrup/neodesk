// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! 7-step frosted-glass GTK 4 First-Run Setup & Data Restore Wizard window for `neodesk-setup`.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc;

use gtk::prelude::*;
use gtk::{gdk, glib, pango};
use neodesk_core::helper;
use neodesk_core::theme::render::neodesk_css::{APP_CHROME_CLASS, render_app_chrome};
use neodesk_core::theme::{model as theme_model, recolour};
use neodesk_core::{paths, responsive};

use crate::migrate::{self, MigrationOutcome, MigrationProgress};
use crate::model::{
    LOCK_TIMEOUT_PRESETS, SetupChoices, apply_choices, discover_wallpapers, install_mandatory_components,
    mark_complete, missing_host_components,
};
use crate::restore_ui::RestoreStepController;

const DEFAULT_WIDTH: i32 = 820;
const DEFAULT_HEIGHT: i32 = 600;
const TOTAL_STEPS: usize = 7;
const RESTORE_STEP_INDEX: usize = 5;
/// How often the window polls the mandatory-component install status.
const STATUS_POLL: std::time::Duration = std::time::Duration::from_millis(120);

const CSS: &str = r"
window.setup-app { background: radial-gradient(circle at 20% 15%, #2c1820 0%, #140c0f 75%); color: #f5e0dc; }
.setup-card { background: rgba(28, 16, 20, 0.95); border: 1px solid rgba(183, 110, 121, 0.38);
              border-radius: 18px; padding: 26px 32px; margin: 22px; }
.setup-step-tag { font-size: 9pt; font-weight: bold; letter-spacing: 0.08em; color: #d4949f; }
.setup-heading { font-size: 20pt; font-weight: bold; color: #fdf2f0; margin-top: 2px; }
.setup-sub { font-size: 10.5pt; color: rgba(224, 191, 184, 0.72); margin-bottom: 14px; }
.setup-row { background: rgba(255, 255, 255, 0.05); border: 1px solid rgba(183, 110, 121, 0.22);
             border-radius: 11px; padding: 12px 16px; }
window.setup-app button.setup-theme-btn { background: rgba(255, 255, 255, 0.06); color: #f5e0dc;
                   border: 1px solid rgba(183, 110, 121, 0.26); border-radius: 10px;
                   padding: 10px 14px; box-shadow: none; }
window.setup-app button.setup-theme-btn:hover { background: rgba(224, 191, 184, 0.14); }
window.setup-app button.setup-theme-btn.selected { background: rgba(183, 110, 121, 0.34); border-color: #d4949f; font-weight: bold; }
window.setup-app button.setup-nav-btn { background: rgba(255, 255, 255, 0.08); color: #f5e0dc;
                 border: 1px solid rgba(183, 110, 121, 0.28); border-radius: 10px;
                 padding: 8px 18px; box-shadow: none; }
window.setup-app button.setup-nav-btn:hover { background: rgba(224, 191, 184, 0.16); }
window.setup-app button.setup-primary-btn { background: #b76e79; color: #160c0f; font-weight: bold; border: none;
                     border-radius: 10px; padding: 8px 22px; box-shadow: none; }
window.setup-app button.setup-primary-btn:hover { background: #c98591; }
.setup-shortcut { font-family: monospace; font-size: 9.5pt; color: #f0d4cf;
                  background: rgba(183, 110, 121, 0.22); border-radius: 6px; padding: 3px 8px; }
.setup-error { color: #f59ba3; font-size: 9.5pt; font-weight: 600; }
window.setup-app flowboxchild { padding: 0; background: transparent; border: none; outline: none; }
window.setup-app flowboxchild:selected { background: transparent; }
window.setup-app.density-compact .setup-card,
window.setup-app.tier-compact .setup-card { padding: 14px 16px; margin: 8px; border-radius: 14px; }
window.setup-app.density-compact .setup-heading,
window.setup-app.tier-compact .setup-heading { font-size: 16pt; }
window.setup-app.tier-compact button.setup-nav-btn { padding: 6px 12px; }
window.setup-app.tier-compact button.setup-primary-btn { padding: 6px 14px; }
window.setup-app.tier-compact button.setup-theme-btn { padding: 7px 10px; }
";

/// Choose the GTK dark/light interface color scheme matching `theme_name` so native GTK 4 controls
/// (dropdowns, switches, checkbuttons) match NeoDesk's theme even on a fresh first boot (`#114`).
#[must_use]
pub fn color_scheme_for_theme(theme_name: &str) -> gtk::InterfaceColorScheme {
    let is_light = theme_model::builtin(theme_name).is_ok_and(|t| t.bg.luminance() > 0.4);
    if is_light { gtk::InterfaceColorScheme::Light } else { gtk::InterfaceColorScheme::Dark }
}

/// Install or live-update the theme-recoloured CSS provider and GTK color scheme on `display`.
pub fn apply_theme_css(provider: &gtk::CssProvider, theme_name: &str) {
    if let Some(settings) = gtk::Settings::default() {
        settings.set_gtk_interface_color_scheme(color_scheme_for_theme(theme_name));
    }
    let theme = theme_model::builtin(theme_name).or_else(|_| theme_model::builtin("slate")).ok();
    let css = if let Some(active) = theme.as_ref() {
        let chrome = render_app_chrome(active);
        let app_css = recolour::recolour(CSS, active).unwrap_or_else(|_| CSS.to_owned());
        format!("{chrome}\n{app_css}")
    } else {
        CSS.to_owned()
    };
    provider.load_from_string(&css);
}

enum TransferMsg {
    Tick(MigrationProgress),
    Done(MigrationOutcome),
}

/// Top-level NeoDesk First-Run Setup Wizard controller.
pub struct SetupWindow {
    window: gtk::ApplicationWindow,
    provider: gtk::CssProvider,
    choices: RefCell<SetupChoices>,
    step: Cell<usize>,
    stack: gtk::Stack,
    step_lbl: gtk::Label,
    back_btn: gtk::Button,
    skip_btn: gtk::Button,
    next_btn: gtk::Button,
    error_lbl: gtk::Label,
    summary_lbl: gtk::Label,
    progress_bar: gtk::ProgressBar,
    progress_lbl: gtk::Label,
    restore_only: bool,
    transfer_running: Cell<bool>,
    restore: Rc<RestoreStepController>,
}

impl SetupWindow {
    /// Build and present the Setup & Data Restore Wizard window.
    pub fn open(app: &gtk::Application, restore_only: bool) {
        let provider = gtk::CssProvider::new();
        apply_theme_css(&provider, "slate");
        if let Some(display) = gdk::Display::default() {
            gtk::style_context_add_provider_for_display(&display, &provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
        }

        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .title("Welcome to NeoDesk")
            .default_width(DEFAULT_WIDTH)
            .default_height(DEFAULT_HEIGHT)
            .css_classes([APP_CHROME_CLASS, "setup-app"])
            .build();

        let card = gtk::Box::new(gtk::Orientation::Vertical, 10);
        card.add_css_class("setup-card");
        card.set_halign(gtk::Align::Fill);
        card.set_valign(gtk::Align::Center);
        card.set_hexpand(true);
        card.set_vexpand(true);

        let step_lbl = gtk::Label::builder().halign(gtk::Align::Start).css_classes(["setup-step-tag"]).build();
        let stack = gtk::Stack::new();
        stack.set_vexpand(true);
        stack.set_hhomogeneous(false);
        stack.set_vhomogeneous(false);
        let error_lbl = gtk::Label::builder().halign(gtk::Align::Start).wrap(true).css_classes(["setup-error"]).build();

        let WizardFooter { container: footer, back_btn, skip_btn, spacer, next_btn } =
            build_wizard_footer(restore_only);

        let summary_lbl = gtk::Label::builder().halign(gtk::Align::Start).wrap(true).build();
        let progress_bar = gtk::ProgressBar::builder().hexpand(true).visible(false).build();
        let progress_lbl = gtk::Label::builder()
            .halign(gtk::Align::Start)
            .wrap(true)
            .visible(false)
            .css_classes(["setup-sub"])
            .build();

        card.append(&step_lbl);
        card.append(&stack);
        card.append(&progress_bar);
        card.append(&progress_lbl);
        card.append(&error_lbl);
        card.append(&footer);

        let scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vscrollbar_policy(gtk::PolicyType::Automatic)
            .propagate_natural_width(false)
            .hexpand(true)
            .vexpand(true)
            .child(&card)
            .build();
        window.set_child(Some(&scroller));

        let (restore_page, restore) = RestoreStepController::build(&window);
        let next_btn_resp = next_btn.clone();

        let state = Rc::new(Self {
            window,
            provider,
            choices: RefCell::new(SetupChoices::default()),
            step: Cell::new(if restore_only { RESTORE_STEP_INDEX } else { 0 }),
            stack,
            step_lbl,
            back_btn,
            skip_btn,
            next_btn,
            error_lbl,
            summary_lbl,
            progress_bar,
            progress_lbl,
            restore_only,
            transfer_running: Cell::new(false),
            restore,
        });

        let (security_page, security_row) = build_step_security(&state);
        state.stack.add_named(&build_step_appearance(&state), Some("step-0"));
        state.stack.add_named(&build_step_wallpaper(&state), Some("step-1"));
        state.stack.add_named(&build_step_time_display(&state), Some("step-2"));
        state.stack.add_named(&security_page, Some("step-3"));
        state.stack.add_named(&build_step_components(), Some("step-4"));
        state.stack.add_named(&restore_page, Some("step-5"));
        state.stack.add_named(&build_step_ready(&state), Some("step-6"));

        wire_setup_responsive(&state.window, &card, &footer, &spacer, &next_btn_resp, vec![security_row]);
        wire_wizard_navigation(&state);
        state.sync_step();
        state.window.present();
    }

    fn sync_step(&self) {
        let idx = self.step.get();
        let min_step = if self.restore_only { RESTORE_STEP_INDEX } else { 0 };
        if self.restore_only {
            let sub = idx.saturating_sub(RESTORE_STEP_INDEX) + 1;
            self.step_lbl.set_label(&format!("TRANSFER ASSISTANT · STEP {sub} OF 2"));
        } else {
            self.step_lbl.set_label(&format!("STEP {} OF {TOTAL_STEPS}", idx + 1));
        }
        self.stack.set_visible_child_name(&format!("step-{idx}"));
        self.back_btn.set_sensitive(idx > min_step && !self.transfer_running.get());
        self.skip_btn.set_sensitive(!self.transfer_running.get());
        let has_plan = self.restore.build_plan().is_some();
        let finish_label = if has_plan {
            "Transfer & Finish"
        } else if self.restore_only {
            "Close"
        } else {
            "Apply & Finish"
        };
        self.next_btn.set_label(if idx + 1 == TOTAL_STEPS { finish_label } else { "Next" });
        self.error_lbl.set_label("");
        if idx + 1 == TOTAL_STEPS {
            self.refresh_summary();
        }
    }

    fn refresh_summary(&self) {
        let c = self.choices.borrow();
        let transfer_txt = self.restore.summary_line();
        if self.restore_only {
            self.summary_lbl.set_label(&format!("Data transfer: {transfer_txt}"));
            return;
        }
        let wp = c
            .wallpaper
            .as_ref()
            .map_or_else(|| "Theme-matched Arc Burst Eclipse".to_owned(), |p| format_wallpaper_label(p));
        let lock_txt =
            if c.lock_timeout_s == 0 { "Never".to_owned() } else { format!("{} min", c.lock_timeout_s / 60) };
        let total = helper::MANDATORY_SYSTEM_PACKAGES.len();
        let missing_count = missing_host_components().len();
        let installed_count = total - missing_count;
        let comp_txt = if missing_count == 0 {
            format!("Ready ({installed_count}/{total})")
        } else {
            format!("{installed_count}/{total} installed ({missing_count} missing)")
        };
        self.summary_lbl.set_label(&format!(
            "Theme: {}\nAnimations: {}\nWallpaper: {}\nNight Light: {}\nLock timeout: {} · Fingerprint: {}\nSystem components: {comp_txt}\nData transfer: {transfer_txt}",
            c.theme,
            c.animations,
            wp,
            if c.night_light { "Enabled" } else { "Off" },
            lock_txt,
            if c.fingerprint { "Enabled" } else { "Off" },
        ));
    }

    fn finish(self: &Rc<Self>) {
        if self.transfer_running.get() {
            return;
        }
        let Ok(dirs) = paths::resolve() else {
            self.error_lbl.set_label("Could not resolve XDG configuration directories");
            return;
        };
        let apply_system_theme = if self.restore_only {
            None
        } else {
            let choices = self.choices.borrow().clone();
            if let Err(err) = apply_choices(&dirs, &choices) {
                self.error_lbl.set_label(&err);
                return;
            }
            if let Some(comp) = neodesk_core::compositor::neodesk::NeoDeskComp::from_env() {
                let _ = comp.reload_config();
            }
            Some((choices.theme, if choices.clock_24h { "24h" } else { "12h" }))
        };

        let plan = self.restore.build_plan();
        if plan.is_none() && apply_system_theme.is_none() {
            self.restore.cleanup_untransferred();
            self.window.close();
            return;
        }

        self.transfer_running.set(true);
        self.back_btn.set_sensitive(false);
        self.next_btn.set_sensitive(false);
        self.skip_btn.set_sensitive(false);
        self.progress_bar.set_visible(true);
        self.progress_bar.set_fraction(0.05);
        self.progress_lbl.set_visible(true);
        self.progress_lbl.set_label(if plan.is_some() {
            "Applying theme and starting transfer…"
        } else {
            "Applying desktop and boot splash theme…"
        });

        let Some(plan) = plan else {
            // Keep `neodesk-setup` alive while `pkexec neodesk-helper plymouth-theme` authorizes
            // with polkitd and writes Plymouth/greeter settings; closing early aborts polkitd (`#133`).
            let (tx, rx) = mpsc::channel::<()>();
            std::thread::spawn(move || {
                if let Some((theme, clock_fmt)) = apply_system_theme {
                    apply_system_theme_and_clock(&theme, clock_fmt);
                }
                let _ = tx.send(());
            });
            let s = Rc::clone(self);
            glib::timeout_add_local(STATUS_POLL, move || {
                if rx.try_recv().is_ok() {
                    s.transfer_running.set(false);
                    s.progress_bar.set_fraction(1.0);
                    s.restore.cleanup_untransferred();
                    s.window.close();
                    return glib::ControlFlow::Break;
                }
                s.progress_bar.pulse();
                glib::ControlFlow::Continue
            });
            return;
        };

        let (tx, rx) = mpsc::channel::<TransferMsg>();
        std::thread::spawn(move || {
            if let Some((theme, clock_fmt)) = apply_system_theme {
                apply_system_theme_and_clock(&theme, clock_fmt);
            }
            let outcome = migrate::execute_migration(&plan, &dirs, true, |tick| {
                let _ = tx.send(TransferMsg::Tick(tick));
            });
            let _ = tx.send(TransferMsg::Done(outcome));
        });

        let s = Rc::clone(self);
        glib::timeout_add_local(STATUS_POLL, move || {
            while let Ok(msg) = rx.try_recv() {
                match msg {
                    TransferMsg::Tick(tick) => {
                        s.progress_bar.set_fraction(tick.fraction);
                        s.progress_lbl.set_label(&tick.message);
                    }
                    TransferMsg::Done(outcome) => {
                        s.transfer_running.set(false);
                        s.progress_bar.set_fraction(1.0);
                        s.progress_lbl.set_label(&format!(
                            "Restored {} file(s) ({}) · {} account(s) · {} app(s) ready. Summary saved to Desktop.",
                            outcome.files_copied,
                            migrate::format_bytes(outcome.bytes_copied),
                            outcome.users_restored.len(),
                            outcome.apps_installed.len().saturating_add(outcome.windows_apps_imported.len()),
                        ));
                        s.next_btn.set_label("Done");
                        s.next_btn.set_sensitive(true);
                        let win_close = s.window.clone();
                        glib::timeout_add_local_once(std::time::Duration::from_millis(1400), move || {
                            win_close.close();
                        });
                        return glib::ControlFlow::Break;
                    }
                }
            }
            glib::ControlFlow::Continue
        });
    }
}

struct WizardFooter {
    container: gtk::Box,
    back_btn: gtk::Button,
    skip_btn: gtk::Button,
    spacer: gtk::Box,
    next_btn: gtk::Button,
}

/// Apply `clock-format` and run `pkexec neodesk-helper plymouth-theme <theme>` synchronously while
/// the caller stays alive so `polkitd` can verify the subject PID (`#133`).
fn apply_system_theme_and_clock(theme: &str, clock_fmt: &str) {
    let _ = std::process::Command::new("gsettings")
        .args(["set", "org.gnome.desktop.interface", "clock-format", clock_fmt])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    if std::path::Path::new(helper::HELPER).is_file() {
        let _ = std::process::Command::new(helper::PKEXEC)
            .args([helper::HELPER, "plymouth-theme", theme])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
}

fn build_wizard_footer(restore_only: bool) -> WizardFooter {
    let container = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let footer_left = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let back_btn = gtk::Button::builder().label("Back").css_classes(["setup-nav-btn"]).build();
    let skip_btn =
        gtk::Button::builder().label("Skip for now").visible(!restore_only).css_classes(["setup-nav-btn"]).build();
    footer_left.append(&back_btn);
    footer_left.append(&skip_btn);
    let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    let next_btn = gtk::Button::builder().label("Next").css_classes(["setup-primary-btn"]).build();
    container.append(&footer_left);
    container.append(&spacer);
    container.append(&next_btn);
    WizardFooter { container, back_btn, skip_btn, spacer, next_btn }
}

fn wire_wizard_navigation(state: &Rc<SetupWindow>) {
    let s_close = Rc::clone(state);
    state.window.connect_close_request(move |_| {
        if !s_close.transfer_running.get() {
            s_close.restore.cleanup_untransferred();
            if !s_close.restore_only
                && let Ok(dirs) = paths::resolve()
            {
                let _ = mark_complete(&dirs);
            }
        }
        glib::Propagation::Proceed
    });

    let s_skip = Rc::clone(state);
    state.skip_btn.connect_clicked(move |_| {
        if s_skip.transfer_running.get() {
            return;
        }
        if let Ok(dirs) = paths::resolve() {
            let _ = mark_complete(&dirs);
        }
        s_skip.restore.cleanup_untransferred();
        s_skip.window.close();
    });

    let s_back = Rc::clone(state);
    state.back_btn.connect_clicked(move |_| {
        let cur = s_back.step.get();
        let min_step = if s_back.restore_only { RESTORE_STEP_INDEX } else { 0 };
        if cur > min_step {
            s_back.step.set(cur - 1);
            s_back.sync_step();
        }
    });
    let s_next = Rc::clone(state);
    state.next_btn.connect_clicked(move |_| {
        let cur = s_next.step.get();
        if cur + 1 < TOTAL_STEPS {
            s_next.step.set(cur + 1);
            s_next.sync_step();
        } else {
            s_next.finish();
        }
    });
}

fn wire_setup_responsive(
    window: &gtk::ApplicationWindow,
    card: &gtk::Box,
    footer: &gtk::Box,
    spacer: &gtk::Box,
    next_btn: &gtk::Button,
    reflow_rows: Vec<gtk::Box>,
) {
    let apply_layout = {
        let card_ref = card.clone();
        let footer_ref = footer.clone();
        let spacer_ref = spacer.clone();
        let next_ref = next_btn.clone();
        move |win: &gtk::ApplicationWindow, w: i32, h: i32| {
            if w <= 0 || h <= 0 {
                return;
            }
            let gutter = if w <= 560 { 10 } else { 24 };
            let target_w = responsive::centered_clamp_width(w, 260, 760, gutter);
            let mx = ((w - target_w) / 2).max(gutter);
            card_ref.set_margin_start(mx);
            card_ref.set_margin_end(mx);
            let narrow = w < 520;
            footer_ref.set_orientation(if narrow { gtk::Orientation::Vertical } else { gtk::Orientation::Horizontal });
            spacer_ref.set_visible(!narrow);
            next_ref.set_halign(if narrow { gtk::Align::Fill } else { gtk::Align::End });
            let row_orient = if narrow { gtk::Orientation::Vertical } else { gtk::Orientation::Horizontal };
            for row in &reflow_rows {
                row.set_orientation(row_orient);
            }
            for cls in responsive::ALL_LAYOUT_CLASSES {
                win.remove_css_class(cls);
            }
            win.add_css_class(responsive::Density::for_size(w, h).css_class());
            win.add_css_class(responsive::WidthTier::for_width(w).css_class());
        }
    };
    let apply_realize = apply_layout.clone();
    window.connect_realize(move |win| {
        if let Some(surface) = win.surface() {
            let w_ref = win.clone();
            let apply = apply_realize.clone();
            let last = Cell::new((0_i32, 0_i32));
            surface.connect_layout(move |_, w, h| {
                if w > 0 && h > 0 && last.get() != (w, h) {
                    last.set((w, h));
                    apply(&w_ref, w, h);
                }
            });
        }
    });
    window.connect_map(move |win| {
        let w_ref = win.clone();
        let apply = apply_layout.clone();
        glib::idle_add_local_once(move || {
            let w = w_ref.width();
            let h = w_ref.height();
            if w > 0 && h > 0 {
                apply(&w_ref, w, h);
            }
        });
    });
}

fn step_header(title: &str, subtitle: &str) -> gtk::Box {
    let bx = gtk::Box::new(gtk::Orientation::Vertical, 4);
    bx.append(
        &gtk::Label::builder()
            .label(title)
            .halign(gtk::Align::Start)
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(pango::WrapMode::WordChar)
            .css_classes(["setup-heading"])
            .build(),
    );
    bx.append(
        &gtk::Label::builder()
            .label(subtitle)
            .halign(gtk::Align::Start)
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(pango::WrapMode::WordChar)
            .css_classes(["setup-sub"])
            .build(),
    );
    bx
}

fn toggle_row(title: &str, initial: bool, on_toggle: impl Fn(bool) + 'static) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    row.add_css_class("setup-row");
    let lbl = gtk::Label::builder()
        .label(title)
        .halign(gtk::Align::Start)
        .xalign(0.0)
        .hexpand(true)
        .wrap(true)
        .wrap_mode(pango::WrapMode::WordChar)
        .build();
    let sw = gtk::Switch::builder().active(initial).valign(gtk::Align::Center).build();
    sw.update_property(&[gtk::accessible::Property::Label(title)]);
    sw.connect_state_set(move |_, active| {
        on_toggle(active);
        glib::Propagation::Proceed
    });
    row.append(&lbl);
    row.append(&sw);
    row
}

fn build_step_appearance(state: &Rc<SetupWindow>) -> gtk::Box {
    let page = gtk::Box::new(gtk::Orientation::Vertical, 12);
    page.append(&step_header(
        "Choose Your Glass Theme",
        "NeoDesk styles your dock, bar, launcher, lock screen, and apps in real time.",
    ));

    let flow = gtk::FlowBox::new();
    flow.set_selection_mode(gtk::SelectionMode::None);
    flow.set_column_spacing(8);
    flow.set_row_spacing(8);
    flow.set_max_children_per_line(5);

    let themes = theme_model::all_builtin().unwrap_or_default();
    let buttons: Rc<RefCell<Vec<(String, gtk::Button)>>> = Rc::new(RefCell::new(Vec::new()));
    for theme in themes {
        let btn = gtk::Button::builder().label(&theme.name).css_classes(["setup-theme-btn"]).build();
        if theme.key == "slate" {
            btn.add_css_class("selected");
        }
        buttons.borrow_mut().push((theme.key.clone(), btn.clone()));
        let s = Rc::clone(state);
        let btns = Rc::clone(&buttons);
        let key = theme.key.clone();
        btn.connect_clicked(move |_| {
            s.choices.borrow_mut().theme.clone_from(&key);
            apply_theme_css(&s.provider, &key);
            for (k, b) in btns.borrow().iter() {
                if *k == key {
                    b.add_css_class("selected");
                } else {
                    b.remove_css_class("selected");
                }
            }
        });
        flow.append(&btn);
    }
    page.append(&flow);

    let s = Rc::clone(state);
    page.append(&toggle_row("Reduce Desktop Animations", false, move |on| {
        (if on { "reduced" } else { "full" }).clone_into(&mut s.choices.borrow_mut().animations);
    }));
    page
}

/// Format a wallpaper file path into a clean display name (e.g. `neodesk-forest-green.png` → `"Forest Green"`).
#[must_use]
pub fn format_wallpaper_label(path: &std::path::Path) -> String {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .or_else(|| path.file_name().and_then(|s| s.to_str()))
        .unwrap_or("Wallpaper");
    let stripped = stem.strip_prefix("neodesk-").or_else(|| stem.strip_prefix("neodesk_")).unwrap_or(stem);
    let words: Vec<String> = stripped
        .split(['-', '_'])
        .filter(|w| !w.is_empty())
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                Some(first) => {
                    let mut out = first.to_uppercase().to_string();
                    out.push_str(chars.as_str());
                    out
                }
                None => String::new(),
            }
        })
        .collect();
    if words.is_empty() { stem.to_owned() } else { words.join(" ") }
}

fn build_step_wallpaper(state: &Rc<SetupWindow>) -> gtk::Box {
    let page = gtk::Box::new(gtk::Orientation::Vertical, 12);
    page.append(&step_header("Pick a Wallpaper", "Applied to both your NeoDesk desktop and the native lock screen."));

    let home = paths::resolve().map_or_else(|_| PathBuf::from("/"), |d| d.home);
    let wallpapers = discover_wallpapers(&home);
    let mut names = vec!["Keep Current Wallpaper".to_owned()];
    for wp in &wallpapers {
        names.push(format_wallpaper_label(wp));
    }
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let drop = gtk::DropDown::new(Some(gtk::StringList::new(&refs)), gtk::Expression::NONE);
    drop.update_property(&[gtk::accessible::Property::Label("Wallpaper")]);
    let s = Rc::clone(state);
    drop.connect_selected_notify(move |dd| {
        let idx = usize::try_from(dd.selected()).unwrap_or(0);
        s.choices.borrow_mut().wallpaper = idx.checked_sub(1).and_then(|i| wallpapers.get(i).cloned());
    });
    page.append(&drop);
    page
}

fn build_step_time_display(state: &Rc<SetupWindow>) -> gtk::Box {
    let page = gtk::Box::new(gtk::Orientation::Vertical, 12);
    page.append(&step_header(
        "Display & Night Light",
        "Keep evening lighting easy on your eyes with native Wayland gamma warmth.",
    ));
    let s1 = Rc::clone(state);
    page.append(&toggle_row("Enable Night Light (21:00 – 07:00)", true, move |on| {
        s1.choices.borrow_mut().night_light = on;
    }));
    let s2 = Rc::clone(state);
    page.append(&toggle_row("Use 24-Hour Clock Format", false, move |on| {
        s2.choices.borrow_mut().clock_24h = on;
    }));
    page
}

fn build_step_security(state: &Rc<SetupWindow>) -> (gtk::Box, gtk::Box) {
    let bio_kind = neodesk_services::fprint::probe_device_kind_blocking();
    let subtitle = match bio_kind {
        neodesk_core::biometric::BiometricKind::TouchId => "Configure automatic idle locking and Touch ID unlock.",
        neodesk_core::biometric::BiometricKind::Fingerprint => {
            "Configure automatic idle locking and fingerprint unlock."
        }
        neodesk_core::biometric::BiometricKind::None => "Configure automatic idle locking.",
    };
    let page = gtk::Box::new(gtk::Orientation::Vertical, 12);
    page.append(&step_header("Security & Lock Screen", subtitle));

    let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    row.add_css_class("setup-row");
    row.append(
        &gtk::Label::builder()
            .label("Auto-Lock After Inactivity")
            .halign(gtk::Align::Start)
            .xalign(0.0)
            .hexpand(true)
            .wrap(true)
            .wrap_mode(pango::WrapMode::WordChar)
            .build(),
    );
    let labels: Vec<&str> = LOCK_TIMEOUT_PRESETS.iter().map(|(_, l)| *l).collect();
    let drop = gtk::DropDown::new(Some(gtk::StringList::new(&labels)), gtk::Expression::NONE);
    drop.update_property(&[gtk::accessible::Property::Label("Auto-Lock Timeout")]);
    let s1 = Rc::clone(state);
    drop.connect_selected_notify(move |dd| {
        let idx = usize::try_from(dd.selected()).unwrap_or(0);
        if let Some(&(secs, _)) = LOCK_TIMEOUT_PRESETS.get(idx) {
            s1.choices.borrow_mut().lock_timeout_s = secs;
        }
    });
    row.append(&drop);
    page.append(&row);

    if let Some(label) = bio_kind.label() {
        let s2 = Rc::clone(state);
        page.append(&toggle_row(&format!("Enable {label} on Lock Screen"), true, move |on| {
            s2.choices.borrow_mut().fingerprint = on;
        }));
    } else {
        state.choices.borrow_mut().fingerprint = false;
    }
    (page, row)
}

fn build_step_components() -> gtk::Box {
    let page = gtk::Box::new(gtk::Orientation::Vertical, 12);
    page.append(&step_header(
        "Mandatory System Components",
        "NeoDesk is a complete desktop system: Windows app runtime, Game Mode, Wayland/XWayland, networking, audio, and screen recording are all mandatory components.",
    ));

    let status_lbl = gtk::Label::builder().halign(gtk::Align::Start).wrap(true).build();
    let list_lbl = gtk::Label::builder().halign(gtk::Align::Start).wrap(true).css_classes(["setup-sub"]).build();
    let install_btn = gtk::Button::builder()
        .label("Install Mandatory Components")
        .halign(gtk::Align::Start)
        .css_classes(["setup-primary-btn"])
        .build();

    let refresh = {
        let status_lbl = status_lbl.clone();
        let list_lbl = list_lbl.clone();
        let install_btn = install_btn.clone();
        move || {
            let total = helper::MANDATORY_SYSTEM_PACKAGES.len();
            let missing = missing_host_components();
            if missing.is_empty() {
                status_lbl
                    .set_label(&format!("All {total}/{total} mandatory NeoDesk system components are installed."));
                list_lbl.set_label(
                    "Ready: Native App Runtime, Display Compatibility, Gaming Scheduler, Display Scaling, Performance Overlay, Network, Bluetooth, Studio Audio, Power, Biometrics, Security, Screen Recording.",
                );
                install_btn.set_visible(false);
            } else {
                status_lbl.set_label(&format!(
                    "{}/{total} mandatory system components installed — {} missing.",
                    total - missing.len(),
                    missing.len()
                ));
                list_lbl.set_label(&format!("Missing mandatory packages: {}", missing.join(", ")));
                install_btn.set_visible(true);
                install_btn.set_sensitive(true);
            }
        }
    };
    refresh();

    let status_ref = status_lbl.clone();
    let btn_ref = install_btn.clone();
    install_btn.connect_clicked(move |_| {
        btn_ref.set_sensitive(false);
        status_ref.set_label("Installing mandatory system components via neodesk-helper…");
        let (tx, rx) = mpsc::channel::<Result<(), String>>();
        std::thread::spawn(move || {
            let _ = tx.send(install_mandatory_components(&helper::run_status));
        });
        let status_done = status_ref.clone();
        let btn_done = btn_ref.clone();
        let refresh_done = refresh.clone();
        glib::timeout_add_local(STATUS_POLL, move || match rx.try_recv() {
            Ok(Ok(())) => {
                refresh_done();
                glib::ControlFlow::Break
            }
            Ok(Err(err)) => {
                status_done.set_label(&format!("Install failed: {err}"));
                btn_done.set_sensitive(true);
                glib::ControlFlow::Break
            }
            Err(mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
            Err(mpsc::TryRecvError::Disconnected) => {
                btn_done.set_sensitive(true);
                glib::ControlFlow::Break
            }
        });
    });

    let card = gtk::Box::new(gtk::Orientation::Vertical, 8);
    card.add_css_class("setup-row");
    card.append(&status_lbl);
    card.append(&list_lbl);
    card.append(&install_btn);
    page.append(&card);
    page
}

fn build_step_ready(state: &Rc<SetupWindow>) -> gtk::Box {
    let page = gtk::Box::new(gtk::Orientation::Vertical, 12);
    page.append(&step_header("Ready to Launch NeoDesk", "Review your setup choices and essential shortcuts:"));

    let summary_box = gtk::Box::new(gtk::Orientation::Vertical, 6);
    summary_box.add_css_class("setup-row");
    summary_box.append(&state.summary_lbl);
    page.append(&summary_box);

    let keys_box = gtk::Box::new(gtk::Orientation::Vertical, 6);
    keys_box.add_css_class("setup-row");
    for (combo, desc) in [
        ("Super", "Open Arc Burst Dock"),
        ("Super + Space", "Open Universal Launcher"),
        ("Super + 1–9", "Swap or Park Workspaces Across Monitors"),
        ("Super + Alt + M", "Toggle Top Bar Slide-Out App Menu"),
        ("Super + Shift + V", "Open Clipboard History"),
        ("Super + Ctrl + V", "Type Clipboard Directly into Any Window"),
        ("Print", "Screenshot & Screen Recording"),
    ] {
        let r = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        r.append(
            &gtk::Label::builder().label(combo).valign(gtk::Align::Center).css_classes(["setup-shortcut"]).build(),
        );
        r.append(
            &gtk::Label::builder()
                .label(desc)
                .halign(gtk::Align::Start)
                .xalign(0.0)
                .hexpand(true)
                .wrap(true)
                .wrap_mode(pango::WrapMode::WordChar)
                .build(),
        );
        keys_box.append(&r);
    }
    page.append(&keys_box);
    page
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_wallpaper_label_strips_prefix_and_extension() {
        assert_eq!(
            format_wallpaper_label(std::path::Path::new("/usr/share/backgrounds/neodesk/neodesk-forest-green.png")),
            "Forest Green"
        );
        assert_eq!(format_wallpaper_label(std::path::Path::new("neodesk-rose-gold.png")), "Rose Gold");
        assert_eq!(format_wallpaper_label(std::path::Path::new("mountain_sunset-4k.jpg")), "Mountain Sunset 4k");
    }
}
