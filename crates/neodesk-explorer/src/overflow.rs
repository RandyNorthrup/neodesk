// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! A row that shows what fits and keeps the rest under "See more": the command toolbar (a `WinUI` `CommandBar` with
//! dynamic overflow: what is at the end goes first) and the breadcrumbs (Files' `BreadcrumbBarLayout`: what is at the
//! start goes first, and the last step is always shown, cut short if it must be).

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;

/// Which end of the row is kept.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Keep {
    /// The start: the last child is the "See more" button.
    #[default]
    Start,
    /// The end, in pairs (a breadcrumb and its chevron): the first child is the "See more" button.
    End,
}

mod imp {
    use super::{Keep, glib};
    use gtk::prelude::*;
    use gtk::subclass::prelude::*;
    use std::cell::Cell;

    /// A breadcrumb and its chevron.
    const PAIR: usize = 2;

    #[derive(Default)]
    pub struct Fitting {
        pub keep: Cell<Keep>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Fitting {
        const NAME: &'static str = "NeodeskExplorerFitting";
        type Type = super::Fitting;
        type ParentType = gtk::LayoutManager;
    }

    impl ObjectImpl for Fitting {}

    fn natural(widget: &gtk::Widget) -> i32 {
        widget.measure(gtk::Orientation::Horizontal, -1).1
    }

    fn least(widget: &gtk::Widget) -> i32 {
        widget.measure(gtk::Orientation::Horizontal, -1).0
    }

    impl Fitting {
        /// The "See more" button, and the rest in groups shown or not together.
        fn parts(&self, row: &gtk::Widget) -> Option<(gtk::Widget, Vec<Vec<gtk::Widget>>)> {
            let mut children: Vec<gtk::Widget> = std::iter::successors(row.first_child(), gtk::Widget::next_sibling)
                .filter(WidgetExt::should_layout)
                .collect();
            match self.keep.get() {
                Keep::Start => {
                    let more = children.pop()?;
                    Some((more, children.into_iter().map(|child| vec![child]).collect()))
                }
                Keep::End => {
                    let steps = if children.is_empty() { Vec::new() } else { children.split_off(1) };
                    let more = children.pop()?;
                    Some((more, steps.chunks(PAIR).map(<[gtk::Widget]>::to_vec).collect()))
                }
            }
        }
    }

    impl LayoutManagerImpl for Fitting {
        fn request_mode(&self, _row: &gtk::Widget) -> gtk::SizeRequestMode {
            gtk::SizeRequestMode::ConstantSize
        }

        fn measure(&self, row: &gtk::Widget, orientation: gtk::Orientation, _size: i32) -> (i32, i32, i32, i32) {
            let Some((more, groups)) = self.parts(row) else { return (0, 0, -1, -1) };
            let all = || groups.iter().flatten();
            if orientation == gtk::Orientation::Vertical {
                let heights = all().chain([&more]).map(|w| w.measure(orientation, -1));
                return heights.fold((0, 0, -1, -1), |a, b| (a.0.max(b.0), a.1.max(b.1), -1, -1));
            }
            let kept = match self.keep.get() {
                Keep::Start => 0,
                Keep::End => groups.last().map_or(0, |pair| pair.iter().map(least).sum()),
            };
            let least_width = least(&more) + kept;
            (least_width, least_width.max(all().map(natural).sum()), -1, -1)
        }

        fn allocate(&self, row: &gtk::Widget, width: i32, height: i32, _baseline: i32) {
            let Some((more, groups)) = self.parts(row) else { return };
            let wide = |group: &Vec<gtk::Widget>| group.iter().map(natural).sum::<i32>();
            let total: i32 = groups.iter().map(wide).sum();
            let fits = total <= width;
            let room = if fits { width } else { width - natural(&more) };
            let mut shown = vec![false; groups.len()];
            let mut used = 0;
            let mut take = |index: usize, always: bool| {
                let wanted = wide(&groups[index]);
                let fitting = used + wanted <= room;
                if fitting || always {
                    used += wanted;
                    shown[index] = true;
                }
                fitting
            };
            match self.keep.get() {
                Keep::Start => {
                    let _ = (0..groups.len()).all(|index| take(index, false)); // up to the first that does not fit
                }
                Keep::End => {
                    let last = groups.len().saturating_sub(1);
                    let _ = (0..groups.len()).rev().all(|index| take(index, index == last));
                }
            }
            more.set_child_visible(!fits);
            more.set_can_focus(!fits);
            let mut x = 0;
            let mut put = |child: &gtk::Widget, width: i32| {
                child.size_allocate(&gtk::Allocation::new(x, 0, width, height), -1);
                x += width;
            };
            let more_width = natural(&more);
            if !fits && self.keep.get() == Keep::End {
                put(&more, more_width);
            }
            for (group, shown) in groups.iter().zip(&shown) {
                let cut = (wide(group) - room).max(0); // only the one step always shown can be too long
                for (index, child) in group.iter().enumerate() {
                    child.set_child_visible(*shown);
                    child.set_can_focus(*shown); // Tab goes to what is seen
                    if *shown {
                        let wanted = natural(child);
                        put(child, if index == 0 { (wanted - cut).max(least(child)) } else { wanted });
                    }
                }
            }
            if !fits && self.keep.get() == Keep::Start {
                put(&more, more_width);
            }
        }
    }
}

glib::wrapper! {
    /// The layout of the row.
    pub struct Fitting(ObjectSubclass<imp::Fitting>) @extends gtk::LayoutManager;
}

impl Fitting {
    /// A row that keeps its `keep` end.
    #[must_use]
    pub fn new(keep: Keep) -> Self {
        let layout: Self = glib::Object::new();
        layout.imp().keep.set(keep);
        layout
    }
}

/// Whether `widget` is left out of its row (it is under "See more").
#[must_use]
pub fn left_out(widget: &impl IsA<gtk::Widget>) -> bool {
    widget.is_visible() && !widget.is_child_visible()
}
