//! The recreated surfaces in the configured theme: the bar and its flyouts, the key OSD, the power menu and the
//! window switcher (`neodesk.bar.theming`, which the Python warm host used for its surfaces too).
//!
//! Their CSS is written in Rose Gold; for another theme every colour moves with the nearest Rose Gold token
//! (`neodesk_core::theme::recolour`). All their CSS goes through [`install`], which keeps each provider, so a theme
//! change while a program runs recolours everything at once.
//!
//! [`panel_glass!`] is the flyouts' frosted glass panel, which the key OSD's card shares.

use std::cell::RefCell;

use gtk::gdk;
use neodesk_core::theme::model::{self, Theme};
use neodesk_core::theme::recolour;

use crate::log;

/// GTK's application priority (`GTK_STYLE_PROVIDER_PRIORITY_APPLICATION`).
pub const APPLICATION: u32 = gtk::STYLE_PROVIDER_PRIORITY_APPLICATION;
/// Above NeoDesk's own theme, which styles buttons.
pub const ABOVE_APPLICATION: u32 = gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1;

struct Installed {
    theme: Option<Theme>,
    providers: Vec<(gtk::CssProvider, &'static str)>,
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
            log::warn(&format!("the recreated surfaces keep Rose Gold: {err}"));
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
        let provider = gtk::CssProvider::new();
        provider.load_from_string(&coloured(css, state.theme.as_ref()));
        gtk::style_context_add_provider_for_display(display, &provider, priority);
        state.providers.push((provider, css));
        state.keys.push((display.clone(), key));
    });
}

/// The theme the recreated surfaces are shown in (None: Rose Gold, the colours their CSS is written in).
#[must_use]
pub fn current() -> Option<Theme> {
    STATE.with_borrow(|state| state.theme.clone())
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

/// The flyouts' frosted rose gold glass panel (declarations only), as a literal for `concat!`: the bar's flyouts
/// and the key OSD's card are drawn with it.
#[macro_export]
macro_rules! panel_glass {
    () => {
        "background: linear-gradient(170deg, rgba(74, 44, 51, 0.62) 0%, rgba(20, 12, 14, 0.58) 45%,
                                     rgba(13, 8, 9, 0.66) 100%);
         border: 1px solid rgba(224, 191, 184, 0.32); border-top: none; border-radius: 0 0 20px 20px;
         padding: 16px 18px 14px 18px; color: #e0bfb8; backdrop-filter: blur(18px);
         box-shadow: inset 0 1px rgba(255, 255, 255, 0.10), inset 0 -1px rgba(183, 110, 121, 0.35);"
    };
}
