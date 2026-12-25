// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The keys and their changes, made through the system's own interfaces (`neodesk.osd.keys`, `neodesk.osd.actions`).
//!
//! brightness-up/down: the screen, 5 % steps, never fully dark (logind `SetBrightness`); kbd-up/down: the keyboard
//! backlight, 10 % steps (logind); volume-up/down: the default output, 5 % steps, up to 100 %; mute: toggled
//! (WirePlumber, in this process); media-play-pause/next/previous: MPRIS on the session bus. The steps are
//! desktop-osd's: wpctl's arithmetic for the volume (`wpctl set-volume -l 1 @DEFAULT_AUDIO_SINK@ 5%+`) and the
//! backlight's own range for the lights. The card shows the level after the change.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use neodesk_services::audio::{self, Audio, Device, Level, Sent};
use neodesk_services::backlight::{self, Backlight, BacklightError, SystemBus};

/// Brightness keys and their steps.
pub const LIGHT_KEYS: [(&str, i64); 2] = [("brightness-up", 1), ("brightness-down", -1)];
/// Keyboard backlight keys and their steps.
pub const KEYBOARD_KEYS: [(&str, i64); 2] = [("kbd-up", 1), ("kbd-down", -1)];
/// The volume keys.
pub const VOLUME_KEYS: [&str; 3] = ["volume-up", "volume-down", "mute"];
/// The microphone mute key.
pub const MIC_MUTE_KEY: &str = "mic-mute";
/// The media keys and what each asks the player.
pub const MEDIA_KEYS: [(&str, &str); 4] = [
    ("media-play-pause", "play-pause"),
    ("media-next", "next"),
    ("media-previous", "previous"),
    ("media-stop", "stop"),
];
/// A card without a change (for testing).
pub const SHOW: [&str; 4] = ["show-brightness", "show-kbd", "show-volume", "show-media"];
/// Every action, in the order `neodesk osd` lists them.
pub const ACTIONS: [&str; 16] = [
    "brightness-up",
    "brightness-down",
    "kbd-up",
    "kbd-down",
    "volume-up",
    "volume-down",
    "mute",
    "mic-mute",
    "media-play-pause",
    "media-next",
    "media-previous",
    "media-stop",
    "show-brightness",
    "show-kbd",
    "show-volume",
    "show-media",
];
const SCREEN_STEP_PERCENT: i64 = 5;
/// The lowest raw level keeps the screen from going fully dark.
const SCREEN_LOWEST: i64 = 2;
const KEYBOARD_STEP_PERCENT: i64 = 10;
const KEYBOARD_LOWEST: i64 = 0;
const VOLUME_STEP: f64 = 0.05; // 5 % on the cubic scale, as wpctl steps
const VOLUME_LIMIT: f64 = 1.0; // volume up stops at 100 % (wpctl -l 1); a louder output is brought down to it
/// The light tree the tests use instead of this computer's (`backlight` and `leds` under it).
pub const TEST_LIGHTS: &str = "NEODESK_TEST_LIGHTS";

/// The step of `key` among `keys`.
#[must_use]
pub fn step_of(keys: &[(&str, i64)], key: &str) -> Option<i64> {
    keys.iter().find(|(k, _)| *k == key).map(|(_, s)| *s)
}

/// What `key` asks the player.
#[must_use]
pub fn media_of(key: &str) -> Option<&'static str> {
    MEDIA_KEYS.iter().find(|(k, _)| *k == key).map(|(_, m)| *m)
}

/// A backlight and how a key steps it.
pub struct Light {
    backlight: Backlight<SystemBus>,
    step_percent: i64,
    lowest: i64,
}

impl Light {
    /// Step the light; its level in percent afterwards.
    ///
    /// # Errors
    /// There is no light, it cannot be read, or logind did not change it.
    pub fn step(&self, steps: i64) -> Result<i64, BacklightError> {
        self.backlight.step(steps, self.step_percent, self.lowest)
    }

    /// Its level in percent.
    ///
    /// # Errors
    /// There is no adjustable light.
    pub fn percent(&self) -> Result<i64, BacklightError> {
        self.backlight.percent().ok_or_else(|| BacklightError("this light cannot be adjusted".to_owned()))
    }
}

/// The screen and the keyboard backlight.
pub struct Lights {
    /// The screen.
    pub screen: Light,
    /// The keyboard backlight.
    pub keyboard: Light,
}

/// This computer's screen and keyboard backlights, set through logind on the system bus; with
/// `$NEODESK_TEST_LIGHTS` set (the tests), the light tree under it instead.
#[must_use]
pub fn system_lights() -> Lights {
    let (screens, leds) = match std::env::var_os(TEST_LIGHTS).filter(|v| !v.is_empty()) {
        Some(root) => (PathBuf::from(&root).join("backlight"), PathBuf::from(&root).join("leds")),
        None => (PathBuf::from(backlight::SCREENS), PathBuf::from(backlight::LEDS)),
    };
    lights(&screens, &leds)
}

fn lights(screens: &Path, leds: &Path) -> Lights {
    Lights {
        screen: Light {
            backlight: Backlight::new("backlight", screens, "", SystemBus, 0),
            step_percent: SCREEN_STEP_PERCENT,
            lowest: SCREEN_LOWEST,
        },
        keyboard: Light {
            backlight: Backlight::new("leds", leds, backlight::KEYBOARD_LIGHT, SystemBus, 0),
            step_percent: KEYBOARD_STEP_PERCENT,
            lowest: KEYBOARD_LOWEST,
        },
    }
}

/// The default output's level after a volume key, as wpctl works it out (None: not a volume key).
#[must_use]
pub fn volume_after(level: Level, action: &str) -> Option<Level> {
    match action {
        "volume-up" => Some(Level { volume: VOLUME_LIMIT.min(level.volume + VOLUME_STEP), muted: level.muted }),
        "volume-down" => Some(Level { volume: 0.0_f64.max(level.volume - VOLUME_STEP), muted: level.muted }),
        "mute" => Some(Level { volume: level.volume, muted: !level.muted }),
        _ => None,
    }
}

/// Apply a volume key to the default output: (the output, its level now). None: there is no output.
pub fn change_volume(output: &Audio, action: &str, sent: Option<Sent>) -> Option<(Device, Level)> {
    let device = output.default(audio::SINK)?;
    let level = output.level(device.id)?;
    let wanted = volume_after(level, action)?;
    let asked = output.change(device.id, Some(wanted.volume), Some(wanted.muted), sent)?;
    Some((device, asked))
}

/// Toggle mute on the default microphone input: (the input, its level now). None: there is no microphone.
pub fn change_mic_mute(audio_svc: &Audio, sent: Option<Sent>) -> Option<(Device, Level)> {
    let device = audio_svc.default(audio::SOURCE)?;
    let level = audio_svc.level(device.id)?;
    let asked = audio_svc.change(device.id, None, Some(!level.muted), sent)?;
    Some((device, asked))
}

/// A volume key in a process of its own: connect, change once PipeWire is ready, wait until it has the change.
///
/// # Errors
/// There is no sound output, or PipeWire did not take the change.
pub fn volume_once(action: &str) -> Result<(), String> {
    const PIPEWIRE_WAIT: std::time::Duration = std::time::Duration::from_secs(3);
    let main_loop = glib::MainLoop::new(None, false);
    let asked = Rc::new(std::cell::Cell::new(false));
    let failure: Rc<std::cell::RefCell<Option<String>>> =
        Rc::new(std::cell::RefCell::new(Some("PipeWire did not answer".to_owned())));
    let output: Rc<std::cell::RefCell<Option<Rc<Audio>>>> = Rc::default();
    let changed = {
        let (asked, failure, output, main_loop, action) =
            (Rc::clone(&asked), Rc::clone(&failure), Rc::clone(&output), main_loop.clone(), action.to_owned());
        Rc::new(move || {
            let Some(audio) = output.borrow().clone() else { return };
            if asked.get() || audio.state.get().is_none() {
                return; // no default output with a volume yet
            }
            asked.set(true);
            let (sent_failure, sent_loop) = (Rc::clone(&failure), main_loop.clone());
            let sent: Sent = Box::new(move |why| {
                sent_failure.replace(why);
                sent_loop.quit();
            });
            let ok = if action == MIC_MUTE_KEY {
                change_mic_mute(&audio, Some(sent)).is_some()
            } else {
                change_volume(&audio, &action, Some(sent)).is_some()
            };
            if !ok {
                failure.replace(Some("the sound device went away".to_owned()));
                main_loop.quit();
            }
        }) as Rc<dyn Fn()>
    };
    output.replace(Some(Audio::new(changed)));
    let give_up = main_loop.clone();
    glib::timeout_add_local_once(PIPEWIRE_WAIT, move || give_up.quit());
    main_loop.run();
    if !asked.get() {
        return Err("there is no sound output (PipeWire did not report one)".to_owned());
    }
    match failure.borrow().clone() {
        Some(why) => Err(format!("the volume may not have changed: {why}")),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_volume_steps_as_wpctl_does() {
        let level = Level { volume: 0.98, muted: false };
        assert_eq!(volume_after(level, "volume-up"), Some(Level { volume: 1.0, muted: false }));
        assert!((volume_after(level, "volume-down").expect("a key").volume - 0.93).abs() < 1e-9);
        assert_eq!(volume_after(level, "mute"), Some(Level { volume: 0.98, muted: true }));
        assert_eq!(volume_after(level, "other"), None);
    }
}
