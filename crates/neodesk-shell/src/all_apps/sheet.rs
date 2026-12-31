// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The All applications sheet: search, sort and category chips over a grid of app tiles, on a card whose back
//! shows only the favourites.
//!
//! Right-click (or the Menu key) on a tile offers Open, Add to/Remove from favorites, Pin to/Unpin from dock and
//! Uninstall… (with a confirmation bar; not offered for system apps). The star at the bottom flips the card to the
//! same view showing only favourites, and back. The dock places the card on its surface and runs the transition.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Duration;

use gio::prelude::*;
use gtk::prelude::*;
use neodesk_core::desktop_entries::App;
use neodesk_core::paths::XdgDirs;
use neodesk_core::restrictions::AccountRestrictions;

use super::model::{self, ALL, Sort};
use crate::apps::Apps;
use crate::dock::pins::{self, Roles};
use crate::packages::{self, PackageInfo, UninstallError};
use crate::state::{self, FAVORITES_FILE, Favorites, USAGE_FILE, Usage};
use crate::ui::warmup::Step;
use crate::ui::{a11y, flip, glass, style};

/// The card's width (its height follows what it holds: the grid's rows, the controls above and the footer).
pub const SHEET_WIDTH_PX: i32 = 840;
/// Tiles per row.
pub const GRID_COLUMNS: u32 = 6;
/// Rows of tiles in view: the grid's scroller is exactly this many rows tall, so every tile in view shows its label.
/// (The card was 620 px tall with the grid taking what was left, 3.7 rows: the fourth row's labels were cut off.)
pub const GRID_ROWS: i32 = 4;
const SECONDARY_BUTTON: u32 = 3;
/// The sheet's own styling, above the theme stylesheet.
pub const CSS: &str = "
.allapps-footer { border-top: 1px solid rgba(255, 255, 255, 0.12); padding-top: 10px; }
.allapps-star { background: none; border: none; min-width: 40px; min-height: 40px; }
.allapps-confirm { border-radius: 14px; padding: 10px 14px; background: rgba(232, 115, 124, 0.14);
                   border: 1px solid rgba(232, 115, 124, 0.55); }
.allapps-danger { background: #e8737c; color: #1a0f12; border-radius: 999px; padding: 4px 14px; }
.neodesk-sheet.allapps-content { background: none; border-color: transparent; backdrop-filter: none; }
";

/// Removes an app's package (on a worker thread: it waits for the administrator password).
pub type Uninstall = Arc<dyn Fn(&PackageInfo) -> Result<(), UninstallError> + Send + Sync>;

/// What the sheet needs from the rest of the desktop.
pub struct Env {
    /// Where the config, favourites and usage live.
    pub dirs: XdgDirs,
    /// Starts an app (its desktop file).
    pub launch: Rc<dyn Fn(&str)>,
    /// Removes an app's package.
    pub uninstall: Uninstall,
    /// Told the new pin list after Pin/Unpin.
    pub on_pins_changed: Rc<dyn Fn(Vec<String>)>,
    /// The installed apps, shared with the other surfaces.
    pub apps: Apps,
    /// Closes the sheet (an app was opened).
    pub close: Rc<dyn Fn()>,
}

/// Whether two apps render identically as a tile, without allocating.
fn same_app(a: &App, b: &App) -> bool {
    a.id == b.id
        && a.name == b.name
        && a.generic == b.generic
        && a.description == b.description
        && a.keywords == b.keywords
        && a.executable == b.executable
        && a.categories == b.categories
        && a.filename == b.filename
        && match (&a.icon, &b.icon) {
            (Some(x), Some(y)) => x.equal(Some(y)),
            (None, None) => true,
            _ => false,
        }
}

/// One side of the card: the same controls, showing all apps or only favourites.
struct Face {
    favorites_only: bool,
    /// The face: its glass plate with the content over it, in one cell.
    side: gtk::Grid,
    /// The face's glass (the sheet's background, rim and blur), drawn under the content.
    plate: gtk::Box,
    search: gtk::SearchEntry,
    sort_menu: gtk::DropDown,
    chip_row: gtk::Box,
    category_bar: gtk::Box,
    category_menu: gtk::DropDown,
    chips: Vec<(&'static str, gtk::ToggleButton)>,
    confirm: gtk::Box,
    grid: gtk::FlowBox,
    scroller: gtk::ScrolledWindow,
    empty: gtk::Label,
    star: gtk::Button,
    tiles: RefCell<Vec<(gtk::Button, App)>>,
}

struct Inner {
    env: Env,
    favorites: RefCell<Favorites>,
    usage: RefCell<Usage>,
    apps: RefCell<Vec<App>>,
    apps_stale: Cell<bool>,
    back_stale: Cell<bool>,
    packages: RefCell<HashMap<String, PackageInfo>>,
    catalogued: RefCell<Option<Vec<String>>>,
    query: RefCell<String>,
    category: RefCell<String>,
    sort: Cell<Sort>,
    faces: [Face; 2],
    card: flip::FlipCard,
    viewport_h: Cell<i32>,
    showing: Cell<bool>,
    _provider: gtk::CssProvider,
}

/// The sheet; [`AllApps::prepare_to_open`] refreshes the app list and turns the card to its front.
#[derive(Clone)]
pub struct AllApps {
    inner: Rc<Inner>,
}

const FRONT: usize = 0;
const BACK: usize = 1;

impl AllApps {
    /// Build the (hidden) sheet.
    #[must_use]
    pub fn new(env: Env) -> Self {
        let state_dir = env.dirs.state_dir();
        let faces = [Face::new(false), Face::new(true)];
        let card = flip::FlipCard::new(&faces[FRONT].side, &faces[BACK].side);
        card.set_size_request(SHEET_WIDTH_PX, -1);
        let inner = Rc::new(Inner {
            env,
            favorites: RefCell::new(Favorites::new(state_dir.join(FAVORITES_FILE))),
            usage: RefCell::new(Usage::new(state_dir.join(USAGE_FILE))),
            apps: RefCell::new(Vec::new()),
            apps_stale: Cell::new(true),
            back_stale: Cell::new(false),
            packages: RefCell::new(HashMap::new()),
            catalogued: RefCell::new(None),
            query: RefCell::new(String::new()),
            category: RefCell::new(ALL.to_owned()),
            sort: Cell::new(Sort::Name),
            faces,
            card,
            viewport_h: Cell::new(800),
            showing: Cell::new(false),
            _provider: style::add_provider(CSS, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1),
        });
        let weak = Rc::downgrade(&inner);
        inner.env.apps.connect_changed(move |_| {
            if let Some(inner) = weak.upgrade() {
                Self { inner }.apps_changed();
            }
        });
        let sheet = Self { inner };
        for index in [FRONT, BACK] {
            sheet.wire(index);
        }
        sheet
    }

    fn weak(&self) -> Weak<Inner> {
        Rc::downgrade(&self.inner)
    }

    fn wire(&self, index: usize) {
        let face = &self.inner.faces[index];
        let weak = self.weak();
        face.search.connect_search_changed(move |entry| {
            if let Some(inner) = weak.upgrade() {
                Self { inner }.searched(index, entry);
            }
        });
        let weak = self.weak();
        face.sort_menu.connect_selected_notify(move |menu| {
            if let Some(inner) = weak.upgrade() {
                let chosen = usize::try_from(menu.selected()).ok().and_then(|i| Sort::ALL.get(i).copied());
                if let Some(sort) = chosen {
                    inner.sort.set(sort);
                }
                Self { inner }.refresh();
            }
        });
        let weak = self.weak();
        face.category_menu.connect_selected_notify(move |menu| {
            if let Some(inner) = weak.upgrade() {
                let cats = model::categories();
                if let Some(chosen) = usize::try_from(menu.selected()).ok().and_then(|i| cats.get(i).copied())
                    && *inner.category.borrow() != chosen
                {
                    inner.category.replace(chosen.to_owned());
                    Self { inner }.refresh();
                }
            }
        });
        for (category, chip) in &face.chips {
            let weak = self.weak();
            let category = *category;
            chip.connect_toggled(move |_| {
                if let Some(inner) = weak.upgrade() {
                    Self { inner }.chose(index, category);
                }
            });
        }
        let weak = self.weak();
        face.star.connect_clicked(move |_| {
            if let Some(inner) = weak.upgrade() {
                Self { inner }.flip();
            }
        });
    }

    /// The card to put on the surface.
    #[must_use]
    pub fn card(&self) -> &flip::FlipCard {
        &self.inner.card
    }

    /// Whether the sheet is showing (the dock says so).
    #[must_use]
    pub fn is_showing(&self) -> bool {
        self.inner.showing.get()
    }

    /// The dock opened or closed the sheet.
    pub fn set_showing(&self, showing: bool) {
        self.inner.showing.set(showing);
    }

    /// Mark both faces as being drawn by the transition's growing glass (their own glass is not drawn), or not.
    ///
    /// Only the plates' opacity changes: a style class on the faces made GTK restyle every widget in them, which
    /// cost the first frame of each opening and closing about 10 ms (more with more apps).
    pub fn set_morphing(&self, morphing: bool) {
        for face in &self.inner.faces {
            face.plate.set_opacity(if morphing { 0.0 } else { 1.0 });
        }
    }

    /// Do the first open's slow work in advance: take the apps and build the grid, look the icons up (loaded on
    /// GTK's loader thread) at the scale `scale` gives, and measure the card; as steps of the start-up work.
    pub fn prepare_steps(&self, display: &gtk::gdk::Display, scale: impl Fn() -> i32 + 'static) -> Vec<Step> {
        let (front, back, looked_up, measured) = (self.weak(), self.weak(), self.weak(), self.weak());
        let display = display.clone();
        vec![
            Box::new(move || {
                crate::ui::warmup::name("All applications: apps read, front face built");
                if let Some(inner) = front.upgrade() {
                    let sheet = Self { inner };
                    sheet.read_apps();
                    sheet.sync(FRONT); // a face per step: both at once took 50 ms
                }
            }),
            Box::new(move || {
                crate::ui::warmup::name("All applications: back face built, rows fitted");
                if let Some(inner) = back.upgrade() {
                    let sheet = Self { inner };
                    sheet.sync(BACK);
                    sheet.fit_rows();
                }
            }),
            Box::new(move || {
                crate::ui::warmup::name("All applications: icons looked up");
                let Some(inner) = looked_up.upgrade() else { return };
                let icons = gtk::IconTheme::for_display(&display);
                let scale = scale();
                for app in inner.apps.borrow().iter() {
                    if let Some(icon) = &app.icon {
                        let _ = icons.lookup_by_gicon(
                            icon,
                            glass::TILE_ICON_PX,
                            scale,
                            gtk::TextDirection::None,
                            gtk::IconLookupFlags::PRELOAD,
                        );
                    }
                }
            }),
            Box::new(move || {
                crate::ui::warmup::name("All applications: card measured");
                if let Some(inner) = measured.upgrade() {
                    let _ = inner.card.measure(gtk::Orientation::Horizontal, -1);
                }
            }),
        ]
    }

    fn apps_changed(&self) {
        self.inner.apps_stale.set(true);
        if self.is_showing() {
            // an app installed or removed while the sheet shows appears or goes at once
            self.read_apps();
            self.refresh();
        }
    }

    fn read_apps(&self) {
        let apps = self.inner.env.apps.current().installed.clone();
        let files: Vec<String> = apps.iter().map(|a| a.filename.clone()).collect();
        self.inner.apps.replace(apps);
        self.inner.apps_stale.set(false);
        if self.inner.catalogued.borrow().as_ref() == Some(&files) {
            return;
        }
        self.inner.catalogued.replace(Some(files.clone()));
        let reading = files.clone();
        let catalogue = gio::spawn_blocking(move || packages::catalogue(&reading, &packages::run));
        let weak = self.weak();
        glib::spawn_future_local(async move {
            let Ok(found) = catalogue.await else { return };
            let Some(inner) = weak.upgrade() else { return };
            Self { inner }.packages_ready(&files, found);
        });
    }

    fn packages_ready(&self, files: &[String], found: Result<HashMap<String, PackageInfo>, String>) {
        if self.inner.catalogued.borrow().as_deref() != Some(files) {
            return; // read for an app list that has changed since; the newer read follows
        }
        match found {
            Ok(found) => {
                self.inner.packages.replace(found);
                if self.inner.sort.get() == Sort::Largest {
                    self.refresh();
                }
            }
            Err(error) => glib::g_warning!("neodesk-shell", "the apps' packages could not be read: {error}"),
        }
    }

    /// Adapt the sheet's width, tile columns, category bar, and maximum grid height to fit logical viewport
    /// `(screen_w, screen_h)` cleanly without ever clipping on portrait or 2x `HiDPI` monitors, while keeping
    /// standard `1280x800` desktop geometry and widget roles exact.
    pub fn fit_to_viewport(&self, screen_w: i32, screen_h: i32) {
        if screen_w <= 0 || screen_h <= 0 {
            return;
        }
        self.inner.viewport_h.set(screen_h);
        let compact = screen_w < 880;
        let target_w = if compact { (screen_w - 48).clamp(320, SHEET_WIDTH_PX) } else { SHEET_WIDTH_PX };
        self.inner.card.set_size_request(target_w, -1);
        let cols = if !compact {
            GRID_COLUMNS
        } else if target_w < 500 {
            3
        } else if target_w < 680 {
            4
        } else {
            GRID_COLUMNS
        };
        for face in &self.inner.faces {
            face.chip_row.set_visible(!compact);
            face.category_bar.set_visible(compact);
            face.grid.set_min_children_per_line(cols);
            face.grid.set_max_children_per_line(cols);
        }
        self.fit_rows();
    }

    /// Get ready to show: the current app list, an empty search, the front of the card, `reduced_motion` flips.
    pub fn prepare_to_open(&self, reduced_motion: bool) {
        let mut dirty = false;
        if self.inner.apps_stale.get() {
            self.read_apps();
            dirty = true;
            crate::trace::mark("all-apps: apps read (they had changed)");
        }
        if !self.inner.query.borrow().is_empty() {
            self.inner.query.replace(String::new());
            dirty = true;
        }
        for face in &self.inner.faces {
            if !face.search.text().is_empty() {
                face.search.set_text(""); // last time's search would otherwise filter the new list
                dirty = true;
            }
        }
        crate::trace::mark("all-apps: searches emptied");
        let card = &self.inner.card;
        if card.showing_back() {
            card.set_reduced_motion(true);
            card.flip();
        }
        card.set_reduced_motion(reduced_motion);
        if dirty {
            self.inner.back_stale.set(true);
        }
        let changed = self.sync(FRONT);
        if changed || self.inner.faces[FRONT].scroller.max_content_height() <= 0 {
            self.fit_rows();
        }
        crate::trace::mark("all-apps: grids refreshed");
    }

    /// Give the front's search the keyboard.
    pub fn focus_search(&self) {
        self.inner.faces[FRONT].search.grab_focus();
    }

    fn shown(&self) -> usize {
        if self.inner.card.showing_back() { BACK } else { FRONT }
    }

    /// The grid tile and its icon for `app_id` on the side facing the user, with whether it is in view.
    #[must_use]
    pub fn grid_tile(&self, app_id: &str) -> Option<(gtk::Button, gtk::Widget, bool)> {
        let face = &self.inner.faces[self.shown()];
        let tiles = face.tiles.borrow();
        let (tile, _) = tiles.iter().find(|(_, app)| app.id == app_id)?;
        let icon = tile.child()?.first_child()?;
        let in_view = match (tile.compute_bounds(&face.scroller), face.scroller.compute_bounds(&face.scroller)) {
            (Some(bounds), Some(view)) => bounds.y() >= 0.0 && bounds.y() + bounds.height() <= view.height(),
            _ => false,
        };
        Some((tile.clone(), icon, in_view))
    }

    /// Every grid tile on the side facing the user.
    #[must_use]
    pub fn grid_tiles(&self) -> Vec<gtk::Button> {
        self.inner.faces[self.shown()].tiles.borrow().iter().map(|(tile, _)| tile.clone()).collect()
    }

    fn refresh(&self) {
        let mut changed = false;
        for index in [FRONT, BACK] {
            changed |= self.sync(index);
        }
        self.inner.back_stale.set(false);
        if changed || self.inner.faces[FRONT].scroller.max_content_height() <= 0 {
            self.fit_rows();
        }
    }

    /// Make both faces' grids [`GRID_ROWS`] whole rows tall, as tall as the tiles are now (the text size sets that).
    ///
    /// Every tile is as tall as the tallest (the grid is homogeneous); with no tile on either face the height stays.
    fn fit_rows(&self) {
        let faces = &self.inner.faces;
        let Some((tile, spacing)) = faces.iter().find_map(|f| f.grid.first_child().map(|t| (t, f.grid.row_spacing())))
        else {
            return;
        };
        let row = tile.measure(gtk::Orientation::Vertical, -1).1 + i32::try_from(spacing).unwrap_or(0);
        let height = GRID_ROWS * row - i32::try_from(spacing).unwrap_or(0); // no spacing under the last row
        let viewport_h = self.inner.viewport_h.get();
        let height = if viewport_h < 700 {
            let max_for_screen = (viewport_h - 260).max(row.max(100));
            height.min(max_for_screen)
        } else {
            height
        };
        for face in faces {
            if face.scroller.max_content_height() != height || face.scroller.min_content_height() != height {
                face.scroller.set_min_content_height(-1); // GTK keeps min <= max at every step
                face.scroller.set_max_content_height(height);
                face.scroller.set_min_content_height(height);
            }
        }
    }

    fn flip(&self) {
        let target = if self.inner.card.showing_back() { FRONT } else { BACK };
        if target == BACK && self.inner.back_stale.replace(false) {
            let changed = self.sync(BACK);
            if changed || self.inner.faces[BACK].scroller.max_content_height() <= 0 {
                self.fit_rows();
            }
        }
        self.inner.card.flip();
        let weak = self.weak();
        let delay = Duration::from_secs_f64(flip::HALF_TURN_MS / 1000.0);
        glib::timeout_add_local_once(delay, move || {
            if let Some(inner) = weak.upgrade() {
                inner.faces[target].search.grab_focus();
            }
        });
    }

    fn searched(&self, index: usize, entry: &gtk::SearchEntry) {
        // Only the side being typed in sets the query. The hidden side's entry is a copy (see sync), and GTK reports
        // its change ~150 ms later; letting that through wrote an older query back over the entry being typed in.
        if index != self.shown() {
            return;
        }
        self.inner.query.replace(entry.text().to_string());
        self.refresh();
    }

    fn chose(&self, index: usize, category: &'static str) {
        let face = &self.inner.faces[index];
        let Some((_, chip)) = face.chips.iter().find(|(c, _)| *c == category) else { return };
        if *self.inner.category.borrow() == category && !chip.is_active() {
            chip.set_active(true); // a chip cannot be turned off by clicking it again
            return;
        }
        if chip.is_active() {
            self.inner.category.replace(category.to_owned());
            self.refresh();
        }
    }

    fn sync(&self, index: usize) -> bool {
        let inner = &self.inner;
        let face = &inner.faces[index];
        let query = inner.query.borrow().clone();
        if face.search.text() != query {
            face.search.set_text(&query);
        }
        let position = Sort::ALL.iter().position(|s| *s == inner.sort.get()).unwrap_or(0);
        let selected = u32::try_from(position).unwrap_or(0);
        if face.sort_menu.selected() != selected {
            face.sort_menu.set_selected(selected);
        }
        let category = inner.category.borrow().clone();
        if let Some(pos) = model::categories().iter().position(|c| *c == category) {
            let selected = u32::try_from(pos).unwrap_or(0);
            if face.category_menu.selected() != selected {
                face.category_menu.set_selected(selected);
            }
        }
        for (name, chip) in &face.chips {
            if chip.is_active() != (*name == category) {
                chip.set_active(*name == category);
            }
        }
        let apps = inner.apps.borrow();
        let favorites = inner.favorites.borrow();
        let policy = AccountRestrictions::load_current_user();
        let shown = model::visible_permitted(
            &apps,
            &query,
            &category,
            face.favorites_only,
            &|id| favorites.contains(id),
            &policy,
        )
        .unwrap_or_default();
        let ordered = model::ordered(&shown, inner.sort.get(), &inner.usage.borrow(), &inner.packages.borrow());
        let same = {
            let current = face.tiles.borrow();
            ordered.len() == current.len() && ordered.iter().zip(current.iter()).all(|(a, (_, b))| same_app(a, b))
        };
        if same {
            // the same tiles in the same order: keep them (rebuilding ~100 tiles on every open blocked the host)
        } else {
            while let Some(child) = face.grid.first_child() {
                face.grid.remove(&child);
            }
            let mut tiles = Vec::with_capacity(ordered.len());
            for app in &ordered {
                let weak = self.weak();
                let opened = (*app).clone();
                let tile = glass::tile(&app.name, app.icon.as_ref(), move || {
                    if let Some(inner) = weak.upgrade() {
                        Self { inner }.open_app(&opened);
                    }
                });
                self.add_menu(index, &tile, app);
                face.grid.append(&tile);
                tiles.push((tile, (*app).clone()));
            }
            face.tiles.replace(tiles);
        }
        drop(favorites);
        self.show_empty(index, shown.is_empty());
        !same
    }

    fn show_empty(&self, index: usize, nothing: bool) {
        let face = &self.inner.faces[index];
        if nothing {
            let no_favorites = face.favorites_only && self.inner.favorites.borrow().ids.is_empty();
            face.empty.set_label(if no_favorites {
                "No favorites yet: right-click an app and choose Add to favorites"
            } else {
                "No applications match these filters"
            });
        }
        face.empty.set_visible(nothing);
    }

    fn add_menu(&self, index: usize, tile: &gtk::Button, app: &App) {
        let click = gtk::GestureClick::builder().button(SECONDARY_BUTTON).build();
        let (weak, owner, id) = (self.weak(), tile.downgrade(), app.id.clone());
        click.connect_released(move |_, _, _, _| {
            if let (Some(inner), Some(tile)) = (weak.upgrade(), owner.upgrade()) {
                Self { inner }.menu_for(index, &tile, &id).popup();
            }
        });
        tile.add_controller(click);
        let keys = gtk::EventControllerKey::new();
        let (weak, owner, id) = (self.weak(), tile.downgrade(), app.id.clone());
        keys.connect_key_pressed(move |_, keyval, _, state| {
            let shift_f10 = keyval == gtk::gdk::Key::F10 && state.contains(gtk::gdk::ModifierType::SHIFT_MASK);
            if (keyval == gtk::gdk::Key::Menu || shift_f10)
                && let (Some(inner), Some(tile)) = (weak.upgrade(), owner.upgrade())
            {
                Self { inner }.menu_for(index, &tile, &id).popup();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        tile.add_controller(keys);
    }

    fn app(&self, app_id: &str) -> Option<App> {
        self.inner.apps.borrow().iter().find(|a| a.id == app_id).cloned()
    }

    fn pinned(&self) -> Option<Vec<String>> {
        pins::read_pinned(&self.inner.env.dirs)
    }

    fn set_pinned(&self, pinned: Vec<String>) {
        match pins::write_pinned(&self.inner.env.dirs, &pinned) {
            Ok(()) => (self.inner.env.on_pins_changed)(pinned),
            Err(err) => glib::g_warning!("neodesk-shell", "the pins could not be saved: {err}"),
        }
    }

    fn with_roles<T>(&self, run: impl FnOnce(&Roles<'_>) -> T) -> T {
        let apps = self.inner.apps.borrow();
        let config_home = self.inner.env.dirs.config_home.clone();
        run(&Roles { apps: &apps, config_home: &config_home })
    }

    /// The context menu entries for `app_id`, reflecting its current state.
    fn menu_items(&self, index: usize, app_id: &str) -> Vec<glass::MenuItem> {
        let Some(app) = self.app(app_id) else { return Vec::new() };
        let favorite = self.inner.favorites.borrow().contains(&app.id);
        let pinned_now = self.pinned().is_some_and(|pins| self.with_roles(|roles| roles.is_pinned(&pins, &app.id)));
        let info = self.inner.packages.borrow().get(&app.filename).cloned();
        let removable = info.as_ref().is_some_and(PackageInfo::removable);
        let weak = self.weak();
        let opened = app.clone();
        let open = move || {
            if let Some(inner) = weak.upgrade() {
                Self { inner }.open_app(&opened);
            }
        };
        let (weak, id) = (self.weak(), app.id.clone());
        let toggle_favorite = move || {
            if let Some(inner) = weak.upgrade() {
                if let Err(err) = inner.favorites.borrow_mut().toggle(&id) {
                    glib::g_warning!("neodesk-shell", "the favourites could not be saved: {err}");
                }
                Self { inner }.refresh();
            }
        };
        let (weak, id) = (self.weak(), app.id.clone());
        let toggle_pin = move || {
            if let Some(inner) = weak.upgrade() {
                let sheet = Self { inner };
                let Some(current) = sheet.pinned() else { return };
                let changed = sheet
                    .with_roles(|roles| if pinned_now { roles.unpin(&current, &id) } else { roles.pin(&current, &id) });
                sheet.set_pinned(changed);
            }
        };
        let (weak, id) = (self.weak(), app.id.clone());
        let ask = move || {
            if let Some(inner) = weak.upgrade() {
                Self { inner }.ask_uninstall(index, &id);
            }
        };
        let uninstall_label =
            if info.is_none() || removable { "Uninstall…" } else { "System app — cannot uninstall" };
        vec![
            glass::MenuItem::new("Open", "document-open-symbolic", open),
            glass::MenuItem::new(
                if favorite { "Remove from favorites" } else { "Add to favorites" },
                if favorite { "starred-symbolic" } else { "non-starred-symbolic" },
                toggle_favorite,
            ),
            glass::MenuItem::new(
                if pinned_now { "Unpin from dock" } else { "Pin to dock" },
                "view-pin-symbolic",
                toggle_pin,
            ),
            glass::MenuItem::new(uninstall_label, "user-trash-symbolic", ask).enabled(removable),
        ]
    }

    fn menu_for(&self, index: usize, tile: &gtk::Button, app_id: &str) -> gtk::Popover {
        let heading = self.app(app_id).map_or_default(|a| a.name);
        glass::context_menu(tile, &heading, &self.menu_items(index, app_id))
    }

    fn clear_confirm(face: &Face) {
        while let Some(child) = face.confirm.first_child() {
            face.confirm.remove(&child);
        }
    }

    fn ask_uninstall(&self, index: usize, app_id: &str) {
        let Some(app) = self.app(app_id) else { return };
        let face = &self.inner.faces[index];
        Self::clear_confirm(face);
        face.confirm
            .append(&gtk::Label::builder().label(format!("Uninstall {}?", app.name)).hexpand(true).xalign(0.0).build());
        let cancel = gtk::Button::with_label("Cancel");
        let bar = face.confirm.downgrade();
        cancel.connect_clicked(move |_| {
            if let Some(bar) = bar.upgrade() {
                bar.set_visible(false);
            }
        });
        let confirm = gtk::Button::with_label("Uninstall");
        confirm.add_css_class("allapps-danger");
        let (weak, id) = (self.weak(), app.id.clone());
        confirm.connect_clicked(move |_| {
            if let Some(inner) = weak.upgrade() {
                Self { inner }.uninstall(index, &id);
            }
        });
        face.confirm.append(&cancel);
        face.confirm.append(&confirm);
        face.confirm.set_visible(true);
        confirm.grab_focus();
    }

    fn uninstall(&self, index: usize, app_id: &str) {
        let face = &self.inner.faces[index];
        face.confirm.set_visible(false);
        let Some(app) = self.app(app_id) else { return };
        let Some(info) = self.inner.packages.borrow().get(&app.filename).cloned() else { return };
        let remove = Arc::clone(&self.inner.env.uninstall);
        // The administrator password is asked for by polkit while this waits: off the main loop, so the desktop
        // (the dock, the launcher) keeps answering meanwhile.
        let removing = gio::spawn_blocking(move || remove(&info));
        let weak = self.weak();
        glib::spawn_future_local(async move {
            let Ok(result) = removing.await else { return };
            let Some(inner) = weak.upgrade() else { return };
            Self { inner }.uninstalled(index, &app, result);
        });
    }

    fn uninstalled(&self, index: usize, app: &App, result: Result<(), UninstallError>) {
        if let Err(UninstallError(message)) = result {
            self.show_error(index, &message);
            return;
        }
        if let Err(err) = self.inner.favorites.borrow_mut().discard(&app.id) {
            glib::g_warning!("neodesk-shell", "the favourites could not be saved: {err}");
        }
        if let Some(current) = self.pinned()
            && self.with_roles(|roles| roles.is_pinned(&current, &app.id))
        {
            let changed = self.with_roles(|roles| roles.unpin(&current, &app.id));
            self.set_pinned(changed);
        }
        self.inner.apps.borrow_mut().retain(|a| a.id != app.id);
        self.refresh();
    }

    fn show_error(&self, index: usize, message: &str) {
        let face = &self.inner.faces[index];
        Self::clear_confirm(face);
        face.confirm.append(&gtk::Label::builder().label(message).hexpand(true).xalign(0.0).wrap(true).build());
        let dismiss = gtk::Button::with_label("OK");
        let bar = face.confirm.downgrade();
        dismiss.connect_clicked(move |_| {
            if let Some(bar) = bar.upgrade() {
                bar.set_visible(false);
            }
        });
        face.confirm.append(&dismiss);
        face.confirm.set_visible(true);
    }

    fn open_app(&self, app: &App) {
        let policy = AccountRestrictions::load_current_user();
        let exec = (!app.executable.is_empty()).then_some(app.executable.as_str());
        if !crate::launcher::is_app_permitted(&policy, &app.id, exec) {
            glib::g_warning!("neodesk-shell", "blocked launch of restricted app '{}' from All applications", app.id);
            self.show_error(self.shown(), &format!("{} is restricted by your administrator.", app.name));
            return;
        }
        (self.inner.env.close)();
        (self.inner.env.launch)(&app.filename);
        if let Err(err) = self.inner.usage.borrow_mut().record(&format!("app:{}", app.id), state::now()) {
            glib::g_warning!("neodesk-shell", "the usage record could not be saved: {err}");
        }
    }
}

impl Face {
    fn new(favorites_only: bool) -> Self {
        let title = if favorites_only { "Favorites" } else { "All applications" };
        let (root, body) = glass::sheet(title);
        let controls = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        let placeholder = format!("Search {}", title.to_lowercase());
        let search = gtk::SearchEntry::builder().placeholder_text(placeholder.as_str()).hexpand(true).build();
        a11y::name(&search, &placeholder, None);
        controls.append(&search);
        let labels: Vec<&str> = Sort::ALL.iter().map(|s| s.label()).collect();
        let sort_label = gtk::Label::new(Some("Sort"));
        let sort_menu = gtk::DropDown::from_strings(&labels);
        a11y::dropdown_labelled_by(&sort_menu, &sort_label, None);
        controls.append(&sort_label);
        controls.append(&sort_menu);
        body.append(&controls);
        let chip_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        a11y::name(&chip_row, "Filter by category", None);
        let cat_labels = model::categories();
        let chips: Vec<(&'static str, gtk::ToggleButton)> = cat_labels
            .iter()
            .copied()
            .map(|category| {
                let chip = glass::chip(category, category == ALL, || {});
                chip_row.append(&chip);
                (category, chip)
            })
            .collect();
        body.append(&chip_row);
        let category_bar = gtk::Box::builder().spacing(8).visible(false).build();
        let category_label = gtk::Label::new(Some("Category"));
        category_bar.append(&category_label);
        let category_menu = gtk::DropDown::from_strings(&cat_labels);
        category_menu.set_hexpand(true);
        a11y::dropdown_labelled_by(&category_menu, &category_label, None);
        category_bar.append(&category_menu);
        body.append(&category_bar);
        let confirm = gtk::Box::builder().spacing(12).visible(false).build();
        confirm.add_css_class("allapps-confirm");
        body.append(&confirm);
        let grid = gtk::FlowBox::builder()
            .max_children_per_line(GRID_COLUMNS)
            .min_children_per_line(GRID_COLUMNS)
            .homogeneous(true)
            .selection_mode(gtk::SelectionMode::None)
            .valign(gtk::Align::Start)
            .build();
        let scroller = gtk::ScrolledWindow::builder()
            .child(&grid)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .build();
        // Shown when nothing matches, at the foot of the (empty) grid: the card keeps its height.
        let empty = gtk::Label::builder()
            .label("")
            .visible(false)
            .valign(gtk::Align::End)
            .halign(gtk::Align::Center)
            .can_target(false)
            .build();
        let area = gtk::Overlay::builder().child(&scroller).build();
        area.add_overlay(&empty);
        body.append(&area);
        let footer = gtk::Box::builder().halign(gtk::Align::Center).build();
        footer.add_css_class("allapps-footer");
        // Where the button goes: back to all apps, or to the favourites (a solid star in every icon theme; some
        // themes draw "non-starred" at a third of the opacity, which is near-invisible on glass).
        let star =
            gtk::Button::from_icon_name(if favorites_only { "view-app-grid-symbolic" } else { "starred-symbolic" });
        star.add_css_class("allapps-star");
        star.add_css_class("accent-text");
        a11y::name(&star, if favorites_only { "Show all applications" } else { "Show favorites" }, None);
        footer.append(&star);
        body.append(&footer);
        // The glass is a plate under the content (both in one grid cell, the plate first, so drawn first): the
        // transition hides it while its growing glass stands in. The content keeps the glass classes, for the
        // stylesheet's rules on what is inside the glass, but draws no glass of its own; its rim stays, transparent,
        // so it is laid out exactly as before.
        root.add_css_class("allapps-content");
        let plate = gtk::Box::builder().accessible_role(gtk::AccessibleRole::Presentation).build();
        plate.add_css_class("neodesk-glass");
        plate.add_css_class("neodesk-sheet");
        let side = gtk::Grid::new();
        side.attach(&plate, 0, 0, 1, 1);
        side.attach(&root, 0, 0, 1, 1);
        Self {
            favorites_only,
            side,
            plate,
            search,
            sort_menu,
            chip_row,
            category_bar,
            category_menu,
            chips,
            confirm,
            grid,
            scroller,
            empty,
            star,
            tiles: RefCell::new(Vec::new()),
        }
    }
}
