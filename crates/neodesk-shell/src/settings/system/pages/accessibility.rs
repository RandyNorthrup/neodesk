//! Settings → Accessibility: text scaling, high contrast, cursor size, reduced motion, screen reader, and keyboard.

use std::rc::Rc;

use crate::settings::controls::build::{action, choice, toggle};
use crate::settings::controls::{PageSpec, Section, always, get, options, set};
use crate::settings::system::backends::accessibility::{AccessibilityBackend, CURSOR_SIZES, TEXT_SCALES};

/// Accessibility page bound to an [`AccessibilityBackend`].
pub struct AccessibilityPage {
    backend: Rc<dyn AccessibilityBackend>,
}

impl AccessibilityPage {
    /// Construct the page backed by `backend`.
    #[must_use]
    pub fn new(backend: Rc<dyn AccessibilityBackend>) -> Rc<Self> {
        Rc::new(Self { backend })
    }

    /// Build the [`PageSpec`] for Settings.
    #[must_use]
    pub fn spec(self: &Rc<Self>) -> PageSpec {
        let b = Rc::clone(&self.backend);
        PageSpec::basic_only(
            "accessibility",
            "Accessibility",
            "preferences-desktop-accessibility-symbolic",
            move || {
                let (scale_read, scale_write) = (Rc::clone(&b), Rc::clone(&b));
                let (contrast_read, contrast_write) = (Rc::clone(&b), Rc::clone(&b));
                let (cursor_read, cursor_write) = (Rc::clone(&b), Rc::clone(&b));
                let (motion_read, motion_write) = (Rc::clone(&b), Rc::clone(&b));
                let (reader_read, reader_write) = (Rc::clone(&b), Rc::clone(&b));
                let osk_backend = Rc::clone(&b);
                vec![
                    Section::new(
                        "Vision",
                        vec![
                            choice(
                                "Text size",
                                always(|| options(TEXT_SCALES)),
                                get(move || scale_read.text_scale()),
                                set(move |v: String| scale_write.set_text_scale(&v)),
                                "Scale interface text across GTK and desktop apps",
                            ),
                            toggle(
                                "High contrast",
                                get(move || contrast_read.high_contrast()),
                                set(move |on: bool| contrast_write.set_high_contrast(on)),
                                "Increase border and text contrast",
                            ),
                            choice(
                                "Cursor size",
                                always(|| options(CURSOR_SIZES)),
                                get(move || cursor_read.cursor_size()),
                                set(move |v: String| cursor_write.set_cursor_size(&v)),
                                "",
                            ),
                            toggle(
                                "Reduced motion",
                                get(move || motion_read.reduced_motion()),
                                set(move |on: bool| motion_write.set_reduced_motion(on)),
                                "Minimise desktop transitions and animations",
                            ),
                        ],
                    ),
                    Section::new(
                        "Assistive tools",
                        vec![
                            toggle(
                                "Screen reader",
                                get(move || reader_read.screen_reader()),
                                set(move |on: bool| reader_write.set_screen_reader(on)),
                                "Speak interface elements with Orca",
                            ),
                            action(
                                "Toggle on-screen keyboard",
                                get(move || osk_backend.toggle_on_screen_keyboard().map(Some)),
                                "Open or close NeoDesk's native touch keyboard",
                                false,
                            ),
                        ],
                    ),
                ]
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};

    use super::*;
    use crate::settings::controls::{Control, Res};

    struct FakeA11y {
        scale: RefCell<String>,
        high_contrast: Cell<bool>,
        cursor: RefCell<String>,
        reader: Cell<bool>,
        reduced: Cell<bool>,
        kb_toggled: Cell<bool>,
    }

    impl AccessibilityBackend for FakeA11y {
        fn text_scale(&self) -> Res<String> {
            Ok(self.scale.borrow().clone())
        }
        fn set_text_scale(&self, value: &str) -> Res<()> {
            self.scale.replace(value.to_owned());
            Ok(())
        }
        fn high_contrast(&self) -> Res<bool> {
            Ok(self.high_contrast.get())
        }
        fn set_high_contrast(&self, on: bool) -> Res<()> {
            self.high_contrast.set(on);
            Ok(())
        }
        fn cursor_size(&self) -> Res<String> {
            Ok(self.cursor.borrow().clone())
        }
        fn set_cursor_size(&self, size: &str) -> Res<()> {
            self.cursor.replace(size.to_owned());
            Ok(())
        }
        fn screen_reader(&self) -> Res<bool> {
            Ok(self.reader.get())
        }
        fn set_screen_reader(&self, on: bool) -> Res<()> {
            self.reader.set(on);
            Ok(())
        }
        fn reduced_motion(&self) -> Res<bool> {
            Ok(self.reduced.get())
        }
        fn set_reduced_motion(&self, on: bool) -> Res<()> {
            self.reduced.set(on);
            Ok(())
        }
        fn toggle_on_screen_keyboard(&self) -> Res<String> {
            self.kb_toggled.set(true);
            Ok("toggled".to_owned())
        }
    }

    #[test]
    fn accessibility_page_toggles_and_scales_cleanly() {
        let fake = Rc::new(FakeA11y {
            scale: RefCell::new("1.0".to_owned()),
            high_contrast: Cell::new(false),
            cursor: RefCell::new("24".to_owned()),
            reader: Cell::new(false),
            reduced: Cell::new(false),
            kb_toggled: Cell::new(false),
        });
        let spec = AccessibilityPage::new(Rc::clone(&fake) as Rc<dyn AccessibilityBackend>).spec();
        let sections = (spec.basic)();
        assert_eq!(sections.len(), 2);
        if let Control::Choice(c) = &sections[0].controls[0] {
            (c.set)("1.5".to_owned()).expect("scale");
        }
        assert_eq!(fake.scale.borrow().as_str(), "1.5");
        if let Control::Action(a) = &sections[1].controls[1] {
            (a.run)().expect("toggle kb");
        }
        assert!(fake.kb_toggled.get());
    }
}
