// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! NeoDesk's theme stylesheet on the display, swapped when the theme or the glass look changes.

use neodesk_core::config::AppearanceConfig;
use neodesk_core::theme::model::Theme;
use neodesk_core::theme::render::neodesk_css;

/// Shared widget styling that does not depend on the theme's colours. Rules for buttons on the glass start with
/// `.neodesk-glass` so they outrank the theme stylesheet's general `.neodesk-glass button` (same provider).
pub const BASE_CSS: &str = "
window.neodesk-surface { background: transparent; }
.neodesk-scrim { background: rgba(0, 0, 0, 0.56); }
.neodesk-sheet { padding: 24px 28px; box-shadow: 0 24px 64px rgba(0, 0, 0, 0.62); }
/* Its window has no room for a shadow around it. */
.neodesk-sheet.neodesk-panel { box-shadow: none; }
.neodesk-glass .neodesk-tile {
  border-radius: 16px; padding: 8px; min-width: 96px; background: transparent; border: none;
}
.neodesk-glass .neodesk-tile:hover, .neodesk-glass .neodesk-tile:focus-visible {
  background: rgba(255, 255, 255, 0.08);
}
.neodesk-tile label { font-size: 12px; }
.neodesk-glass button.destructive-action {
  background: rgba(232, 115, 124, 0.22); border-color: rgba(232, 115, 124, 0.45);
}
.neodesk-glass button.destructive-action:hover { background: rgba(232, 115, 124, 0.36); }
.neodesk-glass .neodesk-chip { border-radius: 999px; padding: 4px 12px; font-size: 12px; background: transparent; }
.neodesk-glass .neodesk-chip:checked { font-weight: bold; }
.neodesk-menu { border-radius: 14px; padding: 6px; }
.neodesk-glass.neodesk-menu button { border-radius: 9px; padding: 8px 10px; background: transparent; border: none; }
.neodesk-glass.neodesk-menu button:hover { background: rgba(255, 255, 255, 0.08); }
.reduced-motion, .reduced-motion * { transition: none; animation: none; }
";

/// The stylesheet's text for `theme` and the glass `look`.
#[must_use]
pub fn css(theme: &Theme, look: &AppearanceConfig) -> String {
    let blur = u32::try_from(look.glass_blur).unwrap_or(0);
    let radius = u32::try_from(look.corner_radius).unwrap_or(0);
    format!(
        "{BASE_CSS}{}\n.neodesk-glass label.error {{ color: {}; }}\n{}",
        neodesk_css::render(theme, look.glass_opacity, blur, radius),
        neodesk_css::error_text(theme).hex(),
        neodesk_css::render_tooltip_css(theme)
    )
}

/// Add `css` to the display at `priority` (above the theme stylesheet for a surface's own rules).
#[must_use]
pub fn add_provider(css: &str, priority: u32) -> gtk::CssProvider {
    let provider = gtk::CssProvider::new();
    provider.load_from_string(css);
    if let Some(display) = gtk::gdk::Display::default() {
        gtk::style_context_add_provider_for_display(&display, &provider, priority);
    }
    provider
}

/// The display-wide provider; [`Stylesheet::set`] swaps in another theme's colours.
pub struct Stylesheet {
    provider: gtk::CssProvider,
    /// The theme shown.
    pub theme: Theme,
    /// The glass look shown.
    pub look: AppearanceConfig,
}

/// There is no display: NeoDesk's surfaces need the graphical session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoDisplay;

impl Stylesheet {
    /// Install the stylesheet for `theme` (and the glass `look`) on the default display.
    ///
    /// # Errors
    /// There is no display.
    pub fn new(theme: Theme, look: AppearanceConfig) -> Result<Self, NoDisplay> {
        let display = gtk::gdk::Display::default().ok_or(NoDisplay)?;
        // Every NeoDesk theme is light text on dark glass, so GTK's own widget styling (buttons, entries, menus)
        // must be its dark variant whatever the desktop's colour scheme is.
        let settings = gtk::Settings::for_display(&display);
        settings.set_gtk_interface_color_scheme(gtk::InterfaceColorScheme::Dark);
        // Follow live GSettings interface font/icon/rendering changes even with portals disabled (`#163`).
        neodesk_services::theming::follow_gsettings_interface(&display, true);
        // GTK fades the text caret in and out on every display frame, so a window with a focused field redraws ~55
        // times a second while nothing changes, and on glass each of those frames makes the compositor re-blur
        // everything behind the panel. The caret stays, steady.
        settings.set_gtk_cursor_blink(false);
        let provider = gtk::CssProvider::new();
        provider.load_from_string(&css(&theme, &look));
        gtk::style_context_add_provider_for_display(&display, &provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
        Ok(Self { provider, theme, look })
    }

    /// Restyle every NeoDesk surface with `theme` (and a new glass `look`, if given).
    pub fn set(&mut self, theme: Theme, look: Option<AppearanceConfig>) {
        self.theme = theme;
        if let Some(look) = look {
            self.look = look;
        }
        self.provider.load_from_string(&css(&self.theme, &self.look));
    }
}
