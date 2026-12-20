// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! A picture that asks for exactly the size it is given (the switcher's `ThumbPicture`).
//!
//! A plain picture asks for its image's own size, so a full-resolution capture made its thumbnail (and the list)
//! grow. GTK's picture cannot be subclassed from Rust, so this widget holds one and gives it its whole allocation.

use std::cell::Cell;

use gtk::prelude::*;
use gtk::subclass::prelude::*;

mod imp {
    use super::{
        Cell, ObjectImpl, ObjectImplExt, ObjectSubclass, ObjectSubclassExt, WidgetClassExt, WidgetExt, WidgetImpl,
    };

    #[derive(Default)]
    pub struct ThumbPicture {
        pub size: Cell<(i32, i32)>,
        pub picture: gtk::Picture,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for ThumbPicture {
        const NAME: &'static str = "NeodeskSwitcherThumb";
        type Type = super::ThumbPicture;
        type ParentType = gtk::Widget;

        fn class_init(class: &mut Self::Class) {
            class.set_accessible_role(gtk::AccessibleRole::Img);
        }
    }

    impl ObjectImpl for ThumbPicture {
        fn constructed(&self) {
            self.parent_constructed();
            self.picture.set_content_fit(gtk::ContentFit::Contain);
            self.picture.set_can_shrink(true);
            self.picture.set_parent(&*self.obj());
        }

        fn dispose(&self) {
            self.picture.unparent();
        }
    }

    impl WidgetImpl for ThumbPicture {
        fn measure(&self, orientation: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            let (width, height) = self.size.get();
            let value = if orientation == gtk::Orientation::Horizontal { width } else { height };
            (value, value, -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            self.picture.allocate(width, height, baseline, None);
        }
    }
}

glib::wrapper! {
    /// A picture of a fixed size in logical pixels.
    pub struct ThumbPicture(ObjectSubclass<imp::ThumbPicture>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl ThumbPicture {
    /// A picture of `width` by `height` logical pixels.
    #[must_use]
    pub fn new(width: i32, height: i32) -> Self {
        let thumb: Self = glib::Object::new();
        thumb.imp().size.set((width, height));
        thumb
    }

    /// Make it `width` by `height` logical pixels (the screenshot thumbnail's size follows its picture's shape).
    pub fn set_size(&self, width: i32, height: i32) {
        self.imp().size.set((width, height));
        self.queue_resize();
    }

    /// Show `paintable` in it, scaled to fit.
    pub fn set_paintable(&self, paintable: Option<&impl IsA<gtk::gdk::Paintable>>) {
        self.imp().picture.set_paintable(paintable);
    }
}
