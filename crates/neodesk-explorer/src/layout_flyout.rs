// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The Layout button's flyout (TB-06), after Files' `Toolbar.xaml` (`LayoutFlyout`): "Layout" over a row of the
//! layouts as toggle buttons (76 by 72, a 28 px icon over the name), a divider, "Size" over the shown layout's size
//! slider with its size icons below (the icon of the size chosen filled), a divider, and the toggles. File Explorer
//! has the Details and Grid layouts (List, Cards, Columns and Adaptive are optional rows, VIEW-03/04/06/07, not
//! built), so the row has those two. The slider moves in steps (`SnapsTo="Ticks"`), says the size's name as its
//! tooltip (`ThumbToolTipValueConverter`), and sets the size every window shows (`win.details-size`,
//! `win.grid-size`).

use gtk::glib;
use gtk::prelude::*;

use crate::icons;
use crate::menu_popover::MenuPopover;
use crate::strings;
use crate::views::{DETAILS_SIZES, GRID_WIDTHS};
use neodesk_explorer_core::motion;

/// `Local.RadioToggleButtonStyle`: 76 by 72.
const LAYOUT_BUTTON: (i32, i32) = (76, 72);
/// The layout and size icons' size (`IconLayout.*.28`, `IconSize.*.28`).
const ICON: i32 = 28;
/// The flyout's `StackPanel Spacing="12"`, the layouts' `Spacing="8"`, a button's `Spacing="4"`.
const SPACING: i32 = 12;
const LAYOUTS_SPACING: i32 = 8;
const BUTTON_SPACING: i32 = 4;
/// Files' row holds five layouts (Details, List, Cards, Grid, Columns); the flyout is as wide as that row, so the
/// sizes' slider and icons have Files' room.
const FILES_LAYOUTS: i32 = 5;
/// The toggles' `RowSpacing="4"`.
const TOGGLE_ROW_SPACING: i32 = 4;

/// The Details sizes' names (`LocalizedEnumDescriptionFactory`) and icons, smallest first.
const DETAILS_NAMES: [(&str, &str); 5] = [
    (strings::SIZE_COMPACT, "IconSize.Compact.28"),
    (strings::SIZE_SMALL, "IconSize.Small.28"),
    (strings::SIZE_MEDIUM, "IconSize.Medium.28"),
    (strings::SIZE_LARGE, "IconSize.Large.28"),
    (strings::SIZE_EXTRA_LARGE, "IconSize.ExtraLarge.28"),
];
/// The Grid sizes with a name and an icon (the others' names are not in Files' English table): their places.
const GRID_NAMED: [(usize, &str, &str); 4] = [
    (0, strings::SIZE_SMALL, "IconSize.Small.28"),
    (1, strings::SIZE_MEDIUM, "IconSize.Medium.28"),
    (7, strings::SIZE_LARGE, "IconSize.Large.28"),
    (11, strings::SIZE_EXTRA_LARGE, "IconSize.ExtraLarge.28"),
];

/// A layout's slider and its icons.
struct Sizes {
    panel: gtk::Box,
    slider: gtk::Scale,
    /// Each icon with the size it is the icon of and its key.
    icons: Vec<(gtk::Image, usize, &'static str)>,
    names: Vec<&'static str>,
}

/// The flyout and what it shows that follows the window.
pub struct LayoutFlyout {
    /// The popover.
    pub popover: gtk::Popover,
    details: Sizes,
    grid: Sizes,
}

/// A size icon: filled when its size is the one chosen (`ThemedIcon.IsFilled`), in its layers otherwise.
fn size_icon(key: &str, filled: bool) -> String {
    if filled {
        format!("explorer-{}-filled-symbolic", key.replace('.', "-").to_lowercase())
    } else {
        icons::layered(key)
    }
}

/// A layout's toggle button (`RadioButton` with `Local.RadioToggleButtonStyle`), running `win.layout::<target>`.
fn layout_button(key: &str, label: &str, target: &str, tooltip: &str) -> gtk::ToggleButton {
    let content = gtk::Box::new(gtk::Orientation::Vertical, BUTTON_SPACING);
    content.set_valign(gtk::Align::Center);
    let image = gtk::Image::from_icon_name(&icons::layered(key));
    image.set_pixel_size(ICON);
    let text = gtk::Label::new(Some(label));
    text.set_ellipsize(gtk::pango::EllipsizeMode::End);
    text.add_css_class("explorer-layout-name");
    content.append(&image);
    content.append(&text);
    let button = gtk::ToggleButton::builder().child(&content).tooltip_text(tooltip).build();
    button.set_size_request(LAYOUT_BUTTON.0, LAYOUT_BUTTON.1);
    button.add_css_class("explorer-layout-button");
    button.update_property(&[gtk::accessible::Property::Label(label)]);
    button.set_action_name(Some("win.layout"));
    button.set_action_target_value(Some(&target.to_variant()));
    button
}

/// A slider of `count` sizes, setting `action`, with the icons `named` (size, name, icon key) below it at their
/// sizes' places (`Grid` columns of the icons' width between star columns).
fn sizes(count: usize, action: &'static str, named: &[(usize, &'static str, &'static str)]) -> Sizes {
    let panel = gtk::Box::new(gtk::Orientation::Vertical, BUTTON_SPACING);
    #[allow(clippy::cast_precision_loss)] // a dozen sizes
    let top = (count - 1) as f64;
    let slider = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, top, 1.0);
    slider.set_draw_value(false);
    slider.set_round_digits(0);
    for mark in 0..count {
        #[allow(clippy::cast_precision_loss)] // a dozen sizes
        slider.add_mark(mark as f64, gtk::PositionType::Bottom, None);
    }
    slider.add_css_class("explorer-size-slider");
    slider.update_property(&[gtk::accessible::Property::Label(strings::SIZE)]);
    let mut said = vec![""; count];
    for (size, name, _) in named {
        said[*size] = name;
    }
    let shown_names = said.clone();
    slider.connect_value_changed(move |slider| {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // a step of the slider
        let size = slider.value().round().max(0.0) as usize;
        slider.set_tooltip_text(shown_names.get(size).copied().filter(|n| !n.is_empty()));
        if slider.is_mapped() {
            let value = i32::try_from(size).unwrap_or(0).to_variant();
            let _ = slider.activate_action(action, Some(&value)); // the window has the action while it is shown
        }
    });
    let row = gtk::Grid::new();
    row.add_css_class("explorer-size-icons");
    let mut shown = Vec::new();
    for column in 0..count {
        let place = i32::try_from(column * 2).unwrap_or(0);
        if let Some((size, _, key)) = named.iter().find(|(size, _, _)| *size == column) {
            let image = gtk::Image::from_icon_name(&size_icon(key, false));
            image.set_pixel_size(ICON);
            row.attach(&image, place, 0, 1, 1);
            shown.push((image, *size, *key));
        } else {
            let space = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            space.set_size_request(ICON, ICON);
            row.attach(&space, place, 0, 1, 1);
        }
        if column + 1 < count {
            let star = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            star.set_hexpand(true);
            row.attach(&star, place + 1, 0, 1, 1);
        }
    }
    panel.append(&slider);
    panel.append(&row);
    Sizes { panel, slider, icons: shown, names: said }
}

/// A divider across the flyout (`Border Margin="-20,0"`).
fn divider() -> gtk::Separator {
    let line = gtk::Separator::new(gtk::Orientation::Horizontal);
    line.add_css_class("explorer-layout-divider");
    line
}

/// A toggle's row: its name and a switch running `action` (`ToggleSwitch`, `MinWidth="68"`).
fn toggle(grid: &gtk::Grid, row: i32, label: &str, action: &str) {
    let name = gtk::Label::new(Some(label));
    name.set_xalign(0.0);
    name.set_hexpand(true);
    let switch = gtk::Switch::builder().action_name(action).halign(gtk::Align::End).valign(gtk::Align::Center).build();
    switch.update_property(&[gtk::accessible::Property::Label(label)]);
    switch.add_css_class("explorer-layout-switch");
    grid.attach(&name, 0, row, 1, 1);
    grid.attach(&switch, 1, row, 1, 1);
}

impl LayoutFlyout {
    /// The flyout, with `keys` saying a command's keys (Files' tooltip: `LabelWithHotKey`).
    #[must_use]
    pub fn new(keys: fn(&str, Option<&glib::Variant>) -> Option<String>) -> Self {
        let content = gtk::Box::new(gtk::Orientation::Vertical, SPACING);
        content.add_css_class("explorer-layout-flyout");
        let heading = |text: &str| {
            let label = gtk::Label::new(Some(text));
            label.set_xalign(0.0);
            label.add_css_class("explorer-layout-heading");
            label
        };
        content.append(&heading(strings::LAYOUT));
        let layouts = gtk::Box::new(gtk::Orientation::Horizontal, LAYOUTS_SPACING);
        layouts.set_size_request(FILES_LAYOUTS * LAYOUT_BUTTON.0 + (FILES_LAYOUTS - 1) * LAYOUTS_SPACING, -1);
        // a windowed Flyout (`ShouldConstrainToRootBounds="False"`): its PopupThemeTransition (motion::POPUP)
        let popover: gtk::Popover = MenuPopover::new(Some(motion::POPUP)).upcast();
        popover.set_child(Some(&content));
        popover.set_has_arrow(false);
        for (key, label, target) in
            [("IconLayout.Details.28", strings::DETAILS, "details"), ("IconLayout.Grid.28", strings::GRID, "grid")]
        {
            let shown_keys = keys("win.layout", Some(&target.to_variant()));
            let tooltip = shown_keys.map_or_else(|| label.to_owned(), |k| format!("{label} ({k})"));
            let button = layout_button(key, label, target, &tooltip);
            let closing = popover.downgrade();
            button.connect_clicked(move |_| {
                if let Some(popover) = closing.upgrade() {
                    popover.popdown(); // LayoutButton_Click: LayoutFlyout.Hide()
                }
            });
            layouts.append(&button);
        }
        content.append(&layouts);
        content.append(&divider());
        content.append(&heading(strings::SIZE));
        let details_named: Vec<(usize, &str, &str)> =
            DETAILS_NAMES.iter().enumerate().map(|(size, (name, key))| (size, *name, *key)).collect();
        let details = sizes(DETAILS_SIZES.len(), "win.details-size", &details_named);
        let grid = sizes(GRID_WIDTHS.len(), "win.grid-size", &GRID_NAMED);
        content.append(&details.panel);
        content.append(&grid.panel);
        content.append(&divider());
        let toggles = gtk::Grid::builder().row_spacing(TOGGLE_ROW_SPACING).build();
        toggle(&toggles, 0, strings::HIDDEN_ITEMS, "win.show-hidden");
        toggle(&toggles, 1, strings::FILE_EXTENSIONS, "win.show-file-extensions");
        content.append(&toggles);
        popover.add_css_class("explorer-layout-popover");
        Self { popover, details, grid }
    }

    /// Show the slider of the layout shown, at the sizes chosen (`Visibility="{x:Bind ViewModel.IsDetailsLayout}"`).
    pub fn show(&self, grid_shown: bool, details_size: usize, grid_size: usize) {
        self.details.panel.set_visible(!grid_shown);
        self.grid.panel.set_visible(grid_shown);
        for (sizes, size) in [(&self.details, details_size), (&self.grid, grid_size)] {
            #[allow(clippy::cast_precision_loss)] // a dozen sizes
            let value = size as f64;
            if (sizes.slider.value() - value).abs() > f64::EPSILON {
                sizes.slider.set_value(value);
            }
            sizes.slider.set_tooltip_text(sizes.names.get(size).copied().filter(|n| !n.is_empty()));
            for (image, of, key) in &sizes.icons {
                image.set_icon_name(Some(&size_icon(key, *of == size)));
            }
        }
    }
}
