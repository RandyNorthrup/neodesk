// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The desktop background: one background-layer surface per monitor, redrawn when settings or monitors change.
//!
//! Choosing what a monitor shows (per-monitor images, the slideshow, a plain colour) is pure ([`background`]); the
//! images are decoded off the main loop, and only when the image a surface shows changes.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::UNIX_EPOCH;

use gtk::prelude::*;
use gtk4_layer_shell::{KeyboardMode, Layer};
use neodesk_core::config::{WallpaperConfig, expand_home};
use neodesk_core::theme;
use neodesk_services::compositor::sight::Sight;

use crate::ui::layer;
use crate::ui::pictures::{self, Pixels};
use crate::wallpaper_live::{self, ResolvedWallpaper};

/// Image files a wallpaper may be.
pub const IMAGE_SUFFIXES: [&str; 4] = ["png", "jpg", "jpeg", "webp"];
/// The slideshow is checked this often.
pub const SLIDESHOW_CHECK_S: u32 = 60;
const SECONDS_PER_MINUTE: f64 = 60.0;

/// What one monitor shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Background {
    /// None: the plain colour.
    pub image: Option<PathBuf>,
    /// The colour around and behind it.
    pub colour: String,
    /// How the image fits.
    pub fit: String,
}

/// Whether `path` names an image file a wallpaper may be (by its suffix).
#[must_use]
pub fn is_image(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| IMAGE_SUFFIXES.contains(&e.to_lowercase().as_str()))
}

/// An existing image file, or None.
#[must_use]
pub fn check_image(value: &str, home: &Path) -> Option<PathBuf> {
    let path = expand_home(value, home).ok()?;
    (path.is_file() && is_image(&path)).then_some(path)
}

/// An existing static image OR live wallpaper (video, GIF, Wallpaper Engine, Lively, Hidamari folder), or None.
#[must_use]
pub fn check_source(value: &str, home: &Path) -> Option<PathBuf> {
    let path = expand_home(value, home).ok()?;
    wallpaper_live::is_supported_wallpaper_source(&path).then_some(path)
}

/// OUTPUT=path entries (accepts static images and live wallpapers; unreadable ones are skipped).
#[must_use]
pub fn per_monitor(entries: &[String], home: &Path) -> HashMap<String, PathBuf> {
    let mut found = HashMap::new();
    for entry in entries {
        let (output, value) = entry.split_once('=').unwrap_or((entry, ""));
        if !output.is_empty()
            && !value.is_empty()
            && let Some(path) = check_source(neodesk_core::pyrepr::strip(value), home)
        {
            found.insert(neodesk_core::pyrepr::strip(output).to_owned(), path);
        }
    }
    found
}

/// Images in the slideshow folder, in name order.
#[must_use]
pub fn slideshow(folder: &str, home: &Path) -> Vec<PathBuf> {
    if folder.is_empty() {
        return Vec::new();
    }
    let Ok(root) = expand_home(folder, home) else { return Vec::new() };
    let Ok(entries) = std::fs::read_dir(root) else { return Vec::new() };
    let mut images: Vec<PathBuf> =
        entries.filter_map(Result::ok).map(|e| e.path()).filter(|p| p.is_file() && is_image(p)).collect();
    images.sort();
    images
}

/// What `output` shows at `now` (Unix seconds), without built-in theme wallpaper fallback.
#[must_use]
pub fn background(settings: &WallpaperConfig, output: &str, home: &Path, now: f64) -> Background {
    background_for_theme(settings, output, home, now, None)
}

/// What `output` shows at `now` (Unix seconds), falling back to `theme_wallpaper` whenever `mode == "image"` and
/// no custom wallpaper is configured (or when the configured path is one of NeoDesk's built-in theme wallpapers).
#[must_use]
pub fn background_for_theme(
    settings: &WallpaperConfig,
    output: &str,
    home: &Path,
    now: f64,
    theme_wallpaper: Option<&Path>,
) -> Background {
    let shown =
        |image: Option<PathBuf>| Background { image, colour: settings.colour.clone(), fit: settings.fit.clone() };
    let builtin_bg = |path: &Path| Background {
        image: Some(path.to_path_buf()),
        colour: theme::BUILTIN_WALLPAPER_BACKDROP.to_owned(),
        fit: "fit".to_owned(),
    };
    if settings.mode == "colour" {
        return shown(None);
    }
    if let Some(specific) = per_monitor(&settings.per_monitor, home).remove(output) {
        return shown(Some(specific));
    }
    let images = slideshow(&settings.slideshow_folder, home);
    if !images.is_empty() {
        #[allow(clippy::cast_precision_loss)] // minutes are at most 1440
        let period = settings.slideshow_minutes as f64 * SECONDS_PER_MINUTE;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // a slideshow step since 1970
        let step = (now / period).floor() as u64;
        let index = usize::try_from(step % images.len() as u64).unwrap_or(0);
        return shown(images.get(index).cloned());
    }
    if !settings.image.is_empty() {
        if let Some(path) = check_source(&settings.image, home) {
            if theme::is_builtin_theme_wallpaper(&path)
                && let Some(themed) = theme_wallpaper
            {
                return builtin_bg(themed);
            }
            return shown(Some(path));
        }
        return shown(None);
    }
    if let Some(themed) = theme_wallpaper {
        return builtin_bg(themed);
    }
    shown(None)
}

fn content_fit(fit: &str) -> gtk::ContentFit {
    match fit {
        "fit" => gtk::ContentFit::Contain,
        "centre" => gtk::ContentFit::ScaleDown,
        "stretch" => gtk::ContentFit::Fill,
        _ => gtk::ContentFit::Cover,
    }
}

/// A connector as a CSS class name.
fn css_name(output: &str) -> String {
    let name: String = output.chars().map(|c| if c.is_alphanumeric() { c } else { '-' }).collect();
    if name.is_empty() { "default".to_owned() } else { name }
}

struct Surface {
    window: gtk::Window,
    picture: gtk::Picture,
    provider: gtk::CssProvider,
    /// Last CSS handed to `provider`: reloading it restyles every widget in the process, so it is skipped.
    colour_css: String,
    /// Active live wallpaper media stream when showing video/GIF/Wallpaper Engine/Lively content.
    live_media: Option<gtk::MediaFile>,
}

type Shown = Option<(PathBuf, f64)>;

struct State {
    settings: WallpaperConfig,
    theme: String,
    home: PathBuf,
    surfaces: HashMap<String, Surface>,
    images: HashMap<String, Shown>,
    monitors: gio::ListModel,
    unnamed: Vec<gtk::gdk::Monitor>,
    /// Compositor visibility & Game Mode tracker (auto-pauses live wallpapers at 0% CPU/GPU).
    sight: Option<Sight>,
    /// A monitor-change sync is already queued on the idle loop.
    sync_queued: bool,
}

/// Background surfaces for every monitor.
#[derive(Clone)]
pub struct Wallpaper {
    state: Rc<RefCell<State>>,
}

fn unix_now() -> f64 {
    crate::state::now()
}

impl Wallpaper {
    /// Create the surfaces' keeper (call [`Wallpaper::sync`] to put them on screen).
    #[must_use]
    pub fn new(settings: WallpaperConfig, theme: String, home: PathBuf, display: &gtk::gdk::Display) -> Self {
        let monitors = display.monitors();
        let wallpaper = Self {
            state: Rc::new(RefCell::new(State {
                settings,
                theme,
                home,
                surfaces: HashMap::new(),
                images: HashMap::new(),
                monitors: monitors.clone(),
                unnamed: Vec::new(),
                sight: None,
                sync_queued: false,
            })),
        };
        let weak = Rc::downgrade(&wallpaper.state);
        monitors.connect_items_changed(move |_, _, _, _| {
            // A burst of monitor events (a dock plugging in) becomes one sync, not one restyle per event.
            let Some(state) = weak.upgrade() else { return };
            if state.borrow().sync_queued {
                return;
            }
            state.borrow_mut().sync_queued = true;
            let idle_weak = Rc::downgrade(&state);
            glib::idle_add_local_once(move || {
                let Some(state) = idle_weak.upgrade() else { return };
                state.borrow_mut().sync_queued = false;
                Self { state }.sync();
            });
        });
        let weak = Rc::downgrade(&wallpaper.state);
        glib::timeout_add_seconds_local(SLIDESHOW_CHECK_S, move || {
            let Some(state) = weak.upgrade() else { return glib::ControlFlow::Break };
            let slideshow = !state.borrow().settings.slideshow_folder.is_empty();
            if slideshow {
                Self { state }.sync();
            }
            glib::ControlFlow::Continue
        });
        wallpaper
    }

    /// Follow compositor Game Mode, fullscreen occlusion, session lock, and monitor DPMS power so live
    /// wallpapers pause immediately (0% background CPU/GPU, zero Direct Scanout/VRR interference) whenever
    /// gaming optimization or fullscreen playback is active, and resume smoothly afterward.
    pub fn follow_sight(&self, sight: Sight) {
        let weak = Rc::downgrade(&self.state);
        sight.connect_changed(Rc::new(move || {
            if let Some(state) = weak.upgrade() {
                Self { state }.sync_live_playback();
            }
        }));
        self.state.borrow_mut().sight = Some(sight);
        self.sync_live_playback();
    }

    /// Pause, resume, and update audio settings on every active live wallpaper stream according to user settings,
    /// Game Mode / fullscreen occlusion state, and battery power state.
    pub fn sync_live_playback(&self) {
        let on_battery = {
            let state = self.state.borrow();
            state.settings.live_pause_battery && wallpaper_live::is_on_battery()
        };
        let targets: Vec<(gtk::MediaFile, bool, bool, f64)> = {
            let state = self.state.borrow();
            let sight = state.sight.as_ref();
            let cfg = &state.settings;
            state
                .surfaces
                .iter()
                .filter_map(|(name, surface)| {
                    let media = surface.live_media.clone()?;
                    let occluded = cfg.live_pause_fullscreen && sight.is_some_and(|s| s.should_pause_wallpaper(name));
                    let should_play = cfg.live_playing && !occluded && !on_battery;
                    Some((media, should_play, cfg.live_muted, cfg.live_volume.clamp(0.0, 1.0)))
                })
                .collect()
        };
        for (media, should_play, muted, volume) in targets {
            if media.is_muted() != muted {
                media.set_muted(muted);
            }
            if (media.volume() - volume).abs() > 0.005 {
                media.set_volume(volume);
            }
            if media.is_playing() != should_play {
                media.set_playing(should_play);
            }
        }
    }

    /// Redraw with new settings.
    pub fn update(&self, settings: WallpaperConfig) {
        self.state.borrow_mut().settings = settings;
        self.sync();
        self.sync_live_playback();
    }

    /// Follow an active desktop theme change (switches automatically unless a custom wallpaper is configured).
    pub fn set_theme(&self, theme: String) {
        let changed = {
            let mut state = self.state.borrow_mut();
            if state.theme == theme {
                false
            } else {
                state.theme = theme;
                true
            }
        };
        if changed {
            self.sync();
        }
    }

    /// Match the surfaces to the monitors and draw the right background on each.
    pub fn sync(&self) {
        let monitors = self.state.borrow().monitors.clone();
        let mut present: Vec<(String, gtk::gdk::Monitor)> = Vec::new();
        for monitor in (0..monitors.n_items()).filter_map(|i| monitors.item(i).and_downcast::<gtk::gdk::Monitor>()) {
            match monitor.connector() {
                // One surface per connector, however many times the display lists it.
                Some(name) if !name.is_empty() && !present.iter().any(|(n, _)| n.as_str() == name.as_str()) => {
                    present.push((name.to_string(), monitor));
                }
                Some(_) => {}
                _ => {
                    // GTK lists a new monitor before it knows its name: its surface is made once it does (made
                    // without a name, it stayed nameless and a second surface came for the name: fixed in both).
                    let mut state = self.state.borrow_mut();
                    if !state.unnamed.contains(&monitor) {
                        state.unnamed.push(monitor.clone());
                        let weak = Rc::downgrade(&self.state);
                        monitor.connect_connector_notify(move |_| {
                            if let Some(state) = weak.upgrade() {
                                Self { state }.sync();
                            }
                        });
                    }
                }
            }
        }
        let gone: Vec<String> = {
            let state = self.state.borrow();
            state.surfaces.keys().filter(|name| !present.iter().any(|(n, _)| n == *name)).cloned().collect()
        };
        for name in gone {
            let removed = {
                let mut state = self.state.borrow_mut();
                state.images.remove(&name);
                state.surfaces.remove(&name)
            };
            // Destroyed with no borrow held: GTK may run handlers that call back into the wallpaper.
            if let Some(surface) = removed {
                if let Some(media) = surface.live_media {
                    media.set_playing(false);
                    media.clear();
                }
                surface.window.destroy();
            }
        }
        for (name, monitor) in &present {
            if !self.state.borrow().surfaces.contains_key(name) {
                let surface = Self::surface(monitor, name);
                self.state.borrow_mut().surfaces.insert(name.clone(), surface);
            }
            let (chosen, window, picture, provider) = {
                let state = self.state.borrow();
                let surface = &state.surfaces[name];
                let theme_wp = theme::builtin_wallpaper_path(&state.theme);
                (
                    background_for_theme(&state.settings, name, &state.home, unix_now(), theme_wp.as_deref()),
                    surface.window.clone(),
                    surface.picture.clone(),
                    surface.provider.clone(),
                )
            };
            let css = format!("window.wallpaper-{} {{ background: {}; }}", css_name(name), chosen.colour);
            let colour_changed = {
                let mut state = self.state.borrow_mut();
                match state.surfaces.get_mut(name) {
                    Some(surface) if surface.colour_css != css => {
                        surface.colour_css.clone_from(&css);
                        true
                    }
                    _ => false,
                }
            };
            // No borrow is held past this point: show_image and present borrow the state again.
            if colour_changed {
                provider.load_from_string(&css);
            }
            picture.set_content_fit(content_fit(&chosen.fit));
            self.show_image(name, &picture, chosen.image.as_deref());
            if !window.is_mapped() {
                crate::trace::startup_frame(&window, "a wallpaper");
            }
            window.present();
        }
    }

    /// Show `image` (static image OR live wallpaper video/GIF/package) on `picture`; nothing to do when already shown.
    fn show_image(&self, name: &str, picture: &gtk::Picture, image: Option<&Path>) {
        let resolved = image.and_then(wallpaper_live::resolve_media_source);
        let media_path = match &resolved {
            Some(ResolvedWallpaper::StaticImage(p)) => Some(p.as_path()),
            Some(ResolvedWallpaper::LiveMedia { path, .. }) => Some(path.as_path()),
            None => None,
        };
        let wanted: Shown = media_path.and_then(|path| {
            let modified = std::fs::metadata(path).ok()?.modified().ok()?;
            let seconds = modified.duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
            Some((path.to_path_buf(), seconds)) // gone: the colour shows, as for no image
        });
        if self.state.borrow().images.get(name) == Some(&wanted) {
            return;
        }
        // Stop any previous live decoder cleanly before switching media so zero decoder threads leak.
        let old_live = {
            let mut state = self.state.borrow_mut();
            state.images.insert(name.to_owned(), wanted.clone());
            state.surfaces.get_mut(name).and_then(|s| s.live_media.take())
        };
        if let Some(media) = old_live {
            media.set_playing(false);
            media.clear();
        }
        let Some((path, _)) = wanted.clone() else {
            picture.set_paintable(None::<&gtk::gdk::Paintable>);
            return;
        };
        if let Some(ResolvedWallpaper::LiveMedia { .. }) = resolved {
            let media = gtk::MediaFile::for_filename(&path);
            media.set_loop(true);
            let (muted, volume, should_play) = {
                let state = self.state.borrow();
                let cfg = &state.settings;
                let occluded =
                    cfg.live_pause_fullscreen && state.sight.as_ref().is_some_and(|s| s.should_pause_wallpaper(name));
                let bat_paused = cfg.live_pause_battery && wallpaper_live::is_on_battery();
                (cfg.live_muted, cfg.live_volume.clamp(0.0, 1.0), cfg.live_playing && !occluded && !bat_paused)
            };
            media.set_muted(muted);
            media.set_volume(volume);
            media.set_playing(should_play);
            picture.set_paintable(Some(&media));
            if let Some(surface) = self.state.borrow_mut().surfaces.get_mut(name) {
                surface.live_media = Some(media);
            }
            return;
        }
        let decoding = gio::spawn_blocking(move || decode(&path));
        let (weak, picture, name) = (Rc::downgrade(&self.state), picture.clone(), name.to_owned());
        glib::spawn_future_local(async move {
            let Ok(decoded) = decoding.await else { return };
            let Some(state) = weak.upgrade() else { return };
            if state.borrow().images.get(&name) != Some(&wanted) {
                return; // another image was asked for meanwhile
            }
            match decoded {
                Ok(Decoded::Pixels(pixels)) => {
                    let mipmaps = larger_than_twice_the_screen(&picture, &pixels);
                    picture.set_paintable(Some(&pictures::texture(&picture, &pixels, mipmaps)));
                }
                Ok(Decoded::Texture(texture)) => picture.set_paintable(Some(&texture)),
                Err(message) => {
                    let shown = wanted.as_ref().map_or_default(|(p, _)| p.display().to_string());
                    glib::g_warning!("neodesk-shell", "the wallpaper {shown} could not be shown: {message}");
                    picture.set_paintable(None::<&gtk::gdk::Paintable>);
                }
            }
        });
    }

    fn surface(monitor: &gtk::gdk::Monitor, name: &str) -> Surface {
        let window = gtk::Window::builder().title(format!("Wallpaper {name}")).build();
        window.add_css_class(&format!("wallpaper-{}", css_name(name)));
        layer::init(&window, "neodesk-wallpaper", Layer::Background, KeyboardMode::None);
        layer::anchor(&window, &layer::ALL_EDGES, &[]);
        layer::cover_others(&window);
        layer::set_monitor(&window, Some(monitor));
        let picture = gtk::Picture::builder().can_shrink(true).hexpand(true).vexpand(true).build();
        window.set_child(Some(&picture));
        let provider = crate::ui::style::add_provider("", gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 2);
        Surface { window, picture, provider, colour_css: String::new(), live_media: None }
    }
}

/// An image as decoded off the main loop: its pixels in a format the GPU is handed, or (any other format) the
/// texture as decoded.
enum Decoded {
    Pixels(Pixels),
    Texture(gtk::gdk::Texture),
}

/// Decode `path`. Eight-bit RGB stays as it is and eight-bit RGBA becomes premultiplied, as GTK's renderer converts
/// it for its own copy; deeper formats stay the decoded texture, so their precision is kept.
fn decode(path: &Path) -> Result<Decoded, String> {
    use gtk::gdk::MemoryFormat as F;
    let texture = gtk::gdk::Texture::from_filename(path).map_err(|e| e.message().to_owned())?;
    let format = match texture.format() {
        F::R8g8b8 => F::R8g8b8,
        F::R8g8b8a8
        | F::R8g8b8a8Premultiplied
        | F::B8g8r8a8
        | F::B8g8r8a8Premultiplied
        | F::A8r8g8b8
        | F::A8r8g8b8Premultiplied
        | F::A8b8g8r8 => F::R8g8b8a8Premultiplied,
        _ => return Ok(Decoded::Texture(texture)),
    };
    let mut downloader = gtk::gdk::TextureDownloader::new(&texture);
    downloader.set_format(format);
    let (bytes, stride) = downloader.download_bytes();
    Ok(Decoded::Pixels(Pixels { bytes, width: texture.width(), height: texture.height(), stride, format }))
}

/// Whether `pixels` may be drawn at less than half their size on `widget`'s monitor (GTK's renderer then samples
/// mipmaps, which a texture handed to it must already have).
fn larger_than_twice_the_screen(widget: &gtk::Picture, pixels: &Pixels) -> bool {
    let Some(monitor) = widget
        .native()
        .and_then(|native| native.surface())
        .and_then(|surface| widget.display().monitor_at_surface(&surface))
    else {
        return true; // unknown: have them
    };
    let geometry = monitor.geometry();
    let scale = monitor.scale_factor();
    pixels.width > 2 * geometry.width() * scale || pixels.height > 2 * geometry.height() * scale
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(mode: &str) -> WallpaperConfig {
        WallpaperConfig { mode: mode.to_owned(), ..WallpaperConfig::default() }
    }

    #[test]
    fn a_monitor_shows_its_own_image_then_the_slideshow_then_the_image_then_the_colour() {
        let home = tempfile::tempdir().unwrap();
        let (a, b, c) = (home.path().join("a.png"), home.path().join("shows/b.JPG"), home.path().join("shows/c.webp"));
        std::fs::create_dir(home.path().join("shows")).unwrap();
        for path in [&a, &b, &c] {
            std::fs::write(path, b"x").unwrap();
        }
        std::fs::write(home.path().join("shows/notes.txt"), b"x").unwrap();
        assert_eq!(background(&settings("colour"), "eDP-1", home.path(), 0.0).image, None);
        let mut chosen = settings("image");
        chosen.image = "~/a.png".to_owned();
        assert_eq!(background(&chosen, "eDP-1", home.path(), 0.0).image, Some(a.clone()));
        chosen.slideshow_folder = "~/shows".to_owned();
        assert_eq!(background(&chosen, "eDP-1", home.path(), 0.0).image, Some(b.clone()));
        assert_eq!(background(&chosen, "eDP-1", home.path(), 30.0 * 60.0).image, Some(c));
        chosen.per_monitor = vec!["eDP-1 = ~/a.png".to_owned(), "HDMI-A-1=~/gone.png".to_owned()];
        assert_eq!(background(&chosen, "eDP-1", home.path(), 0.0).image, Some(a));
        assert_eq!(background(&chosen, "HDMI-A-1", home.path(), 0.0).image, Some(b));
        assert_eq!(css_name("HDMI-A-1"), "HDMI-A-1");
        assert_eq!(css_name(""), "default");
    }

    #[test]
    fn theme_wallpaper_switches_automatically_unless_custom_wallpaper_is_set() {
        let home = tempfile::tempdir().unwrap();
        let rose = home.path().join("neodesk-rose-gold.png");
        let slate = home.path().join("neodesk-slate.png");
        let custom = home.path().join("custom.png");
        for path in [&rose, &slate, &custom] {
            std::fs::write(path, b"png").unwrap();
        }

        // Empty image in image mode follows the active theme wallpaper automatically with pure-black Fit.
        let auto = settings("image");
        let bg_rose = background_for_theme(&auto, "eDP-1", home.path(), 0.0, Some(&rose));
        assert_eq!(bg_rose.image, Some(rose.clone()));
        assert_eq!(bg_rose.colour, "#000000");
        assert_eq!(bg_rose.fit, "fit");

        let bg_slate = background_for_theme(&auto, "eDP-1", home.path(), 0.0, Some(&slate));
        assert_eq!(bg_slate.image, Some(slate.clone()));

        // Selecting a built-in NeoDesk theme wallpaper still tracks subsequent theme switches.
        let mut pinned_builtin = settings("image");
        pinned_builtin.image = rose.display().to_string();
        assert_eq!(
            background_for_theme(&pinned_builtin, "eDP-1", home.path(), 0.0, Some(&slate)).image,
            Some(slate.clone())
        );

        // A custom user wallpaper is never overwritten when the theme switches.
        let mut user_custom = settings("image");
        user_custom.image = "~/custom.png".to_owned();
        let bg_custom = background_for_theme(&user_custom, "eDP-1", home.path(), 0.0, Some(&slate));
        assert_eq!(bg_custom.image, Some(custom));
        assert_eq!(bg_custom.fit, "fill");

        // Plain colour mode stays solid colour even when a theme wallpaper exists.
        assert_eq!(background_for_theme(&settings("colour"), "eDP-1", home.path(), 0.0, Some(&slate)).image, None);
    }
}
