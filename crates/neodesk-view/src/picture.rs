// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Custom `ZoomPicture` GTK 4 widget: either fitted (`zoom == None`, `ContentFit::ScaleDown`) or scaled to an exact
//! pixel multiple (`zoom == Some(scale)`).

use std::cell::{Cell, RefCell};

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib};

use crate::zoom;

type ResizeCallback = Box<dyn Fn()>;

mod imp {
    use super::{Cell, RefCell, ResizeCallback, zoom};
    use gtk::prelude::*;
    use gtk::subclass::prelude::*;

    pub struct ZoomPicture {
        pub(super) inner: gtk::Picture,
        pub(super) zoom: Cell<Option<f64>>,
        pub(super) on_resize: RefCell<Option<ResizeCallback>>,
    }

    impl Default for ZoomPicture {
        fn default() -> Self {
            let inner = gtk::Picture::new();
            inner.set_content_fit(gtk::ContentFit::ScaleDown);
            inner.set_can_shrink(true);
            Self { inner, zoom: Cell::new(None), on_resize: RefCell::new(None) }
        }
    }

    #[gtk::glib::object_subclass]
    impl ObjectSubclass for ZoomPicture {
        const NAME: &'static str = "NeodeskViewerPicture";
        type Type = super::ZoomPicture;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for ZoomPicture {
        fn constructed(&self) {
            self.parent_constructed();
            self.inner.set_parent(&*self.obj());
        }

        fn dispose(&self) {
            self.inner.unparent();
        }
    }

    impl WidgetImpl for ZoomPicture {
        fn measure(&self, orientation: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            let Some(paintable) = self.inner.paintable() else {
                return (0, 0, -1, -1);
            };
            let size = match orientation {
                gtk::Orientation::Horizontal => paintable.intrinsic_width(),
                _ => paintable.intrinsic_height(),
            };
            let (minimum, natural) = zoom::measured(size, self.zoom.get());
            (minimum, natural, -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            self.inner.allocate(width, height, baseline, None);
            if let Some(callback) = self.on_resize.borrow().as_ref() {
                callback();
            }
        }
    }
}

glib::wrapper! {
    /// Picture widget supporting fitted (`None`) and explicit zoom (`Some(scale)`) sizing.
    pub struct ZoomPicture(ObjectSubclass<imp::ZoomPicture>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl ZoomPicture {
    /// Create an empty, fitted picture widget.
    #[must_use]
    pub fn new(on_resize: impl Fn() + 'static) -> Self {
        let obj: Self = glib::Object::new();
        obj.imp().on_resize.replace(Some(Box::new(on_resize)));
        obj
    }

    /// Current explicit zoom factor, or `None` when fitted to the viewport.
    #[must_use]
    pub fn zoom(&self) -> Option<f64> {
        self.imp().zoom.get()
    }

    /// Set the explicit zoom factor (`None` for fitted) and queue a resize.
    pub fn set_zoom(&self, zoom: Option<f64>) {
        self.imp().zoom.set(zoom);
        self.queue_resize();
    }

    /// Currently displayed paintable, if any.
    #[must_use]
    pub fn paintable(&self) -> Option<gdk::Paintable> {
        self.imp().inner.paintable()
    }

    /// Replace the displayed paintable.
    pub fn set_paintable(&self, paintable: Option<&impl IsA<gdk::Paintable>>) {
        self.imp().inner.set_paintable(paintable);
    }
}
