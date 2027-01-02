// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Windows apps open files and links as they do on Windows: each is offered for the types that it registered, and gets
//! a file with the command and the kind of path that it expects.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use gtk::gio;
use gtk::prelude::*;
use neodesk_compat_core::file_types::{self, FILES_OPTION, MimeTypes};
use neodesk_compat_core::prefix::{AppManifest, load_manifest, lock_app, prefix_dir, save_manifest};
use neodesk_core::compositor::neodesk::{NeoDeskComp, WireWindow};
use neodesk_core::paths::XdgDirs;

/// The option with which `neodesk-compat` waits until an app has saved its registry and then reads its types.
pub const REFRESH_OPTION: &str = "--refresh-file-types";
/// The state of the registry when its types were read.
const STAMP: &str = ".file-types";
/// Wine saves a changed registry after 30 seconds, and when the last program has ended.
const SAVED_AFTER: Duration = Duration::from_secs(40);
const POLL: Duration = Duration::from_millis(500);
/// Windows' own way to open a file waits this long for the program to come up.
pub const UP_AFTER: Duration = Duration::from_secs(30);
const SYSTEM_DATA_DIRS: &str = "/usr/local/share:/usr/share";

/// Read the types of an app again, in a process of its own, as soon as its registry is saved.
pub fn refresh_later(app_id: &str) {
    let Some(program) = std::env::current_exe().ok().filter(|path| path.ends_with("neodesk-compat")) else { return };
    let mut command = Command::new(program);
    command.args([REFRESH_OPTION, app_id]);
    let _ = command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
}

/// [`refresh`] once no program of the app runs, or its changes of now are saved.
///
/// # Errors
/// See [`refresh`].
pub fn refresh_when_saved(dirs: &XdgDirs, app_id: &str) -> Result<(), String> {
    let pfx = prefix_dir(dirs, app_id).join("pfx");
    let deadline = Instant::now() + SAVED_AFTER;
    while crate::any_wine_process_in_prefix(&pfx) && Instant::now() < deadline {
        std::thread::sleep(POLL);
    }
    refresh(dirs, app_id)
}

/// Offer the app for the types that are in its registry now. Does nothing if the registry is as it was.
///
/// # Errors
/// If the app isn't there, or its menu entry or the MIME data can't be written.
pub fn refresh(dirs: &XdgDirs, app_id: &str) -> Result<(), String> {
    let prefix = prefix_dir(dirs, app_id);
    let unknown = |err: std::io::Error| format!("unknown Windows app '{app_id}': {err}");
    let _lock = lock_app(&prefix).map_err(unknown)?; // it may just be removed, by now or while this waits
    let manifest = load_manifest(&prefix).map_err(unknown)?;
    let last = fs::read_to_string(prefix.join(STAMP)).unwrap_or_default();
    if manifest.is_native_linux || last == registry_state(&prefix) + &entries_state(&manifest) {
        return Ok(());
    }
    let registry = registry_state(&prefix); // before it is read: a later change is seen the next time
    let main_program = program_file(&prefix, &manifest.executable);
    let registered = file_types::registered(&prefix, &main_program);
    let known = MimeTypes::read(&data_dirs(dirs));
    let mut entries: Vec<Entry> = manifest
        .desktop_entry
        .iter()
        .chain(&manifest.extra_desktop_entries)
        .filter_map(|path| Entry::read(path, &prefix))
        .collect();
    if let Some(main) = entries.first_mut().filter(|entry| Some(&entry.path) == manifest.desktop_entry.as_ref()) {
        main.program = Some(main_program);
    }
    let files = registered.files.iter().map(|(ending, opener)| (known.of(ending), opener));
    let links = registered.links.iter().map(|(scheme, opener)| (vec![file_types::link_type(scheme)], opener));
    let mut other_texts = BTreeSet::new();
    for (types, opener) in files.chain(links) {
        other_texts.extend(texts_among_others(&types));
        let program = file_types::host_path(&prefix, &file_types::command_for(&opener.command, "").0);
        let own = entries.iter().position(|entry| program.is_some() && entry.program == program);
        if let Some(entry) = entries.get_mut(own.unwrap_or(0)) {
            entry.types.extend(types);
        }
    }

    let icon = format!("neodesk-win-{app_id}");
    let package = file_types::mime_package(&registered, &known, &icon).filter(|_| !entries.is_empty());
    write_mime_package(dirs, app_id, package.as_deref())?;
    let mut is_changed = false;
    for entry in &entries {
        let is_plain_game = manifest.is_game && entry.types.is_empty() && !entry.text.contains(FILES_OPTION);
        let text = file_types::entry_with_types(&entry.text, &entry.types);
        if is_plain_game || text == entry.text {
            continue;
        }
        let before: BTreeSet<&str> = types_in(&entry.text).collect();
        for added in types_in(&text).filter(|added| !before.contains(added)) {
            keep_default(dirs, added, &entry.path, other_texts.contains(added));
        }
        fs::write(&entry.path, text).map_err(|err| format!("write {}: {err}", entry.path.display()))?;
        is_changed = true;
    }
    if is_changed {
        update_menu_database(dirs);
    }
    let mut manifest = load_manifest(&prefix).map_err(|err| format!("read the app's settings: {err}"))?;
    let types = entries.first().map_or_else(Vec::new, |entry| entry.types.iter().cloned().collect());
    if manifest.mime_types != types {
        manifest.mime_types = types;
        save_manifest(&prefix, &manifest).map_err(|err| format!("save the app's settings: {err}"))?;
    }
    fs::write(prefix.join(STAMP), registry + &entries_state(&manifest)).map_err(|err| format!("write {STAMP}: {err}"))
}

/// Forget the MIME data of an app that was removed.
pub fn remove(dirs: &XdgDirs, app_id: &str) {
    let _ = write_mime_package(dirs, app_id, None);
    update_menu_database(dirs);
}

/// Tells when a program that was just started has come up, so that the next one finds it and does not overtake it.
pub struct ComingUp {
    pfx: PathBuf,
    windows_before: BTreeSet<String>,
}

impl ComingUp {
    /// Has to be made before the program is started.
    #[must_use]
    pub fn new(dirs: &XdgDirs, app_id: &str) -> Self {
        Self {
            pfx: prefix_dir(dirs, app_id).join("pfx"),
            windows_before: windows().into_iter().map(|window| window.address).collect(),
        }
    }

    /// True once the app shows a new window, or `pid` has ended because it gave its file to a program that already ran.
    #[must_use]
    pub fn is_up(&self, pid: u32) -> bool {
        has_ended(pid)
            || windows().iter().any(|window| {
                !self.windows_before.contains(&window.address)
                    && window.pid.is_some_and(|pid| crate::is_wine_process_in_prefix(pid, &self.pfx))
            })
    }
}

fn windows() -> Vec<WireWindow> {
    NeoDeskComp::from_env().and_then(|comp| comp.wire_windows().ok()).unwrap_or_default()
}

/// True if there is no such process any more, or only its result is left to be read.
fn has_ended(pid: u32) -> bool {
    fs::read_to_string(format!("/proc/{pid}/stat"))
        .map_or(true, |stat| stat.rsplit(')').next().is_some_and(|rest| rest.trim_start().starts_with(['Z', 'X'])))
}

/// The app with the command for opening `target`, a file or a link. `program` is the one of the menu entry that was
/// chosen, None for the app's own. A chosen program gets the file, also if another one of the app is registered for it.
///
/// # Errors
/// If the app isn't there.
pub fn manifest_to_open(
    dirs: &XdgDirs,
    app_id: &str,
    program: Option<&Path>,
    target: &str,
) -> Result<AppManifest, String> {
    let prefix = prefix_dir(dirs, app_id);
    let manifest = match program {
        Some(program) => crate::manifest_for_exe_in_prefix(dirs, app_id, program, &[])?,
        None => load_manifest(&prefix).map_err(|err| format!("unknown Windows app '{app_id}': {err}"))?,
    };
    let main_program = program_file(&prefix, &manifest.executable);
    let registered = file_types::registered(&prefix, &main_program);
    let file = file_of(target);
    let opener = if let Some(file) = &file {
        let ending = file.extension().map(|ending| ending.to_string_lossy().to_lowercase());
        ending.and_then(|ending| registered.files.get(&ending))
    } else {
        target.split_once(':').and_then(|(scheme, _)| registered.links.get(&scheme.to_ascii_lowercase()))
    };
    let chosen = program.map(|program| program_file(&prefix, &program.to_string_lossy()));
    let opener = opener.filter(|opener| {
        let (command, _) = file_types::command_for(&opener.command, "");
        chosen.is_none() || file_types::host_path(&prefix, &command) == chosen
    });
    let target = file.map_or_else(|| target.to_owned(), |file| file_types::windows_path(&prefix, &file));
    let Some(opener) = opener else {
        return Ok(AppManifest { args: manifest.args.iter().cloned().chain([target]).collect(), ..manifest });
    };
    let (command, args) = file_types::command_for(&opener.command, &target);
    match file_types::host_path(&prefix, &command) {
        Some(found) if found != main_program => {
            let manifest = crate::manifest_for_exe_in_prefix(dirs, app_id, &found, &[])?;
            Ok(AppManifest { args, ..manifest })
        }
        _ => Ok(AppManifest { args, ..manifest }),
    }
}

/// `arguments` with Windows paths for the files among them.
#[must_use]
pub fn windows_arguments(prefix: &Path, arguments: &[String]) -> Vec<String> {
    let converted = |argument: &String| {
        let path = Path::new(argument);
        if path.is_absolute() && path.exists() { file_types::windows_path(prefix, path) } else { argument.clone() }
    };
    arguments.iter().map(converted).collect()
}

/// The file that `target` (a path or a `file:` link) stands for, None for any other link.
#[must_use]
pub fn file_of(target: &str) -> Option<PathBuf> {
    gio::File::for_commandline_arg(target).path()
}

/// The program of a manifest or a menu entry: it is kept as a path here or as a Windows path.
fn program_file(prefix: &Path, program: &str) -> PathBuf {
    file_types::host_path(prefix, program).unwrap_or_else(|| PathBuf::from(program))
}

/// A menu entry of the app.
struct Entry {
    path: PathBuf,
    text: String,
    program: Option<PathBuf>,
    types: BTreeSet<String>,
}

impl Entry {
    fn read(path: &Path, prefix: &Path) -> Option<Self> {
        let text = fs::read_to_string(path).ok()?;
        let command = text.lines().find_map(|line| line.strip_prefix("Exec="))?;
        let program = command.split('"').nth(1).map(|program| program_file(prefix, &program.replace("%%", "%")));
        Some(Self { path: path.to_owned(), program, types: BTreeSet::new(), text })
    }
}

fn types_in(entry: &str) -> impl Iterator<Item = &str> {
    let types = entry.lines().find_map(|line| line.strip_prefix("MimeType="));
    types.unwrap_or_default().split(';').filter(|kind| !kind.is_empty())
}

/// When the files of the registry were saved.
fn registry_state(prefix: &Path) -> String {
    let saved = |name: &str| {
        let meta = fs::metadata(prefix.join("pfx").join(name)).ok()?;
        let time = meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
        Some(format!("{} {}\n", time.as_nanos(), meta.len()))
    };
    ["user.reg", "system.reg"].into_iter().filter_map(saved).collect()
}

/// The menu entries of an app, and which of them take files.
fn entries_state(manifest: &AppManifest) -> String {
    let entries = manifest.desktop_entry.iter().chain(&manifest.extra_desktop_entries);
    let state = entries.map(|entry| {
        let takes_files = fs::read_to_string(entry).is_ok_and(|text| text.contains(FILES_OPTION));
        format!("{takes_files} {}\n", entry.display())
    });
    state.collect()
}

fn data_dirs(dirs: &XdgDirs) -> Vec<PathBuf> {
    let system = std::env::var("XDG_DATA_DIRS").ok().filter(|dirs| !dirs.is_empty());
    let system = system.unwrap_or_else(|| SYSTEM_DATA_DIRS.to_owned());
    [dirs.data_home.clone()].into_iter().chain(system.split(':').map(PathBuf::from)).collect()
}

/// The text types among `types` of one ending, if it has other types too: `.ts` is a program text and a film. An app
/// registers the ending, and doesn't tell which it means.
fn texts_among_others(types: &[String]) -> Vec<String> {
    let (texts, others): (Vec<String>, Vec<String>) =
        types.iter().cloned().partition(|mime| gio::content_type_is_a(mime, "text/plain"));
    if others.is_empty() { Vec::new() } else { texts }
}

/// The app that opens a type now stays the default. Without a choice in a list, the newest app would take its place.
/// An app that only opens it as something more general (a text editor a playlist) gives way, unless `is_other_text`.
fn keep_default(dirs: &XdgDirs, mime: &str, entry: &Path, is_other_text: bool) {
    let Some(current) = gio::AppInfo::default_for_type(mime, false) else { return };
    let is_own = current.id().is_some_and(|id| entry.file_name().is_some_and(|name| *name == *id.as_str()));
    let is_for_it = is_other_text || current.supported_types().iter().any(|supported| supported == mime);
    if is_own || !is_for_it {
        return;
    }
    let lists = [dirs.config_home.clone(), PathBuf::from("/etc/xdg")].into_iter();
    let mut lists = lists.chain(data_dirs(dirs).into_iter().map(|dir| dir.join("applications")));
    let is_chosen = lists.any(|dir| {
        ["neodesk-mimeapps.list", "mimeapps.list"]
            .iter()
            .any(|name| fs::read_to_string(dir.join(name)).is_ok_and(|list| has_default(&list, mime)))
    });
    if !is_chosen {
        let _ = current.set_as_default_for_type(mime);
    }
}

/// Whether a `mimeapps.list` has a default app for a type.
fn has_default(list: &str, mime: &str) -> bool {
    let lines = list.lines().map(str::trim).skip_while(|line| *line != "[Default Applications]").skip(1);
    let mut choices = lines.take_while(|line| !line.starts_with('[')).filter_map(|line| line.split_once('='));
    choices.any(|(kind, app)| kind.trim() == mime && !app.trim().is_empty())
}

/// Write the MIME data of an app (None: it has none).
fn write_mime_package(dirs: &XdgDirs, app_id: &str, package: Option<&str>) -> Result<(), String> {
    let mime = dirs.data_home.join("mime");
    let path = mime.join("packages").join(format!("neodesk-win-{app_id}.xml"));
    if fs::read_to_string(&path).ok().as_deref() == package {
        return Ok(());
    }
    let written = match package {
        Some(package) => fs::create_dir_all(mime.join("packages")).and_then(|()| fs::write(&path, package)),
        None => fs::remove_file(&path),
    };
    written.map_err(|err| format!("write {}: {err}", path.display()))?;
    run_quietly("/usr/bin/update-mime-database", &mime);
    Ok(())
}

fn update_menu_database(dirs: &XdgDirs) {
    run_quietly("/usr/bin/update-desktop-database", &dirs.data_home.join("applications"));
}

fn run_quietly(program: &str, folder: &Path) {
    let mut command = Command::new(program);
    let _ = command.arg(folder).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
}

#[cfg(test)]
mod tests {
    use super::*;

    const MODEL: &str = concat!(
        "[Software\\\\Classes\\\\.ndmodel] 1\n@=\"Model\"\n\n",
        "[Software\\\\Classes\\\\Model] 1\n@=\"A Model\"\n\n",
        "[Software\\\\Classes\\\\Model\\\\shell\\\\open\\\\command] 1\n",
        "@=\"\\\"C:\\\\Main.exe\\\" /open \\\"%1\\\"\"\n\n",
    );
    const LINK: &str = concat!(
        "[Software\\\\Classes\\\\nd-test] 1\n\"URL Protocol\"=\"\"\n\n",
        "[Software\\\\Classes\\\\nd-test\\\\shell\\\\open\\\\command] 1\n@=\"C:\\\\Other.exe %1\"\n\n",
    );

    /// An app with two programs and a menu entry for each, whose registry says `registry`.
    fn installed(home: &Path, registry: &str) -> (XdgDirs, PathBuf) {
        let dirs = XdgDirs {
            home: home.to_owned(),
            config_home: home.join("config"),
            cache_home: home.join("cache"),
            state_home: home.join("state"),
            data_home: home.join("data"),
            runtime_dir: None,
        };
        let prefix = prefix_dir(&dirs, "app");
        let drive_c = prefix.join("pfx/drive_c");
        fs::create_dir_all(&drive_c).expect("folders");
        for program in ["Main.exe", "Other.exe"] {
            fs::write(drive_c.join(program), "MZ").expect("program");
        }
        fs::write(prefix.join("pfx/system.reg"), format!("WINE REGISTRY Version 2\n\n{registry}")).expect("registry");
        let entries = dirs.data_home.join("applications");
        fs::create_dir_all(&entries).expect("folder");
        let mut manifest = AppManifest {
            app_id: "app".to_owned(),
            name: "App".to_owned(),
            executable: drive_c.join("Main.exe").to_string_lossy().into_owned(),
            args: vec!["--from-shortcut".to_owned()],
            desktop_entry: Some(entries.join("neodesk-win-app.desktop")),
            ..AppManifest::default()
        };
        fs::write(entries.join("neodesk-win-app.desktop"), crate::render_desktop_entry(&manifest)).expect("entry");
        let other = format!(
            "[Desktop Entry]\nName=Other\nExec=neodesk-compat --launch-in app \"{}\"\n",
            drive_c.join("Other.exe").display()
        );
        fs::write(entries.join("other.desktop"), other).expect("entry");
        manifest.extra_desktop_entries.push(entries.join("other.desktop"));
        save_manifest(&prefix, &manifest).expect("manifest");
        (dirs, prefix)
    }

    #[test]
    fn an_app_that_is_just_removed_gets_no_types() {
        let home = tempfile::tempdir().expect("folder");
        let (dirs, prefix) = installed(home.path(), MODEL);
        let package = dirs.data_home.join("mime/packages/neodesk-win-app.xml");
        let removal = lock_app(&prefix).expect("lock");
        std::thread::scope(|scope| {
            let reader = scope.spawn(|| refresh(&dirs, "app"));
            std::thread::sleep(Duration::from_millis(200));
            assert!(!package.exists(), "it has to wait for the removal");
            fs::remove_dir_all(&prefix).expect("remove");
            drop(removal);
            reader.join().expect("thread").expect_err("there is no app any more");
        });
        assert!(!prefix.exists() && !package.exists(), "nothing of the app comes back");
    }

    #[test]
    fn each_menu_entry_has_the_types_that_its_program_opens() {
        let home = tempfile::tempdir().expect("folder");
        let (dirs, prefix) = installed(home.path(), &format!("{MODEL}{LINK}"));
        let entry = |name: &str| fs::read_to_string(dirs.data_home.join("applications").join(name)).expect("entry");
        let package = dirs.data_home.join("mime/packages/neodesk-win-app.xml");

        refresh(&dirs, "app").expect("read");
        let (main, other) = (entry("neodesk-win-app.desktop"), entry("other.desktop"));
        assert!(main.contains("launch app --files %U\nMimeType=application/x-ext-ndmodel;\n"), "{main}");
        assert!(other.contains("Other.exe\" --files %U\nMimeType=x-scheme-handler/nd-test;\n"), "{other}");
        assert!(fs::read_to_string(&package).expect("MIME data").contains("<comment>A Model</comment>"));
        assert_eq!(load_manifest(&prefix).expect("manifest").mime_types, ["application/x-ext-ndmodel"]);

        fs::write(&package, "untouched").expect("MIME data");
        refresh(&dirs, "app").expect("the same");
        assert_eq!(fs::read_to_string(&package).expect("MIME data"), "untouched", "nothing new, nothing done");

        fs::write(prefix.join("pfx/system.reg"), "WINE REGISTRY Version 2\n").expect("registry");
        refresh(&dirs, "app").expect("read again");
        assert!(!package.exists(), "it no longer opens models");
        assert!(!entry("neodesk-win-app.desktop").contains("MimeType"));
        assert!(entry("neodesk-win-app.desktop").contains("--files %U"), "but it can be chosen for any file");
        assert!(refresh(&dirs, "none").is_err());
    }

    #[test]
    fn a_file_is_opened_with_the_command_that_the_app_registered() {
        let home = tempfile::tempdir().expect("folder");
        let (dirs, prefix) = installed(home.path(), &format!("{MODEL}{LINK}"));
        let (model, text) = (prefix.join("pfx/drive_c/a b.NDMODEL"), prefix.join("pfx/drive_c/c.ndtext"));
        fs::write(&model, "").expect("file");
        fs::write(&text, "").expect("file");
        let opened = |program: Option<&Path>, target: &str| {
            let manifest = manifest_to_open(&dirs, "app", program, target).expect("app");
            let name = Path::new(&manifest.executable).file_name().expect("name").to_string_lossy().into_owned();
            (name, manifest.args)
        };
        let is = |name: &str, args: &[&str]| (name.to_owned(), args.iter().map(|arg| (*arg).to_owned()).collect());
        assert_eq!(opened(None, &model.to_string_lossy()), is("Main.exe", &["/open", r"C:\a b.NDMODEL"]));
        let uri = gio::File::for_path(&model).uri();
        assert_eq!(opened(None, &uri), is("Main.exe", &["/open", r"C:\a b.NDMODEL"]));
        assert_eq!(opened(None, "nd-test:hello?a=1"), is("Other.exe", &["nd-test:hello?a=1"]));
        assert_eq!(opened(None, &text.to_string_lossy()), is("Main.exe", &["--from-shortcut", r"C:\c.ndtext"]));
        let other = prefix.join("pfx/drive_c/Other.exe");
        assert_eq!(opened(Some(&other), &text.to_string_lossy()), is("Other.exe", &[r"C:\c.ndtext"]));
        assert_eq!(opened(Some(&other), &model.to_string_lossy()), is("Other.exe", &[r"C:\a b.NDMODEL"]), "as chosen");
        assert_eq!(opened(Some(&other), "nd-test:x"), is("Other.exe", &["nd-test:x"]));
        assert!(manifest_to_open(&dirs, "none", None, "a.txt").is_err());
        let given = ["--x".to_owned(), text.to_string_lossy().into_owned(), "/none/such".to_owned()];
        assert_eq!(windows_arguments(&prefix, &given), ["--x", r"C:\c.ndtext", "/none/such"]);
    }

    #[test]
    fn a_text_with_the_ending_of_a_film_is_told_apart() {
        let types = |types: &[&str]| types.iter().map(|mime| (*mime).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            texts_among_others(&types(&["audio/vnd.dts", "text/x-devicetree-source"])),
            ["text/x-devicetree-source"]
        );
        assert_eq!(texts_among_others(&types(&["text/x-one", "text/x-two"])), [""; 0]);
        assert_eq!(texts_among_others(&types(&["video/mp4"])), [""; 0]);
    }

    #[test]
    fn a_choice_in_a_list_is_found() {
        let list =
            "[Added Associations]\na/b=x.desktop;\n\n[Default Applications]\nc/d = y.desktop\ne/f=\n[Other]\ng/h=z\n";
        assert!(has_default(list, "c/d"));
        assert!(!has_default(list, "a/b") && !has_default(list, "e/f") && !has_default(list, "g/h"));
    }
}
