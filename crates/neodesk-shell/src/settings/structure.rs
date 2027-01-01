// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Every Settings page's structure (sections, labels, descriptions, ranges, options) as the reviewed golden files
//! write it: each page's test renders the native page with the same fakes and compares it with
//! `tests/golden/settings/<page>.txt`.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::rc::Rc;

use neodesk_core::pyrepr;

use super::context::{Desktop, Outbox};
use super::controls::{Control, PageSpec, fmt_g};

/// Their options are whatever the machine has installed (themes, apps): not written.
pub const MACHINE_OPTIONS: [&str; 5] =
    ["Icons", "Cursor theme", "Interface font", "Pin an app", "Date format and first day of the week"];

fn read<T>(result: super::controls::Res<T>) -> T {
    result.unwrap_or_else(|err| panic!("the page could not be read: {err}"))
}

fn python_bool(value: bool) -> &'static str {
    if value { "True" } else { "False" }
}

/// One control's lines.
#[must_use]
pub fn describe(control: &Control, indent: &str) -> Vec<String> {
    let mut head = format!("{indent}{} {}", control.kind(), pyrepr::string(control.label()));
    if !control.description().is_empty() {
        let _ = write!(head, " — {}", control.description());
    }
    match control {
        Control::Slider(c) => {
            vec![format!("{head} [{}..{} step {}{}]", fmt_g(c.minimum), fmt_g(c.maximum), fmt_g(c.step), c.unit)]
        }
        Control::Choice(c) if !MACHINE_OPTIONS.contains(&c.label.as_str()) => {
            let mut lines = vec![head];
            for (value, label) in read((c.options)()) {
                lines.push(format!("{indent}  · {}: {label}", pyrepr::string(&value)));
            }
            lines
        }
        Control::Text(c) => vec![format!("{head} placeholder={}", pyrepr::string(&c.placeholder))],
        Control::Search(c) => vec![format!("{head} placeholder={}", pyrepr::string(&c.placeholder))],
        Control::Items(c) => {
            vec![format!("{head} add={} reorderable={}", pyrepr::string(&c.add_label), python_bool(c.reorderable))]
        }
        Control::Rows(c) => {
            let mut lines = vec![format!("{head} empty={}", pyrepr::string(&c.empty))];
            for row in read((c.rows)()) {
                let actions: Vec<String> = row
                    .actions
                    .iter()
                    .map(|a| {
                        let mut text = a.label.clone();
                        if a.secret {
                            text.push_str(" (secret)");
                        }
                        if a.destructive {
                            text.push_str(" (danger)");
                        }
                        if let Some(hint) = a.text_hint.as_ref().filter(|h| !h.is_empty()) {
                            let _ = write!(text, " [{hint}]");
                        }
                        text
                    })
                    .collect();
                lines.push(format!(
                    "{indent}  · {} | {} | {} | {}",
                    row.title,
                    row.detail,
                    row.icon,
                    actions.join(", ")
                ));
            }
            lines
        }
        Control::Group(c) => {
            let mut lines = vec![format!("{head} empty={}", pyrepr::string(&c.empty))];
            for child in read((c.controls)()) {
                lines.extend(describe(&child, &format!("{indent}    ")));
            }
            lines
        }
        Control::Action(c) => vec![format!("{head} destructive={}", python_bool(c.destructive))],
        _ => vec![head],
    }
}

/// A page as its golden file writes it.
#[must_use]
pub fn render(spec: &PageSpec) -> String {
    let mut lines = vec![format!("{} — {} ({})", spec.id, spec.title, spec.icon)];
    for (part, sections) in [("BASIC", (spec.basic)()), ("ADVANCED", (spec.advanced)())] {
        lines.push(part.to_owned());
        for section in sections {
            lines.push(format!(" {}", section.title));
            for control in &section.controls {
                lines.extend(describe(control, "  "));
            }
        }
    }
    lines.join("\n") + "\n"
}

/// The reviewed golden file of `name`.
///
/// # Panics
/// The file cannot be read (a test's failure).
#[must_use]
pub fn golden(name: &str) -> String {
    let path = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap())
        .join("../../tests/golden/settings")
        .join(format!("{name}.txt"));
    std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("{}: {err}", path.display()))
}

/// A desktop in a temporary home (kept while the returned folder is).
///
/// # Panics
/// No temporary folder can be made (a test's failure).
#[must_use]
pub fn desktop() -> (Rc<Desktop>, tempfile::TempDir) {
    let home = tempfile::tempdir().unwrap_or_else(|err| panic!("{err}"));
    let environ: std::collections::HashMap<String, String> = [
        ("HOME".to_owned(), home.path().display().to_string()),
        ("XDG_RUNTIME_DIR".to_owned(), home.path().join("run").display().to_string()),
    ]
    .into_iter()
    .collect();
    let dirs = neodesk_core::paths::resolve_from(&environ).unwrap_or_else(|err| panic!("{err}"));
    let (effects, _received) = futures_channel::mpsc::unbounded();
    (Desktop::new(dirs, Outbox::new(effects)), home)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_visible_text_contains_no_compat_layer_or_distro_jargon() {
        const FORBIDDEN: &[&str] = &[
            "wine",
            "proton",
            "waydroid",
            "winetricks",
            "dxvk",
            "vkd3d",
            "waybar",
            "arch repositories",
            "aur or local",
            "drm/kms",
            "hyprland.lua",
            "firewalld",
        ];
        for page in crate::settings::PAGES {
            let title = page.title.to_ascii_lowercase();
            for term in FORBIDDEN {
                assert!(!title.contains(term), "Settings page '{}' title contains forbidden term '{term}'", page.id);
            }
        }
        let dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("../../tests/golden/settings");
        for entry in std::fs::read_dir(&dir).expect("read golden settings dir").flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("txt") {
                continue;
            }
            let text = std::fs::read_to_string(&path).expect("read golden").to_ascii_lowercase();
            for term in FORBIDDEN {
                assert!(!text.contains(term), "Settings golden '{}' contains forbidden term '{term}'", path.display());
            }
        }
    }
}
