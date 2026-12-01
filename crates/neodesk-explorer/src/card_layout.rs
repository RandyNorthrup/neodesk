// SPDX-License-Identifier: MIT
// Copyright (c) .NET Foundation and Contributors
// Copyright (c) 2026 Randy Northrup
//
// Translated from CommunityToolkit/Windows a784bad: components/SettingsControls/src/SettingsCard/SettingsCard.xaml (MIT)

//! A Settings card's layout (the Toolkit's `SettingsCard`, which Files' Settings pages are made of): the icon, the
//! header text and the control side by side; on a card narrower than `SettingsCardWrapThreshold` the control goes
//! below the header text (`RightWrapped`), and narrower than `SettingsCardWrapNoIconThreshold` the icon goes too
//! (`RightWrappedNoIcon`). The card is measured as narrow as its wrapped shape allows and takes its shape from the
//! width it is given, as `WinUI`'s `ControlSizeTrigger` does, so a narrow window never has to fit the wide shape.
//!
//! The page itself ([`PageLayout`]) gives its sidebar 240 (Properties' window: 200) or 56 by its own width in the
//! same way, and [`follow_compact`] tells the page when its sidebar is compact.
//!
//! Children are told apart by their style class: [`ICON`], [`TEXT`], [`CHEVRON`] (an expander header's); any other
//! is the control.

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{glib, graphene, gsk};

/// `SettingsCardWrapThreshold`.
pub const WRAP_BELOW: i32 = 476;
/// `SettingsCardWrapNoIconThreshold`.
pub const NO_ICON_BELOW: i32 = 286;
/// `SettingsCardVerticalHeaderContentSpacing`: between the header text and a control below it.
const BELOW_SPACING: i32 = 8;
/// `HeaderPanel`'s Margin 0,0,24,0 beside the control (0 once wrapped).
const BESIDE_SPACING: i32 = 24;

/// The icon's style class.
pub const ICON: &str = "explorer-settings-card-icon";
/// The header text's style class.
pub const TEXT: &str = "explorer-settings-card-text";
/// An expander header's chevron's style class.
pub const CHEVRON: &str = "explorer-settings-chevron";

/// How a card lays out its control, by its width (the card's whole width, as `PART_RootGrid`'s).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    /// Beside the header text.
    Beside,
    /// Below the header text (`RightWrapped`).
    Below,
    /// Below the header text, and no icon (`RightWrappedNoIcon`).
    BelowNoIcon,
}

impl Shape {
    /// The shape of a card `width` wide.
    #[must_use]
    pub const fn of(width: i32) -> Self {
        if width < NO_ICON_BELOW {
            Self::BelowNoIcon
        } else if width < WRAP_BELOW {
            Self::Below
        } else {
            Self::Beside
        }
    }
}

/// A card's children, by part.
#[derive(Default)]
struct Parts {
    icon: Option<gtk::Widget>,
    text: Option<gtk::Widget>,
    control: Option<gtk::Widget>,
    chevron: Option<gtk::Widget>,
}

fn parts(card: &gtk::Widget) -> Parts {
    let mut found = Parts::default();
    for child in std::iter::successors(card.first_child(), gtk::Widget::next_sibling) {
        if !child.is_visible() {
            continue;
        }
        if child.has_css_class(ICON) {
            found.icon = Some(child);
        } else if child.has_css_class(TEXT) {
            found.text = Some(child);
        } else if child.has_css_class(CHEVRON) {
            found.chevron = Some(child);
        } else {
            found.control = Some(child);
        }
    }
    found
}

/// The card's border and padding, left and right: what its whole width has beyond the width given to its layout.
fn sides(card: &gtk::Widget) -> i32 {
    #[allow(deprecated)] // GTK 4 has no other way to read a widget's own CSS box; the style context still gives it
    let (padding, border) = {
        let style = card.style_context();
        (style.padding(), style.border())
    };
    i32::from(padding.left() + padding.right() + border.left() + border.right())
}

/// (minimum, natural) of `child` along `orientation` for `for_size`, or zeros without it.
fn size(child: Option<&gtk::Widget>, orientation: gtk::Orientation, for_size: i32) -> (i32, i32) {
    child.map_or((0, 0), |c| {
        let (min, nat, _, _) = c.measure(orientation, for_size);
        (min, nat)
    })
}

/// Where each part goes in a card's content box `width` wide, and its height.
struct Placed {
    shape: Shape,
    icon: i32,
    chevron: i32,
    text_width: i32,
    control_width: i32,
    height: i32,
}

fn place(found: &Parts, shape: Shape, width: i32) -> Placed {
    let horizontal = gtk::Orientation::Horizontal;
    let vertical = gtk::Orientation::Vertical;
    let icon = if shape == Shape::BelowNoIcon { 0 } else { size(found.icon.as_ref(), horizontal, -1).1 };
    let chevron = size(found.chevron.as_ref(), horizontal, -1).1;
    let (control_min, control_nat) = size(found.control.as_ref(), horizontal, -1);
    let icon_height = if shape == Shape::BelowNoIcon { 0 } else { size(found.icon.as_ref(), vertical, -1).1 };
    let chevron_height = size(found.chevron.as_ref(), vertical, -1).1;
    if shape == Shape::Beside {
        let gap = if found.control.is_some() { BESIDE_SPACING } else { 0 };
        let (text_min, _) = size(found.text.as_ref(), horizontal, -1);
        let text_width = (width - icon - chevron - control_nat - gap).max(text_min);
        let control_width =
            (width - icon - chevron - gap - text_width).clamp(control_min, control_nat.max(control_min));
        let text_height = size(found.text.as_ref(), vertical, text_width).1;
        let control_height = size(found.control.as_ref(), vertical, control_width).1;
        let height = icon_height.max(text_height).max(control_height).max(chevron_height);
        return Placed { shape, icon, chevron, text_width, control_width, height };
    }
    let text_width = (width - icon - chevron).max(0);
    let control_width = control_nat.min(text_width).max(control_min);
    let text_height = size(found.text.as_ref(), vertical, text_width).1;
    let control_height = size(found.control.as_ref(), vertical, control_width).1;
    let column = text_height + if found.control.is_some() { BELOW_SPACING + control_height } else { 0 };
    let height = icon_height.max(column).max(chevron_height);
    Placed { shape, icon, chevron, text_width, control_width, height }
}

fn allocate_at(child: &gtk::Widget, x: i32, y: i32, width: i32, height: i32) {
    #[allow(clippy::cast_precision_loss)] // widget coordinates are small
    let at = gsk::Transform::new().translate(&graphene::Point::new(x as f32, y as f32));
    child.allocate(width, height, -1, Some(at));
}

mod imp {
    use gtk::prelude::*;
    use gtk::subclass::prelude::*;

    use super::{BELOW_SPACING, BESIDE_SPACING, Shape, allocate_at, glib, parts, place, sides, size};

    #[derive(Default)]
    pub struct CardLayout;

    #[glib::object_subclass]
    impl ObjectSubclass for CardLayout {
        const NAME: &'static str = "ExplorerCardLayout";
        type Type = super::CardLayout;
        type ParentType = gtk::LayoutManager;
    }

    impl ObjectImpl for CardLayout {}

    impl LayoutManagerImpl for CardLayout {
        fn request_mode(&self, _widget: &gtk::Widget) -> gtk::SizeRequestMode {
            gtk::SizeRequestMode::HeightForWidth
        }

        fn measure(&self, widget: &gtk::Widget, orientation: gtk::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            let found = parts(widget);
            if orientation == gtk::Orientation::Horizontal {
                let h = gtk::Orientation::Horizontal;
                // as narrow as RightWrappedNoIcon allows; as wide as all side by side
                let min = size(found.text.as_ref(), h, -1).0.max(size(found.control.as_ref(), h, -1).0)
                    + size(found.chevron.as_ref(), h, -1).0;
                let gap = if found.control.is_some() { BESIDE_SPACING } else { 0 };
                let nat = size(found.icon.as_ref(), h, -1).1
                    + size(found.text.as_ref(), h, -1).1
                    + gap
                    + size(found.control.as_ref(), h, -1).1
                    + size(found.chevron.as_ref(), h, -1).1;
                return (min, nat.max(min), -1, -1);
            }
            let width = if for_size < 0 { self.measure(widget, gtk::Orientation::Horizontal, -1).1 } else { for_size };
            let height = place(&found, Shape::of(width + sides(widget)), width).height;
            (height, height, -1, -1)
        }

        fn allocate(&self, widget: &gtk::Widget, width: i32, height: i32, _baseline: i32) {
            let found = parts(widget);
            let placed = place(&found, Shape::of(width + sides(widget)), width);
            if let Some(icon) = &found.icon {
                icon.set_child_visible(placed.shape != Shape::BelowNoIcon);
                if placed.shape != Shape::BelowNoIcon {
                    let icon_height = icon.measure(gtk::Orientation::Vertical, placed.icon).1;
                    allocate_at(icon, 0, (height - icon_height) / 2, placed.icon, icon_height);
                }
            }
            let text_height =
                found.text.as_ref().map_or(0, |t| t.measure(gtk::Orientation::Vertical, placed.text_width).1);
            let control_height =
                found.control.as_ref().map_or(0, |c| c.measure(gtk::Orientation::Vertical, placed.control_width).1);
            if placed.shape == Shape::Beside {
                if let Some(text) = &found.text {
                    allocate_at(text, placed.icon, (height - text_height) / 2, placed.text_width, text_height);
                }
                if let Some(control) = &found.control {
                    let x = width - placed.chevron - placed.control_width;
                    allocate_at(control, x, (height - control_height) / 2, placed.control_width, control_height);
                }
            } else {
                let column = text_height + if found.control.is_some() { BELOW_SPACING + control_height } else { 0 };
                let top = (height - column) / 2;
                if let Some(text) = &found.text {
                    allocate_at(text, placed.icon, top, placed.text_width, text_height);
                }
                if let Some(control) = &found.control {
                    let y = top + text_height + BELOW_SPACING;
                    allocate_at(control, placed.icon, y, placed.control_width, control_height);
                }
            }
            if let Some(chevron) = &found.chevron {
                let chevron_height = chevron.measure(gtk::Orientation::Vertical, placed.chevron).1;
                allocate_at(
                    chevron,
                    width - placed.chevron,
                    (height - chevron_height) / 2,
                    placed.chevron,
                    chevron_height,
                );
            }
        }
    }
}

/// `SettingsPage.xaml.cs`'s `UpdateSidebarVisualState`: the sidebar is expanded from this page width.
pub const EXPANDED_FROM: i32 = 600;
/// Settings' sidebar's width expanded (`OpenPaneLength` 240) and any sidebar's compact
/// (`SidebarCompactOpenPaneLength` 56).
const PANE_EXPANDED: i32 = 240;
const PANE_COMPACT: i32 = 56;

/// The sidebar's width on a page `width` wide (unknown: -1) when it is `expanded` wide expanded, never below what it
/// needs: its names are hidden only once the page has seen its width ([`follow_compact`]), a moment after it narrows.
fn pane_width(pane: Option<&gtk::Widget>, width: i32, expanded: i32) -> i32 {
    let wanted = if width >= EXPANDED_FROM { expanded } else { PANE_COMPACT };
    wanted.max(size(pane, gtk::Orientation::Horizontal, -1).0)
}

/// Tell `compact` whether the sidebar of the page in `overlay` is compact (the page narrower than [`EXPANDED_FROM`]:
/// `UpdateSidebarVisualState`, Properties' `UpdatePageLayout`), each time the page's width changes.
pub fn follow_compact(overlay: &gtk::Overlay, compact: impl Fn(bool) + 'static) {
    let compact = std::rc::Rc::new(compact);
    let sizer = gtk::DrawingArea::builder().can_target(false).accessible_role(gtk::AccessibleRole::None).build();
    sizer.connect_resize(move |_, width, _| {
        let compact = std::rc::Rc::clone(&compact);
        // not while GTK allocates: hiding the names asks for a new layout
        glib::idle_add_local_full(glib::Priority::HIGH, move || {
            compact(width < EXPANDED_FROM);
            glib::ControlFlow::Break
        });
    });
    overlay.add_overlay(&sizer); // as wide as the page
}

mod page_imp {
    use std::cell::Cell;

    use gtk::prelude::*;
    use gtk::subclass::prelude::*;

    use super::{PANE_COMPACT, PANE_EXPANDED, allocate_at, glib, pane_width, size};

    /// A page's layout with a `SidebarView`: its sidebar (the first child) `expanded` wide on a page of 600 and more,
    /// else 56, and its content (the second) the rest; measured as narrow as the compact sidebar allows.
    pub struct PageLayout {
        pub(super) expanded: Cell<i32>,
    }

    impl Default for PageLayout {
        fn default() -> Self {
            Self { expanded: Cell::new(PANE_EXPANDED) }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for PageLayout {
        const NAME: &'static str = "ExplorerSettingsPageLayout";
        type Type = super::PageLayout;
        type ParentType = gtk::LayoutManager;
    }

    impl ObjectImpl for PageLayout {}

    impl LayoutManagerImpl for PageLayout {
        fn request_mode(&self, _widget: &gtk::Widget) -> gtk::SizeRequestMode {
            gtk::SizeRequestMode::HeightForWidth
        }

        fn measure(&self, widget: &gtk::Widget, orientation: gtk::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            let pane = widget.first_child();
            let content = pane.as_ref().and_then(gtk::Widget::next_sibling);
            if orientation == gtk::Orientation::Horizontal {
                let (min, nat) = size(content.as_ref(), orientation, -1);
                let pane = size(pane.as_ref(), orientation, -1).0;
                return (PANE_COMPACT.max(pane) + min, self.expanded.get().max(pane) + nat, -1, -1);
            }
            let pane_width = pane_width(pane.as_ref(), for_size, self.expanded.get());
            let rest = if for_size < 0 { -1 } else { (for_size - pane_width).max(0) };
            let (pane_min, pane_nat) = size(pane.as_ref(), orientation, -1);
            let (min, nat) = size(content.as_ref(), orientation, rest);
            (pane_min.max(min), pane_nat.max(nat), -1, -1)
        }

        fn allocate(&self, widget: &gtk::Widget, width: i32, height: i32, _baseline: i32) {
            let pane = widget.first_child();
            let pane_width = pane_width(pane.as_ref(), width, self.expanded.get());
            if let Some(pane) = &pane {
                allocate_at(pane, 0, 0, pane_width, height);
            }
            if let Some(content) = pane.as_ref().and_then(gtk::Widget::next_sibling) {
                allocate_at(&content, pane_width, 0, (width - pane_width).max(0), height);
            }
        }
    }
}

glib::wrapper! {
    /// A page's layout with a `SidebarView`: sidebar and content.
    pub struct PageLayout(ObjectSubclass<page_imp::PageLayout>) @extends gtk::LayoutManager;
}

impl PageLayout {
    /// The Settings page's layout (its sidebar 240 wide expanded).
    #[must_use]
    pub fn new() -> Self {
        glib::Object::new()
    }

    /// A page layout whose sidebar is `expanded` wide expanded (its `OpenPaneLength`).
    #[must_use]
    pub fn with_pane(expanded: i32) -> Self {
        let layout = Self::new();
        layout.imp().expanded.set(expanded);
        layout
    }
}

impl Default for PageLayout {
    fn default() -> Self {
        Self::new()
    }
}

glib::wrapper! {
    /// A Settings card's layout.
    pub struct CardLayout(ObjectSubclass<imp::CardLayout>) @extends gtk::LayoutManager;
}

impl CardLayout {
    /// A new card layout.
    #[must_use]
    pub fn new() -> Self {
        glib::Object::new()
    }
}

impl Default for CardLayout {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::Shape;

    #[test]
    fn a_card_wraps_below_476_and_drops_its_icon_below_286() {
        assert_eq!(Shape::of(476), Shape::Beside);
        assert_eq!(Shape::of(475), Shape::Below);
        assert_eq!(Shape::of(286), Shape::Below);
        assert_eq!(Shape::of(285), Shape::BelowNoIcon);
    }
}
