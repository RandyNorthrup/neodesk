// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Apply a theme to every themed surface of the desktop, and restore the user's originals.
//!
//! The first time NeoDesk themes a surface it *adopts* the user's file: the original is kept once as
//! `<file>.before-neodesk` and its colour literals become token references (see [`literals`]). After that a theme
//! change rewrites only generated colour files, then asks the running program to reload. [`restore`] puts every
//! original back byte for byte and removes what NeoDesk generated.
//!
//! This module is the only code that writes themed files. The adoption state is
//! `$XDG_STATE_HOME/neodesk/theme-state.json`, written as the Python implementation writes it, so either can
//! continue what the other started.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Map, Value};

use super::literals;
use super::model::{Theme, ThemeError};
use super::render::{icons, kitty};
use super::templates;
use crate::paths::{self, XdgDirs};
use crate::process::{self, RunError};
use crate::{config, pyjson, pyrepr, pyvalue};

/// What a kept original's name ends in.
pub const BACKUP_SUFFIX: &str = ".before-neodesk";
/// The adoption state's file name, in NeoDesk's state folder.
pub const STATE_FILE: &str = "theme-state.json";
/// NeoDesk's GTK 3 theme.
pub const GTK_THEME: &str = "NeoDesk";
/// The translucent variant for file managers.
pub const GTK_GLASS_THEME: &str = "NeoDesk-Glass";
/// NeoDesk's icon theme.
pub const ICON_THEME: &str = "NeoDesk";
/// What a GTK setting is switched to for a moment so that setting the same value again reloads it.
pub const FALLBACK_GTK_THEME: &str = "Adwaita";
/// The GTK interface settings schema.
pub const GSETTINGS_SCHEMA: &str = "org.gnome.desktop.interface";
/// Where Papirus-Dark is installed.
pub const PAPIRUS: &str = "/usr/share/icons/Papirus-Dark";
/// How long a reload command may take.
pub const COMMAND_TIMEOUT_S: u64 = 10;
/// The exit status reported for a command that did not finish in time (as timeout(1) reports it).
pub const TIMED_OUT: i32 = 124;
/// The exit status reported for a program that is not installed.
pub const NOT_FOUND: i32 = 127;
/// The privileged helper.
pub const HELPER: &str = "/usr/lib/neodesk/neodesk-helper";
/// polkit's command runner.
pub const PKEXEC: &str = "/usr/bin/pkexec";
/// How long the helper may take: the user may take a while at the password prompt.
pub const HELPER_TIMEOUT_S: u64 = 600;

/// Outcome of running one external command: its status and its trimmed standard output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandResult {
    /// The exit status (127: not installed, 124: no answer in time).
    pub code: i32,
    /// Standard output.
    pub out: String,
}

/// Something that runs a command for a surface within a time limit in seconds (tests record the commands instead).
pub type Runner = Box<dyn FnMut(&[String], u64) -> CommandResult + Send>;

/// Run `argv` (never through a shell) within `timeout_s` seconds.
///
/// # Errors
/// The program exists but cannot be started or waited for (a missing one is status 127, a slow one 124).
pub fn run_command(argv: &[String], timeout_s: u64) -> Result<CommandResult, SurfaceError> {
    match process::run(argv, Duration::from_secs(timeout_s)) {
        Ok(output) => Ok(CommandResult { code: output.code, out: pyrepr::strip(&output.stdout).to_owned() }),
        Err(RunError::Spawn(err)) if err.kind() == io::ErrorKind::NotFound => {
            Ok(CommandResult { code: NOT_FOUND, out: String::new() })
        }
        Err(RunError::TimedOut) => {
            Ok(CommandResult { code: TIMED_OUT, out: format!("no answer within {timeout_s} s") })
        }
        Err(RunError::Spawn(err) | RunError::Wait(err)) => {
            Err(SurfaceError(process::python_os_error(&err, argv.first().map_or("", String::as_str))))
        }
    }
}

/// A surface could not be themed; the message says which and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SurfaceError(pub String);

impl fmt::Display for SurfaceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SurfaceError {}

impl From<ThemeError> for SurfaceError {
    fn from(err: ThemeError) -> Self {
        Self(err.0)
    }
}

fn os_error(err: &io::Error, path: &Path) -> SurfaceError {
    SurfaceError(process::python_os_error(err, &path.to_string_lossy()))
}

/// The adoption records by surface name (each record a JSON object).
pub type State = BTreeMap<String, Map<String, Value>>;

/// Everything a surface needs: where files live, how to run commands, and the persisted adoption state.
pub struct Context {
    /// The XDG folders.
    pub dirs: XdgDirs,
    /// Runs commands (None: [`run_command`]).
    pub runner: Option<Runner>,
    /// Where Papirus-Dark is.
    pub icon_source: PathBuf,
    /// The adoption records.
    pub state: State,
}

impl Context {
    /// A context with the real commands, Papirus from its installed place and `state`.
    #[must_use]
    pub fn new(dirs: XdgDirs, state: State) -> Self {
        Self { dirs, runner: None, icon_source: PathBuf::from(PAPIRUS), state }
    }

    /// Run a command for a surface (`timeout_s` applies to real commands).
    ///
    /// # Errors
    /// A real program that exists but cannot be started.
    pub fn run(&mut self, argv: &[&str], timeout_s: u64) -> Result<CommandResult, SurfaceError> {
        let argv: Vec<String> = argv.iter().map(|s| (*s).to_owned()).collect();
        match self.runner.as_mut() {
            Some(runner) => Ok(runner(&argv, timeout_s)),
            None => run_command(&argv, timeout_s),
        }
    }

    /// Generated colour files (Waybar CSS, Hyprland Lua).
    #[must_use]
    pub fn generated_dir(&self) -> PathBuf {
        self.dirs.config_home.join(paths::APP_NAME).join("generated")
    }

    /// Adopted templates the user may edit.
    #[must_use]
    pub fn templates_dir(&self) -> PathBuf {
        self.dirs.config_home.join(paths::APP_NAME).join("templates")
    }

    fn record(&mut self, surface: &str) -> &mut Map<String, Value> {
        self.state.entry(surface.to_owned()).or_default()
    }

    fn recorded(&self, surface: &str, key: &str) -> Option<&Value> {
        self.state.get(surface).and_then(|record| record.get(key))
    }
}

fn packaged(name: &str) -> Result<&'static str, SurfaceError> {
    templates::packaged(name).ok_or_else(|| SurfaceError(format!("no packaged template {name}")))
}

fn backup_of(target: &Path) -> PathBuf {
    let mut name = target.file_name().unwrap_or_default().to_os_string();
    name.push(BACKUP_SUFFIX);
    target.with_file_name(name)
}

/// The text of a file NeoDesk adopts or renders from; text that is not UTF-8 is a surface failure.
fn read_text(path: &Path) -> Result<String, SurfaceError> {
    let bytes = fs::read(path).map_err(|err| os_error(&err, path))?;
    String::from_utf8(bytes).map_err(|_| SurfaceError(format!("{} is not UTF-8 text", path.display())))
}

fn write_atomic(path: &Path, text: &str) -> Result<(), SurfaceError> {
    paths::write_atomic(path, text).map_err(|err| os_error(&err, path))
}

fn unlink_missing_ok(path: &Path) -> Result<(), SurfaceError> {
    match fs::remove_file(path) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => Err(os_error(&err, path)),
        _ => Ok(()),
    }
}

fn remove_tree(path: &Path) {
    let _ = fs::remove_dir_all(path); // shutil.rmtree(ignore_errors=True)
}

/// `shutil.copy2`: the bytes, the permissions and the times.
fn copy_with_metadata(from: &Path, to: &Path) -> Result<(), SurfaceError> {
    fs::copy(from, to).map_err(|err| os_error(&err, from))?;
    let metadata = fs::metadata(from).map_err(|err| os_error(&err, from))?;
    let times = fs::FileTimes::new()
        .set_accessed(metadata.accessed().map_err(|err| os_error(&err, from))?)
        .set_modified(metadata.modified().map_err(|err| os_error(&err, from))?);
    fs::File::options().write(true).open(to).and_then(|file| file.set_times(times)).map_err(|err| os_error(&err, to))
}

/// Keep the original once; remember whether NeoDesk created the file.
fn backup(ctx: &mut Context, surface: &str, target: &Path) -> Result<(), SurfaceError> {
    let record = ctx.record(surface);
    let files = record.entry("files").or_insert_with(|| Value::Object(Map::new()));
    let key = target.to_string_lossy().into_owned();
    let Value::Object(files) = files else { return Ok(()) };
    if files.contains_key(&key) {
        return Ok(());
    }
    let backup = backup_of(target);
    let existed = target.exists();
    if existed && !backup.exists() {
        copy_with_metadata(target, &backup)?;
    }
    files.insert(key, Value::Bool(existed));
    Ok(())
}

fn restore_files(ctx: &Context, surface: &str) -> Result<(), SurfaceError> {
    let Some(Value::Object(files)) = ctx.recorded(surface, "files") else { return Ok(()) };
    for (target_name, existed) in files {
        let target = PathBuf::from(target_name);
        let backup = backup_of(&target);
        if pyvalue::truthy(existed) && backup.exists() {
            fs::rename(&backup, &target).map_err(|err| os_error(&err, &backup))?;
        } else if !pyvalue::truthy(existed) {
            unlink_missing_ok(&target)?;
        }
    }
    Ok(())
}

/// One themed program or file set.
trait Surface {
    fn name(&self) -> &'static str;
    /// Take over the user's file once (backup + token references).
    fn adopt(&self, ctx: &mut Context, current: &Theme) -> Result<(), SurfaceError>;
    /// Write the theme's colours.
    fn apply(&self, ctx: &mut Context, theme: &Theme) -> Result<(), SurfaceError>;
    /// Tell the running program to pick the change up.
    fn reload(&self, ctx: &mut Context) -> Result<(), SurfaceError>;
    /// Put the user's originals back.
    fn restore(&self, ctx: &mut Context) -> Result<(), SurfaceError>;
    /// Tell the running program about the restored files (by default the same as a reload).
    fn after_restore(&self, ctx: &mut Context) -> Result<(), SurfaceError> {
        self.reload(ctx)
    }
}

/// A config file without variables: NeoDesk renders it from an editable template.
struct TemplateSurface {
    name: &'static str,
    target: fn(&XdgDirs) -> PathBuf,
    default_template: &'static str,
    reload_argv: &'static [&'static str],
}

impl TemplateSurface {
    fn template(&self, ctx: &Context) -> PathBuf {
        ctx.templates_dir().join(self.name)
    }
}

impl Surface for TemplateSurface {
    fn name(&self) -> &'static str {
        self.name
    }

    fn adopt(&self, ctx: &mut Context, current: &Theme) -> Result<(), SurfaceError> {
        let target = (self.target)(&ctx.dirs);
        backup(ctx, self.name, &target)?;
        let text = if target.exists() {
            literals::adopt_template(&read_text(&target)?, current)?
        } else {
            packaged(self.default_template)?.to_owned()
        };
        write_atomic(&self.template(ctx), &text)
    }

    fn apply(&self, ctx: &mut Context, theme: &Theme) -> Result<(), SurfaceError> {
        let rendered = literals::render_template(&read_text(&self.template(ctx))?, theme)?;
        write_atomic(&(self.target)(&ctx.dirs), &rendered)
    }

    fn reload(&self, ctx: &mut Context) -> Result<(), SurfaceError> {
        if !self.reload_argv.is_empty() {
            ctx.run(self.reload_argv, COMMAND_TIMEOUT_S)?;
        }
        Ok(())
    }

    fn restore(&self, ctx: &mut Context) -> Result<(), SurfaceError> {
        restore_files(ctx, self.name)?;
        unlink_missing_ok(&self.template(ctx))
    }
}

/// Waybar's style.css imports generated `@define-color` names.
struct WaybarSurface;

impl WaybarSurface {
    fn target(ctx: &Context) -> PathBuf {
        ctx.dirs.config_home.join("waybar").join("style.css")
    }

    fn colours(ctx: &Context) -> PathBuf {
        ctx.generated_dir().join("waybar-colors.css")
    }
}

impl Surface for WaybarSurface {
    fn name(&self) -> &'static str {
        "waybar"
    }

    fn adopt(&self, ctx: &mut Context, current: &Theme) -> Result<(), SurfaceError> {
        let target = Self::target(ctx);
        backup(ctx, self.name(), &target)?;
        let body = if target.exists() {
            literals::adopt_css(&read_text(&target)?, current)?
        } else {
            packaged("waybar.css")?.to_owned()
        };
        let header = format!("@import url(\"file://{}\");\n", Self::colours(ctx).display());
        write_atomic(&target, &(header + &body))
    }

    fn apply(&self, ctx: &mut Context, theme: &Theme) -> Result<(), SurfaceError> {
        write_atomic(&Self::colours(ctx), &literals::css_definitions(theme))
    }

    fn reload(&self, ctx: &mut Context) -> Result<(), SurfaceError> {
        ctx.run(&["pkill", "-USR2", "-x", "waybar"], COMMAND_TIMEOUT_S).map(drop)
    }

    fn restore(&self, ctx: &mut Context) -> Result<(), SurfaceError> {
        restore_files(ctx, self.name())?;
        unlink_missing_ok(&Self::colours(ctx))
    }
}

/// hyprland.lua reads a generated colour table (borders, glow).
struct HyprlandSurface;

impl HyprlandSurface {
    fn target(ctx: &Context) -> PathBuf {
        ctx.dirs.config_home.join("hypr").join("hyprland.lua")
    }

    fn table(ctx: &Context) -> PathBuf {
        ctx.generated_dir().join("hyprland-colors.lua")
    }
}

impl Surface for HyprlandSurface {
    fn name(&self) -> &'static str {
        "hyprland"
    }

    fn adopt(&self, ctx: &mut Context, current: &Theme) -> Result<(), SurfaceError> {
        let target = Self::target(ctx);
        if !target.exists() {
            if ctx.runner.is_none() && std::env::var_os("NEODESK_COMP_SOCKET").is_some() {
                // Native neodesk-comp reads its active theme directly from config.toml (no hyprland.lua).
                return Ok(());
            }
            return Err(SurfaceError(format!(
                "{} does not exist; NeoDesk themes an existing Lua Hyprland config only",
                target.display()
            )));
        }
        backup(ctx, self.name(), &target)?;
        let header = format!("local {} = dofile(\"{}\")\n", literals::LUA_TABLE, Self::table(ctx).display());
        write_atomic(&Self::table(ctx), &literals::lua_table(current))?; // must exist before Hyprland re-reads
        let adopted = literals::adopt_lua(&read_text(&target)?, current)?;
        write_atomic(&target, &(header + &adopted))
    }

    fn apply(&self, ctx: &mut Context, theme: &Theme) -> Result<(), SurfaceError> {
        if ctx.runner.is_none() && !Self::target(ctx).exists() && std::env::var_os("NEODESK_COMP_SOCKET").is_some() {
            return Ok(());
        }
        write_atomic(&Self::table(ctx), &literals::lua_table(theme))
    }

    fn reload(&self, ctx: &mut Context) -> Result<(), SurfaceError> {
        if ctx.runner.is_none() && !Self::target(ctx).exists() && std::env::var_os("NEODESK_COMP_SOCKET").is_some() {
            return Ok(());
        }
        ctx.run(&["hyprctl", "reload"], COMMAND_TIMEOUT_S).map(drop)
    }

    fn restore(&self, ctx: &mut Context) -> Result<(), SurfaceError> {
        restore_files(ctx, self.name())?;
        unlink_missing_ok(&Self::table(ctx))
    }
}

/// kitty.conf includes a generated colour file last, so its colours win.
struct KittySurface;

impl KittySurface {
    const INCLUDE_NAME: &'static str = "neodesk-theme.conf";

    fn paths(ctx: &Context) -> (PathBuf, PathBuf) {
        let folder = ctx.dirs.config_home.join("kitty");
        (folder.join("kitty.conf"), folder.join(Self::INCLUDE_NAME))
    }
}

impl Surface for KittySurface {
    fn name(&self) -> &'static str {
        "kitty"
    }

    fn adopt(&self, ctx: &mut Context, current: &Theme) -> Result<(), SurfaceError> {
        let (target, include) = Self::paths(ctx);
        backup(ctx, self.name(), &target)?;
        backup(ctx, self.name(), &include)?;
        let text = if target.exists() { read_text(&target)? } else { String::new() };
        let separator = if text.is_empty() || text.ends_with('\n') { "" } else { "\n" };
        write_atomic(&include, &kitty::render(current))?;
        write_atomic(
            &target,
            &format!(
                "{text}{separator}\n# NeoDesk theme colours (keep last so they win)\ninclude {}\n",
                Self::INCLUDE_NAME
            ),
        )
    }

    fn apply(&self, ctx: &mut Context, theme: &Theme) -> Result<(), SurfaceError> {
        write_atomic(&Self::paths(ctx).1, &kitty::render(theme))
    }

    fn reload(&self, ctx: &mut Context) -> Result<(), SurfaceError> {
        ctx.run(&["pkill", "-USR1", "-x", "kitty"], COMMAND_TIMEOUT_S).map(drop)
    }

    fn restore(&self, ctx: &mut Context) -> Result<(), SurfaceError> {
        restore_files(ctx, self.name())
    }
}

fn gsetting(ctx: &mut Context, key: &str) -> Result<Option<String>, SurfaceError> {
    let result = ctx.run(&["gsettings", "get", GSETTINGS_SCHEMA, key], COMMAND_TIMEOUT_S)?;
    Ok((result.code == 0).then(|| result.out.trim_matches('\'').to_owned()))
}

/// Set a GTK interface setting; setting the current value again forces apps to reload the theme.
fn set_gsetting(ctx: &mut Context, key: &str, value: &str) -> Result<(), SurfaceError> {
    if gsetting(ctx, key)?.as_deref() == Some(value) {
        ctx.run(&["gsettings", "set", GSETTINGS_SCHEMA, key, FALLBACK_GTK_THEME], COMMAND_TIMEOUT_S)?;
    }
    ctx.run(&["gsettings", "set", GSETTINGS_SCHEMA, key, value], COMMAND_TIMEOUT_S).map(drop)
}

fn remember_setting(ctx: &mut Context, surface: &str, record_key: &str, setting: &str) -> Result<(), SurfaceError> {
    ctx.record(surface); // the record exists before the setting is asked for, as in the reference
    let previous = gsetting(ctx, setting)?.map_or(Value::Null, Value::String); // asked even when already recorded
    ctx.record(surface).entry(record_key).or_insert(previous);
    Ok(())
}

/// NeoDesk's own GTK 3 theme (plus the translucent variant for file managers).
struct GtkSurface;

impl GtkSurface {
    fn theme_file(ctx: &Context, theme_name: &str) -> PathBuf {
        ctx.dirs.data_home.join("themes").join(theme_name).join("gtk-3.0").join("gtk.css")
    }
}

impl Surface for GtkSurface {
    fn name(&self) -> &'static str {
        "gtk"
    }

    fn adopt(&self, ctx: &mut Context, _current: &Theme) -> Result<(), SurfaceError> {
        remember_setting(ctx, self.name(), "previous_gtk_theme", "gtk-theme")
    }

    fn apply(&self, ctx: &mut Context, theme: &Theme) -> Result<(), SurfaceError> {
        write_atomic(&Self::theme_file(ctx, GTK_THEME), &literals::render_template(packaged("gtk3.css")?, theme)?)?;
        let glass = literals::render_template(packaged("gtk3-glass.css")?, theme)?;
        write_atomic(&Self::theme_file(ctx, GTK_GLASS_THEME), &glass)
    }

    fn reload(&self, ctx: &mut Context) -> Result<(), SurfaceError> {
        set_gsetting(ctx, "gtk-theme", GTK_THEME)
    }

    /// `restore()` already switched the setting back; reloading would select NeoDesk again.
    fn after_restore(&self, _ctx: &mut Context) -> Result<(), SurfaceError> {
        Ok(())
    }

    fn restore(&self, ctx: &mut Context) -> Result<(), SurfaceError> {
        if let Some(Value::String(previous)) = ctx.recorded(self.name(), "previous_gtk_theme").cloned() {
            ctx.run(&["gsettings", "set", GSETTINGS_SCHEMA, "gtk-theme", &previous], COMMAND_TIMEOUT_S)?;
        }
        for theme_name in [GTK_THEME, GTK_GLASS_THEME] {
            remove_tree(&ctx.dirs.data_home.join("themes").join(theme_name));
        }
        Ok(())
    }
}

/// A NeoDesk icon theme: Papirus-Dark with folders in the accent colour.
struct IconSurface;

impl IconSurface {
    fn dest(ctx: &Context) -> PathBuf {
        ctx.dirs.data_home.join("icons").join(ICON_THEME)
    }

    /// Papirus aliases (symlinks) of recoloured icons point at the recoloured copies too.
    fn link_aliases(source: &Path, out: &Path) -> Result<(), SurfaceError> {
        for entry in fs::read_dir(source).map_err(|err| os_error(&err, source))? {
            let link = entry.map_err(|err| os_error(&err, source))?.path();
            if !link.is_symlink() {
                continue;
            }
            let target = fs::read_link(&link).map_err(|err| os_error(&err, &link))?;
            let alias = out.join(link.file_name().unwrap_or_default());
            if !target.to_string_lossy().contains('/') && out.join(&target).exists() && !alias.exists() {
                std::os::unix::fs::symlink(&target, &alias).map_err(|err| os_error(&err, &alias))?;
            }
        }
        Ok(())
    }

    fn index(directories: &[String]) -> String {
        let mut lines = vec![
            "[Icon Theme]".to_owned(),
            format!("Name={ICON_THEME}"),
            "Comment=Papirus-Dark with folders in the NeoDesk theme colour".to_owned(),
            "Inherits=Papirus-Dark,hicolor".to_owned(),
            format!("Directories={}", directories.join(",")),
            String::new(),
        ];
        for directory in directories {
            let size_dir = directory.split('/').next().unwrap_or_default();
            let (size, scale) = size_dir.split_once('@').unwrap_or((size_dir, "1x"));
            lines.extend([
                format!("[{directory}]"),
                format!("Size={}", size.split('x').next().unwrap_or_default()),
                format!("Scale={}", scale.trim_end_matches('x')),
                "Context=Places".to_owned(),
                "Type=Fixed".to_owned(),
                String::new(),
            ]);
        }
        lines.join("\n")
    }

    /// The `*/places` folders of the icon source, sorted (as Python's `sorted(glob("*/places"))`).
    fn places(source: &Path) -> Result<Vec<PathBuf>, SurfaceError> {
        let mut found: Vec<PathBuf> = fs::read_dir(source)
            .map_err(|err| os_error(&err, source))?
            .filter_map(Result::ok)
            .map(|entry| entry.path().join("places"))
            .filter(|places| places.symlink_metadata().is_ok())
            .collect();
        found.sort();
        Ok(found)
    }
}

impl Surface for IconSurface {
    fn name(&self) -> &'static str {
        "icons"
    }

    fn adopt(&self, ctx: &mut Context, _current: &Theme) -> Result<(), SurfaceError> {
        if !ctx.icon_source.is_dir() {
            return Err(SurfaceError(format!(
                "{} is not installed (pacman -S papirus-icon-theme); folder colours not themed",
                ctx.icon_source.display()
            )));
        }
        remember_setting(ctx, self.name(), "previous_icon_theme", "icon-theme")
    }

    fn apply(&self, ctx: &mut Context, theme: &Theme) -> Result<(), SurfaceError> {
        let dest = Self::dest(ctx);
        let staging = dest.with_file_name(format!(".{ICON_THEME}-new"));
        remove_tree(&staging);
        let mut directories = Vec::new();
        for places in Self::places(&ctx.icon_source)? {
            let size_dir = places.parent().and_then(Path::file_name).unwrap_or_default().to_string_lossy().into_owned();
            let out_dir = staging.join(&size_dir).join("places");
            let mut written = 0;
            for entry in fs::read_dir(&places).map_err(|err| os_error(&err, &places))? {
                let svg = entry.map_err(|err| os_error(&err, &places))?.path();
                let stem = svg.file_stem().unwrap_or_default().to_string_lossy();
                if svg.extension().is_none_or(|e| e != "svg") || icons::is_colour_variant(&stem) || svg.is_symlink() {
                    continue;
                }
                if let Some(recoloured) = icons::recolour(&read_text(&svg)?, &size_dir, theme)? {
                    let out = out_dir.join(svg.file_name().unwrap_or_default());
                    fs::create_dir_all(&out_dir).map_err(|err| os_error(&err, &out_dir))?;
                    fs::write(&out, recoloured).map_err(|err| os_error(&err, &out))?;
                    written += 1;
                }
            }
            if written > 0 {
                Self::link_aliases(&places, &out_dir)?;
                directories.push(format!("{size_dir}/places"));
            }
        }
        write_atomic(&staging.join("index.theme"), &Self::index(&directories))?;
        let old = dest.with_file_name(format!(".{ICON_THEME}-old"));
        remove_tree(&old);
        if dest.exists() {
            fs::rename(&dest, &old).map_err(|err| os_error(&err, &dest))?;
        }
        fs::rename(&staging, &dest).map_err(|err| os_error(&err, &staging))?;
        remove_tree(&old);
        Ok(())
    }

    fn reload(&self, ctx: &mut Context) -> Result<(), SurfaceError> {
        set_gsetting(ctx, "icon-theme", ICON_THEME)
    }

    /// `restore()` already switched the setting back; reloading would select NeoDesk again.
    fn after_restore(&self, _ctx: &mut Context) -> Result<(), SurfaceError> {
        Ok(())
    }

    fn restore(&self, ctx: &mut Context) -> Result<(), SurfaceError> {
        if let Some(Value::String(previous)) = ctx.recorded(self.name(), "previous_icon_theme").cloned() {
            ctx.run(&["gsettings", "set", GSETTINGS_SCHEMA, "icon-theme", &previous], COMMAND_TIMEOUT_S)?;
        }
        remove_tree(&Self::dest(ctx));
        Ok(())
    }
}

/// The login screen, themed by the privileged helper (one administrator prompt per change).
struct SddmSurface;

impl Surface for SddmSurface {
    fn name(&self) -> &'static str {
        "sddm"
    }

    fn adopt(&self, ctx: &mut Context, current: &Theme) -> Result<(), SurfaceError> {
        ctx.record(self.name()).insert("adopted_from".to_owned(), Value::String(current.key.clone()));
        Ok(())
    }

    fn apply(&self, ctx: &mut Context, theme: &Theme) -> Result<(), SurfaceError> {
        // NeoDesk OS uses greetd + neodesk-greeter (synced passwordlessly alongside Plymouth by
        // `neodesk-helper plymouth-theme`); skip legacy SDDM theming when SDDM is not installed.
        if ctx.runner.is_none()
            && !Path::new("/usr/bin/sddm").is_file()
            && !Path::new("/usr/share/sddm/themes").is_dir()
        {
            ctx.record(self.name()).insert("current".to_owned(), Value::String(theme.key.clone()));
            return Ok(());
        }
        let adopted_from = ctx.recorded(self.name(), "adopted_from").map_or_else(|| theme.key.clone(), pyvalue::to_str);
        let result = ctx.run(&[PKEXEC, HELPER, "sddm-theme", &adopted_from, &theme.key], HELPER_TIMEOUT_S)?;
        if result.code != 0 {
            let why = if result.out.is_empty() { "authorisation refused" } else { &result.out };
            return Err(SurfaceError(format!("login screen not themed (helper exit {}): {why}", result.code)));
        }
        // Lock & login shows which theme it has.
        ctx.record(self.name()).insert("current".to_owned(), Value::String(theme.key.clone()));
        Ok(())
    }

    /// SDDM reads its theme at the next login.
    fn reload(&self, _ctx: &mut Context) -> Result<(), SurfaceError> {
        Ok(())
    }

    fn restore(&self, ctx: &mut Context) -> Result<(), SurfaceError> {
        if ctx.runner.is_none()
            && !Path::new("/usr/bin/sddm").is_file()
            && !Path::new("/usr/share/sddm/themes").is_dir()
        {
            return Ok(());
        }
        let result = ctx.run(&[PKEXEC, HELPER, "sddm-restore"], HELPER_TIMEOUT_S)?;
        if result.code != 0 {
            return Err(SurfaceError(format!(
                "login screen not restored (helper exit {}): {}",
                result.code, result.out
            )));
        }
        Ok(())
    }
}

fn surface(name: &str) -> Option<Box<dyn Surface>> {
    Some(match name {
        "waybar" => Box::new(WaybarSurface),
        "gtk" => Box::new(GtkSurface),
        "icons" => Box::new(IconSurface),
        "hyprland" => Box::new(HyprlandSurface),
        "mako" => Box::new(TemplateSurface {
            name: "mako",
            target: |d| d.config_home.join("mako").join("config"),
            default_template: "mako.conf",
            reload_argv: &["makoctl", "reload"],
        }),
        "kitty" => Box::new(KittySurface),
        "hyprlock" => Box::new(TemplateSurface {
            name: "hyprlock",
            target: |d| d.config_home.join("hypr").join("hyprlock.conf"),
            default_template: "hyprlock.conf",
            reload_argv: &[],
        }),
        "hyprtoolkit" => Box::new(TemplateSurface {
            name: "hyprtoolkit",
            target: |d| d.config_home.join("hypr").join("hyprtoolkit.conf"),
            default_template: "hyprtoolkit.conf",
            reload_argv: &[],
        }),
        "sddm" => Box::new(SddmSurface),
        _ => return None,
    })
}

fn state_path(dirs: &XdgDirs) -> PathBuf {
    dirs.state_dir().join(STATE_FILE)
}

/// Adoption records by surface name (empty when nothing was adopted yet).
///
/// # Errors
/// The file cannot be read, or is not a JSON object of objects.
pub fn load_state(dirs: &XdgDirs) -> Result<State, SurfaceError> {
    let path = state_path(dirs);
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(State::new()),
        Err(err) => return Err(os_error(&err, &path)),
    };
    let corrupt = || SurfaceError(format!("{} is corrupt", path.display()));
    let Ok(Value::Object(raw)) = serde_json::from_slice::<Value>(&bytes) else { return Err(corrupt()) };
    raw.into_iter()
        .map(|(name, record)| match record {
            Value::Object(record) => Ok((name, record)),
            _ => Err(corrupt()),
        })
        .collect()
}

fn save_state(ctx: &Context) -> Result<(), SurfaceError> {
    let style = pyjson::Style { indent: Some(2), sort_keys: true };
    let state: Map<String, Value> =
        ctx.state.iter().map(|(name, record)| (name.clone(), Value::Object(record.clone()))).collect();
    write_atomic(&state_path(&ctx.dirs), &(pyjson::dumps(&Value::Object(state), style) + "\n"))
}

/// What happened to each surface.
#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    /// The surfaces themed or restored.
    pub done: Vec<String>,
    /// The surfaces that failed, with why, in the order they were tried.
    pub failed: Vec<(String, String)>,
    /// How long it took.
    pub seconds: f64,
}

/// Undo an adoption that failed part way (originals back, nothing generated left).
///
/// The next apply then adopts afresh; a record that cannot be undone is kept, so a restore can still put the
/// originals back.
fn undo_adoption(ctx: &mut Context, name: &str, surface: &dyn Surface) {
    if ctx.state.get(name).is_some_and(|record| !record.is_empty()) && surface.restore(ctx).is_err() {
        return;
    }
    ctx.state.remove(name);
}

/// Adopt (once) and theme every enabled surface; failures are reported per surface, the rest still run.
///
/// `adopt_with` is the theme whose colour literals the user's files currently contain (the configured theme).
///
/// # Errors
/// The state cannot be saved (it is saved after each surface); nothing further is tried.
pub fn apply_theme(
    theme: &Theme,
    enabled: &[String],
    ctx: &mut Context,
    adopt_with: &Theme,
) -> Result<Report, SurfaceError> {
    let started = Instant::now();
    let (mut done, mut failed) = (Vec::new(), Vec::new());
    for name in enabled {
        let Some(surface) = surface(name) else {
            failed.push((name.clone(), format!("unknown surface {}", pyrepr::string(name))));
            continue;
        };
        let mut adopted = ctx.state.contains_key(name);
        let outcome = (|| {
            if !adopted {
                surface.adopt(ctx, adopt_with)?;
                adopted = true;
            }
            surface.apply(ctx, theme)?;
            surface.reload(ctx)
        })();
        if let Err(err) = outcome {
            failed.push((name.clone(), err.0));
            if !adopted {
                undo_adoption(ctx, name, surface.as_ref());
            }
        } else {
            ctx.record(name);
            done.push(name.clone());
        }
        save_state(ctx)?;
    }
    Ok(Report { done, failed, seconds: started.elapsed().as_secs_f64() })
}

/// Restore every adopted surface's originals and forget the adoption.
///
/// # Errors
/// The state cannot be saved afterwards (the originals are back; the next restore finds nothing left to do).
pub fn restore(ctx: &mut Context) -> Result<Report, SurfaceError> {
    let started = Instant::now();
    let (mut done, mut failed) = (Vec::new(), Vec::new());
    let adopted: Vec<&str> = config::THEMED_SURFACES.iter().copied().filter(|n| ctx.state.contains_key(*n)).collect();
    for name in adopted {
        let Some(surface) = surface(name) else { continue };
        match surface.restore(ctx).and_then(|()| surface.after_restore(ctx)) {
            Ok(()) => {
                ctx.state.remove(name);
                done.push(name.to_owned());
            }
            Err(err) => failed.push((name.to_owned(), err.0)),
        }
    }
    save_state(ctx)?;
    for folder in [ctx.generated_dir(), ctx.templates_dir()] {
        let _ = fs::remove_dir(folder); // only when empty
    }
    Ok(Report { done, failed, seconds: started.elapsed().as_secs_f64() })
}
