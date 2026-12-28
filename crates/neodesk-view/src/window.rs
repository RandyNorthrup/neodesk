// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native GTK 4 Image Viewer window (`neodesk-view`).

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread;

use futures_channel::mpsc as async_mpsc;
use futures_util::StreamExt;
use gdk_pixbuf::{Pixbuf, PixbufRotation};
use gtk::prelude::*;
use gtk::{gdk, gio, glib, pango};
use neodesk_core::appmenu::{AppMenuRegistration, MenuEntry, MenuSection};
use neodesk_core::compositor::Backend;
use neodesk_core::compositor::hyprland::Hyprland;
use neodesk_core::theme::render::neodesk_css::{self, APP_CHROME_CLASS};
use neodesk_core::theme::{model as theme_model, recolour};
use neodesk_core::{config, launching, paths};

use crate::editor::{self, Annotation, EditTool, EditorState, NormRect};
use crate::editor_ui::{self, EditorBar, EditorHooks};
use crate::folder;
use crate::pdf;
use crate::picture::ZoomPicture;
use crate::zoom;

const CSS: &str = r#"
window.viewer { background: #0d0809; color: #e0bfb8; }
.viewer-title { font-size: 11px; font-weight: bold; color: #f0d4cf; }
.viewer-subtitle { font-size: 9.5px; color: rgba(224, 191, 184, 0.65); }
window.viewer headerbar button.edit { background: #b76e79; color: #1a0f12; font-weight: bold; padding: 0 10px;
                                      border-color: #b76e79; }
window.viewer headerbar button.edit:hover { background: #c98591; color: #1a0f12; }
window.viewer headerbar button.edit label { color: #1a0f12; }
.zoom-label { font-size: 9pt; color: rgba(224, 191, 184, 0.7); min-width: 44px; font-feature-settings: "tnum"; }
.canvas { background: #0d0809; }
.message { color: rgba(224, 191, 184, 0.6); font-size: 12pt; }
.editor-bar-wrap { background: rgba(26, 15, 18, 0.94); border-bottom: 1px solid rgba(183, 110, 121, 0.28); }
.editor-bar { padding: 6px 12px; }
button.editor-tool { background: rgba(255, 255, 255, 0.06); color: #f0d4cf;
                     border: 1px solid rgba(224, 191, 184, 0.16); border-radius: 8px;
                     padding: 3px 10px; min-height: 28px; box-shadow: none; font-size: 9.5pt; }
button.editor-tool:hover { background: rgba(224, 191, 184, 0.14); }
button.editor-tool.active-tool { background: rgba(183, 110, 121, 0.38); border-color: #d4949f; font-weight: bold; }
button.editor-tool.editor-accent { background: #b76e79; color: #1a0f12; border-color: #b76e79; font-weight: bold; }
button.editor-tool.editor-accent:hover { background: #c98591; color: #1a0f12; }
button.editor-tool:disabled { opacity: 0.38; }
button.editor-swatch { min-width: 22px; min-height: 22px; padding: 0; border-radius: 999px;
                       border: 2px solid rgba(255, 255, 255, 0.25); box-shadow: none; }
button.editor-swatch.active-swatch { border: 2px solid #ffffff; }
button.swatch-0 { background: #d4949f; }
button.swatch-1 { background: #e85d6c; }
button.swatch-2 { background: #f2b950; }
button.swatch-3 { background: #5cc98f; }
button.swatch-4 { background: #58a6ff; }
button.swatch-5 { background: #f8f4f2; }
.viewer-share-menu { padding: 6px; min-width: 190px; }
button.share-item { background: transparent; color: #f0d4cf; border: none; border-radius: 8px;
                    padding: 6px 10px; box-shadow: none; }
button.share-item:hover { background: rgba(224, 191, 184, 0.14); }
.viewer-toast { background: rgba(28, 16, 20, 0.92); color: #f8ebe8;
                border: 1px solid rgba(183, 110, 121, 0.45); border-radius: 999px;
                padding: 6px 16px; margin-bottom: 18px; font-size: 9.5pt; font-weight: 600; }
.viewer-empty-title { font-size: 16pt; font-weight: 700; color: #f8ebe8; }
.viewer-empty-sub { font-size: 10pt; color: rgba(224, 191, 184, 0.70); }
button.viewer-empty-btn { background: #b76e79; color: #1a0f12; font-weight: 700;
                          border: 1px solid #b76e79; border-radius: 999px;
                          padding: 9px 22px; box-shadow: none; }
button.viewer-empty-btn:hover { background: #c98591; }
window.viewer.compact-header headerbar button.edit label { font-size: 0; }
"#;

const DEFAULT_WIDTH: i32 = 1100;
/// How long a toast stays visible before it hides itself.
const TOAST_HIDE_DELAY: std::time::Duration = std::time::Duration::from_millis(2400);
const DEFAULT_HEIGHT: i32 = 760;
const TITLE_MAX_CHARS: i32 = 40;
const BUTTON_SPACING: i32 = 6;
const MESSAGE_WIDTH_CHARS: i32 = 60;
const EDITOR_APP: &str = "gimp.desktop";
const EDITOR_FALLBACK_ICON: &str = "applications-graphics-symbolic";
const CANNOT_SHOW: &str = "Cannot show this image";
const QUARTER_TURN: i32 = 90;
const FULL_TURN: i32 = 360;
const DOUBLE_CLICK: i32 = 2;
const IMAGE_PAGE: &str = "image";
const MESSAGE_PAGE: &str = "message";
const EMPTY_PAGE: &str = "empty";

const VIEWER_MENU_PATH: &str = "/org/neodesk/ImageViewer/Menu";
const VIEWER_APP_ID: &str = "org.neodesk.ImageViewer";
const VIEWER_MENU: &[MenuSection] = &[
    MenuSection {
        id: 10,
        label: "_File",
        items: &[
            MenuEntry::Action { id: 101, label: "Open Image or PDF\u{2026}", shortcut: Some(&["Control", "o"]) },
            MenuEntry::Action { id: 102, label: "Show in File Explorer", shortcut: Some(&["Control", "Return"]) },
            MenuEntry::Action { id: 103, label: "Open in Editor", shortcut: Some(&["e"]) },
            MenuEntry::Separator { id: 104 },
            MenuEntry::Action { id: 105, label: "Close", shortcut: Some(&["Control", "w"]) },
        ],
    },
    MenuSection {
        id: 20,
        label: "_Image",
        items: &[
            MenuEntry::Action { id: 201, label: "Rotate Left", shortcut: Some(&["Shift", "r"]) },
            MenuEntry::Action { id: 202, label: "Rotate Right", shortcut: Some(&["r"]) },
            MenuEntry::Separator { id: 203 },
            MenuEntry::Action { id: 204, label: "Markup & Crop", shortcut: Some(&["m"]) },
            MenuEntry::Action { id: 205, label: "Copy Image", shortcut: Some(&["Control", "c"]) },
        ],
    },
    MenuSection {
        id: 30,
        label: "_View",
        items: &[
            MenuEntry::Action { id: 301, label: "Zoom In", shortcut: Some(&["plus"]) },
            MenuEntry::Action { id: 302, label: "Zoom Out", shortcut: Some(&["minus"]) },
            MenuEntry::Action { id: 303, label: "Fit / Actual Size", shortcut: Some(&["f"]) },
            MenuEntry::Separator { id: 304 },
            MenuEntry::Action { id: 305, label: "Previous Image", shortcut: Some(&["Left"]) },
            MenuEntry::Action { id: 306, label: "Next Image", shortcut: Some(&["Right"]) },
            MenuEntry::Action { id: 307, label: "Full Screen", shortcut: Some(&["F11"]) },
        ],
    },
];

/// Work item handed to the single-worker image / PDF decoding thread.
struct DecodeJob {
    token: u64,
    path: PathBuf,
    rotation: i32,
    pdf_page: Option<usize>,
}

/// Raw decoded pixel buffer (`Send`-safe) turned into a `gdk::MemoryTexture` on the main thread.
struct DecodedPixels {
    width: i32,
    height: i32,
    has_alpha: bool,
    stride: usize,
    bytes: glib::Bytes,
    orig_width: i32,
    orig_height: i32,
}

/// Decoded output returned from the worker thread back to the GLib main loop.
struct Decoded {
    token: u64,
    result: Result<DecodedPixels, String>,
}

/// One Image Viewer window showing images from a folder.
pub struct ViewerWindow {
    /// Underlying GTK application window.
    pub window: gtk::ApplicationWindow,
    title: gtk::Label,
    subtitle: gtk::Label,
    zoom_label: gtk::Label,
    prev_button: gtk::Button,
    next_button: gtk::Button,
    picture: ZoomPicture,
    scroller: gtk::ScrolledWindow,
    overlay_canvas: gtk::DrawingArea,
    editor_state: Rc<RefCell<EditorState>>,
    editor_bar: EditorBar,
    markup_toggle: gtk::ToggleButton,
    toast_label: gtk::Label,
    toast_timer: RefCell<Option<glib::SourceId>>,
    current_pixbuf: RefCell<Option<Pixbuf>>,
    message: gtk::Label,
    stack: gtk::Stack,
    path: RefCell<PathBuf>,
    images: RefCell<Vec<PathBuf>>,
    index: Cell<usize>,
    pdf_pages: Cell<usize>,
    pdf_page: Cell<usize>,
    has_image: Cell<bool>,
    rotation: Cell<i32>,
    token: Arc<AtomicU64>,
    worker: RefCell<Option<mpsc::Sender<DecodeJob>>>,
    pointer: Cell<Option<(f64, f64)>>,
    travel: RefCell<zoom::Travel>,
    me: RefCell<Weak<ViewerWindow>>,
    menu_reg: RefCell<Option<AppMenuRegistration>>,
}

/// Install the unified NeoDesk app chrome, recoloured viewer CSS, and matching GTK colour scheme on `display`.
pub fn install_style(display: &gdk::Display) {
    let theme_name = paths::resolve()
        .ok()
        .and_then(|dirs| config::load(&dirs.config_file()).ok())
        .map_or_else(|| config::Config::default().appearance.theme, |cfg| cfg.appearance.theme);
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
    let styled = theme.as_ref().and_then(|t| recolour::recolour(CSS, t).ok()).unwrap_or_else(|| CSS.to_owned());
    let provider = gtk::CssProvider::new();
    provider.load_from_string(&styled);
    gtk::style_context_add_provider_for_display(display, &provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1);
}

fn pixels_of(orig: &Pixbuf, turned: &Pixbuf) -> DecodedPixels {
    DecodedPixels {
        width: turned.width(),
        height: turned.height(),
        has_alpha: turned.has_alpha(),
        stride: usize::try_from(turned.rowstride()).unwrap_or(0),
        bytes: turned.read_pixel_bytes(),
        orig_width: orig.width(),
        orig_height: orig.height(),
    }
}

fn pixbuf_from_pixels(pixels: &DecodedPixels) -> Pixbuf {
    Pixbuf::from_bytes(
        &pixels.bytes,
        gdk_pixbuf::Colorspace::Rgb,
        pixels.has_alpha,
        8,
        pixels.width,
        pixels.height,
        i32::try_from(pixels.stride).unwrap_or(pixels.width * if pixels.has_alpha { 4 } else { 3 }),
    )
}

fn texture_for(pixels: &DecodedPixels) -> gdk::MemoryTexture {
    let format = if pixels.has_alpha { gdk::MemoryFormat::R8g8b8a8 } else { gdk::MemoryFormat::R8g8b8 };
    gdk::MemoryTexture::new(pixels.width, pixels.height, format, &pixels.bytes, pixels.stride)
}

fn prepare_centered_overlay_geometry() -> (i32, i32) {
    if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_none() {
        return (DEFAULT_WIDTH, DEFAULT_HEIGHT);
    }
    let hypr = Hyprland::default();
    let (mw, mh) = hypr.monitors().ok().and_then(|mons| mons.into_iter().find(|m| m.focused)).map_or(
        (i64::from(DEFAULT_WIDTH), i64::from(DEFAULT_HEIGHT)),
        |m| {
            let (lw, lh) = m.logical_size();
            let max_w = (lw - 32).max(320);
            let max_h = (lh - 32).max(280);
            ((lw * 82 / 100).clamp(360, 1280).min(max_w), (lh * 84 / 100).clamp(300, 860).min(max_h))
        },
    );
    let _ = hypr.ensure_centered_preview_rule("org.neodesk.ImageViewer", mw, mh);
    (i32::try_from(mw).unwrap_or(DEFAULT_WIDTH), i32::try_from(mh).unwrap_or(DEFAULT_HEIGHT))
}

fn rotate_pixbuf(pixbuf: &Pixbuf, rotation: i32) -> Result<Pixbuf, String> {
    let angle = match rotation.rem_euclid(FULL_TURN) {
        90 => PixbufRotation::Clockwise,
        180 => PixbufRotation::Upsidedown,
        270 => PixbufRotation::Counterclockwise,
        _ => return Ok(pixbuf.clone()),
    };
    pixbuf.rotate_simple(angle).ok_or_else(|| "could not rotate image".to_owned())
}

fn decode_from_file(path: &Path) -> Result<Pixbuf, String> {
    let raw = Pixbuf::from_file(path).map_err(|err| err.message().to_string())?;
    Ok(raw.apply_embedded_orientation().unwrap_or(raw))
}

fn editor_icon() -> String {
    gio_unix::DesktopAppInfo::new(EDITOR_APP)
        .and_then(|info| info.icon())
        .and_then(|icon| IconExt::to_string(&icon))
        .map_or_else(|| EDITOR_FALLBACK_ICON.to_owned(), |s| s.to_string())
}

fn header_button(icon: &str, tooltip: &str, label: Option<&str>) -> gtk::Button {
    let button = gtk::Button::builder().tooltip_text(tooltip).focusable(false).build();
    if let Some(text) = label {
        let content = gtk::Box::new(gtk::Orientation::Horizontal, BUTTON_SPACING);
        content.append(&gtk::Image::from_icon_name(icon));
        content.append(&gtk::Label::new(Some(text)));
        button.set_child(Some(&content));
    } else {
        button.set_icon_name(icon);
        button.update_property(&[gtk::accessible::Property::Label(tooltip)]);
    }
    button
}

struct HeaderBarWidgets {
    bar: gtk::HeaderBar,
    title: gtk::Label,
    subtitle: gtk::Label,
    zoom_label: gtk::Label,
    open_button: gtk::Button,
    prev_button: gtk::Button,
    next_button: gtk::Button,
    rot_left: gtk::Button,
    rot_right: gtk::Button,
    markup_toggle: gtk::ToggleButton,
    edit: gtk::Button,
    reveal: gtk::Button,
    fullscreen: gtk::Button,
    zoom_in: gtk::Button,
    zoom_out: gtk::Button,
    fit: gtk::Button,
}

fn build_header() -> HeaderBarWidgets {
    let bar = gtk::HeaderBar::new();
    let title = gtk::Label::builder()
        .ellipsize(pango::EllipsizeMode::End)
        .width_chars(1)
        .max_width_chars(TITLE_MAX_CHARS)
        .build();
    title.add_css_class("viewer-title");
    let subtitle = gtk::Label::builder().ellipsize(pango::EllipsizeMode::End).width_chars(1).build();
    subtitle.add_css_class("viewer-subtitle");
    let titles = gtk::Box::new(gtk::Orientation::Vertical, 0);
    titles.set_valign(gtk::Align::Center);
    titles.append(&title);
    titles.append(&subtitle);
    bar.set_title_widget(Some(&titles));

    let open_button = header_button("document-open-symbolic", "Open Image or PDF (Ctrl+O)", None);
    let prev_button = header_button("go-previous-symbolic", "Previous image (\u{2190})", None);
    let next_button = header_button("go-next-symbolic", "Next image (\u{2192})", None);
    let rot_left = header_button("object-rotate-left-symbolic", "Rotate left (Shift+R)", None);
    let rot_right = header_button("object-rotate-right-symbolic", "Rotate right (R)", None);
    let zoom_out = header_button("zoom-out-symbolic", "Zoom out (\u{2212})", None);
    let zoom_label = gtk::Label::new(None);
    zoom_label.add_css_class("zoom-label");
    let zoom_in = header_button("zoom-in-symbolic", "Zoom in (+)", None);
    bar.pack_start(&open_button);
    bar.pack_start(&prev_button);
    bar.pack_start(&next_button);
    bar.pack_start(&rot_left);
    bar.pack_start(&rot_right);
    bar.pack_start(&zoom_out);
    bar.pack_start(&zoom_label);
    bar.pack_start(&zoom_in);

    let markup_toggle = gtk::ToggleButton::builder()
        .icon_name("document-edit-symbolic")
        .tooltip_text("Markup & Crop (M)")
        .focusable(false)
        .build();
    markup_toggle.update_property(&[gtk::accessible::Property::Label("Markup & Crop (M)")]);

    let edit = header_button(&editor_icon(), "Edit in GIMP", None);
    edit.add_css_class("edit");
    edit.update_property(&[gtk::accessible::Property::Label("Edit in GIMP")]);
    let reveal = header_button("folder-open-symbolic", "Show in folder (Ctrl+Enter)", None);
    let fullscreen = header_button("view-fullscreen-symbolic", "Full screen (F11)", None);
    let fit = header_button("zoom-fit-best-symbolic", "Fit / actual size (F)", None);

    bar.pack_end(&fullscreen);
    bar.pack_end(&edit);
    bar.pack_end(&markup_toggle);
    bar.pack_end(&reveal);
    bar.pack_end(&fit);

    HeaderBarWidgets {
        bar,
        title,
        subtitle,
        zoom_label,
        open_button,
        prev_button,
        next_button,
        rot_left,
        rot_right,
        markup_toggle,
        edit,
        reveal,
        fullscreen,
        zoom_in,
        zoom_out,
        fit,
    }
}

fn build_overflow_menu_button(header: &HeaderBarWidgets, hooks: &Rc<EditorHooks>) -> (gtk::MenuButton, gtk::Box) {
    let menu = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .css_classes(["viewer-share-menu"])
        .build();
    let popover = gtk::Popover::builder().child(&menu).autohide(true).build();

    let extra_narrow = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(4).visible(false).build();
    let add_btn_item = |parent: &gtk::Box, label: &str, target: &gtk::Button| {
        let item = gtk::Button::builder().label(label).halign(gtk::Align::Fill).css_classes(["share-item"]).build();
        let target_ref = target.clone();
        let pop_ref = popover.clone();
        item.connect_clicked(move |_| {
            pop_ref.popdown();
            target_ref.emit_clicked();
        });
        parent.append(&item);
    };
    let add_hook_item = |parent: &gtk::Box, label: &str, action: Box<dyn Fn()>| {
        let item = gtk::Button::builder().label(label).halign(gtk::Align::Fill).css_classes(["share-item"]).build();
        let pop_ref = popover.clone();
        item.connect_clicked(move |_| {
            pop_ref.popdown();
            action();
        });
        parent.append(&item);
    };
    add_btn_item(&extra_narrow, "Previous Image (\u{2190})", &header.prev_button);
    add_btn_item(&extra_narrow, "Next Image (\u{2192})", &header.next_button);
    let h = Rc::clone(hooks);
    add_hook_item(&extra_narrow, "Copy Image (Ctrl+C)", Box::new(move || (h.copy_image)()));
    let h = Rc::clone(hooks);
    add_hook_item(&extra_narrow, "Copy File Path", Box::new(move || (h.copy_path)()));
    let h = Rc::clone(hooks);
    add_hook_item(&extra_narrow, "Save Copy", Box::new(move || (h.save)(false)));
    extra_narrow.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    menu.append(&extra_narrow);

    let items: [(&str, &gtk::Button); 7] = [
        ("Rotate Left (Shift+R)", &header.rot_left),
        ("Rotate Right (R)", &header.rot_right),
        ("Zoom In (+)", &header.zoom_in),
        ("Zoom Out (\u{2212})", &header.zoom_out),
        ("Fit / Actual Size (F)", &header.fit),
        ("Show in Folder", &header.reveal),
        ("Open in Editor (E)", &header.edit),
    ];
    for (label, target) in items {
        add_btn_item(&menu, label, target);
    }
    let btn = gtk::MenuButton::builder()
        .icon_name("view-more-symbolic")
        .tooltip_text("More Actions")
        .popover(&popover)
        .focusable(false)
        .visible(true)
        .build();
    btn.update_property(&[gtk::accessible::Property::Label("More Actions")]);
    (btn, extra_narrow)
}

impl ViewerWindow {
    /// Build and present an empty centered Image Viewer window with a file chooser & drag-and-drop welcome screen.
    pub fn open_empty(app: &gtk::Application) -> Rc<Self> {
        Self::build(app, None, false)
    }

    /// Build and present a centered preview / editor window, optionally starting with the Markup toolbar expanded.
    pub fn open_with_markup(app: &gtk::Application, path: &Path, open_markup: bool) -> Rc<Self> {
        Self::build(app, Some(path), open_markup)
    }

    fn build(app: &gtk::Application, initial_path: Option<&Path>, open_markup: bool) -> Rc<Self> {
        let (init_w, init_h) = prepare_centered_overlay_geometry();
        let window =
            gtk::ApplicationWindow::builder().application(app).default_width(init_w).default_height(init_h).build();
        window.add_css_class(APP_CHROME_CLASS);
        window.add_css_class("viewer");

        let header = build_header();
        window.set_titlebar(Some(&header.bar));

        let weak_slot: Rc<RefCell<Weak<Self>>> = Rc::default();
        let editor_state = Rc::new(RefCell::new(EditorState::default()));
        let hooks = Rc::new(build_editor_hooks(&weak_slot));
        let share_btn = editor_ui::build_share_button(&hooks);
        header.bar.pack_end(&share_btn);
        let (more_btn, extra_narrow_box) = build_overflow_menu_button(&header, &hooks);
        header.bar.pack_end(&more_btn);
        let editor_bar = editor_ui::build_editor_bar(&editor_state, &hooks);

        let resize_ref = Rc::clone(&weak_slot);
        let picture = ZoomPicture::new(move || {
            if let Some(this) = resize_ref.borrow().upgrade() {
                this.update_zoom_label();
                this.overlay_canvas.queue_draw();
            }
        });
        let (scroller, overlay_canvas, toast_label, message, stack) = build_canvas_stack(&picture, &header.open_button);

        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.append(&editor_bar.revealer);
        root.append(&stack);
        window.set_child(Some(&root));

        let abs = initial_path.map(|p| p.canonicalize().unwrap_or_else(|_| p.to_path_buf()));
        let token = Arc::new(AtomicU64::new(0));

        let this = Rc::new(Self {
            window,
            title: header.title.clone(),
            subtitle: header.subtitle.clone(),
            zoom_label: header.zoom_label.clone(),
            prev_button: header.prev_button.clone(),
            next_button: header.next_button.clone(),
            picture,
            scroller,
            overlay_canvas,
            editor_state,
            editor_bar,
            markup_toggle: header.markup_toggle.clone(),
            toast_label,
            toast_timer: RefCell::new(None),
            current_pixbuf: RefCell::new(None),
            message,
            stack,
            path: RefCell::new(abs.clone().unwrap_or_default()),
            images: RefCell::new(abs.clone().map_or_else(Vec::new, |p| vec![p])),
            index: Cell::new(0),
            pdf_pages: Cell::new(0),
            pdf_page: Cell::new(1),
            has_image: Cell::new(false),
            rotation: Cell::new(0),
            token,
            worker: RefCell::default(),
            pointer: Cell::new(None),
            travel: RefCell::default(),
            me: RefCell::default(),
            menu_reg: RefCell::default(),
        });
        this.me.replace(Rc::downgrade(&this));
        weak_slot.replace(Rc::downgrade(&this));

        this.spawn_worker();
        this.wire_buttons(&header);
        this.wire_editor_canvas();
        this.wire_controllers();
        this.wire_drop_target();
        this.wire_app_menu();
        this.wire_responsive_header(&more_btn, &share_btn, &extra_narrow_box, &header);
        this.init_content(abs.as_deref(), open_markup);
        this.window.present();
        neodesk_core::memory::settle();
        this
    }

    fn init_content(&self, abs: Option<&Path>, open_markup: bool) {
        if let Some(p) = abs {
            self.open_path(p);
            if open_markup {
                self.markup_toggle.set_active(true);
            }
        } else {
            self.title.set_text("Image Viewer");
            self.subtitle.set_text("Drop an image or PDF here");
            self.window.set_title(Some("Image Viewer"));
            self.prev_button.set_sensitive(false);
            self.next_button.set_sensitive(false);
            self.stack.set_visible_child_name(EMPTY_PAGE);
        }
    }

    fn spawn_worker(self: &Rc<Self>) {
        let (tx, rx) = mpsc::channel::<DecodeJob>();
        let token = Arc::clone(&self.token);
        let (res_tx, mut res_rx) = async_mpsc::unbounded::<Decoded>();

        let _ = thread::Builder::new().name("neodesk-view-decoder".to_owned()).spawn(move || {
            let mut cached: Option<(PathBuf, Option<usize>, Pixbuf)> = None;
            for job in rx {
                if job.token != token.load(Ordering::Relaxed) {
                    continue;
                }
                let result = match &cached {
                    Some((cached_path, cached_page, pb))
                        if *cached_path == job.path && *cached_page == job.pdf_page =>
                    {
                        rotate_pixbuf(pb, job.rotation).map(|turned| pixels_of(pb, &turned))
                    }
                    _ => {
                        let decoded = match job.pdf_page {
                            Some(page) => pdf::render_page(&job.path, page, pdf::RENDER_DPI),
                            None => decode_from_file(&job.path),
                        };
                        decoded.and_then(|pb| {
                            let turned = rotate_pixbuf(&pb, job.rotation)?;
                            let pixels = pixels_of(&pb, &turned);
                            cached = Some((job.path.clone(), job.pdf_page, pb));
                            Ok(pixels)
                        })
                    }
                };
                if res_tx.unbounded_send(Decoded { token: job.token, result }).is_err() {
                    break;
                }
            }
        });

        let weak = Rc::downgrade(self);
        glib::MainContext::default().spawn_local(async move {
            while let Some(decoded) = res_rx.next().await {
                let Some(this) = weak.upgrade() else {
                    break;
                };
                this.on_decoded(decoded);
            }
        });

        self.worker.replace(Some(tx));
    }

    fn wire_buttons(self: &Rc<Self>, header: &HeaderBarWidgets) {
        let bind = |btn: &gtk::Button, f: fn(&Rc<Self>)| {
            let weak = Rc::downgrade(self);
            btn.connect_clicked(move |_| {
                if let Some(this) = weak.upgrade() {
                    f(&this);
                }
            });
        };
        bind(&header.open_button, |w| w.choose_file());
        bind(&self.prev_button, |w| w.step(-1));
        bind(&self.next_button, |w| w.step(1));
        bind(&header.rot_left, |w| w.rotate(-QUARTER_TURN));
        bind(&header.rot_right, |w| w.rotate(QUARTER_TURN));
        bind(&header.edit, |w| w.edit());
        bind(&header.reveal, |w| w.reveal());
        bind(&header.fullscreen, |w| w.toggle_fullscreen());
        bind(&header.zoom_in, |w| w.zoom_by(zoom::ZOOM_STEP, None));
        bind(&header.zoom_out, |w| w.zoom_by(1.0 / zoom::ZOOM_STEP, None));
        bind(&header.fit, |w| w.toggle_fit());
    }

    fn wire_controllers(self: &Rc<Self>) {
        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, state| {
            let Some(this) = weak.upgrade() else { return glib::Propagation::Proceed };
            if this.on_key_pressed(key, state) { glib::Propagation::Stop } else { glib::Propagation::Proceed }
        });
        self.window.add_controller(keys);

        let motion = gtk::EventControllerMotion::new();
        let weak = Rc::downgrade(self);
        motion.connect_motion(move |_, x, y| {
            if let Some(this) = weak.upgrade() {
                this.pointer.set(Some((x, y)));
            }
        });
        self.scroller.add_controller(motion);

        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        let weak = Rc::downgrade(self);
        scroll.connect_scroll(move |ctrl, _dx, dy| {
            let Some(this) = weak.upgrade() else { return glib::Propagation::Proceed };
            let wheel = ctrl.unit() == gdk::ScrollUnit::Wheel;
            let ctrl_down = ctrl.current_event_state().contains(gdk::ModifierType::CONTROL_MASK);
            if this.on_scrolled(dy, wheel, ctrl_down) { glib::Propagation::Stop } else { glib::Propagation::Proceed }
        });
        let weak = Rc::downgrade(self);
        scroll.connect_scroll_end(move |_| {
            if let Some(this) = weak.upgrade() {
                this.travel.borrow_mut().reset();
            }
        });
        self.scroller.add_controller(scroll);

        let pinch = gtk::GestureZoom::new();
        let pinch_start = Rc::new(Cell::new(zoom::ACTUAL_SIZE));
        let (weak, ps) = (Rc::downgrade(self), Rc::clone(&pinch_start));
        pinch.connect_begin(move |_, _| {
            if let Some(this) = weak.upgrade() {
                ps.set(this.current_zoom());
            }
        });
        let (weak, ps) = (Rc::downgrade(self), Rc::clone(&pinch_start));
        pinch.connect_scale_changed(move |_, scale| {
            if let Some(this) = weak.upgrade() {
                this.set_zoom(ps.get() * scale, this.pointer.get());
            }
        });
        self.scroller.add_controller(pinch);

        let drag = gtk::GestureDrag::new();
        let origin = Rc::new(Cell::new((0.0_f64, 0.0_f64)));
        let (weak, orig) = (Rc::downgrade(self), Rc::clone(&origin));
        drag.connect_drag_begin(move |_, _, _| {
            if let Some(this) = weak.upgrade() {
                orig.set((this.scroller.hadjustment().value(), this.scroller.vadjustment().value()));
            }
        });
        let (weak, orig) = (Rc::downgrade(self), Rc::clone(&origin));
        drag.connect_drag_update(move |_, dx, dy| {
            if let Some(this) = weak.upgrade()
                && this.picture.zoom().is_some()
            {
                let (ox, oy) = orig.get();
                this.scroller.hadjustment().set_value(ox - dx);
                this.scroller.vadjustment().set_value(oy - dy);
            }
        });
        self.scroller.add_controller(drag);

        let double = gtk::GestureClick::new();
        let weak = Rc::downgrade(self);
        double.connect_pressed(move |_, presses, _, _| {
            if presses == DOUBLE_CLICK
                && let Some(this) = weak.upgrade()
            {
                this.toggle_fit();
            }
        });
        self.scroller.add_controller(double);

        let keep = Rc::clone(self);
        self.window.connect_close_request(move |_| {
            keep.worker.borrow_mut().take();
            keep.menu_reg.borrow_mut().take();
            glib::Propagation::Proceed
        });
    }

    fn wire_drop_target(self: &Rc<Self>) {
        let drop_target = gtk::DropTarget::new(gio::File::static_type(), gdk::DragAction::COPY);
        let weak = Rc::downgrade(self);
        drop_target.connect_drop(move |_, value, _, _| {
            if let Ok(file) = value.get::<gio::File>()
                && let Some(path) = file.path()
                && let Some(this) = weak.upgrade()
            {
                this.open_path(&path);
                return true;
            }
            false
        });
        self.window.add_controller(drop_target);
    }

    fn wire_app_menu(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let reg = AppMenuRegistration::register(
            VIEWER_APP_ID,
            VIEWER_MENU_PATH,
            VIEWER_MENU,
            Rc::new(move |id| {
                let Some(this) = weak.upgrade() else { return };
                match id {
                    101 => this.choose_file(),
                    102 => this.reveal(),
                    103 => this.edit(),
                    105 => this.window.close(),
                    201 => this.rotate(-QUARTER_TURN),
                    202 => this.rotate(QUARTER_TURN),
                    204 => this.markup_toggle.set_active(!this.markup_toggle.is_active()),
                    205 => this.copy_image_to_clipboard(),
                    301 => this.zoom_by(zoom::ZOOM_STEP, None),
                    302 => this.zoom_by(1.0 / zoom::ZOOM_STEP, None),
                    303 => this.toggle_fit(),
                    305 => this.step(-1),
                    306 => this.step(1),
                    307 => this.toggle_fullscreen(),
                    _ => {}
                }
            }),
        );
        self.menu_reg.replace(reg);
    }

    fn choose_file(&self) {
        let dialog = gtk::FileDialog::builder().title("Open Image or PDF").modal(true).build();
        let filter = gtk::FileFilter::new();
        filter.set_name(Some("Images & PDFs"));
        filter.add_mime_type("image/*");
        filter.add_mime_type("application/pdf");
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&filter);
        dialog.set_filters(Some(&filters));

        let weak = self.me.borrow().clone();
        dialog.open(Some(&self.window), gio::Cancellable::NONE, move |res| {
            if let Ok(file) = res
                && let Some(path) = file.path()
                && let Some(this) = weak.upgrade()
            {
                this.open_path(&path);
            }
        });
    }

    fn open_path(&self, path: &Path) {
        if path.is_dir() {
            self.pdf_pages.set(0);
            self.pdf_page.set(1);
            let images = folder::images_in_dir(path);
            if let Some(first) = images.first().cloned() {
                self.path.replace(first);
                self.images.replace(images);
                self.index.set(0);
                self.load_current();
            } else {
                let name = path
                    .file_name()
                    .map_or_else(|| path.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned());
                self.path.replace(path.to_path_buf());
                self.images.replace(Vec::new());
                self.index.set(0);
                self.has_image.set(false);
                self.current_pixbuf.replace(None);
                self.title.set_text(&name);
                self.subtitle.set_text("0 images");
                self.window.set_title(Some(&name));
                self.prev_button.set_sensitive(false);
                self.next_button.set_sensitive(false);
                self.message.set_text("This folder contains no supported images");
                self.stack.set_visible_child_name(MESSAGE_PAGE);
            }
            return;
        }
        if pdf::is_pdf(path) {
            let total = pdf::page_count(path).unwrap_or(1);
            self.path.replace(path.to_path_buf());
            self.images.replace(vec![path.to_path_buf()]);
            self.index.set(0);
            self.pdf_pages.set(total);
            self.pdf_page.set(1);
            self.load_current();
            return;
        }
        self.pdf_pages.set(0);
        self.pdf_page.set(1);
        let images = folder::folder_images(path);
        let index = images.iter().position(|p| p == path).unwrap_or(0);
        self.path.replace(path.to_path_buf());
        self.images.replace(images);
        self.index.set(index);
        self.load_current();
    }

    fn load_current(&self) {
        let path = self.path.borrow().clone();
        let name =
            path.file_name().map_or_else(|| path.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned());
        self.title.set_text(&name);
        self.window.set_title(Some(&name));
        let pdf_total = self.pdf_pages.get();
        if pdf_total > 0 {
            let page = self.pdf_page.get();
            self.prev_button.set_sensitive(page > 1);
            self.next_button.set_sensitive(page < pdf_total);
        } else {
            let count = self.images.borrow().len();
            let idx = self.index.get();
            self.prev_button.set_sensitive(idx > 0);
            self.next_button.set_sensitive(idx + 1 < count);
        }
        self.rotation.set(0);
        self.editor_state.borrow_mut().reset_for_new_image();
        self.editor_bar.sync(&self.editor_state.borrow());
        self.overlay_canvas.queue_draw();
        self.submit_decode(path);
    }

    fn submit_decode(&self, path: PathBuf) {
        let next_token = self.token.fetch_add(1, Ordering::Relaxed) + 1;
        let pdf_page = (self.pdf_pages.get() > 0).then(|| self.pdf_page.get());
        let job = DecodeJob { token: next_token, path, rotation: self.rotation.get(), pdf_page };
        if let Some(tx) = self.worker.borrow().as_ref() {
            let _ = tx.send(job);
        }
    }

    fn on_decoded(&self, decoded: Decoded) {
        if decoded.token != self.token.load(Ordering::Relaxed) {
            return;
        }
        let pdf_total = self.pdf_pages.get();
        let count = self.images.borrow().len();
        let idx = self.index.get() + 1;
        let pos_text = if pdf_total > 0 {
            format!("Page {} of {pdf_total}  \u{00b7}  PDF", self.pdf_page.get())
        } else {
            format!("{idx} of {count}")
        };
        match decoded.result {
            Err(err) => {
                self.has_image.set(false);
                self.current_pixbuf.replace(None);
                self.message.set_text(&format!("{CANNOT_SHOW}\n{err}"));
                self.stack.set_visible_child_name(MESSAGE_PAGE);
                self.subtitle.set_text(&pos_text);
            }
            Ok(pixels) => {
                let pb = pixbuf_from_pixels(&pixels);
                let texture = texture_for(&pixels);
                self.current_pixbuf.replace(Some(pb));
                self.has_image.set(true);
                self.stack.set_visible_child_name(IMAGE_PAGE);
                self.picture.set_paintable(Some(&texture));
                self.subtitle
                    .set_text(&format!("{pos_text}  \u{00b7}  {} \u{00d7} {}", pixels.orig_width, pixels.orig_height));
                self.fit();
                self.overlay_canvas.queue_draw();
                neodesk_core::memory::settle();
            }
        }
    }

    fn step(&self, delta: isize) {
        let pdf_total = self.pdf_pages.get();
        if pdf_total > 0 {
            let cur = self.pdf_page.get().saturating_sub(1);
            let next = folder::stepped(cur, delta, pdf_total) + 1;
            if next != self.pdf_page.get() {
                self.pdf_page.set(next);
                self.load_current();
            }
            return;
        }
        let count = self.images.borrow().len();
        let next = folder::stepped(self.index.get(), delta, count);
        if next != self.index.get() {
            let path = self.images.borrow()[next].clone();
            self.index.set(next);
            self.path.replace(path);
            self.load_current();
        }
    }

    fn jump(&self, index: usize) {
        if self.pdf_pages.get() > 0 {
            let target = if index == 0 { 1 } else { self.pdf_pages.get() };
            if target != self.pdf_page.get() {
                self.pdf_page.set(target);
                self.load_current();
            }
            return;
        }
        let current = isize::try_from(self.index.get()).unwrap_or(0);
        let target = isize::try_from(index).unwrap_or(0);
        self.step(target - current);
    }

    fn rotate(&self, degrees: i32) {
        if !self.has_image.get() {
            return;
        }
        let next = (self.rotation.get() + degrees).rem_euclid(FULL_TURN);
        self.rotation.set(next);
        let current_path = self.path.borrow().clone();
        self.submit_decode(current_path);
    }

    fn fit(&self) {
        self.picture.set_zoom(None);
        self.scroller.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Never);
        self.update_zoom_label();
    }

    fn current_zoom(&self) -> f64 {
        let Some(paintable) = self.picture.paintable() else {
            return zoom::ACTUAL_SIZE;
        };
        if let Some(scale) = self.picture.zoom() {
            return scale;
        }
        zoom::fitted(
            (self.picture.width(), self.picture.height()),
            (paintable.intrinsic_width(), paintable.intrinsic_height()),
        )
    }

    fn set_zoom(&self, wanted: f64, anchor: Option<(f64, f64)>) {
        if self.picture.paintable().is_none() {
            return;
        }
        let old = self.current_zoom();
        let new = zoom::clamped(wanted);
        let hadj = self.scroller.hadjustment();
        let vadj = self.scroller.vadjustment();
        let (ax, ay) =
            anchor.unwrap_or((f64::from(self.scroller.width()) / 2.0, f64::from(self.scroller.height()) / 2.0));
        let x = zoom::anchored_offset(hadj.value(), ax, old, new);
        let y = zoom::anchored_offset(vadj.value(), ay, old, new);
        self.picture.set_zoom(Some(new));
        self.scroller.set_policy(gtk::PolicyType::Automatic, gtk::PolicyType::Automatic);
        let weak = self.me.borrow().clone();
        glib::idle_add_local_once(move || {
            hadj.set_value(x);
            vadj.set_value(y);
            if let Some(this) = weak.upgrade() {
                this.update_zoom_label();
            }
        });
    }

    fn zoom_by(&self, factor: f64, anchor: Option<(f64, f64)>) {
        self.set_zoom(self.current_zoom() * factor, anchor);
    }

    fn toggle_fit(&self) {
        if zoom::toggles_to_actual(self.picture.zoom(), self.current_zoom()) {
            self.set_zoom(zoom::ACTUAL_SIZE, None);
        } else {
            self.fit();
        }
    }

    fn update_zoom_label(&self) {
        let text = zoom::label(self.current_zoom());
        if self.zoom_label.text() != text {
            self.zoom_label.set_text(&text);
        }
    }

    fn edit(&self) {
        let Some(info) = gio_unix::DesktopAppInfo::new(EDITOR_APP) else {
            glib::g_warning!("neodesk-view", "GIMP ({EDITOR_APP}) is not installed");
            return;
        };
        let Some(desktop_file) = info.filename() else { return };
        let path_str = self.path.borrow().to_string_lossy().into_owned();
        let mut run = |argv: &[String]| launching::spawn::<std::collections::hash_map::RandomState>(argv, None);
        let _ = launching::launch_app(&desktop_file.to_string_lossy(), &mut run, &[path_str]);
    }

    fn reveal(&self) {
        let path_str = self.path.borrow().to_string_lossy().into_owned();
        let mut run = |argv: &[String]| launching::spawn::<std::collections::hash_map::RandomState>(argv, None);
        let _ = launching::reveal(&path_str, &mut run);
    }

    fn toggle_fullscreen(&self) {
        if self.window.is_fullscreen() {
            self.window.unfullscreen();
        } else {
            self.window.fullscreen();
        }
    }

    fn on_scrolled(&self, dy: f64, wheel: bool, ctrl: bool) -> bool {
        if ctrl {
            self.zoom_by(zoom::scroll_factor(dy, wheel), self.pointer.get());
            return true;
        }
        if self.picture.zoom().is_some() {
            return false;
        }
        let steps = if wheel { zoom::wheel_step(dy) } else { self.travel.borrow_mut().scrolled(dy) };
        if steps != 0 {
            self.step(steps);
        }
        true
    }

    fn on_key_pressed(&self, key: gdk::Key, state: gdk::ModifierType) -> bool {
        let ctrl = state.contains(gdk::ModifierType::CONTROL_MASK);
        let shift = state.contains(gdk::ModifierType::SHIFT_MASK);
        if key == gdk::Key::Escape {
            if self.window.is_fullscreen() {
                self.window.unfullscreen();
            } else {
                self.window.close();
            }
            return true;
        }
        if ctrl && matches!(key, gdk::Key::w | gdk::Key::W) {
            self.window.close();
            return true;
        }
        if ctrl && matches!(key, gdk::Key::o | gdk::Key::O) {
            self.choose_file();
            return true;
        }
        if ctrl && matches!(key, gdk::Key::Return | gdk::Key::KP_Enter) {
            self.reveal();
            return true;
        }
        if ctrl && matches!(key, gdk::Key::s | gdk::Key::S) {
            self.save_edits(!shift);
            return true;
        }
        if ctrl && matches!(key, gdk::Key::z | gdk::Key::Z) {
            let changed =
                if shift { self.editor_state.borrow_mut().redo() } else { self.editor_state.borrow_mut().undo() };
            if changed {
                self.refresh_editor_overlay();
            }
            return true;
        }
        if ctrl && matches!(key, gdk::Key::c | gdk::Key::C) {
            self.copy_image_to_clipboard();
            return true;
        }
        if ctrl {
            return false;
        }
        match key {
            gdk::Key::Left | gdk::Key::Page_Up | gdk::Key::BackSpace => self.step(-1),
            gdk::Key::Right | gdk::Key::Page_Down | gdk::Key::space => self.step(1),
            gdk::Key::Home => self.jump(0),
            gdk::Key::End => self.jump(self.images.borrow().len().saturating_sub(1)),
            gdk::Key::f | gdk::Key::F => self.toggle_fit(),
            gdk::Key::F11 => self.toggle_fullscreen(),
            gdk::Key::plus | gdk::Key::equal | gdk::Key::KP_Add => self.zoom_by(zoom::ZOOM_STEP, None),
            gdk::Key::minus | gdk::Key::KP_Subtract => self.zoom_by(1.0 / zoom::ZOOM_STEP, None),
            gdk::Key::_0 => self.fit(),
            gdk::Key::_1 => self.set_zoom(zoom::ACTUAL_SIZE, None),
            gdk::Key::r => self.rotate(QUARTER_TURN),
            gdk::Key::R => self.rotate(if shift { -QUARTER_TURN } else { QUARTER_TURN }),
            gdk::Key::e | gdk::Key::E => self.edit(),
            gdk::Key::m | gdk::Key::M => self.markup_toggle.set_active(!self.markup_toggle.is_active()),
            _ => return false,
        }
        true
    }

    fn wire_responsive_header(
        self: &Rc<Self>,
        more_btn: &gtk::MenuButton,
        share_btn: &gtk::MenuButton,
        extra_narrow_box: &gtk::Box,
        header: &HeaderBarWidgets,
    ) {
        let win_ref = self.window.clone();
        let more = more_btn.clone();
        let share = share_btn.clone();
        let extra_narrow = extra_narrow_box.clone();
        let prev = self.prev_button.clone();
        let next = self.next_button.clone();
        let overflowed: Vec<gtk::Widget> = vec![
            header.rot_left.clone().upcast(),
            header.rot_right.clone().upcast(),
            header.zoom_in.clone().upcast(),
            self.zoom_label.clone().upcast(),
            header.zoom_out.clone().upcast(),
            header.fit.clone().upcast(),
            header.reveal.clone().upcast(),
            header.edit.clone().upcast(),
        ];
        // Start with secondary actions folded into the overflow menu so GTK never inflates the
        // window's minimum width past a half-screen or narrow tile before the first layout pass.
        for item in &overflowed {
            item.set_visible(false);
        }
        let apply = Rc::new(move |w: i32| {
            let narrow = w < 1020;
            let ultra_narrow = w < 540;
            let compact = w < 1060;
            if compact {
                win_ref.add_css_class("compact-header");
            } else {
                win_ref.remove_css_class("compact-header");
            }
            more.set_visible(narrow);
            extra_narrow.set_visible(ultra_narrow);
            prev.set_visible(!ultra_narrow);
            next.set_visible(!ultra_narrow);
            share.set_visible(!ultra_narrow);
            for item in &overflowed {
                item.set_visible(!narrow);
            }
        });
        let apply_realize = Rc::clone(&apply);
        self.window.connect_realize(move |win| {
            if let Some(surface) = win.surface() {
                let last_w = Cell::new(0_i32);
                let cb = Rc::clone(&apply_realize);
                surface.connect_layout(move |surf, w, _| {
                    let eff_w =
                        surf.display().monitor_at_surface(surf).map_or(w, |mon| w.min(mon.geometry().width().max(320)));
                    if eff_w > 0 && last_w.get() != eff_w {
                        last_w.set(eff_w);
                        cb(eff_w);
                    }
                });
            }
        });
        self.window.connect_map(move |win| {
            let w_ref = win.clone();
            let cb = Rc::clone(&apply);
            glib::idle_add_local_once(move || {
                let w = w_ref.width();
                if w > 0 {
                    cb(w);
                }
            });
        });
    }

    fn wire_editor_canvas(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.markup_toggle.connect_toggled(move |btn| {
            let Some(this) = weak.upgrade() else { return };
            let on = btn.is_active();
            this.editor_state.borrow_mut().active = on;
            this.editor_bar.revealer.set_reveal_child(on);
            this.overlay_canvas.set_can_target(on);
            if on {
                this.fit();
            }
            this.refresh_editor_overlay();
        });

        let weak = Rc::downgrade(self);
        self.overlay_canvas.set_draw_func(move |_, cr, vw, vh| {
            let Some(this) = weak.upgrade() else { return };
            let Some((ox, oy, rw, rh)) = this.rendered_image_rect(f64::from(vw), f64::from(vh)) else { return };
            editor::draw_overlay(cr, &this.editor_state.borrow(), ox, oy, rw, rh);
        });

        let drag = gtk::GestureDrag::new();
        let drag_start = Rc::new(Cell::new((0.0_f64, 0.0_f64)));
        let (weak, ds) = (Rc::downgrade(self), Rc::clone(&drag_start));
        drag.connect_drag_begin(move |_, sx, sy| {
            let Some(this) = weak.upgrade() else { return };
            if !this.editor_state.borrow().active {
                return;
            }
            ds.set((sx, sy));
            if let Some((nx, ny)) = this.viewport_to_norm(sx, sy) {
                let mut st = this.editor_state.borrow_mut();
                let color = st.color();
                let width = st.stroke_width();
                match st.tool {
                    EditTool::Pen => st.draft = Some(Annotation::Pen { points: vec![(nx, ny)], color, width }),
                    EditTool::Arrow => {
                        st.draft = Some(Annotation::Arrow { start: (nx, ny), end: (nx, ny), color, width });
                    }
                    EditTool::Rect => {
                        st.draft =
                            Some(Annotation::Rect { rect: NormRect { x: nx, y: ny, w: 0.0, h: 0.0 }, color, width });
                    }
                    EditTool::Redact => {
                        st.draft = Some(Annotation::Redact { rect: NormRect { x: nx, y: ny, w: 0.0, h: 0.0 } });
                    }
                    EditTool::Crop => st.crop = Some(NormRect { x: nx, y: ny, w: 0.0, h: 0.0 }),
                }
                drop(st);
                this.refresh_editor_overlay();
            }
        });

        let (weak, ds) = (Rc::downgrade(self), Rc::clone(&drag_start));
        drag.connect_drag_update(move |_, dx, dy| {
            let Some(this) = weak.upgrade() else { return };
            let (sx, sy) = ds.get();
            let (Some((nx0, ny0)), Some((nx1, ny1))) =
                (this.viewport_to_norm(sx, sy), this.viewport_to_norm(sx + dx, sy + dy))
            else {
                return;
            };
            let (iw, ih) = this.current_image_dims();
            let mut st = this.editor_state.borrow_mut();
            let aspect = st.aspect;
            match st.tool {
                EditTool::Pen => {
                    if let Some(Annotation::Pen { points, .. }) = &mut st.draft {
                        points.push((nx1, ny1));
                    }
                }
                EditTool::Arrow => {
                    if let Some(Annotation::Arrow { end, .. }) = &mut st.draft {
                        *end = (nx1, ny1);
                    }
                }
                EditTool::Rect => {
                    if let Some(Annotation::Rect { rect, .. }) = &mut st.draft {
                        *rect = NormRect::from_drag(nx0, ny0, nx1, ny1, editor::CropAspect::Free, iw, ih);
                    }
                }
                EditTool::Redact => {
                    if let Some(Annotation::Redact { rect }) = &mut st.draft {
                        *rect = NormRect::from_drag(nx0, ny0, nx1, ny1, editor::CropAspect::Free, iw, ih);
                    }
                }
                EditTool::Crop => {
                    st.crop = Some(NormRect::from_drag(nx0, ny0, nx1, ny1, aspect, iw, ih));
                }
            }
            drop(st);
            this.refresh_editor_overlay();
        });

        let weak = Rc::downgrade(self);
        drag.connect_drag_end(move |_, _, _| {
            let Some(this) = weak.upgrade() else { return };
            let mut st = this.editor_state.borrow_mut();
            if let Some(draft) = st.draft.take() {
                st.push_annotation(draft);
            }
            drop(st);
            this.refresh_editor_overlay();
        });
        self.overlay_canvas.add_controller(drag);
    }

    fn current_image_dims(&self) -> (f64, f64) {
        self.picture
            .paintable()
            .map_or((0.0, 0.0), |p| (f64::from(p.intrinsic_width()), f64::from(p.intrinsic_height())))
    }

    fn rendered_image_rect(&self, vw: f64, vh: f64) -> Option<(f64, f64, f64, f64)> {
        let (iw, ih) = self.current_image_dims();
        if iw <= 0.0 || ih <= 0.0 {
            return None;
        }
        Some(editor::image_rect_in_viewport(vw, vh, iw, ih, self.picture.zoom()))
    }

    fn viewport_to_norm(&self, vx: f64, vy: f64) -> Option<(f64, f64)> {
        let vw = f64::from(self.overlay_canvas.width());
        let vh = f64::from(self.overlay_canvas.height());
        let (ox, oy, rw, rh) = self.rendered_image_rect(vw, vh)?;
        if rw <= 0.0 || rh <= 0.0 {
            return None;
        }
        Some((((vx - ox) / rw).clamp(0.0, 1.0), ((vy - oy) / rh).clamp(0.0, 1.0)))
    }

    fn refresh_editor_overlay(&self) {
        self.editor_bar.sync(&self.editor_state.borrow());
        self.overlay_canvas.queue_draw();
    }

    fn apply_crop(&self) {
        let crop = self.editor_state.borrow().crop;
        let Some(rect) = crop.filter(|r| r.is_valid()) else { return };
        let Some(src) = self.current_pixbuf.borrow().clone() else { return };
        let anns = self.editor_state.borrow().annotations.clone();
        match editor::bake_pixbuf(&src, &anns, Some(rect)) {
            Ok(baked) => {
                let bw = baked.width();
                let bh = baked.height();
                let pixels = pixels_of(&baked, &baked);
                let texture = texture_for(&pixels);
                self.current_pixbuf.replace(Some(baked));
                self.picture.set_paintable(Some(&texture));
                {
                    let mut st = self.editor_state.borrow_mut();
                    st.clear_markup();
                    st.dirty = true;
                }
                let count = self.images.borrow().len();
                let idx = self.index.get() + 1;
                self.subtitle.set_text(&format!("{idx} of {count}  \u{00b7}  {bw} \u{00d7} {bh}"));
                self.fit();
                self.refresh_editor_overlay();
                self.show_toast(&format!("Cropped to {bw} \u{00d7} {bh}"));
            }
            Err(err) => self.show_toast(&err),
        }
    }

    fn bake_current_pixbuf(&self) -> Result<Pixbuf, String> {
        let Some(src) = self.current_pixbuf.borrow().clone() else {
            return Err("No image loaded".to_owned());
        };
        let st = self.editor_state.borrow();
        let crop = st.crop.filter(|r| r.is_valid());
        editor::bake_pixbuf(&src, &st.annotations, crop)
    }

    fn save_edits(&self, overwrite: bool) {
        let baked = match self.bake_current_pixbuf() {
            Ok(pb) => pb,
            Err(err) => {
                self.show_toast(&err);
                return;
            }
        };
        let orig = self.path.borrow().clone();
        let target = if overwrite { orig.clone() } else { editor::save_copy_path(&orig) };
        match editor::save_pixbuf_atomic(&baked, &target) {
            Ok(()) => {
                let pixels = pixels_of(&baked, &baked);
                let texture = texture_for(&pixels);
                self.current_pixbuf.replace(Some(baked));
                self.picture.set_paintable(Some(&texture));
                self.editor_state.borrow_mut().reset_for_new_image();
                self.refresh_editor_overlay();
                let name = target
                    .file_name()
                    .map_or_else(|| target.display().to_string(), |n| n.to_string_lossy().into_owned());
                self.show_toast(&format!("Saved {name}"));
            }
            Err(err) => self.show_toast(&err),
        }
    }

    fn copy_image_to_clipboard(&self) {
        let baked = match self.bake_current_pixbuf() {
            Ok(pb) => pb,
            Err(err) => {
                self.show_toast(&err);
                return;
            }
        };
        let pixels = pixels_of(&baked, &baked);
        let texture = texture_for(&pixels);
        self.window.clipboard().set_texture(&texture);
        self.show_toast("Copied image to clipboard");
    }

    fn copy_path_to_clipboard(&self) {
        let text = self.path.borrow().to_string_lossy().into_owned();
        self.window.clipboard().set_text(&text);
        self.show_toast("Copied file path to clipboard");
    }

    fn show_toast(&self, msg: &str) {
        if let Some(prev) = self.toast_timer.borrow_mut().take() {
            prev.remove();
        }
        self.toast_label.set_text(msg);
        self.toast_label.set_visible(true);
        let weak = self.me.borrow().clone();
        let id = glib::timeout_add_local_once(TOAST_HIDE_DELAY, move || {
            if let Some(this) = weak.upgrade() {
                this.toast_timer.borrow_mut().take();
                this.toast_label.set_visible(false);
            }
        });
        self.toast_timer.replace(Some(id));
    }
}

fn build_canvas_stack(
    picture: &ZoomPicture,
    open_button: &gtk::Button,
) -> (gtk::ScrolledWindow, gtk::DrawingArea, gtk::Label, gtk::Label, gtk::Stack) {
    let scroller = gtk::ScrolledWindow::builder().child(picture).hexpand(true).vexpand(true).build();
    scroller.add_css_class("canvas");

    let overlay_canvas = gtk::DrawingArea::builder().hexpand(true).vexpand(true).can_target(false).build();
    let toast_label = gtk::Label::builder()
        .halign(gtk::Align::Center)
        .valign(gtk::Align::End)
        .visible(false)
        .css_classes(["viewer-toast"])
        .build();

    let overlay = gtk::Overlay::new();
    overlay.set_child(Some(&scroller));
    overlay.add_overlay(&overlay_canvas);
    overlay.add_overlay(&toast_label);

    let message = gtk::Label::builder()
        .wrap(true)
        .wrap_mode(pango::WrapMode::WordChar)
        .justify(gtk::Justification::Center)
        .max_width_chars(MESSAGE_WIDTH_CHARS)
        .build();
    message.add_css_class("message");

    let empty = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .margin_start(16)
        .margin_end(16)
        .build();
    empty.append(&gtk::Image::builder().icon_name("image-x-generic-symbolic").pixel_size(64).build());
    empty.append(
        &gtk::Label::builder()
            .label("Open an Image or PDF")
            .wrap(true)
            .justify(gtk::Justification::Center)
            .css_classes(["viewer-empty-title"])
            .build(),
    );
    empty.append(
        &gtk::Label::builder()
            .label("Supports PNG, JPEG, WebP, SVG, AVIF, HEIC, GIF, TIFF, and PDF")
            .wrap(true)
            .justify(gtk::Justification::Center)
            .css_classes(["viewer-empty-sub"])
            .build(),
    );
    let choose_btn = gtk::Button::builder().label("Choose File\u{2026}").css_classes(["viewer-empty-btn"]).build();
    let open_clone = open_button.clone();
    choose_btn.connect_clicked(move |_| open_clone.emit_clicked());
    empty.append(&choose_btn);

    let stack = gtk::Stack::new();
    stack.set_vexpand(true);
    stack.add_named(&overlay, Some(IMAGE_PAGE));
    stack.add_named(&message, Some(MESSAGE_PAGE));
    stack.add_named(&empty, Some(EMPTY_PAGE));
    (scroller, overlay_canvas, toast_label, message, stack)
}

fn build_editor_hooks(weak_slot: &Rc<RefCell<Weak<ViewerWindow>>>) -> EditorHooks {
    let with_win = |slot: &Rc<RefCell<Weak<ViewerWindow>>>, f: fn(&ViewerWindow)| {
        let slot = Rc::clone(slot);
        Box::new(move || {
            if let Some(this) = slot.borrow().upgrade() {
                f(&this);
            }
        })
    };
    let slot_save = Rc::clone(weak_slot);
    EditorHooks {
        redraw: with_win(weak_slot, ViewerWindow::refresh_editor_overlay),
        apply_crop: with_win(weak_slot, ViewerWindow::apply_crop),
        save: Box::new(move |overwrite| {
            if let Some(this) = slot_save.borrow().upgrade() {
                this.save_edits(overwrite);
            }
        }),
        copy_image: with_win(weak_slot, ViewerWindow::copy_image_to_clipboard),
        copy_path: with_win(weak_slot, ViewerWindow::copy_path_to_clipboard),
        open_editor: with_win(weak_slot, ViewerWindow::edit),
        reveal: with_win(weak_slot, ViewerWindow::reveal),
    }
}
