// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The bar's text, drawn glyph for glyph as Waybar (GTK 3) drew it (`neodesk.bar.label`).
//!
//! GTK 3 hinted glyph metrics and put every glyph on a whole pixel. GTK 4 places glyphs at fractional positions, and
//! a `GtkLabel` takes its text settings from its display, for the whole process (the flyouts in this process must
//! keep GTK 4's rendering). So the bar's text is this small widget: it lays its text out in a Pango context of its
//! own, set up exactly as GTK 4 sets one up when asked for manual font rendering (`gtk_widget_update_pango_context`:
//! the desktop's hinting style and antialiasing from the GTK settings, hinted metrics, glyphs rounded to pixels), and
//! hands the layout to GTK's renderer. Font and colour still come from the bar's CSS: the widget's CSS name is
//! `label` (`accelerator` for the tray menu's shortcuts, as the Python bar's `Accelerator` subclass named itself).
//!
//! Two things GTK 3's labels did are set per label (a custom widget cannot read them from CSS): a text shadow without
//! blur, and wrapping at `max-width-chars` (the tooltip's label has both).

use std::cell::{Cell, RefCell};

use gtk4::prelude::*;
use gtk4::subclass::prelude::*;
use gtk4::{gdk, glib, graphene, pango};

/// gtk-xft-hinting: 0 off, 1 on, -1 default.
const HINTING_ON: i32 = 1;

/// A text shadow without blur (CSS `text-shadow: <dx> <dy> <color>`): the text again, under it, moved.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shadow {
    /// Its colour.
    pub color: gdk::RGBA,
    /// How far right.
    pub dx: f32,
    /// How far down.
    pub dy: f32,
}

/// The font options GTK 4 derives from its settings (`settings_update_font_options`), metrics hinted (None: cairo
/// is out of memory).
#[must_use]
pub fn gtk3_font_options(settings: &gtk4::Settings) -> Option<cairo::FontOptions> {
    let mut options = cairo::FontOptions::new().ok()?;
    options.set_hint_metrics(cairo::HintMetrics::On);
    let hinting = settings.gtk_xft_hinting();
    if hinting == 0 {
        options.set_hint_style(cairo::HintStyle::None);
    } else if hinting == HINTING_ON {
        let style = match settings.gtk_xft_hintstyle().as_deref() {
            Some("hintnone") => cairo::HintStyle::None,
            Some("hintslight") => cairo::HintStyle::Slight,
            Some("hintmedium") => cairo::HintStyle::Medium,
            Some("hintfull") => cairo::HintStyle::Full,
            _ => cairo::HintStyle::Default,
        };
        options.set_hint_style(style);
    }
    let antialias = if settings.gtk_xft_antialias() == 0 { cairo::Antialias::None } else { cairo::Antialias::Gray };
    options.set_antialias(antialias);
    Some(options)
}

/// Wrap `layout` where a GTK 3 label with `wrap` and `max-width-chars` wraps when given its natural width.
///
/// GTK 3 (`gtk_label_get_preferred_layout_size`): text wider than `max_width_chars` average characters is wrapped at
/// that width, or at its longest word when that is wider; shorter text is not wrapped.
fn wrap(layout: &pango::Layout, max_width_chars: i32) {
    let context = layout.context();
    let metrics = context.metrics(context.font_description().as_ref(), context.language().as_ref());
    let char_width = metrics.approximate_char_width().max(metrics.approximate_digit_width());
    let limit = char_width * max_width_chars;
    layout.set_wrap(pango::WrapMode::Word);
    if layout.extents().1.width() <= limit {
        return;
    }
    layout.set_width(0); // as narrow as it goes: its longest word
    let smallest = layout.extents().1.width();
    layout.set_width(smallest.max(limit));
}

/// What a label holds: its text, its laid-out text, and GTK 3's per-label settings.
#[derive(Default)]
pub struct LabelState {
    text: RefCell<String>,
    layout: RefCell<Option<pango::Layout>>,
    /// The serial of the widget's own Pango context the layout was made for (GTK bumps it when the font or the
    /// settings change).
    serial: Cell<u32>,
    shadow: Cell<Option<Shadow>>,
    max_width_chars: Cell<i32>,
}

impl LabelState {
    /// The text laid out as GTK 3 laid it out for `widget` (rebuilt only when the text, font or settings changed).
    fn layout(&self, widget: &gtk4::Widget) -> pango::Layout {
        let own = widget.pango_context();
        if let Some(layout) = self.layout.borrow().as_ref()
            && own.serial() == self.serial.get()
        {
            return layout.clone();
        }
        let font_map = own.font_map().unwrap_or_else(pangocairo::FontMap::default);
        let context = font_map.create_context();
        if let Some(font) = own.font_description() {
            context.set_font_description(&font);
        }
        context.set_base_dir(own.base_dir());
        context.set_language(own.language().as_ref());
        pangocairo::functions::context_set_resolution(&context, pangocairo::functions::context_get_resolution(&own));
        pangocairo::functions::context_set_font_options(&context, gtk3_font_options(&widget.settings()).as_ref());
        context.set_round_glyph_positions(true);
        let layout = pango::Layout::new(&context);
        layout.set_text(&self.text.borrow());
        let chars = self.max_width_chars.get();
        if chars > 0 {
            wrap(&layout, chars);
        }
        self.layout.replace(Some(layout.clone()));
        self.serial.set(own.serial());
        layout
    }

    fn set_label(&self, widget: &gtk4::Widget, text: &str) {
        if *self.text.borrow() == text && self.layout.borrow().is_some() {
            return;
        }
        self.text.replace(text.to_owned());
        self.layout.replace(None);
        widget.update_property(&[gtk4::accessible::Property::Label(text)]);
        widget.queue_resize();
    }

    fn measure(&self, widget: &gtk4::Widget, orientation: gtk4::Orientation) -> (i32, i32, i32, i32) {
        let layout = self.layout(widget);
        let (width, height) = layout.pixel_size();
        if orientation == gtk4::Orientation::Horizontal {
            return (width, width, -1, -1);
        }
        let baseline = layout.baseline().div_euclid(pango::SCALE);
        (height, height, baseline, baseline)
    }

    fn snapshot(&self, widget: &gtk4::Widget, snapshot: &gtk4::Snapshot) {
        let layout = self.layout(widget);
        let (width, height) = layout.pixel_size();
        // Centred, as a label centres its text (xalign and yalign 0.5), with Python's floor division.
        let left = (widget.width() - width).div_euclid(2);
        let top = (widget.height() - height).div_euclid(2);
        snapshot.save();
        #[allow(clippy::cast_precision_loss)] // pixel sizes and counts: exact as floats
        snapshot.translate(&graphene::Point::new(left as f32, top as f32));
        if let Some(shadow) = self.shadow.get() {
            snapshot.translate(&graphene::Point::new(shadow.dx, shadow.dy));
            snapshot.append_layout(&layout, &shadow.color);
            snapshot.translate(&graphene::Point::new(-shadow.dx, -shadow.dy));
        }
        snapshot.append_layout(&layout, &widget.color());
        snapshot.restore();
    }
}

/// A label class: the shared drawing under a GType and CSS name of its own.
macro_rules! label_class {
    ($(#[$meta:meta])* $name:ident, $module:ident, $type_name:literal, $css_name:literal) => {
        mod $module {
            use super::*;

            #[derive(Default)]
            pub struct $name {
                pub state: LabelState,
            }

            #[glib::object_subclass]
            impl ObjectSubclass for $name {
                const NAME: &'static str = $type_name;
                type Type = super::$name;
                type ParentType = gtk4::Widget;

                fn class_init(klass: &mut Self::Class) {
                    klass.set_css_name($css_name);
                }
            }

            impl ObjectImpl for $name {}

            impl WidgetImpl for $name {
                fn measure(&self, orientation: gtk4::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
                    self.state.measure(self.obj().upcast_ref(), orientation)
                }

                fn snapshot(&self, snapshot: &gtk4::Snapshot) {
                    self.state.snapshot(self.obj().upcast_ref(), snapshot);
                }
            }
        }

        glib::wrapper! {
            $(#[$meta])*
            pub struct $name(ObjectSubclass<$module::$name>)
                @extends gtk4::Widget,
                @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget;
        }

        impl $name {
            /// A label showing `text`, with these CSS classes; `role` is what a screen reader says it is (a bar item
            /// that opens a flyout on a click is a button).
            #[must_use]
            pub fn new(text: &str, css_classes: &[&str], role: gtk4::AccessibleRole) -> Self {
                let label: Self = glib::Object::builder()
                    .property("css-classes", css_classes.iter().map(|c| (*c).to_owned()).collect::<Vec<String>>())
                    .property("accessible-role", role)
                    .build();
                label.set_label(text);
                label
            }

            /// The text shown.
            #[must_use]
            pub fn label(&self) -> String {
                self.imp().state.text.borrow().clone()
            }

            /// Show `text` (nothing is redone when it is the same).
            pub fn set_label(&self, text: &str) {
                self.imp().state.set_label(self.upcast_ref(), text);
            }

            /// The text laid out as GTK 3 laid it out.
            #[must_use]
            pub fn layout(&self) -> pango::Layout {
                self.imp().state.layout(self.upcast_ref())
            }
        }
    };
}

label_class!(
    /// A line of text drawn like Waybar's.
    BarLabel,
    bar_label,
    "NeodeskBarLabel",
    "label"
);

label_class!(
    /// A tray menu item's keyboard shortcut, as text (CSS name `accelerator`).
    AcceleratorLabel,
    accelerator_label,
    "NeodeskTrayMenuAccelerator",
    "accelerator"
);

impl BarLabel {
    /// A label with a blur-less shadow that wraps as a GTK 3 label set to wrap at `max_width_chars` does.
    #[must_use]
    pub fn wrapping(shadow: Shadow, max_width_chars: i32) -> Self {
        let label = Self::new("", &[], gtk4::AccessibleRole::Label);
        label.imp().state.shadow.set(Some(shadow));
        label.imp().state.max_width_chars.set(max_width_chars);
        label
    }
}
