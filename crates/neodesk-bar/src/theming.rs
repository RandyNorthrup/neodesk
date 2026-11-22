//! The bar and its flyouts in the configured theme (`neodesk.bar.theming`).
//!
//! Their CSS is written in Rose Gold; for another theme every colour moves with the nearest Rose Gold token
//! (`neodesk_core::theme::recolour`). All the bar's CSS goes through [`install`], which keeps each provider, so a theme
//! change while the bar runs recolours everything at once.

use std::cell::RefCell;

use gtk4::gdk;
use neodesk_core::theme::model::{self, Theme};
use neodesk_core::theme::recolour;

use crate::log;

/// GTK's application priority (`GTK_STYLE_PROVIDER_PRIORITY_APPLICATION`).
pub const APPLICATION: u32 = gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION;
/// Above NeoDesk's own theme, which styles buttons.
pub const ABOVE_APPLICATION: u32 = gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION + 1;

struct Installed {
    theme: Option<Theme>,
    providers: Vec<(gtk4::CssProvider, &'static str)>,
    keys: Vec<(gdk::Display, &'static str)>,
}

thread_local! {
    static STATE: RefCell<Installed> = const { RefCell::new(Installed { theme: None, providers: Vec::new(), keys: Vec::new() }) };
}

fn rose_gold() -> Option<Theme> {
    model::builtin(recolour::SOURCE_THEME).ok()
}

fn coloured(css: &str, theme: Option<&Theme>) -> String {
    match theme.map(|theme| recolour::recolour(css, theme)) {
        Some(Ok(css)) => css,
        Some(Err(err)) => {
            log::warn(&format!("the bar keeps Rose Gold: {err}"));
            css.to_owned()
        }
        None => css.to_owned(),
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
        let provider = gtk4::CssProvider::new();
        provider.load_from_string(&coloured(css, state.theme.as_ref()));
        gtk4::style_context_add_provider_for_display(display, &provider, priority);
        state.providers.push((provider, css));
        state.keys.push((display.clone(), key));
    });
}

/// Show the bar in `theme` from now on, recolouring everything already installed.
pub fn use_theme(theme: Theme) {
    STATE.with_borrow_mut(|state| {
        let current = state.theme.as_ref().map_or(recolour::SOURCE_THEME, |t| t.key.as_str());
        if theme.key == current {
            return;
        }
        for (provider, css) in &state.providers {
            provider.load_from_string(&coloured(css, Some(&theme)));
        }
        state.theme = Some(theme);
    });
}
