// SPDX-License-Identifier: MPL-2.0
// Copyright (c) Files Community
// Copyright (c) 2026 Randy Northrup
//
// This Source Code Form is subject to the terms of the Mozilla Public License, v. 2.0. If a copy of the MPL was
// not distributed with this file, You can obtain one at https://mozilla.org/MPL/2.0/.
//
// Translated from files-community/Files 802ee68: src/Files.App/Views/Settings/SettingsPage.xaml (MPL-2.0)
// Translated from files-community/Files 802ee68: src/Files.App/Views/Settings/SettingsPage.xaml.cs (MPL-2.0)
// Translated from files-community/Files 802ee68: src/Files.App/ViewModels/Settings/SettingsPageViewModel.cs (MPL-2.0)
// Translated from files-community/Files 802ee68: src/Files.App/ViewModels/Settings/SettingsSearchIndexer.cs (MPL-2.0)
// Translated from files-community/Files 802ee68: src/Files.App/ViewModels/Settings/SettingsSearchResult.cs (MPL-2.0)

//! Settings (SET-00, KEY-34, SB-15): Files' `SettingsPage`, shown in a tab of its own (`OpenSettingsAction` opens a
//! new tab at "Settings"). A sidebar of its pages (a `SidebarView` of 240, not resizable; each page's `ThemedIcon`
//! filled while it is the one shown; icons alone below a page width of 600) beside the page, and the Omnibar's search
//! finds settings: every term of what is typed must be in a card's page, expander and header
//! (`SettingsSearchIndexer`'s haystack), and each result is a card that goes to the setting.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::glib;
use gtk::prelude::*;

use crate::icons;
use crate::services::Services;
use crate::settings_pages::{self, Drawn, Kind, Page, Part};
use crate::strings;

/// `SettingsSearchResult.DisplayPath`'s separator.
const PATH_SEPARATOR: &str = " \u{203a} ";
/// How far into the view a found setting is brought (`VerticalAlignmentRatio` 0.2).
const FOUND_AT: f64 = 0.2;

/// One entry of the search index (`SettingsSearchResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Its page.
    pub page: Kind,
    /// Its page's name.
    pub page_name: &'static str,
    /// The expander it is in, if any.
    pub parent: Option<&'static str>,
    /// Its header.
    pub header: &'static str,
}

impl Entry {
    /// What a result says under its header: "Appearance", or "General › Widgets".
    #[must_use]
    pub fn display_path(&self) -> String {
        self.parent
            .map_or_else(|| self.page_name.to_owned(), |parent| format!("{}{PATH_SEPARATOR}{parent}", self.page_name))
    }

    fn haystack(&self) -> String {
        match self.parent {
            Some(parent) => format!("{} {parent} {}", self.page_name, self.header),
            None => format!("{} {}", self.page_name, self.header),
        }
    }
}

/// `SettingsSearchIndexer.BuildIndex`: every card and expander with a header, page by page, an expander before its
/// items.
#[must_use]
pub fn index(pages: &[Page]) -> Vec<Entry> {
    let mut found = Vec::new();
    for page in pages {
        let entry = |parent, header| Entry { page: page.kind, page_name: page.title, parent, header };
        for part in &page.parts {
            match part {
                Part::Section(_) => {}
                Part::Card(card) => found.push(entry(None, card.header)),
                Part::Expander(card, _, items) => {
                    found.push(entry(None, card.header));
                    found.extend(items.iter().map(|item| entry(Some(card.header), item.header)));
                }
            }
        }
    }
    found
}

/// `UpdateSearchResults`: the entries that hold every term of `query` (split on spaces), ignoring case, in order.
#[must_use]
pub fn search<'a>(entries: &'a [Entry], query: &str) -> Vec<&'a Entry> {
    let terms: Vec<String> = query.split(' ').map(str::trim).filter(|t| !t.is_empty()).map(str::to_lowercase).collect();
    if terms.is_empty() {
        return Vec::new();
    }
    entries.iter().filter(|e| terms.iter().all(|term| e.haystack().to_lowercase().contains(term))).collect()
}

/// The Settings page of a tab.
pub struct SettingsPage {
    /// The page (sidebar and content).
    pub widget: gtk::Overlay,
    services: Rc<Services>,
    pages: Vec<Page>,
    entries: Vec<Entry>,
    nav: gtk::ListBox,
    title: gtk::Label,
    scroller: gtk::ScrolledWindow,
    frame: gtk::Stack,
    results: gtk::Box,
    drawn: RefCell<Vec<(Kind, Drawn)>>,
    selected: Cell<Kind>,
    me: RefCell<std::rc::Weak<SettingsPage>>,
}

impl SettingsPage {
    /// A Settings page following `services`.
    pub fn new(services: &Rc<Services>) -> Rc<Self> {
        let pages = settings_pages::pages();
        let entries = index(&pages);
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        row.add_css_class("explorer-settings");
        row.set_layout_manager(Some(crate::card_layout::PageLayout::new())); // the sidebar 240 or 56 by the width
        row.update_property(&[gtk::accessible::Property::Label(strings::SETTINGS)]);
        let widget = gtk::Overlay::builder().child(&row).hexpand(true).vexpand(true).build();
        let pane = gtk::Box::new(gtk::Orientation::Vertical, 0);
        pane.add_css_class("explorer-settings-pane");
        pane.add_css_class("explorer-sidebar-pane");
        let title = gtk::Label::new(Some(strings::SETTINGS));
        title.add_css_class("explorer-settings-header");
        title.set_xalign(0.0);
        title.set_ellipsize(gtk::pango::EllipsizeMode::End); // the compact sidebar is narrower than its text
        pane.append(&title);
        let nav = gtk::ListBox::new();
        nav.add_css_class("explorer-sidebar");
        nav.set_selection_mode(gtk::SelectionMode::None);
        nav.update_property(&[gtk::accessible::Property::Label(strings::SETTINGS)]);
        pane.append(&nav);
        let frame = gtk::Stack::new();
        frame.set_hhomogeneous(false);
        frame.set_vhomogeneous(false);
        let results = gtk::Box::new(gtk::Orientation::Vertical, 0);
        results.add_css_class("explorer-settings-page");
        frame.add_named(&results, Some(RESULTS));
        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        content.add_css_class("explorer-settings-content");
        content.append(&frame);
        let scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .hexpand(true)
            .vexpand(true)
            .child(&content)
            .build();
        row.append(&pane);
        row.append(&scroller);
        let this = Rc::new(Self {
            widget,
            services: Rc::clone(services),
            pages,
            entries,
            nav,
            title,
            scroller,
            frame,
            results,
            drawn: RefCell::default(),
            selected: Cell::new(Kind::General),
            me: RefCell::default(),
        });
        this.me.replace(Rc::downgrade(&this));
        this.fill_nav();
        this.go(Kind::General);
        this.follow();
        this
    }

    fn fill_nav(&self) {
        for page in &self.pages {
            let content = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            content.add_css_class("explorer-sidebar-item");
            let image = gtk::Image::from_icon_name(&icons::name(page.icon));
            image.set_pixel_size(NAV_ICON);
            let label = gtk::Label::new(Some(page.title));
            label.set_xalign(0.0);
            label.set_ellipsize(gtk::pango::EllipsizeMode::End); // the compact sidebar is narrower than its text
            content.append(&image);
            content.append(&label);
            let row = gtk::ListBoxRow::builder().child(&content).build();
            row.update_property(&[gtk::accessible::Property::Label(page.title)]);
            row.set_tooltip_text(Some(page.title));
            self.nav.append(&row);
        }
        let weak = self.me.borrow().clone();
        self.nav.connect_row_activated(move |_, row| {
            let (Some(page), Ok(index)) = (weak.upgrade(), usize::try_from(row.index())) else { return };
            let Some(kind) = page.pages.get(index).map(|p| p.kind) else { return };
            // SettingsSidebar_ItemInvoked: the search ends, the page goes to its top
            page.scroller.vadjustment().set_value(0.0);
            page.go(kind);
        });
    }

    /// Follow the settings (a change in another window, the config file) and the page's width.
    fn follow(&self) {
        let weak = self.me.borrow().clone();
        self.services.listen(move |change| {
            let Some(page) = weak.upgrade() else { return glib::ControlFlow::Break };
            if change == crate::services::Change::Options {
                for (_, drawn) in page.drawn.borrow().iter() {
                    (drawn.refresh)();
                }
            }
            glib::ControlFlow::Continue
        });
        let weak = self.me.borrow().clone();
        let sizer = gtk::DrawingArea::builder().can_target(false).accessible_role(gtk::AccessibleRole::None).build();
        sizer.connect_resize(move |_, width, _| {
            let weak = weak.clone();
            glib::idle_add_local_full(glib::Priority::HIGH, move || {
                if let Some(page) = weak.upgrade() {
                    page.set_compact(width < crate::card_layout::EXPANDED_FROM);
                }
                glib::ControlFlow::Break
            });
        });
        self.widget.add_overlay(&sizer); // as wide as the page
    }

    /// The sidebar's names and header shown (`ExpandedSidebarState`), or its icons alone (`CompactSidebarState`).
    fn set_compact(&self, compact: bool) {
        self.title.set_visible(!compact);
        let rows = std::iter::successors(self.nav.first_child(), gtk::Widget::next_sibling);
        for row in rows {
            let label = row.first_child().and_then(|c| c.last_child());
            if let Some(label) = label {
                label.set_visible(!compact);
            }
        }
    }

    /// Show the page of `kind` (`NavigateTo`): its icon filled, and the others outlined.
    pub fn go(&self, kind: Kind) {
        self.selected.set(kind);
        if !self.drawn.borrow().iter().any(|(k, _)| *k == kind)
            && let Some(page) = self.pages.iter().find(|p| p.kind == kind)
        {
            let drawn = settings_pages::draw(page, &self.services);
            self.frame.add_child(&drawn.widget);
            self.drawn.borrow_mut().push((kind, drawn));
        }
        if let Some((_, drawn)) = self.drawn.borrow().iter().find(|(k, _)| *k == kind) {
            self.frame.set_visible_child(&drawn.widget);
        }
        let rows = std::iter::successors(self.nav.first_child(), gtk::Widget::next_sibling);
        for (row, page) in rows.zip(&self.pages) {
            let current = page.kind == kind;
            if current {
                row.add_css_class(CURRENT);
            } else {
                row.remove_css_class(CURRENT);
            }
            row.update_state(&[gtk::accessible::State::Selected(Some(current))]);
            if let Some(image) = row.first_child().and_then(|c| c.first_child()).and_downcast::<gtk::Image>() {
                let name = if current { icons::filled(page.icon) } else { icons::name(page.icon) };
                image.set_icon_name(Some(&name));
            }
        }
    }

    /// `ApplySearchQuery`: what is typed in the Omnibar's search while Settings is shown; nothing typed ends the search.
    pub fn apply_search(&self, query: &str) {
        if query.trim().is_empty() {
            self.go(self.selected.get());
            return;
        }
        while let Some(child) = self.results.first_child() {
            self.results.remove(&child);
        }
        let heading = gtk::Label::new(Some(&strings::with_texts(strings::SEARCH_RESULTS_FOR, &[query])));
        heading.add_css_class("explorer-settings-results-heading");
        heading.set_xalign(0.0);
        heading.set_ellipsize(gtk::pango::EllipsizeMode::End);
        self.results.append(&heading);
        let found = search(&self.entries, query);
        if found.is_empty() {
            let none = gtk::Label::new(Some(strings::NO_SETTINGS_FOUND));
            none.add_css_class("explorer-settings-no-results");
            none.set_xalign(0.0);
            self.results.append(&none);
        }
        for entry in found {
            self.results.append(&self.result_card(entry));
        }
        self.frame.set_visible_child(&self.results);
        self.scroller.vadjustment().set_value(0.0);
    }

    /// A result: a clickable card of the setting's header and where it is.
    fn result_card(&self, entry: &Entry) -> gtk::Button {
        let text = gtk::Box::new(gtk::Orientation::Vertical, 0);
        text.add_css_class("explorer-settings-card-text");
        text.set_hexpand(true);
        for (words, class) in [
            (entry.header.to_owned(), "explorer-settings-card-header"),
            (entry.display_path(), "explorer-settings-card-description"),
        ] {
            let label = gtk::Label::new(Some(&words));
            label.add_css_class(class);
            label.set_xalign(0.0);
            text.append(&label);
        }
        let button = gtk::Button::builder().child(&text).build();
        button.add_css_class("explorer-settings-card");
        button.update_property(&[gtk::accessible::Property::Label(entry.header)]);
        let (weak, entry) = (self.me.borrow().clone(), entry.clone());
        button.connect_clicked(move |_| {
            if let Some(page) = weak.upgrade() {
                page.jump_to(&entry);
            }
        });
        button
    }

    /// `JumpToSearchResultAsync`: the page of the setting, its expander opened, and the card brought into view.
    pub fn jump_to(&self, entry: &Entry) {
        self.go(entry.page);
        let drawn = self.drawn.borrow();
        let Some((_, page)) = drawn.iter().find(|(k, _)| *k == entry.page) else { return };
        if let Some((_, open)) = entry.parent.and_then(|parent| page.expanders.iter().find(|(h, _)| *h == parent)) {
            open(true);
        }
        let target = page.cards.iter().find(|(parent, header, _)| *parent == entry.parent && *header == entry.header);
        let Some((_, _, widget)) = target else { return };
        let (widget, scroller) = (widget.clone(), self.scroller.clone());
        // once the expander's items are laid out
        glib::timeout_add_local_once(std::time::Duration::from_millis(u64::from(EXPANDED_WAIT_MS)), move || {
            if let Some(content) = scroller.child()
                && let Some(point) = widget.compute_point(&content, &gtk::graphene::Point::new(0.0, 0.0))
            {
                let adjustment = scroller.vadjustment();
                let wanted = f64::from(point.y()) - adjustment.page_size() * FOUND_AT;
                adjustment.set_value(wanted.clamp(adjustment.lower(), adjustment.upper() - adjustment.page_size()));
            }
            widget.grab_focus();
        });
    }
}

/// The expander's opening, which Files waits for before it scrolls (`Task.Delay(350)`).
const EXPANDED_WAIT_MS: u32 = 350;
const NAV_ICON: i32 = 16;
const RESULTS: &str = "results";
const CURRENT: &str = "explorer-current";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_index_holds_every_card_with_its_page_and_expander() {
        let entries = index(&settings_pages::pages());
        let widgets = entries.iter().find(|e| e.header == strings::QUICK_ACCESS).unwrap();
        assert_eq!(widgets.display_path(), "General \u{203a} Widgets");
        let theme = entries.iter().find(|e| e.header == strings::THEME).unwrap();
        assert_eq!(theme.display_path(), "Appearance");
        assert!(entries.iter().any(|e| e.header == strings::WIDGETS && e.parent.is_none()), "an expander is found too");
    }

    #[test]
    fn every_term_must_be_found() {
        let entries = index(&settings_pages::pages());
        let headers = |query: &str| search(&entries, query).iter().map(|e| e.header).collect::<Vec<_>>();
        assert_eq!(headers("THEME"), vec![strings::THEME], "case is ignored");
        assert_eq!(headers("widgets drives"), vec![strings::DRIVES], "every term, in the page, expander and header");
        assert!(headers("drives").contains(&strings::DRIVES));
        assert_eq!(headers("no such setting"), Vec::<&str>::new());
        assert!(headers("   ").is_empty(), "nothing typed finds nothing");
    }
}
