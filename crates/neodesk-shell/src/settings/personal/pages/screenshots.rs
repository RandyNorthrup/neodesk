// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Settings, Screenshots page: screen recording sound and capture shortcuts (`[screenshots]`).

use std::rc::Rc;

use neodesk_core::config::{ScreenshotsConfig, Value as ConfigValue};

use crate::settings::context::Desktop;
use crate::settings::controls::build::{choice, info};
use crate::settings::controls::{PageSpec, Res, Section, always, get, options, set};

/// Recording sound choices (`[screenshots] sound`).
pub const SOUND_LABELS: [(&str, &str); 4] = [
    ("none", "No sound"),
    ("system", "System sound"),
    ("microphone", "Microphone"),
    ("both", "System sound and microphone"),
];

/// The Screenshots page, bound to `[screenshots]` in `config.toml`.
pub struct ScreenshotsPage {
    desktop: Rc<Desktop>,
}

impl ScreenshotsPage {
    /// Bind the page to `desktop`.
    #[must_use]
    pub fn new(desktop: &Rc<Desktop>) -> Rc<Self> {
        Rc::new(Self { desktop: Rc::clone(desktop) })
    }

    /// Current `[screenshots]` settings.
    ///
    /// # Errors
    /// The config file is not valid.
    pub fn screenshots(&self) -> Res<ScreenshotsConfig> {
        Ok(self.desktop.load()?.screenshots)
    }

    /// The page specification.
    #[must_use]
    pub fn spec(self: &Rc<Self>) -> PageSpec {
        let page = Rc::clone(self);
        let basic = Rc::new(move || {
            let p_get = Rc::clone(&page);
            let p_set = Rc::clone(&page);
            vec![
                Section {
                    title: "Screen recording".to_owned(),
                    controls: vec![choice(
                        "Recording sound",
                        always(|| options(&SOUND_LABELS)),
                        get(move || Ok(p_get.screenshots()?.sound)),
                        set(move |v: String| p_set.desktop.set_config("screenshots", "sound", &ConfigValue::Str(v))),
                        "Audio included when recording the screen or a region",
                    )],
                },
                Section {
                    title: "Shortcuts".to_owned(),
                    controls: vec![
                        info(
                            "Capture toolbar",
                            always(|| "Print (choose area, window, full screen, freehand or record)".to_owned()),
                        ),
                        info("Quick capture", always(|| "Shift+Print (region) · Ctrl+Print (full screen)".to_owned())),
                    ],
                },
            ]
        });

        PageSpec {
            id: "screenshots".to_owned(),
            title: "Screenshots".to_owned(),
            icon: "camera-photo-symbolic".to_owned(),
            basic,
            advanced: Rc::new(Vec::new),
            on_leave: None,
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::settings::connected::fakes::{change, control};
    use crate::settings::structure;

    #[test]
    fn recording_sound_round_trips_through_config() {
        let (desktop, _dir) = structure::desktop();
        let page = ScreenshotsPage::new(&desktop);
        let spec = page.spec();
        assert_eq!(page.screenshots().unwrap().sound, "none");
        for value in ["system", "microphone", "both", "none"] {
            change(&control(&spec, "Recording sound"), value).unwrap();
            assert_eq!(page.screenshots().unwrap().sound, value);
        }
    }
}
