// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Shared theme CSS installation and live `config.toml` reloading for standalone first-party GTK 4 apps (`#389`).
//!
//! Every standalone NeoDesk GTK 4 application calls [`install`] (or [`install_with_suffix`]) so it shares one
//! implementation for:
//! - loading the configured NeoDesk theme (falling back cleanly to the default theme),
//! - syncing `gtk-interface-color-scheme` (Light/Dark),
//! - installing [`neodesk_css::render_app_chrome`] (including top-level themed GTK 4 `tooltip` rules) and the app's
//!   own recoloured stylesheet, and
//! - watching `config.toml` via [`config_watch::Follow`] so theme changes update windows and tooltips live without
//!   restarting the app.

use std::cell::RefCell;

use gtk::gdk;
use gtk::prelude::*;

use crate::config::{self, Config};
use crate::config_watch::Follow;
use crate::paths;
use crate::theme::model::{self as theme_model, Theme};
use crate::theme::recolour;
use crate::theme::render::neodesk_css;

thread_local! {
    /// Active `config.toml` watchers kept alive for the process lifetime so live theme switches reload CSS.
    static WATCHERS: RefCell<Vec<Follow>> = const { RefCell::new(Vec::new()) };
    /// `(display, who)` keys already installed so repeated activation calls never stack duplicate providers.
    static INSTALLED: RefCell<Vec<(gdk::Display, String)>> = const { RefCell::new(Vec::new()) };
}

fn mark_installed(display: &gdk::Display, who: &str) -> bool {
    INSTALLED.with_borrow_mut(|keys| {
        if keys.iter().any(|(d, w)| d == display && w == who) {
            return false;
        }
        keys.push((display.clone(), who.to_owned()));
        true
    })
}

fn resolve_theme(theme_name: &str, fallback_theme: &str) -> Option<Theme> {
    theme_model::builtin(theme_name)
        .or_else(|_| theme_model::builtin(fallback_theme))
        .or_else(|_| theme_model::builtin(&Config::default().appearance.theme))
        .ok()
}

fn sync_color_scheme(display: &gdk::Display, theme: Option<&Theme>) {
    let scheme = if theme.is_some_and(|t| t.bg.luminance() > 0.4) {
        gtk::InterfaceColorScheme::Light
    } else {
        gtk::InterfaceColorScheme::Dark
    };
    gtk::Settings::for_display(display).set_gtk_interface_color_scheme(scheme);
}

fn render_app_css(app_css: &str, suffix_css: &str, theme: Option<&Theme>) -> String {
    let mut rendered = theme.and_then(|t| recolour::recolour(app_css, t).ok()).unwrap_or_else(|| app_css.to_owned());
    if !suffix_css.is_empty() {
        rendered.push_str(suffix_css);
    }
    rendered
}

fn queue_redraw_tree(widget: &gtk::Widget) {
    widget.queue_draw();
    let mut child = widget.first_child();
    while let Some(current) = child {
        queue_redraw_tree(&current);
        child = current.next_sibling();
    }
}

fn queue_redraw_all() {
    let toplevels = gtk::Window::toplevels();
    for i in 0..toplevels.n_items() {
        if let Some(win) = toplevels.item(i).and_downcast::<gtk::Widget>() {
            queue_redraw_tree(&win);
        }
    }
}

/// Install NeoDesk's shared app chrome (including themed tooltips) and `app_css` on `display`, watching
/// `config.toml` so theme switches apply live while the program runs.
pub fn install(display: &gdk::Display, app_css: &str, fallback_theme: &str, who: &str) {
    install_with_suffix(display, app_css, "", fallback_theme, who);
}

/// Install only NeoDesk's top-level themed GTK 4 tooltip stylesheet on `display`, watching `config.toml`
/// for live theme switches without altering the app's own colour scheme or window chrome.
pub fn install_tooltips(display: &gdk::Display, fallback_theme: &str, who: &str) {
    if !mark_installed(display, who) {
        return;
    }
    let dirs = paths::resolve().ok();
    let initial_name = dirs
        .as_ref()
        .and_then(|d| config::load(&d.config_file()).ok())
        .map_or_else(|| fallback_theme.to_owned(), |c| c.appearance.theme);
    let initial_theme = resolve_theme(&initial_name, fallback_theme);

    let provider = gtk::CssProvider::new();
    if let Some(theme) = initial_theme.as_ref() {
        provider.load_from_string(&neodesk_css::render_tooltip_css(theme));
    }
    gtk::style_context_add_provider_for_display(display, &provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);

    let Some(dirs) = dirs else {
        return;
    };
    let config_path = dirs.config_file();
    if let Some(parent) = config_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }

    let active_key = RefCell::new(initial_theme.map(|t| t.key));
    let fallback = fallback_theme.to_owned();
    if let Ok(watcher) = Follow::new(
        &config_path,
        who,
        Box::new(move |cfg| {
            let Some(next) = resolve_theme(&cfg.appearance.theme, &fallback) else {
                return;
            };
            if active_key.borrow().as_deref() == Some(next.key.as_str()) {
                return;
            }
            active_key.replace(Some(next.key.clone()));
            provider.load_from_string(&neodesk_css::render_tooltip_css(&next));
            queue_redraw_all();
        }),
    ) {
        WATCHERS.with_borrow_mut(|slot| slot.push(watcher));
    }
}

/// Like [`install`], appending `suffix_css` verbatim (without theme recolouring) after the recoloured `app_css`.
pub fn install_with_suffix(display: &gdk::Display, app_css: &str, suffix_css: &str, fallback_theme: &str, who: &str) {
    if !mark_installed(display, who) {
        return;
    }
    let dirs = paths::resolve().ok();
    let initial_name = dirs
        .as_ref()
        .and_then(|d| config::load(&d.config_file()).ok())
        .map_or_else(|| fallback_theme.to_owned(), |c| c.appearance.theme);
    let initial_theme = resolve_theme(&initial_name, fallback_theme);

    sync_color_scheme(display, initial_theme.as_ref());

    let chrome = gtk::CssProvider::new();
    if let Some(theme) = initial_theme.as_ref() {
        chrome.load_from_string(&neodesk_css::render_app_chrome(theme));
    }
    gtk::style_context_add_provider_for_display(display, &chrome, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);

    let app_provider = gtk::CssProvider::new();
    if !app_css.is_empty() || !suffix_css.is_empty() {
        app_provider.load_from_string(&render_app_css(app_css, suffix_css, initial_theme.as_ref()));
        gtk::style_context_add_provider_for_display(
            display,
            &app_provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1,
        );
    }

    let Some(dirs) = dirs else {
        return;
    };
    let config_path = dirs.config_file();
    if let Some(parent) = config_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }

    let active_key = RefCell::new(initial_theme.map(|t| t.key));
    let display = display.clone();
    let app_css = app_css.to_owned();
    let suffix_css = suffix_css.to_owned();
    let fallback = fallback_theme.to_owned();
    if let Ok(watcher) = Follow::new(
        &config_path,
        who,
        Box::new(move |cfg| {
            let Some(next) = resolve_theme(&cfg.appearance.theme, &fallback) else {
                return;
            };
            if active_key.borrow().as_deref() == Some(next.key.as_str()) {
                return;
            }
            active_key.replace(Some(next.key.clone()));
            sync_color_scheme(&display, Some(&next));
            chrome.load_from_string(&neodesk_css::render_app_chrome(&next));
            if !app_css.is_empty() || !suffix_css.is_empty() {
                app_provider.load_from_string(&render_app_css(&app_css, &suffix_css, Some(&next)));
            }
            queue_redraw_all();
        }),
    ) {
        WATCHERS.with_borrow_mut(|slot| slot.push(watcher));
    }
}
