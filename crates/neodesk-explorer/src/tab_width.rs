// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! How wide a tab is: `WinUI`'s `TabView` with equal tabs gives each `TabViewItemMaxWidth` while there is room and
//! shrinks them together, to `TabViewItemMinWidth`, when there is not. A box's children can be no wider than their
//! content asks for, so a tab asks for that width itself.

use gtk::glib;

/// `WinUI`'s `TabViewItemMaxWidth`.
const MOST: i32 = 240;
/// `WinUI`'s `TabViewItemMinWidth`.
const LEAST: i32 = 100;

mod imp {
    use gtk::glib;
    use gtk::prelude::*;
    use gtk::subclass::prelude::*;

    use super::{LEAST, MOST};

    #[derive(Default)]
    pub struct TabWidth;

    #[glib::object_subclass]
    impl ObjectSubclass for TabWidth {
        const NAME: &'static str = "NeodeskExplorerTabWidth";
        type Type = super::TabWidth;
        type ParentType = gtk::LayoutManager;
    }

    impl ObjectImpl for TabWidth {}

    impl LayoutManagerImpl for TabWidth {
        fn request_mode(&self, _tab: &gtk::Widget) -> gtk::SizeRequestMode {
            gtk::SizeRequestMode::ConstantSize
        }

        fn measure(&self, tab: &gtk::Widget, orientation: gtk::Orientation, size: i32) -> (i32, i32, i32, i32) {
            let (least, natural, ..) =
                tab.first_child().map_or((0, 0, -1, -1), |content| content.measure(orientation, size));
            match orientation {
                gtk::Orientation::Horizontal => (least.max(LEAST), least.max(MOST), -1, -1),
                _ => (least, natural, -1, -1),
            }
        }

        fn allocate(&self, tab: &gtk::Widget, width: i32, height: i32, baseline: i32) {
            if let Some(content) = tab.first_child() {
                content.allocate(width, height, baseline, None);
            }
        }
    }
}

glib::wrapper! {
    /// The layout of a tab: its one child, at a tab's width.
    pub struct TabWidth(ObjectSubclass<imp::TabWidth>) @extends gtk::LayoutManager;
}

impl Default for TabWidth {
    fn default() -> Self {
        glib::Object::new()
    }
}
