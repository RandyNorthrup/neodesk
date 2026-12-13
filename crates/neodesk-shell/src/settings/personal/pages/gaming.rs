// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Settings, Gaming & Consoles page: Game Mode, per-monitor empty-screen OLED-safe screensaver,
//! and optional console firmware setup guides & 1-click import (`neodesk.settings.pages.gaming`).

use std::path::Path;
use std::rc::Rc;

use neodesk_compat_core::rom::{self, CONSOLE_SYSTEMS, FirmwareRequirement, FirmwareStatus};
use neodesk_core::compositor::neodesk::{NeoDeskComp, Request as CompRequest};
use neodesk_core::config::Value as ConfigValue;
use neodesk_core::launching;

use crate::settings::context::Desktop;
use crate::settings::controls::build::{action, choice, info, rows, toggle};
use crate::settings::controls::{PageSpec, Res, Row, RowAction, Section, SettingError, get, options, set};

const IDLE_CHOICES: [(&str, &str); 5] =
    [("60", "1 minute"), ("180", "3 minutes"), ("300", "5 minutes"), ("600", "10 minutes"), ("900", "15 minutes")];

const STYLE_CHOICES: [(&str, &str); 3] = [
    ("arc-drift", "Arc Drift (OLED-safe)"),
    ("clock-drift", "Minimal Clock Drift"),
    ("blackout", "Pure OLED Blackout (0% CPU)"),
];

fn failed(err: impl std::fmt::Display) -> SettingError {
    SettingError(err.to_string())
}

/// Settings page for Game Mode, per-monitor empty-screen screensaver, and optional console firmware.
pub struct GamingPage {
    desktop: Rc<Desktop>,
}

impl GamingPage {
    /// Bind the page to `desktop`.
    #[must_use]
    pub fn new(desktop: &Rc<Desktop>) -> Rc<Self> {
        Rc::new(Self { desktop: Rc::clone(desktop) })
    }

    fn set_game_mode(&self, enabled: bool) -> Res<()> {
        self.desktop.set_config("compositor", "game_mode", &ConfigValue::Bool(enabled))?;
        if let Some(comp) = NeoDeskComp::from_env() {
            let _ = comp.send(&CompRequest::SetGameMode { enabled });
        }
        Ok(())
    }

    fn firmware_rows(self: &Rc<Self>) -> Vec<Row> {
        let mut out = Vec::new();
        for spec in rom::firmware_capable_systems() {
            let status = rom::firmware_status(&self.desktop.dirs, spec.system);
            let status_label = match status {
                FirmwareStatus::Ready | FirmwareStatus::NotNeeded => "Ready",
                FirmwareStatus::OptionalMissing => "Optional — built-in open firmware active",
                FirmwareStatus::RequiredMissing => "Optional setup — firmware required to play",
            };
            let files_list: String = spec.firmware_files.iter().map(|f| f.filename).collect::<Vec<_>>().join(", ");
            let detail = format!("{status_label}. Expected: {files_list}. {}", spec.firmware_guide);

            let this = Rc::clone(self);
            let import_action = RowAction::with_text(
                "Import file",
                "Path to firmware file (e.g. ~/Downloads/bios.bin)",
                move |raw_path: String| {
                    let trimmed = raw_path.trim().trim_matches(['"', '\'']);
                    if trimmed.is_empty() {
                        return Err(SettingError::new("Enter the full path to your firmware file to import it."));
                    }
                    let expanded =
                        neodesk_core::config::expand_home(trimmed, &this.desktop.dirs.home).map_err(failed)?;
                    let dest = rom::import_firmware_file(&this.desktop.dirs, spec.system, Path::new(&expanded))
                        .map_err(SettingError)?;
                    Ok(format!("Imported {} firmware to {}", spec.name, dest.display()))
                },
            );

            out.push(Row {
                title: spec.name.to_owned(),
                detail,
                icon: String::new(),
                app_icon: spec.icon_name.to_owned(),
                actions: vec![import_action],
            });
        }
        out
    }

    #[allow(clippy::too_many_lines)] // builds three cohesive settings sections (Gaming, Screensaver, Firmware)
    fn basic(self: &Rc<Self>) -> Vec<Section> {
        let ready_no_fw =
            CONSOLE_SYSTEMS.iter().filter(|s| s.firmware_requirement == FirmwareRequirement::None).count();

        let gm_read = Rc::clone(self);
        let gm_write = Rc::clone(self);

        let ss_en_r = Rc::clone(self);
        let ss_en_w = Rc::clone(self);
        let ss_time_r = Rc::clone(self);
        let ss_time_w = Rc::clone(self);
        let ss_style_r = Rc::clone(self);
        let ss_style_w = Rc::clone(self);
        let ss_gm_r = Rc::clone(self);
        let ss_gm_w = Rc::clone(self);

        let vault_open = Rc::clone(self);
        let fw_rows = Rc::clone(self);

        vec![
            Section::new(
                "Gaming Performance",
                vec![
                    toggle(
                        "Game Mode",
                        get(move || Ok(gm_read.desktop.load()?.compositor.game_mode)),
                        set(move |enabled| gm_write.set_game_mode(enabled)),
                        "Enables variable refresh rate, direct scanout, pauses live wallpapers, and switches idle empty screens to zero-CPU black",
                    ),
                    action(
                        "Open Apps, Games & Consoles Hub",
                        get(|| {
                            let argv = vec!["neodesk-compat".to_owned()];
                            launching::spawn::<std::hash::RandomState>(&argv, None).map_err(failed)?;
                            Ok(None)
                        }),
                        "Manage Windows apps, Steam/Heroic/Lutris/Bottles games, all launchers, and console firmware",
                        false,
                    ),
                ],
            ),
            Section::new(
                "Empty-Monitor Screensaver",
                vec![
                    toggle(
                        "Protect idle empty monitors",
                        get(move || Ok(ss_en_r.desktop.load()?.screensaver.enabled)),
                        set(move |v| ss_en_w.desktop.set_config("screensaver", "enabled", &ConfigValue::Bool(v))),
                        "Runs an independent screensaver on any monitor that has nothing open and has not been moused over",
                    ),
                    choice(
                        "Start after",
                        get(|| Ok(options(&IDLE_CHOICES))),
                        get(move || Ok(ss_time_r.desktop.load()?.screensaver.idle_seconds.to_string())),
                        set(move |raw: String| {
                            let secs: i64 = raw.parse().map_err(failed)?;
                            ss_time_w.desktop.set_config("screensaver", "idle_seconds", &ConfigValue::Int(secs))
                        }),
                        "How long an untouched empty monitor waits before activating",
                    ),
                    choice(
                        "Screensaver style",
                        get(|| Ok(options(&STYLE_CHOICES))),
                        get(move || Ok(ss_style_r.desktop.load()?.screensaver.style)),
                        set(move |style: String| {
                            ss_style_w.desktop.set_config("screensaver", "style", &ConfigValue::Str(style))
                        }),
                        "Burn-in-safe drifting graphics or pure 0% CPU OLED black",
                    ),
                    toggle(
                        "Zero-overhead black screen while gaming",
                        get(move || Ok(ss_gm_r.desktop.load()?.screensaver.game_mode_blackout)),
                        set(move |v| {
                            ss_gm_w.desktop.set_config("screensaver", "game_mode_blackout", &ConfigValue::Bool(v))
                        }),
                        "Switches empty idle screens to static pure black (0% CPU/GPU) whenever Game Mode or a fullscreen game is active",
                    ),
                ],
            ),
            Section::new(
                "Native Console Systems & Optional Firmware",
                vec![
                    info(
                        "Built-in console support",
                        get(move || {
                            Ok(format!(
                                "{} console systems supported natively ({ready_no_fw} run immediately with no extra firmware). Double-click any ROM in File Explorer to play directly with top-bar slide-out options.",
                                CONSOLE_SYSTEMS.len()
                            ))
                        }),
                    ),
                    action(
                        "Open Firmware Folder",
                        get(move || {
                            let dir = rom::firmware_vault_dir(&vault_open.desktop.dirs);
                            let _ = std::fs::create_dir_all(&dir);
                            let argv = vec!["xdg-open".to_owned(), dir.to_string_lossy().into_owned()];
                            launching::spawn::<std::hash::RandomState>(&argv, None).map_err(failed)?;
                            Ok(None)
                        }),
                        "Drop legally dumped console BIOS/firmware files here or import them individually below",
                        false,
                    ),
                    rows(
                        "Optional Console Firmware Setup",
                        get(move || Ok(fw_rows.firmware_rows())),
                        "All console systems are ready",
                        "Optional systems that accept or require user-owned console firmware, with setup instructions",
                    ),
                ],
            ),
        ]
    }

    /// Build the Settings page specification.
    #[must_use]
    pub fn spec(self: &Rc<Self>) -> PageSpec {
        let this = Rc::clone(self);
        PageSpec::new("gaming", "Gaming & Consoles", "input-gaming-symbolic", move || this.basic(), Vec::new)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::structure::desktop;

    #[test]
    fn gaming_page_persists_screensaver_settings_and_lists_optional_firmware_guides() {
        let (desk, _home) = desktop();
        let page = GamingPage::new(&desk);
        let spec = page.spec();
        assert_eq!(spec.id, "gaming");

        let sections = (spec.basic)();
        assert_eq!(sections.len(), 3);
        assert_eq!(sections[1].title, "Empty-Monitor Screensaver");
        assert_eq!(sections[2].title, "Native Console Systems & Optional Firmware");

        let fw = page.firmware_rows();
        assert!(fw.iter().any(|r| r.title.contains("PlayStation (PS1)") && r.detail.contains("scph5501.bin")));
        assert!(fw.iter().any(|r| r.title.contains("PlayStation 2") && r.detail.contains("FreeMcBoot")));
        assert!(fw.iter().any(|r| r.title.contains("PlayStation 3") && r.detail.contains("PS3UPDAT.PUP")));

        desk.set_config("screensaver", "idle_seconds", &ConfigValue::Int(300)).expect("save idle_seconds");
        desk.set_config("screensaver", "style", &ConfigValue::Str("blackout".to_owned())).expect("save style");
        let cfg = desk.load().expect("reload config");
        assert_eq!(cfg.screensaver.idle_seconds, 300);
        assert_eq!(cfg.screensaver.style, "blackout");
        assert!(cfg.screensaver.game_mode_blackout);
    }
}
