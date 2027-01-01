// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Full-screen frosted-glass Workspace Overview overlay (`neodesk overview`).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use futures_channel::mpsc;
use futures_util::StreamExt as _;
use gtk::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer};
use neodesk_core::compositor::{Backend, Window};
use neodesk_services::capture;

use super::model::{WorkspaceGroup, group_workspaces, next_empty_workspace};
use crate::apps::Apps;
use crate::ui::overlay::close_on_switching;
use crate::ui::{layer, style};

const NAMESPACE: &str = "neodesk-overview";
const TITLE: &str = "Workspace Overview";
const CARD_THUMB_W: i32 = 220;
const CARD_THUMB_H: i32 = 132;

const CSS: &str = "
.neodesk-overview-root {
  padding: 32px 36px;
}
.neodesk-overview-bar {
  margin-bottom: 22px;
}
.neodesk-overview-title {
  font-size: 20px;
  font-weight: 700;
}
.neodesk-overview-search {
  min-width: 280px;
  border-radius: 14px;
  padding: 6px 12px;
}
.neodesk-overview-ws {
  min-width: 264px;
  padding: 14px;
  border-radius: 18px;
}
.neodesk-overview-ws.drop-active {
  border: 2px solid @accent_color;
}
.neodesk-glass .neodesk-overview-ws-hdr {
  font-size: 14px;
  font-weight: 700;
  padding: 6px 10px;
  border-radius: 10px;
  background: rgba(255, 255, 255, 0.06);
  border: none;
  margin-bottom: 10px;
}
.neodesk-glass .neodesk-overview-ws-hdr:hover {
  background: rgba(255, 255, 255, 0.14);
}
.neodesk-overview-win {
  padding: 8px;
  border-radius: 12px;
  background: rgba(255, 255, 255, 0.05);
}
.neodesk-overview-win:hover {
  background: rgba(255, 255, 255, 0.12);
}
.neodesk-overview-thumb {
  border-radius: 8px;
  background: rgba(0, 0, 0, 0.25);
}
.neodesk-overview-win-title {
  font-size: 12px;
  font-weight: 600;
}
.neodesk-overview-win-sub {
  font-size: 11px;
  opacity: 0.7;
}
.neodesk-glass .neodesk-overview-close {
  min-width: 24px;
  min-height: 24px;
  padding: 2px;
  border-radius: 999px;
  background: transparent;
  border: none;
}
.neodesk-glass .neodesk-overview-close:hover {
  background: rgba(255, 90, 90, 0.35);
}
.neodesk-overview-new {
  min-width: 180px;
  padding: 24px 18px;
  border-radius: 18px;
  opacity: 0.85;
}
";

struct Inner {
    compositor: Box<dyn Backend>,
    apps: Apps,
    window: gtk::Window,
    search: gtk::SearchEntry,
    strip: gtk::Box,
    all_windows: RefCell<Vec<Window>>,
    groups: RefCell<Vec<WorkspaceGroup>>,
    thumbs: RefCell<HashMap<String, gtk::Picture>>,
    generation: Cell<u64>,
    shown: Cell<bool>,
    shown_target: RefCell<Option<layer::ActiveTarget>>,
    _css: gtk::CssProvider,
}

/// Resident full-screen Workspace Overview surface (`neodesk overview`).
#[derive(Clone)]
pub struct WorkspaceOverview {
    inner: Rc<Inner>,
}

impl WorkspaceOverview {
    /// Construct the hidden fullscreen Workspace Overview surface.
    #[must_use]
    pub fn new(compositor: Box<dyn Backend>, apps: Apps) -> Self {
        let css = style::add_provider(CSS, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 10);
        let window = gtk::Window::builder().title(TITLE).decorated(false).build();
        window.add_css_class("neodesk-surface");
        layer::init(&window, NAMESPACE, Layer::Overlay, KeyboardMode::Exclusive);
        layer::anchor(&window, &[Edge::Top, Edge::Bottom, Edge::Left, Edge::Right], &[]);
        gtk4_layer_shell::LayerShell::set_exclusive_zone(&window, -1);
        window.update_property(&[gtk::accessible::Property::Label(TITLE)]);

        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(0)
            .css_classes(["neodesk-scrim", "neodesk-overview-root"])
            .build();

        let top_bar = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(16)
            .valign(gtk::Align::Center)
            .css_classes(["neodesk-overview-bar"])
            .build();
        let title_label = gtk::Label::builder()
            .label(TITLE)
            .xalign(0.0)
            .hexpand(true)
            .css_classes(["neodesk-overview-title"])
            .build();
        let search = gtk::SearchEntry::builder()
            .placeholder_text("Filter Windows…")
            .css_classes(["neodesk-overview-search"])
            .build();
        search.update_property(&[gtk::accessible::Property::Label("Filter overview")]);
        let close_btn = gtk::Button::builder()
            .icon_name("window-close-symbolic")
            .tooltip_text("Close Overview (Esc)")
            .css_classes(["neodesk-chip"])
            .build();
        close_btn.update_property(&[gtk::accessible::Property::Label("Close overview")]);
        top_bar.append(&title_label);
        top_bar.append(&search);
        top_bar.append(&close_btn);
        root.append(&top_bar);

        let strip = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(18)
            .valign(gtk::Align::Start)
            .halign(gtk::Align::Center)
            .build();
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Automatic)
            .vscrollbar_policy(gtk::PolicyType::Automatic)
            .hexpand(true)
            .vexpand(true)
            .child(&strip)
            .build();
        root.append(&scroll);
        window.set_child(Some(&root));

        let overview = Self {
            inner: Rc::new(Inner {
                compositor,
                apps,
                window,
                search,
                strip,
                all_windows: RefCell::new(Vec::new()),
                groups: RefCell::new(Vec::new()),
                thumbs: RefCell::new(HashMap::new()),
                generation: Cell::new(0),
                shown: Cell::new(false),
                shown_target: RefCell::new(None),
                _css: css,
            }),
        };
        overview.connect(&close_btn);
        overview
    }

    /// Toggle visibility of the Workspace Overview (relocating onto the active monitor/workspace if open elsewhere).
    #[must_use]
    pub fn toggle(&self) -> bool {
        if self.inner.shown.get()
            && !layer::should_relocate(self.inner.shown_target.borrow().as_ref(), &layer::active_target())
        {
            self.hide();
            false
        } else {
            self.open();
            true
        }
    }

    /// Open the overview, fetching live windows and async thumbnails.
    pub fn open(&self) {
        self.inner.search.set_text("");
        self.reload();
        layer::place_on_active_target(&self.inner.window, &mut self.inner.shown_target.borrow_mut());
        self.inner.shown.set(true);
        self.inner.window.set_visible(true);
        self.inner.window.present();
        self.inner.search.grab_focus();
    }

    /// Hide the overview and free thumbnail references.
    pub fn hide(&self) {
        *self.inner.shown_target.borrow_mut() = None;
        self.inner.shown.set(false);
        self.inner.window.set_visible(false);
        self.inner.thumbs.borrow_mut().clear();
    }

    /// Underlying overlay window (for latency tracking).
    #[must_use]
    pub fn window(&self) -> &gtk::Window {
        &self.inner.window
    }

    fn reload(&self) {
        let windows = match self.inner.compositor.windows() {
            Ok(list) => list,
            Err(err) => {
                glib::g_warning!("neodesk-shell", "overview: could not list windows: {err}");
                Vec::new()
            }
        };
        self.inner.all_windows.replace(windows);
        self.render_groups();
        self.capture_thumbnails();
    }

    fn render_groups(&self) {
        while let Some(child) = self.inner.strip.first_child() {
            self.inner.strip.remove(&child);
        }
        self.inner.thumbs.borrow_mut().clear();

        let query = self.inner.search.text().to_string();
        let groups = group_workspaces(&self.inner.all_windows.borrow(), &query);
        let next_ws = next_empty_workspace(&groups);

        for group in &groups {
            let col = self.build_workspace_card(group);
            self.inner.strip.append(&col);
        }
        let add_card = self.build_new_workspace_card(&next_ws);
        self.inner.strip.append(&add_card);

        self.inner.groups.replace(groups);
    }

    fn build_workspace_card(&self, group: &WorkspaceGroup) -> gtk::Box {
        let card = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .css_classes(["neodesk-glass", "neodesk-overview-ws"])
            .build();
        let header_text = format!("Workspace {}", group.name);
        let hdr = gtk::Button::builder().label(&header_text).css_classes(["neodesk-overview-ws-hdr"]).build();
        hdr.update_property(&[gtk::accessible::Property::Label(&header_text)]);
        let ws_name = group.name.clone();
        let weak = Rc::downgrade(&self.inner);
        hdr.connect_clicked(move |_| {
            Self::with(&weak, |this| {
                if let Err(err) = this.inner.compositor.switch_workspace(&ws_name) {
                    glib::g_warning!("neodesk-shell", "overview switch workspace failed: {err}");
                }
                this.hide();
            });
        });
        card.append(&hdr);

        for win in &group.windows {
            let win_card = self.build_window_card(win);
            card.append(&win_card);
        }
        self.attach_drop_target(&card, group.name.clone());
        card
    }

    fn build_window_card(&self, win: &Window) -> gtk::Box {
        let card = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .css_classes(["neodesk-overview-win"])
            .build();

        let thumb = gtk::Picture::builder()
            .width_request(CARD_THUMB_W)
            .height_request(CARD_THUMB_H)
            .content_fit(gtk::ContentFit::Contain)
            .css_classes(["neodesk-overview-thumb"])
            .build();
        if !win.stable_id.is_empty() {
            self.inner.thumbs.borrow_mut().insert(win.stable_id.clone(), thumb.clone());
        }
        card.append(&thumb);

        let footer =
            gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(6).valign(gtk::Align::Center).build();
        let app_name = self.app_label(win);
        let title_str = if win.title.is_empty() { app_name.clone() } else { win.title.clone() };
        let col = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(1).hexpand(true).build();
        let title_lbl = gtk::Label::builder()
            .label(&title_str)
            .use_markup(false)
            .xalign(0.0)
            .max_width_chars(24)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["neodesk-overview-win-title"])
            .build();
        let sub_lbl = gtk::Label::builder()
            .label(&app_name)
            .use_markup(false)
            .xalign(0.0)
            .max_width_chars(24)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["neodesk-overview-win-sub"])
            .build();
        col.append(&title_lbl);
        col.append(&sub_lbl);

        let close_btn = gtk::Button::builder()
            .icon_name("window-close-symbolic")
            .tooltip_text(format!("Close {title_str}"))
            .css_classes(["neodesk-overview-close"])
            .build();
        close_btn.update_property(&[gtk::accessible::Property::Label(&format!("Close {title_str}"))]);
        let win_close = win.clone();
        let weak_close = Rc::downgrade(&self.inner);
        close_btn.connect_clicked(move |_| {
            Self::with(&weak_close, |this| {
                if let Err(err) = this.inner.compositor.close_window(&win_close) {
                    glib::g_warning!("neodesk-shell", "overview close window failed: {err}");
                }
                this.reload();
            });
        });

        footer.append(&col);
        footer.append(&close_btn);
        card.append(&footer);

        // Click card to focus window & close overview.
        let click = gtk::GestureClick::new();
        click.set_button(1);
        let win_focus = win.clone();
        let weak_focus = Rc::downgrade(&self.inner);
        click.connect_released(move |_, _, _, _| {
            Self::with(&weak_focus, |this| {
                if let Err(err) = this.inner.compositor.focus_window(&win_focus) {
                    glib::g_warning!("neodesk-shell", "overview focus window failed: {err}");
                }
                this.hide();
            });
        });
        card.add_controller(click);

        // Drag window across workspace columns.
        let drag = gtk::DragSource::new();
        drag.set_actions(gtk::gdk::DragAction::MOVE);
        let addr = win.address.clone();
        drag.connect_prepare(move |_, _, _| Some(gtk::gdk::ContentProvider::for_value(&addr.to_value())));
        card.add_controller(drag);

        card
    }

    fn build_new_workspace_card(&self, next_ws: &str) -> gtk::Box {
        let card = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .valign(gtk::Align::Start)
            .css_classes(["neodesk-glass", "neodesk-overview-new"])
            .build();
        let label = format!("+ New workspace ({next_ws})");
        let btn = gtk::Button::builder().label(&label).css_classes(["neodesk-overview-ws-hdr"]).build();
        btn.update_property(&[gtk::accessible::Property::Label("New workspace")]);
        let target = next_ws.to_owned();
        let weak = Rc::downgrade(&self.inner);
        btn.connect_clicked(move |_| {
            Self::with(&weak, |this| {
                if let Err(err) = this.inner.compositor.switch_workspace(&target) {
                    glib::g_warning!("neodesk-shell", "overview new workspace failed: {err}");
                }
                this.hide();
            });
        });
        card.append(&btn);
        self.attach_drop_target(&card, next_ws.to_owned());
        card
    }

    fn attach_drop_target(&self, widget: &gtk::Box, target_ws: String) {
        let drop = gtk::DropTarget::new(String::static_type(), gtk::gdk::DragAction::MOVE);
        let weak = Rc::downgrade(&self.inner);
        drop.connect_drop(move |_, value, _, _| {
            let Ok(address) = value.get::<String>() else { return false };
            let Some(inner) = weak.upgrade() else { return false };
            let this = Self { inner };
            let target = this.inner.all_windows.borrow().iter().find(|w| w.address == address).cloned();
            let Some(win) = target else { return false };
            if let Err(err) = this.inner.compositor.move_window_to_workspace(&win, &target_ws) {
                glib::g_warning!("neodesk-shell", "overview move window failed: {err}");
                return false;
            }
            this.reload();
            true
        });
        widget.add_controller(drop);
    }

    fn capture_thumbnails(&self) {
        let epoch = self.inner.generation.get().wrapping_add(1);
        self.inner.generation.set(epoch);
        let ids: Vec<String> = self
            .inner
            .all_windows
            .borrow()
            .iter()
            .filter(|w| !w.stable_id.is_empty())
            .map(|w| w.stable_id.clone())
            .collect();
        if ids.is_empty() {
            return;
        }
        let (tx, mut rx) = mpsc::unbounded::<(String, glib::Bytes)>();
        let _ = std::thread::Builder::new().name("neodesk-overview-cap".to_owned()).spawn(move || {
            for id in ids {
                if let Some(ppm) = capture::capture_window(&id)
                    && tx.unbounded_send((id, ppm)).is_err()
                {
                    break;
                }
            }
        });
        let weak = Rc::downgrade(&self.inner);
        glib::MainContext::default().spawn_local(async move {
            while let Some((id, ppm)) = rx.next().await {
                let Some(inner) = weak.upgrade() else { break };
                if inner.generation.get() != epoch || !inner.shown.get() {
                    break;
                }
                if let Some(pic) = inner.thumbs.borrow().get(&id)
                    && let Some(pixbuf) = capture::decode_ppm(&ppm)
                    && let Ok(stride) = usize::try_from(pixbuf.rowstride())
                {
                    let format = if pixbuf.has_alpha() {
                        gtk::gdk::MemoryFormat::R8g8b8a8
                    } else {
                        gtk::gdk::MemoryFormat::R8g8b8
                    };
                    let texture = gtk::gdk::MemoryTexture::new(
                        pixbuf.width(),
                        pixbuf.height(),
                        format,
                        &pixbuf.read_pixel_bytes(),
                        stride,
                    );
                    pic.set_paintable(Some(&texture));
                }
            }
        });
    }

    fn app_label(&self, win: &Window) -> String {
        let apps = self.inner.apps.current();
        if let Some(app) = apps
            .by_window_class
            .get(&win.wm_class.to_lowercase())
            .or_else(|| apps.by_window_class.get(&win.initial_class.to_lowercase()))
        {
            return app.name.clone();
        }
        if win.wm_class.is_empty() { win.initial_class.clone() } else { win.wm_class.clone() }
    }

    fn connect(&self, close_btn: &gtk::Button) {
        let weak = Rc::downgrade(&self.inner);
        close_btn.connect_clicked(move |_| Self::with(&weak, Self::hide));

        let weak = Rc::downgrade(&self.inner);
        self.inner.search.connect_search_changed(move |_| {
            Self::with(&weak, Self::render_groups);
        });

        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(&self.inner);
        keys.connect_key_pressed(move |_, key, _, _| {
            let Some(inner) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let this = Self { inner };
            match key {
                gtk::gdk::Key::Escape => {
                    this.hide();
                    glib::Propagation::Stop
                }
                gtk::gdk::Key::Return | gtk::gdk::Key::KP_Enter => {
                    let first_win = this.inner.groups.borrow().iter().find_map(|g| g.windows.first().cloned());
                    if let Some(win) = first_win {
                        let _ = this.inner.compositor.focus_window(&win);
                        this.hide();
                    }
                    glib::Propagation::Stop
                }
                _ if this.inner.search.text().is_empty() => {
                    if let Some(ch) = key.to_unicode()
                        && matches!(ch, '1'..='9')
                    {
                        let _ = this.inner.compositor.switch_workspace(&ch.to_string());
                        this.hide();
                        return glib::Propagation::Stop;
                    }
                    glib::Propagation::Proceed
                }
                _ => glib::Propagation::Proceed,
            }
        });
        self.inner.window.add_controller(keys);

        let weak = Rc::downgrade(&self.inner);
        self.inner.window.connect_close_request(move |_| {
            Self::with(&weak, Self::hide);
            glib::Propagation::Stop
        });
        close_on_switching(&self.inner.window);
    }

    fn with(weak: &Weak<Inner>, f: impl FnOnce(&Self)) {
        if let Some(inner) = weak.upgrade() {
            f(&Self { inner });
        }
    }
}
