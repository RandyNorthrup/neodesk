// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The installed apps, read once for every surface and read again (off the main loop) when GIO says they changed.
//!
//! The launcher, All applications, the dock's pins and the window switcher all show the installed apps. Each read
//! them itself, and the switcher on every opening: GIO parses every desktop file each time it lists them, 13 to 35
//! ms on the owner's machine (measured live, the switcher's "apps read"), a third of the 50 ms a key may take. Here
//! they are read once as the process starts (before it serves requests: the dock's pins need them), again on a
//! worker thread after each change ([`gio::AppInfoMonitor`]), and every surface takes the latest list
//! ([`Apps::current`]), which costs nothing.
//!
//! An app whose icon is a picture larger than any surface draws an icon (Sniffnet's is a 1024 x 1024 PNG in
//! `/usr/share/pixmaps`, found by no icon theme) had it decoded at that size by GTK, 4 MB kept for as long as it was
//! shown. Such an icon is decoded once, on a worker thread, at [`ICON_LIMIT_PX`], and the list is published again
//! with it (as when the apps change).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk::gdk_pixbuf::Pixbuf;
use gtk::prelude::*;
use neodesk_core::desktop_entries::{App, Catalogue, WindowApp};

/// The largest an app's icon is drawn, in device pixels: the dock's tile at its most magnified, at scale 2 (with
/// room); a bigger picture is decoded at this size.
pub const ICON_LIMIT_PX: i32 = 256;

/// What every surface shows of the installed apps, from one read of the desktop entries.
#[derive(Debug, Default)]
pub struct Snapshot {
    /// The apps shown in menus, sorted by name.
    pub installed: Vec<App>,
    /// Every entry under the keys a window's class can match.
    pub by_window_class: HashMap<String, WindowApp>,
}

impl Snapshot {
    fn of(catalogue: &Catalogue) -> Self {
        Self { installed: catalogue.user_applications(), by_window_class: catalogue.by_window_class() }
    }

    /// Every icon, by its serialised name.
    fn icons(&self) -> HashMap<String, gio::Icon> {
        let installed = self.installed.iter().filter_map(|app| app.icon.clone());
        let windows = self.by_window_class.values().filter_map(|app| app.icon.clone());
        installed.chain(windows).filter_map(|icon| Some((IconExt::to_string(&icon)?.to_string(), icon))).collect()
    }

    /// This list with the icons named in `smaller` replaced.
    fn with_icons(&self, smaller: &HashMap<String, gio::Icon>) -> Self {
        let swap = |icon: Option<&gio::Icon>| {
            icon.map(|icon| {
                IconExt::to_string(icon)
                    .and_then(|name| smaller.get(name.as_str()).cloned())
                    .unwrap_or_else(|| icon.clone())
            })
        };
        Self {
            installed: self.installed.iter().map(|app| App { icon: swap(app.icon.as_ref()), ..app.clone() }).collect(),
            by_window_class: self
                .by_window_class
                .iter()
                .map(|(key, app)| (key.clone(), WindowApp { icon: swap(app.icon.as_ref()), ..app.clone() }))
                .collect(),
        }
    }
}

/// The icons of `snapshot` GTK would load from a picture file rather than shapes (an SVG): name and file. Which of
/// them are larger than [`ICON_LIMIT_PX`] is found off the main loop ([`shrunk`]).
fn pictures(snapshot: &Snapshot) -> Vec<(String, PathBuf)> {
    let Some(display) = gtk::gdk::Display::default() else { return Vec::new() };
    let theme = gtk::IconTheme::for_display(&display);
    let mut found = Vec::new();
    for (name, icon) in snapshot.icons() {
        let file = if let Some(file_icon) = icon.downcast_ref::<gio::FileIcon>() {
            Some(file_icon.file()) // a path in the desktop entry: GTK loads it as it is
        } else {
            // A name: the file the theme finds for it (without PRELOAD nothing is decoded until it is drawn).
            let flags = gtk::IconLookupFlags::empty();
            theme.lookup_by_gicon(&icon, ICON_LIMIT_PX / 2, 2, gtk::TextDirection::None, flags).file()
        };
        let Some(path) = file.and_then(|file| file.path()) else { continue };
        if !path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("svg") || ext.eq_ignore_ascii_case("svgz")) {
            found.push((name, path)); // an SVG is drawn at any size from its shapes
        }
    }
    found
}

/// A PNG's width and height from its header, without decoding it.
fn png_size(path: &Path) -> Option<(i32, i32)> {
    use std::io::Read as _;
    let mut head = [0_u8; 24];
    std::fs::File::open(path).ok()?.read_exact(&mut head).ok()?;
    if &head[..8] != b"\x89PNG\r\n\x1a\n" || &head[12..16] != b"IHDR" {
        return None;
    }
    let number = |at: usize| i32::try_from(u32::from_be_bytes([head[at], head[at + 1], head[at + 2], head[at + 3]]));
    Some((number(16).ok()?, number(20).ok()?))
}

/// The picture at `path` at most [`ICON_LIMIT_PX`] on its longer side, when it is larger (None: it is not, or it
/// cannot be read). GTK decodes it (its own loaders, no loader process); gdk-pixbuf scales it in memory.
fn shrunk(path: &Path) -> Option<gtk::gdk::Texture> {
    if png_size(path).is_some_and(|(width, height)| width.max(height) <= ICON_LIMIT_PX) {
        return None; // the common case, known from the header alone
    }
    let texture = gtk::gdk::Texture::from_filename(path).ok()?;
    let (width, height) = (texture.width(), texture.height());
    if width.max(height) <= ICON_LIMIT_PX {
        return None;
    }
    let mut downloader = gtk::gdk::TextureDownloader::new(&texture);
    downloader.set_format(gtk::gdk::MemoryFormat::R8g8b8a8); // gdk-pixbuf's layout: straight alpha
    let (bytes, stride) = downloader.download_bytes();
    drop(texture);
    let full = Pixbuf::from_bytes(
        &bytes,
        gtk::gdk_pixbuf::Colorspace::Rgb,
        true,
        8,
        width,
        height,
        i32::try_from(stride).ok()?,
    );
    let ratio = f64::from(ICON_LIMIT_PX) / f64::from(width.max(height));
    #[allow(clippy::cast_possible_truncation)] // sizes up to ICON_LIMIT_PX
    let (small_w, small_h) =
        ((f64::from(width) * ratio).round().max(1.0) as i32, (f64::from(height) * ratio).round().max(1.0) as i32);
    let small = full.scale_simple(small_w, small_h, gtk::gdk_pixbuf::InterpType::Hyper)?;
    let pixels = small.read_pixel_bytes();
    let stride = usize::try_from(small.rowstride()).ok()?;
    Some(gtk::gdk::MemoryTexture::new(small_w, small_h, gtk::gdk::MemoryFormat::R8g8b8a8, &pixels, stride).upcast())
}

type Listener = Box<dyn Fn(&Rc<Snapshot>)>;

struct Inner {
    current: RefCell<Rc<Snapshot>>,
    /// Reads started; a read's result is kept only if no newer one was started after it.
    started: Cell<u64>,
    listeners: RefCell<Vec<Listener>>,
    _monitor: gio::AppInfoMonitor,
}

/// The installed apps, shared by the surfaces.
#[derive(Clone)]
pub struct Apps {
    inner: Rc<Inner>,
}

impl Apps {
    /// Read the installed apps, and follow them.
    #[must_use]
    pub fn new() -> Self {
        let monitor = gio::AppInfoMonitor::get(); // kept: GIO stops telling once it is dropped
        let apps = Self {
            inner: Rc::new(Inner {
                current: RefCell::new(Rc::new(Snapshot::of(&Catalogue::read()))),
                started: Cell::new(0),
                listeners: RefCell::default(),
                _monitor: monitor.clone(),
            }),
        };
        let weak = Rc::downgrade(&apps.inner);
        monitor.connect_changed(move |_| {
            if let Some(inner) = weak.upgrade() {
                Self { inner }.read();
            }
        });
        let first = apps.clone();
        // a step of the start-up work (a key may come before it), queued before the surfaces' looks of the icons
        crate::ui::warmup::add([crate::ui::warmup::named("apps: large icons shrunk", move || first.shrink_icons(0))]);
        apps
    }

    /// The latest list.
    #[must_use]
    pub fn current(&self) -> Rc<Snapshot> {
        Rc::clone(&self.inner.current.borrow())
    }

    /// Call `listener` with each new list (read after the apps changed).
    pub fn connect_changed(&self, listener: impl Fn(&Rc<Snapshot>) + 'static) {
        self.inner.listeners.borrow_mut().push(Box::new(listener));
    }

    fn read(&self) {
        let generation = self.inner.started.get() + 1;
        self.inner.started.set(generation);
        let reading = gio::spawn_blocking(Catalogue::read);
        let weak = Rc::downgrade(&self.inner);
        glib::spawn_future_local(async move {
            let Ok(catalogue) = reading.await else { return };
            let Some(inner) = weak.upgrade() else { return };
            if inner.started.get() != generation {
                return; // the apps changed again while this was read: the newer read follows
            }
            let apps = Self { inner };
            apps.publish(Snapshot::of(&catalogue));
            crate::trace::startup("installed apps read again (on a worker)");
            apps.shrink_icons(generation);
        });
    }

    fn publish(&self, snapshot: Snapshot) {
        let snapshot = Rc::new(snapshot);
        self.inner.current.replace(Rc::clone(&snapshot));
        for listener in self.inner.listeners.borrow().iter() {
            listener(&snapshot);
        }
    }

    /// Decode the current list's oversized icons at [`ICON_LIMIT_PX`] on a worker, then publish the list with them
    /// (unless the apps were read again meanwhile: `generation` is the read this list came from).
    fn shrink_icons(&self, generation: u64) {
        let found = pictures(&self.current());
        if found.is_empty() {
            return;
        }
        let shrinking = gio::spawn_blocking(move || {
            found.into_iter().filter_map(|(name, path)| Some((name, shrunk(&path)?))).collect::<Vec<_>>()
        });
        let weak = Rc::downgrade(&self.inner);
        glib::spawn_future_local(async move {
            let Ok(shrunk) = shrinking.await else { return };
            let Some(inner) = weak.upgrade() else { return };
            crate::trace::startup(&format!("app icons larger than {ICON_LIMIT_PX} px: {}", shrunk.len()));
            if inner.started.get() != generation || shrunk.is_empty() {
                return; // read again since: that read shrinks its own
            }
            // a texture is an icon GTK draws as it is
            let smaller: HashMap<String, gio::Icon> =
                shrunk.into_iter().map(|(name, texture)| (name, texture.upcast())).collect();
            let apps = Self { inner };
            let snapshot = apps.current().with_icons(&smaller);
            apps.publish(snapshot);
            crate::trace::startup("oversized app icons decoded smaller (on a worker)");
        });
    }
}

impl Default for Apps {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use gtk::prelude::*;
    use neodesk_core::desktop_entries::{App, WindowApp};

    use super::{ICON_LIMIT_PX, Snapshot, png_size, shrunk};

    fn png(dir: &std::path::Path, name: &str, width: i32, height: i32) -> std::path::PathBuf {
        let len = usize::try_from(width * height * 4).unwrap();
        let pixels = glib::Bytes::from_owned(vec![200_u8; len]);
        let stride = usize::try_from(width * 4).unwrap();
        let texture = gtk::gdk::MemoryTexture::new(width, height, gtk::gdk::MemoryFormat::R8g8b8a8, &pixels, stride);
        let path = dir.join(name);
        texture.save_to_png(&path).unwrap();
        path
    }

    #[test]
    fn a_picture_larger_than_any_tile_is_made_the_largest_size_drawn() {
        let dir = tempfile::tempdir().unwrap();
        let big = png(dir.path(), "big.png", 1024, 512);
        assert_eq!(png_size(&big), Some((1024, 512)), "read from the header");
        let small = shrunk(&big).expect("made smaller");
        assert_eq!((small.width(), small.height()), (ICON_LIMIT_PX, ICON_LIMIT_PX / 2), "its shape kept");
        let fits = png(dir.path(), "fits.png", ICON_LIMIT_PX, 64);
        assert!(shrunk(&fits).is_none(), "one that fits is left as it is");
        assert!(shrunk(&dir.path().join("missing.png")).is_none(), "one that cannot be read is left to GTK");
    }

    #[test]
    fn the_smaller_icon_replaces_the_large_one_everywhere_it_is_used() {
        let named = |name: &str| Some(gio::ThemedIcon::new(name).upcast::<gio::Icon>());
        let app = |icon: &str| App {
            id: format!("{icon}.desktop"),
            name: icon.to_owned(),
            generic: String::new(),
            description: String::new(),
            keywords: Vec::new(),
            executable: String::new(),
            categories: Vec::new(),
            filename: String::new(),
            icon: named(icon),
        };
        let window = WindowApp { id: "large.desktop".to_owned(), name: "large".to_owned(), icon: named("large") };
        let snapshot = Snapshot {
            installed: vec![app("large"), app("fine")],
            by_window_class: HashMap::from([("large".to_owned(), window)]),
        };
        let replacement: gio::Icon = gio::ThemedIcon::new("replacement").upcast();
        let swapped = snapshot.with_icons(&HashMap::from([("large".to_owned(), replacement.clone())]));
        assert_eq!(swapped.installed[0].icon.as_ref(), Some(&replacement), "in the list");
        let fine = named("fine").unwrap();
        assert!(swapped.installed[1].icon.as_ref().is_some_and(|icon| icon.equal(Some(&fine))), "the others kept");
        assert_eq!(swapped.by_window_class["large"].icon.as_ref(), Some(&replacement), "for its windows");
    }
}
