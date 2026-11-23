//! The pages about the machine: Display, Power, Lock & login, Notifications, Keyboard & touchpad and Date & time,
//! with their backends.

use super::Shared;
use super::controls::PageSpec;

/// This group's pages, built on Settings' thread.
#[must_use]
pub fn specs(_shared: &Shared) -> Vec<PageSpec> {
    Vec::new()
}
