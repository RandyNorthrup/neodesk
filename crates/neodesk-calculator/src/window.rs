// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Windows 11-style Fluent frosted-glass GTK 4 window for NeoDesk Calculator.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib, pango};
use neodesk_core::appmenu::{AppMenuRegistration, MenuEntry, MenuSection};
use neodesk_core::responsive::{self, Density};
use neodesk_core::theme::render::neodesk_css::{self, APP_CHROME_CLASS};
use neodesk_core::theme::{model as theme_model, recolour};
use neodesk_core::{config, paths};

use crate::engine::{
    AngleMode, CATEGORIES, ProgOp, Radix, SimpleDate, WordSize, convert_unit, date_difference, evaluate, format_number,
    format_programmer, prog_apply, units_for,
};

const DEFAULT_WIDTH: i32 = 380;
const DEFAULT_HEIGHT: i32 = 580;

const CSS: &str = r#"
window.calc-app { background: #140c0f; color: #f5e0dc; }

.calc-expr { font-size: 11pt; color: rgba(224, 191, 184, 0.62); padding: 10px 16px 0 16px;
             font-feature-settings: "tnum"; }
.calc-display { font-size: 32pt; font-weight: bold; color: #f8ebe8; padding: 2px 16px 10px 16px;
                font-feature-settings: "tnum"; }
.calc-mem-bar { padding: 0 10px 6px 10px; }
.calc-mem-btn { background: transparent; color: rgba(224, 191, 184, 0.80); border: 1px solid transparent;
                border-radius: 6px; font-size: 9pt; font-weight: bold; min-height: 28px; box-shadow: none; }
.calc-mem-btn:hover { background: rgba(224, 191, 184, 0.12); }
.calc-mem-btn:disabled { color: rgba(224, 191, 184, 0.28); }

.calc-grid { padding: 4px 10px 12px 10px; }
.calc-key { background: rgba(255, 255, 255, 0.065); color: #f8ebe8; border: 1px solid rgba(224, 191, 184, 0.12);
            border-radius: 8px; font-size: 13pt; font-weight: 500; min-height: 46px; box-shadow: none; }
.calc-key:hover { background: rgba(255, 255, 255, 0.11); border-color: rgba(224, 191, 184, 0.24); }
.calc-key:active { background: rgba(183, 110, 121, 0.30); }
.calc-key:disabled { opacity: 0.32; }
.calc-key.fn-key { background: rgba(45, 28, 34, 0.80); font-size: 11.5pt; color: #e8cbc5; }
.calc-key.fn-key:hover { background: rgba(65, 40, 48, 0.88); }
.calc-key.eq-key { background: #b76e79; color: #1a0f12; font-weight: bold; border-color: #b76e79; font-size: 15pt; }
.calc-key.eq-key:hover { background: #c98591; }

.prog-row { background: transparent; border: 1px solid transparent; border-radius: 7px; padding: 4px 12px;
            margin: 1px 10px; box-shadow: none; }
.prog-row:hover { background: rgba(224, 191, 184, 0.08); }
.prog-row.active-radix { background: rgba(183, 110, 121, 0.24); border-left: 3px solid #b76e79; }
.prog-tag { font-size: 9pt; font-weight: bold; color: rgba(224, 191, 184, 0.65); min-width: 38px; }
.prog-val { font-size: 10.5pt; font-family: monospace; color: #f8ebe8; }

.calc-history { background: rgba(24, 14, 18, 0.96); border-left: 1px solid rgba(183, 110, 121, 0.24);
                padding: 10px; min-width: 220px; }
window.calc-app.history-full .calc-history { border-left: none; min-width: 0; }
.history-item { background: transparent; border: 1px solid transparent; border-radius: 8px; padding: 6px 8px; }
.history-item:hover { background: rgba(224, 191, 184, 0.10); }
.history-expr { font-size: 9pt; color: rgba(224, 191, 184, 0.60); }
.history-res { font-size: 13pt; font-weight: bold; color: #f8ebe8; font-feature-settings: "tnum"; }

.panel-card { background: rgba(255, 255, 255, 0.05); border: 1px solid rgba(183, 110, 121, 0.20);
              border-radius: 10px; padding: 14px; margin: 10px 14px; }
.panel-label { font-size: 9pt; font-weight: bold; color: rgba(224, 191, 184, 0.65); }
.panel-result { font-size: 20pt; font-weight: bold; color: #f8ebe8; font-feature-settings: "tnum"; }
.panel-entry { background: rgba(255, 255, 255, 0.07); color: #f8ebe8;
               border: 1px solid rgba(183, 110, 121, 0.28); border-radius: 8px; padding: 6px 10px; }
.calc-stage { padding: 4px; }
.calc-card { background: rgba(30, 18, 22, 0.52); border: 1px solid rgba(183, 110, 121, 0.22);
             border-radius: 16px; padding: 6px 4px; }
window.calc-app.density-compact .calc-stage { padding: 0; }
window.calc-app.density-compact .calc-card { border-radius: 10px; padding: 2px; }
window.calc-app.density-compact .calc-display { font-size: 16pt; padding: 0 8px 2px 8px; }
window.calc-app.density-compact .calc-expr { font-size: 8.5pt; padding: 1px 8px 0 8px; }
window.calc-app.density-compact .calc-grid { padding: 2px 6px 4px 6px; }
window.calc-app.density-compact .calc-key { min-height: 22px; font-size: 10pt; border-radius: 6px; padding: 1px 4px; }
window.calc-app.density-compact .calc-key.eq-key { font-size: 11pt; }
window.calc-app.density-compact .calc-mem-bar { padding: 0 6px 2px 6px; }
window.calc-app.density-compact .calc-mem-btn { min-height: 18px; font-size: 8pt; padding: 1px 4px; }
window.calc-app.density-compact .prog-row { padding: 1px 8px; margin: 0 6px; min-height: 18px; }
window.calc-app.density-compact .prog-tag { font-size: 8pt; min-width: 32px; }
window.calc-app.density-compact .prog-val { font-size: 9pt; }
window.calc-app.density-spacious .calc-display { font-size: 36pt; }
window.calc-app.density-spacious .calc-key { min-height: 52px; font-size: 14pt; }
"#;

const CALC_MENU_PATH: &str = "/org/neodesk/Calculator/Menu";
const CALC_APP_ID: &str = "org.neodesk.Calculator";
const CALC_MENU: &[MenuSection] = &[
    MenuSection {
        id: 10,
        label: "_Mode",
        items: &[
            MenuEntry::Action { id: 101, label: "Standard", shortcut: None },
            MenuEntry::Action { id: 102, label: "Scientific", shortcut: None },
            MenuEntry::Action { id: 103, label: "Programmer", shortcut: None },
            MenuEntry::Action { id: 104, label: "Date Calculation", shortcut: None },
            MenuEntry::Action { id: 105, label: "Unit Converter", shortcut: None },
        ],
    },
    MenuSection {
        id: 20,
        label: "_Edit",
        items: &[
            MenuEntry::Action { id: 201, label: "Copy Result", shortcut: Some(&["Control", "c"]) },
            MenuEntry::Action { id: 202, label: "Clear", shortcut: Some(&["Escape"]) },
        ],
    },
    MenuSection {
        id: 30,
        label: "_View",
        items: &[
            MenuEntry::Action { id: 301, label: "Toggle History", shortcut: None },
            MenuEntry::Separator { id: 302 },
            MenuEntry::Action { id: 303, label: "Close", shortcut: Some(&["Control", "w"]) },
        ],
    },
];

/// Install the unified NeoDesk app chrome and theme-recoloured Calculator stylesheet on `display`.
pub fn install_style(display: &gdk::Display) {
    let theme_name = paths::resolve()
        .ok()
        .and_then(|dirs| config::load(&dirs.config_file()).ok())
        .map_or_else(|| "rose-gold".to_owned(), |c| c.appearance.theme);
    let theme = theme_model::builtin(&theme_name)
        .or_else(|_| theme_model::builtin(&config::Config::default().appearance.theme))
        .ok();
    let scheme = if theme.as_ref().is_some_and(|t| t.bg.luminance() > 0.4) {
        gtk::InterfaceColorScheme::Light
    } else {
        gtk::InterfaceColorScheme::Dark
    };
    gtk::Settings::for_display(display).set_gtk_interface_color_scheme(scheme);
    if let Some(theme) = theme.as_ref() {
        let chrome = gtk::CssProvider::new();
        chrome.load_from_string(&neodesk_css::render_app_chrome(theme));
        gtk::style_context_add_provider_for_display(display, &chrome, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    }
    let css = theme.as_ref().and_then(|t| recolour::recolour(CSS, t).ok()).unwrap_or_else(|| CSS.to_owned());
    let provider = gtk::CssProvider::new();
    provider.load_from_string(&css);
    gtk::style_context_add_provider_for_display(display, &provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1);
}

/// Shared calculation state for Standard and Scientific views.
struct CalcState {
    expression: RefCell<String>,
    display_text: RefCell<String>,
    just_evaluated: Cell<bool>,
    memory: Cell<Option<f64>>,
    angle: Cell<AngleMode>,
    history: RefCell<Vec<(String, String)>>,

    std_expr_lbl: gtk::Label,
    std_disp_lbl: gtk::Label,
    sci_expr_lbl: gtk::Label,
    sci_disp_lbl: gtk::Label,
    angle_btn: gtk::Button,
    mem_clear_btn: gtk::Button,
    mem_recall_btn: gtk::Button,
    history_box: gtk::Box,
    center_pane: gtk::Box,
    history_toggle: gtk::ToggleButton,
}

impl CalcState {
    fn sync_display(&self) {
        let expr = self.expression.borrow().clone();
        let disp = self.display_text.borrow().clone();
        self.std_expr_lbl.set_label(&expr);
        self.std_disp_lbl.set_label(&disp);
        self.sci_expr_lbl.set_label(&expr);
        self.sci_disp_lbl.set_label(&disp);
        let has_mem = self.memory.get().is_some();
        self.mem_clear_btn.set_sensitive(has_mem);
        self.mem_recall_btn.set_sensitive(has_mem);
        self.angle_btn.set_label(match self.angle.get() {
            AngleMode::Deg => "DEG",
            AngleMode::Rad => "RAD",
        });
    }

    fn push_token(self: &Rc<Self>, tok: &str) {
        let is_op = matches!(tok, "+" | "−" | "×" | "÷" | "^" | "%");
        if self.just_evaluated.get() {
            self.just_evaluated.set(false);
            if is_op {
                let prev = self.display_text.borrow().clone();
                *self.expression.borrow_mut() = if prev == "Error" { String::new() } else { prev };
            } else {
                self.expression.borrow_mut().clear();
            }
        }
        self.expression.borrow_mut().push_str(tok);
        let current = self.expression.borrow().clone();
        *self.display_text.borrow_mut() = if current.is_empty() { "0".to_owned() } else { current };
        self.sync_display();
    }

    fn clear_all(&self) {
        self.expression.borrow_mut().clear();
        "0".clone_into(&mut self.display_text.borrow_mut());
        self.just_evaluated.set(false);
        self.sync_display();
    }

    fn backspace(&self) {
        if self.just_evaluated.get() {
            self.clear_all();
            return;
        }
        self.expression.borrow_mut().pop();
        let current = self.expression.borrow().clone();
        *self.display_text.borrow_mut() = if current.is_empty() { "0".to_owned() } else { current };
        self.sync_display();
    }

    fn apply_unary(self: &Rc<Self>, kind: &str) {
        let target = if self.expression.borrow().is_empty() {
            self.display_text.borrow().clone()
        } else {
            self.expression.borrow().clone()
        };
        let Ok(val) = evaluate(&target, self.angle.get()) else {
            "Error".clone_into(&mut self.display_text.borrow_mut());
            self.sync_display();
            return;
        };
        let computed = match kind {
            "inv" if val == 0.0 => Err("Cannot divide by zero".to_owned()),
            "inv" => Ok(1.0 / val),
            "sq" => Ok(val * val),
            "sqrt" if val < 0.0 => Err("Invalid input".to_owned()),
            "sqrt" => Ok(val.sqrt()),
            "neg" => Ok(-val),
            "pct" => Ok(val / 100.0),
            "pow10" => Ok(10.0_f64.powf(val)),
            "abs" => Ok(val.abs()),
            _ => Ok(val),
        };
        match computed {
            Ok(v) => {
                let formatted = format_number(v);
                self.expression.borrow_mut().clone_from(&formatted);
                *self.display_text.borrow_mut() = formatted;
                self.just_evaluated.set(true);
            }
            Err(msg) => {
                *self.display_text.borrow_mut() = msg;
                self.just_evaluated.set(true);
            }
        }
        self.sync_display();
    }

    fn evaluate_now(self: &Rc<Self>) {
        let expr = self.expression.borrow().trim().to_owned();
        if expr.is_empty() {
            return;
        }
        match evaluate(&expr, self.angle.get()) {
            Ok(val) => {
                let formatted = format_number(val);
                self.history.borrow_mut().insert(0, (format!("{expr} ="), formatted.clone()));
                *self.display_text.borrow_mut() = formatted;
                self.just_evaluated.set(true);
                self.refresh_history();
            }
            Err(err) => {
                *self.display_text.borrow_mut() = err;
                self.just_evaluated.set(true);
            }
        }
        self.sync_display();
    }

    fn memory_op(&self, op: &str) {
        let current = evaluate(&self.display_text.borrow(), self.angle.get()).unwrap_or(0.0);
        match op {
            "MC" => self.memory.set(None),
            "MR" => {
                if let Some(m) = self.memory.get() {
                    let s = format_number(m);
                    self.expression.borrow_mut().clone_from(&s);
                    *self.display_text.borrow_mut() = s;
                    self.just_evaluated.set(false);
                }
            }
            "M+" => self.memory.set(Some(self.memory.get().unwrap_or(0.0) + current)),
            "M-" => self.memory.set(Some(self.memory.get().unwrap_or(0.0) - current)),
            "MS" => self.memory.set(Some(current)),
            _ => {}
        }
        self.sync_display();
    }

    fn refresh_history(self: &Rc<Self>) {
        while let Some(child) = self.history_box.first_child() {
            self.history_box.remove(&child);
        }
        let items = self.history.borrow().clone();
        if items.is_empty() {
            let empty = gtk::Label::builder().label("No History Yet").css_classes(["history-expr"]).build();
            self.history_box.append(&empty);
            return;
        }
        for (expr, res) in items {
            let item = gtk::Box::new(gtk::Orientation::Vertical, 2);
            let e_lbl = gtk::Label::builder()
                .label(&expr)
                .halign(gtk::Align::End)
                .ellipsize(pango::EllipsizeMode::Start)
                .css_classes(["history-expr"])
                .build();
            let r_lbl = gtk::Label::builder()
                .label(&res)
                .halign(gtk::Align::End)
                .ellipsize(pango::EllipsizeMode::Start)
                .css_classes(["history-res"])
                .build();
            item.append(&e_lbl);
            item.append(&r_lbl);
            let btn = gtk::Button::builder().child(&item).css_classes(["history-item"]).build();
            let s = Rc::clone(self);
            btn.connect_clicked(move |_| {
                s.expression.borrow_mut().clone_from(&res);
                s.display_text.borrow_mut().clone_from(&res);
                s.just_evaluated.set(false);
                s.sync_display();
                if !s.center_pane.is_visible() {
                    s.history_toggle.set_active(false);
                }
            });
            self.history_box.append(&btn);
        }
    }
}

/// Top-level Windows 11-style Calculator window controller.
pub struct CalcWindow;

impl CalcWindow {
    /// Build and present NeoDesk Calculator.
    pub fn open(app: &gtk::Application) {
        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .title("Calculator")
            .default_width(DEFAULT_WIDTH)
            .default_height(DEFAULT_HEIGHT)
            .css_classes(["calc-app", APP_CHROME_CLASS])
            .build();

        let modes = gtk::StringList::new(&["Standard", "Scientific", "Programmer", "Date", "Converter"]);
        let mode_drop = gtk::DropDown::new(Some(modes), gtk::Expression::NONE);
        neodesk_core::a11y::label_dropdown(&mode_drop, "Calculator mode", None);

        let history_toggle = gtk::ToggleButton::builder()
            .icon_name("document-open-recent-symbolic")
            .tooltip_text("Toggle Calculation History")
            .build();
        history_toggle.update_property(&[gtk::accessible::Property::Label("Toggle calculation history")]);

        let header = gtk::HeaderBar::new();
        header.set_title_widget(Some(&mode_drop));
        header.pack_end(&history_toggle);
        window.set_titlebar(Some(&header));

        let (history_revealer, history_box, clear_hist_btn) = build_history_drawer();
        let (std_expr_lbl, std_disp_lbl) = make_display_labels();
        let (sci_expr_lbl, sci_disp_lbl) = make_display_labels();
        let mem_clear_btn = make_mem_btn("MC");
        let mem_recall_btn = make_mem_btn("MR");
        let angle_btn = make_mem_btn("DEG");
        let center_pane = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .hexpand(true)
            .vexpand(true)
            .css_classes(["calc-stage"])
            .build();

        let state = Rc::new(CalcState {
            expression: RefCell::new(String::new()),
            display_text: RefCell::new("0".to_owned()),
            just_evaluated: Cell::new(false),
            memory: Cell::new(None),
            angle: Cell::new(AngleMode::Deg),
            history: RefCell::new(Vec::new()),
            std_expr_lbl,
            std_disp_lbl,
            sci_expr_lbl,
            sci_disp_lbl,
            angle_btn,
            mem_clear_btn,
            mem_recall_btn,
            history_box,
            center_pane: center_pane.clone(),
            history_toggle: history_toggle.clone(),
        });
        state.sync_display();
        state.refresh_history();

        let stack = gtk::Stack::builder().hexpand(true).vexpand(true).hhomogeneous(false).vhomogeneous(false).build();
        stack.add_named(&build_standard_page(&state), Some("standard"));
        stack.add_named(&build_scientific_page(&state), Some("scientific"));
        stack.add_named(&wrap_scrollable(&build_programmer_page()), Some("programmer"));
        stack.add_named(&wrap_scrollable(&build_date_page()), Some("date"));
        stack.add_named(&wrap_scrollable(&build_converter_page()), Some("converter"));

        let card = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .halign(gtk::Align::Fill)
            .valign(gtk::Align::Fill)
            .hexpand(true)
            .vexpand(true)
            .css_classes(["calc-card"])
            .build();
        card.append(&stack);
        center_pane.append(&card);

        let last_size: Rc<Cell<(i32, i32)>> = Rc::new(Cell::new((0, 0)));
        let apply_layout = make_layout_updater(&window, &center_pane, &card, &stack, &history_revealer);

        wire_mode_and_history(
            &mode_drop,
            &history_toggle,
            &clear_hist_btn,
            &stack,
            &history_revealer,
            &state,
            &apply_layout,
            &last_size,
        );
        install_keyboard(&window, &stack, &state);

        history_revealer.set_visible(false);
        let root = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).hexpand(true).vexpand(true).build();
        root.append(&center_pane);
        root.append(&history_revealer);

        // Decouple the window's minimum size from the active density CSS so GTK always accepts
        // smaller tiled allocations and transitions smoothly into compact density (`#171`).
        let stage_bin = wrap_responsive_bin(&root);
        window.set_child(Some(&stage_bin));

        wire_surface_resize(&window, &apply_layout, &last_size);
        wire_calc_app_menu(&window, &mode_drop, &history_toggle, &state);
        window.present();
        neodesk_core::memory::settle();
    }
}

fn wire_calc_app_menu(
    window: &gtk::ApplicationWindow,
    mode_drop: &gtk::DropDown,
    history_toggle: &gtk::ToggleButton,
    state: &Rc<CalcState>,
) {
    let win_ref = window.clone();
    let mode_ref = mode_drop.clone();
    let hist_ref = history_toggle.clone();
    let st_ref = Rc::clone(state);
    let menu_reg = RefCell::new(AppMenuRegistration::register(
        CALC_APP_ID,
        CALC_MENU_PATH,
        CALC_MENU,
        Rc::new(move |id| match id {
            101..=105 => mode_ref.set_selected(u32::try_from(id - 101).unwrap_or(0)),
            201 => {
                if let Some(display) = gdk::Display::default() {
                    display.clipboard().set_text(&st_ref.display_text.borrow());
                }
            }
            202 => st_ref.clear_all(),
            301 => hist_ref.set_active(!hist_ref.is_active()),
            303 => win_ref.close(),
            _ => {}
        }),
    ));
    window.connect_close_request(move |_| {
        menu_reg.borrow_mut().take();
        glib::Propagation::Proceed
    });
}

fn make_layout_updater(
    window: &gtk::ApplicationWindow,
    center_pane: &gtk::Box,
    card: &gtk::Box,
    stack: &gtk::Stack,
    history_revealer: &gtk::Revealer,
) -> Rc<dyn Fn(i32, i32)> {
    let win = window.clone();
    let center = center_pane.clone();
    let card = card.clone();
    let stack = stack.clone();
    let hist_rev = history_revealer.clone();
    Rc::new(move |w: i32, h: i32| {
        if w <= 0 || h <= 0 {
            return;
        }
        let hist_open = hist_rev.reveals_child();
        let narrow_hist = hist_open && w < 660;
        center.set_visible(!narrow_hist);
        hist_rev.set_hexpand(narrow_hist);
        if narrow_hist {
            win.add_css_class("history-full");
        } else {
            win.remove_css_class("history-full");
        }

        let wide_mode = matches!(stack.visible_child_name().as_deref(), Some("scientific" | "programmer"));
        let hist_w = if hist_open && w >= 660 { 230 } else { 0 };
        let avail_w = (w - hist_w).max(200);
        let avail_h = (h - 36).max(200);
        let density = calculator_density(avail_w, avail_h, wide_mode);
        let target_w = responsive::calculator_body_width(avail_w, wide_mode);
        let target_h = responsive::calculator_body_height(avail_h, wide_mode);
        let mx = ((avail_w - target_w) / 2).max(0);
        let my = if density == Density::Compact { 0 } else { ((avail_h - target_h) / 2).max(0) };
        card.set_margin_start(mx);
        card.set_margin_end(mx);
        card.set_margin_top(my);
        card.set_margin_bottom(my);

        for cls in responsive::ALL_LAYOUT_CLASSES {
            win.remove_css_class(cls);
        }
        win.add_css_class(density.css_class());
        win.add_css_class(responsive::WidthTier::for_width(w).css_class());
        win.add_css_class(responsive::Orientation::for_size(w, h).css_class());
    })
}

/// Constant compact minimum dimensions for the responsive outer bin so the window can always shrink
/// into compact tiled slots regardless of whether `density-regular` or `density-spacious` is active (`#171`).
const COMPACT_MIN_W: i32 = 260;
const COMPACT_MIN_H: i32 = 260;

/// Select Calculator's spacing density from the available body size and active mode so Standard
/// (6 key rows), Scientific (7 rows), and Programmer (4 radix rows + 6 key rows) never overflow
/// tiled quarter-screen windows (`#171`).
#[must_use]
const fn calculator_density(avail_w: i32, avail_h: i32, wide_mode: bool) -> Density {
    if avail_h < 540 || (wide_mode && avail_h < 660) {
        return Density::Compact;
    }
    Density::for_size(avail_w, avail_h)
}

mod bin_layout_imp {
    use gtk::glib;
    use gtk::prelude::*;
    use gtk::subclass::prelude::*;

    use super::{COMPACT_MIN_H, COMPACT_MIN_W, DEFAULT_HEIGHT, DEFAULT_WIDTH};

    #[derive(Default)]
    pub struct ResponsiveBinLayout;

    #[glib::object_subclass]
    impl ObjectSubclass for ResponsiveBinLayout {
        const NAME: &'static str = "NeodeskCalcResponsiveBinLayout";
        type Type = super::ResponsiveBinLayout;
        type ParentType = gtk::LayoutManager;
    }

    impl ObjectImpl for ResponsiveBinLayout {}

    impl LayoutManagerImpl for ResponsiveBinLayout {
        fn request_mode(&self, _widget: &gtk::Widget) -> gtk::SizeRequestMode {
            gtk::SizeRequestMode::ConstantSize
        }

        fn measure(&self, widget: &gtk::Widget, orientation: gtk::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            if let Some(child) = widget.first_child() {
                let _ = child.measure(orientation, for_size);
            }
            match orientation {
                gtk::Orientation::Vertical => (COMPACT_MIN_H, DEFAULT_HEIGHT, -1, -1),
                _ => (COMPACT_MIN_W, DEFAULT_WIDTH, -1, -1),
            }
        }

        fn allocate(&self, widget: &gtk::Widget, width: i32, height: i32, baseline: i32) {
            if let Some(child) = widget.first_child() {
                child.allocate(width, height, baseline, None);
            }
        }
    }
}

glib::wrapper! {
    /// Layout manager that always reports the compact minimum size so GTK never blocks shrinking
    /// into smaller tiled allocations when `density-regular` or `density-spacious` is active (`#171`).
    pub struct ResponsiveBinLayout(ObjectSubclass<bin_layout_imp::ResponsiveBinLayout>) @extends gtk::LayoutManager;
}

impl Default for ResponsiveBinLayout {
    fn default() -> Self {
        glib::Object::new()
    }
}

/// Wrap `child` in a container whose [`ResponsiveBinLayout`] always reports the compact minimum size
/// while allocating the full real window space to `child` (preventing the GTK circular min-height lock).
fn wrap_responsive_bin(child: &impl IsA<gtk::Widget>) -> gtk::Box {
    let bin = gtk::Box::builder().hexpand(true).vexpand(true).build();
    bin.set_layout_manager(Some(ResponsiveBinLayout::default()));
    bin.append(child);
    bin
}

#[allow(clippy::too_many_arguments)]
fn wire_mode_and_history(
    mode_drop: &gtk::DropDown,
    history_toggle: &gtk::ToggleButton,
    clear_hist_btn: &gtk::Button,
    stack: &gtk::Stack,
    history_revealer: &gtk::Revealer,
    state: &Rc<CalcState>,
    apply_layout: &Rc<dyn Fn(i32, i32)>,
    last_size: &Rc<Cell<(i32, i32)>>,
) {
    let stack_for_mode = stack.clone();
    let layout_for_mode = Rc::clone(apply_layout);
    let size_for_mode = Rc::clone(last_size);
    let state_for_mode = Rc::clone(state);
    mode_drop.connect_selected_notify(move |dd| {
        let name = match dd.selected() {
            1 => "scientific",
            2 => "programmer",
            3 => "date",
            4 => "converter",
            _ => "standard",
        };
        stack_for_mode.set_visible_child_name(name);
        if !state_for_mode.center_pane.is_visible() {
            state_for_mode.history_toggle.set_active(false);
        }
        let (w, h) = size_for_mode.get();
        layout_for_mode(w, h);
    });

    let rev = history_revealer.clone();
    let layout_for_hist = Rc::clone(apply_layout);
    let size_for_hist = Rc::clone(last_size);
    history_toggle.connect_toggled(move |btn| {
        let active = btn.is_active();
        rev.set_visible(active);
        rev.set_reveal_child(active);
        let (mut w, mut h) = size_for_hist.get();
        if w <= 0 || h <= 0 {
            w = DEFAULT_WIDTH;
            h = DEFAULT_HEIGHT;
        }
        layout_for_hist(w, h);
    });

    let s_clear = Rc::clone(state);
    clear_hist_btn.connect_clicked(move |_| {
        s_clear.history.borrow_mut().clear();
        s_clear.refresh_history();
    });
}

fn wire_surface_resize(
    window: &gtk::ApplicationWindow,
    apply_layout: &Rc<dyn Fn(i32, i32)>,
    last_size: &Rc<Cell<(i32, i32)>>,
) {
    let layout = Rc::clone(apply_layout);
    let size = Rc::clone(last_size);
    window.connect_realize(move |win| {
        if let Some(surface) = win.surface() {
            let apply = Rc::clone(&layout);
            let sz = Rc::clone(&size);
            surface.connect_layout(move |surf, w, h| {
                let (eff_w, eff_h) = surf.display().monitor_at_surface(surf).map_or((w, h), |mon| {
                    let g = mon.geometry();
                    (w.min(g.width().max(260)), h.min(g.height().max(260)))
                });
                if eff_w > 0 && eff_h > 0 && sz.get() != (eff_w, eff_h) {
                    sz.set((eff_w, eff_h));
                    apply(eff_w, eff_h);
                }
            });
        }
    });
    let layout_map = Rc::clone(apply_layout);
    let size_map = Rc::clone(last_size);
    window.connect_map(move |win| {
        let w_ref = win.clone();
        let apply = Rc::clone(&layout_map);
        let sz = Rc::clone(&size_map);
        glib::idle_add_local_once(move || {
            let w = w_ref.width();
            let h = w_ref.height();
            if w > 0 && h > 0 && sz.get() != (w, h) {
                sz.set((w, h));
                apply(w, h);
            }
        });
    });
}

fn wrap_scrollable(child: &impl IsA<gtk::Widget>) -> gtk::ScrolledWindow {
    gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .hexpand(true)
        .vexpand(true)
        .child(child)
        .build()
}

fn make_display_labels() -> (gtk::Label, gtk::Label) {
    let expr = gtk::Label::builder()
        .halign(gtk::Align::End)
        .ellipsize(pango::EllipsizeMode::Start)
        .css_classes(["calc-expr"])
        .build();
    let disp = gtk::Label::builder()
        .label("0")
        .halign(gtk::Align::End)
        .ellipsize(pango::EllipsizeMode::Start)
        .selectable(true)
        .css_classes(["calc-display"])
        .build();
    disp.update_property(&[gtk::accessible::Property::Label("Calculator display")]);
    (expr, disp)
}

fn make_mem_btn(label: &str) -> gtk::Button {
    gtk::Button::builder().label(label).hexpand(true).css_classes(["calc-mem-btn"]).build()
}

fn build_history_drawer() -> (gtk::Revealer, gtk::Box, gtk::Button) {
    let panel = gtk::Box::new(gtk::Orientation::Vertical, 6);
    panel.add_css_class("calc-history");
    panel.set_hexpand(true);
    panel.set_vexpand(true);
    let top = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let hdr = gtk::Label::builder()
        .label("History")
        .halign(gtk::Align::Start)
        .hexpand(true)
        .css_classes(["panel-label"])
        .build();
    let clear = gtk::Button::builder()
        .icon_name("user-trash-symbolic")
        .tooltip_text("Clear History")
        .css_classes(["calc-mem-btn"])
        .build();
    top.append(&hdr);
    top.append(&clear);

    let list = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let scroll =
        gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).vexpand(true).child(&list).build();
    panel.append(&top);
    panel.append(&scroll);

    let revealer = gtk::Revealer::builder()
        .transition_type(gtk::RevealerTransitionType::SlideLeft)
        .reveal_child(false)
        .child(&panel)
        .build();
    (revealer, list, clear)
}

fn build_standard_page(state: &Rc<CalcState>) -> gtk::Box {
    let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
    page.append(&state.std_expr_lbl);
    page.append(&state.std_disp_lbl);

    let mem_bar = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    mem_bar.add_css_class("calc-mem-bar");
    let m_plus = make_mem_btn("M+");
    let m_minus = make_mem_btn("M-");
    let ms = make_mem_btn("MS");
    for (btn, op) in
        [(&state.mem_clear_btn, "MC"), (&state.mem_recall_btn, "MR"), (&m_plus, "M+"), (&m_minus, "M-"), (&ms, "MS")]
    {
        let s = Rc::clone(state);
        btn.connect_clicked(move |_| s.memory_op(op));
        mem_bar.append(btn);
    }
    page.append(&mem_bar);

    let grid = gtk::Grid::builder()
        .row_spacing(5)
        .column_spacing(5)
        .row_homogeneous(true)
        .column_homogeneous(true)
        .hexpand(true)
        .vexpand(true)
        .css_classes(["calc-grid"])
        .build();
    let layout: [[(&str, &str); 4]; 6] = [
        [("%", "pct"), ("CE", "clear"), ("C", "clear"), ("⌫", "back")],
        [("1/x", "inv"), ("x²", "sq"), ("√x", "sqrt"), ("÷", "tok:÷")],
        [("7", "tok:7"), ("8", "tok:8"), ("9", "tok:9"), ("×", "tok:×")],
        [("4", "tok:4"), ("5", "tok:5"), ("6", "tok:6"), ("−", "tok:−")],
        [("1", "tok:1"), ("2", "tok:2"), ("3", "tok:3"), ("+", "tok:+")],
        [("±", "neg"), ("0", "tok:0"), (".", "tok:."), ("=", "eq")],
    ];
    for (r, row) in layout.iter().enumerate() {
        for (c, &(label, cmd)) in row.iter().enumerate() {
            let btn = make_calc_key(label, cmd, state);
            grid.attach(&btn, i32::try_from(c).unwrap_or(0), i32::try_from(r).unwrap_or(0), 1, 1);
        }
    }
    page.append(&grid);
    page
}

fn build_scientific_page(state: &Rc<CalcState>) -> gtk::Box {
    let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
    page.append(&state.sci_expr_lbl);
    page.append(&state.sci_disp_lbl);

    let top_bar = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    top_bar.add_css_class("calc-mem-bar");
    let s_ang = Rc::clone(state);
    state.angle_btn.connect_clicked(move |_| {
        s_ang.angle.set(match s_ang.angle.get() {
            AngleMode::Deg => AngleMode::Rad,
            AngleMode::Rad => AngleMode::Deg,
        });
        s_ang.sync_display();
    });
    top_bar.append(&state.angle_btn);
    page.append(&top_bar);

    let grid = gtk::Grid::builder()
        .row_spacing(5)
        .column_spacing(5)
        .row_homogeneous(true)
        .column_homogeneous(true)
        .hexpand(true)
        .vexpand(true)
        .css_classes(["calc-grid"])
        .build();
    let layout: [[(&str, &str); 5]; 7] = [
        [("x²", "sq"), ("π", "tok:π"), ("e", "tok:e"), ("C", "clear"), ("⌫", "back")],
        [("xʸ", "tok:^"), ("(", "tok:("), (")", "tok:)"), ("n!", "tok:!"), ("÷", "tok:÷")],
        [("sin", "tok:sin("), ("cos", "tok:cos("), ("tan", "tok:tan("), ("log", "tok:log("), ("×", "tok:×")],
        [("10ˣ", "pow10"), ("ln", "tok:ln("), ("√x", "tok:sqrt("), ("|x|", "abs"), ("−", "tok:−")],
        [("7", "tok:7"), ("8", "tok:8"), ("9", "tok:9"), ("1/x", "inv"), ("+", "tok:+")],
        [("4", "tok:4"), ("5", "tok:5"), ("6", "tok:6"), ("±", "neg"), ("=", "eq")],
        [("1", "tok:1"), ("2", "tok:2"), ("3", "tok:3"), ("0", "tok:0"), (".", "tok:.")],
    ];
    for (r, row) in layout.iter().enumerate() {
        for (c, &(label, cmd)) in row.iter().enumerate() {
            let btn = make_calc_key(label, cmd, state);
            grid.attach(&btn, i32::try_from(c).unwrap_or(0), i32::try_from(r).unwrap_or(0), 1, 1);
        }
    }
    page.append(&grid);
    page
}

fn make_calc_key(label: &str, cmd: &str, state: &Rc<CalcState>) -> gtk::Button {
    let mut classes = vec!["calc-key"];
    if cmd == "eq" {
        classes.push("eq-key");
    } else if !cmd.starts_with("tok:") || !label.chars().all(|c| c.is_ascii_digit() || c == '.') {
        classes.push("fn-key");
    }
    let btn = gtk::Button::builder().label(label).hexpand(true).vexpand(true).css_classes(classes).build();
    let s = Rc::clone(state);
    let owned_cmd = cmd.to_owned();
    btn.connect_clicked(move |_| match owned_cmd.as_str() {
        "clear" => s.clear_all(),
        "back" => s.backspace(),
        "eq" => s.evaluate_now(),
        "inv" | "sq" | "sqrt" | "neg" | "pct" | "pow10" | "abs" => s.apply_unary(&owned_cmd),
        other => {
            if let Some(tok) = other.strip_prefix("tok:") {
                s.push_token(tok);
            }
        }
    });
    btn
}

// ---------------------------------------------------------------------------
// Programmer mode view
// ---------------------------------------------------------------------------

struct ProgState {
    value: Cell<u64>,
    acc: Cell<Option<(u64, ProgOp)>>,
    fresh: Cell<bool>,
    word: Cell<WordSize>,
    radix: Cell<Radix>,
    main_disp: gtk::Label,
    word_btn: gtk::Button,
    rows: [(Radix, gtk::Button, gtk::Label); 4],
    digit_buttons: RefCell<Vec<(u32, gtk::Button)>>,
}

impl ProgState {
    fn sync(&self) {
        let val = self.value.get() & self.word.get().mask();
        self.value.set(val);
        let (hex, dec, oct, bin) = format_programmer(val, self.word.get());
        let active_str = match self.radix.get() {
            Radix::Hex => &hex,
            Radix::Dec => &dec,
            Radix::Oct => &oct,
            Radix::Bin => &bin,
        };
        self.main_disp.set_label(active_str);
        self.word_btn.set_label(self.word.get().label());
        let texts = [&hex, &dec, &oct, &bin];
        for ((radix, row_btn, val_lbl), text) in self.rows.iter().zip(texts) {
            val_lbl.set_label(text);
            if *radix == self.radix.get() {
                row_btn.add_css_class("active-radix");
            } else {
                row_btn.remove_css_class("active-radix");
            }
        }
        let base = self.radix.get().base();
        for (digit, btn) in self.digit_buttons.borrow().iter() {
            btn.set_sensitive(*digit < base);
        }
    }

    fn push_digit(&self, d: u32) {
        let base = u64::from(self.radix.get().base());
        let cur = if self.fresh.get() {
            self.fresh.set(false);
            0
        } else {
            self.value.get()
        };
        let next = cur.wrapping_mul(base).wrapping_add(u64::from(d)) & self.word.get().mask();
        self.value.set(next);
        self.sync();
    }

    fn set_op(&self, op: ProgOp) {
        if let Some((lhs, prev)) = self.acc.get()
            && !self.fresh.get()
            && let Ok(res) = prog_apply(lhs, prev, self.value.get(), self.word.get())
        {
            self.value.set(res);
        }
        self.acc.set(Some((self.value.get(), op)));
        self.fresh.set(true);
        self.sync();
    }

    fn eval(&self) {
        if let Some((lhs, op)) = self.acc.take()
            && let Ok(res) = prog_apply(lhs, op, self.value.get(), self.word.get())
        {
            self.value.set(res);
            self.fresh.set(true);
            self.sync();
        }
    }
}

fn build_programmer_page() -> gtk::Box {
    let page = gtk::Box::new(gtk::Orientation::Vertical, 2);
    let main_disp = gtk::Label::builder()
        .label("0")
        .halign(gtk::Align::End)
        .ellipsize(pango::EllipsizeMode::Start)
        .css_classes(["calc-display"])
        .build();
    page.append(&main_disp);

    let make_radix_row = |tag: &str| {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let t = gtk::Label::builder().label(tag).halign(gtk::Align::Start).css_classes(["prog-tag"]).build();
        let v = gtk::Label::builder()
            .label("0")
            .halign(gtk::Align::Start)
            .hexpand(true)
            .ellipsize(pango::EllipsizeMode::Start)
            .css_classes(["prog-val"])
            .build();
        row.append(&t);
        row.append(&v);
        let btn = gtk::Button::builder().child(&row).css_classes(["prog-row"]).build();
        (btn, v)
    };
    let (hex_b, hex_v) = make_radix_row("HEX");
    let (dec_b, dec_v) = make_radix_row("DEC");
    let (oct_b, oct_v) = make_radix_row("OCT");
    let (bin_b, bin_v) = make_radix_row("BIN");
    for b in [&hex_b, &dec_b, &oct_b, &bin_b] {
        page.append(b);
    }

    let word_bar = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    word_bar.add_css_class("calc-mem-bar");
    let word_btn = make_mem_btn("QWORD");
    word_bar.append(&word_btn);
    page.append(&word_bar);

    let pstate = Rc::new(ProgState {
        value: Cell::new(0),
        acc: Cell::new(None),
        fresh: Cell::new(false),
        word: Cell::new(WordSize::Qword),
        radix: Cell::new(Radix::Dec),
        main_disp,
        word_btn: word_btn.clone(),
        rows: [
            (Radix::Hex, hex_b, hex_v),
            (Radix::Dec, dec_b, dec_v),
            (Radix::Oct, oct_b, oct_v),
            (Radix::Bin, bin_b, bin_v),
        ],
        digit_buttons: RefCell::new(Vec::new()),
    });

    for (radix, btn, _) in &pstate.rows {
        let ps = Rc::clone(&pstate);
        let r = *radix;
        btn.connect_clicked(move |_| {
            ps.radix.set(r);
            ps.sync();
        });
    }
    let ps_w = Rc::clone(&pstate);
    word_btn.connect_clicked(move |_| {
        ps_w.word.set(ps_w.word.get().next());
        ps_w.sync();
    });

    let grid = build_programmer_keypad(&pstate);
    pstate.sync();
    page.append(&grid);
    page
}

fn build_programmer_keypad(pstate: &Rc<ProgState>) -> gtk::Grid {
    let grid = gtk::Grid::builder()
        .row_spacing(4)
        .column_spacing(4)
        .row_homogeneous(true)
        .column_homogeneous(true)
        .hexpand(true)
        .vexpand(true)
        .css_classes(["calc-grid"])
        .build();
    let keys: [[(&str, &str); 5]; 6] = [
        [("A", "d:10"), ("<<", "op:shl"), (">>", "op:shr"), ("C", "clear"), ("⌫", "back")],
        [("B", "d:11"), ("AND", "op:and"), ("OR", "op:or"), ("XOR", "op:xor"), ("NOT", "not")],
        [("C", "d:12"), ("7", "d:7"), ("8", "d:8"), ("9", "d:9"), ("÷", "op:div")],
        [("D", "d:13"), ("4", "d:4"), ("5", "d:5"), ("6", "d:6"), ("×", "op:mul")],
        [("E", "d:14"), ("1", "d:1"), ("2", "d:2"), ("3", "d:3"), ("−", "op:sub")],
        [("F", "d:15"), ("±", "neg"), ("0", "d:0"), ("+", "op:add"), ("=", "eq")],
    ];
    for (r, row) in keys.iter().enumerate() {
        for (c, &(lbl, cmd)) in row.iter().enumerate() {
            let cls = if cmd == "eq" {
                vec!["calc-key", "eq-key"]
            } else if cmd.starts_with("d:") {
                vec!["calc-key"]
            } else {
                vec!["calc-key", "fn-key"]
            };
            let btn = gtk::Button::builder().label(lbl).hexpand(true).vexpand(true).css_classes(cls).build();
            if let Some(d_str) = cmd.strip_prefix("d:")
                && let Ok(digit) = d_str.parse::<u32>()
            {
                pstate.digit_buttons.borrow_mut().push((digit, btn.clone()));
                let ps = Rc::clone(pstate);
                btn.connect_clicked(move |_| ps.push_digit(digit));
            } else {
                let ps = Rc::clone(pstate);
                let action = cmd.to_owned();
                btn.connect_clicked(move |_| dispatch_prog_action(&ps, &action));
            }
            grid.attach(&btn, i32::try_from(c).unwrap_or(0), i32::try_from(r).unwrap_or(0), 1, 1);
        }
    }
    grid
}

fn dispatch_prog_action(ps: &ProgState, action: &str) {
    match action {
        "clear" => {
            ps.value.set(0);
            ps.acc.set(None);
            ps.fresh.set(false);
            ps.sync();
        }
        "back" => {
            let base = u64::from(ps.radix.get().base());
            ps.value.set(ps.value.get() / base);
            ps.sync();
        }
        "not" => {
            ps.value.set((!ps.value.get()) & ps.word.get().mask());
            ps.sync();
        }
        "neg" => {
            ps.value.set(ps.value.get().wrapping_neg() & ps.word.get().mask());
            ps.sync();
        }
        "eq" => ps.eval(),
        "op:add" => ps.set_op(ProgOp::Add),
        "op:sub" => ps.set_op(ProgOp::Sub),
        "op:mul" => ps.set_op(ProgOp::Mul),
        "op:div" => ps.set_op(ProgOp::Div),
        "op:and" => ps.set_op(ProgOp::And),
        "op:or" => ps.set_op(ProgOp::Or),
        "op:xor" => ps.set_op(ProgOp::Xor),
        "op:shl" => ps.set_op(ProgOp::Shl),
        "op:shr" => ps.set_op(ProgOp::Shr),
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// Date calculation mode
// ---------------------------------------------------------------------------

fn build_date_page() -> gtk::Box {
    let page = gtk::Box::new(gtk::Orientation::Vertical, 6);
    let today = glib::DateTime::now_local()
        .and_then(|d| d.format("%Y-%m-%d"))
        .map_or_else(|_| "2026-01-01".to_owned(), |s| s.to_string());

    let diff_card = gtk::Box::new(gtk::Orientation::Vertical, 8);
    diff_card.add_css_class("panel-card");
    diff_card.append(
        &gtk::Label::builder()
            .label("DIFFERENCE BETWEEN DATES")
            .halign(gtk::Align::Start)
            .css_classes(["panel-label"])
            .build(),
    );
    let from_entry = gtk::Entry::builder()
        .text(&today)
        .placeholder_text("YYYY-MM-DD")
        .width_chars(6)
        .css_classes(["panel-entry"])
        .build();
    let to_entry = gtk::Entry::builder()
        .text(&today)
        .placeholder_text("YYYY-MM-DD")
        .width_chars(6)
        .css_classes(["panel-entry"])
        .build();
    let diff_result = gtk::Label::builder()
        .label("Same Date (0 Days)")
        .halign(gtk::Align::Start)
        .xalign(0.0)
        .wrap(true)
        .css_classes(["panel-result"])
        .build();
    diff_card.append(&from_entry);
    diff_card.append(&to_entry);
    diff_card.append(&diff_result);

    let recompute_diff = {
        let f = from_entry.clone();
        let t = to_entry.clone();
        let out = diff_result.clone();
        move || match (SimpleDate::parse(&f.text()), SimpleDate::parse(&t.text())) {
            (Ok(a), Ok(b)) => {
                let (days, weeks, rem) = date_difference(a, b);
                out.set_label(&if days == 0 {
                    "Same Date (0 Days)".to_owned()
                } else if weeks > 0 {
                    format!("{days} days ({weeks} wk, {rem} d)")
                } else {
                    format!("{days} days")
                });
            }
            (Err(e), _) | (_, Err(e)) => out.set_label(&e),
        }
    };
    let r1 = recompute_diff.clone();
    from_entry.connect_changed(move |_| r1());
    to_entry.connect_changed(move |_| recompute_diff());

    let add_card = gtk::Box::new(gtk::Orientation::Vertical, 8);
    add_card.add_css_class("panel-card");
    add_card.append(
        &gtk::Label::builder()
            .label("ADD OR SUBTRACT DAYS")
            .halign(gtk::Align::Start)
            .css_classes(["panel-label"])
            .build(),
    );
    let base_entry = gtk::Entry::builder()
        .text(&today)
        .placeholder_text("YYYY-MM-DD")
        .width_chars(6)
        .css_classes(["panel-entry"])
        .build();
    let delta_entry = gtk::Entry::builder()
        .text("30")
        .placeholder_text("Days (+/-)")
        .width_chars(6)
        .css_classes(["panel-entry"])
        .build();
    let add_result =
        gtk::Label::builder().halign(gtk::Align::Start).xalign(0.0).wrap(true).css_classes(["panel-result"]).build();
    add_card.append(&base_entry);
    add_card.append(&delta_entry);
    add_card.append(&add_result);

    let recompute_add = {
        let b = base_entry.clone();
        let d = delta_entry.clone();
        let out = add_result.clone();
        move || match (SimpleDate::parse(&b.text()), d.text().trim().parse::<i64>()) {
            (Ok(date), Ok(delta)) => out.set_label(&date.add_days(delta).format()),
            (Err(e), _) => out.set_label(&e),
            (_, Err(_)) => out.set_label("Enter a whole number of days"),
        }
    };
    recompute_add();
    let a1 = recompute_add.clone();
    base_entry.connect_changed(move |_| a1());
    delta_entry.connect_changed(move |_| recompute_add());

    page.append(&diff_card);
    page.append(&add_card);
    page
}

// ---------------------------------------------------------------------------
// Unit Converter mode
// ---------------------------------------------------------------------------

fn build_converter_page() -> gtk::Box {
    let page = gtk::Box::new(gtk::Orientation::Vertical, 6);
    let card = gtk::Box::new(gtk::Orientation::Vertical, 10);
    card.add_css_class("panel-card");

    let cat_names: Vec<&str> = CATEGORIES.iter().map(|(_, n)| *n).collect();
    let cat_drop = gtk::DropDown::new(Some(gtk::StringList::new(&cat_names)), gtk::Expression::NONE);
    let from_drop = gtk::DropDown::new(gtk::StringList::new(&[]).into(), gtk::Expression::NONE);
    let to_drop = gtk::DropDown::new(gtk::StringList::new(&[]).into(), gtk::Expression::NONE);
    let input_entry = gtk::Entry::builder().text("1").width_chars(6).css_classes(["panel-entry"]).build();
    let output_lbl = gtk::Label::builder()
        .label("1")
        .halign(gtk::Align::Start)
        .xalign(0.0)
        .hexpand(true)
        .ellipsize(pango::EllipsizeMode::End)
        .selectable(true)
        .css_classes(["panel-result"])
        .build();
    let swap_btn = gtk::Button::builder().label("⇅ Swap Units").css_classes(["calc-key", "fn-key"]).build();

    let cat_lbl =
        gtk::Label::builder().label("CATEGORY").halign(gtk::Align::Start).css_classes(["panel-label"]).build();
    let from_lbl = gtk::Label::builder().label("FROM").halign(gtk::Align::Start).css_classes(["panel-label"]).build();
    let to_lbl = gtk::Label::builder().label("TO").halign(gtk::Align::Start).css_classes(["panel-label"]).build();
    neodesk_core::a11y::label_dropdown_with(&cat_drop, &cat_lbl, None);
    neodesk_core::a11y::label_dropdown_with(&from_drop, &from_lbl, None);
    neodesk_core::a11y::label_dropdown_with(&to_drop, &to_lbl, None);

    card.append(&cat_lbl);
    card.append(&cat_drop);
    card.append(&from_lbl);
    card.append(&from_drop);
    card.append(&input_entry);
    card.append(&swap_btn);
    card.append(&to_lbl);
    card.append(&to_drop);
    card.append(&output_lbl);
    page.append(&card);

    let recompute = {
        let cat = cat_drop.clone();
        let f = from_drop.clone();
        let t = to_drop.clone();
        let inp = input_entry.clone();
        let out = output_lbl.clone();
        move || {
            let idx = usize::try_from(cat.selected()).unwrap_or(0);
            let category = CATEGORIES.get(idx).map_or(CATEGORIES[0].0, |c| c.0);
            let val: f64 = inp.text().trim().parse().unwrap_or(0.0);
            let res = convert_unit(
                category,
                usize::try_from(f.selected()).unwrap_or(0),
                usize::try_from(t.selected()).unwrap_or(0),
                val,
            );
            out.set_label(&format_number(res));
        }
    };

    let populate_units = {
        let f = from_drop.clone();
        let t = to_drop.clone();
        let r = recompute.clone();
        move |cat_idx: u32| {
            let category = CATEGORIES.get(usize::try_from(cat_idx).unwrap_or(0)).map_or(CATEGORIES[0].0, |c| c.0);
            let names: Vec<&str> = units_for(category).iter().map(|u| u.name).collect();
            f.set_model(Some(&gtk::StringList::new(&names)));
            t.set_model(Some(&gtk::StringList::new(&names)));
            f.set_selected(0);
            t.set_selected(u32::from(names.len() > 1));
            r();
        }
    };
    populate_units(0);

    cat_drop.connect_selected_notify(move |dd| populate_units(dd.selected()));
    let r1 = recompute.clone();
    from_drop.connect_selected_notify(move |_| r1());
    let r2 = recompute.clone();
    to_drop.connect_selected_notify(move |_| r2());
    let r3 = recompute.clone();
    input_entry.connect_changed(move |_| r3());
    swap_btn.connect_clicked(move |_| {
        let a = from_drop.selected();
        let b = to_drop.selected();
        from_drop.set_selected(b);
        to_drop.set_selected(a);
    });

    page
}

fn install_keyboard(window: &gtk::ApplicationWindow, stack: &gtk::Stack, state: &Rc<CalcState>) {
    let keys = gtk::EventControllerKey::new();
    let s = Rc::clone(state);
    let st = stack.clone();
    let win = window.clone();
    keys.connect_key_pressed(move |_, key, _, mods| {
        if mods.contains(gdk::ModifierType::CONTROL_MASK) && matches!(key, gdk::Key::c | gdk::Key::C) {
            win.clipboard().set_text(&s.display_text.borrow());
            return glib::Propagation::Stop;
        }
        let page = st.visible_child_name().map_or_else(String::new, |g| g.to_string());
        if page != "standard" && page != "scientific" {
            return glib::Propagation::Proceed;
        }
        match key {
            gdk::Key::_0 | gdk::Key::KP_0 => s.push_token("0"),
            gdk::Key::_1 | gdk::Key::KP_1 => s.push_token("1"),
            gdk::Key::_2 | gdk::Key::KP_2 => s.push_token("2"),
            gdk::Key::_3 | gdk::Key::KP_3 => s.push_token("3"),
            gdk::Key::_4 | gdk::Key::KP_4 => s.push_token("4"),
            gdk::Key::_5 | gdk::Key::KP_5 => s.push_token("5"),
            gdk::Key::_6 | gdk::Key::KP_6 => s.push_token("6"),
            gdk::Key::_7 | gdk::Key::KP_7 => s.push_token("7"),
            gdk::Key::_8 | gdk::Key::KP_8 => s.push_token("8"),
            gdk::Key::_9 | gdk::Key::KP_9 => s.push_token("9"),
            gdk::Key::period | gdk::Key::KP_Decimal => s.push_token("."),
            gdk::Key::plus | gdk::Key::KP_Add => s.push_token("+"),
            gdk::Key::minus | gdk::Key::KP_Subtract => s.push_token("−"),
            gdk::Key::asterisk | gdk::Key::KP_Multiply => s.push_token("×"),
            gdk::Key::slash | gdk::Key::KP_Divide => s.push_token("÷"),
            gdk::Key::asciicircum => s.push_token("^"),
            gdk::Key::parenleft => s.push_token("("),
            gdk::Key::parenright => s.push_token(")"),
            gdk::Key::Return | gdk::Key::KP_Enter | gdk::Key::equal => s.evaluate_now(),
            gdk::Key::BackSpace => s.backspace(),
            gdk::Key::Escape => s.clear_all(),
            _ => return glib::Propagation::Proceed,
        }
        glib::Propagation::Stop
    });
    window.add_controller(keys);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calculator_density_drops_to_compact_for_quarter_tiled_windows() {
        // Quarter-tile on 1920x1080 (~950x510 -> avail ~950x474): all modes must switch to Compact.
        assert_eq!(calculator_density(950, 474, false), Density::Compact);
        assert_eq!(calculator_density(950, 474, true), Density::Compact);
        // Three-window split (~950x520 -> avail ~950x484): Standard and wide modes stay Compact.
        assert_eq!(calculator_density(950, 520, false), Density::Compact);
        assert_eq!(calculator_density(950, 620, true), Density::Compact);
        // Large standalone / half-screen windows use Regular or Spacious cleanly.
        assert_eq!(calculator_density(800, 600, false), Density::Regular);
        assert_eq!(calculator_density(1200, 800, false), Density::Spacious);
        assert_eq!(calculator_density(1200, 800, true), Density::Spacious);
    }
}
