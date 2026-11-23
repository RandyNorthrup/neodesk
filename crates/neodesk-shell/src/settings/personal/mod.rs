//! The pages about the person's own desktop: Appearance, Dock, Installed apps, Default apps, Wallpaper, Search &
//! privacy and About, with their backends.

use std::rc::Rc;

use super::Shared;
use super::controls::PageSpec;
use super::tools;

pub mod backends;
pub mod pages;

/// This group's pages, built on Settings' thread.
#[must_use]
pub fn specs(shared: &Shared) -> Vec<PageSpec> {
    vec![
        pages::wallpaper::Wallpaper::new(&shared.desktop, tools::helper()).spec(),
        pages::about::spec(
            &shared.desktop,
            Rc::new(backends::about::Hostname::default()),
            pages::about::Files::default(),
        ),
    ]
}
