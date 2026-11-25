// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The window's frame, translated from Files' `MainPage.xaml`, `TabBar.xaml`, `NavigationToolbar.xaml`,
//! `Toolbar.xaml` and `StatusBar.xaml`: the tab strip drawn in the title bar with the caption buttons (WIN-01,
//! WIN-02, TAB-01), the navigation toolbar with the Omnibar (NAV-01…05, NAV-09), the command toolbar (TB-02,
//! TB-04, TB-06, TB-07) and the status bar (STAT-01). Buttons run the window's actions (`win.*`), so the toolbar,
//! the menus and the keys share one implementation.

use gtk::gio;
use gtk::prelude::*;

use crate::icons;
use crate::menu;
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

/// A toolbar button with icon and label (`AppBarButton` with a label).
#[must_use]
pub fn labelled_button(icon_key: &str, label: &str, action: &str) -> gtk::Button {
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    content.add_css_class("explorer-appbar-content");
    content.append(&gtk::Image::from_icon_name(&icons::name(icon_key)));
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
    content.append(&gtk::Image::from_icon_name(&icons::name(icon_key)));
    if show_label {
        content.append(&gtk::Label::new(Some(label)));
    }
    let button = gtk::MenuButton::builder().child(&content).popover(&menu::popover(menu, window::menu_keys)).build();
    button.set_tooltip_text(Some(label));
    button.update_property(&[gtk::accessible::Property::Label(label)]);
    button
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
        bar.append(&tabs);
        bar.append(&add);
        bar.append(&space);
        bar.append(&minimise);
        bar.append(&maximise);
        bar.append(&close);
        let widget = gtk::WindowHandle::builder().child(&bar).build();
        Self { widget, tabs, maximise }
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
        crumbs.add_css_class("explorer-breadcrumbs");
        crumbs.set_valign(gtk::Align::Center);
        let crumb_area = gtk::Box::new(gtk::Orientation::Horizontal, 0);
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
        Self { widget, mode, crumbs, path, search }
    }

    /// Show `steps` (name, action target place index) as breadcrumbs: each step a button, with a chevron between
    /// them; `on_step(index)` and `on_chevron(index, widget)` say which was clicked.
    pub fn show_steps(&self, names: &[String], on_step: &StepClick, on_chevron: &ChevronClick) {
        while let Some(child) = self.crumbs.first_child() {
            self.crumbs.remove(&child);
        }
        let shown_from = names.len().saturating_sub(MAX_STEPS);
        if shown_from > 0 {
            let more = icon_button("glyph.more", "…", None);
            more.add_css_class("explorer-crumb-ellipsis");
            let menu = gio::Menu::new();
            for (index, name) in names.iter().enumerate().take(shown_from) {
                menu.append(Some(name), Some(&format!("win.go-step({index})")));
            }
            let popover = menu::popover(&menu, menu::no_keys);
            popover.set_parent(&more);
            let child = popover.downgrade();
            more.connect_destroy(move |_| {
                if let Some(popover) = child.upgrade() {
                    popover.unparent(); // a popover is not a child GTK takes down with its parent
                }
            });
            more.connect_clicked(move |_| popover.popup());
            self.crumbs.append(&more);
        }
        for (index, name) in names.iter().enumerate().skip(shown_from) {
            let step = gtk::Button::with_label(name);
            step.add_css_class("explorer-crumb");
            step.set_valign(gtk::Align::Center);
            let go = std::rc::Rc::clone(on_step);
            step.connect_clicked(move |_| go(index));
            self.crumbs.append(&step);
            let chevron = icon_button("glyph.chevron", name, None);
            chevron.add_css_class("explorer-crumb-chevron");
            chevron.set_tooltip_text(None);
            chevron.update_property(&[gtk::accessible::Property::Label(&format!("{name} ›"))]);
            let open = std::rc::Rc::clone(on_chevron);
            chevron.connect_clicked(move |button| open(index, button.upcast_ref()));
            self.crumbs.append(&chevron);
        }
    }
}

/// A breadcrumb step was clicked (its index).
pub type StepClick = std::rc::Rc<dyn Fn(usize)>;
/// A breadcrumb's chevron was clicked (its index, the chevron).
pub type ChevronClick = std::rc::Rc<dyn Fn(usize, &gtk::Widget)>;

/// Breadcrumbs shown before the rest go under "…" (NAV-04).
pub const MAX_STEPS: usize = 6;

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
    /// The status center's button.
    pub status: gtk::MenuButton,
    /// Its progress ring (a level bar drawn round by the style).
    pub progress: gtk::ProgressBar,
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
        for button in [&back, &forward, &up, &refresh] {
            button.add_css_class("explorer-nav-button");
            widget.append(button);
        }
        let omnibar = Omnibar::new();
        widget.append(&omnibar.widget);
        let progress = gtk::ProgressBar::new();
        progress.add_css_class("explorer-status-progress");
        progress.set_visible(false);
        let status_content = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        status_content.append(&gtk::Image::from_icon_name(&icons::name("StatusCenter")));
        status_content.append(&progress);
        let status = gtk::MenuButton::builder().child(&status_content).build();
        status.add_css_class("explorer-nav-button");
        status.set_valign(gtk::Align::Center);
        status.set_tooltip_text(Some(strings::STATUS_CENTER));
        status.update_property(&[gtk::accessible::Property::Label(strings::STATUS_CENTER)]);
        widget.append(&status);
        Self { widget, back, forward, omnibar, status, progress }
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
}

fn menu(items: &[(&str, &str)]) -> gio::Menu {
    let menu = gio::Menu::new();
    for (label, action) in items {
        menu.append(Some(label), Some(action));
    }
    menu
}

impl CommandBar {
    /// The bar.
    #[must_use]
    pub fn new() -> Self {
        let widget = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        widget.add_css_class("explorer-toolbar");
        let ordinary = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let new_menu = menu(&[(strings::FOLDER, "win.new-folder"), (strings::NEW_FILE, "win.new-file")]);
        let new = menu_button("New.Item", strings::NEW, &new_menu, true);
        new.add_css_class("explorer-appbar-labelled");
        ordinary.append(&new);
        ordinary.append(&separator());
        for (key, label, action) in [
            ("Cut", strings::CUT, "win.cut"),
            ("Copy", strings::COPY, "win.copy"),
            ("Paste", strings::PASTE, "win.paste"),
            ("Rename", strings::RENAME, "win.rename"),
            ("Delete", strings::DELETE, "win.delete"),
            ("Properties", strings::PROPERTIES, "win.properties"),
        ] {
            let button = icon_button(key, label, Some(action));
            button.add_css_class("explorer-appbar");
            ordinary.append(&button);
        }
        let recycle_bin = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        recycle_bin.set_visible(false);
        for (key, label, action) in [
            ("Actions.Delete", strings::EMPTY_RECYCLE_BIN, "win.empty-bin"),
            ("RestoreDeleted", strings::RESTORE_ALL, "win.restore-all"),
            ("RestoreDeleted", strings::RESTORE, "win.restore"),
        ] {
            let button = labelled_button(key, label, action);
            button.add_css_class("explorer-appbar-labelled");
            recycle_bin.append(&button);
        }
        let space = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        space.set_hexpand(true);
        let selection = menu(&[
            (strings::SELECT_ALL, "win.select-all"),
            (strings::INVERT_SELECTION, "win.invert-selection"),
            (strings::CLEAR_SELECTION, "win.clear-selection"),
        ]);
        let sort = gio::Menu::new();
        let by = menu(&[
            (strings::NAME, "win.sort-by::name"),
            (strings::DATE_MODIFIED, "win.sort-by::modified"),
            (strings::DATE_CREATED, "win.sort-by::created"),
            (strings::TYPE, "win.sort-by::type"),
            (strings::SIZE, "win.sort-by::size"),
        ]);
        sort.append_section(None, &by);
        sort.append_section(
            None,
            &menu(&[
                (strings::ASCENDING, "win.sort-direction::ascending"),
                (strings::DESCENDING, "win.sort-direction::descending"),
            ]),
        );
        sort.append_section(
            None,
            &menu(&[
                (strings::SORT_FOLDERS_FIRST, "win.sort-folders::folders"),
                (strings::SORT_FILES_FIRST, "win.sort-folders::files"),
                (strings::SORT_TOGETHER, "win.sort-folders::together"),
            ]),
        );
        let layout = gio::Menu::new();
        layout.append_section(
            None,
            &menu(&[(strings::DETAILS, "win.layout::details"), (strings::GRID, "win.layout::grid")]),
        );
        layout.append_section(
            None,
            &menu(&[(strings::HIDDEN_ITEMS, "win.show-hidden"), (strings::SHOW_DOT_FILES, "win.show-dot-files")]),
        );
        let selection_button = menu_button("SelectMultiple", strings::SELECTION, &selection, false);
        let sort_button = menu_button("Sorting", strings::SORT, &sort, true);
        let layout_button = menu_button("IconLayout.Details", strings::LAYOUT, &layout, true);
        for button in [&selection_button, &sort_button, &layout_button] {
            button.add_css_class("explorer-appbar-labelled");
        }
        widget.append(&ordinary);
        widget.append(&recycle_bin);
        widget.append(&space);
        widget.append(&selection_button);
        widget.append(&sort_button);
        widget.append(&layout_button);
        Self { widget, recycle_bin, ordinary }
    }

    /// Show the Recycle Bin's buttons (in the Recycle Bin) or the ordinary ones.
    pub fn in_recycle_bin(&self, inside: bool) {
        self.recycle_bin.set_visible(inside);
        self.ordinary.set_visible(!inside);
    }
}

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
        let selected = gtk::Label::new(None);
        widget.append(&count);
        widget.append(&selected);
        Self { widget, count, selected }
    }

    /// Show `items` items, `chosen` selected of `size` bytes (None: folders among them, so no size).
    pub fn show(&self, items: usize, chosen: usize, size: Option<String>) {
        let n = i64::try_from(items).unwrap_or(i64::MAX);
        self.count.set_text(&format!("{} {}", strings::grouped(n), strings::format(strings::ITEMS, &[n])));
        if chosen == 0 {
            self.selected.set_text("");
        } else {
            let text = strings::format(strings::SELECTED_ITEMS, &[i64::try_from(chosen).unwrap_or(i64::MAX)]);
            self.selected.set_text(&size.map_or_else(|| text.clone(), |s| format!("{text}, {s}")));
        }
    }
}
