// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native frosted-glass Keyboard Shortcuts & Help Overlay (`neodesk shortcuts`, `Super+H` / `Super+F1`).
//!
//! Dynamically reads the user's live `$XDG_CONFIG_HOME/neodesk/shortcuts.toml` (falling back to
//! [`ShortcutSet::defaults`]) every time it opens, groups shortcuts cleanly by category, renders
//! crisp tactile keycap badges, supports instant live search filtering, and links straight to
//! Settings → Keyboard & touchpad for customization.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use gtk::prelude::*;
use neodesk_core::paths::XdgDirs;
use neodesk_core::shortcuts::{Action, Shortcut, ShortcutSet};

use crate::ui::overlay::Overlay;
use crate::ui::{a11y, style};

const NAMESPACE: &str = "neodesk-help-overlay";
const TITLE: &str = "Keyboard Shortcuts";
const WIDTH_PX: i32 = 980;
const HEIGHT_PX: i32 = 640;

const CSS: &str = "
.help-sheet { padding: 0; }
.help-header {
  padding: 16px 20px 14px 24px;
  border-bottom: 1px solid rgba(255, 255, 255, 0.09);
  background: rgba(255, 255, 255, 0.025);
}
.help-title {
  font-size: 14pt;
  font-weight: 700;
}
.help-subtitle {
  font-size: 9pt;
  opacity: 0.68;
}
.help-search {
  min-width: 240px;
  min-height: 32px;
  border-radius: 10px;
  padding: 2px 10px;
  background: rgba(255, 255, 255, 0.06);
  border: 1px solid rgba(255, 255, 255, 0.10);
  outline: none;
  box-shadow: none;
}
.help-search:focus-within {
  border-color: rgba(255, 255, 255, 0.28);
  background: rgba(255, 255, 255, 0.09);
  outline: none;
  box-shadow: none;
}
.help-close {
  min-width: 30px;
  min-height: 30px;
  padding: 4px;
  border-radius: 999px;
  background: rgba(255, 255, 255, 0.07);
  border: 1px solid rgba(255, 255, 255, 0.10);
}
.help-close:hover { background: rgba(255, 255, 255, 0.16); }
.help-scroll { margin-bottom: 6px; }
.help-scroll > scrollbar.vertical {
  margin: 6px 4px 8px 0;
  background: transparent;
}
.help-scroll > scrollbar.vertical slider {
  min-width: 5px;
  min-height: 28px;
  border-radius: 999px;
  background: rgba(255, 255, 255, 0.20);
}
.help-grid-body {
  padding: 18px 24px 22px 24px;
}
.help-cat-title {
  font-size: 8pt;
  font-weight: 700;
  letter-spacing: 1.1px;
  margin-left: 4px;
  margin-bottom: 6px;
}
.help-cat-card {
  border-radius: 14px;
  background: rgba(255, 255, 255, 0.04);
  border: 1px solid rgba(255, 255, 255, 0.09);
  padding: 4px 0;
}
.help-row {
  padding: 8px 14px;
}
.help-row-sep {
  min-height: 1px;
  background: rgba(255, 255, 255, 0.065);
  margin: 0 14px;
}
.help-action-label {
  font-size: 9.5pt;
}
.help-keycap {
  font-size: 8.5pt;
  font-weight: 600;
  padding: 3px 8px;
  border-radius: 7px;
  background: rgba(255, 255, 255, 0.10);
  border: 1px solid rgba(255, 255, 255, 0.16);
}
.help-key-plus {
  font-size: 8pt;
  opacity: 0.45;
  padding: 0 2px;
}
.help-footer {
  padding: 10px 24px 12px 24px;
  border-top: 1px solid rgba(255, 255, 255, 0.09);
  background: rgba(0, 0, 0, 0.12);
}
.help-footer-btn {
  border-radius: 9px;
  padding: 6px 14px;
  background: rgba(255, 255, 255, 0.08);
  border: 1px solid rgba(255, 255, 255, 0.12);
}
.help-footer-btn:hover { background: rgba(255, 255, 255, 0.16); }
";

/// Logical section categories displayed inside the Keyboard Shortcuts & Help Overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Category {
    /// Window focus, swapping, resizing, closing, snapping, and switching.
    Windows,
    /// Workspaces 1–9, moving windows between workspaces, and overview.
    Workspaces,
    /// Launching apps, Dock, Launcher, Terminal, File Explorer, Settings, and Help.
    Apps,
    /// Screenshots, recording, clipboard history, typing clipboard, and emoji/OSK.
    CaptureAndInput,
    /// Volume, display & keyboard brightness, and media transport keys.
    MediaAndHardware,
    /// Lock screen, Power Menu, Log Out, and touch/mouse gestures.
    SystemAndGestures,
}

impl Category {
    /// Ordered sections shown in the overlay.
    pub const ALL: [Self; 6] = [
        Self::Windows,
        Self::Workspaces,
        Self::Apps,
        Self::CaptureAndInput,
        Self::MediaAndHardware,
        Self::SystemAndGestures,
    ];

    /// Display heading for this category.
    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Windows => "Windows & Tiling",
            Self::Workspaces => "Workspaces & Monitors",
            Self::Apps => "Apps & Overlays",
            Self::CaptureAndInput => "Screenshots, Clipboard & Input",
            Self::MediaAndHardware => "Media & Hardware",
            Self::SystemAndGestures => "System & Gestures",
        }
    }
}

/// One formatted row displayed inside the Keyboard Shortcuts & Help Overlay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelpEntry {
    /// Logical category.
    pub category: Category,
    /// Human-readable description of what the shortcut does.
    pub label: String,
    /// The combinations that do it, each as its keycap badges (e.g. `["Super", "Shift", "←"]`).
    pub combinations: Vec<Vec<String>>,
}

impl HelpEntry {
    fn new(category: Category, label: &str, keycaps: &[&str]) -> Self {
        let keycaps = keycaps.iter().map(|&cap| cap.to_owned()).collect();
        Self { category, label: label.to_owned(), combinations: vec![keycaps] }
    }
}

/// Format an XKB keysym name into a crisp, human-friendly keycap glyph/label.
#[must_use]
pub fn format_keycap(raw: &str) -> String {
    match raw.to_ascii_lowercase().as_str() {
        "super_l" | "super_r" => "Tap".to_owned(),
        "space" => "Space".to_owned(),
        "return" | "enter" => "Enter".to_owned(),
        "escape" | "esc" => "Esc".to_owned(),
        "tab" => "Tab".to_owned(),
        "slash" => "/".to_owned(),
        "question" => "?".to_owned(),
        "left" => "←".to_owned(),
        "right" => "→".to_owned(),
        "up" => "↑".to_owned(),
        "down" => "↓".to_owned(),
        "print" => "PrtSc".to_owned(),
        "period" => ".".to_owned(),
        "semicolon" => ";".to_owned(),
        "xf86audioraisevolume" => "Vol +".to_owned(),
        "xf86audiolowervolume" => "Vol −".to_owned(),
        "xf86audiomute" => "Mute".to_owned(),
        "xf86monbrightnessup" => "Bright +".to_owned(),
        "xf86monbrightnessdown" => "Bright −".to_owned(),
        "xf86kbdbrightnessup" => "Kbd +".to_owned(),
        "xf86kbdbrightnessdown" => "Kbd −".to_owned(),
        "xf86audioprev" => "Prev".to_owned(),
        "xf86audioplay" => "Play".to_owned(),
        "xf86audiopause" => "Pause".to_owned(),
        "xf86audionext" => "Next".to_owned(),
        "xf86poweroff" => "Power".to_owned(),
        "xf86launcha" => "Expose".to_owned(),
        "xf86launchb" => "Launch".to_owned(),
        s if s.len() == 1 => s.to_ascii_uppercase(),
        _ => raw.to_owned(),
    }
}

/// Categorize one [`Shortcut`] from `shortcuts.toml` into its overlay section.
#[must_use]
pub fn categorize_shortcut(shortcut: &Shortcut) -> Category {
    match &shortcut.action {
        Action::CloseFocused
        | Action::CloseWindow
        | Action::MinimiseFocused
        | Action::ToggleFullscreen
        | Action::SwitchWindows { .. }
        | Action::FocusDirection(_)
        | Action::SwapDirection(_)
        | Action::ResizeDirection(_) => Category::Windows,
        Action::SwitchWorkspace(_) | Action::MoveToWorkspace(_) | Action::Scratchpad { .. } => Category::Workspaces,
        Action::LockSession | Action::ExitSession => Category::SystemAndGestures,
        Action::Command(cmd) => {
            let lower = cmd.join(" ").to_ascii_lowercase();
            if lower.contains("switcher") || lower.contains("snap") {
                Category::Windows
            } else if lower.contains("overview") {
                Category::Workspaces
            } else if lower.contains("screenshot")
                || lower.contains("clipboard")
                || lower.contains("keyboard")
                || lower.contains("emoji")
                || lower.contains("color-picker")
                || lower.contains("colour-picker")
            {
                Category::CaptureAndInput
            } else if lower.contains("osd ") {
                Category::MediaAndHardware
            } else if lower.contains("power-menu") || lower.contains("power-button") || lower.contains("game-mode") {
                Category::SystemAndGestures
            } else {
                Category::Apps
            }
        }
    }
}

/// Build the complete list of shortcuts & built-in gestures shown in the Help Overlay. Combinations that do the same
/// share one entry.
#[must_use]
pub fn build_entries(set: &ShortcutSet) -> Vec<HelpEntry> {
    let mut entries: Vec<HelpEntry> = Vec::new();
    let mut entry_of: HashMap<&Action, usize> = HashMap::new();
    let mut collapsed_ws_switch = false;
    let mut collapsed_ws_move = false;

    for s in &set.bindings {
        // Collapse the 9 numbered workspace bindings into two clean summary rows (`Super + 1–9` and `Super + Shift + 1–9`)
        // so the overlay stays scannable at a glance instead of repeating 18 identical lines.
        if let Action::SwitchWorkspace(ref ws) = s.action
            && ws.len() == 1
            && ws.bytes().all(|b| b.is_ascii_digit())
            && s.combo.modifiers == neodesk_core::shortcuts::Modifiers::SUPER
        {
            if !collapsed_ws_switch {
                collapsed_ws_switch = true;
                let label = "Switch to Workspace 1–9 (Swap on Multi-Monitor)";
                entries.push(HelpEntry::new(Category::Workspaces, label, &["Super", "1–9"]));
            }
            continue;
        }
        if let Action::MoveToWorkspace(ref ws) = s.action
            && ws.len() == 1
            && ws.bytes().all(|b| b.is_ascii_digit())
            && s.combo.modifiers == neodesk_core::shortcuts::Modifiers::SUPER_SHIFT
        {
            if !collapsed_ws_move {
                collapsed_ws_move = true;
                let label = "Move Active Window to Workspace 1–9";
                entries.push(HelpEntry::new(Category::Workspaces, label, &["Super", "Shift", "1–9"]));
            }
            continue;
        }

        let mut keycaps: Vec<String> = s.combo.modifiers.tokens().into_iter().map(str::to_owned).collect();
        let cap = format_keycap(&s.combo.key);
        if s.combo.release && cap == "Tap" {
            keycaps.push("Tap".to_owned());
        } else {
            keycaps.push(cap);
        }
        if let Some(&entry) = entry_of.get(&s.action) {
            entries[entry].combinations.push(keycaps);
        } else {
            entry_of.insert(&s.action, entries.len());
            let category = categorize_shortcut(s);
            entries.push(HelpEntry { category, label: s.label.clone(), combinations: vec![keycaps] });
        }
    }

    // Core built-in compositor interactions, top-bar smart strip controls, and gestures.
    let builtins: &[(Category, &str, &[&str])] = &[
        (Category::Windows, "Resize Adjacent Windows (Drag Shared Border)", &["Left-Drag Border"]),
        (Category::Windows, "Rearrange or Swap Adjacent Windows", &["Shift", "Left-Drag Border"]),
        (Category::Windows, "Move, Smart-Snap, or Drag-Swap Window", &["Super", "Left-Drag"]),
        (Category::Windows, "Resize Window Split", &["Super", "Right-Drag"]),
        (Category::Windows, "Snap Window to Zone 1–8", &["Super", "Alt", "S", "1–8"]),
        (Category::Windows, "Swap Active Window in Switcher", &["Alt", "Tab", "Shift+Enter"]),
        (Category::Workspaces, "Switch Workspace (Touchpad / Touch)", &["3-Finger Swipe"]),
        (Category::Apps, "Open Slide-Out Smart Widget Strip", &["Click Open Top Bar"]),
        (Category::Apps, "Flip App Menu Bar ↔ Smart Widgets", &["Hold Shift", "Slide-Out Strip"]),
        (Category::Apps, "Customize Slide-Out Widgets & Alignment", &["⚙ Gear", "Right of Strip"]),
        (Category::Apps, "Open Device Manager", &["Launcher", "Device Manager"]),
        (Category::Apps, "File Explorer Quick Look Preview", &["Space"]),
        (Category::SystemAndGestures, "Switch Virtual Terminal", &["Ctrl", "Alt", "F1–F12"]),
        (Category::SystemAndGestures, "Close Active Overlay or Dialog", &["Esc"]),
    ];
    for &(cat, label, caps) in builtins {
        entries.push(HelpEntry::new(cat, label, caps));
    }

    entries
}

/// Filter entries case-insensitively across category name, action label, and keycaps.
#[must_use]
pub fn filter_entries(entries: &[HelpEntry], query: &str) -> Vec<HelpEntry> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return entries.to_vec();
    }
    entries
        .iter()
        .filter(|e| {
            e.label.to_ascii_lowercase().contains(&q)
                || e.category.title().to_ascii_lowercase().contains(&q)
                || e.combinations.iter().flatten().any(|k| k.to_ascii_lowercase().contains(&q))
        })
        .cloned()
        .collect()
}

struct Inner {
    surface: Overlay,
    dirs: XdgDirs,
    search: gtk::SearchEntry,
    left_col: gtk::Box,
    right_col: gtk::Box,
    empty_label: gtk::Label,
    entries: RefCell<Vec<HelpEntry>>,
    _css: gtk::CssProvider,
}

/// Resident frosted-glass Keyboard Shortcuts & Help Overlay (`neodesk shortcuts`, `Super+H`).
#[derive(Clone)]
pub struct HelpOverlay {
    inner: Rc<Inner>,
}

impl HelpOverlay {
    /// Create the overlay (starts hidden until opened).
    #[must_use]
    #[allow(clippy::too_many_lines)] // declarative GTK overlay construction
    pub fn new(dirs: &XdgDirs, open_settings_keyboard: impl Fn() + 'static) -> Self {
        let surface = Overlay::new(NAMESPACE, TITLE, true);
        let css = style::add_provider(CSS, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1);

        let sheet = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(0).build();
        sheet.add_css_class("neodesk-glass");
        sheet.add_css_class("neodesk-sheet");
        sheet.add_css_class("help-sheet");
        sheet.set_overflow(gtk::Overflow::Hidden);
        sheet.set_size_request(WIDTH_PX, HEIGHT_PX);

        // Pinned header bar: icon + title/subtitle + search + [×]
        let header = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(12).hexpand(true).build();
        header.add_css_class("help-header");
        let title_box = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).hexpand(true).build();
        let heading_row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        let icon = gtk::Image::from_icon_name("preferences-desktop-keyboard-shortcuts-symbolic");
        icon.set_pixel_size(20);
        let title = gtk::Label::builder().label(TITLE).xalign(0.0).build();
        title.add_css_class("help-title");
        heading_row.append(&icon);
        heading_row.append(&title);
        let subtitle = gtk::Label::builder()
            .label("Press Super + H (or Super + F1) anytime to show or hide this guide")
            .xalign(0.0)
            .build();
        subtitle.add_css_class("help-subtitle");
        title_box.append(&heading_row);
        title_box.append(&subtitle);
        header.append(&title_box);

        let search =
            gtk::SearchEntry::builder().placeholder_text("Search shortcuts…").valign(gtk::Align::Center).build();
        search.add_css_class("help-search");
        a11y::name(&search, "Search keyboard shortcuts", None);
        surface.bind_search(&search);
        header.append(&search);

        let close = gtk::Button::builder().icon_name("window-close-symbolic").valign(gtk::Align::Center).build();
        close.add_css_class("help-close");
        a11y::name(&close, "Close keyboard shortcuts", None);
        let surf_close = surface.clone();
        close.connect_clicked(move |_| surf_close.close());
        header.append(&close);
        sheet.append(&header);

        // Independently scrolling 2-column categorized card grid
        let body = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(14).hexpand(true).build();
        body.add_css_class("help-grid-body");
        let columns =
            gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(18).homogeneous(true).build();
        let left_col = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(16).hexpand(true).build();
        let right_col = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(16).hexpand(true).build();
        columns.append(&left_col);
        columns.append(&right_col);
        let empty_label = gtk::Label::builder()
            .label("No matching shortcuts found.")
            .halign(gtk::Align::Center)
            .margin_top(36)
            .visible(false)
            .build();
        empty_label.add_css_class("help-subtitle");
        body.append(&columns);
        body.append(&empty_label);

        let scroll = gtk::ScrolledWindow::builder()
            .child(&body)
            .hexpand(true)
            .vexpand(true)
            .propagate_natural_width(false)
            .propagate_natural_height(false)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .build();
        scroll.set_overflow(gtk::Overflow::Hidden);
        scroll.add_css_class("help-scroll");
        sheet.append(&scroll);

        // Pinned footer with 1-click link into Settings → Keyboard & touchpad
        let footer = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).hexpand(true).build();
        footer.add_css_class("help-footer");
        let hint = gtk::Label::builder()
            .label("Shortcuts reflect your live shortcuts.toml configuration.")
            .xalign(0.0)
            .hexpand(true)
            .build();
        hint.add_css_class("help-subtitle");
        let customize = gtk::Button::with_label("Customize in Settings…");
        customize.add_css_class("help-footer-btn");
        let surf_custom = surface.clone();
        customize.connect_clicked(move |_| {
            surf_custom.close();
            open_settings_keyboard();
        });
        footer.append(&hint);
        footer.append(&customize);
        sheet.append(&footer);

        surface.set_child(&sheet);

        let this = Self {
            inner: Rc::new(Inner {
                surface,
                dirs: dirs.clone(),
                search: search.clone(),
                left_col,
                right_col,
                empty_label,
                entries: RefCell::new(Vec::new()),
                _css: css,
            }),
        };

        let weak = Rc::downgrade(&this.inner);
        search.connect_search_changed(move |entry| {
            if let Some(inner) = weak.upgrade() {
                Self { inner }.render_columns(&entry.text());
            }
        });
        let weak = Rc::downgrade(&this.inner);
        this.inner.surface.set_on_closed(move || {
            if let Some(inner) = weak.upgrade()
                && !inner.search.text().is_empty()
            {
                inner.search.set_text("");
            }
        });

        this
    }

    /// Underlying overlay window (for latency tracking).
    #[must_use]
    pub fn window(&self) -> &gtk::Window {
        self.inner.surface.window()
    }

    /// Toggle visibility (`neodesk shortcuts` / `Super+H`). Returns whether the overlay is now open.
    /// If already open on another monitor or workspace, moves and focuses this single instance on the active one.
    #[must_use]
    pub fn toggle(&self) -> bool {
        if self.inner.surface.is_open() && !self.inner.surface.is_open_on_other_target() {
            self.inner.surface.close();
            false
        } else {
            self.open();
            true
        }
    }

    /// Open and reload live shortcuts from disk.
    pub fn open(&self) {
        let path = ShortcutSet::path(&self.inner.dirs);
        let set = ShortcutSet::load_or_default(&path).unwrap_or_else(|_| ShortcutSet::defaults());
        *self.inner.entries.borrow_mut() = build_entries(&set);
        self.inner.search.set_text("");
        self.render_columns("");
        self.inner.surface.open();
        self.inner.search.grab_focus();
    }

    /// Close if currently visible.
    pub fn close(&self) {
        self.inner.surface.close();
    }

    fn render_columns(&self, query: &str) {
        for col in [&self.inner.left_col, &self.inner.right_col] {
            while let Some(child) = col.first_child() {
                col.remove(&child);
            }
        }
        let all = self.inner.entries.borrow();
        let filtered = filter_entries(&all, query);
        if filtered.is_empty() {
            let trimmed = query.trim();
            if trimmed.is_empty() {
                self.inner.empty_label.set_label("No matching shortcuts found.");
            } else {
                self.inner.empty_label.set_label(&format!("No results for \u{201c}{trimmed}\u{201d}"));
            }
            self.inner.empty_label.set_visible(true);
            return;
        }
        self.inner.empty_label.set_visible(false);

        let mut left_weight = 0_usize;
        let mut right_weight = 0_usize;
        for cat in Category::ALL {
            let group: Vec<&HelpEntry> = filtered.iter().filter(|e| e.category == cat).collect();
            if group.is_empty() {
                continue;
            }
            let section = build_category_section(cat.title(), &group);
            let weight = group.len() + 2;
            if left_weight <= right_weight {
                self.inner.left_col.append(&section);
                left_weight += weight;
            } else {
                self.inner.right_col.append(&section);
                right_weight += weight;
            }
        }
    }
}

/// One combination: its keycaps with a plus between them.
fn keycap_row(keycaps: &[String]) -> gtk::Box {
    let row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(2).halign(gtk::Align::End).build();
    for (idx, cap) in keycaps.iter().enumerate() {
        if idx > 0 {
            let plus = gtk::Label::new(Some("+"));
            plus.add_css_class("help-key-plus");
            row.append(&plus);
        }
        let badge = gtk::Label::new(Some(cap));
        badge.add_css_class("help-keycap");
        row.append(&badge);
    }
    row
}

fn build_category_section(title: &str, entries: &[&HelpEntry]) -> gtk::Box {
    let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let heading = gtk::Label::builder().label(title.to_uppercase()).xalign(0.0).build();
    heading.add_css_class("accent-text");
    heading.add_css_class("help-cat-title");
    holder.append(&heading);

    let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
    card.add_css_class("help-cat-card");
    card.set_overflow(gtk::Overflow::Hidden);

    for (idx, entry) in entries.iter().enumerate() {
        if idx > 0 {
            let sep = gtk::Separator::new(gtk::Orientation::Horizontal);
            sep.add_css_class("help-row-sep");
            card.append(&sep);
        }
        let row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(12).build();
        row.add_css_class("help-row");

        let label = gtk::Label::builder()
            .label(&entry.label)
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        label.add_css_class("help-action-label");
        row.append(&label);

        let combinations =
            gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(4).valign(gtk::Align::Center).build();
        for keycaps in &entry.combinations {
            combinations.append(&keycap_row(keycaps));
        }
        row.append(&combinations);
        card.append(&row);
    }

    holder.append(&card);
    holder
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_categorized_entries_from_defaults_and_collapses_workspace_numbers() {
        let entries = build_entries(&ShortcutSet::defaults());
        assert!(entries.iter().any(|e| e.category == Category::Windows && e.label.contains("Swap Active Window")));
        assert!(entries.iter().any(|e| e.category == Category::Apps && e.label.contains("Keyboard Shortcuts Help")));
        let ws_switch_count = entries.iter().filter(|e| e.label.starts_with("Switch to Workspace")).count();
        assert_eq!(ws_switch_count, 1, "workspaces 1..=9 collapse into one clean summary row");
        assert!(entries.iter().any(|e| e.combinations == [vec!["Super", "H"], vec!["Super", "F1"]]));
        let clipboard: Vec<_> = entries.iter().filter(|e| e.label == "Open Clipboard History").collect();
        assert_eq!(clipboard.len(), 1, "what does the same is one row");
        assert_eq!(clipboard[0].combinations, [vec!["Super", "Shift", "V"], vec!["Super", "V"]]);
        assert!(entries.iter().any(|e| e.category == Category::SystemAndGestures
            && e.label.contains("Game Mode")
            && e.combinations == [vec!["Super", "G"]]));
        assert!(
            entries
                .iter()
                .any(|e| e.label.contains("Flip App Menu Bar") && e.combinations[0].contains(&"Hold Shift".to_owned()))
        );
        assert!(entries.iter().any(|e| e.label.contains("Customize Slide-Out Widgets")));
        assert!(entries.iter().any(|e| e.label.contains("Device Manager")));
        assert!(entries.iter().any(|e| e.label.contains("Quick Look")));
    }

    #[test]
    fn search_filter_matches_labels_categories_and_keycaps() {
        let entries = build_entries(&ShortcutSet::defaults());
        let swap_hits = filter_entries(&entries, "swap");
        assert_ne!(swap_hits.len(), 0);
        assert!(swap_hits.iter().all(|e| e.label.to_ascii_lowercase().contains("swap")));

        let key_hits = filter_entries(&entries, "F1");
        assert!(key_hits.iter().any(|e| e.label.contains("Keyboard Shortcuts")));
        assert!(filter_entries(&entries, "shift").iter().any(|e| e.label.contains("Smart Widgets")));
        assert!(filter_entries(&entries, "game mode").iter().any(|e| e.combinations == [vec!["Super", "G"]]));
        assert_eq!(filter_entries(&entries, "zzz_no_such_shortcut").len(), 0);
    }
}
