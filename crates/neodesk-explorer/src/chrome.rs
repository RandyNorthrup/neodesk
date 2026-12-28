// SPDX-License-Identifier: MPL-2.0
// Copyright (c) Files Community
// Copyright (c) 2026 Randy Northrup
//
// This Source Code Form is subject to the terms of the Mozilla Public License, v. 2.0. If a copy of the MPL was
// not distributed with this file, You can obtain one at https://mozilla.org/MPL/2.0/.
//
// Translated from files-community/Files 802ee68: src/Files.App/Views/MainPage.xaml (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/UserControls/TabBar/TabBar.xaml (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/UserControls/NavigationToolbar.xaml (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/UserControls/Toolbar.xaml (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/UserControls/StatusBar.xaml (MIT)
// Translated from files-community/Files 802ee68: src/Files.App.Controls/Omnibar/Omnibar.xaml (MIT)
// Translated from files-community/Files 802ee68: src/Files.App.Controls/BreadcrumbBar/BreadcrumbBar.xaml (MPL-2.0)

//! The window's frame, translated from Files' `MainPage.xaml`, `TabBar.xaml`, `NavigationToolbar.xaml`,
//! `Toolbar.xaml`, `StatusBar.xaml`, `Omnibar.xaml` and `BreadcrumbBar.xaml` (the breadcrumbs' root, ellipsis and
//! items): the tab strip drawn in the title bar with the caption buttons (WIN-01, WIN-02, TAB-01), the navigation
//! toolbar with the Omnibar (NAV-01…05, NAV-09), the command toolbar (TB-02, TB-04, TB-06, TB-07) and the status bar
//! (STAT-01). Buttons run the window's actions (`win.*`), so the toolbar,
//! the menus and the keys share one implementation.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::gio;
use gtk::prelude::*;

use crate::icons;
use crate::layout_flyout::LayoutFlyout;
use crate::menu::{self, Opening};
use crate::overflow::{self, Fitting, Keep};
use crate::ring::Ring;
use crate::strings;
use crate::window;

/// A button showing an icon only, with its name for screen readers and as its tooltip.
#[must_use]
pub fn icon_button(icon_key: &str, label: &str, action: Option<&str>) -> gtk::Button {
    let button = gtk::Button::from_icon_name(&icons::name(icon_key));
    button.set_valign(gtk::Align::Center); // its own height, centred in its bar, as XAML places it
    button.set_tooltip_text(Some(label));
    button.update_property(&[gtk::accessible::Property::Label(label)]);
    if let Some(action) = action {
        button.set_action_name(Some(action));
    }
    button
}

/// A toolbar button with icon and label (`AppBarButton` with a label). A toolbar's icons are Files' `ThemedIcon`s in
/// their layers (THEME-05: `ThemedIcon`'s default type, which the toolbar keeps).
#[must_use]
pub fn labelled_button(icon_key: &str, label: &str, action: &str) -> gtk::Button {
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    content.add_css_class("explorer-appbar-content");
    content.append(&gtk::Image::from_icon_name(&icons::layered(icon_key)));
    content.append(&gtk::Label::new(Some(label)));
    let button = gtk::Button::builder().child(&content).action_name(action).build();
    button.update_property(&[gtk::accessible::Property::Label(label)]);
    button
}

/// A toolbar drop-down (a menu button with icon, label and chevron).
#[must_use]
pub fn menu_button(icon_key: &str, label: &str, menu: &gio::Menu, show_label: bool) -> gtk::MenuButton {
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    content.add_css_class("explorer-appbar-content");
    content.append(&gtk::Image::from_icon_name(&icons::layered(icon_key)));
    if show_label {
        content.append(&gtk::Label::new(Some(label)));
    }
    // Toolbar.xaml's AppBarButton flyouts and Toolbar.xaml.cs's group menus: MenuFlyouts, unrolled
    let shown = menu::popover(menu, window::menu_keys, Opening::Unrolled);
    let button = gtk::MenuButton::builder().child(&content).popover(&shown).build();
    button.set_tooltip_text(Some(label));
    button.update_property(&[gtk::accessible::Property::Label(label)]);
    button
}

/// Place a toolbar group's menu as Files places New's and Open with's (`Toolbar.xaml.cs` 233-235: `NewItemCommandGroup
/// or OpenWithCommandGroup` get `FlyoutPlacementMode.BottomEdgeAlignedLeft`, every other group `Bottom`): below its
/// button, their left edges together. `WinUI` justifies such a flyout to the anchor's left (`FlyoutBase_partial.cpp`
/// 97-99 and `TestAndCenterAlignWithinLimits` 337-340: the flyout's left is the anchor's, slid back only to stay on
/// screen); a `Bottom` one is centred (lines 92-96 and 333-335), as a `GtkPopover` with its default `halign` is. GTK
/// puts a bottom popover's left edge on its parent's when its `halign` is `START` (`gtkpopover.c`
/// `create_popup_layout`, `GTK_POS_BOTTOM`: `SOUTH_WEST` on `NORTH_WEST`, sliding along X to stay on screen). The
/// toolbar has no Open with group (Files shows it only for a selection's own commands, not built here).
fn edge_aligned_left(popover: &gtk::Popover) {
    popover.set_halign(gtk::Align::Start);
}

/// Place the command bar's "See more" as `WinUI`'s `CommandBar` places its overflow: below the bar, its right edge on
/// the bar's (`CommandBar_Partial.cpp` 2651-2706, `CalculateOverflowContentHorizontalOffset`: "By default align the
/// menu with the right edge of the `CommandBar`"; on the bar's left edge, or the window's, only when it would go off the
/// window). Files' bar is `HorizontalAlignment="Left"` (`Toolbar.xaml` 77-85), so its right edge is its "See more"
/// button's. GTK puts a bottom popover's right edge on its parent's when its `halign` is `END` (`gtkpopover.c`
/// `create_popup_layout`: `SOUTH_EAST` on `NORTH_EAST`), sliding along X to stay on screen.
fn edge_aligned_right(popover: &gtk::Popover) {
    popover.set_halign(gtk::Align::End);
}

/// The "See more" button of a row that cannot show everything: its menu is made from what is left out when it opens,
/// opens as `opening` says, and is placed by `place` (centred below the button when it does nothing).
fn more_button(menu: impl Fn() -> gio::Menu + 'static, opening: Opening, place: fn(&gtk::Popover)) -> gtk::MenuButton {
    let button = gtk::MenuButton::builder().icon_name(icons::name("glyph.more")).build();
    button.set_valign(gtk::Align::Center);
    button.set_tooltip_text(Some(strings::SEE_MORE));
    button.update_property(&[gtk::accessible::Property::Label(strings::SEE_MORE)]);
    button.set_create_popup_func(move |button| {
        let popover = menu::popover(&menu(), window::menu_keys, opening);
        place(&popover);
        button.set_popover(Some(&popover));
    });
    button
}

/// What a button of a toolbar is in the "See more" menu.
enum InMenu {
    /// An action and its label.
    Action(&'static str, &'static str),
    /// A menu of its own.
    Menu(&'static str, gio::Menu),
    /// Nothing (a divider).
    Nothing,
}

/// A toolbar's `items`, those that do not fit under "See more".
fn fitting(items: Vec<(gtk::Widget, InMenu)>) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    row.set_layout_manager(Some(Fitting::new(Keep::Start)));
    for (widget, _) in &items {
        row.append(widget);
    }
    // CommandBar's overflow (CommandBarOverflowPresenter): not a MenuFlyout, it comes out of the bar's edge as the
    // CommandBar's own storyboards move it (motion::OVERFLOW)
    let more = more_button(
        move || {
            let menu = gio::Menu::new();
            for (_, what) in items.iter().filter(|(widget, _)| overflow::left_out(widget)) {
                match what {
                    InMenu::Action(label, action) => menu.append(Some(label), Some(action)),
                    InMenu::Menu(label, submenu) => menu.append_submenu(Some(label), submenu),
                    InMenu::Nothing => {}
                }
            }
            menu
        },
        Opening::Overflow,
        edge_aligned_right,
    );
    more.add_css_class("explorer-appbar-more");
    row.append(&more);
    row
}

/// One tab in the strip.
pub struct TabButton {
    /// The tab (focusable, role Tab).
    pub widget: gtk::Box,
    /// Its icon.
    pub icon: gtk::Image,
    /// Its title.
    pub label: gtk::Label,
    /// Its close button.
    pub close: gtk::Button,
}

impl TabButton {
    /// A tab titled `title`.
    #[must_use]
    pub fn new(title: &str) -> Self {
        let widget = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .accessible_role(gtk::AccessibleRole::Tab)
            .focusable(true)
            .build();
        widget.add_css_class("explorer-tab");
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        content.add_css_class("explorer-tab-content");
        content.set_hexpand(true);
        let icon = gtk::Image::from_icon_name("folder");
        icon.add_css_class("explorer-tab-icon");
        icon.set_valign(gtk::Align::Center);
        let label = gtk::Label::new(Some(title));
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        label.set_xalign(0.0);
        label.set_hexpand(true);
        let close = gtk::Button::from_icon_name(&icons::name("caption.close"));
        close.add_css_class("explorer-tab-close");
        close.set_tooltip_text(Some(strings::CLOSE_TAB));
        close.update_property(&[gtk::accessible::Property::Label(strings::CLOSE_TAB)]);
        content.append(&icon);
        content.append(&label);
        content.append(&close);
        widget.append(&content);
        widget.set_layout_manager(Some(crate::tab_width::TabWidth::default()));
        let tab = Self { widget, icon, label, close };
        tab.set_title(title);
        tab
    }

    /// Show `title`.
    pub fn set_title(&self, title: &str) {
        self.label.set_text(title);
        self.widget.set_tooltip_text(Some(title));
        self.widget.update_property(&[gtk::accessible::Property::Label(title)]);
    }

    /// Mark it as the open tab.
    pub fn set_selected(&self, selected: bool) {
        if selected {
            self.widget.add_css_class("selected");
        } else {
            self.widget.remove_css_class("selected");
        }
        self.widget.update_state(&[gtk::accessible::State::Selected(Some(selected))]);
    }
}

/// The title bar: the tab strip, the drag space and the caption buttons.
pub struct TitleBar {
    /// The whole bar (drags the window).
    pub widget: gtk::WindowHandle,
    /// Where tabs go.
    pub tabs: gtk::Box,
    strip: gtk::ScrolledWindow,
    /// Maximise / Restore Down.
    pub maximise: gtk::Button,
}

impl TitleBar {
    /// The bar.
    #[must_use]
    pub fn new() -> Self {
        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        bar.add_css_class("explorer-titlebar");
        let tabs = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .accessible_role(gtk::AccessibleRole::TabList)
            .build();
        tabs.add_css_class("explorer-tabstrip");
        tabs.set_hexpand(false); // its tabs' labels fill their tabs, not the bar
        tabs.update_property(&[gtk::accessible::Property::Label(strings::APP_NAME)]);
        let add = icon_button("New.Tab", strings::NEW_TAB, Some("win.new-tab"));
        add.add_css_class("explorer-tab-add");
        let space = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        space.set_hexpand(true);
        let minimise = icon_button("caption.minimise", strings::MINIMIZE, Some("win.minimise"));
        let maximise = icon_button("caption.maximise", strings::MAXIMIZE, Some("win.toggle-maximised"));
        let close = icon_button("caption.close", strings::CLOSE_WINDOW, Some("window.close"));
        for button in [&minimise, &maximise, &close] {
            button.add_css_class("explorer-caption");
        }
        close.add_css_class("explorer-caption-close");
        // tabs shrink to their least width, then the strip scrolls (WinUI's TabView)
        let strip = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::External)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_width(true)
            .min_content_width(STRIP_LEAST)
            .child(&tabs)
            .build();
        bar.append(&strip);
        bar.append(&add);
        bar.append(&space);
        bar.append(&minimise);
        bar.append(&maximise);
        bar.append(&close);
        let widget = gtk::WindowHandle::builder().child(&bar).build();
        Self { widget, tabs, strip, maximise }
    }

    /// Scroll the strip to `tab`.
    pub fn show_tab(&self, tab: &gtk::Widget) {
        if let Some(viewport) = self.strip.child().and_downcast::<gtk::Viewport>() {
            viewport.scroll_to(tab, None);
        }
    }

    /// Show Maximize or Restore Down.
    pub fn set_maximised(&self, maximised: bool) {
        let (key, label) = if maximised {
            ("caption.restore", strings::RESTORE_DOWN)
        } else {
            ("caption.maximise", strings::MAXIMIZE)
        };
        self.maximise.set_icon_name(&icons::name(key));
        self.maximise.set_tooltip_text(Some(label));
        self.maximise.update_property(&[gtk::accessible::Property::Label(label)]);
    }
}

/// The Omnibar: breadcrumbs, the path being typed, or the search being typed (NAV-04, NAV-05, NAV-08).
pub struct Omnibar {
    /// The bar.
    pub widget: gtk::Box,
    /// "crumbs", "edit" or "search".
    pub mode: gtk::Stack,
    /// The breadcrumbs' root (Home).
    root: gtk::Box,
    /// The breadcrumb steps.
    pub crumbs: gtk::Box,
    /// The path entry.
    pub path: gtk::Entry,
    /// The search entry.
    pub search: gtk::Entry,
}

impl Omnibar {
    /// The bar.
    #[must_use]
    pub fn new() -> Self {
        let widget = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        widget.add_css_class("explorer-omnibar");
        widget.set_hexpand(true);
        widget.set_valign(gtk::Align::Center); // Files' Omnibar keeps its own height in the bar
        let crumbs = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        crumbs.set_layout_manager(Some(Fitting::new(Keep::End)));
        crumbs.add_css_class("explorer-breadcrumbs");
        crumbs.set_valign(gtk::Align::Center);
        let crumb_area = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let root = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        root.set_valign(gtk::Align::Center);
        crumb_area.append(&root);
        crumb_area.append(&crumbs);
        let filler = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        filler.set_hexpand(true);
        crumb_area.append(&filler);
        // a click on the empty part of the bar edits the path (Files' Omnibar)
        let click = gtk::GestureClick::new();
        click.connect_released(|gesture, _, _, _| {
            if let Some(widget) = gesture.widget() {
                let _ = widget.activate_action("win.edit-path", None);
            }
        });
        filler.add_controller(click);
        let path = gtk::Entry::builder().placeholder_text(strings::PATH_PLACEHOLDER).hexpand(true).build();
        path.update_property(&[gtk::accessible::Property::Label(strings::EDIT_PATH)]);
        let search = gtk::Entry::builder().placeholder_text(strings::SEARCH_PLACEHOLDER).hexpand(true).build();
        search.update_property(&[gtk::accessible::Property::Label(strings::SEARCH)]);
        search.set_primary_icon_name(Some(&icons::name("Omnibar.Search")));
        let mode = gtk::Stack::new();
        mode.set_hexpand(true);
        mode.add_named(&crumb_area, Some("crumbs"));
        mode.add_named(&path, Some("edit"));
        mode.add_named(&search, Some("search"));
        let search_button = icon_button("Omnibar.Search", strings::SEARCH, Some("win.search"));
        search_button.add_css_class("explorer-omnibar-mode");
        widget.append(&mode);
        widget.append(&search_button);
        Self { widget, mode, root, crumbs, path, search }
    }

    /// Show `steps` (name, action target place index) as breadcrumbs: each step a button, with a chevron between
    /// them; `on_step(index)` and `on_chevron(index, widget)` say which was clicked.
    pub fn show_steps(
        &self,
        names: &[String],
        on_step: &StepClick,
        on_chevron: &ChevronClick,
        on_root: impl Fn(&gtk::Widget) + 'static,
        each_step: &dyn Fn(usize, &gtk::Widget),
    ) {
        while let Some(child) = self.crumbs.first_child() {
            self.crumbs.remove(&child);
        }
        let steps: Rc<RefCell<Vec<gtk::Widget>>> = Rc::default();
        let (shown, all) = (Rc::clone(&steps), names.to_vec());
        let more = more_button(
            move || {
                let menu = gio::Menu::new();
                let steps = shown.borrow();
                for (index, name) in
                    all.iter().enumerate().filter(|(i, _)| steps.get(*i).is_some_and(overflow::left_out))
                {
                    menu.append(Some(name), Some(&format!("win.go-step({index})")));
                }
                menu
            },
            // PART_ItemEllipsisDropDownMenuFlyout: a MenuFlyout with its animation on (BreadcrumbBar.xaml 140-143)
            Opening::Unrolled,
            |_| {}, // Placement="Bottom": centred
        );
        more.add_css_class("explorer-crumb-ellipsis");
        self.crumbs.append(&more);
        // Files' root item: Home's picture, which goes there, and what is there
        while let Some(child) = self.root.first_child() {
            self.root.remove(&child);
        }
        let picture = gtk::Image::from_icon_name(icons::HOME);
        picture.set_pixel_size(ROOT_PICTURE);
        picture.set_halign(gtk::Align::Center);
        picture.set_valign(gtk::Align::Center);
        let root = gtk::Button::builder().child(&picture).build();
        root.add_css_class("explorer-crumb-root");
        root.set_valign(gtk::Align::Center);
        root.set_tooltip_text(Some(strings::HOME));
        root.update_property(&[gtk::accessible::Property::Label(strings::HOME)]);
        root.set_action_name(Some("win.go-home"));
        self.root.append(&root);
        let chevron = icon_button("glyph.chevron", strings::HOME, None);
        chevron.add_css_class("explorer-crumb-chevron");
        chevron.set_tooltip_text(None);
        chevron.update_property(&[gtk::accessible::Property::Label(&format!("{} ›", strings::HOME))]);
        chevron.connect_clicked(move |button| on_root(button.upcast_ref()));
        self.root.append(&chevron);
        for (index, name) in names.iter().enumerate() {
            let label = gtk::Label::new(Some(name));
            label.set_ellipsize(gtk::pango::EllipsizeMode::End);
            let step = gtk::Button::builder().child(&label).build();
            step.update_property(&[gtk::accessible::Property::Label(name)]);
            step.add_css_class("explorer-crumb");
            step.set_valign(gtk::Align::Center);
            let go = Rc::clone(on_step);
            step.connect_clicked(move |_| go(index));
            each_step(index, step.upcast_ref());
            steps.borrow_mut().push(step.clone().upcast());
            self.crumbs.append(&step);
            let chevron = icon_button("glyph.chevron", name, None);
            chevron.add_css_class("explorer-crumb-chevron");
            chevron.set_tooltip_text(None);
            chevron.update_property(&[gtk::accessible::Property::Label(&format!("{name} ›"))]);
            let open = Rc::clone(on_chevron);
            chevron.connect_clicked(move |button| open(index, button.upcast_ref()));
            self.crumbs.append(&chevron);
        }
    }
}

/// NavigationToolbar.xaml's `RootItem`.
const ROOT_PICTURE: i32 = 16;

/// A breadcrumb step was clicked (its index).
pub type StepClick = Rc<dyn Fn(usize)>;
/// A breadcrumb's chevron was clicked (its index, the chevron).
pub type ChevronClick = Rc<dyn Fn(usize, &gtk::Widget)>;

/// The least of the tab strip that is shown.
const STRIP_LEAST: i32 = 100;

/// The navigation toolbar.
pub struct NavBar {
    /// The bar.
    pub widget: gtk::Box,
    /// Back.
    pub back: gtk::Button,
    /// Forward.
    pub forward: gtk::Button,
    /// The Omnibar.
    pub omnibar: Omnibar,
    narrow: [gtk::Widget; 3],
    more: gtk::MenuButton,
    /// Shows the sidebar over the content in a narrow window.
    pub sidebar: gtk::ToggleButton,
    /// The status center's button.
    pub status: gtk::MenuButton,
    /// Its picture: the icon, or the running operations' progress ring.
    pub ring: Rc<Ring>,
}

impl NavBar {
    /// The bar.
    #[must_use]
    pub fn new() -> Self {
        let widget = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        widget.add_css_class("explorer-navbar");
        let back = icon_button("NavBack", strings::BACK, Some("win.back"));
        let forward = icon_button("NavForward", strings::FORWARD, Some("win.forward"));
        let up = icon_button("NavUp", strings::UP, Some("win.up"));
        let refresh = icon_button("Refresh", strings::REFRESH, Some("win.refresh"));
        // `SidebarPaneToggleButton`: the GlobalNavigationButton glyph, first in the bar, in a window narrower than 641
        let sidebar =
            gtk::ToggleButton::builder().icon_name(icons::name("glyph.globalnavigation")).visible(false).build();
        sidebar.add_css_class("explorer-pane-toggle");
        sidebar.set_valign(gtk::Align::Center);
        sidebar.set_tooltip_text(Some(strings::TOGGLE_SIDEBAR));
        sidebar.update_property(&[gtk::accessible::Property::Label(strings::TOGGLE_SIDEBAR)]);
        sidebar.add_css_class("explorer-nav-button");
        widget.append(&sidebar);
        let more = more_button(
            || menu(&[(strings::FORWARD, "win.forward"), (strings::UP, "win.up"), (strings::REFRESH, "win.refresh")]),
            // FlyoutButton's MenuFlyout, its animation on, Placement="BottomEdgeAlignedLeft" (NavigationToolbar.xaml
            // 150-176)
            Opening::Unrolled,
            edge_aligned_left,
        );
        more.add_css_class("explorer-nav-button");
        more.add_css_class("explorer-nav-more");
        more.set_visible(false);
        for button in [&back, &forward, &up, &refresh] {
            button.add_css_class("explorer-nav-button");
            widget.append(button);
            if button == &back {
                widget.append(&more); // where Files has it
            }
        }
        let narrow = [forward.clone().upcast(), up.clone().upcast(), refresh.clone().upcast()];
        let omnibar = Omnibar::new();
        widget.append(&omnibar.widget);
        let ring = Ring::new();
        let status = gtk::MenuButton::builder().child(&ring.widget).build();
        status.add_css_class("explorer-nav-button");
        status.set_valign(gtk::Align::Center);
        status.set_tooltip_text(Some(strings::STATUS_CENTER));
        status.update_property(&[gtk::accessible::Property::Label(strings::STATUS_CENTER)]);
        widget.append(&status);
        Self { widget, back, forward, omnibar, narrow, more, sidebar, status, ring }
    }

    /// Show Forward, Up and Refresh, or keep them under "See more" (Files' `NavigationStates`).
    pub fn set_narrow(&self, narrow: bool) {
        for button in &self.narrow {
            button.set_visible(!narrow);
        }
        self.more.set_visible(narrow);
    }
}

/// The command toolbar (Files' default `ToolbarSections`: New, Cut, Copy, Paste, Rename, Share, Delete,
/// Properties; the Recycle Bin's own buttons; then Selection, Sort and Layout).
pub struct CommandBar {
    /// The bar.
    pub widget: gtk::Box,
    /// The Recycle Bin's buttons (shown there only).
    pub recycle_bin: gtk::Box,
    /// The ordinary buttons (hidden in the Recycle Bin, as Files' context sections replace them).
    pub ordinary: gtk::Box,
    /// The Layout button's flyout (TB-06).
    pub layout: LayoutFlyout,
    /// The Layout button's icon: the layout shown's (`ViewModel.LayoutThemedIcon`).
    layout_icon: gtk::Image,
}

fn menu(items: &[(&str, &str)]) -> gio::Menu {
    let menu = gio::Menu::new();
    for (label, action) in items {
        menu.append(Some(label), Some(action));
    }
    menu
}

/// A menu of `RadioMenuFlyoutItem`s (one of them chosen: the bullet shows which).
#[must_use]
pub fn radio_menu(items: &[(&str, &str)]) -> gio::Menu {
    let radios = gio::Menu::new();
    for (label, action) in items {
        let item = gio::MenuItem::new(Some(label), Some(action));
        item.set_attribute_value(menu::CHECK, Some(&menu::RADIO.to_variant()));
        radios.append_item(&item);
    }
    radios
}

/// Files' "Sort by" submenu (`SortByMenu`, `GetSortMenuItems`): the sort options, then the direction.
#[must_use]
pub fn sort_by_menu() -> gio::Menu {
    let by = gio::Menu::new();
    by.append_section(
        None,
        &radio_menu(&[
            (strings::NAME, "win.sort-by::name"),
            (strings::DATE_MODIFIED, "win.sort-by::modified"),
            (strings::DATE_CREATED, "win.sort-by::created"),
            (strings::TYPE, "win.sort-by::type"),
            (strings::SIZE, "win.sort-by::size"),
        ]),
    );
    by.append_section(
        None,
        &radio_menu(&[
            (strings::ASCENDING, "win.sort-direction::ascending"),
            (strings::DESCENDING, "win.sort-direction::descending"),
        ]),
    );
    by
}

impl CommandBar {
    /// The bar.
    #[must_use]
    pub fn new() -> Self {
        let widget = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        widget.add_css_class("explorer-toolbar");
        let new_menu = window::new_menu();
        let new = menu_button("New.Item", strings::NEW, &new_menu, true);
        // Toolbar.PopulateGroupFlyoutAsync: the kinds of new file are read as the menu opens (~/Templates changes)
        let shown = new_menu.clone();
        new.set_create_popup_func(move |button| {
            let fresh = window::new_menu();
            shown.remove_all();
            for index in 0..fresh.n_items() {
                shown.append_item(&gio::MenuItem::from_model(&fresh, index));
            }
            let popover = menu::popover(&shown, window::menu_keys, Opening::Unrolled);
            edge_aligned_left(&popover);
            button.set_popover(Some(&popover));
        });
        new.add_css_class("explorer-appbar-labelled");
        let mut items =
            vec![(new.upcast(), InMenu::Menu(strings::NEW, new_menu)), (separator().upcast(), InMenu::Nothing)];
        for (key, label, action) in [
            ("Cut", strings::CUT, "win.cut"),
            ("Copy", strings::COPY, "win.copy"),
            ("Paste", strings::PASTE, "win.paste"),
            ("Rename", strings::RENAME, "win.rename"),
            ("Delete", strings::DELETE, "win.delete"),
            ("Properties", strings::PROPERTIES, "win.properties"),
        ] {
            let button = icon_button(key, label, Some(action));
            button.set_icon_name(&icons::layered(key)); // a toolbar's ThemedIcon: in its layers (THEME-05)
            button.add_css_class("explorer-appbar");
            items.push((button.upcast(), InMenu::Action(label, action)));
        }
        let ordinary = fitting(items);
        let mut items = Vec::new();
        for (key, label, action) in [
            ("Actions.Delete", strings::EMPTY_RECYCLE_BIN, "win.empty-bin"),
            ("RestoreDeleted", strings::RESTORE_ALL, "win.restore-all"),
            ("RestoreDeleted", strings::RESTORE, "win.restore"),
        ] {
            let button = labelled_button(key, label, action);
            button.add_css_class("explorer-appbar-labelled");
            items.push((button.upcast(), InMenu::Action(label, action)));
        }
        let recycle_bin = fitting(items);
        recycle_bin.set_visible(false);
        let space = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        space.set_hexpand(true);
        let selection = menu(&[
            (strings::SELECT_ALL, "win.select-all"),
            (strings::INVERT_SELECTION, "win.invert-selection"),
            (strings::CLEAR_SELECTION, "win.clear-selection"),
        ]);
        // Toolbar.xaml's sort MenuFlyout: Sort by (its options and direction), then where folders go
        let sort = gio::Menu::new();
        let by = gio::MenuItem::new_submenu(Some(strings::SORT_BY), &sort_by_menu());
        let options = gio::Menu::new();
        options.append_item(&by);
        sort.append_section(None, &options);
        sort.append_section(
            None,
            &radio_menu(&[
                (strings::SORT_FOLDERS_FIRST, "win.sort-folders::folders"),
                (strings::SORT_FILES_FIRST, "win.sort-folders::files"),
                (strings::SORT_TOGETHER, "win.sort-folders::together"),
            ]),
        );
        let layout = LayoutFlyout::new(window::menu_keys);
        let layout_icon = gtk::Image::from_icon_name(&icons::name(LAYOUT_ICONS[0]));
        let layout_content = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        layout_content.add_css_class("explorer-appbar-content");
        layout_content.append(&layout_icon);
        let layout_button = gtk::MenuButton::builder().child(&layout_content).popover(&layout.popover).build();
        layout_button.set_tooltip_text(Some(strings::LAYOUT));
        layout_button.update_property(&[gtk::accessible::Property::Label(strings::LAYOUT)]);
        // Files shows these without their labels (Toolbar.xaml: LabelPosition="Collapsed", MinWidth 46)
        let selection_button = menu_button("SelectMultiple", strings::SELECTION, &selection, false);
        let sort_button = menu_button("Sorting", strings::SORT, &sort, false);
        for button in [&selection_button, &sort_button, &layout_button] {
            button.add_css_class("explorer-appbar-labelled");
            button.add_css_class("explorer-appbar-options");
        }
        widget.append(&ordinary);
        widget.append(&recycle_bin);
        widget.append(&space);
        widget.append(&selection_button);
        widget.append(&sort_button);
        widget.append(&layout_button);
        Self { widget, recycle_bin, ordinary, layout, layout_icon }
    }

    /// Follow the layout shown (Details or Grid) and the sizes chosen: the button's icon and the flyout.
    pub fn show_layout(&self, grid: bool, details_size: usize, grid_size: usize) {
        self.layout_icon.set_icon_name(Some(&icons::name(LAYOUT_ICONS[usize::from(grid)])));
        self.layout.show(grid, details_size, grid_size);
    }

    /// Show the Recycle Bin's buttons (in the Recycle Bin) or the ordinary ones.
    pub fn in_recycle_bin(&self, inside: bool) {
        self.recycle_bin.set_visible(inside);
        self.ordinary.set_visible(!inside);
    }
}

/// The Layout button's icons: Details', Grid's (`LayoutThemedIcon`).
const LAYOUT_ICONS: [&str; 2] = ["IconLayout.Details", "IconLayout.Grid"];

fn separator() -> gtk::Separator {
    let separator = gtk::Separator::new(gtk::Orientation::Vertical);
    separator.add_css_class("explorer-appbar-separator");
    separator
}

/// The status bar (STAT-01).
pub struct StatusBar {
    /// The bar.
    pub widget: gtk::Box,
    /// "12 items".
    pub count: gtk::Label,
    /// "3 items selected 1.2 MiB".
    pub selected: gtk::Label,
}

impl StatusBar {
    /// The bar.
    #[must_use]
    pub fn new() -> Self {
        let widget = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        widget.add_css_class("explorer-statusbar");
        let count = gtk::Label::new(None);
        count.set_ellipsize(gtk::pango::EllipsizeMode::End);
        let selected = gtk::Label::new(None);
        selected.set_ellipsize(gtk::pango::EllipsizeMode::End);
        widget.append(&count);
        widget.append(&selected);
        Self { widget, count, selected }
    }

    /// Show `items` items, `chosen` selected of `size` bytes (None: folders among them, so no size).
    /// `folders`: how many of the items are folders, when they are counted apart (`UpdateStatusBarItemCount`; an empty
    /// folder is counted in all).
    pub fn show(&self, items: usize, folders: Option<usize>, chosen: usize, size: Option<String>) {
        let n = i64::try_from(items).unwrap_or(i64::MAX);
        match folders.filter(|_| items > 0) {
            Some(folders) => {
                let folders = i64::try_from(folders).unwrap_or(i64::MAX);
                self.count.set_text(&strings::format(strings::FILES_AND_FOLDERS, &[n - folders, folders]));
            }
            None => {
                self.count.set_text(&format!("{} {}", strings::grouped(n), strings::format(strings::ITEMS, &[n])));
            }
        }
        if chosen == 0 {
            self.selected.set_text("");
        } else {
            let text = strings::format(strings::SELECTED_ITEMS, &[i64::try_from(chosen).unwrap_or(i64::MAX)]);
            self.selected.set_text(&size.map_or_else(|| text.clone(), |s| format!("{text}, {s}")));
        }
    }
}
