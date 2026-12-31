// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The `neodesk` command.
//!
//! Fast native Rust CLI dispatcher for NeoDesk OS. Every NeoDesk shortcut invokes it in ~1 ms and forwards
//! surface requests straight to the resident desktop process (`neodesk-shell`), launches sibling native
//! binaries (`neodesk-bar`, `neodesk-explorer`, `neodesk-indexer`, `neodesk-comp`, `neodesk-compat`, etc.),
//! and provides `ping`, `stats`, `config`, `theme`, `drives`, `cluster`, `devices`, and `--version`.

mod diag;
mod help;

use std::ffi::OsString;
use std::io::{self, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::Duration;

use neodesk_compat_core::games::GameModeCapabilities;
use neodesk_compat_core::ops as compat_ops;
use neodesk_compat_core::recipes as compat_recipes;
use neodesk_compat_core::rom as compat_rom;
use neodesk_core::ipc::{self, IpcError, Request};
use neodesk_core::migrate;
use neodesk_core::paths::{self, XdgDirs};
use neodesk_core::theme::{apply as theme_apply, model as theme_model};
use neodesk_core::{config, launching, pyrepr};
use serde_json::Value;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const EXIT_OK: u8 = 0;
const EXIT_FAILED: u8 = 1;
const EXIT_USAGE: u8 = 2;
const EXIT_NOT_RUNNING: u8 = 3;
/// Opening a surface may read app lists and browser history first.
const UI_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const DOCK_ACTIONS: &[&str] = &["wake", "toggle"];
const SWITCHER_VIEWS: &[&str] = &["grid", "list", "gallery"];
const CONFIG_ACTIONS: &[&str] = &["check", "show", "path"];
/// The screenshot keys' actions (docs/native/screenshots.md): the whole screen, a selection (window pick with Space),
/// the toolbar, the focused window, and stopping a recording (the bar's indicator).
const SCREENSHOT_ACTIONS: &[&str] = &["screen", "selection", "toolbar", "window", "stop"];
const NOTIFICATION_ACTIONS: &[&str] = &["state", "dnd-on", "dnd-off", "dnd-toggle", "dismiss-all", "clear", "restore"];
const MENUBAR_ACTIONS: &[&str] =
    &["toggle", "show", "hide", "state", "shift-on", "shift-off", "shift-state", "customize", "edit-shift"];
const CLIPBOARD_ACTIONS: &[&str] = &["toggle", "open", "close", "type", "stop", "clear", "clear-all", "list"];
const COLOUR_FORMATS: &[&str] = &["hex", "rgb", "hsl"];
const KEYBOARD_ACTIONS: &[&str] = &["toggle", "open", "close", "flip", "emoji", "dock", "position"];
const KEYBOARD_POSITIONS: &[&str] = &["bottom", "top", "left", "right", "floating"];
const SNAP_ACTIONS: &[&str] = &[
    "toggle",
    "open",
    "close",
    "left",
    "right",
    "top-left",
    "top-right",
    "bottom-left",
    "bottom-right",
    "center",
    "maximize",
];
/// The key OSD's actions (`neodesk.osd.keys.ACTIONS`).
const OSD_ACTIONS: &[&str] = &[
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
/// The native file index's program, installed in the same folder as this command.
const INDEXER: &str = "neodesk-indexer";
const INDEXER_ACTIONS: &[&str] = &["serve", "status", "rebuild", "search"];
/// The native desktop process (`neodesk warm`), installed in the same folder as this command.
const SHELL: &str = "neodesk-shell";
/// The native bar's program, installed in the same folder as this command.
const BAR: &str = "neodesk-bar";
/// File Explorer's resident process, installed in the same folder as this command.
const EXPLORER: &str = "neodesk-explorer";
/// The native image viewer (`neodesk view`), installed in the same folder as this command.
const VIEW: &str = "neodesk-view";
/// The native Notes app (`neodesk notes`), installed in the same folder as this command.
const NOTES: &str = "neodesk-notes";
/// The native Calculator app (`neodesk calculator`), installed in the same folder as this command.
const CALCULATOR: &str = "neodesk-calculator";
/// The native first-run setup wizard (`neodesk setup`), installed in the same folder as this command.
const SETUP: &str = "neodesk-setup";
/// The native App Store (`neodesk store`), installed in the same folder as this command.
const STORE: &str = "neodesk-store";
/// The native Camera / Photo Booth app (`neodesk camera`), installed in the same folder as this command.
const CAMERA: &str = "neodesk-camera";
/// The native Video & Audio Media Player (`neodesk play`), installed in the same folder as this command.
const PLAYER: &str = "neodesk-player";
/// The native Text & Codepad Editor (`neodesk edit`), installed in the same folder as this command.
const EDIT: &str = "neodesk-edit";
/// The native frosted-glass Terminal (`neodesk terminal`), installed in the same folder as this command.
const TERMINAL: &str = "neodesk-terminal";
/// The native pure-Rust Wayland compositor (`neodesk comp`), installed in the same folder as this command.
const COMP: &str = "neodesk-comp";
/// The native Windows App Installer & Game Mode runtime manager (`neodesk compat`), beside this command.
const COMPAT: &str = "neodesk-compat";
/// What File Explorer is asked to do: open a window on the paths (none: Home).
const EXPLORER_OPEN: &str = "open";
/// File Explorer's option to open a window as it starts (when it was not running yet).
const EXPLORER_OPEN_OPTION: &str = "--open";

/// Which migration switch `neodesk migrate` executes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MigrateMode {
    Core,
    Bar,
    Desktop,
    Explorer,
}

/// What the command line asks for, when it is something this command does itself.
#[derive(Debug, Clone, PartialEq)]
enum Native {
    Version,
    Help(Option<String>),
    Ping,
    Stats,
    Config(String),
    /// A request for the resident process (a key).
    Surface(Request),
    /// `shortcuts`: open/close Keyboard Shortcuts & Help overlay.
    /// `game-mode [toggle|on|off|status]`: toggle or inspect NeoDesk Game Mode (`Super+G`).
    GameMode(String),
    /// A key OSD action dispatched directly to the resident desktop host.
    Osd(String),
    /// `indexer ACTION [WORDS]`: the native file index runs it (the words after `indexer`).
    Indexer(Vec<String>),
    /// `warm`: the native desktop process runs in this process's place.
    Warm,
    /// `bar`: the native bar runs in this process's place.
    Bar,
    /// `bar menubar [toggle|show|hide|state]`: control the slide-out App Menu Bar Tray over D-Bus.
    BarMenuBar(String),
    /// `media` / `drives`: OS-wide drive letters, automount sync, and removable-media `AutoPlay`.
    Drives(Vec<String>),
    /// `cluster [status|pair|unpair|ram-pool|build-pool|worker|encode|llm ...]`: unified compute cluster CLI.
    Cluster(Vec<String>),
    /// `devices list [--all | --json]`: inspect bare-metal hardware inventory from the CLI (`H237`).
    DevicesList {
        include_hidden: bool,
        json: bool,
    },
    /// `diag` / `support-bundle`: privacy-sanitized OS, hardware & app diagnostics dump (`H262`).
    Diag(diag::DiagOptions),
    /// `explorer [PATH…]`: File Explorer opens a window on the paths (as given; made absolute when sent).
    Explorer(Vec<String>),
    /// `open-link FILE…`: open the web pages that Internet shortcuts (`.url`, `.webloc`) lead to.
    OpenLink(Vec<String>),
    /// `view [FILE…]`: native GTK 4 image viewer runs in this process's place.
    View(Vec<String>),
    /// `notes`: Apple Notes-style native GTK 4 Notes app runs in this process's place.
    Notes,
    /// `calculator`: Windows 11-style native GTK 4 Calculator runs in this process's place.
    Calculator,
    /// `setup [--check-components | --install-components | --if-needed]`: native first-run setup wizard.
    Setup(Vec<String>),
    /// `store [--category NAME]`: native GTK 4 App Store runs in this process's place.
    Store(Vec<String>),
    /// `accounts {list|sign-in|sync|add-event|remove|configure-google}`: OS-wide OAuth & calendar accounts (`H265`).
    Accounts(Vec<String>),
    /// `camera`: native GTK 4 Camera & Photo Booth runs in this process's place.
    Camera(Vec<String>),
    /// `play [FILE…]`: native GTK 4 Video & Audio Media Player runs in this process's place.
    Play(Vec<String>),
    /// `edit [FILE…]`: native GTK 4 tabbed Text & Codepad Editor runs in this process's place.
    Edit(Vec<String>),
    /// `terminal [-e CMD…]`: native GTK 4 frosted-glass Terminal runs in this process's place.
    Terminal(Vec<String>),
    /// `comp [--headless | --nested ...]`: native pure-Rust Wayland compositor runs in this process's place.
    Comp(Vec<String>),
    /// `window {list|capture|click|key|type}`: non-disruptive off-workspace window control & screenshot.
    Window(Vec<String>),
    /// `workspace capture <WORKSPACE> <OUT.png> [--monitor NAME]`: off-workspace screenshot without switching.
    Workspace(Vec<String>),
    /// `compat [FILE.exe | --list | --games | --caps ...]`: native Windows App & Game Mode manager.
    Compat(Vec<String>),
    /// `theme list|status|apply [NAME]|restore`: native theme CLI.
    Theme(String, Option<String>),
    /// `migrate [--rollback] [--bar | --desktop | --explorer]`: native migration CLI.
    Migrate {
        mode: MigrateMode,
        rollback: bool,
    },
}

/// Parse the command line into a native action, or `None` for unrecognized invocations.
#[allow(clippy::too_many_lines)] // top-level CLI argument match table
fn parse(args: &[String]) -> Option<Native> {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["-h" | "--help"] => return Some(Native::Help(None)),
        [cmd, "-h" | "--help"] if help::subcommand(cmd).is_some() => {
            return Some(Native::Help(Some((*cmd).to_owned())));
        }
        _ if words.iter().any(|w| matches!(*w, "-h" | "--help")) => return None,
        _ => {}
    }
    let one_of = |word: &str, choices: &[&str]| choices.contains(&word).then(|| word.to_owned());
    Some(match words.as_slice() {
        ["--version"] => Native::Version,
        ["ping"] => Native::Ping,
        ["warm"] => Native::Warm,
        ["stats"] => Native::Stats,
        ["config", action] => Native::Config(one_of(action, CONFIG_ACTIONS)?),
        ["theme", action @ ("list" | "status" | "restore")] => Native::Theme((*action).to_owned(), None),
        ["theme", "apply"] => Native::Theme("apply".to_owned(), None),
        ["theme", "apply", name] if !name.starts_with('-') => {
            Native::Theme("apply".to_owned(), Some((*name).to_owned()))
        }
        ["dock", action] => Native::Surface(Request::new("dock").with("action", one_of(action, DOCK_ACTIONS)?)),
        ["power-menu"] => Native::Surface(Request::new("power-menu")),
        ["media"] | ["media", "list"] => Native::Surface(Request::new("media").with("action", "list")),
        ["media", "eject", target] if !target.starts_with('-') => {
            Native::Surface(Request::new("media").with("action", "eject").with("target", *target))
        }
        ["drives", rest @ ..] => Native::Drives(rest.iter().map(|w| (*w).to_owned()).collect()),
        ["drive-share"] => Native::Surface(Request::new("drive-share").with("action", "toggle")),
        ["drive-share", action @ ("toggle" | "open" | "close" | "stop" | "status")] => {
            Native::Surface(Request::new("drive-share").with("action", *action))
        }
        ["cluster"] => Native::Surface(Request::new("cluster").with("action", "toggle")),
        ["cluster", action @ ("toggle" | "open" | "close")] => {
            Native::Surface(Request::new("cluster").with("action", *action))
        }
        ["cluster", rest @ ..] => Native::Cluster(rest.iter().map(|w| (*w).to_owned()).collect()),

        ["overview"] => Native::Surface(Request::new("overview")),
        ["emoji"] => Native::Surface(Request::new("emoji")),
        ["shortcuts"] => Native::Surface(Request::new("shortcuts").with("action", "toggle")),
        ["shortcuts", action @ ("toggle" | "open" | "close")] => {
            Native::Surface(Request::new("shortcuts").with("action", *action))
        }
        ["game-mode"] => Native::GameMode("toggle".to_owned()),
        ["game-mode", action @ ("toggle" | "on" | "off" | "status")] => Native::GameMode((*action).to_owned()),
        ["colour-picker" | "color-picker"] => Native::Surface(Request::new("colour-picker").with("action", "toggle")),
        ["colour-picker" | "color-picker", "history"] => {
            Native::Surface(Request::new("colour-picker").with("action", "history"))
        }
        ["colour-picker" | "color-picker", fmt] if COLOUR_FORMATS.contains(fmt) => {
            Native::Surface(Request::new("colour-picker").with("action", "toggle").with("format", *fmt))
        }

        ["keyboard"] => Native::Surface(Request::new("keyboard").with("action", "toggle")),
        ["keyboard", "show"] => Native::Surface(Request::new("keyboard").with("action", "open")),
        ["keyboard", "hide"] => Native::Surface(Request::new("keyboard").with("action", "close")),
        ["keyboard", "position", pos] => Native::Surface(
            Request::new("keyboard").with("action", "position").with("position", one_of(pos, KEYBOARD_POSITIONS)?),
        ),
        ["keyboard", action] => {
            Native::Surface(Request::new("keyboard").with("action", one_of(action, KEYBOARD_ACTIONS)?))
        }
        ["snap"] => Native::Surface(Request::new("snap").with("action", "toggle")),
        ["snap", action] => Native::Surface(Request::new("snap").with("action", one_of(action, SNAP_ACTIONS)?)),
        ["apps"] => Native::Surface(Request::new("all-apps")),
        ["settings"] => Native::Surface(Request::new("settings").with("page", "")),
        ["settings", page] if !page.starts_with('-') => Native::Surface(Request::new("settings").with("page", *page)),
        ["devices"] => Native::Surface(Request::new("devices").with("action", "toggle")),
        ["devices", action @ ("toggle" | "open" | "close" | "scan")] => {
            Native::Surface(Request::new("devices").with("action", *action))
        }
        ["devices", "list"] => Native::DevicesList { include_hidden: false, json: false },
        ["devices", "list", "--all"] => Native::DevicesList { include_hidden: true, json: false },
        ["devices", "list", "--json"] => Native::DevicesList { include_hidden: false, json: true },
        ["devices", "list", "--all", "--json"] | ["devices", "list", "--json", "--all"] => {
            Native::DevicesList { include_hidden: true, json: true }
        }
        ["diag", rest @ ..] => Native::Diag(diag::parse_options(rest)?),
        ["support-bundle", rest @ ..] => {
            let mut opts = diag::parse_options(rest)?;
            if opts.bundle.is_none() {
                opts.bundle = Some(diag::BundleTarget::DefaultDownloads);
            }
            Native::Diag(opts)
        }
        ["task-manager"] => Native::Surface(Request::new("task-manager").with("tab", "")),
        ["task-manager", tab] if !tab.starts_with('-') => {
            Native::Surface(Request::new("task-manager").with("tab", *tab))
        }
        ["osd", action] => Native::Osd(one_of(action, OSD_ACTIONS)?),
        ["screenshot", action] => {
            Native::Surface(Request::new("screenshot").with("action", one_of(action, SCREENSHOT_ACTIONS)?))
        }
        ["notifications"] => Native::Surface(Request::new("notifications").with("action", "state")),
        ["notifications", action] => {
            Native::Surface(Request::new("notifications").with("action", one_of(action, NOTIFICATION_ACTIONS)?))
        }
        ["clipboard"] => Native::Surface(Request::new("clipboard").with("action", "toggle")),
        ["clipboard", action] => {
            Native::Surface(Request::new("clipboard").with("action", one_of(action, CLIPBOARD_ACTIONS)?))
        }
        ["clipboard", "copy", text @ ..] if !text.is_empty() && text.iter().all(|w| !w.starts_with('-')) => {
            Native::Surface(Request::new("clipboard").with("action", "copy").with("text", text.join(" ")))
        }
        ["launcher", query @ ..] if query.iter().all(|w| !w.starts_with('-')) => {
            Native::Surface(Request::new("launcher").with("query", query.join(" ")))
        }
        ["switcher", options @ ..] => Native::Surface(switcher(options)?),
        ["bar"] => Native::Bar,
        ["bar", "menubar"] => Native::BarMenuBar("toggle".to_owned()),
        ["bar", "menubar", action] => Native::BarMenuBar(one_of(action, MENUBAR_ACTIONS)?),
        ["explorer", paths @ ..] if paths.iter().all(|w| !w.starts_with('-')) => {
            Native::Explorer(paths.iter().map(|w| (*w).to_owned()).collect())
        }
        ["open-link", files @ ..] if !files.is_empty() && files.iter().all(|w| !w.starts_with('-')) => {
            Native::OpenLink(files.iter().map(|w| (*w).to_owned()).collect())
        }
        ["view", files @ ..] => Native::View(files.iter().map(|w| (*w).to_owned()).collect()),
        ["notes"] => Native::Notes,
        ["calculator"] => Native::Calculator,
        ["setup", rest @ ..] => Native::Setup(rest.iter().map(|w| (*w).to_owned()).collect()),
        ["store", rest @ ..] => Native::Store(rest.iter().map(|w| (*w).to_owned()).collect()),
        ["accounts", rest @ ..] => Native::Accounts(rest.iter().map(|w| (*w).to_owned()).collect()),
        ["camera"] => Native::Camera(Vec::new()),
        ["camera", "--demo"] => Native::Camera(vec!["--demo".to_owned()]),
        ["play", files @ ..] => Native::Play(files.iter().map(|w| (*w).to_owned()).collect()),
        ["edit", files @ ..] => Native::Edit(files.iter().map(|w| (*w).to_owned()).collect()),
        ["terminal", rest @ ..] => Native::Terminal(rest.iter().map(|w| (*w).to_owned()).collect()),
        ["comp", rest @ ..] => Native::Comp(rest.iter().map(|w| (*w).to_owned()).collect()),
        ["window", rest @ ..] => Native::Window(rest.iter().map(|w| (*w).to_owned()).collect()),
        ["workspace", rest @ ..] => Native::Workspace(rest.iter().map(|w| (*w).to_owned()).collect()),
        ["compat", rest @ ..] => Native::Compat(rest.iter().map(|w| (*w).to_owned()).collect()),
        ["games", rest @ ..] => Native::Compat(rest.iter().map(|w| (*w).to_owned()).collect()),
        ["migrate", rest @ ..] => parse_migrate(rest)?,
        ["indexer", action, rest @ ..]
            if INDEXER_ACTIONS.contains(action) && rest.iter().all(|w| !w.starts_with('-')) =>
        {
            Native::Indexer(words[1..].iter().map(|w| (*w).to_owned()).collect())
        }
        _ => return None,
    })
}

/// `neodesk migrate [--rollback] [--bar | --desktop | --explorer]`.
fn parse_migrate(options: &[&str]) -> Option<Native> {
    let mut mode: Option<MigrateMode> = None;
    let mut rollback = false;
    for &opt in options {
        match opt {
            "--rollback" if !rollback => rollback = true,
            "--bar" if mode.is_none() => mode = Some(MigrateMode::Bar),
            "--desktop" if mode.is_none() => mode = Some(MigrateMode::Desktop),
            "--explorer" if mode.is_none() => mode = Some(MigrateMode::Explorer),
            _ => return None,
        }
    }
    Some(Native::Migrate { mode: mode.unwrap_or(MigrateMode::Core), rollback })
}

/// `neodesk switcher [--view VIEW] [--preview SECONDS]` (`--print` lists windows: the Python command does that).
fn switcher(options: &[&str]) -> Option<Request> {
    let mut view = String::new();
    let mut preview: Option<f64> = None;
    let mut rest = options.iter();
    while let Some(option) = rest.next() {
        let (name, inline) = option.split_once('=').map_or((*option, None), |(n, v)| (n, Some(v)));
        let value = inline.map(str::to_owned).or_else(|| rest.next().map(|v| (*v).to_owned()))?;
        match name {
            "--view" if SWITCHER_VIEWS.contains(&value.as_str()) => view = value,
            "--preview" => preview = Some(value.parse::<f64>().ok().filter(|s| *s > 0.0 && s.is_finite())?),
            _ => return None,
        }
    }
    let mut request = Request::new("switcher").with("view", view);
    if let Some(seconds) = preview {
        request = request.with("preview", seconds);
    }
    Some(request)
}

fn say(text: &str) {
    let mut out = io::stdout().lock();
    let _ = writeln!(out, "{text}");
}

fn complain(text: &str) {
    let mut err = io::stderr().lock();
    let _ = writeln!(err, "neodesk: {text}");
}

/// When this command began running, on the boot clock: read first thing in `main`, to the microsecond.
///
/// The kernel's record of a process's start counts in 10 ms clock ticks, so a key measured from it showed up to
/// 10 ms more than was spent (2 to 13 ms from the key to the request, live). What runs before `main` (the kernel
/// starting the program, the dynamic loader) is not counted: about half a millisecond.
static STARTED: std::sync::OnceLock<Option<f64>> = std::sync::OnceLock::new();

/// The request with this process's start (the key press): the host measures how long its surface took to show.
fn with_start(request: Request) -> Request {
    match STARTED.get().copied().flatten().or_else(ipc::this_process_started) {
        Some(started) => request.with("started", started),
        None => request,
    }
}

fn warm_socket(dirs: &XdgDirs) -> Result<PathBuf, u8> {
    dirs.socket(ipc::WARM_SOCKET).map_err(|err| {
        complain(&err.to_string());
        EXIT_FAILED
    })
}

fn surface(dirs: &XdgDirs, request: Request) -> u8 {
    let Ok(socket) = warm_socket(dirs) else { return EXIT_FAILED };
    let print_position =
        request.cmd == "keyboard" && request.args.get("action").and_then(Value::as_str) == Some("position");
    match ipc::call(&socket, &with_start(request), UI_REQUEST_TIMEOUT) {
        Ok(val) => {
            if print_position && let Some(pos) = val.get("position").and_then(Value::as_str) {
                say(pos);
            }
            EXIT_OK
        }
        Err(IpcError::Io(err)) if timed_out(&err) => {
            complain("the warm host did not answer in time");
            EXIT_FAILED
        }
        Err(IpcError::Io(_)) => {
            complain("the warm host is not running (systemctl --user start neodesk-warm)");
            EXIT_NOT_RUNNING
        }
        Err(err) => {
            complain(&err.to_string());
            EXIT_FAILED
        }
    }
}

/// `path` as File Explorer is sent it: a URI (`scheme:…`) or an absolute path unchanged, anything else taken from
/// `cwd`, as a shell user means it.
fn absolute(path: &str, cwd: &Path) -> String {
    let scheme = path.split_once(':').is_some_and(|(scheme, _)| {
        let mut chars = scheme.chars();
        chars.next().is_some_and(|c| c.is_ascii_alphabetic())
            && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    });
    if scheme || path.starts_with('/') { path.to_owned() } else { cwd.join(path).display().to_string() }
}

/// File Explorer's `open` request for `paths`.
fn explorer_request(paths: &[String], cwd: &Path) -> Request {
    let sent: Vec<Value> = paths.iter().map(|p| Value::String(absolute(p, cwd))).collect();
    Request::new(EXPLORER_OPEN).with("paths", Value::Array(sent))
}

/// Ask the resident File Explorer to open a window; when none is running, it starts here, in this process's place,
/// and opens the window itself.
fn explorer(dirs: &XdgDirs, paths: &[String]) -> u8 {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
    let request = explorer_request(paths, &cwd);
    let socket = match dirs.socket(ipc::EXPLORER_SOCKET) {
        Ok(socket) => socket,
        Err(err) => {
            complain(&err.to_string());
            return EXIT_FAILED;
        }
    };
    match ipc::call(&socket, &with_start(request.clone()), UI_REQUEST_TIMEOUT) {
        Ok(_) => EXIT_OK,
        Err(IpcError::Io(err)) if not_running(&err) => {
            let sent = request.args.get("paths").and_then(Value::as_array).cloned().unwrap_or_default();
            let words: Vec<String> = std::iter::once(EXPLORER_OPEN_OPTION.to_owned())
                .chain(sent.iter().filter_map(Value::as_str).map(str::to_owned))
                .collect();
            beside(EXPLORER, &words)
        }
        Err(IpcError::Io(err)) if timed_out(&err) => {
            complain("File Explorer did not answer in time");
            EXIT_FAILED
        }
        Err(err) => {
            complain(&err.to_string());
            EXIT_FAILED
        }
    }
}

fn timed_out(err: &io::Error) -> bool {
    matches!(err.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut)
}

fn not_running(err: &io::Error) -> bool {
    matches!(err.kind(), io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused)
}

/// Toggle, enable, disable, or inspect NeoDesk Game Mode (`Super+G`).
///
/// Routes through `neodesk-warm` so the frosted-glass Game Mode OSD pill appears alongside updating
/// `[compositor] game_mode` and live compositor state; falls back to updating config and `neodesk-comp` directly
/// when the resident warm host is not running.
fn game_mode_command(dirs: &XdgDirs, action: &str) -> u8 {
    use neodesk_core::compositor::neodesk::{NeoDeskComp, Reply as CompReply, Request as CompRequest};

    let Ok(socket) = warm_socket(dirs) else { return EXIT_FAILED };
    match ipc::call(&socket, &with_start(Request::new("game-mode").with("action", action)), ipc::DEFAULT_TIMEOUT) {
        Ok(val) => {
            if action == "status" {
                say(&val.to_string());
            }
            return EXIT_OK;
        }
        Err(IpcError::Io(err)) if not_running(&err) => {}
        Err(IpcError::Io(err)) if timed_out(&err) => {
            complain("the warm host did not answer in time");
            return EXIT_FAILED;
        }
        Err(err) => {
            complain(&err.to_string());
            return EXIT_FAILED;
        }
    }

    let cfg = config::load(&dirs.config_file()).unwrap_or_default();
    let (current, vrr_active) = NeoDeskComp::from_env()
        .and_then(|c| c.send(&CompRequest::GameModeState).ok())
        .and_then(|r| match r {
            CompReply::GameModeState { enabled, vrr_active } => Some((enabled, vrr_active)),
            _ => None,
        })
        .unwrap_or((cfg.compositor.game_mode, false));
    if action == "status" {
        say(&serde_json::json!({ "enabled": current, "vrr_active": vrr_active }).to_string());
        return EXIT_OK;
    }
    let next = match action {
        "toggle" => !current,
        "on" => true,
        "off" => false,
        _ => {
            complain(&format!("game-mode: unknown action '{action}'"));
            return EXIT_USAGE;
        }
    };
    let mut updated = cfg;
    updated.compositor.game_mode = next;
    if let Err(err) = config::write(&updated, &dirs.config_file()) {
        complain(&err.to_string());
        return EXIT_FAILED;
    }
    if let Some(comp) = NeoDeskComp::from_env() {
        let _ = comp.send(&CompRequest::SetGameMode { enabled: next });
    }
    EXIT_OK
}

/// A key OSD action: the host makes the change and shows the card; without a host the Python command makes the
/// change itself (through the same code the host uses). A host that took the request is never asked twice.
fn osd(dirs: &XdgDirs, action: &str) -> u8 {
    let Ok(socket) = warm_socket(dirs) else { return EXIT_FAILED };
    match ipc::call(&socket, &with_start(Request::new("osd").with("action", action)), ipc::DEFAULT_TIMEOUT) {
        Ok(_) => EXIT_OK,
        // no desktop process: the native one makes the change itself, without a card
        Err(IpcError::Io(err)) if not_running(&err) => beside(SHELL, &["osd".to_owned(), action.to_owned()]),
        Err(IpcError::Io(err)) if timed_out(&err) => {
            complain("the warm host did not answer in time");
            EXIT_FAILED
        }
        Err(err) => {
            complain(&err.to_string());
            EXIT_FAILED
        }
    }
}

fn ping(dirs: &XdgDirs) -> u8 {
    let Ok(socket) = warm_socket(dirs) else { return EXIT_FAILED };
    if let Ok(result) = ipc::call(&socket, &Request::new("ping"), ipc::DEFAULT_TIMEOUT) {
        say(&pyrepr::printed(&result));
        EXIT_OK
    } else {
        complain("the warm host is not running");
        EXIT_NOT_RUNNING
    }
}

fn stats(dirs: &XdgDirs) -> u8 {
    let Ok(socket) = warm_socket(dirs) else { return EXIT_FAILED };
    let Ok(result) = ipc::call(&socket, &Request::new("stats"), ipc::DEFAULT_TIMEOUT) else {
        complain("the warm host is not running");
        return EXIT_NOT_RUNNING;
    };
    let latency = result.get("latency").and_then(Value::as_object).cloned().unwrap_or_default();
    if latency.is_empty() {
        say("no key-to-screen measurements yet (they are taken when a key opens a surface)");
    }
    let mut kinds: Vec<_> = latency.into_iter().collect();
    kinds.sort_by(|a, b| a.0.cmp(&b.0));
    for (kind, figures) in kinds {
        let figure = |name: &str| figures.get(name).map_or_else(|| "None".to_owned(), pyrepr::json);
        let count = figures.get("count").and_then(Value::as_u64).unwrap_or(0);
        say(&format!(
            "{kind:12} {count:>4} opened  median {} ms  p95 {} ms  worst {} ms",
            figure("median_ms"),
            figure("p95_ms"),
            figure("worst_ms")
        ));
    }
    EXIT_OK
}

fn config_command(dirs: &XdgDirs, action: &str) -> u8 {
    let path = dirs.config_file();
    if action == "path" {
        say(&path.display().to_string());
        return EXIT_OK;
    }
    // check: every value as the schema has it (a value below a raised minimum is an error, not settled)
    let loaded = if action == "check" { config::load_strict(&path) } else { config::load(&path) };
    match loaded {
        Err(err) => {
            complain(&err.to_string());
            EXIT_FAILED
        }
        Ok(loaded) => {
            if action == "show" {
                for (section, key, value) in loaded.entries() {
                    say(&format!("{section}.{key} = {}", value.python_repr()));
                }
            }
            EXIT_OK
        }
    }
}

fn theme_command(dirs: &XdgDirs, action: &str, name: Option<&str>) -> u8 {
    let cfg = match config::load(&dirs.config_file()) {
        Ok(cfg) => cfg,
        Err(err) => {
            complain(&err.to_string());
            return EXIT_FAILED;
        }
    };
    if action == "list" {
        let Ok(themes) = theme_model::all_builtin() else {
            complain("failed to load built-in themes");
            return EXIT_FAILED;
        };
        for theme in themes {
            let marker = if theme.key == cfg.appearance.theme { "*" } else { " " };
            say(&format!("{marker} {:14} {}", theme.key, theme.name));
        }
        return EXIT_OK;
    }
    let state = match theme_apply::load_state(dirs) {
        Ok(state) => state,
        Err(err) => {
            complain(&err.0);
            return EXIT_FAILED;
        }
    };
    if action == "status" {
        for surface in config::THEMED_SURFACES {
            let enabled = if cfg.appearance.themed_surfaces.iter().any(|s| s == surface) { "on " } else { "off" };
            let adopted = if state.contains_key(*surface) { "adopted" } else { "not adopted" };
            say(&format!("{surface:12} {enabled} {adopted}"));
        }
        return EXIT_OK;
    }
    let mut ctx = theme_apply::Context::new(dirs.clone(), state);
    let report = if action == "restore" {
        match theme_apply::restore(&mut ctx) {
            Ok(report) => report,
            Err(err) => {
                complain(&err.0);
                return EXIT_FAILED;
            }
        }
    } else {
        let key = name.unwrap_or(cfg.appearance.theme.as_str());
        let theme = match theme_model::builtin(key) {
            Ok(theme) => theme,
            Err(err) => {
                complain(&err.to_string());
                return EXIT_FAILED;
            }
        };
        let adopt_with = match theme_model::builtin(&cfg.appearance.theme) {
            Ok(theme) => theme,
            Err(err) => {
                complain(&err.to_string());
                return EXIT_FAILED;
            }
        };
        let report = match theme_apply::apply_theme(&theme, &cfg.appearance.themed_surfaces, &mut ctx, &adopt_with) {
            Ok(report) => report,
            Err(err) => {
                complain(&err.0);
                return EXIT_FAILED;
            }
        };
        if key != cfg.appearance.theme {
            let mut updated = cfg.clone();
            key.clone_into(&mut updated.appearance.theme);
            if let Err(err) = config::write(&updated, &dirs.config_file()) {
                complain(&format!("could not save active theme to config: {err}"));
                return EXIT_FAILED;
            }
        }
        if let Some(comp) = neodesk_core::compositor::neodesk::NeoDeskComp::from_env() {
            let _ = comp.reload_config();
        }
        let _ = neodesk_compat_core::prefix::sync_installed_app_palettes(dirs, &theme);
        sync_plymouth_and_greeter_theme(&theme.key, cfg.appearance.themed_surfaces.iter().any(|s| s == "sddm"));
        if let Ok(socket) = dirs.socket(ipc::WARM_SOCKET) {
            let _ = ipc::call(&socket, &Request::new("theme").with("theme", key), ipc::DEFAULT_TIMEOUT);
        }
        report
    };
    for surface in &report.done {
        say(&format!("{surface:12} ok"));
    }
    for (surface, error) in &report.failed {
        let _ = writeln!(io::stderr(), "{surface:12} FAILED: {error}");
    }
    say(&format!("{action}: {} done, {} failed in {:.2} s", report.done.len(), report.failed.len(), report.seconds));
    if report.failed.is_empty() { EXIT_OK } else { EXIT_FAILED }
}

fn sync_plymouth_and_greeter_theme(theme_key: &str, sync_greeter: bool) {
    if !Path::new(theme_apply::HELPER).is_file() {
        return;
    }
    let mut args = vec![theme_apply::HELPER, "plymouth-theme", theme_key];
    if !sync_greeter {
        args.push("--no-greeter");
    }
    if let Err(err) = Command::new(theme_apply::PKEXEC)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        let _ = writeln!(io::stderr(), "neodesk: failed to spawn plymouth-theme sync: {err}");
    }
}

/// Anything the native command does not implement is a usage error; there is no other CLI to hand it to.
fn hand_over(args: &[String]) -> u8 {
    if args.is_empty() {
        say(help::TOP_LEVEL);
    } else {
        complain(&format!("unrecognized command or arguments: {} (try `neodesk --help`)", args.join(" ")));
    }
    EXIT_USAGE
}

/// Run `name`, a native program installed beside this command, with `words`, in place of this process.
fn beside(name: &str, words: &[String]) -> u8 {
    let program = std::env::current_exe().map(|exe| exe.with_file_name(name));
    let err = match program {
        Ok(program) => Command::new(program).args(words.iter().map(OsString::from)).exec(),
        Err(err) => err,
    };
    complain(&format!("cannot run {name}: {err}"));
    EXIT_FAILED
}

fn run_systemctl(args: &[&str]) -> i32 {
    Command::new("/usr/bin/systemctl")
        .arg("--user")
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_or(1, |s| s.code().unwrap_or(1))
}

fn waybar_tool(tool: &str) -> i32 {
    Command::new(tool)
        .args(["-x", "waybar"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_or(1, |s| s.code().unwrap_or(1))
}

fn migrate_command(dirs: &XdgDirs, mode: MigrateMode, rollback: bool) -> u8 {
    let mut systemctl = run_systemctl;
    let mut installed = migrate::desktop_entry_installed;
    let (result, finished) = match mode {
        MigrateMode::Explorer => {
            let mut sw =
                migrate::ExplorerSwitch::new(migrate::ExplorerLayout::of(dirs), &mut systemctl, &mut installed);
            let res = if rollback { sw.rollback() } else { sw.run() };
            let msg = if rollback {
                "Thunar opens folders again (it was never removed)."
            } else {
                "File Explorer opens folders now (Super+E, Super+F, the folder default, show in folder)."
            };
            (res, msg)
        }
        MigrateMode::Desktop => {
            let mut sw = migrate::DesktopSwitch::new(migrate::DesktopLayout::of(dirs), &mut systemctl, &mut installed);
            let res = if rollback { sw.rollback() } else { sw.run() };
            let msg = if rollback {
                "The prototypes are back."
            } else {
                "NeoDesk's power menu, switcher, key OSD and viewer are in use."
            };
            (res, msg)
        }
        MigrateMode::Bar => {
            let mut wb_running = || waybar_tool("pgrep") == 0;
            let mut stop_wb = || {
                let _ = waybar_tool("pkill");
            };
            let mut start_wb = || {
                let _ = launching::spawn_here(&["waybar".to_owned()]);
            };
            let mut sw = migrate::BarSwitch::new(
                migrate::BarLayout { config_home: dirs.config_home.clone(), state_dir: dirs.state_dir() },
                &mut systemctl,
                &mut wb_running,
                &mut stop_wb,
                &mut start_wb,
            );
            let res = if rollback { sw.rollback() } else { sw.run() };
            let msg = if rollback { "Waybar is back." } else { "NeoDesk's bar is on (and starts with the session)." };
            (res, msg)
        }
        MigrateMode::Core => {
            let mut sw = migrate::Migration::new(migrate::Layout::of(dirs), &mut systemctl);
            let res = if rollback { sw.rollback() } else { sw.run() };
            let msg =
                if rollback { "Rolled back." } else { "Migrated. Log out and in once so Hyprland reloads everything." };
            (res, msg)
        }
    };
    match result {
        Ok(steps) => {
            for step in steps {
                say(&step);
            }
            say(finished);
            EXIT_OK
        }
        Err(err) => {
            let mut stderr = io::stderr().lock();
            let _ = writeln!(stderr, "neodesk migrate: {err}");
            EXIT_FAILED
        }
    }
}

fn resolve_drive_args(args: &[String]) -> Vec<String> {
    let Ok(dirs) = paths::resolve() else {
        return args.to_vec();
    };
    args.iter()
        .map(|arg| {
            if arg.starts_with('-') {
                arg.clone()
            } else {
                neodesk_core::drives::resolve_drive_path(arg, &dirs)
                    .map_or_else(|| arg.clone(), |p| p.to_string_lossy().into_owned())
            }
        })
        .collect()
}

/// Open the web page that each of `files` leads to. It is started by a click on such a file, so what goes wrong is
/// also said in a notice.
fn open_links(files: &[String]) -> u8 {
    let mut code = EXIT_OK;
    for file in files {
        if let Err(err) = launching::open_shortcut(file, &mut launching::spawn_here) {
            complain(&err.to_string());
            launching::tell_not_opened(&err);
            code = EXIT_FAILED;
        }
    }
    code
}

fn drives_command(dirs: &XdgDirs, rest: &[String]) -> u8 {
    let words: Vec<&str> = rest.iter().map(String::as_str).collect();
    match words.as_slice() {
        [] | ["list"] => {
            // Prefer rich live info from neodesk-warm if running, falling back directly to neodesk-core.
            let map = neodesk_core::drives::active_drive_map(dirs);
            if map.is_empty() {
                say("No drives mounted.");
            } else {
                for (letter, path) in map {
                    say(&format!("{letter}:  {}", path.display()));
                }
            }
            EXIT_OK
        }
        ["path", target] => {
            if let Some(resolved) = neodesk_core::drives::resolve_drive_path(target, dirs) {
                say(&resolved.display().to_string());
                EXIT_OK
            } else {
                complain(&format!("drive path '{target}' is not currently mounted"));
                EXIT_FAILED
            }
        }
        ["sync"] => surface(dirs, Request::new("drives").with("action", "sync")),
        ["autoplay"] => surface(dirs, Request::new("drives").with("action", "autoplay")),
        ["autoplay", letter] if !letter.starts_with('-') => {
            surface(dirs, Request::new("drives").with("action", "autoplay").with("letter", *letter))
        }
        _ => {
            complain("usage: neodesk drives [list | path <X:\\...> | sync | autoplay [LETTER]]");
            EXIT_USAGE
        }
    }
}

#[allow(clippy::too_many_lines)] // dispatches cluster status/pair/unpair/ram-pool/build-pool/worker/encode/llm subcommands
fn cluster_command(dirs: &XdgDirs, rest: &[String]) -> u8 {
    use neodesk_core::cluster::{
        self, ClusterCodec, ClusterConfig, ClusterNodeInfo, ClusterPoolSummary, ClusterRole, ClusterRuntimeState,
        MAX_RAM_EXPORT_GIB, PairingOffer,
    };

    const USAGE: &str = "\
usage: neodesk cluster <subcommand> [args...]

subcommands:
  toggle | open | close                                 Open or close the Cluster UI window
  status                                                Show unified pool, nodes, RAM pool & build pool status
  pair offer                                            Generate a 6-digit LAN pairing code (valid 120 s)
  pair <IP[:PORT]> <6-DIGIT-CODE>                       Explicitly pair a wired Ethernet / LAN peer
  pair probe <IP[:PORT]>                                Read-only check if a LAN peer is Available to Pair
  unpair <IP|NODE_ID|HOSTNAME>                          Immediately revoke a paired LAN or Thunderbolt peer
  allow <IP|NODE_ID>                                    Remove a peer from the revoked list so it can rejoin
  ram-pool [status]                                     Show kernel nvme-tcp remote RAM pool status
  ram-pool export <1..64> [--for-hostnqn <HOSTNQN>]     Export host RAM (<=50% available) strictly to one verified peer NQN
  ram-pool unexport                                     Tear down local nvmet-tcp RAM export and release RAM
  ram-pool attach <10.240.x.y>                          Attach peer remote RAM tier as priority-100 swap
  ram-pool detach <10.240.x.y>                          Swapoff & disconnect peer remote RAM tier
  build-pool [status]                                   Show sccache-dist compilation pool status
  build-pool up coordinator [10.240.x.y]                Start sccache-dist scheduler + local build server
  build-pool up worker <SCHED_IP> [LOCAL_IP]            Join coordinator's sccache-dist compilation pool
  build-pool down                                       Stop sccache-dist build pool and purge runtime keys
  worker [--bind IP] [--port P] [--no-rpc] [--role R]   Run authenticated worker/coordinator daemon
  encode <IN> <OUT> [--codec C] [--peers P1,P2]         Distributed parallel ffmpeg media transcoding
  llm <MODEL.gguf> [--port P] [--mode M] [--draft D]    Smart unified LLM pool (always >= fastest single node)
  llm-bench <MODEL.gguf> [--draft D] [--tokens N]       Benchmark solo vs strongest node vs unified cluster pool";

    let run_helper = |args: &[&str], stdin_payload: Option<&str>| -> Result<String, u8> {
        if !Path::new(theme_apply::HELPER).is_file() {
            complain("neodesk-helper is not installed");
            return Err(EXIT_FAILED);
        }
        let mut cmd = Command::new(theme_apply::PKEXEC);
        cmd.arg(theme_apply::HELPER).args(args).stdout(Stdio::piped()).stderr(Stdio::piped());
        if stdin_payload.is_some() {
            cmd.stdin(Stdio::piped());
        } else {
            cmd.stdin(Stdio::null());
        }
        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(err) => {
                complain(&format!("failed to launch neodesk-helper: {err}"));
                return Err(EXIT_FAILED);
            }
        };
        if let Some(payload) = stdin_payload
            && let Some(mut stdin) = child.stdin.take()
        {
            let _ = stdin.write_all(payload.as_bytes());
            let _ = stdin.flush();
        }
        match child.wait_with_output() {
            Ok(out) if out.status.success() => Ok(String::from_utf8_lossy(&out.stdout).into_owned()),
            Ok(out) => {
                let err_msg = String::from_utf8_lossy(&out.stderr).trim().to_owned();
                if !err_msg.is_empty() {
                    complain(&err_msg);
                }
                Err(EXIT_FAILED)
            }
            Err(err) => {
                complain(&format!("neodesk-helper failed: {err}"));
                Err(EXIT_FAILED)
            }
        }
    };

    let notify_warm_cluster_reload = || {
        if let Ok(socket) = dirs.socket(ipc::WARM_SOCKET) {
            let _ = ipc::call(&socket, &Request::new("cluster").with("action", "reload"), Duration::from_secs(2));
        }
    };

    let daemon_sock = dirs.runtime_dir.as_deref().map(|d| d.join("neodesk-cluster/daemon.sock"));
    let cfg_path = ClusterConfig::path(dirs);
    let words: Vec<&str> = rest.iter().map(String::as_str).collect();
    if matches!(words.as_slice(), ["help"]) {
        say(USAGE);
        return EXIT_OK;
    }
    let cfg = match ClusterConfig::load(&cfg_path) {
        Ok(cfg) => cfg,
        Err(err) => {
            complain(&format!("could not load {}: {err}", cfg_path.display()));
            return EXIT_FAILED;
        }
    };
    match words.as_slice() {
        ["status"] => {
            let local_rpc = (cfg.role != ClusterRole::Off && cfg.enable_llm_rpc).then_some(cfg.llm_rpc_port);
            let local = ClusterNodeInfo::probe_local(cfg.control_port, local_rpc);
            let mut nodes = vec![local];
            let mut probed_ips: Vec<String> = Vec::new();
            for (ep, sec, _transport) in cfg.trusted_pool_endpoints() {
                if let Ok(info) = cluster::probe_peer(&ep, &sec, Duration::from_secs(2)) {
                    probed_ips.push(info.address.clone());
                    nodes.push(info);
                }
            }
            if cluster::cluster_fabric_ipv4().is_some() {
                for disc in cluster::discover_thunderbolt_peers(&cfg, Duration::from_millis(250)) {
                    if !probed_ips.contains(&disc.address) {
                        let ep = format!("{}:{}", disc.address, disc.control_port);
                        let Some(tok) = cfg.secret_for_endpoint(&ep) else { continue };
                        if let Ok(info) = cluster::probe_peer(&ep, tok, Duration::from_secs(1)) {
                            probed_ips.push(info.address.clone());
                            nodes.push(info);
                        }
                    }
                }
            }
            let pool = ClusterPoolSummary::aggregate(&nodes);
            let paired_summary: Vec<Value> = cfg
                .paired_lan_peers
                .iter()
                .map(|p| {
                    serde_json::json!({
                        "address": p.address,
                        "control_port": p.control_port,
                        "hostname": p.hostname,
                        "paired_unix": p.paired_unix,
                    })
                })
                .collect();
            if let Ok(json) = serde_json::to_string_pretty(&serde_json::json!({
                "role": cfg.role,
                "fabric_ipv4": cluster::cluster_fabric_ipv4(),
                "pool": pool,
                "nodes": nodes,
                "paired_lan_peers": paired_summary,
                "revoked_peers": cfg.revoked_peers,
                "attached_ram_pools": cluster::local_attached_ram_pools(),
                "build_pool": cluster::local_build_pool_status(),
            })) {
                say(&json);
            }
            EXIT_OK
        }
        ["pair", "offer"] => {
            let offer = match PairingOffer::generate() {
                Ok(offer) => offer,
                Err(err) => {
                    complain(&format!("could not generate pairing offer: {err}"));
                    return EXIT_FAILED;
                }
            };
            let offer_path = PairingOffer::path(dirs);
            if let Err(err) = offer.save(&offer_path) {
                complain(&format!("could not save pairing offer: {err}"));
                return EXIT_FAILED;
            }
            let _ = cluster::notify_daemon_reload(daemon_sock.as_deref());
            notify_warm_cluster_reload();
            // H1: Open LAN control port best-effort so Ethernet peers can complete SPEKE PAKE pairing.
            if Path::new(theme_apply::HELPER).is_file()
                && let Err(err) = cluster::run_cluster_helper(&["cluster-lan-port-open"])
            {
                let _ = writeln!(io::stderr(), "neodesk: note: could not open LAN pairing port automatically ({err})");
            }
            if let Ok(json) = serde_json::to_string_pretty(&serde_json::json!({
                "code": offer.code,
                "expires_in_secs": offer.remaining_secs(),
                "expires_unix": offer.expires_unix,
            })) {
                say(&json);
            }
            EXIT_OK
        }
        ["pair", "probe", endpoint] => match cluster::probe_available_peer(endpoint, Duration::from_secs(2)) {
            Ok(peer) => {
                if let Ok(json) = serde_json::to_string_pretty(&peer) {
                    say(&json);
                }
                EXIT_OK
            }
            Err(err) => {
                complain(&err);
                EXIT_FAILED
            }
        },
        ["pair", endpoint, code] => {
            match cluster::pair_with_lan_peer(endpoint, code, cfg.control_port, Duration::from_secs(5)) {
                Ok(paired) => {
                    let summary = serde_json::json!({
                        "paired": true,
                        "address": paired.address,
                        "control_port": paired.control_port,
                        "hostname": paired.hostname,
                        "paired_unix": paired.paired_unix,
                    });
                    if let Err(err) = ClusterConfig::update(&cfg_path, |c| {
                        c.add_paired_lan_peer(paired);
                        Ok(())
                    }) {
                        complain(&format!("paired peer approved, but failed saving cluster.toml: {err}"));
                        return EXIT_FAILED;
                    }
                    let _ = cluster::notify_daemon_reload(daemon_sock.as_deref());
                    notify_warm_cluster_reload();
                    if Path::new(theme_apply::HELPER).is_file() {
                        let _ = cluster::run_cluster_helper(&["cluster-lan-port-open"]);
                    }
                    if let Ok(json) = serde_json::to_string_pretty(&summary) {
                        say(&json);
                    }
                    EXIT_OK
                }
                Err(err) => {
                    complain(&err);
                    EXIT_FAILED
                }
            }
        }
        ["unpair" | "revoke", target] => {
            let mut outcome_opt = None;
            let updated_cfg = match ClusterConfig::update(&cfg_path, |c| {
                let outcome = c.revoke_peer_detailed(target)?;
                outcome_opt = Some(outcome);
                Ok(())
            }) {
                Ok(updated) => updated,
                Err(err) => {
                    if !err.contains("ambiguous hostname") {
                        let live_evicted = cluster::notify_daemon_revoke(target, daemon_sock.as_deref());
                        if live_evicted {
                            complain(&format!("live daemon evicted {target}, but failed updating cluster.toml: {err}"));
                            return EXIT_FAILED;
                        }
                    }
                    complain(&format!("failed updating cluster.toml: {err}"));
                    return EXIT_FAILED;
                }
            };
            let live_target = outcome_opt
                .as_ref()
                .and_then(|o| o.revoked_ips.first().or_else(|| o.revoked_ids.first()))
                .map_or(*target, String::as_str);
            let live_revoked = cluster::notify_daemon_revoke(live_target, daemon_sock.as_deref());
            notify_warm_cluster_reload();
            let removed_disk = outcome_opt.as_ref().is_some_and(|o| o.removed);
            let rotated = outcome_opt.as_ref().is_some_and(|o| o.rotated_secret);
            let revoked_lan = outcome_opt.as_ref().is_some_and(|o| o.revoked_lan);
            let revoked_tb = outcome_opt.as_ref().is_some_and(|o| o.revoked_thunderbolt);
            if !removed_disk && !live_revoked {
                complain(&format!("no paired or Thunderbolt peer matched {target:?}"));
                return EXIT_FAILED;
            }
            // H1: Close LAN port best-effort when unpairing the last LAN peer with no active offer.
            if revoked_lan
                && updated_cfg.paired_lan_peers.is_empty()
                && PairingOffer::load_valid(&PairingOffer::path(dirs)).is_none()
                && Path::new(theme_apply::HELPER).is_file()
            {
                let _ = cluster::run_cluster_helper(&["cluster-lan-port-close"]);
            }
            let mut cleanup_warnings: Vec<String> = Vec::new();
            // H3: Clean up active Thunderbolt RAM exports/attachments and rotate build-pool keys on TB revocation.
            // Never silently swallow RAM unexport or detach refusals (e.g. peer still connected on port 4420).
            if revoked_tb && Path::new(theme_apply::HELPER).is_file() {
                if let Some(ref outcome) = outcome_opt {
                    for (attached_ip, _) in cluster::local_attached_ram_pools() {
                        if outcome.revoked_ips.contains(&attached_ip)
                            && let Err(err) = cluster::run_cluster_helper(&["cluster-ram-detach", &attached_ip])
                        {
                            let msg = format!(
                                "Peer revoked, but detaching remote RAM from {attached_ip} failed ({err}) — run `neodesk cluster ram-pool detach {attached_ip}` once swap is free."
                            );
                            let _ = writeln!(io::stderr(), "neodesk: warning: {msg}");
                            cleanup_warnings.push(msg);
                        }
                    }
                }
                if cluster::local_ram_export_gib() > 0 {
                    match cluster::run_cluster_helper(&["cluster-ram-unexport"]) {
                        Ok(_) => {
                            let _ = ClusterConfig::update(&cfg_path, |c| {
                                c.ram_pool_export_gib = 0;
                                Ok(())
                            });
                        }
                        Err(err) => {
                            let msg = format!(
                                "Peer revoked, but RAM export is still in use on port 4420 — detach the remote peer first ({err})"
                            );
                            let _ = writeln!(io::stderr(), "neodesk: warning: {msg}");
                            cleanup_warnings.push(msg);
                        }
                    }
                }
                if cluster::local_build_pool_status().is_some() {
                    match cluster::run_cluster_helper(&["cluster-build-down"]) {
                        Ok(_) => {
                            let _ = cluster::restore_user_sccache_config(dirs);
                            let _ = ClusterConfig::update(&cfg_path, |c| {
                                c.build_pool_role = None;
                                Ok(())
                            });
                        }
                        Err(err) => {
                            let msg = format!(
                                "Peer revoked, but stopping build pool to rotate sccache-dist keys failed ({err}) — run `neodesk cluster build-pool down` manually."
                            );
                            let _ = writeln!(io::stderr(), "neodesk: warning: {msg}");
                            cleanup_warnings.push(msg);
                        }
                    }
                }
            }
            if let Ok(json) = serde_json::to_string_pretty(&serde_json::json!({
                "revoked": true,
                "target": target,
                "live_daemon_evicted": live_revoked,
                "rotated_secret": rotated,
                "revoked_ids": outcome_opt.as_ref().map_or(&[][..], |o| o.revoked_ids.as_slice()),
                "warnings": cleanup_warnings,
            })) {
                say(&json);
            }
            EXIT_OK
        }
        ["allow" | "unrevoke", target] => {
            let mut removed_disk = false;
            let updated_cfg = match ClusterConfig::update(&cfg_path, |c| {
                removed_disk = c.unrevoke_peer(target);
                Ok(())
            }) {
                Ok(updated) => updated,
                Err(err) => {
                    complain(&format!("failed updating cluster.toml: {err}"));
                    return EXIT_FAILED;
                }
            };
            let live_updated = cluster::notify_daemon_unrevoke(target, daemon_sock.as_deref());
            let _ = cluster::notify_daemon_reload(daemon_sock.as_deref());
            notify_warm_cluster_reload();
            if !removed_disk && !live_updated {
                complain(&format!("no revoked peer matched {target:?}"));
                return EXIT_FAILED;
            }
            if let Ok(json) = serde_json::to_string_pretty(&serde_json::json!({
                "allowed": true,
                "target": target,
                "live_daemon_updated": live_updated,
                "revoked_peers": updated_cfg.revoked_peers,
            })) {
                say(&json);
            }
            EXIT_OK
        }
        ["ram-pool"] | ["ram-pool", "status"] => {
            if let Ok(json) = serde_json::to_string_pretty(&serde_json::json!({
                "exported_gib": cluster::local_ram_export_gib(),
                "max_export_gib": cluster::max_ram_export_gib_for_host(),
                "hostnqn": cluster::local_nvme_hostnqn(),
                "attached_pools": cluster::local_attached_ram_pools(),
            })) {
                say(&json);
            }
            EXIT_OK
        }
        ["ram-pool", "export", gib_raw, extra @ ..] => {
            let Ok(gib) = gib_raw.parse::<u32>() else {
                complain(&format!("invalid GiB amount {gib_raw:?} (expected 1..={MAX_RAM_EXPORT_GIB})"));
                return EXIT_USAGE;
            };
            if !(1..=MAX_RAM_EXPORT_GIB).contains(&gib) {
                complain(&format!("RAM export must be between 1 and {MAX_RAM_EXPORT_GIB} GiB"));
                return EXIT_USAGE;
            }
            let explicit_nqn = match parse_ram_export_args(extra) {
                Ok(nqn) => nqn,
                Err(msg) => {
                    complain(msg);
                    return EXIT_USAGE;
                }
            };
            // BLOCKER #2: ALWAYS pass a single verified target `nvme_hostnqn` to `cluster-ram-export`!
            let allowed_hostnqn = if let Some(nqn) = explicit_nqn {
                nqn.to_owned()
            } else {
                let local = ClusterNodeInfo::probe_local(cfg.control_port, None);
                let mut nodes = vec![local];
                let mut probed_ips: Vec<String> = Vec::new();
                for (ep, sec, _transport) in cfg.trusted_pool_endpoints() {
                    if let Ok(info) = cluster::probe_peer(&ep, &sec, Duration::from_secs(2)) {
                        probed_ips.push(info.address.clone());
                        nodes.push(info);
                    }
                }
                if cluster::cluster_fabric_ipv4().is_some() {
                    for disc in cluster::discover_thunderbolt_peers(&cfg, Duration::from_millis(250)) {
                        if !probed_ips.contains(&disc.address) {
                            let ep = format!("{}:{}", disc.address, disc.control_port);
                            let Some(tok) = cfg.secret_for_endpoint(&ep) else { continue };
                            if let Ok(info) = cluster::probe_peer(&ep, tok, Duration::from_secs(1)) {
                                probed_ips.push(info.address.clone());
                                nodes.push(info);
                            }
                        }
                    }
                }
                match cluster::resolve_ram_export_target_hostnqn(&nodes) {
                    Ok(nqn) => nqn,
                    Err(msg) => {
                        complain(&msg);
                        return EXIT_FAILED;
                    }
                }
            };
            match run_helper(&["cluster-ram-export", gib_raw, &allowed_hostnqn], None) {
                Ok(_) => {
                    let _ = ClusterConfig::update(&cfg_path, |c| {
                        c.ram_pool_export_gib = gib;
                        Ok(())
                    });
                    EXIT_OK
                }
                Err(code) => code,
            }
        }
        ["ram-pool", "unexport"] => match run_helper(&["cluster-ram-unexport"], None) {
            Ok(_) => {
                let _ = ClusterConfig::update(&cfg_path, |c| {
                    c.ram_pool_export_gib = 0;
                    Ok(())
                });
                EXIT_OK
            }
            Err(code) => code,
        },
        ["ram-pool", "attach", ip] => {
            if !cluster::is_valid_cluster_ip(ip) {
                complain(&format!("refusing non-Thunderbolt IP {ip:?} (must be 10.240.<1..254>.<1..254>)"));
                return EXIT_USAGE;
            }
            match run_helper(&["cluster-ram-attach", ip], None) {
                Ok(_) => EXIT_OK,
                Err(code) => code,
            }
        }
        ["ram-pool", "detach", ip] => {
            if !cluster::is_valid_cluster_ip(ip) {
                complain(&format!("refusing non-Thunderbolt IP {ip:?} (must be 10.240.<1..254>.<1..254>)"));
                return EXIT_USAGE;
            }
            match run_helper(&["cluster-ram-detach", ip], None) {
                Ok(_) => EXIT_OK,
                Err(code) => code,
            }
        }
        ["build-pool"] | ["build-pool", "status"] => {
            if let Ok(json) = serde_json::to_string_pretty(&serde_json::json!({
                "fabric_ipv4": cluster::cluster_fabric_ipv4(),
                "local": cluster::local_build_pool_status(),
            })) {
                say(&json);
            }
            EXIT_OK
        }
        ["build-pool", "up", "coordinator", extra @ ..] => {
            let local_ip = match extra {
                [] => {
                    let Some(ip) = cluster::cluster_fabric_ipv4() else {
                        complain(
                            "nd-cluster0 Thunderbolt fabric is not up (pass explicit 10.240.x.y or enable fabric)",
                        );
                        return EXIT_FAILED;
                    };
                    ip
                }
                [ip] => (*ip).to_owned(),
                _ => {
                    complain("usage: neodesk cluster build-pool up coordinator [10.240.x.y]");
                    return EXIT_USAGE;
                }
            };
            if !cluster::is_valid_cluster_ip(&local_ip) {
                complain(&format!("invalid cluster IP {local_ip:?} (must be 10.240.<1..254>.<1..254>)"));
                return EXIT_USAGE;
            }
            match run_helper(&["cluster-build-up", "coordinator", &local_ip, &local_ip], None) {
                Ok(stdout) => {
                    // M5: Write ~/.config/sccache/config as the unprivileged user with 0600 atomic create + backup.
                    if let Some(client_tok) = cluster::parse_helper_client_token(&stdout)
                        && let Err(err) = cluster::install_user_sccache_config(dirs, &local_ip, &client_tok)
                    {
                        complain(&format!("build pool started, but could not write user sccache config: {err}"));
                        return EXIT_FAILED;
                    }
                    let _ = ClusterConfig::update(&cfg_path, |c| {
                        c.build_pool_role = Some("coordinator".to_owned());
                        Ok(())
                    });
                    EXIT_OK
                }
                Err(code) => code,
            }
        }
        ["build-pool", "up", "worker", scheduler_ip, extra @ ..] => {
            let local_ip = match extra {
                [] => {
                    let Some(ip) = cluster::cluster_fabric_ipv4() else {
                        complain("nd-cluster0 Thunderbolt fabric is not up (pass explicit local 10.240.x.y)");
                        return EXIT_FAILED;
                    };
                    ip
                }
                [ip] => (*ip).to_owned(),
                _ => {
                    complain("usage: neodesk cluster build-pool up worker <SCHEDULER_IP> [LOCAL_IP]");
                    return EXIT_USAGE;
                }
            };
            if !cluster::is_valid_cluster_ip(scheduler_ip) || !cluster::is_valid_cluster_ip(&local_ip) {
                complain("scheduler_ip and local_ip must both be strictly inside 10.240.<1..254>.<1..254>");
                return EXIT_USAGE;
            }
            let (stdin_payload, mut client_tok_opt) = if let Ok(path) = std::env::var("NEODESK_SCCACHE_TOKEN_FILE") {
                match std::fs::read_to_string(&path) {
                    Ok(raw) if !raw.trim().is_empty() => {
                        let tok = cluster::parse_helper_client_token(&raw);
                        (raw, tok)
                    }
                    Ok(_) => {
                        complain("NEODESK_SCCACHE_TOKEN_FILE is empty");
                        return EXIT_FAILED;
                    }
                    Err(err) => {
                        complain(&format!("could not read NEODESK_SCCACHE_TOKEN_FILE: {err}"));
                        return EXIT_FAILED;
                    }
                }
            } else {
                let coord_ep = format!("{scheduler_ip}:{}", cfg.control_port);
                let Some(join_secret) = cfg.secret_for_endpoint(&coord_ep) else {
                    complain(&format!("refusing to join build pool: coordinator {coord_ep} is revoked or untrusted"));
                    return EXIT_FAILED;
                };
                match cluster::request_build_pool_join(&coord_ep, join_secret, &local_ip, Duration::from_secs(5)) {
                    Ok(creds) => (
                        format!("server_jwt_token={}\nclient_token={}\n", creds.server_jwt_token, creds.client_token),
                        Some(creds.client_token),
                    ),
                    Err(err) => {
                        complain(&format!("could not obtain build pool credentials from {coord_ep}: {err}"));
                        return EXIT_FAILED;
                    }
                }
            };
            match run_helper(&["cluster-build-up", "worker", scheduler_ip, &local_ip], Some(&stdin_payload)) {
                Ok(stdout) => {
                    if client_tok_opt.is_none() {
                        client_tok_opt = cluster::parse_helper_client_token(&stdout);
                    }
                    if let Some(tok) = client_tok_opt
                        && let Err(err) = cluster::install_user_sccache_config(dirs, scheduler_ip, &tok)
                    {
                        complain(&format!("build worker started, but could not write user sccache config: {err}"));
                        return EXIT_FAILED;
                    }
                    let _ = ClusterConfig::update(&cfg_path, |c| {
                        c.build_pool_role = Some("worker".to_owned());
                        Ok(())
                    });
                    EXIT_OK
                }
                Err(code) => code,
            }
        }
        ["build-pool", "down"] => match run_helper(&["cluster-build-down"], None) {
            Ok(_) => {
                if let Err(err) = cluster::restore_user_sccache_config(dirs) {
                    complain(&format!("build pool stopped, but could not restore user sccache config: {err}"));
                }
                let _ = ClusterConfig::update(&cfg_path, |c| {
                    c.build_pool_role = None;
                    Ok(())
                });
                EXIT_OK
            }
            Err(code) => code,
        },
        ["worker", extra @ ..] => {
            let mut bind = cluster::cluster_fabric_ipv4().unwrap_or_else(|| "127.0.0.1".to_owned());
            let mut port = cfg.control_port;
            let mut rpc_port = cfg.enable_llm_rpc.then_some(cfg.llm_rpc_port);
            let mut role = if cfg.role == ClusterRole::Off { ClusterRole::Worker } else { cfg.role };
            let mut secret = std::env::var("NEODESK_CLUSTER_SECRET")
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| cfg.shared_secret.clone());
            let mut i = 0;
            while i < extra.len() {
                match extra[i] {
                    "--bind" if i + 1 < extra.len() => {
                        extra[i + 1].clone_into(&mut bind);
                        i += 2;
                    }
                    "--port" if i + 1 < extra.len() => {
                        let Ok(p) = extra[i + 1].parse::<u16>() else {
                            complain("invalid --port");
                            return EXIT_USAGE;
                        };
                        port = p;
                        i += 2;
                    }
                    "--role" if i + 1 < extra.len() => {
                        role = match extra[i + 1] {
                            "coordinator" => ClusterRole::Coordinator,
                            "worker" => ClusterRole::Worker,
                            other => {
                                complain(&format!("invalid --role {other:?} (expected coordinator or worker)"));
                                return EXIT_USAGE;
                            }
                        };
                        i += 2;
                    }
                    "--no-rpc" => {
                        rpc_port = None;
                        i += 1;
                    }
                    "--secret-file" if i + 1 < extra.len() => {
                        match std::fs::read_to_string(extra[i + 1]) {
                            Ok(text) if !text.trim().is_empty() => text.trim().clone_into(&mut secret),
                            Ok(_) => {
                                complain("secret file is empty");
                                return EXIT_USAGE;
                            }
                            Err(err) => {
                                complain(&format!("could not read --secret-file: {err}"));
                                return EXIT_FAILED;
                            }
                        }
                        i += 2;
                    }
                    "--secret" if i + 1 < extra.len() => {
                        let _ = writeln!(
                            io::stderr(),
                            "neodesk: note: prefer NEODESK_CLUSTER_SECRET or --secret-file over --secret to keep secrets out of process arguments"
                        );
                        extra[i + 1].clone_into(&mut secret);
                        i += 2;
                    }
                    other => {
                        complain(&format!("unknown worker option {other:?}"));
                        return EXIT_USAGE;
                    }
                }
            }
            // BLOCKER B5: Never bind unauthenticated ggml-rpc-server to 0.0.0.0 or LAN!
            if rpc_port.is_some() && !cluster::is_valid_cluster_ip(&bind) && bind != "127.0.0.1" {
                let fabric_ip = cluster::cluster_fabric_ipv4();
                if let Some(tb_ip) = cluster::safe_llm_rpc_bind_addr(&bind, fabric_ip.as_deref()) {
                    let _ = writeln!(
                        io::stderr(),
                        "neodesk: warning: refusing to bind unauthenticated ggml-rpc-server to {bind}; binding ggml-rpc-server strictly to nd-cluster0 ({tb_ip})"
                    );
                } else {
                    let _ = writeln!(
                        io::stderr(),
                        "neodesk: warning: refusing to bind unauthenticated ggml-rpc-server to {bind} (nd-cluster0 is not active); skipping ggml-rpc-server"
                    );
                    rpc_port = None;
                }
            }
            let mut run_cfg = cfg.clone();
            run_cfg.role = role;
            run_cfg.shared_secret = secret;
            run_cfg.control_port = port;
            let state = std::sync::Arc::new(ClusterRuntimeState::from_config(
                &run_cfg,
                Some(cfg_path),
                Some(PairingOffer::path(dirs)),
            ));
            state.set_control_socket_path(cluster::daemon_control_socket_path());
            let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let daemon_done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let stop_bg = std::sync::Arc::clone(&stop);
            let done_bg = std::sync::Arc::clone(&daemon_done);
            let state_bg = std::sync::Arc::clone(&state);
            let bind_bg = bind.clone();
            let main_loop = gio::glib::MainLoop::new(None, false);
            let ml_done = main_loop.clone();
            let daemon_res: std::sync::Arc<std::sync::Mutex<Option<Result<(), String>>>> =
                std::sync::Arc::new(std::sync::Mutex::new(None));
            let res_bg = std::sync::Arc::clone(&daemon_res);
            let handle = std::thread::spawn(move || {
                let res = cluster::run_worker_daemon_with_state(&bind_bg, port, rpc_port, &state_bg, &stop_bg);
                if let Ok(mut g) = res_bg.lock() {
                    *g = Some(res);
                }
                done_bg.store(true, std::sync::atomic::Ordering::Release);
                ml_done.quit();
            });
            // NEW-M1: Check early daemon failure on loop entry so an immediate bind error can never
            // call `quit()` before `run()` starts and leave the CLI hanging.
            let done_check = std::sync::Arc::clone(&daemon_done);
            let ml_check = main_loop.clone();
            let _early_check = gio::glib::idle_add_local_once(move || {
                if done_check.load(std::sync::atomic::Ordering::Acquire) {
                    ml_check.quit();
                }
            });
            let stop_int = std::sync::Arc::clone(&stop);
            let ml_int = main_loop.clone();
            let _sig_int = glib_unix::unix_signal_add_local(2, move || {
                stop_int.store(true, std::sync::atomic::Ordering::Relaxed);
                ml_int.quit();
                gio::glib::ControlFlow::Break
            });
            let stop_term = std::sync::Arc::clone(&stop);
            let ml_term = main_loop.clone();
            let _sig_term = glib_unix::unix_signal_add_local(15, move || {
                stop_term.store(true, std::sync::atomic::Ordering::Relaxed);
                ml_term.quit();
                gio::glib::ControlFlow::Break
            });
            main_loop.run();
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
            let _ = handle.join();
            if let Ok(mut g) = daemon_res.lock()
                && let Some(Err(err)) = g.take()
            {
                complain(&err);
                return EXIT_FAILED;
            }
            EXIT_OK
        }
        ["encode", input, output, extra @ ..] => {
            let mut codec = ClusterCodec::H264;
            let mut explicit_peers: Option<Vec<String>> = None;
            let mut secret_override: Option<String> =
                std::env::var("NEODESK_CLUSTER_SECRET").ok().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
            let mut i = 0;
            while i < extra.len() {
                match extra[i] {
                    "--codec" if i + 1 < extra.len() => {
                        let Some(c) = ClusterCodec::parse(extra[i + 1]) else {
                            complain("unknown --codec (expected h264, hevc, av1, flac, opus)");
                            return EXIT_USAGE;
                        };
                        codec = c;
                        i += 2;
                    }
                    "--peers" if i + 1 < extra.len() => {
                        explicit_peers =
                            Some(extra[i + 1].split(',').filter(|s| !s.is_empty()).map(str::to_owned).collect());
                        i += 2;
                    }
                    "--secret-file" if i + 1 < extra.len() => {
                        match std::fs::read_to_string(extra[i + 1]) {
                            Ok(text) if !text.trim().is_empty() => secret_override = Some(text.trim().to_owned()),
                            Ok(_) => {
                                complain("secret file is empty");
                                return EXIT_USAGE;
                            }
                            Err(err) => {
                                complain(&format!("could not read --secret-file: {err}"));
                                return EXIT_FAILED;
                            }
                        }
                        i += 2;
                    }
                    "--secret" if i + 1 < extra.len() => {
                        let _ = writeln!(
                            io::stderr(),
                            "neodesk: note: prefer NEODESK_CLUSTER_SECRET or --secret-file over --secret to keep secrets out of process arguments"
                        );
                        secret_override = Some(extra[i + 1].to_owned());
                        i += 2;
                    }
                    other => {
                        complain(&format!("unknown encode option {other:?}"));
                        return EXIT_USAGE;
                    }
                }
            }
            let mut targets: Vec<(String, String)> = if let Some(peers) = explicit_peers {
                let mut resolved = Vec::with_capacity(peers.len());
                for ep in peers {
                    let tok = if let Some(override_tok) = secret_override.as_deref() {
                        override_tok.to_owned()
                    } else if let Some(tok) = cfg.secret_for_endpoint(&ep) {
                        tok.to_owned()
                    } else {
                        complain(&format!(
                            "refusing to send cluster credentials to unpaired or revoked peer {ep:?} — pair with 6-digit code first"
                        ));
                        return EXIT_FAILED;
                    };
                    resolved.push((ep, tok));
                }
                resolved
            } else {
                cfg.trusted_pool_endpoints()
                    .into_iter()
                    .map(|(ep, sec, _)| (ep, secret_override.clone().unwrap_or(sec)))
                    .collect()
            };
            if targets.is_empty() {
                let sec = secret_override.unwrap_or_else(|| cfg.shared_secret.clone());
                targets.push((format!("127.0.0.1:{}", cfg.control_port), sec));
            }
            match cluster::distributed_encode_with_tokens(Path::new(input), Path::new(output), codec, &targets) {
                Ok(report) => {
                    if let Ok(json) = serde_json::to_string_pretty(&report) {
                        say(&json);
                    }
                    EXIT_OK
                }
                Err(err) => {
                    complain(&err);
                    EXIT_FAILED
                }
            }
        }
        ["llm", model, extra @ ..] => {
            use neodesk_core::cluster_llm::{
                ClusterLlmSession, DEFAULT_LLM_CTX_SIZE, DEFAULT_LLM_PARALLEL, LlmExecutionPlan, LlmStrategy,
                build_pooled_rpc_argv, create_ephemeral_api_key_file, detect_llama_gpu_devices, kill_and_reap_child,
            };

            let opts = match parse_cluster_llm_args(extra) {
                Ok(o) => o,
                Err(msg) => {
                    complain(&msg);
                    return EXIT_USAGE;
                }
            };
            let model_path = Path::new(model);
            let Ok(model_meta) = std::fs::symlink_metadata(model_path) else {
                complain(&format!("cannot read model file {}", model_path.display()));
                return EXIT_FAILED;
            };
            if model_meta.file_type().is_symlink() || !model_meta.is_file() {
                complain(&format!("model path must be a regular non-symlink file: {}", model_path.display()));
                return EXIT_FAILED;
            }
            if let Some(ref draft) = opts.draft_path {
                let Ok(d_meta) = std::fs::symlink_metadata(draft) else {
                    complain(&format!("cannot read draft model file {}", draft.display()));
                    return EXIT_FAILED;
                };
                if d_meta.file_type().is_symlink() || !d_meta.is_file() {
                    complain(&format!("draft path must be a regular non-symlink file: {}", draft.display()));
                    return EXIT_FAILED;
                }
            }
            let model_mib = model_meta.len().div_ceil(1024 * 1024);
            let draft_mib =
                opts.draft_path.as_ref().and_then(|p| std::fs::metadata(p).ok()).map(|m| m.len().div_ceil(1024 * 1024));

            let local_rpc = (cfg.role != ClusterRole::Off && cfg.enable_llm_rpc).then_some(cfg.llm_rpc_port);
            let local = ClusterNodeInfo::probe_local(cfg.control_port, local_rpc);
            let peers_with_secrets = probe_trusted_cluster_peers(&cfg);
            let peers_only: Vec<ClusterNodeInfo> = peers_with_secrets.iter().map(|(n, _)| n.clone()).collect();
            let ctx_size = opts.ctx_size.unwrap_or(DEFAULT_LLM_CTX_SIZE);
            let parallel = opts.parallel.unwrap_or(DEFAULT_LLM_PARALLEL);

            let plan = LlmExecutionPlan::select(
                &local,
                &peers_only,
                model_path,
                model_mib,
                opts.draft_path.as_deref(),
                draft_mib,
                opts.http_port,
                opts.mode,
                opts.split_mode,
                ctx_size,
                parallel,
            );
            say(&format!("NeoDesk Unified LLM: {}", plan.summary));

            match plan.strategy {
                LlmStrategy::PooledVramRpc | LlmStrategy::SpeculativeOffload => {
                    let key_file_opt = if opts.no_auth {
                        None
                    } else {
                        match create_ephemeral_api_key_file("rpc") {
                            Ok(kf) => Some(kf),
                            Err(err) => {
                                complain(&format!("failed to create 0600 API key file: {err}"));
                                return EXIT_FAILED;
                            }
                        }
                    };
                    let local_devs = detect_llama_gpu_devices();
                    let argv = build_pooled_rpc_argv(
                        &local,
                        &peers_only,
                        model_path,
                        opts.draft_path.as_deref(),
                        opts.http_port,
                        opts.split_mode,
                        ctx_size,
                        parallel,
                        plan.strategy == LlmStrategy::SpeculativeOffload,
                        local_devs.first().map(String::as_str),
                        key_file_opt.as_deref(),
                    );
                    if !Path::new(&argv[0]).is_file() {
                        if let Some(ref kf) = key_file_opt {
                            let _ = std::fs::remove_file(kf);
                        }
                        complain("llama-server is not installed (install `llama-cpp`)");
                        return EXIT_FAILED;
                    }
                    if let Some(ref kf) = key_file_opt {
                        say(&format!("Bearer API key file (0600): {}", kf.display()));
                    }
                    let child = match Command::new(&argv[0]).args(&argv[1..]).process_group(0).spawn() {
                        Ok(c) => c,
                        Err(err) => {
                            if let Some(ref kf) = key_file_opt {
                                let _ = std::fs::remove_file(kf);
                            }
                            complain(&format!("failed to spawn llama-server: {err}"));
                            return EXIT_FAILED;
                        }
                    };
                    let main_loop = gio::glib::MainLoop::new(None, false);
                    let ml_int = main_loop.clone();
                    let _sig_int = glib_unix::unix_signal_add_local(2, move || {
                        ml_int.quit();
                        gio::glib::ControlFlow::Break
                    });
                    let ml_term = main_loop.clone();
                    let _sig_term = glib_unix::unix_signal_add_local(15, move || {
                        ml_term.quit();
                        gio::glib::ControlFlow::Break
                    });
                    let child_box = std::sync::Arc::new(std::sync::Mutex::new(Some(child)));
                    let cb_poll = std::sync::Arc::clone(&child_box);
                    let ml_poll = main_loop.clone();
                    let _poll = gio::glib::timeout_add_local(Duration::from_millis(200), move || {
                        if let Ok(mut g) = cb_poll.lock()
                            && let Some(ref mut ch) = *g
                            && ch.try_wait().ok().flatten().is_some()
                        {
                            *g = None;
                            ml_poll.quit();
                            return gio::glib::ControlFlow::Break;
                        }
                        gio::glib::ControlFlow::Continue
                    });
                    main_loop.run();
                    if let Ok(mut g) = child_box.lock()
                        && let Some(mut ch) = g.take()
                    {
                        kill_and_reap_child(&mut ch);
                    }
                    if let Some(ref kf) = key_file_opt {
                        let _ = std::fs::remove_file(kf);
                    }
                    EXIT_OK
                }
                LlmStrategy::ReplicatedPool | LlmStrategy::SpeculativePool => {
                    match ClusterLlmSession::start_pool(
                        &local,
                        &peers_with_secrets,
                        model_path,
                        opts.draft_path.as_deref(),
                        opts.http_port,
                        opts.mode,
                        opts.split_mode,
                        ctx_size,
                        parallel,
                        !opts.no_auth,
                    ) {
                        Ok(mut session) => {
                            let addr = session.bound_addr();
                            let active: Vec<String> = session
                                .snapshot()
                                .into_iter()
                                .map(|b| {
                                    format!(
                                        "{} ({}, slots={})",
                                        b.name,
                                        if b.is_local { "local" } else { "remote" },
                                        b.max_parallel
                                    )
                                })
                                .collect();
                            say(&format!(
                                "OpenAI API ready on http://{addr}/v1 — active pool: [{}] (Ctrl-C to stop)",
                                active.join(", ")
                            ));
                            if let Some(kf) = session.api_key_file() {
                                say(&format!("Bearer API key file (0600): {}", kf.display()));
                            }
                            let main_loop = gio::glib::MainLoop::new(None, false);
                            let ml_int = main_loop.clone();
                            let _sig_int = glib_unix::unix_signal_add_local(2, move || {
                                ml_int.quit();
                                gio::glib::ControlFlow::Break
                            });
                            let ml_term = main_loop.clone();
                            let _sig_term = glib_unix::unix_signal_add_local(15, move || {
                                ml_term.quit();
                                gio::glib::ControlFlow::Break
                            });
                            main_loop.run();
                            session.shutdown();
                            EXIT_OK
                        }
                        Err(err) => {
                            complain(&format!("failed to start unified cluster LLM pool: {err}"));
                            EXIT_FAILED
                        }
                    }
                }
            }
        }
        ["llm-bench", model, extra @ ..] => {
            use neodesk_core::cluster_llm::{
                DEFAULT_LLM_CTX_SIZE, DEFAULT_LLM_PARALLEL, LlmBenchConfig, run_cluster_llm_benchmark,
            };

            let opts = match parse_cluster_llm_bench_args(extra) {
                Ok(o) => o,
                Err(msg) => {
                    complain(&msg);
                    return EXIT_USAGE;
                }
            };
            let local_rpc = (cfg.role != ClusterRole::Off && cfg.enable_llm_rpc).then_some(cfg.llm_rpc_port);
            let local = ClusterNodeInfo::probe_local(cfg.control_port, local_rpc);
            let peers_with_secrets = probe_trusted_cluster_peers(&cfg);
            let bench_cfg = LlmBenchConfig {
                model_path: PathBuf::from(model),
                draft_path: opts.draft_path,
                max_tokens: opts.max_tokens,
                concurrency: opts.concurrency,
                ctx_size: opts.ctx_size.unwrap_or(DEFAULT_LLM_CTX_SIZE),
                parallel: opts.parallel.unwrap_or(DEFAULT_LLM_PARALLEL),
            };
            match run_cluster_llm_benchmark(&local, &peers_with_secrets, &bench_cfg) {
                Ok(report) => {
                    if opts.json {
                        if let Ok(text) = serde_json::to_string_pretty(&report) {
                            say(&text);
                        }
                    } else {
                        say(&format!(
                            "NeoDesk Cluster LLM Benchmark — {} ({} MiB){}",
                            report.model_name,
                            report.model_mib,
                            report.draft_name.as_deref().map_or_else(String::new, |d| format!(" + draft {d}"))
                        ));
                        say(&format!("  Strategy:                         {}", report.strategy.label()));
                        say(&format!(
                            "  Local alone (1 / {} concurrent):  {:.2} / {:.2} tok/s",
                            bench_cfg.concurrency, report.local_single_tok_s, report.local_concurrent_tok_s
                        ));
                        say(&format!(
                            "  Strongest node ({}) solo (1 / {}): {:.2} / {:.2} tok/s",
                            report.strongest_node,
                            bench_cfg.concurrency,
                            report.strongest_single_tok_s,
                            report.strongest_concurrent_tok_s
                        ));
                        say(&format!(
                            "  Unified Cluster (1 / {} conc):    {:.2} / {:.2} tok/s  ({:.2}x vs local, {:.2}x vs strongest concurrent)",
                            bench_cfg.concurrency,
                            report.cluster_single_tok_s,
                            report.cluster_concurrent_tok_s,
                            report.single_speedup_vs_local,
                            report.concurrent_speedup_vs_strongest
                        ));
                    }
                    EXIT_OK
                }
                Err(err) => {
                    complain(&format!("cluster llm-bench failed: {err}"));
                    EXIT_FAILED
                }
            }
        }
        _ => {
            complain(USAGE);
            EXIT_USAGE
        }
    }
}

fn parse_ram_export_args<'a>(extra: &[&'a str]) -> Result<Option<&'a str>, &'static str> {
    match extra {
        [] => Ok(None),
        ["--for-hostnqn", nqn] => {
            if neodesk_core::cluster::is_valid_nvme_hostnqn(nqn) {
                Ok(Some(*nqn))
            } else {
                Err("invalid --for-hostnqn value (expected valid nqn.* host NQN)")
            }
        }
        [nqn] if !nqn.starts_with('-') => {
            if neodesk_core::cluster::is_valid_nvme_hostnqn(nqn) {
                Ok(Some(*nqn))
            } else {
                Err("invalid allowed_hostnqn value (expected valid nqn.* host NQN)")
            }
        }
        _ => Err("usage: neodesk cluster ram-pool export <1..64> [--for-hostnqn <ALLOWED_HOSTNQN>]"),
    }
}

#[derive(Debug, PartialEq, Eq)]
struct ClusterLlmCliOpts {
    http_port: u16,
    mode: neodesk_core::cluster_llm::LlmMode,
    split_mode: neodesk_core::cluster_llm::LlmSplitMode,
    draft_path: Option<PathBuf>,
    ctx_size: Option<u32>,
    parallel: Option<u16>,
    no_auth: bool,
}

fn parse_cluster_llm_args(extra: &[&str]) -> Result<ClusterLlmCliOpts, String> {
    use neodesk_core::cluster_llm::{LlmMode, LlmSplitMode};

    let mut opts = ClusterLlmCliOpts {
        http_port: 8080,
        mode: LlmMode::Auto,
        split_mode: LlmSplitMode::Layer,
        draft_path: None,
        ctx_size: None,
        parallel: None,
        no_auth: false,
    };
    let mut i = 0;
    while i < extra.len() {
        match extra[i] {
            "--port" if i + 1 < extra.len() => {
                opts.http_port = extra[i + 1].parse::<u16>().map_err(|_| "invalid --port".to_owned())?;
                i += 2;
            }
            "--mode" if i + 1 < extra.len() => {
                opts.mode = LlmMode::parse(extra[i + 1])
                    .ok_or_else(|| "invalid --mode (expected auto, pool, rpc, or speculative)".to_owned())?;
                i += 2;
            }
            "--split-mode" if i + 1 < extra.len() => {
                opts.split_mode = LlmSplitMode::parse(extra[i + 1])
                    .ok_or_else(|| "invalid --split-mode (expected layer, row, or tensor)".to_owned())?;
                i += 2;
            }
            "--draft" if i + 1 < extra.len() => {
                opts.draft_path = Some(PathBuf::from(extra[i + 1]));
                i += 2;
            }
            "--ctx" | "--ctx-size" if i + 1 < extra.len() => {
                opts.ctx_size = Some(extra[i + 1].parse::<u32>().map_err(|_| "invalid --ctx".to_owned())?);
                i += 2;
            }
            "--parallel" if i + 1 < extra.len() => {
                opts.parallel = Some(extra[i + 1].parse::<u16>().map_err(|_| "invalid --parallel".to_owned())?);
                i += 2;
            }
            "--no-auth" => {
                opts.no_auth = true;
                i += 1;
            }
            other => return Err(format!("unknown llm option {other:?}")),
        }
    }
    Ok(opts)
}

#[derive(Debug, PartialEq, Eq)]
struct ClusterLlmBenchCliOpts {
    draft_path: Option<PathBuf>,
    max_tokens: u32,
    concurrency: usize,
    ctx_size: Option<u32>,
    parallel: Option<u16>,
    json: bool,
}

fn parse_cluster_llm_bench_args(extra: &[&str]) -> Result<ClusterLlmBenchCliOpts, String> {
    let mut opts = ClusterLlmBenchCliOpts {
        draft_path: None,
        max_tokens: 96,
        concurrency: 8,
        ctx_size: None,
        parallel: None,
        json: false,
    };
    let mut i = 0;
    while i < extra.len() {
        match extra[i] {
            "--draft" if i + 1 < extra.len() => {
                opts.draft_path = Some(PathBuf::from(extra[i + 1]));
                i += 2;
            }
            "--tokens" if i + 1 < extra.len() => {
                opts.max_tokens =
                    extra[i + 1].parse::<u32>().map_err(|_| "invalid --tokens".to_owned())?.clamp(8, 1024);
                i += 2;
            }
            "--concurrency" if i + 1 < extra.len() => {
                opts.concurrency =
                    extra[i + 1].parse::<usize>().map_err(|_| "invalid --concurrency".to_owned())?.clamp(2, 16);
                i += 2;
            }
            "--ctx" | "--ctx-size" if i + 1 < extra.len() => {
                opts.ctx_size = Some(extra[i + 1].parse::<u32>().map_err(|_| "invalid --ctx".to_owned())?);
                i += 2;
            }
            "--parallel" if i + 1 < extra.len() => {
                opts.parallel = Some(extra[i + 1].parse::<u16>().map_err(|_| "invalid --parallel".to_owned())?);
                i += 2;
            }
            "--json" => {
                opts.json = true;
                i += 1;
            }
            other => return Err(format!("unknown llm-bench option {other:?}")),
        }
    }
    Ok(opts)
}

fn probe_trusted_cluster_peers(
    cfg: &neodesk_core::cluster::ClusterConfig,
) -> Vec<(neodesk_core::cluster::ClusterNodeInfo, String)> {
    use neodesk_core::cluster;

    let mut probed = Vec::new();
    let mut seen_ips: Vec<String> = Vec::new();
    for (ep, sec, _transport) in cfg.trusted_pool_endpoints() {
        if let Ok(info) = cluster::probe_peer(&ep, &sec, Duration::from_secs(2))
            && !seen_ips.contains(&info.address)
        {
            seen_ips.push(info.address.clone());
            probed.push((info, sec));
        }
    }
    if cluster::cluster_fabric_ipv4().is_some() {
        for disc in cluster::discover_thunderbolt_peers(cfg, Duration::from_millis(250)) {
            if !seen_ips.contains(&disc.address) {
                let ep = format!("{}:{}", disc.address, disc.control_port);
                let Some(tok) = cfg.secret_for_endpoint(&ep).map(str::to_owned) else { continue };
                if let Ok(info) = cluster::probe_peer(&ep, &tok, Duration::from_secs(1)) {
                    seen_ips.push(info.address.clone());
                    probed.push((info, tok));
                }
            }
        }
    }
    probed
}

fn bar_menubar_command(action: &str) -> u8 {
    if action == "edit-shift" {
        let Ok(dirs) = paths::resolve() else {
            complain("could not resolve NeoDesk config directory");
            return EXIT_FAILED;
        };
        let path = neodesk_core::menubar::ShiftMenuConfig::path(&dirs);
        if !path.is_file() {
            let _ = neodesk_core::menubar::ShiftMenuConfig::default().save(&path);
        }
        return beside(EDIT, &[path.display().to_string()]);
    }
    let (method, params): (&str, Option<gio::glib::Variant>) = match action {
        "toggle" => ("Toggle", None),
        "show" => ("Show", None),
        "hide" => ("Hide", None),
        "state" => ("State", None),
        "shift-on" => ("SetShiftMode", Some(gio::glib::Variant::from((true,)))),
        "shift-off" => ("SetShiftMode", Some(gio::glib::Variant::from((false,)))),
        "shift-state" => ("ShiftMode", None),
        "customize" => ("OpenCustomizer", None),
        _ => {
            complain(&format!("unknown menubar action '{action}'"));
            return EXIT_USAGE;
        }
    };
    let bus = match gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) {
        Ok(bus) => bus,
        Err(err) => {
            complain(&format!("session bus unavailable: {err}"));
            return EXIT_NOT_RUNNING;
        }
    };
    let reply = bus.call_sync(
        Some("org.neodesk.Bar.MenuBar"),
        "/org/neodesk/Bar/MenuBar",
        "org.neodesk.Bar.MenuBar",
        method,
        params.as_ref(),
        None,
        gio::DBusCallFlags::NONE,
        2_000,
        gio::Cancellable::NONE,
    );
    match reply {
        Ok(variant) => {
            if action == "state"
                && let Some((available, open)) = variant.get::<(bool, bool)>()
            {
                say(&serde_json::json!({ "available": available, "open": open }).to_string());
            } else if matches!(action, "shift-on" | "shift-off" | "shift-state")
                && let Some((shift,)) = variant.get::<(bool,)>()
            {
                say(&serde_json::json!({ "shift": shift }).to_string());
            } else if let Some((open,)) = variant.get::<(bool,)>() {
                say(&serde_json::json!({ "open": open }).to_string());
            }
            EXIT_OK
        }
        Err(err) => {
            complain(&format!("neodesk-bar menubar did not answer: {err}"));
            EXIT_NOT_RUNNING
        }
    }
}

fn compat_headless_command(dirs: &XdgDirs, rest: &[String]) -> Option<u8> {
    let words: Vec<&str> = rest.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["--caps" | "caps"] => {
            let badges = compat_ops::capability_badges(GameModeCapabilities::detect());
            if let Ok(json) = serde_json::to_string_pretty(&badges) {
                say(&json);
            }
            Some(EXIT_OK)
        }
        ["--inspect" | "inspect", file] => match compat_ops::inspect_file(Path::new(file)) {
            Ok(info) => {
                if let Ok(json) = serde_json::to_string_pretty(&compat_ops::inspection_to_json(&info)) {
                    say(&json);
                }
                Some(EXIT_OK)
            }
            Err(err) => {
                complain(&err);
                Some(EXIT_FAILED)
            }
        },
        ["--list" | "list"] => {
            if let Ok(json) = serde_json::to_string_pretty(&compat_ops::list_installed_apps(dirs)) {
                say(&json);
            }
            Some(EXIT_OK)
        }
        ["--games" | "games"] => {
            if let Ok(json) = serde_json::to_string_pretty(&compat_ops::discover_games(dirs)) {
                say(&json);
            }
            Some(EXIT_OK)
        }
        ["--recipes" | "recipes"] => {
            if let Ok(json) = serde_json::to_string_pretty(compat_recipes::BUILTIN_RECIPES) {
                say(&json);
            }
            Some(EXIT_OK)
        }
        ["--systems" | "systems"] => {
            if let Ok(json) = serde_json::to_string_pretty(compat_rom::CONSOLE_SYSTEMS) {
                say(&json);
            }
            Some(EXIT_OK)
        }
        ["--firmware" | "firmware"] => {
            let rows: Vec<Value> = compat_rom::firmware_capable_systems()
                .into_iter()
                .map(|s| {
                    serde_json::json!({
                        "id": s.id,
                        "name": s.name,
                        "requirement": s.firmware_requirement,
                        "status": compat_rom::firmware_status(dirs, s.system),
                        "files": s.firmware_files,
                        "guide": s.firmware_guide,
                    })
                })
                .collect();
            if let Ok(json) = serde_json::to_string_pretty(&rows) {
                say(&json);
            }
            Some(EXIT_OK)
        }
        _ => None,
    }
}

fn comp_command(rest: &[String]) -> u8 {
    let words: Vec<&str> = rest.iter().map(String::as_str).collect();
    if let ["float"] | ["float", _] = words.as_slice() {
        let comp = match connect_native_compositor() {
            Ok(comp) => comp,
            Err(code) => return code,
        };
        let address = words.get(1).copied();
        return match comp.toggle_floating(address) {
            Ok(()) => EXIT_OK,
            Err(err) => {
                complain(&err.to_string());
                EXIT_FAILED
            }
        };
    }
    if matches!(words.as_slice(), ["reload-config" | "reload-shortcuts"]) {
        let comp = match connect_native_compositor() {
            Ok(comp) => comp,
            Err(code) => return code,
        };
        let res = if words[0] == "reload-shortcuts" {
            comp.send(&neodesk_core::compositor::neodesk::Request::ReloadShortcuts).map(|_| ())
        } else {
            comp.reload_config()
        };
        return match res {
            Ok(()) => EXIT_OK,
            Err(err) => {
                complain(&err.to_string());
                EXIT_FAILED
            }
        };
    }
    beside(COMP, rest)
}

fn run(args: &[String]) -> u8 {
    let Some(native) = parse(args) else { return hand_over(args) };
    match &native {
        Native::Version => {
            say(&format!("neodesk {VERSION}"));
            return EXIT_OK;
        }
        Native::Help(topic) => {
            if let Some(text) = help::render(topic.as_deref()) {
                say(text);
                return EXIT_OK;
            }
            complain("unknown command (try `neodesk --help`)");
            return EXIT_USAGE;
        }
        Native::Indexer(words) => return beside(INDEXER, words),
        Native::Warm => return beside(SHELL, &[]),
        Native::Bar => return beside(BAR, &[]),
        Native::BarMenuBar(action) => return bar_menubar_command(action),
        Native::DevicesList { include_hidden, json } => return devices_list_command(*include_hidden, *json),
        Native::OpenLink(files) => return open_links(&resolve_drive_args(files)),
        Native::View(files) => return beside(VIEW, &resolve_drive_args(files)),
        Native::Notes => return beside(NOTES, &[]),
        Native::Calculator => return beside(CALCULATOR, &[]),
        Native::Setup(rest) => return beside(SETUP, rest),
        Native::Store(rest) => return beside(STORE, rest),
        Native::Accounts(rest) => {
            let mut cmd_words = Vec::with_capacity(rest.len() + 1);
            cmd_words.push("accounts".to_owned());
            cmd_words.extend(rest.iter().cloned());
            return beside(SHELL, &cmd_words);
        }
        Native::Camera(extra) => return beside(CAMERA, extra),
        Native::Play(files) => return beside(PLAYER, &resolve_drive_args(files)),
        Native::Edit(files) => return beside(EDIT, &resolve_drive_args(files)),
        Native::Terminal(rest) => return beside(TERMINAL, rest),
        Native::Comp(rest) => return comp_command(rest),
        Native::Compat(rest) => {
            // Fast-path headless compat queries in-process (zero GTK 4 dynamic linker overhead: ~8 ms vs 64 ms).
            if let Ok(dirs) = paths::resolve()
                && let Some(code) = compat_headless_command(&dirs, rest)
            {
                return code;
            }
            return beside(COMPAT, rest);
        }
        _ => {}
    }
    let dirs = match paths::resolve() {
        Ok(dirs) => dirs,
        Err(err) => {
            complain(&err.to_string());
            return EXIT_FAILED;
        }
    };
    match native {
        Native::Version
        | Native::Help(_)
        | Native::Indexer(_)
        | Native::Warm
        | Native::Bar
        | Native::BarMenuBar(_)
        | Native::DevicesList { .. }
        | Native::OpenLink(_)
        | Native::View(_)
        | Native::Notes
        | Native::Calculator
        | Native::Setup(_)
        | Native::Store(_)
        | Native::Accounts(_)
        | Native::Camera(_)
        | Native::Play(_)
        | Native::Edit(_)
        | Native::Terminal(_)
        | Native::Comp(_)
        | Native::Compat(_) => EXIT_OK,
        Native::Explorer(paths) => explorer(&dirs, &resolve_drive_args(&paths)),
        Native::Drives(rest) => drives_command(&dirs, &rest),
        Native::Cluster(rest) => cluster_command(&dirs, &rest),
        Native::Window(rest) => window_command(&rest),
        Native::Workspace(rest) => workspace_command(&rest),
        Native::Ping => ping(&dirs),
        Native::Stats => stats(&dirs),
        Native::Config(action) => config_command(&dirs, &action),
        Native::Theme(action, name) => theme_command(&dirs, &action, name.as_deref()),
        Native::Migrate { mode, rollback } => migrate_command(&dirs, mode, rollback),
        Native::Diag(opts) => diag::run_diag(&dirs, &opts),
        Native::Surface(request) => surface(&dirs, request),
        Native::GameMode(action) => game_mode_command(&dirs, &action),
        Native::Osd(action) => osd(&dirs, &action),
    }
}

fn parse_key_name_or_code(spec: &str) -> Option<u32> {
    if let Ok(code) = spec.parse::<u32>() {
        return Some(code);
    }
    Some(match spec.trim().to_ascii_lowercase().as_str() {
        "esc" | "escape" => 1,
        "backspace" | "bksp" => 14,
        "tab" => 15,
        "enter" | "return" => 28,
        "space" => 57,
        "up" => 103,
        "left" => 105,
        "right" => 106,
        "down" => 108,
        "home" => 102,
        "end" => 107,
        "pageup" | "pgup" => 104,
        "pagedown" | "pgdn" => 109,
        "delete" | "del" => 111,
        "f1" => 59,
        "f2" => 60,
        "f3" => 61,
        "f4" => 62,
        "f5" => 63,
        "f6" => 64,
        "f7" => 65,
        "f8" => 66,
        "f9" => 67,
        "f10" => 68,
        "f11" => 87,
        "f12" => 88,
        "d1" | "key1" => 2,
        "d2" | "key2" => 3,
        "d3" | "key3" => 4,
        "d4" | "key4" => 5,
        "d5" | "key5" => 6,
        "d6" | "key6" => 7,
        "d7" | "key7" => 8,
        "d8" | "key8" => 9,
        "d9" | "key9" => 10,
        "d0" | "key0" => 11,
        "-" | "minus" => 12,
        "=" | "equal" => 13,
        "q" => 16,
        "w" => 17,
        "e" => 18,
        "r" => 19,
        "t" => 20,
        "y" => 21,
        "u" => 22,
        "i" => 23,
        "o" => 24,
        "p" => 25,
        "[" | "lbracket" => 26,
        "]" | "rbracket" => 27,
        "a" => 30,
        "s" => 31,
        "d" => 32,
        "f" => 33,
        "g" => 34,
        "h" => 35,
        "j" => 36,
        "k" => 37,
        "l" => 38,
        ";" | "semicolon" => 39,
        "'" | "apostrophe" => 40,
        "`" | "grave" => 41,
        "\\" | "backslash" => 43,
        "z" => 44,
        "x" => 45,
        "c" => 46,
        "v" => 47,
        "b" => 48,
        "n" => 49,
        "m" => 50,
        "," | "comma" => 51,
        "." | "dot" | "period" => 52,
        "/" | "slash" => 53,
        _ => return None,
    })
}

fn resolve_output_path(raw: &str) -> PathBuf {
    let p = Path::new(raw);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir().map_or_else(|_| p.to_path_buf(), |cwd| cwd.join(p))
    }
}

fn connect_native_compositor() -> Result<neodesk_core::compositor::neodesk::NeoDeskComp, u8> {
    neodesk_core::compositor::neodesk::NeoDeskComp::from_env().ok_or_else(|| {
        complain("neodesk-comp socket not found (is neodesk-comp running?)");
        EXIT_NOT_RUNNING
    })
}

#[allow(clippy::too_many_lines)] // dispatches window list/capture/click/key/type subcommands
fn window_command(args: &[String]) -> u8 {
    use neodesk_core::compositor::neodesk::{Reply, Request as CompRequest};

    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let comp = match connect_native_compositor() {
        Ok(comp) => comp,
        Err(code) => return code,
    };
    match words.as_slice() {
        [] | ["list"] => match comp.send(&CompRequest::Windows) {
            Ok(Reply::Windows { windows }) => {
                for w in windows {
                    say(&format!(
                        "{}\tws={}\t{}x{}@{},{}\t{}\t{}",
                        w.address, w.workspace, w.width, w.height, w.x, w.y, w.wm_class, w.title
                    ));
                }
                EXIT_OK
            }
            Ok(Reply::Error { message }) => {
                complain(&message);
                EXIT_FAILED
            }
            Ok(other) => {
                complain(&format!("unexpected windows reply: {other:?}"));
                EXIT_FAILED
            }
            Err(err) => {
                complain(&err.to_string());
                EXIT_FAILED
            }
        },
        ["capture", address, out_path] => {
            let abs = resolve_output_path(out_path);
            match comp.capture_window(address, &abs) {
                Ok((w, h)) => {
                    say(&format!("{} ({w}x{h})", abs.display()));
                    EXIT_OK
                }
                Err(err) => {
                    complain(&err.to_string());
                    EXIT_FAILED
                }
            }
        }
        ["click", address, x_s, y_s, rest @ ..] => {
            let (Ok(x), Ok(y)) = (x_s.parse::<f64>(), y_s.parse::<f64>()) else {
                complain("usage: neodesk window click <ADDRESS> <X> <Y> [--button left|right|middle]");
                return EXIT_USAGE;
            };
            let mut button: u32 = 0x110;
            let mut idx = 0;
            while idx < rest.len() {
                if rest[idx] == "--button"
                    && let Some(&bname) = rest.get(idx + 1)
                {
                    button = match bname {
                        "left" => 0x110,
                        "right" => 0x111,
                        "middle" => 0x112,
                        _ => {
                            complain("unknown button (expected left, right, or middle)");
                            return EXIT_USAGE;
                        }
                    };
                    idx += 2;
                } else {
                    complain("usage: neodesk window click <ADDRESS> <X> <Y> [--button left|right|middle]");
                    return EXIT_USAGE;
                }
            }
            match comp.window_click(address, x, y, button) {
                Ok(()) => EXIT_OK,
                Err(err) => {
                    complain(&err.to_string());
                    EXIT_FAILED
                }
            }
        }
        ["key", address, key_spec, rest @ ..] => {
            let Some(keycode) = parse_key_name_or_code(key_spec) else {
                complain(&format!("unknown key '{key_spec}' (use enter, escape, tab, space, f1..f12, or evdev code)"));
                return EXIT_USAGE;
            };
            let mut modifiers = Vec::new();
            let mut idx = 0;
            while idx < rest.len() {
                if rest[idx] == "--mod"
                    && let Some(&ms) = rest.get(idx + 1)
                {
                    modifiers.extend(ms.split(',').filter(|s| !s.is_empty()).map(str::to_owned));
                    idx += 2;
                } else {
                    complain("usage: neodesk window key <ADDRESS> <KEY|CODE> [--mod ctrl,shift,alt,super]");
                    return EXIT_USAGE;
                }
            }
            match comp.window_key(address, keycode, &modifiers) {
                Ok(()) => EXIT_OK,
                Err(err) => {
                    complain(&err.to_string());
                    EXIT_FAILED
                }
            }
        }
        ["type", address, text @ ..] if !text.is_empty() => match comp.window_type(address, &text.join(" ")) {
            Ok(()) => EXIT_OK,
            Err(err) => {
                complain(&err.to_string());
                EXIT_FAILED
            }
        },
        _ => {
            complain(
                "usage: neodesk window {list | capture <ADDR> <OUT.png> | click <ADDR> <X> <Y> [--button left|right|middle] | key <ADDR> <KEY> [--mod ...] | type <ADDR> <TEXT>}",
            );
            EXIT_USAGE
        }
    }
}

fn workspace_command(args: &[String]) -> u8 {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let comp = match connect_native_compositor() {
        Ok(comp) => comp,
        Err(code) => return code,
    };
    match words.as_slice() {
        ["capture", workspace, out_path] => {
            let abs = resolve_output_path(out_path);
            match comp.capture_workspace(workspace, None, &abs) {
                Ok((w, h)) => {
                    say(&format!("{} ({w}x{h})", abs.display()));
                    EXIT_OK
                }
                Err(err) => {
                    complain(&err.to_string());
                    EXIT_FAILED
                }
            }
        }
        ["capture", workspace, out_path, "--monitor", monitor] => {
            let abs = resolve_output_path(out_path);
            match comp.capture_workspace(workspace, Some(monitor), &abs) {
                Ok((w, h)) => {
                    say(&format!("{} ({w}x{h})", abs.display()));
                    EXIT_OK
                }
                Err(err) => {
                    complain(&err.to_string());
                    EXIT_FAILED
                }
            }
        }
        _ => {
            complain("usage: neodesk workspace capture <WORKSPACE> <OUT.png> [--monitor <NAME>]");
            EXIT_USAGE
        }
    }
}

fn devices_list_command(include_hidden: bool, as_json: bool) -> u8 {
    use neodesk_core::devices::{DeviceCategory, DeviceInventory};
    let inv = DeviceInventory::scan_system();
    if as_json {
        let mut filtered_inv = inv.clone();
        if !include_hidden {
            filtered_inv.devices.retain(|d| !d.hidden);
        }
        if let Ok(text) = serde_json::to_string_pretty(&filtered_inv) {
            say(&text);
            return EXIT_OK;
        }
        complain("failed to serialize device inventory");
        return EXIT_FAILED;
    }
    say(&format!("{}  ·  Linux {}  ·  {}", inv.hostname, inv.kernel, inv.firmware));
    let matched = inv.filtered(include_hidden, "");
    for cat in DeviceCategory::ALL {
        let entries: Vec<_> = matched.iter().filter(|d| d.category == cat).collect();
        if entries.is_empty() {
            continue;
        }
        say(&format!("\n{} ({})", cat.label(), entries.len()));
        for dev in entries {
            let drv = dev.driver.as_deref().unwrap_or("none");
            let caps =
                if dev.capabilities.is_empty() { String::new() } else { format!(" [{}]", dev.capabilities.join(", ")) };
            say(&format!(
                "  - {} ({})  driver={drv}  status={}{caps}",
                dev.name,
                dev.manufacturer,
                dev.health.short_label()
            ));
        }
    }
    EXIT_OK
}

fn main() -> ExitCode {
    STARTED.get_or_init(ipc::boot_clock_now);
    let args: Vec<String> = std::env::args().skip(1).collect();
    ExitCode::from(run(&args))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str) -> Vec<String> {
        text.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn the_keys_requests_are_built_natively() {
        assert_eq!(parse(&words("dock toggle")), Some(Native::Surface(Request::new("dock").with("action", "toggle"))));
        assert_eq!(parse(&words("apps")), Some(Native::Surface(Request::new("all-apps"))));
        assert_eq!(parse(&words("media")), Some(Native::Surface(Request::new("media").with("action", "list"))));
        assert_eq!(
            parse(&words("media eject /dev/sda1")),
            Some(Native::Surface(Request::new("media").with("action", "eject").with("target", "/dev/sda1")))
        );
        assert_eq!(parse(&words("overview")), Some(Native::Surface(Request::new("overview"))));
        assert_eq!(parse(&words("emoji")), Some(Native::Surface(Request::new("emoji"))));
        assert_eq!(
            parse(&words("colour-picker")),
            Some(Native::Surface(Request::new("colour-picker").with("action", "toggle")))
        );
        assert_eq!(
            parse(&words("colour-picker hsl")),
            Some(Native::Surface(Request::new("colour-picker").with("action", "toggle").with("format", "hsl")))
        );
        assert_eq!(parse(&words("keyboard")), Some(Native::Surface(Request::new("keyboard").with("action", "toggle"))));
        assert_eq!(
            parse(&words("keyboard close")),
            Some(Native::Surface(Request::new("keyboard").with("action", "close")))
        );
        assert_eq!(
            parse(&words("keyboard position top")),
            Some(Native::Surface(Request::new("keyboard").with("action", "position").with("position", "top")))
        );
        assert_eq!(parse(&words("keyboard position invalid")), None);
        assert_eq!(
            parse(&words("launcher open the pod bay")),
            Some(Native::Surface(Request::new("launcher").with("query", "open the pod bay")))
        );
        assert_eq!(parse(&words("launcher")), Some(Native::Surface(Request::new("launcher").with("query", ""))));
        assert_eq!(
            parse(&words("settings network")),
            Some(Native::Surface(Request::new("settings").with("page", "network")))
        );
        assert_eq!(parse(&words("task-manager")), Some(Native::Surface(Request::new("task-manager").with("tab", ""))));
        assert_eq!(
            parse(&words("task-manager performance")),
            Some(Native::Surface(Request::new("task-manager").with("tab", "performance")))
        );
        assert_eq!(parse(&words("osd volume-up")), Some(Native::Osd("volume-up".to_owned())));
        assert_eq!(parse(&words("indexer serve")), Some(Native::Indexer(words("serve"))));
        assert_eq!(parse(&words("warm")), Some(Native::Warm));
        assert_eq!(parse(&words("indexer search tax return")), Some(Native::Indexer(words("search tax return"))));
        assert_eq!(parse(&words("bar")), Some(Native::Bar));
        assert_eq!(parse(&words("explorer")), Some(Native::Explorer(Vec::new())));
        assert_eq!(parse(&words("explorer Documents /tmp")), Some(Native::Explorer(words("Documents /tmp"))));
        assert_eq!(parse(&words("view photo.png")), Some(Native::View(words("photo.png"))));
        assert_eq!(parse(&words("notes")), Some(Native::Notes));
        assert_eq!(parse(&words("calculator")), Some(Native::Calculator));
        assert_eq!(parse(&words("setup")), Some(Native::Setup(Vec::new())));
        assert_eq!(
            parse(&words("setup --install-components")),
            Some(Native::Setup(vec!["--install-components".to_owned()]))
        );
        assert_eq!(parse(&words("store")), Some(Native::Store(Vec::new())));
        assert_eq!(
            parse(&words("store --category msstore")),
            Some(Native::Store(vec!["--category".to_owned(), "msstore".to_owned()]))
        );
        assert_eq!(parse(&words("accounts list")), Some(Native::Accounts(vec!["list".to_owned()])));
        assert_eq!(parse(&words("camera")), Some(Native::Camera(Vec::new())));
        assert_eq!(parse(&words("camera --demo")), Some(Native::Camera(vec!["--demo".to_owned()])));
        assert_eq!(parse(&words("compat --caps")), Some(Native::Compat(vec!["--caps".to_owned()])));
        assert_eq!(parse(&words("theme list")), Some(Native::Theme("list".to_owned(), None)));
        assert_eq!(parse(&words("theme status")), Some(Native::Theme("status".to_owned(), None)));
        assert_eq!(parse(&words("theme apply")), Some(Native::Theme("apply".to_owned(), None)));
        assert_eq!(
            parse(&words("theme apply slate")),
            Some(Native::Theme("apply".to_owned(), Some("slate".to_owned())))
        );
        assert_eq!(parse(&words("theme restore")), Some(Native::Theme("restore".to_owned(), None)));
        for action in ["screen", "selection", "toolbar", "window", "stop"] {
            assert_eq!(
                parse(&words(&format!("screenshot {action}"))),
                Some(Native::Surface(Request::new("screenshot").with("action", action)))
            );
        }
        assert_eq!(
            parse(&words("switcher --view list --preview 2.5")),
            Some(Native::Surface(Request::new("switcher").with("view", "list").with("preview", 2.5)))
        );
        assert_eq!(
            parse(&words("clipboard")),
            Some(Native::Surface(Request::new("clipboard").with("action", "toggle")))
        );
        assert_eq!(
            parse(&words("clipboard clear")),
            Some(Native::Surface(Request::new("clipboard").with("action", "clear")))
        );
        assert_eq!(
            parse(&words("clipboard copy hello world")),
            Some(Native::Surface(Request::new("clipboard").with("action", "copy").with("text", "hello world")))
        );
        assert_eq!(
            parse(&words("switcher --view=gallery")),
            Some(Native::Surface(Request::new("switcher").with("view", "gallery")))
        );
    }

    #[test]
    fn game_mode_subcommands_are_parsed_natively() {
        assert_eq!(parse(&words("game-mode")), Some(Native::GameMode("toggle".to_owned())));
        for action in ["toggle", "on", "off", "status"] {
            assert_eq!(parse(&words(&format!("game-mode {action}"))), Some(Native::GameMode(action.to_owned())));
        }
        assert_eq!(parse(&words("game-mode bogus")), None);
        assert_eq!(parse(&words("game-mode --help")), Some(Native::Help(Some("game-mode".to_owned()))));
    }

    #[test]
    fn devices_subcommands_are_parsed_natively() {
        assert_eq!(parse(&words("devices")), Some(Native::Surface(Request::new("devices").with("action", "toggle"))));
        assert_eq!(
            parse(&words("devices open")),
            Some(Native::Surface(Request::new("devices").with("action", "open")))
        );
        assert_eq!(
            parse(&words("devices scan")),
            Some(Native::Surface(Request::new("devices").with("action", "scan")))
        );
        assert_eq!(parse(&words("devices list")), Some(Native::DevicesList { include_hidden: false, json: false }));
        assert_eq!(
            parse(&words("devices list --all --json")),
            Some(Native::DevicesList { include_hidden: true, json: true })
        );
    }

    #[test]
    fn keyboard_show_and_hide_aliases_map_to_open_and_close() {
        assert_eq!(
            parse(&words("keyboard show")),
            Some(Native::Surface(Request::new("keyboard").with("action", "open")))
        );
        assert_eq!(
            parse(&words("keyboard hide")),
            Some(Native::Surface(Request::new("keyboard").with("action", "close")))
        );
    }

    #[test]
    fn clipboard_type_and_stop_are_built_natively() {
        assert_eq!(
            parse(&words("clipboard type")),
            Some(Native::Surface(Request::new("clipboard").with("action", "type")))
        );
        assert_eq!(
            parse(&words("clipboard stop")),
            Some(Native::Surface(Request::new("clipboard").with("action", "stop")))
        );
    }

    #[test]
    fn help_is_handled_natively() {
        assert_eq!(parse(&words("--help")), Some(Native::Help(None)));
        assert_eq!(parse(&words("-h")), Some(Native::Help(None)));
        for cmd in ["theme", "settings", "view", "open-link", "warm", "bar", "explorer", "screenshot", "store", "snap"]
        {
            assert_eq!(parse(&words(&format!("{cmd} --help"))), Some(Native::Help(Some(cmd.to_owned()))));
            assert_eq!(parse(&words(&format!("{cmd} -h"))), Some(Native::Help(Some(cmd.to_owned()))));
        }
    }

    #[test]
    fn anything_else_is_not_a_native_command() {
        for line in [
            "",
            "dock",
            "dock fly",
            "osd eject",
            "launcher --print calc",
            "switcher --print",
            "switcher --view wall",
            "switcher --preview 0",
            "switcher --preview soon",
            "config",
            "config edit",
            "theme apply --unknown",
            "migrate --bar --desktop",
            "migrate --unknown",
            "open-link",
            "open-link -x",
            "indexer",
            "indexer nope",
            "indexer search -x",
            "indexer search -- tax",
            "warm now",
            "bar now",
            "explorer -n",
            "explorer Documents --select",
            "screenshot",
            "screenshot region",
            "screenshot screen now",
        ] {
            assert_eq!(parse(&words(line)), None, "{line:?}");
        }
    }

    #[test]
    fn explorer_paths_are_sent_absolute_and_uris_as_given() {
        let cwd = Path::new("/home/me/work");
        assert_eq!(absolute("Documents", cwd), "/home/me/work/Documents");
        assert_eq!(absolute("./a b/c", cwd), "/home/me/work/./a b/c");
        assert_eq!(absolute("/etc", cwd), "/etc");
        assert_eq!(absolute("file:///tmp/x", cwd), "file:///tmp/x");
        assert_eq!(absolute("trash:///", cwd), "trash:///");
        assert_eq!(absolute("sftp://host/srv", cwd), "sftp://host/srv");
        assert_eq!(absolute(r"C:\home\me", cwd), r"C:\home\me", "File Explorer reads drive letters itself");
        assert_eq!(absolute("1:2", cwd), "/home/me/work/1:2", "a scheme starts with a letter");
        assert_eq!(absolute("a b:c", cwd), "/home/me/work/a b:c", "a scheme has no spaces");
        assert_eq!(
            explorer_request(&words("Pictures trash:///"), cwd),
            Request::new("open").with("paths", serde_json::json!(["/home/me/work/Pictures", "trash:///"]))
        );
        assert_eq!(explorer_request(&[], cwd), Request::new("open").with("paths", serde_json::json!([])));
    }

    #[test]
    fn values_print_as_python_prints_them() {
        let pong = serde_json::json!({"pid": 12, "version": "0.1.0"});
        assert_eq!(pyrepr::printed(&pong), "{'pid': 12, 'version': '0.1.0'}");
        assert_eq!(pyrepr::json(&serde_json::json!(51.0)), "51.0");
        assert_eq!(pyrepr::printed(&serde_json::json!("rebuilding")), "rebuilding");
        assert_eq!(pyrepr::json(&serde_json::json!(null)), "None");
    }

    #[test]
    fn ram_export_cli_parses_for_hostnqn_and_rejects_invalid_nqns() {
        let valid = "nqn.2014-08.org.nvmexpress:uuid:coord-1234";
        assert_eq!(parse_ram_export_args(&[]), Ok(None));
        assert_eq!(parse_ram_export_args(&["--for-hostnqn", valid]), Ok(Some(valid)));
        assert_eq!(parse_ram_export_args(&[valid]), Ok(Some(valid)));
        assert!(parse_ram_export_args(&["--for-hostnqn", "not-an-nqn"]).is_err());
        assert!(parse_ram_export_args(&["--for-hostnqn", "../bad"]).is_err());
        assert!(parse_ram_export_args(&["--unknown", valid]).is_err());
        assert!(parse_ram_export_args(&[valid, "extra"]).is_err());
    }

    #[test]
    fn cluster_cli_unpair_refuses_ambiguous_hostname_and_allow_restores_peer() {
        use neodesk_core::cluster::{ClusterConfig, ClusterRole, TrustedTbPeer, node_id_from_seed};

        struct TempDirGuard(PathBuf);
        impl Drop for TempDirGuard {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let root = std::env::temp_dir().join(format!("neodesk-cli-cluster-test-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&root).expect("create temp test dir");
        let _guard = TempDirGuard(root.clone());

        let dirs = XdgDirs {
            home: root.clone(),
            config_home: root.join("config"),
            data_home: root.join("data"),
            state_home: root.join("state"),
            cache_home: root.join("cache"),
            runtime_dir: Some(root.join("run")),
        };
        let cfg_path = ClusterConfig::path(&dirs);
        let nid_b = node_id_from_seed("cli-worker-b");
        let nid_c = node_id_from_seed("cli-worker-c");
        let mut cfg = ClusterConfig {
            role: ClusterRole::Coordinator,
            shared_secret: "cli-coord-test-000000000".to_owned(),
            ..ClusterConfig::default()
        };
        cfg.add_trusted_tb_peer(TrustedTbPeer {
            node_id: nid_b.clone(),
            ip: "10.240.10.2".to_owned(),
            control_port: 44_710,
            hostname: "neodesk".to_owned(),
            peer_token: "b".repeat(64),
            nvme_hostnqn: None,
        });
        cfg.add_trusted_tb_peer(TrustedTbPeer {
            node_id: nid_c,
            ip: "10.240.10.3".to_owned(),
            control_port: 44_710,
            hostname: "neodesk".to_owned(),
            peer_token: "c".repeat(64),
            nvme_hostnqn: None,
        });
        cfg.save(&cfg_path).expect("save cluster.toml");

        // Ambiguous shared hostname `"neodesk"` MUST be refused by CLI unpair!
        assert_eq!(cluster_command(&dirs, &words("unpair neodesk")), EXIT_FAILED);
        let unchanged = ClusterConfig::load(&cfg_path).expect("reload after ambiguous");
        assert_eq!(unchanged.revoked_peers, Vec::<String>::new());
        assert_eq!(unchanged.trusted_tb_peers.len(), 2);

        // Unpairing by IP revokes ONLY worker B (IP + node_id, never hostname) and keeps worker C!
        assert_eq!(cluster_command(&dirs, &words("unpair 10.240.10.2")), EXIT_OK);
        let after_revoke = ClusterConfig::load(&cfg_path).expect("reload after revoke");
        assert!(after_revoke.is_peer_revoked("10.240.10.2"));
        assert!(after_revoke.is_peer_revoked(&nid_b));
        assert!(!after_revoke.revoked_peers.contains(&"neodesk".to_owned()));
        assert!(after_revoke.trusted_tb_peer_for("10.240.10.3").is_some());

        // `neodesk cluster allow 10.240.10.2` cleanly removes BOTH IP and linked node_id!
        assert_eq!(cluster_command(&dirs, &words("allow 10.240.10.2")), EXIT_OK);
        let after_allow = ClusterConfig::load(&cfg_path).expect("reload after allow");
        assert!(!after_allow.is_peer_revoked("10.240.10.2"));
        assert!(!after_allow.is_peer_revoked(&nid_b));
        assert_eq!(after_allow.revoked_peers, Vec::<String>::new());

        // Allowing an already-unrevoked peer fails cleanly.
        assert_eq!(cluster_command(&dirs, &words("allow 10.240.10.2")), EXIT_FAILED);
    }

    #[test]
    fn cluster_llm_and_bench_cli_arg_parsers_validate_flags() {
        use neodesk_core::cluster_llm::{LlmMode, LlmSplitMode};

        let def = parse_cluster_llm_args(&[]).unwrap();
        assert_eq!(def.http_port, 8080);
        assert_eq!(def.mode, LlmMode::Auto);
        assert_eq!(def.split_mode, LlmSplitMode::Layer);
        assert!(def.draft_path.is_none());

        let parsed = parse_cluster_llm_args(&[
            "--port",
            "8091",
            "--mode",
            "speculative",
            "--split-mode",
            "row",
            "--draft",
            "/tmp/draft.gguf",
            "--ctx",
            "8192",
            "--parallel",
            "4",
        ])
        .unwrap();
        assert_eq!(parsed.http_port, 8091);
        assert_eq!(parsed.mode, LlmMode::Speculative);
        assert_eq!(parsed.split_mode, LlmSplitMode::Row);
        assert_eq!(parsed.draft_path.as_deref(), Some(Path::new("/tmp/draft.gguf")));
        assert_eq!(parsed.ctx_size, Some(8192));
        assert_eq!(parsed.parallel, Some(4));

        assert!(parse_cluster_llm_args(&["--mode", "invalid"]).is_err());
        assert!(parse_cluster_llm_args(&["--split-mode", "invalid"]).is_err());
        assert!(parse_cluster_llm_args(&["--port", "nope"]).is_err());
        assert!(parse_cluster_llm_args(&["--unknown"]).is_err());

        let b_def = parse_cluster_llm_bench_args(&[]).unwrap();
        assert_eq!(b_def.max_tokens, 96);
        assert_eq!(b_def.concurrency, 8);
        assert!(!b_def.json);

        let b_parsed = parse_cluster_llm_bench_args(&[
            "--draft",
            "/tmp/d.gguf",
            "--tokens",
            "128",
            "--concurrency",
            "6",
            "--ctx",
            "2048",
            "--parallel",
            "2",
            "--json",
        ])
        .unwrap();
        assert_eq!(b_parsed.draft_path.as_deref(), Some(Path::new("/tmp/d.gguf")));
        assert_eq!(b_parsed.max_tokens, 128);
        assert_eq!(b_parsed.concurrency, 6);
        assert_eq!(b_parsed.ctx_size, Some(2048));
        assert_eq!(b_parsed.parallel, Some(2));
        assert!(b_parsed.json);
        assert!(parse_cluster_llm_bench_args(&["--bogus"]).is_err());
    }
}
