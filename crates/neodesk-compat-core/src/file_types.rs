// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! What a Windows app opens: the file and link types that it registered, the MIME types they have here, and the
//! command with which Windows would open such a file.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fmt::Write as _;
use std::fs;
use std::path::{Component, Path, PathBuf};

use crate::prefix::resolve_windows_path_in_drive_c;
use crate::registry::Registry;

/// What the MIME type of files that only Windows apps know begins with; the ending follows.
pub const OWN_TYPE: &str = "application/x-ext-";
/// The option of a launch command that is followed by the files and links to open.
pub const FILES_OPTION: &str = "--files";
const LINK_TYPE: &str = "x-scheme-handler/";
const CLASSES: &str = r"software\classes";
const APP_PATHS: &str = r"software\microsoft\windows\currentversion\app paths";
/// 32-bit apps have their own part of the registry.
const SOFTWARE: [&str; 2] = [r"software\", r"software\wow6432node\"];
/// Where Wine's own programs are. NeoDesk's apps open what they are registered for.
const OWN_PROGRAMS: [&str; 7] = [
    r"c:\windows\",
    r"c:\program files\internet explorer\",
    r"c:\program files\windows media player\",
    r"c:\program files\windows nt\",
    r"c:\program files (x86)\internet explorer\",
    r"c:\program files (x86)\windows media player\",
    r"c:\program files (x86)\windows nt\",
];
/// Verbs that don't open a file.
const OTHER_VERBS: [&str; 4] = ["print", "printto", "properties", "runas"];
const PROGRAM_ENDING: &str = ".exe";
const MAX_ENDING: usize = 32;

/// How an app opens a type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opener {
    /// What the app calls it ("`SketchUp` Model"), empty if it doesn't say.
    pub name: String,
    /// The command line as registered, with `%1` for the file.
    pub command: String,
}

/// The types that an app registered.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Registered {
    /// By the ending of the file's name, without the dot and in lower case.
    pub files: BTreeMap<String, Opener>,
    /// By the scheme of the link (`zoommtg`), in lower case.
    pub links: BTreeMap<String, Opener>,
}

/// The types that the app in `prefix` registered for a program on its own drive or for its main program.
#[must_use]
pub fn registered(prefix: &Path, main_program: &Path) -> Registered {
    let read = |name: &str| fs::read(prefix.join("pfx").join(name)).unwrap_or_default();
    let (user, system) = (read("user.reg"), read("system.reg"));
    let (user, system) = (String::from_utf8_lossy(&user), String::from_utf8_lossy(&system));
    let classes = Classes { registry: Registry::new(&user, &system), prefix, main_program };
    let mut found = Registered::default();
    for (ending, class) in classes.files() {
        if let Some(ending) = ending_of(&ending)
            && !found.files.contains_key(&ending)
            && let Some(opener) = classes.opener(&class)
        {
            found.files.insert(ending, opener);
        }
    }
    for (scheme, class) in classes.links() {
        let scheme = scheme.to_ascii_lowercase();
        if is_scheme(&scheme)
            && !found.links.contains_key(&scheme)
            && let Some(opener) = classes.opener(&class)
        {
            found.links.insert(scheme, opener);
        }
    }
    found
}

/// The registered classes of an app: a class says what a type is called and how it is opened.
struct Classes<'a> {
    registry: Registry<'a>,
    prefix: &'a Path,
    main_program: &'a Path,
}

impl Classes<'_> {
    /// File endings and their classes, the ones that Windows would take first at the start.
    fn files(&self) -> Vec<(String, String)> {
        let mut found = self.capabilities("fileassociations");
        let children = self.registry.children(CLASSES);
        for ending in children.iter().filter(|name| name.starts_with('.')) {
            let key = format!(r"{CLASSES}\{ending}");
            let named = self.registry.text(&key, "");
            let offered = self.registry.values(&format!(r"{key}\openwithprogids")).map(|(class, _)| class);
            let programs = self.registry.children(&format!(r"{key}\openwithlist")).into_iter();
            let programs = programs.map(|program| format!(r"applications\{program}"));
            found.extend(named.into_iter().chain(offered).chain(programs).map(|class| (ending.clone(), class)));
        }
        for program in self.registry.children(&format!(r"{CLASSES}\applications")) {
            let class = format!(r"applications\{program}");
            let types = self.registry.values(&format!(r"{CLASSES}\{class}\supportedtypes"));
            found.extend(types.map(|(ending, _)| (ending, class.clone())));
        }
        found
    }

    /// The schemes of links and their classes.
    fn links(&self) -> Vec<(String, String)> {
        let mut found = self.capabilities("urlassociations");
        let children = self.registry.children(CLASSES).into_iter();
        let schemes = children.filter(|name| {
            let mut values = self.registry.values(&format!(r"{CLASSES}\{name}"));
            is_scheme(name) && values.any(|(value, _)| value.eq_ignore_ascii_case("URL Protocol"))
        });
        found.extend(schemes.map(|scheme| (scheme.clone(), scheme)));
        found
    }

    /// What the app offers in Windows' Settings under Default apps.
    fn capabilities(&self, kind: &str) -> Vec<(String, String)> {
        let mut found = Vec::new();
        for (part, place) in SOFTWARE.iter().flat_map(|part| {
            let apps = self.registry.values(&format!("{part}registeredapplications"));
            apps.filter_map(move |(_, place)| Some((part, place?.to_lowercase())))
        }) {
            let place = place.trim_matches('\\');
            let inside = place.strip_prefix(SOFTWARE[0]).unwrap_or(place);
            for key in BTreeSet::from([place.to_owned(), format!("{part}{inside}")]) {
                let types = self.registry.values(&format!(r"{key}\{kind}"));
                found.extend(types.filter_map(|(name, class)| Some((name, class?))));
            }
        }
        found
    }

    /// How `class` is opened. None if it can't be, if its program is gone, and for the programs of Wine.
    fn opener(&self, class: &str) -> Option<Opener> {
        let class = class.trim().to_lowercase();
        let key = format!(r"{CLASSES}\{class}");
        let newest = self.registry.text(&format!(r"{key}\curver"), "").map(|class| class.trim().to_lowercase());
        let newest = newest.map(|class| format!(r"{CLASSES}\{class}"));
        let command = self
            .command(&key)
            .or_else(|| self.command(newest.as_deref()?))
            .or_else(|| self.command_of_program(class.strip_prefix(r"applications\")?))?;
        let command = expanded(&command);
        let program = split_command(&command).0;
        let file = host_path(self.prefix, program).filter(|file| file.is_file())?;
        let is_the_apps = file.starts_with(self.prefix.join("pfx/drive_c")) || file == self.main_program;
        if !is_the_apps || OWN_PROGRAMS.iter().any(|folder| program.to_lowercase().starts_with(folder)) {
            return None;
        }
        let texts = [self.registry.text(&key, ""), self.registry.text(&key, "FriendlyTypeName")];
        let name = texts.into_iter().flatten().find(|name| !name.starts_with('@')).unwrap_or_default();
        Some(Opener { name: name.trim().to_owned(), command })
    }

    /// The command of the verb for a double-click.
    fn command(&self, key: &str) -> Option<String> {
        let shell = format!(r"{key}\shell");
        let first = self.registry.text(&shell, "");
        let first = first.and_then(|verbs| Some(verbs.split(',').next()?.trim().to_lowercase()));
        let others = self.registry.children(&shell).into_iter();
        let others = others.filter(|verb| !OTHER_VERBS.contains(&verb.as_str()));
        let mut verbs = first.into_iter().chain(["open".to_owned()]).chain(others);
        verbs.find_map(|verb| self.registry.text(&format!(r"{shell}\{verb}\command"), ""))
    }

    fn command_of_program(&self, program: &str) -> Option<String> {
        let path = self.registry.text(&format!(r"{APP_PATHS}\{program}"), "")?;
        Some(format!("\"{}\" \"%1\"", path.trim().trim_matches('"')))
    }
}

/// `.PDF` as `pdf`, None if it can't be the ending of a file's name.
fn ending_of(name: &str) -> Option<String> {
    let ending = name.trim().strip_prefix('.')?.to_lowercase();
    let fits = |c: char| c.is_ascii_alphanumeric() || "+-_!#$^".contains(c);
    (!ending.is_empty() && ending.len() <= MAX_ENDING && ending.chars().all(fits)).then_some(ending)
}

fn is_scheme(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphabetic())
        && name != "file"
        && name.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
}

/// A command with the folders for the `%names%` in it.
fn expanded(command: &str) -> String {
    let user = std::env::var("USER").unwrap_or_else(|_| "user".to_owned());
    let folders = [
        ("ProgramFiles", r"C:\Program Files".to_owned()),
        ("ProgramW6432", r"C:\Program Files".to_owned()),
        ("ProgramFiles(x86)", r"C:\Program Files (x86)".to_owned()),
        ("CommonProgramFiles", r"C:\Program Files\Common Files".to_owned()),
        ("ProgramData", r"C:\ProgramData".to_owned()),
        ("SystemDrive", "C:".to_owned()),
        ("SystemRoot", r"C:\windows".to_owned()),
        ("windir", r"C:\windows".to_owned()),
        ("UserProfile", format!(r"C:\users\{user}")),
        ("AppData", format!(r"C:\users\{user}\AppData\Roaming")),
        ("LocalAppData", format!(r"C:\users\{user}\AppData\Local")),
    ];
    let mut out = String::new();
    let mut rest = command;
    while let Some((before, after)) = rest.split_once('%') {
        out.push_str(before);
        let named = after.split_once('%').and_then(|(name, after)| {
            let folder = folders.iter().find(|(folder, _)| folder.eq_ignore_ascii_case(name))?;
            Some((&folder.1, after))
        });
        if let Some((folder, after)) = named {
            out.push_str(folder);
            rest = after;
        } else {
            out.push('%');
            rest = after;
        }
    }
    out + rest
}

/// The program of a command line, and the rest. A path with spaces may be without quotes.
fn split_command(command: &str) -> (&str, &str) {
    let command = command.trim();
    if let Some(quoted) = command.strip_prefix('"') {
        return quoted.split_once('"').unwrap_or((quoted, ""));
    }
    let lower = command.to_ascii_lowercase();
    let ends = lower.match_indices(PROGRAM_ENDING).map(|(at, ending)| at + ending.len());
    let mut ends = ends.filter(|end| lower[*end..].chars().next().is_none_or(char::is_whitespace));
    command.split_at(ends.next().or_else(|| command.find(' ')).unwrap_or(command.len()))
}

/// The program (a Windows path) and its arguments for opening `target`, a Windows path or a link.
#[must_use]
pub fn command_for(command: &str, target: &str) -> (String, Vec<String>) {
    let (program, rest) = split_command(command);
    let mut arguments = Vec::new();
    let mut takes_target = false;
    for argument in split_arguments(rest) {
        let mut filled = String::new();
        let mut chars = argument.chars();
        while let Some(c) = chars.next() {
            match (c, if c == '%' { chars.next() } else { None }) {
                ('%', Some('1' | 'l' | 'L' | 'v' | 'V' | 'd' | 'D' | 'u' | 'U')) => {
                    takes_target = true;
                    filled.push_str(target);
                }
                ('%', Some('w' | 'W')) => filled.push_str(target.rsplit_once('\\').map_or("", |(folder, _)| folder)),
                ('%', Some('*' | '0'..='9')) => {} // what else was on the command line: nothing
                ('%', Some('%')) => filled.push('%'),
                (c, next) => filled.extend([Some(c), next].into_iter().flatten()),
            }
        }
        if !filled.is_empty() || argument.is_empty() {
            arguments.push(filled);
        }
    }
    if !takes_target {
        arguments.push(target.to_owned());
    }
    (program.to_owned(), arguments)
}

/// The arguments of a command line, as a Windows program gets them.
fn split_arguments(line: &str) -> Vec<String> {
    let mut arguments = Vec::new();
    let mut current: Option<String> = None;
    let mut quoted = false;
    let mut backslashes = 0;
    for c in line.trim().chars() {
        if c == '\\' {
            backslashes += 1;
            continue;
        }
        if backslashes > 0 {
            let kept = if c == '"' { backslashes / 2 } else { backslashes };
            current.get_or_insert_default().extend(std::iter::repeat_n('\\', kept));
        }
        let is_escaped = c == '"' && backslashes % 2 == 1;
        backslashes = 0;
        if c == '"' && !is_escaped {
            quoted = !quoted;
            current.get_or_insert_default();
        } else if c.is_whitespace() && !quoted {
            arguments.extend(current.take());
        } else {
            current.get_or_insert_default().push(c);
        }
    }
    if backslashes > 0 {
        current.get_or_insert_default().extend(std::iter::repeat_n('\\', backslashes));
    }
    arguments.extend(current);
    arguments
}

/// `path` without `.` and `..`. A `..` at the root of a drive stays there, as in Windows.
fn without_dots(path: &Path) -> PathBuf {
    let mut plain = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => drop(plain.pop()),
            Component::CurDir => {}
            _ => plain.push(part),
        }
    }
    plain
}

/// The folder that a link in `folder` leads to. Wine's own links are relative to the folder that they are in.
fn link_target(folder: &Path, name: &OsStr) -> Option<PathBuf> {
    Some(without_dots(&folder.join(fs::read_link(folder.join(name)).ok()?)))
}

/// Where the file with a Windows path is.
#[must_use]
pub fn host_path(prefix: &Path, windows: &str) -> Option<PathBuf> {
    let windows = windows.trim();
    let (drive, rest) = windows.split_once(":\\")?;
    if drive.eq_ignore_ascii_case("c") {
        return resolve_windows_path_in_drive_c(&prefix.join("pfx/drive_c"), windows);
    }
    if drive.len() != 1 || !drive.starts_with(|letter: char| letter.is_ascii_alphabetic()) {
        return None;
    }
    let root = link_target(&prefix.join("pfx/dosdevices"), OsStr::new(&format!("{}:", drive.to_ascii_lowercase())))?;
    Some(root.join(without_dots(Path::new(rest.replace('\\', "/").trim_start_matches('/')))))
}

/// `path` as the app sees it: in the folders of its user (`C:\users\me\Documents`), else on the drive it is on.
#[must_use]
pub fn windows_path(prefix: &Path, path: &Path) -> String {
    let drive_c = prefix.join("pfx/drive_c");
    let links = |folder: &Path| -> Vec<(String, PathBuf)> {
        let entries = fs::read_dir(folder).into_iter().flatten().flatten();
        let mut links: Vec<_> = entries
            .filter_map(|entry| {
                let target = link_target(folder, &entry.file_name())?;
                Some((entry.file_name().into_string().ok()?, target))
            })
            .collect();
        links.sort();
        links
    };
    let mut places = vec![("C:".to_owned(), drive_c.clone())];
    for user in fs::read_dir(drive_c.join("users")).into_iter().flatten().flatten() {
        let name = user.file_name().to_string_lossy().into_owned();
        places.extend(links(&user.path()).into_iter().map(|(folder, at)| (format!(r"C:\users\{name}\{folder}"), at)));
    }
    places.extend(links(&drive_c).into_iter().map(|(folder, at)| (format!(r"C:\{folder}"), at)));
    let drives = links(&prefix.join("pfx/dosdevices")).into_iter();
    places.extend(drives.filter(|(drive, _)| drive.len() == 2).map(|(drive, at)| (drive.to_uppercase(), at)));
    // the deepest place that has the file; of two that are the same folder, the one named first
    let inside =
        places.iter().filter_map(|(name, at)| Some((at.components().count(), name, path.strip_prefix(at).ok()?)));
    let best = inside.reduce(|best, next| if next.0 > best.0 { next } else { best });
    let (name, rest) = best.map_or(("Z:", path.strip_prefix("/").unwrap_or(path)), |(_, name, rest)| (name, rest));
    format!(r"{name}\{}", rest.to_string_lossy().replace('/', "\\"))
}

/// The MIME types of file endings, from the system's MIME data.
#[derive(Debug, Default)]
pub struct MimeTypes(BTreeMap<String, Vec<String>>);

impl MimeTypes {
    /// Read `mime/globs2` in each of `data_dirs`.
    #[must_use]
    pub fn read(data_dirs: &[PathBuf]) -> Self {
        let mut types = Self::default();
        for dir in data_dirs {
            for line in fs::read_to_string(dir.join("mime/globs2")).unwrap_or_default().lines() {
                let mut parts = line.split(':').skip(1);
                let (Some(mime), Some(pattern)) = (parts.next(), parts.next()) else { continue };
                let is_exact = parts.next().is_some_and(|flags| flags.split(',').any(|flag| flag == "cs"));
                let Some(ending) = pattern.strip_prefix("*.").filter(|ending| !ending.contains(['*', '?', '['])) else {
                    continue;
                };
                if mime.starts_with(OWN_TYPE) || is_exact && ending.contains(|c: char| c.is_ascii_uppercase()) {
                    continue;
                }
                let known = types.0.entry(ending.to_lowercase()).or_default();
                if !known.iter().any(|other| other == mime) {
                    known.push(mime.to_owned());
                }
            }
        }
        types
    }

    /// The types of files with `ending`: those of the system, or one of its own if it has none.
    #[must_use]
    pub fn of(&self, ending: &str) -> Vec<String> {
        self.0.get(ending).cloned().unwrap_or_else(|| vec![format!("{OWN_TYPE}{ending}")])
    }
}

/// The MIME type for links with `scheme`.
#[must_use]
pub fn link_type(scheme: &str) -> String {
    format!("{LINK_TYPE}{scheme}")
}

/// The MIME data for the endings that only this app knows, None if there are none. `icon` is the app's icon.
#[must_use]
pub fn mime_package(registered: &Registered, types: &MimeTypes, icon: &str) -> Option<String> {
    let mut out = String::new();
    for (ending, opener) in registered.files.iter().filter(|(ending, _)| !types.0.contains_key(*ending)) {
        let name = if opener.name.is_empty() { format!("{} file", ending.to_uppercase()) } else { opener.name.clone() };
        let _ = writeln!(out, "  <mime-type type=\"{OWN_TYPE}{}\">", escaped(ending));
        let _ = writeln!(out, "    <comment>{}</comment>", escaped(&name));
        let _ = writeln!(out, "    <icon name=\"{}\"/>", escaped(icon));
        let _ = writeln!(out, "    <glob pattern=\"*.{}\"/>\n  </mime-type>", escaped(ending));
    }
    let head = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
        <mime-info xmlns=\"http://www.freedesktop.org/standards/shared-mime-info\">\n";
    (!out.is_empty()).then(|| format!("{head}{out}</mime-info>\n"))
}

fn escaped(text: &str) -> String {
    let text: String = text.chars().filter(|c| !c.is_control()).collect();
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// A menu entry with these MIME types, whose command takes the files to open. Entries that already take files in their
/// own way (Office has them) stay as they are, and so do those that don't start a program of an installed app.
#[must_use]
pub fn entry_with_types(entry: &str, types: &BTreeSet<String>) -> String {
    let takes_files = format!(" {FILES_OPTION} %U");
    let command = entry.lines().find_map(|line| line.strip_prefix("Exec=")).unwrap_or_default();
    let has_own_way = command.replace("%%", "").contains('%') && !command.ends_with(&takes_files);
    let starts_app = command.split('"').next().is_some_and(|before_program| before_program.contains("launch"));
    if has_own_way || !starts_app {
        return entry.to_owned();
    }
    let mut out = String::new();
    for line in entry.lines().filter(|line| !line.starts_with("MimeType=")) {
        out.push_str(line);
        if line.starts_with("Exec=") {
            if !line.ends_with(&takes_files) {
                out.push_str(&takes_files);
            }
            if !types.is_empty() {
                let types: Vec<&str> = types.iter().map(String::as_str).collect();
                let _ = write!(out, "\nMimeType={};", types.join(";"));
            }
        }
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An app's folder with these keys in its registry and these programs on its drive.
    fn prefix(user: &str, system: &str, programs: &[&str]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("folder");
        let pfx = dir.path().join("pfx");
        for program in programs {
            let program = pfx.join("drive_c").join(program);
            fs::create_dir_all(program.parent().expect("folder")).expect("folders");
            fs::write(program, "MZ").expect("program");
        }
        fs::write(pfx.join("user.reg"), registry_text(user)).expect("user.reg");
        fs::write(pfx.join("system.reg"), registry_text(system)).expect("system.reg");
        dir
    }

    /// `[key]` and `name=text` lines as Wine writes them.
    fn registry_text(plain: &str) -> String {
        let mut out = "WINE REGISTRY Version 2\n".to_owned();
        for line in plain.lines().map(str::trim) {
            let quoted = |text: &str| format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""));
            if let Some(key) = line.strip_prefix('[').and_then(|line| line.strip_suffix(']')) {
                let _ = writeln!(out, "\n[{}] 1798620192\n#time=1dd9839ce21e920", key.replace('\\', "\\\\"));
            } else if let Some((name, text)) = line.split_once('=') {
                let name = if name.is_empty() { "@".to_owned() } else { quoted(name) };
                let _ = writeln!(out, "{name}={}", quoted(text));
            }
        }
        out
    }

    fn opener(name: &str, command: &str) -> Opener {
        Opener { name: name.to_owned(), command: command.to_owned() }
    }

    #[test]
    fn an_app_opens_what_it_registered() {
        let user = r#"
            [Software\RegisteredApplications]
            SumatraPDF=SOFTWARE\SumatraPDF\Capabilities
            [Software\SumatraPDF\Capabilities\FileAssociations]
            .PDF=SumatraPDF
            .cbz=Gone
            [Software\SumatraPDF\Capabilities\UrlAssociations]
            sumatra=SumatraPDF
            file=SumatraPDF
            [Software\Classes\SumatraPDF]
            =PDF Document
            [Software\Classes\SumatraPDF\shell\open\command]
            ="%LocalAppData%\SumatraPDF\SumatraPDF.exe" "%1"
            [Software\Classes\Gone\shell\open\command]
            ="C:\gone.exe" "%1"
        "#;
        let system = r#"
            [Software\Classes\.pdf]
            =pdffile
            [Software\Classes\pdffile\shell\open\command]
            ="C:\windows\system32\winebrowser.exe" "%1"
            [Software\Classes\http]
            URL Protocol=
            [Software\Classes\http\shell\open\command]
            ="C:\windows\system32\winebrowser.exe" "%1"
        "#;
        let program = format!("users/{}/AppData/Local/SumatraPDF/SumatraPDF.exe", std::env::var("USER").unwrap());
        let dir = prefix(user, system, &[&program, "windows/system32/winebrowser.exe"]);
        let command = format!("\"C:\\{}\" \"%1\"", program.replace('/', "\\"));
        let found = registered(dir.path(), Path::new("/none"));
        assert_eq!(found.files, BTreeMap::from([("pdf".to_owned(), opener("PDF Document", &command))]));
        assert_eq!(found.links.keys().collect::<Vec<_>>(), ["sumatra"], "{found:?}");
    }

    #[test]
    fn all_ways_to_register_a_type_count() {
        let system = r#"
            [Software\Wow6432Node\RegisteredApplications]
            Old=Software\Old\Capabilities
            [Software\Wow6432Node\Old\Capabilities\FileAssociations]
            .one=App.Named
            [Software\Classes\App.Named]
            =@C:\app\app.dll,-3
            FriendlyTypeName=Named by the app
            [Software\Classes\App.Named\shell]
            =play, open
            [Software\Classes\App.Named\shell\open\command]
            =C:\App Folder\app.exe /open %1
            [Software\Classes\App.Named\shell\play\command]
            =C:\App Folder\app.exe /play %1
            [Software\Classes\.two]
            =App.Newest
            [Software\Classes\App.Newest\CurVer]
            =App.Named
            [Software\Classes\.three\OpenWithProgids]
            App.Named=
            [Software\Classes\.four\OpenWithList\app.exe]
            [Software\Microsoft\Windows\CurrentVersion\App Paths\app.exe]
            =C:\App Folder\app.exe
            [Software\Classes\Applications\app.exe\SupportedTypes]
            .five=
            47566064=
            [Software\Classes\.six]
            =App.Prints
            [Software\Classes\App.Prints\shell\print\command]
            =C:\App Folder\app.exe /p %1
            [Software\Classes\app-link]
            =URL:App
            URL Protocol=
            [Software\Classes\app-link\shell\open\command]
            ="Z:\bin\sh" --link=%1
            [Software\Classes\.seven]
            =Outside
            [Software\Classes\Outside\shell\open\command]
            ="Z:\bin\ls" %1
        "#;
        let dir = prefix("", system, &["App Folder/app.exe"]);
        fs::create_dir_all(dir.path().join("pfx/dosdevices")).expect("folder");
        std::os::unix::fs::symlink("/", dir.path().join("pfx/dosdevices/z:")).expect("link");
        let found = registered(dir.path(), Path::new("/bin/sh"));
        let play = opener("Named by the app", r"C:\App Folder\app.exe /play %1");
        let by_path = opener("", r#""C:\App Folder\app.exe" "%1""#);
        assert_eq!(found.files.get("one"), Some(&play));
        assert_eq!(found.files.get("two").map(|opener| &opener.command), Some(&play.command));
        assert_eq!(found.files.get("three"), Some(&play));
        assert_eq!(found.files.get("four"), Some(&by_path));
        assert_eq!(found.files.get("five"), Some(&by_path));
        assert_eq!(found.files.len(), 5, "{found:?}");
        assert_eq!(
            found.links,
            BTreeMap::from([("app-link".to_owned(), opener("URL:App", r#""Z:\bin\sh" --link=%1"#),)])
        );
    }

    #[test]
    fn a_command_gets_the_file_where_the_app_wants_it() {
        let file = r"C:\users\me\Documents\My file.vlt";
        let check = |command: &str, program: &str, arguments: &[&str]| {
            let (found, given) = command_for(command, file);
            assert_eq!(
                (found.as_str(), given.iter().map(String::as_str).collect::<Vec<_>>()),
                (program, arguments.to_vec())
            );
        };
        check(r#""C:\A b\vlc.exe" --started-from-file "%1""#, r"C:\A b\vlc.exe", &["--started-from-file", file]);
        check(r"C:\A b\a.exe /o %1 %*", r"C:\A b\a.exe", &["/o", file]);
        check(r"C:\a.exe.d\b.exe", r"C:\a.exe.d\b.exe", &[file]);
        check(
            r#"C:\a.exe "/f:%L" 100%% "" "%W""#,
            r"C:\a.exe",
            &[&format!("/f:{file}"), "100%", "", r"C:\users\me\Documents"],
        );
        assert_eq!(split_arguments(r#"a\b "c \"d\" e\\" f\"#), [r"a\b", r#"c "d" e\"#, r"f\"]);
    }

    #[test]
    fn a_file_has_the_path_that_the_app_shows() {
        let dir = prefix("", "", &["Program Files/a.exe"]);
        let home = dir.path().join("home");
        let pfx = dir.path().join("pfx");
        let link = |at: PathBuf, to: &Path| {
            fs::create_dir_all(at.parent().expect("folder")).expect("folders");
            std::os::unix::fs::symlink(to, at).expect("link");
        };
        link(pfx.join("drive_c/users/me/Documents"), &home.join("Documents"));
        link(pfx.join("dosdevices/c:"), Path::new("../drive_c"));
        link(pfx.join("dosdevices/e:"), Path::new("/run/media/me/STICK"));
        link(pfx.join("dosdevices/e::"), Path::new("/dev/sdb1"));
        link(pfx.join("dosdevices/f:"), Path::new("../../home/Music"));
        link(pfx.join("dosdevices/z:"), Path::new("/"));
        let shown = |path: &Path| windows_path(dir.path(), path);
        assert_eq!(shown(&home.join("Documents/a b/ü.txt")), r"C:\users\me\Documents\a b\ü.txt");
        assert_eq!(shown(&pfx.join("drive_c/Program Files/a.exe")), r"C:\Program Files\a.exe");
        assert_eq!(shown(Path::new("/run/media/me/STICK/x.txt")), r"E:\x.txt");
        assert_eq!(shown(Path::new("/run/media/me/STICK2/x.txt")), r"Z:\run\media\me\STICK2\x.txt");
        assert_eq!(shown(&home.join("Music/a.ogg")), r"F:\a.ogg", "a link can be relative");

        let host = |windows: &str| host_path(dir.path(), windows);
        assert_eq!(host(r"c:\program files\A.EXE"), Some(pfx.join("drive_c/Program Files/a.exe")));
        assert_eq!(host(r"F:\a\..\b.ogg"), Some(home.join("Music/b.ogg")));
        assert_eq!(
            host(r"E:\..\..\x.txt"),
            Some(PathBuf::from("/run/media/me/STICK/x.txt")),
            "a drive ends at its root"
        );
        assert_eq!(host(r"E:\\x.txt"), Some(PathBuf::from("/run/media/me/STICK/x.txt")));
        assert_eq!(host(r"..\e:\x.txt"), None, "not a drive");
        assert_eq!(host(r"G:\x.txt"), None, "no such drive");
    }

    #[test]
    fn types_have_the_systems_mime_types_or_get_their_own() {
        let dir = tempfile::tempdir().expect("folder");
        fs::create_dir_all(dir.path().join("mime")).expect("folder");
        let globs = "# comment\n50:application/pdf:*.pdf\n50:text/x-c++src:*.C:cs\n50:text/x-csrc:*.c:cs\n\
            50:audio/ogg:*.ogg\n40:video/ogg:*.ogg\n50:text/x-makefile:makefile\n50:application/x-ext-skp:*.skp\n";
        fs::write(dir.path().join("mime/globs2"), globs).expect("globs");
        let types = MimeTypes::read(&[dir.path().join("none"), dir.path().to_owned()]);
        assert_eq!(types.of("pdf"), ["application/pdf"]);
        assert_eq!(types.of("c"), ["text/x-csrc"]);
        assert_eq!(types.of("ogg"), ["audio/ogg", "video/ogg"]);
        assert_eq!(types.of("skp"), ["application/x-ext-skp"], "its own type, also when it is in the data already");
        let opens = |name: &str| opener(name, r"C:\a.exe");
        let files = BTreeMap::from([("skp".to_owned(), opens("A <Model>")), ("xyz".to_owned(), opens(""))]);
        let app = Registered { files: files.clone(), ..Registered::default() };
        let package = mime_package(&app, &types, "neodesk-win-a").expect("two types");
        assert!(package.contains("<mime-type type=\"application/x-ext-skp\">\n    <comment>A &lt;Model&gt;</comment>"));
        assert!(package.contains("<comment>XYZ file</comment>") && package.contains("<glob pattern=\"*.xyz\"/>"));
        let known = Registered { files: BTreeMap::from([("pdf".to_owned(), opens(""))]), ..Registered::default() };
        assert_eq!(mime_package(&known, &types, "a"), None);
    }

    #[test]
    fn a_menu_entry_takes_files_and_says_which() {
        let types = BTreeSet::from(["application/pdf".to_owned(), link_type("app")]);
        let entry = "[Desktop Entry]\nName=A\nExec=neodesk compat launch a\nMimeType=old/type;\nIcon=a\n";
        let made = entry_with_types(entry, &types);
        assert_eq!(
            made,
            "[Desktop Entry]\nName=A\nExec=neodesk compat launch a --files %U\n\
            MimeType=application/pdf;x-scheme-handler/app;\nIcon=a\n"
        );
        assert_eq!(entry_with_types(&made, &types), made);
        assert!(!entry_with_types(&made, &BTreeSet::new()).contains("MimeType"), "it no longer opens any");
        let office = "[Desktop Entry]\nExec=neodesk-compat --launch-in o \"W.EXE\" %f\nMimeType=application/msword;\n";
        assert_eq!(entry_with_types(office, &types), office);
        let installer = "[Desktop Entry]\nExec=neodesk-compat \"/a/launch.exe\"\n";
        assert_eq!(entry_with_types(installer, &types), installer, "it takes one file, the program");
    }
}
