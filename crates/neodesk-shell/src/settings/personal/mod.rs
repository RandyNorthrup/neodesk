// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The pages about the person's own desktop: Appearance, Dock, Installed apps, Default apps, Wallpaper, Search &
//! privacy and About, with their backends.

use std::rc::Rc;

use neodesk_core::desktop_entries;

use super::Shared;
use super::controls::PageSpec;
use super::interface::{Interface, SCHEMA};
use super::tools;

pub mod backends;
pub mod pages;

use backends::app_overrides::Overrides;
use backends::default_apps::DefaultApps;
use pages::appearance::{self, Appearance};

/// This group's pages, built on Settings' thread.
#[must_use]
pub fn specs(shared: &Shared) -> Vec<PageSpec> {
    let desktop = &shared.desktop;
    let compositor = Rc::clone(&shared.compositor);
    vec![
        Appearance::new(
            desktop,
            Rc::new(Interface::new(SCHEMA)),
            &shared.hypr,
            appearance::restyle_desktop(desktop),
            appearance::apply_in_background(desktop),
        )
        .spec(),
        pages::dock::DockPage::new(desktop, &shared.hypr, compositor, Rc::new(desktop_entries::user_applications))
            .spec(),
        pages::bar::BarPage::new(desktop).spec(),
        pages::gaming::GamingPage::new(desktop).spec(),
        pages::installed_apps::InstalledAppsPage::real(Overrides::new(&desktop.dirs, None)).spec(),
        pages::default_apps::DefaultAppsPage::new(Rc::new(DefaultApps::new(&desktop.dirs.config_home))).spec(),
        pages::wallpaper::Wallpaper::new(desktop, tools::helper()).spec(),
        pages::screenshots::ScreenshotsPage::new(desktop).spec(),
        pages::privacy::Privacy::new(desktop).spec(),
        pages::about::spec(desktop, Rc::new(backends::about::Hostname::default()), pages::about::Files::default()),
    ]
}
