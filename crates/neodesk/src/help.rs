// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native CLI `--help` text for `neodesk` and every subcommand (Phase 6B: zero Python dependency).

/// Full top-level help printed by `neodesk --help` / `neodesk -h`.
pub const TOP_LEVEL: &str = "\
usage: neodesk [-h] [--version] <command> [args...]

NeoDesk: native Rust + GTK 4 Wayland desktop environment and OS.

commands:
  config          create, check or show the config file
  theme           list, apply or restore desktop themes
  indexer         run, query or rebuild the file index
  launcher        open or close the search launcher
  switcher        open or close the window switcher
  dock            wake the orb or open/close the dock
  power-menu      open or close the power menu
  power-button    run the configured power button action (used by XF86PowerOff)
  session         close every app, then log out, restart, or shut down
  apps            open or close All applications
  settings        open or close Settings (optionally on a page)
  devices         open Device Manager or list connected hardware (`list`)
  accounts        manage Google, Microsoft & Apple accounts, OAuth sign-in, calendar sync & reminders
  diag            dump privacy-sanitized OS, hardware & app diagnostics (--markdown, --copy, --bundle)
  task-manager    open or close Task Manager (optionally on a tab)
  osd             trigger an OSD key action (brightness, volume, mic-mute, media)
  screenshot      take a screenshot or screen recording
  overview        open or close Workspace Overview
  emoji           open or close Emoji & Symbol Picker
  shortcuts       open or close Keyboard Shortcuts & Help overlay (Super+H)
  game-mode       toggle or inspect NeoDesk Game Mode (Super+G)
  color-picker    open Screen Color Picker (hex, rgb, hsl, history; alias: colour-picker)
  clipboard       open or manage Clipboard History
  keyboard        toggle the Wayland On-Screen Keyboard
  notifications   inspect or control native desktop notifications
  media           list or safely eject removable media drives
  drives          list OS drive letters, resolve D:\\ paths, sync automount, or test AutoPlay
  drive-share     open Target Drive Share (Thunderbolt / USB-C R/W drive sharing mode)
  cluster         open Thunderbolt Supercomputer Cluster (pool multi-device CPU/RAM/GPU)
  snap            open Window Snap Zones or snap active window to a zone
  explorer        open File Explorer windows
  open-link       open the web page of a shortcut file (.url, .webloc)
  view            open Image & PDF Preview Viewer (--markup opens inline editor)
  play            open native Video & Audio Media Player
  notes           open NeoDesk Notes
  calculator      open NeoDesk Calculator
  store           open App Store
  camera          open Camera (photos and videos)
  edit            open NeoDesk Edit (tabbed text & code editor)
  terminal        open NeoDesk Terminal (frosted-glass Wayland terminal)
  comp            run NeoDesk's native pure-Rust Wayland compositor (neodesk-comp)
  compat          install or manage isolated Windows apps and native Game Mode library
  setup           open the First-Run Setup Wizard
  migrate         migrate desktop configs to NeoDesk (or --rollback)
  warm            run the resident desktop host (neodesk-warm.service)
  bar             run the top bar (neodesk-bar.service)
  ping            check that the resident host answers
  stats           show key-to-screen latency measurements

options:
  -h, --help      show this help message and exit
  --version       show program's version number and exit";

/// Per-subcommand help text, or `None` for an unknown command.
#[must_use]
#[allow(clippy::too_many_lines)] // declarative subcommand help lookup table
pub fn subcommand(name: &str) -> Option<&'static str> {
    Some(match name {
        "config" => "usage: neodesk config [-h] {check,show,path}\n\nCreate, validate, or display the NeoDesk config.",
        "theme" => {
            "usage: neodesk theme [-h] {list,status,apply,restore} [name]\n\nList, inspect, apply, or restore desktop themes."
        }
        "indexer" => {
            "usage: neodesk indexer [-h] {serve,status,rebuild,search} [words...]\n\nRun, inspect, rebuild, or query the native file index."
        }
        "launcher" => {
            "usage: neodesk launcher [-h] [query...]\n\nOpen or close the launcher (optionally pre-filled with QUERY)."
        }
        "switcher" => {
            "usage: neodesk switcher [-h] [--view {grid,list,gallery}] [--preview SECONDS]\n\nOpen or close the live window switcher."
        }
        "dock" => "usage: neodesk dock [-h] {wake,toggle}\n\nWake the resting orb or toggle the Arc Burst dock.",
        "power-menu" => "usage: neodesk power-menu [-h]\n\nOpen or close the frosted-glass power menu.",
        "power-button" => {
            "usage: neodesk power-button [-h] [--locked]\n\nRun the configured power button action (Settings -> Power -> Power button; locked-screen safe with --locked)."
        }
        "session" => {
            "usage: neodesk session [-h] {log-out,restart,shut-down}\n\nAsk every app to close, then end the session. Apps with unsaved work can ask what to do with it."
        }
        "apps" => "usage: neodesk apps [-h]\n\nOpen or close the All Applications sheet.",
        "settings" => {
            "usage: neodesk settings [-h] [page]\n\nOpen or close Settings (optionally jumping directly to PAGE)."
        }
        "devices" => {
            "usage: neodesk devices [-h] [toggle|open|close|scan|list [--all]]\n\nOpen the frosted-glass Device Manager or list all detected hardware devices, drivers, and Hardware IDs."
        }
        "accounts" => {
            "usage: neodesk accounts [-h] {list [--json] | sign-in <google|microsoft> [--client-id ID] | sync | add-event <YYYY-MM-DD> <TITLE> [--provider google|microsoft] [--start HH:MM] [--end HH:MM] [--location LOC] | delete-event <ID> [--provider google|microsoft] | reminders [--all] [--json] | add-reminder <TITLE> [--date YYYY-MM-DD] [--time HH:MM] [--provider google|microsoft|local] | complete-reminder <ID> [--undo] | snooze-reminder <ID> [MINUTES] | dismiss-reminder <ID> | delete-reminder <ID> | check-reminders | remove <ID|EMAIL> | configure-google <CLIENT_SECRET.json>}\n\nManage OS-wide Google, Microsoft (Azure Entra ID), and Apple iCloud accounts, OAuth 2.0 tokens in the login keyring, bidirectional calendar sync, and native Reminders (create, notify, snooze, complete, dismiss)."
        }
        "diag" | "support-bundle" => {
            "usage: neodesk diag [-h] [--markdown] [--copy] [--hardware] [--app NAME] [--bundle [OUT.tar.gz]]\n\nCollect privacy-sanitized OS, GPU, hardware, runtime, and app troubleshooting info for GitHub compatibility reports and support requests."
        }
        "task-manager" => {
            "usage: neodesk task-manager [-h] [tab]\n\nOpen or close Task Manager (processes, performance, startup, users, details, services, health)."
        }
        "osd" => {
            "usage: neodesk osd [-h] <action>\n\nActions: brightness-up, brightness-down, kbd-up, kbd-down, volume-up, volume-down, mute, mic-mute, media-play-pause, media-next, media-previous, media-stop, show-brightness, show-kbd, show-volume, show-media."
        }
        "screenshot" => {
            "usage: neodesk screenshot [-h] {screen,selection,toolbar,window,stop}\n\nCapture screenshots or start/stop screen recordings."
        }
        "overview" => "usage: neodesk overview [-h]\n\nOpen or close the full-screen Workspace Overview.",
        "emoji" => "usage: neodesk emoji [-h]\n\nOpen or close the searchable Emoji & Symbol Picker.",
        "shortcuts" => {
            "usage: neodesk shortcuts [-h] [toggle|open|close]\n\nOpen or close the Keyboard Shortcuts & Help overlay (Super+H or Super+F1)."
        }
        "game-mode" => {
            "usage: neodesk game-mode [-h] [toggle|on|off|status]\n\nToggle, enable, disable, or inspect NeoDesk Game Mode (VRR, direct scanout, low latency; Super+G)."
        }
        "colour-picker" | "color-picker" => {
            "usage: neodesk color-picker [-h] [hex|rgb|hsl|history]\n\nPick a pixel color from the screen with live magnified loupe (alias: colour-picker)."
        }
        "clipboard" => {
            "usage: neodesk clipboard [-h] [toggle|open|close|clear|clear-all|list|copy TEXT...]\n\nOpen or manage Wayland Clipboard History."
        }
        "keyboard" => {
            "usage: neodesk keyboard [-h] [toggle|open|close|flip|emoji|dock|position [bottom|top|left|right|floating]]\n\nToggle or control the resizable Wayland On-Screen Keyboard (Super+Ctrl+K)."
        }
        "notifications" => {
            "usage: neodesk notifications [-h] [state|dnd-on|dnd-off|dnd-toggle|dismiss-all|clear|restore]\n\nInspect or control NeoDesk's native notification daemon."
        }
        "drives" => {
            "usage: neodesk drives [-h] [list | path <X:\\...> | sync | autoplay [LETTER]]\n\nList mounted OS drive letters, resolve Windows-style drive paths, sync automounting, or trigger removable-media AutoPlay."
        }
        "drive-share" => {
            "usage: neodesk drive-share [-h] [toggle|open|close|stop|status]\n\nOpen Thunderbolt & USB-C Target Drive Share mode to expose selected drives with Read/Write access strictly while enabled (Windows, macOS, iOS, iPadOS, Linux)."
        }
        "cluster" => {
            "usage: neodesk cluster [-h] [toggle|open|close|status|worker|encode <IN> <OUT> [--codec ... --peers ...]|llm <MODEL.gguf> [--mode auto|pool|rpc|speculative --draft <D>]|llm-bench <MODEL.gguf>]\n\nUnify chained Thunderbolt / USB4 and paired Ethernet devices into a pooled compute cluster for accelerated local LLMs, distributed builds, kernel remote RAM, media encoding, and GPU offload."
        }
        "media" => {
            "usage: neodesk media [-h] [list|eject TARGET]\n\nList mounted removable drives or safely unmount and power off TARGET."
        }
        "snap" => {
            "usage: neodesk snap [-h] [toggle|open|close|left|right|top-left|top-right|bottom-left|bottom-right|center|maximize]\n\nOpen visual Window Snap Zones or snap the active window immediately."
        }
        "explorer" => {
            "usage: neodesk explorer [-h] [PATH...]\n\nOpen native File Explorer (Home when no paths are given)."
        }
        "open-link" => {
            "usage: neodesk open-link [-h] FILE...\n\nOpen the web page that an Internet shortcut (.url) or a web location (.webloc) leads to."
        }
        "view" => {
            "usage: neodesk view [-h] [--markup] [FILE...]\n\nOpen native Image & PDF Preview Viewer (pass --markup to expand the inline Markup & Crop toolbar)."
        }
        "play" => "usage: neodesk play [-h] [--demo] [FILE...]\n\nOpen native Video & Audio Media Player.",
        "notes" => "usage: neodesk notes [-h]\n\nOpen native NeoDesk Notes.",
        "calculator" => "usage: neodesk calculator [-h]\n\nOpen native NeoDesk Calculator.",
        "store" => {
            "usage: neodesk store [-h] [--msstore-app | --play | --gaming | --category NAME]\n\nOpen native App Store to browse, search, install, and update Linux, Flatpak, Microsoft Store, and Google Play apps (pass --msstore-app for the standalone Windows 11 Fluent Microsoft Store window)."
        }
        "camera" => "usage: neodesk camera [-h] [--demo]\n\nOpen native Camera to take photos and record videos.",
        "edit" => "usage: neodesk edit [-h] [FILE...]\n\nOpen native frosted-glass tabbed Text & Codepad Editor.",
        "terminal" => "usage: neodesk terminal [-h] [-e CMD...]\n\nOpen native frosted-glass Wayland Terminal.",
        "comp" => {
            "usage: neodesk comp [-h] [float [ADDR] | --headless | --nested] [--width W] [--height H] [--scale S] [--socket NAME] [--exec CMD...]\n\nRun NeoDesk's native pure-Rust Wayland compositor (Smithay), or toggle floating mode on a window."
        }
        "compat" => {
            "usage: neodesk compat [-h] [APP_OR_ROM] | [--configure FILE | --inspect FILE | --list | --games | --caps | --recipes | --systems | --firmware | --launch APP_ID [--files FILE...] | --uninstall APP_ID]\n\nRun or install Windows apps and native console ROMs with slide-down controls, automatic optimization profiles, and your unified game library."
        }
        "setup" => {
            "usage: neodesk setup [-h] [--if-needed | --check-components | --install-components]\n\nOpen the First-Run Setup Wizard, or verify/install all mandatory system components."
        }
        "migrate" => {
            "usage: neodesk migrate [-h] [--rollback] [--bar | --desktop | --explorer]\n\nMigrate Hyprland, Waybar, or Thunar settings to NeoDesk, or roll back cleanly."
        }
        "warm" => "usage: neodesk warm [-h]\n\nRun the resident desktop process (started by neodesk-warm.service).",
        "bar" => {
            "usage: neodesk bar [-h] [menubar {toggle,show,hide,state,shift-on,shift-off,shift-state,customize,edit-shift}]\n\nRun the native top bar, or toggle/inspect/customize the stateful 30 px slide-out bar."
        }
        "ping" => "usage: neodesk ping [-h]\n\nCheck that the resident desktop host is running and answering.",
        "stats" => "usage: neodesk stats [-h]\n\nPrint key-to-screen latency measurements from the resident host.",
        _ => return None,
    })
}

/// Render help for `topic` (`None` = top-level help), returning `None` if `topic` is unknown.
#[must_use]
pub fn render(topic: Option<&str>) -> Option<&'static str> {
    match topic {
        None => Some(TOP_LEVEL),
        Some(cmd) => subcommand(cmd),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn top_level_and_key_subcommands_render_cleanly() {
        let top = render(None).expect("top-level help");
        assert!(top.contains("NeoDesk"));
        for cmd in [
            "config",
            "theme",
            "launcher",
            "explorer",
            "store",
            "camera",
            "notes",
            "calculator",
            "setup",
            "snap",
            "osd",
            "clipboard",
            "overview",
            "compat",
            "game-mode",
            "shortcuts",
            "devices",
        ] {
            assert!(top.contains(cmd), "top-level help missing {cmd}");
            let sub = render(Some(cmd)).expect("subcommand help");
            assert!(sub.contains(&format!("neodesk {cmd}")), "subcommand help malformed for {cmd}");
        }
        assert_eq!(render(Some("nonexistent")), None);
    }
}
