//! The pages that connect the computer: Network, Bluetooth and Sound, with their backends and agents.

use super::Shared;
use super::controls::PageSpec;

/// This group's pages (and agents), built on Settings' thread.
#[must_use]
pub fn specs(_shared: &Shared) -> Vec<PageSpec> {
    Vec::new()
}
