// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The recreated surfaces in the configured theme: the bar and its flyouts, the key OSD, the power menu and the
//! window switcher (`neodesk.bar.theming`, which the Python warm host used for its surfaces too).
//!
//! Their CSS is written in Rose Gold; for another theme every colour moves with the nearest Rose Gold token
//! (`neodesk_core::theme::recolour`). All their CSS goes through [`install`], which keeps each provider, so a theme
//! change while a program runs recolours everything at once.
//!
//! [`panel_glass!`] is the flyouts' frosted glass panel, which the key OSD's card shares.

use std::cell::RefCell;

use gtk::prelude::*;
use gtk::{gdk, gio};
use neodesk_core::theme::model::{self, Theme};
use neodesk_core::theme::recolour;
use neodesk_core::theme::render::neodesk_css;

use crate::log;

/// GTK's application priority (`GTK_STYLE_PROVIDER_PRIORITY_APPLICATION`).
pub const APPLICATION: u32 = gtk::STYLE_PROVIDER_PRIORITY_APPLICATION;
/// Above NeoDesk's own theme, which styles buttons.
pub const ABOVE_APPLICATION: u32 = gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1;

struct Installed {
    theme: Option<Theme>,
    providers: Vec<(gdk::Display, gtk::CssProvider, &'static str, u32)>,
    chrome_providers: Vec<(gdk::Display, gtk::CssProvider)>,
    tooltip_providers: Vec<(gdk::Display, gtk::CssProvider)>,
    keys: Vec<(gdk::Display, &'static str)>,
}

thread_local! {
    static STATE: RefCell<Installed> = const {
        RefCell::new(Installed {
            theme: None,
            providers: Vec::new(),
            chrome_providers: Vec::new(),
            tooltip_providers: Vec::new(),
            keys: Vec::new(),
        })
    };
    /// Keeps `org.gnome.desktop.interface` `gio::Settings` instances alive so live font/icon changes fire (`#163`).
    static INTERFACE_SETTINGS: RefCell<Vec<gio::Settings>> = const { RefCell::new(Vec::new()) };
}

/// Follow `org.gnome.desktop.interface` (`font-name`, `icon-theme`, `font-rendering`) for NeoDesk processes
/// that call `gtk::disable_portals()` (`#159`, `#163`).
///
/// Applies `GSettings` values when either the user explicitly changed them (`user_value` is set) or NeoDesk's
/// system `GSettings` override (`/usr/share/glib-2.0/schemas/99-neodesk.gschema.override`) is installed, so
/// isolated headless test runs without system overrides retain GTK's plain defaults while real NeoDesk OS
/// sessions stay 100% unified and live-reactive to Settings → Appearance changes.
pub fn follow_gsettings_interface(display: &gdk::Display, sync_icon_theme: bool) {
    let Some(schema) = gio::SettingsSchemaSource::default().and_then(|s| s.lookup("org.gnome.desktop.interface", true))
    else {
        return;
    };
    let gsettings = gio::Settings::new("org.gnome.desktop.interface");
    let has_override = std::path::Path::new("/usr/share/glib-2.0/schemas/99-neodesk.gschema.override").is_file();
    let has_font = schema.has_key("font-name");
    let has_icon = sync_icon_theme && schema.has_key("icon-theme");
    let has_rendering = schema.has_key("font-rendering");
    let apply = {
        let display = display.clone();
        move |gs: &gio::Settings| {
            let gtk_settings = gtk::Settings::for_display(&display);
            if has_font && (has_override || gs.user_value("font-name").is_some()) {
                let font = gs.string("font-name");
                if !font.is_empty() {
                    gtk_settings.set_gtk_font_name(Some(&font));
                }
            }
            if has_icon && (has_override || gs.user_value("icon-theme").is_some()) {
                let icon = gs.string("icon-theme");
                if !icon.is_empty() {
                    gtk_settings.set_gtk_icon_theme_name(Some(&icon));
                }
            }
            if has_rendering && (has_override || gs.user_value("font-rendering").is_some()) {
                let mode = gs.string("font-rendering");
                if mode.eq_ignore_ascii_case("manual") {
                    gtk_settings.set_gtk_font_rendering(gtk::FontRendering::Manual);
                    gtk_settings.set_gtk_hint_font_metrics(true);
                } else if mode.eq_ignore_ascii_case("automatic") {
                    gtk_settings.set_gtk_font_rendering(gtk::FontRendering::Automatic);
                }
            }
        }
    };
    apply(&gsettings);
    let apply_font = apply.clone();
    gsettings.connect_changed(Some("font-name"), move |gs, _| apply_font(gs));
    if sync_icon_theme {
        let apply_icon = apply.clone();
        gsettings.connect_changed(Some("icon-theme"), move |gs, _| apply_icon(gs));
    }
    gsettings.connect_changed(Some("font-rendering"), move |gs, _| apply(gs));
    INTERFACE_SETTINGS.with_borrow_mut(|slot| slot.push(gsettings));
}

fn sync_color_scheme(display: &gdk::Display, theme: Option<&Theme>) {
    let is_light = theme.is_some_and(Theme::is_light);
    let scheme = if is_light { gtk::InterfaceColorScheme::Light } else { gtk::InterfaceColorScheme::Dark };
    gtk::Settings::for_display(display).set_gtk_interface_color_scheme(scheme);
}

/// Install the unified compact first-party NeoDesk app chrome (`window.neodesk-app`) on `display`,
/// automatically re-rendered whenever [`use_theme`] switches themes (`H294`).
pub fn install_app_chrome(display: &gdk::Display) {
    STATE.with_borrow_mut(|state| {
        if state.chrome_providers.iter().any(|(d, _)| d == display) {
            return;
        }
        if state.theme.is_none() {
            state.theme = rose_gold();
        }
        sync_color_scheme(display, state.theme.as_ref());
        let provider = gtk::CssProvider::new();
        if let Some(theme) = state.theme.as_ref() {
            provider.load_from_string(&neodesk_css::render_app_chrome(theme));
        }
        // `render_app_chrome` includes `render_tooltip_css`, so retire any standalone tooltip provider on this display.
        state.tooltip_providers.retain(|(d, old)| {
            if d == display {
                gtk::style_context_remove_provider_for_display(d, old);
                false
            } else {
                true
            }
        });
        gtk::style_context_add_provider_for_display(display, &provider, APPLICATION);
        state.chrome_providers.push((display.clone(), provider));
    });
}

fn ensure_tooltips_locked(state: &mut Installed, display: &gdk::Display) {
    if state.chrome_providers.iter().any(|(d, _)| d == display)
        || state.tooltip_providers.iter().any(|(d, _)| d == display)
    {
        return;
    }
    let provider = gtk::CssProvider::new();
    if let Some(theme) = state.theme.as_ref() {
        provider.load_from_string(&neodesk_css::render_tooltip_css(theme));
    }
    gtk::style_context_add_provider_for_display(display, &provider, APPLICATION);
    state.tooltip_providers.push((display.clone(), provider));
}

fn rose_gold() -> Option<Theme> {
    model::builtin(recolour::SOURCE_THEME).ok()
}

fn coloured(css: &str, theme: Option<&Theme>) -> String {
    let coloured = match theme.map(|theme| recolour::recolour(css, theme)) {
        Some(Ok(css)) => css,
        Some(Err(err)) => {
            log::warn(&format!("the recreated surfaces keep Rose Gold: {err}"));
            css.to_owned()
        }
        None => css.to_owned(),
    };
    // The red of an error message is nobody's theme color, but it has to be readable on the theme's panels.
    match theme {
        Some(theme) => coloured.replace(&neodesk_css::ERROR_RED.hex(), &neodesk_css::error_text(theme).hex()),
        None => coloured,
    }
}

/// Add `css` for `display` in the current theme, once per `key` (each part of the bar has its own).
pub fn install(display: &gdk::Display, key: &'static str, css: &'static str, priority: u32) {
    STATE.with_borrow_mut(|state| {
        if state.keys.iter().any(|(d, k)| d == display && *k == key) {
            return;
        }
        if state.theme.is_none() {
            state.theme = rose_gold();
        }
        ensure_tooltips_locked(state, display);
        let provider = gtk::CssProvider::new();
        provider.load_from_string(&coloured(css, state.theme.as_ref()));
        gtk::style_context_add_provider_for_display(display, &provider, priority);
        state.providers.push((display.clone(), provider, css, priority));
        state.keys.push((display.clone(), key));
    });
}

/// The theme the recreated surfaces are shown in (None: Rose Gold, the colours their CSS is written in).
#[must_use]
pub fn current() -> Option<Theme> {
    STATE.with_borrow(|state| state.theme.clone())
}

fn queue_redraw_tree(widget: &gtk::Widget) {
    widget.queue_draw();
    let mut child = widget.first_child();
    while let Some(current) = child {
        queue_redraw_tree(&current);
        child = current.next_sibling();
    }
}

/// Show the bar in `theme` from now on, recolouring everything already installed and invalidating open canvases.
pub fn use_theme(theme: Theme) {
    let changed = STATE.with_borrow_mut(|state| {
        let current = state.theme.as_ref().map_or(recolour::SOURCE_THEME, |t| t.key.as_str());
        if theme.key == current {
            return false;
        }
        for (display, provider, css, priority) in &mut state.providers {
            let fresh = gtk::CssProvider::new();
            fresh.load_from_string(&coloured(css, Some(&theme)));
            gtk::style_context_remove_provider_for_display(display, provider);
            gtk::style_context_add_provider_for_display(display, &fresh, *priority);
            *provider = fresh;
        }
        for (display, provider) in &mut state.chrome_providers {
            sync_color_scheme(display, Some(&theme));
            let fresh = gtk::CssProvider::new();
            fresh.load_from_string(&neodesk_css::render_app_chrome(&theme));
            gtk::style_context_remove_provider_for_display(display, provider);
            gtk::style_context_add_provider_for_display(display, &fresh, APPLICATION);
            *provider = fresh;
        }
        for (display, provider) in &mut state.tooltip_providers {
            let fresh = gtk::CssProvider::new();
            fresh.load_from_string(&neodesk_css::render_tooltip_css(&theme));
            gtk::style_context_remove_provider_for_display(display, provider);
            gtk::style_context_add_provider_for_display(display, &fresh, APPLICATION);
            *provider = fresh;
        }
        state.theme = Some(theme);
        true
    });
    if changed && gtk::is_initialized() {
        let toplevels = gtk::Window::toplevels();
        for i in 0..toplevels.n_items() {
            if let Some(win) = toplevels.item(i).and_downcast::<gtk::Widget>() {
                queue_redraw_tree(&win);
            }
        }
    }
}

/// The flyouts' frosted rose gold glass panel (declarations only), as a literal for `concat!`: the bar's flyouts
/// and the key OSD's card are drawn with it.
#[macro_export]
macro_rules! panel_glass {
    () => {
        "background: linear-gradient(170deg, rgba(74, 44, 51, 0.94) 0%, rgba(20, 12, 14, 0.95) 45%,
                                     rgba(13, 8, 9, 0.97) 100%);
         border: 1px solid rgba(224, 191, 184, 0.34); border-top: none; border-radius: 0 0 20px 20px;
         padding: 16px 18px 14px 18px; color: #e0bfb8; backdrop-filter: blur(22px);
         box-shadow: inset 0 1px rgba(255, 255, 255, 0.10), inset 0 -1px rgba(183, 110, 121, 0.35);"
    };
}

/// The scope the shared rules are written for (the bar's flyouts).
pub const FLYOUT_SCOPE: &str = "window.dropdown";

/// The shared rose gold rules (the glass panel, entries, pill buttons, rows, sliders...) for the flyouts' windows, as
/// a literal for `concat!` (the Python bar's `frame.SHARED_CSS`). [`css_scoped`] gives them for another window.
#[macro_export]
macro_rules! shared_css {
    () => {
        concat!(
            "
window.dropdown .panel { ",
            $crate::panel_glass!(),
            " }
window.dropdown .title { font-weight: bold; font-size: 12pt; color: #f0d4cf; margin: 0 4px 8px 4px; }
window.dropdown .header-bar { margin: 0 4px 8px 4px; }
window.dropdown .header-bar .title { margin: 0; }
window.dropdown button.icon-button { background: none; border: none; box-shadow: none;
                                     color: rgba(224, 191, 184, 0.72); border-radius: 8px;
                                     min-width: 30px; min-height: 30px; padding: 0; outline: none; }
window.dropdown button.icon-button:hover { background: rgba(224, 191, 184, 0.12); color: #f0d4cf; }
window.dropdown button.icon-button.muted { color: #b76e79; }
window.dropdown .footer-bar { margin-top: 10px; padding-top: 10px; border-top: 1px solid rgba(183, 110, 121, 0.30); }
window.dropdown button.footer-action { background: rgba(224, 191, 184, 0.06); color: #e0bfb8;
                                       border: 1px solid rgba(224, 191, 184, 0.14); border-radius: 10px;
                                       min-width: 34px; min-height: 34px; padding: 6px; box-shadow: none; outline: none; }
window.dropdown button.footer-action:hover { background: rgba(183, 110, 121, 0.24); color: #f0d4cf;
                                             border-color: rgba(224, 191, 184, 0.35); }
window.dropdown .now-playing { background: rgba(255, 255, 255, 0.05); border: 1px solid rgba(224, 191, 184, 0.16);
                               border-radius: 12px; padding: 10px 12px; margin: 4px 2px 6px 2px; }
window.dropdown .now-playing-app { font-size: 8.5pt; font-weight: bold; letter-spacing: 0.6px; color: #b76e79; }
window.dropdown .now-playing-title { font-size: 10.5pt; font-weight: bold; color: #f0d4cf; }
window.dropdown .now-playing-artist { font-size: 9pt; color: rgba(224, 191, 184, 0.72); }
window.dropdown .qr-card { background: #ffffff; border: 1px solid #ffffff; border-radius: 12px; padding: 8px;
                           box-shadow: 0 10px 28px rgba(0, 0, 0, 0.42); }
window.dropdown .scrim { background: rgba(0, 0, 0, 0.58); }
window.dropdown .overlay-card { background: linear-gradient(170deg, rgba(56, 34, 40, 0.97) 0%, rgba(20, 12, 14, 0.98) 50%,
                                                          rgba(13, 8, 9, 0.99) 100%);
                                border: 1px solid rgba(224, 191, 184, 0.38); border-radius: 20px;
                                padding: 20px 22px 18px 22px; min-width: 380px;
                                box-shadow: 0 24px 64px rgba(0, 0, 0, 0.68), inset 0 1px rgba(255, 255, 255, 0.12); }
window.dropdown .secret-box { background: rgba(20, 12, 14, 0.96); color: #f6e4e0;
                              border: 1px solid rgba(183, 110, 121, 0.52); border-radius: 10px;
                              padding: 10px 14px; font-family: monospace; font-size: 11.5pt; }
window.dropdown .info-box { background: rgba(255, 255, 255, 0.04); border: 1px solid rgba(224, 191, 184, 0.16);
                            border-radius: 12px; padding: 10px 12px; }
window.dropdown .metric-tile { background: rgba(255, 255, 255, 0.05); border: 1px solid rgba(224, 191, 184, 0.18);
                               border-radius: 12px; padding: 10px 12px; min-width: 112px; }
window.dropdown .metric-value { font-weight: bold; font-size: 14pt; color: #f6e4e0; font-feature-settings: \"tnum\"; }
window.dropdown .metric-label { font-size: 8.5pt; color: rgba(224, 191, 184, 0.68); letter-spacing: 0.4px; }
window.dropdown progressbar trough { background: rgba(224, 191, 184, 0.18); min-height: 6px; border-radius: 3px; border: none; }
window.dropdown progressbar progress { background: linear-gradient(90deg, #b76e79, #e0bfb8); min-height: 6px;
                                       border-radius: 3px; border: none; margin: 0; }
window.dropdown checkbutton { color: #e0bfb8; }
window.dropdown checkbutton check { background: rgba(26, 16, 19, 0.92); border: 1px solid rgba(183, 110, 121, 0.55);
                                    border-radius: 5px; box-shadow: none; }
window.dropdown checkbutton:checked check { background: #b76e79; border-color: #b76e79; color: #1a0f12; }
window.dropdown entry, window.dropdown passwordentry { background: rgba(26, 16, 19, 0.94); color: #e0bfb8;
        border: 1px solid rgba(183, 110, 121, 0.48); border-radius: 8px; min-height: 30px; caret-color: #b76e79;
        box-shadow: none; outline: none; }
window.dropdown entry:focus-within, window.dropdown passwordentry:focus-within { border-color: #b76e79; }
window.dropdown entry image, window.dropdown passwordentry image { color: #b76e79; }
window.dropdown scrolledwindow, window.dropdown list { background: transparent; }
window.dropdown .section { color: #b76e79; font-weight: bold; font-size: 9pt; letter-spacing: 1px;
           margin: 14px 4px 4px 4px; padding-bottom: 4px; border-bottom: 1px solid rgba(183, 110, 121, 0.35); }
window.dropdown separator { background: rgba(183, 110, 121, 0.35); min-width: 1px; min-height: 1px; }
window.dropdown separator.horizontal { margin: 8px 4px 0 4px; }
window.dropdown .columns { color: rgba(224, 191, 184, 0.5); font-size: 8.5pt; padding: 4px 10px 2px 10px; }
window.dropdown row { padding: 6px 10px; border-radius: 10px; color: #e0bfb8; outline: none; background: transparent; }
window.dropdown row:hover { background: rgba(224, 191, 184, 0.08); }
window.dropdown dropdown > button row:hover { background: transparent; }
window.dropdown row:selected, window.dropdown row:focus { background: rgba(183, 110, 121, 0.28); color: #ffffff;
                          box-shadow: inset 0 0 0 1px rgba(224, 191, 184, 0.22); }
window.dropdown row:disabled { color: rgba(224, 191, 184, 0.5); }
window.dropdown .mark { color: #b76e79; font-weight: bold; }
window.dropdown .current { font-weight: bold; color: #f0d4cf; }
window.dropdown .dim { color: rgba(224, 191, 184, 0.6); }
window.dropdown row:selected .dim, window.dropdown row:focus .dim { color: rgba(255, 255, 255, 0.75); }
window.dropdown .bar { background: rgba(224, 191, 184, 0.18); border-radius: 1px; }
window.dropdown .bar.on { background: #b76e79; }
window.dropdown .control { padding: 2px 10px; }
window.dropdown .control-label { color: #e0bfb8; }
window.dropdown .control-value { color: rgba(224, 191, 184, 0.6); }
window.dropdown .info { padding: 2px 10px; }
window.dropdown .info-label { color: rgba(224, 191, 184, 0.6); }
window.dropdown .info-value { color: #e0bfb8; }
window.dropdown .hotspot-row { padding: 4px 10px; }
/* GTK's own theme outlines a slider's trough and focused fields in its blue accent: none of it in the flyouts. */
window.dropdown scale { outline: none; }
window.dropdown scale trough { background: rgba(224, 191, 184, 0.18); min-height: 4px; border-radius: 2px;
               border: none; outline: none; box-shadow: none; }
window.dropdown scale highlight { background: #b76e79; border-radius: 2px; }
window.dropdown scale slider { background: #f0d4cf; min-width: 14px; min-height: 14px; border-radius: 7px; margin: -6px;
               box-shadow: none; }
window.dropdown scale:focus-within slider { background: #ffffff; }
/* Form controls (clock settings, password prompt) */
window.dropdown .setting { padding: 5px 2px; }
window.dropdown .setting-label { color: #e0bfb8; }
window.dropdown .setting-detail { font-size: 9pt; color: rgba(224, 191, 184, 0.6); }
window.dropdown .error { font-size: 9pt; color: #e8737c; }
window.dropdown switch { background: rgba(224, 191, 184, 0.18); border: none; border-radius: 13px; box-shadow: none; }
window.dropdown switch:checked { background: #b76e79; }
window.dropdown switch slider { background: #f0d4cf; border: none; border-radius: 11px; min-width: 20px;
                min-height: 20px; box-shadow: none; }
window.dropdown spinbutton { background: rgba(26, 16, 19, 0.94); color: #e0bfb8;
             border: 1px solid rgba(183, 110, 121, 0.48); border-radius: 8px; box-shadow: none; }
window.dropdown spinbutton button { background: none; border: none; color: #b76e79; box-shadow: none; }
window.dropdown spinbutton:focus-within { border-color: #b76e79; outline: none; box-shadow: none; }
window.dropdown selection { background: rgba(183, 110, 121, 0.55); color: #ffffff; }
window.dropdown *:focus-visible { outline-color: rgba(224, 191, 184, 0.55); }
window.dropdown button.pill { background: rgba(26, 16, 19, 0.92); color: #e0bfb8;
              border: 1px solid rgba(183, 110, 121, 0.48); border-radius: 8px; box-shadow: none; min-height: 30px;
              padding: 0 12px; }
window.dropdown button.pill:checked, window.dropdown button.pill.primary { background: #b76e79; color: #1a0f12;
                                                                          font-weight: bold; }
window.dropdown button.pill:hover { border-color: #e0bfb8; }
window.dropdown dropdown > button { background: rgba(26, 16, 19, 0.92); color: #e0bfb8;
              border: 1px solid rgba(183, 110, 121, 0.48); border-radius: 8px; box-shadow: none; min-height: 30px;
              padding: 0 8px 0 1px; }
window.dropdown dropdown > button:hover { border-color: #e0bfb8; }
window.dropdown dropdown popover.background > contents { background: rgba(24, 15, 18, 0.97); color: #e0bfb8;
              border: 1px solid rgba(183, 110, 121, 0.48); border-radius: 10px; padding: 4px; box-shadow: none; }
window.dropdown dropdown popover listview { background: transparent; color: #e0bfb8; }
window.dropdown dropdown popover listview > row { border-radius: 6px; padding: 4px 8px; color: #e0bfb8; }
window.dropdown dropdown popover listview > row:selected,
window.dropdown dropdown popover listview > row:hover { background: rgba(183, 110, 121, 0.28); color: #f0d4cf; }
"
        )
    };
}

/// The shared rules for the windows `scope` selects (`frame.css_scoped`): desktop-menus' window switcher drew its
/// widgets with these same rules, scoped to its own window as the flyouts' are to theirs.
#[must_use]
pub fn css_scoped(scope: &str) -> String {
    shared_css!().replace(&format!("{FLYOUT_SCOPE} "), &format!("{scope} "))
}
