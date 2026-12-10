// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Frosted-glass multi-tab GTK 4 Terminal window (`neodesk-terminal`).
//!
//! Renders crisp monospace text directly with `pangocairo`, streams PTY output asynchronously (zero idle polling),
//! and synchronizes colours with the active NeoDesk theme.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use futures_util::StreamExt;
use gtk::prelude::*;
use gtk::{gdk, glib, pango};
use neodesk_core::appmenu::{AppMenuRegistration, MenuEntry, MenuSection};
use neodesk_core::theme::{model as theme_model, recolour};
use neodesk_core::{config, paths};

use crate::pty::PtySession;
use crate::screen::{Color, Screen};

const DEFAULT_WIDTH: i32 = 880;
const DEFAULT_HEIGHT: i32 = 560;
const DEFAULT_FONT_PT: i32 = 11;
const MIN_FONT_PT: i32 = 8;
const MAX_FONT_PT: i32 = 24;
const PAD_PX: f64 = 10.0;

const CSS: &str = r"
window.neodesk-terminal { background: rgba(14, 9, 11, 0.94); color: #f0d4cf; }
window.neodesk-terminal headerbar {
  background: linear-gradient(170deg, #2b1a1e 0%, #160d10 100%);
  color: #f0d4cf;
  border-bottom: 1px solid rgba(183, 110, 121, 0.30);
  box-shadow: none;
  min-height: 44px;
}
window.neodesk-terminal headerbar button {
  background: transparent;
  color: #e0bfb8;
  border: 1px solid transparent;
  border-radius: 8px;
  box-shadow: none;
  min-width: 30px;
  min-height: 30px;
}
window.neodesk-terminal headerbar button:hover { background: rgba(224, 191, 184, 0.14); }
window.neodesk-terminal notebook header {
  background: #170e11;
  border-bottom: 1px solid rgba(183, 110, 121, 0.22);
}
window.neodesk-terminal notebook tab { padding: 4px 10px; color: rgba(224, 191, 184, 0.72); }
window.neodesk-terminal notebook tab:checked { color: #f8ebe8; border-bottom: 2px solid #b76e79; }
";

/// Install the recoloured NeoDesk Terminal stylesheet on `display`.
pub fn install_style(display: &gdk::Display) {
    let theme_name = paths::resolve()
        .ok()
        .and_then(|dirs| config::load(&dirs.config_file()).ok())
        .map_or_else(|| config::Config::default().appearance.theme, |cfg| cfg.appearance.theme);
    let styled = theme_model::builtin(&theme_name)
        .ok()
        .and_then(|theme| recolour::recolour(CSS, &theme).ok())
        .unwrap_or_else(|| CSS.to_owned());
    let provider = gtk::CssProvider::new();
    provider.load_from_string(&styled);
    gtk::style_context_add_provider_for_display(display, &provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    gtk::Settings::for_display(display).set_gtk_interface_color_scheme(gtk::InterfaceColorScheme::Dark);
}

#[derive(Clone, Copy)]
struct ThemePalette {
    bg: (f64, f64, f64),
    fg: (f64, f64, f64),
    accent: (f64, f64, f64),
}

fn active_palette() -> ThemePalette {
    let theme_name = paths::resolve()
        .ok()
        .and_then(|dirs| config::load(&dirs.config_file()).ok())
        .map_or_else(|| config::Config::default().appearance.theme, |cfg| cfg.appearance.theme);
    if let Ok(t) = theme_model::builtin(&theme_name) {
        let f = |c: u8| f64::from(c) / 255.0;
        return ThemePalette {
            bg: (f(t.deep.r) * 0.55, f(t.deep.g) * 0.55, f(t.deep.b) * 0.55),
            fg: (f(t.light.r), f(t.light.g), f(t.light.b)),
            accent: (f(t.accent.r), f(t.accent.g), f(t.accent.b)),
        };
    }
    ThemePalette { bg: (0.06, 0.035, 0.045), fg: (0.94, 0.85, 0.82), accent: (0.72, 0.43, 0.47) }
}

struct TermTab {
    area: gtk::DrawingArea,
    tab_label: gtk::Label,
    screen: RefCell<Screen>,
    pty: RefCell<Option<PtySession>>,
    cell_size: Cell<(f64, f64)>,
}

const TERM_MENU_PATH: &str = "/org/neodesk/Terminal/Menu";
const TERM_APP_ID: &str = "org.neodesk.Terminal";
const TERM_MENU: &[MenuSection] = &[
    MenuSection {
        id: 10,
        label: "_File",
        items: &[
            MenuEntry::Action { id: 101, label: "New Tab", shortcut: Some(&["Control", "Shift", "t"]) },
            MenuEntry::Action { id: 102, label: "Close Tab", shortcut: Some(&["Control", "Shift", "w"]) },
            MenuEntry::Separator { id: 103 },
            MenuEntry::Action { id: 104, label: "Close Window", shortcut: None },
        ],
    },
    MenuSection {
        id: 20,
        label: "_Edit",
        items: &[
            MenuEntry::Action { id: 201, label: "Copy", shortcut: Some(&["Control", "Shift", "c"]) },
            MenuEntry::Action { id: 202, label: "Paste", shortcut: Some(&["Control", "Shift", "v"]) },
        ],
    },
    MenuSection {
        id: 30,
        label: "_View",
        items: &[
            MenuEntry::Action { id: 301, label: "Zoom In", shortcut: Some(&["Control", "plus"]) },
            MenuEntry::Action { id: 302, label: "Zoom Out", shortcut: Some(&["Control", "minus"]) },
            MenuEntry::Action { id: 303, label: "Reset Zoom", shortcut: Some(&["Control", "0"]) },
        ],
    },
];

/// One frosted-glass NeoDesk Terminal window.
pub struct TerminalWindow {
    window: gtk::ApplicationWindow,
    notebook: gtk::Notebook,
    tabs: RefCell<Vec<Rc<TermTab>>>,
    font_pt: Cell<i32>,
    palette: ThemePalette,
    command: Option<Vec<String>>,
    menu_reg: RefCell<Option<AppMenuRegistration>>,
}

impl TerminalWindow {
    /// Open a frosted-glass terminal window (optionally running `command` instead of `$SHELL`).
    #[must_use]
    pub fn open(app: &gtk::Application, command: Option<Vec<String>>) -> Rc<Self> {
        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .title("NeoDesk Terminal")
            .default_width(DEFAULT_WIDTH)
            .default_height(DEFAULT_HEIGHT)
            .build();
        window.add_css_class("neodesk-terminal");

        let header = gtk::HeaderBar::new();
        let new_tab =
            gtk::Button::builder().icon_name("tab-new-symbolic").tooltip_text("New Tab (Ctrl+Shift+T)").build();
        new_tab.update_property(&[gtk::accessible::Property::Label("New Terminal Tab")]);
        header.pack_start(&new_tab);

        let copy_btn = gtk::Button::builder()
            .icon_name("edit-copy-symbolic")
            .tooltip_text("Copy Visible Text (Ctrl+Shift+C)")
            .build();
        copy_btn.update_property(&[gtk::accessible::Property::Label("Copy Output")]);
        let paste_btn =
            gtk::Button::builder().icon_name("edit-paste-symbolic").tooltip_text("Paste (Ctrl+Shift+V)").build();
        paste_btn.update_property(&[gtk::accessible::Property::Label("Paste")]);
        header.pack_end(&paste_btn);
        header.pack_end(&copy_btn);
        window.set_titlebar(Some(&header));

        let notebook = gtk::Notebook::builder().scrollable(true).hexpand(true).vexpand(true).build();
        window.set_child(Some(&notebook));

        let this = Rc::new(Self {
            window,
            notebook,
            tabs: RefCell::new(Vec::new()),
            font_pt: Cell::new(DEFAULT_FONT_PT),
            palette: active_palette(),
            command,
            menu_reg: RefCell::default(),
        });

        this.wire(&new_tab, &copy_btn, &paste_btn);
        this.wire_app_menu();
        this.add_tab();
        this.window.present();
        neodesk_core::memory::settle();
        this
    }

    fn wire(self: &Rc<Self>, new_tab: &gtk::Button, copy_btn: &gtk::Button, paste_btn: &gtk::Button) {
        let w = Rc::downgrade(self);
        new_tab.connect_clicked(move |_| {
            if let Some(this) = w.upgrade() {
                this.add_tab();
            }
        });
        let w = Rc::downgrade(self);
        copy_btn.connect_clicked(move |_| {
            if let Some(this) = w.upgrade() {
                this.copy_visible();
            }
        });
        let w = Rc::downgrade(self);
        paste_btn.connect_clicked(move |_| {
            if let Some(this) = w.upgrade() {
                this.paste_clipboard();
            }
        });

        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let w = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, mods| {
            let Some(this) = w.upgrade() else { return glib::Propagation::Proceed };
            if this.on_key(key, mods) { glib::Propagation::Stop } else { glib::Propagation::Proceed }
        });
        self.window.add_controller(keys);

        let keep = Rc::clone(self);
        self.window.connect_close_request(move |_| {
            for tab in keep.tabs.borrow().iter() {
                if let Some(pty) = tab.pty.borrow_mut().take() {
                    pty.close();
                }
            }
            keep.tabs.borrow_mut().clear();
            keep.menu_reg.borrow_mut().take();
            glib::Propagation::Proceed
        });
    }

    fn wire_app_menu(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let reg = AppMenuRegistration::register(
            TERM_APP_ID,
            TERM_MENU_PATH,
            TERM_MENU,
            Rc::new(move |id| {
                let Some(this) = weak.upgrade() else { return };
                match id {
                    101 => this.add_tab(),
                    102 => {
                        if let Some(tab) = this.current_tab() {
                            this.close_tab(&tab.area);
                        }
                    }
                    104 => this.window.close(),
                    201 => this.copy_visible(),
                    202 => this.paste_clipboard(),
                    301 => {
                        this.font_pt.set((this.font_pt.get() + 1).min(MAX_FONT_PT));
                        this.redraw_all();
                    }
                    302 => {
                        this.font_pt.set((this.font_pt.get() - 1).max(MIN_FONT_PT));
                        this.redraw_all();
                    }
                    303 => {
                        this.font_pt.set(DEFAULT_FONT_PT);
                        this.redraw_all();
                    }
                    _ => {}
                }
            }),
        );
        self.menu_reg.replace(reg);
    }

    fn current_tab(&self) -> Option<Rc<TermTab>> {
        let idx = usize::try_from(self.notebook.current_page()?).ok()?;
        self.tabs.borrow().get(idx).cloned()
    }

    fn add_tab(self: &Rc<Self>) {
        let area = gtk::DrawingArea::builder()
            .hexpand(true)
            .vexpand(true)
            .focusable(true)
            .accessible_role(gtk::AccessibleRole::Terminal)
            .build();
        area.update_property(&[gtk::accessible::Property::Label("Terminal canvas")]);

        let tab_box = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let tab_label = gtk::Label::new(Some("Terminal"));
        let close_btn = gtk::Button::builder().icon_name("window-close-symbolic").has_frame(false).build();
        close_btn.update_property(&[gtk::accessible::Property::Label("Close Terminal Tab")]);
        tab_box.append(&tab_label);
        tab_box.append(&close_btn);

        let tab = Rc::new(TermTab {
            area: area.clone(),
            tab_label: tab_label.clone(),
            screen: RefCell::new(Screen::new(80, 24)),
            pty: RefCell::new(None),
            cell_size: Cell::new((8.5, 17.0)),
        });

        let palette = self.palette;
        let font_pt_ref = self.font_pt.clone();
        let tab_draw = Rc::clone(&tab);
        area.set_draw_func(move |area, cr, width, height| {
            draw_terminal(area, cr, width, height, &tab_draw, palette, font_pt_ref.get());
        });

        let tab_resize = Rc::clone(&tab);
        area.connect_resize(move |_, w, h| {
            resize_tab_grid(&tab_resize, w, h);
        });

        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        let tab_scroll = Rc::clone(&tab);
        scroll.connect_scroll(move |_, _, dy| {
            let lines = if dy < 0.0 { 3_isize } else { -3_isize };
            tab_scroll.screen.borrow_mut().scroll_by(lines);
            tab_scroll.area.queue_draw();
            glib::Propagation::Stop
        });
        area.add_controller(scroll);

        let w = Rc::downgrade(self);
        let area_ref = area.clone();
        close_btn.connect_clicked(move |_| {
            if let Some(this) = w.upgrade() {
                this.close_tab(&area_ref);
            }
        });

        match PtySession::spawn(80, 24, self.command.as_deref()) {
            Ok((pty, mut rx)) => {
                tab.pty.replace(Some(pty));
                let tab_rx = Rc::downgrade(&tab);
                let win_rx = Rc::downgrade(self);
                glib::MainContext::default().spawn_local(async move {
                    while let Some(chunk) = rx.next().await {
                        let Some(tab) = tab_rx.upgrade() else { break };
                        {
                            let mut scr = tab.screen.borrow_mut();
                            scr.feed(&chunk);
                            tab.tab_label.set_text(&scr.title);
                        }
                        tab.area.queue_draw();
                    }
                    // Shell exited cleanly: close the tab.
                    if let (Some(this), Some(tab)) = (win_rx.upgrade(), tab_rx.upgrade()) {
                        this.close_tab(&tab.area);
                    }
                });
            }
            Err(err) => {
                tab.screen.borrow_mut().feed(format!("Failed to start shell: {err}\r\n").as_bytes());
            }
        }

        let page_num = self.notebook.append_page(&area, Some(&tab_box));
        self.tabs.borrow_mut().push(Rc::clone(&tab));
        self.notebook.set_current_page(Some(page_num));
        area.grab_focus();
    }

    fn close_tab(&self, area: &gtk::DrawingArea) {
        let pos = self.tabs.borrow().iter().position(|t| &t.area == area);
        if let Some(pos) = pos {
            let removed = self.tabs.borrow_mut().remove(pos);
            if let Some(pty) = removed.pty.borrow_mut().take() {
                pty.close();
            }
            if let Ok(idx) = u32::try_from(pos) {
                self.notebook.remove_page(Some(idx));
            }
            neodesk_core::memory::settle();
        }
        if self.tabs.borrow().is_empty() {
            self.window.close();
        }
    }

    fn on_key(self: &Rc<Self>, key: gdk::Key, mods: gdk::ModifierType) -> bool {
        let ctrl = mods.contains(gdk::ModifierType::CONTROL_MASK);
        let shift = mods.contains(gdk::ModifierType::SHIFT_MASK);
        if ctrl && shift {
            match key {
                gdk::Key::T | gdk::Key::t => {
                    self.add_tab();
                    return true;
                }
                gdk::Key::W | gdk::Key::w => {
                    if let Some(tab) = self.current_tab() {
                        self.close_tab(&tab.area);
                    }
                    return true;
                }
                gdk::Key::C | gdk::Key::c => {
                    self.copy_visible();
                    return true;
                }
                gdk::Key::V | gdk::Key::v => {
                    self.paste_clipboard();
                    return true;
                }
                _ => {}
            }
        }
        if ctrl && matches!(key, gdk::Key::plus | gdk::Key::equal | gdk::Key::KP_Add) {
            self.font_pt.set((self.font_pt.get() + 1).min(MAX_FONT_PT));
            self.redraw_all();
            return true;
        }
        if ctrl && matches!(key, gdk::Key::minus | gdk::Key::KP_Subtract) {
            self.font_pt.set((self.font_pt.get() - 1).max(MIN_FONT_PT));
            self.redraw_all();
            return true;
        }
        if shift && key == gdk::Key::Page_Up {
            if let Some(tab) = self.current_tab() {
                tab.screen.borrow_mut().scroll_by(12);
                tab.area.queue_draw();
            }
            return true;
        }
        if shift && key == gdk::Key::Page_Down {
            if let Some(tab) = self.current_tab() {
                tab.screen.borrow_mut().scroll_by(-12);
                tab.area.queue_draw();
            }
            return true;
        }

        let Some(tab) = self.current_tab() else { return false };
        if let Some(bytes) = encode_key(key, mods) {
            if let Some(pty) = tab.pty.borrow().as_ref() {
                pty.write_bytes(&bytes);
            }
            return true;
        }
        false
    }

    fn redraw_all(&self) {
        for tab in self.tabs.borrow().iter() {
            tab.area.queue_draw();
        }
    }

    fn copy_visible(&self) {
        let Some(tab) = self.current_tab() else { return };
        let text = tab.screen.borrow().visible_text();
        if let Some(display) = gdk::Display::default() {
            display.clipboard().set_text(&text);
        }
    }

    fn paste_clipboard(self: &Rc<Self>) {
        let Some(display) = gdk::Display::default() else { return };
        let w = Rc::downgrade(self);
        display.clipboard().read_text_async(gio::Cancellable::NONE, move |res| {
            if let Ok(Some(text)) = res
                && let Some(this) = w.upgrade()
                && let Some(tab) = this.current_tab()
                && let Some(pty) = tab.pty.borrow().as_ref()
            {
                pty.write_bytes(text.as_bytes());
            }
        });
    }
}

fn encode_key(key: gdk::Key, mods: gdk::ModifierType) -> Option<Vec<u8>> {
    let ctrl = mods.contains(gdk::ModifierType::CONTROL_MASK);
    let seq: &[u8] = match key {
        gdk::Key::Return | gdk::Key::KP_Enter => b"\r",
        gdk::Key::BackSpace => b"\x7f",
        gdk::Key::Tab => b"\t",
        gdk::Key::ISO_Left_Tab => b"\x1b[Z",
        gdk::Key::Escape => b"\x1b",
        gdk::Key::Up => b"\x1b[A",
        gdk::Key::Down => b"\x1b[B",
        gdk::Key::Right => b"\x1b[C",
        gdk::Key::Left => b"\x1b[D",
        gdk::Key::Home => b"\x1b[H",
        gdk::Key::End => b"\x1b[F",
        gdk::Key::Delete => b"\x1b[3~",
        gdk::Key::Page_Up => b"\x1b[5~",
        gdk::Key::Page_Down => b"\x1b[6~",
        _ => {
            let ch = key.to_unicode()?;
            if ctrl {
                let lower = ch.to_ascii_lowercase();
                if lower.is_ascii_lowercase() {
                    return Some(vec![(lower as u8) - b'a' + 1]);
                }
            }
            let mut buf = [0_u8; 4];
            return Some(ch.encode_utf8(&mut buf).as_bytes().to_vec());
        }
    };
    Some(seq.to_vec())
}

fn resize_tab_grid(tab: &TermTab, width: i32, height: i32) {
    let (cw, ch) = tab.cell_size.get();
    if cw <= 1.0 || ch <= 1.0 || width <= 0 || height <= 0 {
        return;
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // positive clamped viewport grid
    let cols = (((f64::from(width) - PAD_PX * 2.0) / cw).floor().max(10.0)) as usize;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // positive clamped viewport grid
    let rows = (((f64::from(height) - PAD_PX * 2.0) / ch).floor().max(4.0)) as usize;
    {
        let mut scr = tab.screen.borrow_mut();
        if scr.cols() == cols && scr.rows() == rows {
            return;
        }
        scr.resize(cols, rows);
    }
    if let Some(pty) = tab.pty.borrow().as_ref() {
        pty.resize(u16::try_from(cols).unwrap_or(80), u16::try_from(rows).unwrap_or(24));
    }
    tab.area.queue_draw();
}

fn draw_terminal(
    area: &gtk::DrawingArea,
    cr: &cairo::Context,
    width: i32,
    height: i32,
    tab: &TermTab,
    palette: ThemePalette,
    font_pt: i32,
) {
    cr.set_source_rgba(palette.bg.0, palette.bg.1, palette.bg.2, 0.96);
    let _ = cr.paint();

    let mut desc = pango::FontDescription::from_string(&format!("monospace {font_pt}"));
    let layout = pangocairo::functions::create_layout(cr);
    layout.set_font_description(Some(&desc));
    layout.set_text("M");
    let (ink_w, ink_h) = layout.pixel_size();
    let cw = f64::from(ink_w.max(6));
    let ch = f64::from(ink_h.max(12)) + 2.0;
    if (tab.cell_size.get().0 - cw).abs() > 0.1 || (tab.cell_size.get().1 - ch).abs() > 0.1 {
        tab.cell_size.set((cw, ch));
        resize_tab_grid(tab, width, height);
    }

    let scr = tab.screen.borrow();
    let (cur_r, cur_c) = scr.cursor();
    let show_cursor = scr.scroll_offset == 0;
    let rgb = |c: Color| (f64::from(c.r) / 255.0, f64::from(c.g) / 255.0, f64::from(c.b) / 255.0);

    for r in 0..scr.rows() {
        let row = scr.visible_row(r);
        #[allow(clippy::cast_precision_loss)] // row index fits cleanly in f64
        let y = PAD_PX + (r as f64) * ch;
        for (c, cell) in row.iter().enumerate() {
            #[allow(clippy::cast_precision_loss)] // col index fits cleanly in f64
            let x = PAD_PX + (c as f64) * cw;
            let (mut fg, mut bg) = (cell.attr.fg.map_or(palette.fg, rgb), cell.attr.bg.map(rgb));
            if cell.attr.inverse() {
                let old_bg = bg.unwrap_or(palette.bg);
                bg = Some(fg);
                fg = old_bg;
            }
            if let Some((br, bg_g, bb)) = bg {
                cr.set_source_rgb(br, bg_g, bb);
                cr.rectangle(x, y, cw, ch);
                let _ = cr.fill();
            }
            if show_cursor && r == cur_r && c == cur_c {
                cr.set_source_rgba(
                    palette.accent.0,
                    palette.accent.1,
                    palette.accent.2,
                    if area.has_focus() { 0.85 } else { 0.35 },
                );
                cr.rectangle(x, y, cw, ch);
                let _ = cr.fill();
                fg = palette.bg;
            }
            if cell.ch != ' ' {
                let alpha = if cell.attr.dim() { 0.6 } else { 1.0 };
                cr.set_source_rgba(fg.0, fg.1, fg.2, alpha);
                desc.set_weight(if cell.attr.bold() { pango::Weight::Bold } else { pango::Weight::Normal });
                layout.set_font_description(Some(&desc));
                let mut sbuf = [0_u8; 4];
                layout.set_text(cell.ch.encode_utf8(&mut sbuf));
                cr.move_to(x, y);
                pangocairo::functions::show_layout(cr, &layout);
            }
        }
    }
}
