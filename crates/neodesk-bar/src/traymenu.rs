// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The tray's menus, drawn as Waybar's were: GTK 3 menus (libdbusmenu-gtk3) in the owner's RoseGold GTK 3 theme
//! (`neodesk.bar.traymenu`).
//!
//! GTK 4 has no menu that looks like that, so this is GTK 3's `GtkMenu` rebuilt from GTK 4 widgets with the same CSS
//! nodes (menu, menuitem, check, radio, arrow, accelerator, separator).
//!
//! Look: #1a1013 with #e0bfb8 text, 5 px corners and GTK 3's popup frame; the item under the pointer
//! rgba(183, 110, 121, 0.45) with white text; disabled items at 40 % and accelerators at 50 %; 1 px separators of
//! rgba(183, 110, 121, 0.25) across the whole menu.
//!
//! Layout (`GtkMenu`'s): items are 26 px tall (16 px content, 5 px above and below) with 12 px at the sides; every item
//! is indented by the toggle space (a 14 px check or radio mark and 7 px), and the menu reserves that space again on
//! the right; an icon is 16 px with 5 px before its label; a submenu arrow is 16 px, 10 px after the label, at the
//! right end; accelerators are right-aligned, 3 px from it. A menu is as wide as its widest item (at least 40 px of
//! content), plus both toggle spaces, plus the widest accelerator; menus have 4 px above and below their items.
//!
//! Placement (`gtk_menu_popup_at_pointer`): the menu's top-left corner is just right of and below the pointer, flipped
//! to its top-right corner when the menu would leave the screen. A submenu opens beside its item, its first item level
//! with it.
//!
//! Behaviour (`GtkMenuShell`'s): the item under the pointer is selected (a disabled item or a separator selects
//! nothing), and its submenu opens after GTK 3's 225 ms; the arrow keys move the selection (wrapping) and open (Right)
//! or close (Left) submenus; Enter or Space or a click chooses an item and closes every level; Esc or a click outside
//! closes the menu.

use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::time::Duration;

use gtk4::prelude::*;
use gtk4::subclass::prelude::*;
use gtk4::{gdk, glib, graphene, gsk};

use crate::label::{AcceleratorLabel, BarLabel};
use crate::theming;

/// The tray menus' CSS class.
pub const CSS_CLASS: &str = "neodesk-tray-menu";
/// Above and below the items; a submenu is raised by it so its first item is level with its item.
pub const MENU_PADDING_PX: i32 = 4;
/// GTK 3 Adwaita: `menu menuitem { min-width: 40px }`.
const MIN_CONTENT_PX: i32 = 40;
/// `GTK_ICON_SIZE_MENU`.
const ICON_PX: i32 = 16;
/// GTK 3's gtk-menu-popup-delay.
pub const SUBMENU_DELAY: Duration = Duration::from_millis(225);
/// GtkMenu's horizontal-offset: a submenu overlaps its menu by 2 px.
const SUBMENU_OFFSET_PX: i32 = -2;
/// GTK 3 Adwaita: `menu menuitem arrow:dir(ltr)`.
const ARROW_ICON: &str = "pan-end-symbolic";
/// The size GTK 3 Adwaita's check, bullet and dash assets are drawn in.
const MARK_PX: f32 = 14.0;
/// GTK 3 Adwaita's assets/check-symbolic.svg, moved to (0, 0).
const CHECK_MARK: &str =
    "M 12.00189 2.50586 l -5.80273 5.01562 -2.59375 -2.56054 -2.10742 2.13476 4.5664 4.50977 7.89844 -6.83008 z";
/// GTK 3 Adwaita's assets/bullet-symbolic.svg.
const RADIO_MARK: &str = "M 7 2.99995 c -2.20743 0 -4.00005 1.79261 -4.00005 4.00005 0 2.20743 1.79262 4.00005 4.00005 4.00005 2.20743 0 4.00005 -1.79262 4.00005 -4.00005 0 -2.20744 -1.79262 -4.00005 -4.00005 -4.00005 z";
/// GTK 3 Adwaita's assets/dash-symbolic.svg.
const MIXED_MARK: &str = "M 4.00006 5 l 5.99999 0 c 1.108 0 2 0.892 2 2 0 1.108 -0.892 2 -2 2 l -5.99999 0 c -1.108 0 -2 -0.892 -2 -2 0 -1.108 0.892 -2 2 -2 z";
const CSS: &str = "
popover.neodesk-tray-menu { background: none; border: none; box-shadow: none; padding: 0; margin: 0;
  font-family: \"DejaVu Sans\"; font-size: 12px; color: #e0bfb8; }
popover.neodesk-tray-menu > contents { background-color: #1a1013; color: #e0bfb8; border: none; border-radius: 5px;
  padding: 4px 0; margin: 0; min-width: 0; min-height: 0;
  box-shadow: 0 1px 2px rgba(0, 0, 0, 0.2), 0 0 0 1px rgba(0, 0, 0, 0.65); }
popover.neodesk-tray-menu menuitem { min-height: 16px; padding: 5px 12px; color: #e0bfb8; }
popover.neodesk-tray-menu menuitem:selected { background-color: rgba(183, 110, 121, 0.45); color: #ffffff; }
popover.neodesk-tray-menu menuitem:disabled { color: rgba(224, 191, 184, 0.40); }
popover.neodesk-tray-menu menuitem label { color: inherit; }
popover.neodesk-tray-menu menuitem check, popover.neodesk-tray-menu menuitem radio { min-width: 14px; min-height: 14px;
  margin: 0 7px 0 0; padding: 0; border: none; border-radius: 0; background: none; box-shadow: none; outline: none;
  color: inherit; }
popover.neodesk-tray-menu menuitem image { margin-right: 5px; }
popover.neodesk-tray-menu menuitem arrow { min-width: 16px; min-height: 16px; margin-left: 10px; }
popover.neodesk-tray-menu menuitem accelerator { color: rgba(224, 191, 184, 0.5); margin: 0 3px 0 0; }
popover.neodesk-tray-menu separator { min-height: 1px; margin: 0; background-color: rgba(183, 110, 121, 0.25); }
button.tray-overflow-btn { background: transparent; border: none; box-shadow: none; outline: none;
  color: #2b1a1e; border-radius: 6px; min-width: 20px; min-height: 20px; padding: 1px 4px; margin: 0 2px 0 0; }
button.tray-overflow-btn:hover, button.tray-overflow-btn.open { background: rgba(43, 26, 30, 0.28); color: #ffffff; }
button.tray-overflow-btn image { color: inherit; }
popover.neodesk-tray-overflow { background: none; border: none; box-shadow: none; padding: 0; margin: 0; }
popover.neodesk-tray-overflow > contents {
  background: linear-gradient(170deg, rgba(74, 44, 51, 0.95) 0%, rgba(20, 12, 14, 0.96) 50%, rgba(13, 8, 9, 0.98) 100%);
  border: 1px solid rgba(224, 191, 184, 0.34); border-radius: 12px; padding: 10px 12px; color: #e0bfb8;
  box-shadow: 0 16px 40px rgba(0, 0, 0, 0.55), inset 0 1px rgba(255, 255, 255, 0.10); }
popover.neodesk-tray-overflow .tray-overflow-section {
  font-family: \"DejaVu Sans\"; font-size: 10px; font-weight: bold; letter-spacing: 0.5px;
  color: rgba(224, 191, 184, 0.68); margin: 4px 2px 4px 2px; }
popover.neodesk-tray-overflow .tray-overflow-row { border-radius: 8px; padding: 5px 6px; min-width: 260px; }
popover.neodesk-tray-overflow .tray-overflow-row:hover { background: rgba(183, 110, 121, 0.26); }
popover.neodesk-tray-overflow .tray-overflow-title { font-family: \"DejaVu Sans\"; font-size: 12px; color: #f0d4cf; }
popover.neodesk-tray-overflow .tray-overflow-detail { font-family: \"DejaVu Sans\"; font-size: 10px; color: rgba(224, 191, 184, 0.68); }
popover.neodesk-tray-overflow button.tray-pin-btn {
  background: rgba(224, 191, 184, 0.08); border: 1px solid rgba(224, 191, 184, 0.22); border-radius: 6px;
  color: #e0bfb8; padding: 2px 8px; min-height: 22px; font-family: \"DejaVu Sans\"; font-size: 10px;
  box-shadow: none; outline: none; }
popover.neodesk-tray-overflow button.tray-pin-btn.pinned {
  background: rgba(183, 110, 121, 0.30); border-color: rgba(224, 191, 184, 0.42); color: #ffffff; }
popover.neodesk-tray-overflow button.tray-pin-btn:hover { background: rgba(183, 110, 121, 0.48); color: #ffffff; }
popover.neodesk-tray-overflow separator { min-height: 1px; margin: 6px 0; background-color: rgba(183, 110, 121, 0.28); }
";

/// What an item shows in front of its label.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Toggle {
    /// Nothing.
    None,
    /// A check mark.
    Check,
    /// A radio dot.
    Radio,
}

/// The state of a check or radio item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    /// Off.
    Off,
    /// On.
    On,
    /// Indeterminate.
    Mixed,
}

/// An item's icon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Icon {
    /// A theme icon's name.
    Named(String),
    /// An image file's bytes (PNG, as DBusMenu sends them).
    Data(Vec<u8>),
}

/// One line of a menu: an item, or a separator. `children` is None unless the item opens a submenu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The DBusMenu item's id.
    pub id: i32,
    /// Its label.
    pub label: String,
    /// A separator.
    pub separator: bool,
    /// Whether it can be chosen.
    pub enabled: bool,
    /// What it shows in front of its label.
    pub toggle: Toggle,
    /// Its check or radio state.
    pub mark: Mark,
    /// Its icon.
    pub icon: Option<Icon>,
    /// Its keyboard shortcut, as text.
    pub accelerator: String,
    /// Its submenu.
    pub children: Option<Vec<Entry>>,
}

impl Entry {
    /// An enabled plain item.
    #[must_use]
    pub fn item(id: i32, label: &str) -> Self {
        Self {
            id,
            label: label.to_owned(),
            separator: false,
            enabled: true,
            toggle: Toggle::None,
            mark: Mark::Off,
            icon: None,
            accelerator: String::new(),
            children: None,
        }
    }

    /// A separator.
    #[must_use]
    pub fn separator(id: i32) -> Self {
        Self { separator: true, ..Self::item(id, "") }
    }
}

/// What the menu tells its owner: an item was chosen; a submenu opened or closed (its item's id).
pub struct Hooks {
    /// An item was chosen.
    pub chosen: Box<dyn Fn(i32)>,
    /// A submenu opened.
    pub opened: Box<dyn Fn(i32)>,
    /// A submenu closed.
    pub closed: Box<dyn Fn(i32)>,
}

// The marks ---------------------------------------------------------------------------------------------------------

macro_rules! mark_class {
    ($name:ident, $module:ident, $type_name:literal, $css_name:literal, $on:expr) => {
        mod $module {
            use super::*;

            #[derive(Default)]
            pub struct $name {
                pub shape: RefCell<Option<gsk::Path>>,
            }

            #[glib::object_subclass]
            impl ObjectSubclass for $name {
                const NAME: &'static str = $type_name;
                type Type = super::$name;
                type ParentType = gtk4::Widget;

                fn class_init(klass: &mut Self::Class) {
                    klass.set_css_name($css_name);
                }
            }

            impl ObjectImpl for $name {}

            impl WidgetImpl for $name {
                fn snapshot(&self, snapshot: &gtk4::Snapshot) {
                    let Some(shape) = self.shape.borrow().clone() else { return };
                    let widget = self.obj();
                    snapshot.save();
                    #[allow(clippy::cast_precision_loss)] // pixel sizes and counts: exact as floats
                    snapshot.translate(&graphene::Point::new(
                        (widget.width() as f32 - MARK_PX) / 2.0,
                        (widget.height() as f32 - MARK_PX) / 2.0,
                    ));
                    snapshot.append_fill(&shape, gsk::FillRule::Winding, &widget.color());
                    snapshot.restore();
                }
            }
        }

        glib::wrapper! {
            /// A check or radio mark, drawn in the item's colour as GTK 3 drew its assets (nothing when off).
            pub struct $name(ObjectSubclass<$module::$name>)
                @extends gtk4::Widget,
                @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget;
        }

        impl $name {
            /// A mark showing `mark`.
            #[must_use]
            pub fn new(mark: Mark) -> Self {
                let widget: Self =
                    glib::Object::builder().property("accessible-role", gtk4::AccessibleRole::Presentation).build();
                let path = match mark {
                    Mark::On => gsk::Path::parse($on).ok(),
                    Mark::Mixed => gsk::Path::parse(MIXED_MARK).ok(),
                    Mark::Off => None,
                };
                widget.imp().shape.replace(path);
                widget
            }
        }
    };
}

mark_class!(Check, check, "NeodeskTrayMenuCheck", "check", CHECK_MARK);
mark_class!(Radio, radio, "NeodeskTrayMenuRadio", "radio", RADIO_MARK);

mod arrow {
    use gtk4::prelude::*;
    use gtk4::subclass::prelude::*;
    use gtk4::{gdk, glib, graphene};

    use super::{ARROW_ICON, ICON_PX};

    #[derive(Default)]
    pub struct Arrow;

    #[glib::object_subclass]
    impl ObjectSubclass for Arrow {
        const NAME: &'static str = "NeodeskTrayMenuArrow";
        type Type = super::Arrow;
        type ParentType = gtk4::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_css_name("arrow");
        }
    }

    impl ObjectImpl for Arrow {}

    impl WidgetImpl for Arrow {
        fn measure(&self, _orientation: gtk4::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            (ICON_PX, ICON_PX, -1, -1) // a GtkImage with pixel-size 16
        }

        fn snapshot(&self, snapshot: &gtk4::Snapshot) {
            // As GtkImage draws a symbolic icon: centred, recoloured with the CSS colour.
            let widget = self.obj();
            let theme = gtk4::IconTheme::for_display(&widget.display());
            let paintable = theme.lookup_icon(
                ARROW_ICON,
                &[],
                ICON_PX,
                widget.scale_factor(),
                widget.direction(),
                gtk4::IconLookupFlags::empty(),
            );
            let colors = [
                widget.color(),
                gdk::RGBA::new(0.306, 0.604, 0.024, 1.0), // GTK's default success, warning and error colours
                gdk::RGBA::new(0.961, 0.475, 0.0, 1.0),
                gdk::RGBA::new(0.8, 0.0, 0.0, 1.0),
            ];
            snapshot.save();
            #[allow(clippy::cast_precision_loss)] // pixel sizes and counts: exact as floats
            snapshot.translate(&graphene::Point::new(
                ((widget.width() - ICON_PX) / 2) as f32,
                ((widget.height() - ICON_PX) / 2) as f32,
            ));
            #[allow(clippy::cast_precision_loss)] // pixel sizes and counts: exact as floats
            paintable.snapshot_symbolic(
                snapshot.upcast_ref::<gdk::Snapshot>(),
                f64::from(ICON_PX),
                f64::from(ICON_PX),
                &colors,
            );
            snapshot.restore();
        }
    }
}

glib::wrapper! {
    /// The arrow of an item that opens a submenu.
    pub struct Arrow(ObjectSubclass<arrow::Arrow>)
        @extends gtk4::Widget,
        @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget;
}

impl Arrow {
    fn new() -> Self {
        glib::Object::builder().property("accessible-role", gtk4::AccessibleRole::Presentation).build()
    }
}

fn width_of(widget: Option<&impl IsA<gtk4::Widget>>) -> i32 {
    widget.map_or(0, |w| w.measure(gtk4::Orientation::Horizontal, -1).1)
}

fn height_of(widget: &impl IsA<gtk4::Widget>) -> i32 {
    widget.measure(gtk4::Orientation::Vertical, -1).1
}

/// Allocate `widget` its natural height, centred in `height`, at `x`.
#[allow(clippy::cast_precision_loss)] // pixel sizes and counts: exact as floats
fn place(widget: &impl IsA<gtk4::Widget>, x: i32, width: i32, height: i32) {
    let own = height_of(widget);
    let transform =
        gsk::Transform::new().translate(&graphene::Point::new(x as f32, (height - own).div_euclid(2) as f32));
    widget.allocate(width, own, -1, Some(transform));
}

// An item -----------------------------------------------------------------------------------------------------------

mod menu_item {
    use std::cell::RefCell;

    use gtk4::glib;
    use gtk4::prelude::*;
    use gtk4::subclass::prelude::*;

    use super::{AcceleratorLabel, Arrow, BarLabel, Entry, TrayMenu, height_of, place, width_of};

    #[derive(Default)]
    pub struct MenuItem {
        pub entry: RefCell<Option<Entry>>,
        pub mark: RefCell<Option<gtk4::Widget>>,
        pub icon: RefCell<Option<gtk4::Image>>,
        pub label: RefCell<Option<BarLabel>>,
        pub accelerator: RefCell<Option<AcceleratorLabel>>,
        pub arrow: RefCell<Option<Arrow>>,
        pub submenu: RefCell<Option<TrayMenu>>,
    }

    impl MenuItem {
        pub fn children(&self) -> Vec<gtk4::Widget> {
            let mut found: Vec<gtk4::Widget> = Vec::new();
            found.extend(self.mark.borrow().clone());
            found.extend(self.icon.borrow().clone().map(Cast::upcast));
            found.extend(self.label.borrow().clone().map(Cast::upcast));
            found.extend(self.accelerator.borrow().clone().map(Cast::upcast));
            found.extend(self.arrow.borrow().clone().map(Cast::upcast));
            found
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for MenuItem {
        const NAME: &'static str = "NeodeskTrayMenuItem";
        type Type = super::MenuItem;
        type ParentType = gtk4::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_css_name("menuitem");
        }
    }

    impl ObjectImpl for MenuItem {
        fn dispose(&self) {
            self.obj().close_submenu();
            for child in self.children() {
                if child.parent().as_ref() == Some(self.obj().upcast_ref()) {
                    child.unparent();
                }
            }
        }
    }

    impl WidgetImpl for MenuItem {
        fn measure(&self, orientation: gtk4::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            let obj = self.obj();
            if orientation == gtk4::Orientation::Horizontal {
                let width = 2 * obj.toggle_width() + obj.content_width() + obj.accelerator_width();
                return (width, width, -1, -1);
            }
            let height = self.children().iter().map(height_of).max().unwrap_or(0);
            (height, height, -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, _baseline: i32) {
            let mut x = 0;
            let leading: Vec<gtk4::Widget> = [
                self.mark.borrow().clone(),
                self.icon.borrow().clone().map(Cast::upcast),
                self.label.borrow().clone().map(Cast::upcast),
            ]
            .into_iter()
            .flatten()
            .collect();
            for child in leading {
                let own = width_of(Some(&child));
                place(&child, x, own, height);
                x += own;
            }
            let mut right = width;
            if let Some(arrow) = self.arrow.borrow().as_ref() {
                right -= width_of(Some(arrow));
                place(arrow, right, width_of(Some(arrow)), height);
            }
            if let Some(accelerator) = self.accelerator.borrow().as_ref() {
                let own = width_of(Some(accelerator));
                place(accelerator, right - own, own, height);
            }
        }
    }
}

glib::wrapper! {
    /// One item: its mark, icon, label, accelerator and submenu arrow, laid out as `GtkMenuItem` laid them out.
    pub struct MenuItem(ObjectSubclass<menu_item::MenuItem>)
        @extends gtk4::Widget,
        @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget;
}

impl MenuItem {
    /// The item showing `entry`.
    #[must_use]
    pub fn new(entry: &Entry) -> Self {
        let role = match entry.toggle {
            Toggle::None => gtk4::AccessibleRole::MenuItem,
            Toggle::Check => gtk4::AccessibleRole::MenuItemCheckbox,
            Toggle::Radio => gtk4::AccessibleRole::MenuItemRadio,
        };
        let item: Self = glib::Object::builder()
            .property("accessible-role", role)
            .property("sensitive", entry.enabled)
            .property("focusable", true)
            .build();
        let imp = item.imp();
        let mark: gtk4::Widget = if entry.toggle == Toggle::Radio {
            Radio::new(entry.mark).upcast()
        } else {
            Check::new(entry.mark).upcast()
        };
        imp.mark.replace(Some(mark));
        imp.icon.replace(entry.icon.as_ref().map(|icon| {
            let gicon: gio::Icon = match icon {
                Icon::Named(name) => gio::ThemedIcon::new(name).upcast(),
                Icon::Data(bytes) => gio::BytesIcon::new(&glib::Bytes::from(bytes)).upcast(),
            };
            gtk4::Image::builder().gicon(&gicon).pixel_size(ICON_PX).build()
        }));
        imp.label.replace(Some(BarLabel::new(&entry.label, &[], gtk4::AccessibleRole::Label)));
        imp.accelerator.replace(
            (!entry.accelerator.is_empty())
                .then(|| AcceleratorLabel::new(&entry.accelerator, &[], gtk4::AccessibleRole::Label)),
        );
        imp.arrow.replace(entry.children.is_some().then(Arrow::new));
        for child in imp.children() {
            child.set_parent(&item);
        }
        imp.entry.replace(Some(entry.clone()));
        item.update_property(&[gtk4::accessible::Property::Label(&entry.label)]);
        if entry.children.is_some() {
            item.update_property(&[gtk4::accessible::Property::HasPopup(true)]);
        }
        if entry.toggle != Toggle::None {
            let state = match entry.mark {
                Mark::Off => gtk4::AccessibleTristate::False,
                Mark::On => gtk4::AccessibleTristate::True,
                Mark::Mixed => gtk4::AccessibleTristate::Mixed,
            };
            item.update_state(&[gtk4::accessible::State::Checked(state)]);
        }
        item
    }

    /// What the item shows.
    #[must_use]
    pub fn entry(&self) -> Entry {
        self.imp().entry.borrow().clone().unwrap_or_else(|| Entry::item(0, ""))
    }

    /// The item's label.
    #[must_use]
    pub fn label(&self) -> Option<gtk4::Widget> {
        self.imp().label.borrow().clone().map(Cast::upcast)
    }

    /// The item's icon, if it has one.
    #[must_use]
    pub fn icon(&self) -> Option<gtk4::Widget> {
        self.imp().icon.borrow().clone().map(Cast::upcast)
    }

    /// The arrow of an item that opens a submenu.
    #[must_use]
    pub fn arrow(&self) -> Option<gtk4::Widget> {
        self.imp().arrow.borrow().clone().map(Cast::upcast)
    }

    /// The space in front of the icon and label (the mark and its gap).
    #[must_use]
    pub fn toggle_width(&self) -> i32 {
        width_of(self.imp().mark.borrow().as_ref())
    }

    /// Icon, label and arrow: what GtkMenu sizes its items by (at least 40 px).
    #[must_use]
    pub fn content_width(&self) -> i32 {
        let imp = self.imp();
        let width = width_of(imp.icon.borrow().as_ref())
            + width_of(imp.label.borrow().as_ref())
            + width_of(imp.arrow.borrow().as_ref());
        MIN_CONTENT_PX.max(width)
    }

    /// The accelerator with its gap (0 without one).
    #[must_use]
    pub fn accelerator_width(&self) -> i32 {
        width_of(self.imp().accelerator.borrow().as_ref())
    }

    /// The item's open submenu.
    #[must_use]
    pub fn submenu(&self) -> Option<TrayMenu> {
        self.imp().submenu.borrow().clone()
    }

    /// Close this item's submenu, if open: its closed handler tells the app and drops it once GTK is done.
    ///
    /// Dropping it at once, from the pointer's event, freed the popup while GTK was still closing it: the bar
    /// crashed moments later (a submenu left by moving onto another line).
    pub fn hide_submenu(&self) {
        let submenu = self.imp().submenu.borrow().clone();
        if let Some(submenu) = submenu {
            submenu.popover().popdown();
        }
    }

    /// Close and drop this item's submenu at once, if open (the item is going away).
    pub fn close_submenu(&self) {
        let submenu = self.imp().submenu.borrow_mut().take();
        if let Some(submenu) = submenu {
            submenu.popover().popdown();
            submenu.popover().unparent();
        }
    }
}

// A menu level's items ----------------------------------------------------------------------------------------------

mod menu_box {
    use std::cell::RefCell;

    use gtk4::prelude::*;
    use gtk4::subclass::prelude::*;
    use gtk4::{glib, graphene, gsk};

    use super::{MenuItem, height_of, width_of};

    #[derive(Default)]
    pub struct Menu {
        pub lines: RefCell<Vec<gtk4::Widget>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Menu {
        const NAME: &'static str = "NeodeskTrayMenuBox";
        type Type = super::Menu;
        type ParentType = gtk4::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_css_name("menu");
        }
    }

    impl ObjectImpl for Menu {
        fn dispose(&self) {
            self.obj().show_entries(&[]);
        }
    }

    impl WidgetImpl for Menu {
        fn measure(&self, orientation: gtk4::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            if orientation == gtk4::Orientation::Horizontal {
                let items = self.obj().items();
                if items.is_empty() {
                    return (0, 0, -1, -1);
                }
                // GtkMenu: the widest item (padding, both toggle spaces, content) plus the widest accelerator
                let widest = items.iter().map(|i| width_of(Some(i)) - i.accelerator_width()).max().unwrap_or(0);
                let width = widest + items.iter().map(MenuItem::accelerator_width).max().unwrap_or(0);
                return (width, width, -1, -1);
            }
            let height = self.lines.borrow().iter().map(height_of).sum();
            (height, height, -1, -1)
        }

        fn size_allocate(&self, width: i32, _height: i32, _baseline: i32) {
            let mut y = 0;
            for line in self.lines.borrow().iter() {
                let own = height_of(line);
                #[allow(clippy::cast_precision_loss)] // pixel sizes and counts: exact as floats
                let transform = gsk::Transform::new().translate(&graphene::Point::new(0.0, y as f32));
                line.allocate(width, own, -1, Some(transform));
                y += own;
            }
        }
    }
}

glib::wrapper! {
    /// The items of one menu level, one under another, as wide as GtkMenu made them.
    pub struct Menu(ObjectSubclass<menu_box::Menu>)
        @extends gtk4::Widget,
        @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget;
}

impl Menu {
    fn new() -> Self {
        // focusable: the menu holds the keyboard while it is open (and has the focus when no item is selected)
        glib::Object::builder()
            .property("accessible-role", gtk4::AccessibleRole::Menu)
            .property("focusable", true)
            .build()
    }

    /// Replace the lines with `entries`; the items made, in order.
    #[allow(clippy::must_use_candidate)] // a menu replaces its lines without needing the new items
    pub fn show_entries(&self, entries: &[Entry]) -> Vec<MenuItem> {
        let old: Vec<gtk4::Widget> = self.imp().lines.borrow_mut().drain(..).collect();
        for line in old {
            if let Some(item) = line.downcast_ref::<MenuItem>() {
                item.close_submenu();
            }
            line.unparent();
        }
        let lines: Vec<gtk4::Widget> = entries
            .iter()
            .map(|entry| {
                if entry.separator {
                    gtk4::Separator::new(gtk4::Orientation::Horizontal).upcast()
                } else {
                    MenuItem::new(entry).upcast()
                }
            })
            .collect();
        for line in &lines {
            line.set_parent(self);
        }
        self.imp().lines.replace(lines);
        self.queue_resize();
        self.items()
    }

    /// The items (not the separators).
    #[must_use]
    pub fn items(&self) -> Vec<MenuItem> {
        self.imp().lines.borrow().iter().filter_map(|l| l.downcast_ref::<MenuItem>().cloned()).collect()
    }

    /// Every line, separators included.
    #[must_use]
    pub fn lines(&self) -> Vec<gtk4::Widget> {
        self.imp().lines.borrow().clone()
    }

    /// The item or separator at height `y` (None in the padding above and below them).
    #[must_use]
    pub fn line_at(&self, y: f64) -> Option<gtk4::Widget> {
        self.imp().lines.borrow().iter().find_map(|line| {
            let bounds = line.compute_bounds(self)?;
            let (top, height) = (f64::from(bounds.y()), f64::from(bounds.height()));
            (top <= y && y < top + height).then(|| line.clone())
        })
    }
}

// A menu level ------------------------------------------------------------------------------------------------------

struct Inner {
    popover: gtk4::Popover,
    menu: Menu,
    hooks: Rc<Hooks>,
    parent_menu: Option<Weak<Inner>>,
    selected: RefCell<Option<MenuItem>>,
    hovered: RefCell<Option<gtk4::Widget>>,
    delay: RefCell<Option<glib::SourceId>>,
}

/// One level of a tray menu: the root under the pointer, or a submenu beside its item.
#[derive(Clone)]
pub struct TrayMenu(Rc<Inner>);

impl TrayMenu {
    /// A menu showing `entries`.
    #[must_use]
    pub fn new(entries: &[Entry], hooks: Rc<Hooks>) -> Self {
        Self::level(entries, hooks, None)
    }

    fn level(entries: &[Entry], hooks: Rc<Hooks>, parent_menu: Option<&TrayMenu>) -> Self {
        let popover = gtk4::Popover::builder().has_arrow(false).autohide(true).css_classes([CSS_CLASS]).build();
        let menu = Menu::new();
        popover.set_child(Some(&menu));
        let this = Self(Rc::new(Inner {
            popover: popover.clone(),
            menu: menu.clone(),
            hooks,
            parent_menu: parent_menu.map(|p| Rc::downgrade(&p.0)),
            selected: RefCell::new(None),
            hovered: RefCell::new(None),
            delay: RefCell::new(None),
        }));
        let keys = gtk4::EventControllerKey::new();
        keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let weak = Rc::downgrade(&this.0);
        keys.connect_key_pressed(move |_, keyval, _code, _state| match weak.upgrade() {
            Some(inner) => glib::Propagation::from(!TrayMenu(inner).key(keyval)),
            None => glib::Propagation::Proceed,
        });
        popover.add_controller(keys);
        let motion = gtk4::EventControllerMotion::new();
        for signal in ["enter", "motion"] {
            let weak = Rc::downgrade(&this.0);
            let hover = move |y: f64| {
                if let Some(inner) = weak.upgrade() {
                    TrayMenu(inner).hover(y);
                }
            };
            if signal == "enter" {
                motion.connect_enter(move |_, _x, y| hover(y));
            } else {
                motion.connect_motion(move |_, _x, y| hover(y));
            }
        }
        let weak = Rc::downgrade(&this.0);
        motion.connect_leave(move |_| {
            if let Some(inner) = weak.upgrade() {
                TrayMenu(inner).left();
            }
        });
        menu.add_controller(motion);
        let weak = Rc::downgrade(&this.0);
        popover.connect_closed(move |_| {
            if let Some(inner) = weak.upgrade() {
                TrayMenu(inner).cancel_delay();
            }
        });
        this.show_entries(entries);
        this
    }

    /// The popover this level is.
    #[must_use]
    pub fn popover(&self) -> &gtk4::Popover {
        &self.0.popover
    }

    /// The level's items.
    #[must_use]
    pub fn menu(&self) -> &Menu {
        &self.0.menu
    }

    /// The selected item.
    #[must_use]
    pub fn selected(&self) -> Option<MenuItem> {
        self.0.selected.borrow().clone()
    }

    /// The menu this level belongs to (itself for the root).
    #[must_use]
    pub fn root_menu(&self) -> TrayMenu {
        let mut menu = self.clone();
        while let Some(parent) = menu.0.parent_menu.as_ref().and_then(Weak::upgrade) {
            menu = TrayMenu(parent);
        }
        menu
    }

    /// Show `entries` (an open submenu closes: its item is replaced).
    pub fn show_entries(&self, entries: &[Entry]) {
        self.cancel_delay();
        self.0.selected.replace(None);
        self.0.hovered.replace(None);
        for item in self.0.menu.show_entries(entries) {
            let click = gtk4::GestureClick::new();
            click.set_button(0);
            let (weak, chosen) = (Rc::downgrade(&self.0), item.downgrade());
            click.connect_released(move |_, _, _, _| {
                if let (Some(inner), Some(item)) = (weak.upgrade(), chosen.upgrade()) {
                    TrayMenu(inner).choose(&item);
                }
            });
            item.add_controller(click);
        }
    }

    /// Show the menu with its top-left corner below and right of (x, y) in its parent, or flipped as GTK 3 did.
    #[allow(clippy::cast_possible_truncation)] // rounded on purpose, as the Python did
    pub fn popup_at(&self, x: f64, y: f64) {
        let popover = &self.0.popover;
        let (px, py) = (x.floor() as i32, y.floor() as i32);
        let mut flip = false;
        if let Some(parent) = popover.parent()
            && let Some(root) = parent.root().and_downcast::<gtk4::Window>()
        {
            #[allow(clippy::cast_precision_loss)] // pixel sizes and counts: exact as floats
            let at = parent.compute_point(&root, &graphene::Point::new(px as f32, py as f32));
            let width = self.0.menu.measure(gtk4::Orientation::Horizontal, -1).1;
            flip = at.is_some_and(|at| f64::from(at.x()) + 1.0 + f64::from(width) > f64::from(root.width()));
        }
        popover.set_position(gtk4::PositionType::Bottom);
        popover.set_halign(if flip { gtk4::Align::End } else { gtk4::Align::Start });
        popover.set_pointing_to(Some(&gdk::Rectangle::new(if flip { px - 1 } else { px + 1 }, py, 1, 1)));
        popover.popup();
    }

    /// Choose `item`: a submenu opens; anything else is told to the app and every level closes.
    pub fn choose(&self, item: &MenuItem) {
        let entry = item.entry();
        if !entry.enabled {
            return;
        }
        if entry.children.is_some() {
            self.open(item);
            return;
        }
        self.root_menu().0.popover.popdown();
        (self.0.hooks.chosen)(entry.id);
    }

    fn select(&self, item: Option<&MenuItem>) {
        if self.0.selected.borrow().as_ref() == item {
            return;
        }
        if let Some(old) = self.0.selected.borrow().as_ref() {
            old.unset_state_flags(gtk4::StateFlags::SELECTED);
        }
        self.0.selected.replace(item.cloned());
        if let Some(item) = item {
            item.set_state_flags(gtk4::StateFlags::SELECTED, false);
            item.grab_focus(); // screen readers follow the selection
        }
    }

    /// The pointer is at height `y`: the line there is selected, or nothing (a separator, a disabled item).
    fn hover(&self, y: f64) {
        let line = self.0.menu.line_at(y);
        if *self.0.hovered.borrow() == line {
            return;
        }
        self.0.hovered.replace(line.clone());
        self.cancel_delay();
        for other in self.0.menu.items() {
            if Some(other.upcast_ref::<gtk4::Widget>()) != line.as_ref() && other.submenu().is_some() {
                other.hide_submenu();
            }
        }
        let Some(item) = line.and_then(|l| l.downcast::<MenuItem>().ok()).filter(|i| i.entry().enabled) else {
            self.select(None);
            return;
        };
        self.select(Some(&item));
        if item.entry().children.is_some() && item.submenu().is_none() {
            let (weak, waiting) = (Rc::downgrade(&self.0), item.downgrade());
            let source = glib::timeout_add_local_once(SUBMENU_DELAY, move || {
                let (Some(inner), Some(item)) = (weak.upgrade(), waiting.upgrade()) else { return };
                inner.delay.replace(None);
                if inner.selected.borrow().as_ref() == Some(&item) {
                    TrayMenu(inner).open(&item);
                }
            });
            self.0.delay.replace(Some(source));
        }
    }

    fn cancel_delay(&self) {
        if let Some(source) = self.0.delay.borrow_mut().take() {
            source.remove();
        }
    }

    /// The pointer left the menu: GtkMenuShell drops the selection, unless it is showing a submenu.
    fn left(&self) {
        self.0.hovered.replace(None);
        self.cancel_delay();
        let keep = self.0.selected.borrow().as_ref().is_some_and(|s| s.submenu().is_some());
        if self.0.selected.borrow().is_some() && !keep {
            self.select(None);
        }
    }

    fn open(&self, item: &MenuItem) -> Option<TrayMenu> {
        let entry = item.entry();
        if item.submenu().is_some() {
            return item.submenu();
        }
        let children = entry.children?;
        let submenu = TrayMenu::level(&children, Rc::clone(&self.0.hooks), Some(self));
        let popover = submenu.popover();
        popover.set_parent(item);
        popover.set_position(gtk4::PositionType::Right);
        popover.set_valign(gtk4::Align::Start);
        popover.set_offset(SUBMENU_OFFSET_PX, -MENU_PADDING_PX);
        let (weak, owner, opened) = (Rc::downgrade(&self.0), item.downgrade(), Rc::downgrade(&submenu.0));
        let item_id = entry.id;
        popover.connect_closed(move |_| {
            let Some(inner) = weak.upgrade() else { return };
            (inner.hooks.closed)(item_id);
            let (Some(item), Some(submenu)) = (owner.upgrade(), opened.upgrade()) else { return };
            if item.submenu().is_some_and(|s| Rc::ptr_eq(&s.0, &submenu)) {
                item.imp().submenu.replace(None);
                let popover = submenu.popover.clone();
                glib::idle_add_local_once(move || {
                    if popover.parent().is_some() {
                        popover.unparent(); // after GTK has finished closing it
                    }
                });
            }
        });
        item.imp().submenu.replace(Some(submenu.clone()));
        self.select(Some(item));
        (self.0.hooks.opened)(item_id);
        popover.popup();
        Some(submenu)
    }

    fn key(&self, keyval: gdk::Key) -> bool {
        let selected = self.selected();
        match keyval {
            gdk::Key::Down => self.step(1),
            gdk::Key::Up => self.step(-1),
            gdk::Key::Return | gdk::Key::KP_Enter | gdk::Key::space if selected.is_some() => {
                if let Some(item) = selected {
                    self.choose(&item);
                }
            }
            gdk::Key::Right if selected.as_ref().is_some_and(|s| s.entry().children.is_some()) => {
                if let Some(item) = selected
                    && let Some(submenu) = self.open(&item)
                {
                    submenu.select_first();
                }
            }
            gdk::Key::Left if self.0.parent_menu.is_some() => self.0.popover.popdown(),
            gdk::Key::Escape => self.root_menu().0.popover.popdown(),
            _ => return false,
        }
        true
    }

    /// Select the first item that can be chosen (as GTK 3 did when a submenu was opened from the keyboard).
    pub fn select_first(&self) {
        self.select(None);
        self.step(1);
    }

    fn step(&self, step: i32) {
        let usable: Vec<MenuItem> = self.0.menu.items().into_iter().filter(|i| i.entry().enabled).collect();
        if usable.is_empty() {
            return;
        }
        let count = i32::try_from(usable.len()).unwrap_or(i32::MAX);
        let current = self.0.selected.borrow().as_ref().and_then(|s| usable.iter().position(|u| u == s));
        let index = match current {
            Some(index) => (i32::try_from(index).unwrap_or(0) + step).rem_euclid(count),
            None if step > 0 => 0,
            None => count - 1,
        };
        let chosen = usable.get(usize::try_from(index).unwrap_or(0)).cloned();
        self.select(chosen.as_ref());
    }
}

/// The tray menus' look on `display` (once) in the bar's theme, scoped to their popovers.
pub fn install_css(display: &gdk::Display) {
    theming::install(display, "tray-menu", CSS, theming::ABOVE_APPLICATION);
}
