// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! File Explorer's icons. Its own (THEME-05, THEME-06): Files' `ThemedIcon` path data and the Fluent caption glyphs as
//! symbolic SVGs (`crates/neodesk-explorer/icons`, made by `tests/conformance/make_files_icons.py`), found through
//! the icon theme; installed they live in `/usr/share/neodesk/explorer/icons`, and a development build also looks in
//! the crate's own folder. Files' and folders' (Q6, THEME-07): a Windows 11-style icon theme, a package of its own,
//! which this process uses and no other: the desktop's setting is not touched.

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use gtk::prelude::*;
use gtk::{gio, glib};

/// The icon theme for files and folders, and what its variant for dark windows adds to its name.
pub const FILE_ICONS: &str = "Win11";
const ON_DARK: &str = "-dark";

/// The installed icons, relative to the program's folder (`/usr/bin` → `/usr/share/…`).
const INSTALLED: &str = "../share/neodesk/explorer/icons";

/// The theme name of Files' icon `key` (`App.ThemedIcons.<key>`, dots as dashes, lower case).
#[must_use]
pub fn name(key: &str) -> String {
    format!("explorer-{}-symbolic", key.replace('.', "-").to_lowercase())
}

/// The theme name of Files' icon `key` filled (a `ThemedIcon` with `IsFilled`: the page shown in Settings' sidebar).
#[must_use]
pub fn filled(key: &str) -> String {
    format!("explorer-{}-filled-symbolic", key.replace('.', "-").to_lowercase())
}

/// The theme name of Files' icon `key` in its layers (how a `ThemedIcon` is drawn unless it is asked for an outline).
#[must_use]
pub fn layered(key: &str) -> String {
    format!("explorer-{}-layered-symbolic", key.replace('.', "-").to_lowercase())
}

/// Where File Explorer's own files of a kind are: `installed` relative to the program's folder, the system
/// `/usr/share/…` location (so release builds launched from `~/.local/bin` or `target/release` still find
/// packaged icons and Selawik fonts), and in a development build the crate's own folder `in_crate` too.
#[must_use]
pub fn asset_folders(installed: &str, in_crate: &str) -> Vec<PathBuf> {
    let mut folders: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(bin) = exe.parent()
    {
        folders.push(bin.join(installed));
    }
    if let Some(rel) = installed.strip_prefix("../share/") {
        let sys = PathBuf::from("/usr/share").join(rel);
        if !folders.contains(&sys) {
            folders.push(sys);
        }
    }
    if cfg!(debug_assertions) {
        let crate_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(in_crate);
        if !folders.contains(&crate_dir) {
            folders.push(crate_dir);
        }
    }
    folders.retain(|folder| folder.is_dir());
    folders
}

/// Make the icons findable on `display`.
pub fn register(display: &gtk::gdk::Display) {
    let theme = gtk::IconTheme::for_display(display);
    for folder in asset_folders(INSTALLED, "icons") {
        theme.add_search_path(folder);
    }
    // Also expose NeoDesk's scalable console ROM MIME icons in dev builds (installed builds resolve via /usr/share/icons/hicolor).
    if cfg!(debug_assertions) {
        let rom_icons = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../data/icons");
        if rom_icons.is_dir() {
            theme.add_search_path(rom_icons);
        }
    }
}

/// A theme in one of `folders`.
fn installed(folders: &[PathBuf], theme: &str) -> bool {
    folders.iter().any(|folder| folder.join(theme).join("index.theme").is_file())
}

/// The file icon theme's variant for a light or dark window, if it is installed.
fn file_icons(folders: &[PathBuf], light: bool) -> Option<String> {
    let name = if light { FILE_ICONS.to_owned() } else { format!("{FILE_ICONS}{ON_DARK}") };
    installed(folders, &name).then_some(name)
}

thread_local! {
    /// The desktop's icon theme, for the icons of apps.
    static DESKTOP: RefCell<Option<gtk::IconTheme>> = const { RefCell::new(None) };
    /// The largest drawing found for each icon (by its names), in the file icon theme shown.
    static LARGEST: RefCell<std::collections::HashMap<String, gio::Icon>> = RefCell::default();
    /// Each largest drawing's pixels, by its file, the size it is shown at and the screen's scale, while an image shows
    /// them (`drawn`).
    static DRAWN: RefCell<std::collections::HashMap<(PathBuf, i32, i32), glib::WeakRef<gtk::gdk::Texture>>> =
        RefCell::default();
    /// What draws them: a renderer of the display's own, made at the first drawing (a window's renderer goes with its
    /// window, and the pixels are shown in every window).
    static PAINTER: RefCell<Option<gtk::gsk::Renderer>> = const { RefCell::new(None) };
    /// The drawings drawn ahead ([`draw_ahead`]), kept, by their size and scale.
    static DRAWN_AHEAD: RefCell<std::collections::HashMap<(i32, i32), Vec<gtk::gdk::Texture>>> = RefCell::default();
    /// Whether the focus ring has been drawn ahead ([`draw_ahead`]).
    static FOCUS_RING_AHEAD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Unrealize the shared GSK renderer and drop all thread-local GTK/GDK objects before `main()` exits.
///
/// Dropping a realized `gsk::Renderer` later inside Rust's `atexit` TLS destructors (after GTK/GDK display teardown)
/// triggers a `g_assertion_message_expr` abort (`SIGABRT`). Calling this right after `app.run_with_args()` returns
/// guarantees a clean, zero-coredump shutdown.
pub fn shutdown() {
    DRAWN_AHEAD.with_borrow_mut(std::collections::HashMap::clear);
    DRAWN.with_borrow_mut(std::collections::HashMap::clear);
    LARGEST.with_borrow_mut(std::collections::HashMap::clear);
    DESKTOP.with_borrow_mut(|slot| {
        slot.take();
    });
    PAINTER.with_borrow_mut(|slot| {
        if let Some(renderer) = slot.take()
            && renderer.is_realized()
        {
            renderer.unrealize();
        }
    });
}

/// The renderer drawings are drawn with: GTK's GPU renderer, as windows draw with, else its software one.
fn painter(display: &gtk::gdk::Display) -> Option<gtk::gsk::Renderer> {
    PAINTER.with_borrow_mut(|painter| {
        if painter.is_none() {
            let gpu: gtk::gsk::Renderer = gtk::gsk::GLRenderer::new().upcast();
            *painter = if gpu.realize_for_display(display).is_ok() {
                Some(gpu)
            } else {
                let software: gtk::gsk::Renderer = gtk::gsk::CairoRenderer::new().upcast();
                software.realize_for_display(display).is_ok().then_some(software)
            };
        }
        painter.clone()
    })
}

/// The pixels of a file or folder drawing (`icon`, from [`largest`]) at `size` logical pixels on a screen of `scale`,
/// drawn once and shared by every image showing it at that size; None when `icon` is no drawing's file or it cannot be
/// drawn here (the image then shows the icon itself).
///
/// GTK 4.24 draws an SVG icon as shapes in every frame, its filters too: each of the theme's large drawings has two
/// drop shadows, each a blur that GTK renders off screen, so a screenful of rows drew some 30 blurs per frame (about
/// 10 ms of each frame on the reference machine, and a large folder's first screen past its 100 ms). Windows draws its
/// large icons scaled down from pixels; so does this, drawn by GTK's own renderer from the same shapes.
#[must_use]
pub fn drawn(icon: &gio::Icon, size: i32, scale: i32) -> Option<gtk::gdk::Texture> {
    let path = icon.downcast_ref::<gio::FileIcon>()?.file().path()?;
    let key = (path, size, scale);
    if let Some(pixels) = DRAWN.with_borrow(|drawn| drawn.get(&key).and_then(glib::WeakRef::upgrade)) {
        return Some(pixels);
    }
    let pixels = size.checked_mul(scale).filter(|pixels| *pixels > 0)?;
    let display = gtk::gdk::Display::default()?;
    let painter = painter(&display).filter(gtk::gsk::Renderer::is_realized)?;
    let theme = gtk::IconTheme::for_display(&display);
    let drawing = theme.lookup_by_gicon(icon, size, scale, gtk::TextDirection::None, gtk::IconLookupFlags::empty());
    let snapshot = gtk::Snapshot::new();
    drawing.snapshot(&snapshot, f64::from(pixels), f64::from(pixels));
    let node = snapshot.to_node()?;
    #[allow(clippy::cast_precision_loss)] // an icon's pixels, far below 2^24
    let bounds = gtk::graphene::Rect::new(0.0, 0.0, pixels as f32, pixels as f32);
    let texture = painter.render_texture(&node, Some(&bounds));
    DRAWN.with_borrow_mut(|drawn| {
        drawn.retain(|_, shown| shown.upgrade().is_some()); // pixels no image shows any more are gone
        drawn.insert(key, texture.downgrade());
    });
    Some(texture)
}

/// The drawings drawn ahead ([`draw_ahead`]): a folder's and a file's.
const AHEAD: [&str; 2] = ["folder", "text-x-generic"];

/// WORKAROUND for GTK making a GL program the first time it draws each kind of node (3 to 25 ms each on Mesa;
/// `neodesk-shell` draws its surfaces ahead for the same reason, `ui/rehearse.rs`): draw a folder's and a file's
/// drawings ahead, at each of `sizes` (the Details and Grid icon sizes) on a screen of `scale`, and the items' focus
/// ring ([`draw_focus_ring_ahead`]), while nothing waits. Their shadows' blurs, the pixels drawn as an item shows
/// them and the ring's way of drawing then cost the first folder shown nothing (it made them in its first screen:
/// about 10 and 7 ms of a 10 000-item folder's 100 ms); the pixels are kept (a few hundred kB at most). Each size and
/// scale is drawn ahead once; the programs stay (`neodesk_core::memory::keep_gpu_caches`).
pub fn draw_ahead(sizes: &[i32], scale: i32) {
    let Some(painter) = gtk::gdk::Display::default().and_then(|display| painter(&display)) else { return };
    for size in sizes {
        if DRAWN_AHEAD.with_borrow(|ahead| ahead.contains_key(&(*size, scale))) {
            continue;
        }
        let mut kept = Vec::new();
        for name in AHEAD {
            let icon = largest(&gio::ThemedIcon::new(name).upcast());
            let Some(pixels) = drawn(&icon, *size, scale) else { continue };
            #[allow(clippy::cast_precision_loss)] // an icon's pixels, far below 2^24
            let bounds = gtk::graphene::Rect::new(0.0, 0.0, pixels.width() as f32, pixels.height() as f32);
            if painter.is_realized() {
                let _ = painter.render_texture(gtk::gsk::TextureNode::new(&pixels, &bounds), Some(&bounds));
            }
            kept.push(pixels);
        }
        DRAWN_AHEAD.with_borrow_mut(|ahead| ahead.insert((*size, scale), kept));
    }
    draw_focus_ring_ahead(&painter);
}

/// The keyboard focus ring of a row or tile (`explorer.css`: a 2 px outline with the item's rounded corners), as the
/// renderer draws it in a folder's first frame: inside the window's rounded corners and the list's straight cut, it is
/// drawn with the border program for a rounded cut, which the first window (Home) never uses, so that program was made
/// then (about 7 ms of a 10 000-item folder's first screen in Details and in Grid; `GSK_DEBUG=shaders` showed it the
/// only program made there). Drawn plain, cut straight and cut round (a program each), once per process: the programs
/// do not depend on the palette, the size or the scale.
fn draw_focus_ring_ahead(painter: &gtk::gsk::Renderer) {
    use gtk::gsk;
    if FOCUS_RING_AHEAD.replace(true) || !painter.is_realized() {
        return;
    }
    let bounds = gtk::graphene::Rect::new(0.0, 0.0, RING_BOX, RING_BOX);
    let white = gtk::gdk::RGBA::WHITE;
    let ring = gsk::BorderNode::new(&gsk::RoundedRect::from_rect(bounds, RING_CORNER), &[RING_WIDTH; 4], &[white; 4]);
    // a cut through the ring's corners, so the renderer must cut every part it draws
    let cut = bounds.inset_r(RING_WIDTH, RING_WIDTH);
    let drawings: [gsk::RenderNode; 3] = [
        ring.clone().upcast(),
        gsk::ClipNode::new(&ring, &cut).upcast(),
        gsk::RoundedClipNode::new(&ring, &gsk::RoundedRect::from_rect(cut, RING_CUT_CORNER)).upcast(),
    ];
    for drawing in drawings {
        let _ = painter.render_texture(&drawing, Some(&bounds));
    }
}

/// The focus ring drawn ahead: its box, its width and its corners' radius (`explorer.css`, `ControlCornerRadius`), and
/// the radius of the round cut through it (a window's corner, `OverlayCornerRadius`).
const RING_BOX: f32 = 40.0;
const RING_WIDTH: f32 = 2.0;
const RING_CORNER: f32 = 4.0;
const RING_CUT_CORNER: f32 = 8.0;

/// The drawing's file `pixels` (from [`drawn`]) were drawn from.
#[must_use]
pub fn drawing_of(pixels: &gtk::gdk::Paintable) -> Option<PathBuf> {
    DRAWN.with_borrow(|drawn| {
        drawn
            .iter()
            .find(|(_, shown)| {
                shown.upgrade().is_some_and(|texture| texture.upcast_ref::<gtk::gdk::Paintable>() == pixels)
            })
            .map(|((path, _, _), _)| path.clone())
    })
}

/// The size the largest drawing of a file or folder icon is looked up at: Windows' largest shell icon (`SHIL_JUMBO`).
const LARGEST_SIZE: i32 = 256;

/// The file icon theme's largest drawing of `icon`, to be drawn at any size: Windows draws its files' and folders'
/// large icons scaled down, never simplified small ones (the owner, 2026-11-29), where an icon theme has hand-made
/// 16, 22 and 24 px ones that GTK would choose for a row. An icon the theme does not have stays as it is.
#[must_use]
pub fn largest(icon: &gio::Icon) -> gio::Icon {
    let Some(key) = IconExt::to_string(icon).map(|k| k.to_string()) else { return icon.clone() };
    if let Some(found) = LARGEST.with_borrow(|known| known.get(&key).cloned()) {
        return found;
    }
    let Some(display) = gtk::gdk::Display::default() else { return icon.clone() };
    let theme = gtk::IconTheme::for_display(&display);
    // Prefer NeoDesk's own per-type MIME icons (e.g. `neodesk-rom-nes` installed in `hicolor`) over
    // generic third-party fallbacks in the active file icon theme (`Win11`/`Papirus`) that would
    // otherwise shadow them because GTK scans all fallback names in the active theme before `hicolor`.
    let drawing = if let Some(primary) = icon
        .downcast_ref::<gio::ThemedIcon>()
        .and_then(|themed| themed.names().into_iter().next())
        .filter(|name| name.starts_with("neodesk-") && theme.has_icon(name.as_str()))
    {
        theme.lookup_icon(
            primary.as_str(),
            &[],
            LARGEST_SIZE,
            1,
            gtk::TextDirection::None,
            gtk::IconLookupFlags::empty(),
        )
    } else if theme.has_gicon(icon) {
        theme.lookup_by_gicon(icon, LARGEST_SIZE, 1, gtk::TextDirection::None, gtk::IconLookupFlags::empty())
    } else {
        return icon.clone();
    };
    let found = drawing.file().map_or_else(|| icon.clone(), |file| gio::FileIcon::new(&file).upcast());
    LARGEST.with_borrow_mut(|known| known.insert(key, found.clone()));
    found
}

/// Show files and folders in the Windows 11-style theme, for a light or dark window (File Explorer's palette is its own
/// choice), in this process only. Without it they are the desktop's, and the log says so.
pub fn follow_palette(display: &gtk::gdk::Display, light: bool) {
    let settings = gtk::Settings::for_display(display);
    LARGEST.with_borrow_mut(std::collections::HashMap::clear); // the other palette's theme draws them
    DRAWN.with_borrow_mut(std::collections::HashMap::clear);
    DRAWN_AHEAD.with_borrow_mut(std::collections::HashMap::clear);
    settings.reset_property("gtk-icon-theme-name"); // the desktop's own choice
    let shown = gtk::IconTheme::for_display(display);
    let folders = shown.search_path();
    let desktop = gtk::IconTheme::new();
    desktop.set_search_path(&folders.iter().map(PathBuf::as_path).collect::<Vec<_>>());
    desktop.set_theme_name(settings.gtk_icon_theme_name().as_deref());
    DESKTOP.set(Some(desktop));
    match file_icons(&folders, light) {
        Some(name) => settings.set_gtk_icon_theme_name(Some(&name)),
        None => glib::g_message!(
            "neodesk-explorer",
            "the icon theme {FILE_ICONS} is not installed: files and folders have the desktop's icons ({})",
            settings.gtk_icon_theme_name().unwrap_or_default()
        ),
    }
}

/// An app's icon as the rest of the desktop shows it (the file icon theme has some apps' icons in its own style).
#[must_use]
pub fn of_app(icon: &gio::Icon) -> gio::Icon {
    let file = DESKTOP.with_borrow(|desktop| {
        let desktop = desktop.as_ref().filter(|theme| theme.has_gicon(icon))?;
        let found = desktop.lookup_by_gicon(
            icon,
            APP_ICON,
            APP_ICON_SCALE,
            gtk::TextDirection::None,
            gtk::IconLookupFlags::empty(),
        );
        found.file()
    });
    file.map_or_else(|| icon.clone(), |file| gio::FileIcon::new(&file).upcast())
}

/// An app's icon in a menu: 16, at up to twice the size.
const APP_ICON: i32 = 16;
const APP_ICON_SCALE: i32 = 2;

/// A user's own folders: each with its icon and its name in a home that has not named them (xdg-user-dirs'
/// `user-dirs.defaults`, which are also the names of Windows' known folders in a profile).
const SPECIAL_FOLDERS: [(glib::UserDirectory, &str, &str); 8] = [
    (glib::UserDirectory::Desktop, "user-desktop", "Desktop"),
    (glib::UserDirectory::Documents, "folder-documents", "Documents"),
    (glib::UserDirectory::Downloads, "folder-download", "Downloads"),
    (glib::UserDirectory::Music, "folder-music", "Music"),
    (glib::UserDirectory::Pictures, "folder-pictures", "Pictures"),
    (glib::UserDirectory::PublicShare, "folder-publicshare", "Public"),
    (glib::UserDirectory::Templates, "folder-templates", "Templates"),
    (glib::UserDirectory::Videos, "folder-videos", "Videos"),
];

/// The file in which a user names their own folders (`$XDG_CONFIG_HOME/user-dirs.dirs`).
const USER_DIRS: &str = "user-dirs.dirs";

/// Where a user's own folder of `kind` is. Named in `user-dirs.dirs`, it is there (or nowhere: a folder named as the
/// home folder itself is not set up); in a home without that file (xdg-user-dirs never ran, as on the owner's), it
/// is the one of the default name in the home, as every Windows profile has Documents and Downloads.
fn special_folder(kind: glib::UserDirectory, default_name: &str, home: &Path, config_home: &Path) -> Option<PathBuf> {
    if config_home.join(USER_DIRS).is_file() {
        glib::user_special_dir(kind).filter(|path| path != home)
    } else {
        Some(home.join(default_name))
    }
}

/// The icon of the folder at `uri`: Documents, Downloads, Saved Games and the other folders of a user's own
/// have their own icons, as in Windows.
#[must_use]
pub fn of_folder(uri: &str) -> gio::Icon {
    let mut names: Vec<&str> = Vec::with_capacity(3);
    if let Some(special) = special_folder_icon(uri) {
        names.push(special);
        if special == "folder-games" {
            names.push("applications-games");
        }
    }
    names.push("folder");
    gio::ThemedIcon::from_names(&names).upcast()
}

/// The icon of the user's own folder at `uri` (Documents, Downloads, Saved Games …), when it is one.
#[must_use]
pub fn special_folder_icon(uri: &str) -> Option<&'static str> {
    let path = gio::File::for_uri(uri).path();
    let (home, config_home) = (glib::home_dir(), glib::user_config_dir());
    path.filter(|path| *path != home).and_then(|path| {
        if path == home.join("Saved Games") {
            return Some("folder-games");
        }
        SPECIAL_FOLDERS
            .into_iter()
            .find(|(kind, _, default)| special_folder(*kind, default, &home, &config_home).as_ref() == Some(&path))
            .map(|(_, icon, _)| icon)
    })
}

/// Files' Home picture (`SidebarSectionIcons.For(SectionType.Home)`).
pub const HOME: &str = "explorer-section-home";
/// Its picture of the Pinned section.
pub const PINNED: &str = "explorer-section-pinned";
/// Its picture of the Drives section.
pub const DRIVES: &str = "explorer-section-drives";

/// Remove the light copy of the desktop's theme that a version of 2026-11-25 made in `cache`.
pub fn remove_made(cache: &Path) {
    let _ = std::fs::remove_dir_all(cache.join("explorer/icons")); // usually not there
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_theme_has_a_variant_for_each_palette() {
        let folder = std::env::temp_dir().join(format!("nd-icons-{}", std::process::id()));
        let has = |light| super::file_icons(std::slice::from_ref(&folder), light);
        assert_eq!((has(true), has(false)), (None, None), "not installed");
        for theme in ["Win11", "Win11-dark"] {
            std::fs::create_dir_all(folder.join(theme)).unwrap();
            assert_eq!(has(theme == "Win11"), None, "a folder that is no theme");
            std::fs::write(folder.join(theme).join("index.theme"), "").unwrap();
        }
        assert_eq!(has(true).as_deref(), Some("Win11"));
        assert_eq!(has(false).as_deref(), Some("Win11-dark"));
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_home_without_user_dirs_has_the_default_folders() {
        let home = tempfile::tempdir().unwrap();
        let config = home.path().join(".config");
        for (kind, _, default) in super::SPECIAL_FOLDERS {
            let found = super::special_folder(kind, default, home.path(), &config);
            assert_eq!(found, Some(home.path().join(default)), "{kind:?}");
        }
        assert_eq!(
            super::SPECIAL_FOLDERS.map(|(_, _, name)| name),
            ["Desktop", "Documents", "Downloads", "Music", "Pictures", "Public", "Templates", "Videos"],
            "xdg-user-dirs' default names"
        );
    }

    #[test]
    fn keys_become_theme_names() {
        assert_eq!(super::name("NavBack"), "explorer-navback-symbolic");
        assert_eq!(super::name("New.Folder"), "explorer-new-folder-symbolic");
    }

    #[test]
    fn asset_folders_includes_system_share_fallback() {
        // When `/usr/share/neodesk/explorer/icons` is installed on the host, `asset_folders` must include it even
        // when the binary is launched from `target/release` or `~/.local/bin`.
        let sys_icons = std::path::Path::new("/usr/share/neodesk/explorer/icons");
        let folders = super::asset_folders(super::INSTALLED, "icons");
        if sys_icons.is_dir() {
            assert!(folders.iter().any(|p| p == sys_icons), "expected system fallback {sys_icons:?} in {folders:?}");
        }
    }
}
