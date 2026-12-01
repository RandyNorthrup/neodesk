// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Thumbnailers (VIEW-12): the programs that make a thumbnail of a type of file, each described by a
//! `*.thumbnailer` file in the `thumbnailers/` folder of `$XDG_DATA_HOME` or a folder of `$XDG_DATA_DIRS`, as GNOME
//! reads them (gnome-desktop's `gnome-desktop-thumbnail.c`): a key file whose `[Thumbnailer Entry]` group has
//! `TryExec` (the program, which must be installed), `Exec` (the command, split as a shell would but never run by
//! one) and `MimeType` (the types it makes thumbnails of). A file in an earlier folder hides one of the same name in
//! a later folder. In the command `%i` is the file's path, `%u` its URI, `%o` the thumbnail to write, `%s` its
//! size and `%%` a percent sign; another code is dropped, and a command naming neither the file nor the output is
//! not taken.

use std::path::{Path, PathBuf};

/// The folder of thumbnailer files in a data folder.
pub const FOLDER: &str = "thumbnailers";
/// Their extension.
pub const EXTENSION: &str = "thumbnailer";
/// Their group.
const GROUP: &str = "Thumbnailer Entry";
const TRY_EXEC: &str = "TryExec";
const EXEC: &str = "Exec";
const MIME_TYPE: &str = "MimeType";

/// One thumbnailer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thumbnailer {
    /// The file it was read from.
    pub source: PathBuf,
    /// The program that must be installed for it to be used.
    pub try_exec: Option<String>,
    /// The command, split into its arguments, with its codes not yet expanded.
    pub exec: Vec<String>,
    /// The types it makes thumbnails of.
    pub mime_types: Vec<String>,
}

/// Why a thumbnailer file was not taken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileError {
    /// It is not a key file with the group.
    Unreadable(String),
    /// It has no `Exec`, or one that does not split into arguments.
    BadExec(String),
    /// It names no type.
    NoMimeType,
    /// Its command names not the file to thumbnail (`%i`, `%u`) or not the output (`%o`).
    MissingCode,
}

impl std::fmt::Display for FileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unreadable(why) => write!(f, "not a thumbnailer file: {why}"),
            Self::BadExec(why) => write!(f, "no command: {why}"),
            Self::NoMimeType => f.write_str("no MimeType"),
            Self::MissingCode => f.write_str("its command names no input (%i, %u) or no output (%o)"),
        }
    }
}

impl std::error::Error for FileError {}

/// The thumbnailer described by `text`, read from `source`.
///
/// # Errors
/// When `text` is not a thumbnailer file (see [`FileError`]).
pub fn parse(source: &Path, text: &str) -> Result<Thumbnailer, FileError> {
    let file = glib::KeyFile::new();
    file.load_from_data(text, glib::KeyFileFlags::NONE).map_err(|e| FileError::Unreadable(e.to_string()))?;
    if !file.has_group(GROUP) {
        return Err(FileError::Unreadable(format!("no [{GROUP}]")));
    }
    let exec = file.string(GROUP, EXEC).map_err(|e| FileError::BadExec(e.to_string()))?;
    let exec: Vec<String> = glib::shell_parse_argv(exec.as_str())
        .map_err(|e| FileError::BadExec(e.to_string()))?
        .into_iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let mime_types: Vec<String> = file
        .string_list(GROUP, MIME_TYPE)
        .map(|types| types.iter().map(ToString::to_string).filter(|t| !t.is_empty()).collect())
        .unwrap_or_default();
    if mime_types.is_empty() {
        return Err(FileError::NoMimeType);
    }
    let try_exec = file.string(GROUP, TRY_EXEC).ok().map(|t| t.to_string()).filter(|t| !t.is_empty());
    let thumbnailer = Thumbnailer { source: source.to_owned(), try_exec, exec, mime_types };
    // a command that could never be run is refused now, not each time
    expand(&thumbnailer.exec, &Inputs { path: "", uri: "", output: "", size: 0 })?;
    Ok(thumbnailer)
}

/// What a command's codes stand for.
#[derive(Debug, Clone, Copy)]
pub struct Inputs<'a> {
    /// `%i`: the file's path.
    pub path: &'a str,
    /// `%u`: the file's URI.
    pub uri: &'a str,
    /// `%o`: where the thumbnail is written.
    pub output: &'a str,
    /// `%s`: the thumbnail's size.
    pub size: u32,
}

/// The command `exec` with its codes expanded, one argument for each of `exec`'s (a path with spaces stays one
/// argument; nothing is split again or given to a shell).
///
/// # Errors
/// [`FileError::MissingCode`] when the command names no input or no output.
pub fn expand(exec: &[String], inputs: &Inputs<'_>) -> Result<Vec<String>, FileError> {
    let (mut input, mut output) = (false, false);
    let argv = exec
        .iter()
        .map(|arg| {
            let mut expanded = String::with_capacity(arg.len());
            let mut chars = arg.chars();
            while let Some(c) = chars.next() {
                if c != '%' {
                    expanded.push(c);
                    continue;
                }
                match chars.next() {
                    Some('i') => {
                        expanded.push_str(inputs.path);
                        input = true;
                    }
                    Some('u') => {
                        expanded.push_str(inputs.uri);
                        input = true;
                    }
                    Some('o') => {
                        expanded.push_str(inputs.output);
                        output = true;
                    }
                    Some('s') => expanded.push_str(&inputs.size.to_string()),
                    // a percent sign, also a lone one at the end
                    Some('%') | None => expanded.push('%'),
                    Some(_) => {} // an unknown code is dropped, as GNOME drops it
                }
            }
            expanded
        })
        .collect();
    if input && output { Ok(argv) } else { Err(FileError::MissingCode) }
}

/// The folders thumbnailer files are read from, first first: `data_home`'s, then each of `data_dirs`'s (once each).
#[must_use]
pub fn folders(data_home: &Path, data_dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = Vec::new();
    for dir in std::iter::once(data_home).chain(data_dirs.iter().map(PathBuf::as_path)) {
        let folder = dir.join(FOLDER);
        if !found.contains(&folder) {
            found.push(folder);
        }
    }
    found
}

/// The thumbnailers in `folders`, first first, whose program `installed` says is installed; a file hidden by one of
/// the same name in an earlier folder, or not a thumbnailer, is left out (its fault is given to `refused`).
pub fn load(
    folders: &[PathBuf],
    installed: impl Fn(&str) -> bool,
    mut refused: impl FnMut(&Path, &FileError),
) -> Vec<Thumbnailer> {
    let mut seen: Vec<std::ffi::OsString> = Vec::new();
    let mut found = Vec::new();
    for folder in folders {
        let Ok(entries) = std::fs::read_dir(folder) else { continue }; // a data folder without thumbnailers
        let mut files: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == EXTENSION))
            .collect();
        files.sort();
        for path in files {
            let Some(name) = path.file_name().map(std::ffi::OsStr::to_owned) else { continue };
            if seen.contains(&name) {
                continue;
            }
            seen.push(name);
            match std::fs::read_to_string(&path).map_err(|e| FileError::Unreadable(e.to_string())) {
                Ok(text) => match parse(&path, &text) {
                    Ok(t) if t.try_exec.as_deref().is_none_or(&installed) => found.push(t),
                    Ok(_) => {} // its program is not installed
                    Err(e) => refused(&path, &e),
                },
                Err(e) => refused(&path, &e),
            }
        }
    }
    found
}

/// The thumbnailer for files of type `mime`: the first naming that type; else the first naming a type `mime` is a
/// kind of (`is_a(mime, other)`: shared-mime-info's parents, GIO's `content_type_is_a`).
#[must_use]
pub fn find<'a>(
    thumbnailers: &'a [Thumbnailer],
    mime: &str,
    is_a: impl Fn(&str, &str) -> bool,
) -> Option<&'a Thumbnailer> {
    thumbnailers
        .iter()
        .find(|t| t.mime_types.iter().any(|m| m == mime))
        .or_else(|| thumbnailers.iter().find(|t| t.mime_types.iter().any(|m| is_a(mime, m))))
}

#[cfg(test)]
mod tests {
    use super::*;

    const GLYCIN: &str = "[Thumbnailer Entry]\nTryExec=/usr/bin/glycin-thumbnailer\n\
Exec=/usr/bin/glycin-thumbnailer --input %u --output %o --size %s\nMimeType=image/png;image/jpeg;\n";

    fn inputs() -> Inputs<'static> {
        Inputs { path: "/tmp/in put.png", uri: "file:///tmp/in%20put.png", output: "/tmp/out/t.png", size: 256 }
    }

    #[test]
    fn a_thumbnailer_file_is_read_as_gnome_reads_it() {
        let t = parse(Path::new("/d/glycin.thumbnailer"), GLYCIN).expect("taken");
        assert_eq!(t.try_exec.as_deref(), Some("/usr/bin/glycin-thumbnailer"));
        assert_eq!(t.exec, ["/usr/bin/glycin-thumbnailer", "--input", "%u", "--output", "%o", "--size", "%s"]);
        assert_eq!(t.mime_types, ["image/png", "image/jpeg"]);
        // quoting as a shell's, but no shell: the quoted text is one argument, `$HOME` and `;` are only text
        let quoted = "[Thumbnailer Entry]\nExec=sh -c \"echo $HOME; id\" probe %i %o\nMimeType=text/plain\n";
        let t = parse(Path::new("/d/q.thumbnailer"), quoted).expect("taken");
        assert_eq!(t.exec, ["sh", "-c", "echo $HOME; id", "probe", "%i", "%o"]);
        assert_eq!(t.try_exec, None);
    }

    #[test]
    fn a_wrong_thumbnailer_file_is_refused() {
        let p = Path::new("/d/x.thumbnailer");
        assert!(matches!(parse(p, "not a key file"), Err(FileError::Unreadable(_))));
        assert!(matches!(parse(p, "[Desktop Entry]\nExec=a %i %o\nMimeType=a/b\n"), Err(FileError::Unreadable(_))));
        assert!(matches!(parse(p, "[Thumbnailer Entry]\nMimeType=a/b\n"), Err(FileError::BadExec(_))));
        assert!(matches!(parse(p, "[Thumbnailer Entry]\nExec=a \"%i %o\nMimeType=a/b\n"), Err(FileError::BadExec(_))));
        assert_eq!(parse(p, "[Thumbnailer Entry]\nExec=a %i %o\n"), Err(FileError::NoMimeType));
        assert_eq!(parse(p, "[Thumbnailer Entry]\nExec=a %i %o\nMimeType=;\n"), Err(FileError::NoMimeType));
        assert_eq!(parse(p, "[Thumbnailer Entry]\nExec=a %i\nMimeType=a/b\n"), Err(FileError::MissingCode));
        assert_eq!(parse(p, "[Thumbnailer Entry]\nExec=a %o %s\nMimeType=a/b\n"), Err(FileError::MissingCode));
    }

    #[test]
    fn the_codes_are_expanded_within_their_arguments() {
        let exec: Vec<String> =
            ["t", "--in=%i", "%u", "-o", "%o", "-s", "%s", "100%%", "%x", "end%"].map(str::to_owned).to_vec();
        assert_eq!(
            expand(&exec, &inputs()).expect("expanded"),
            [
                "t",
                "--in=/tmp/in put.png",
                "file:///tmp/in%20put.png",
                "-o",
                "/tmp/out/t.png",
                "-s",
                "256",
                "100%",
                "",
                "end%",
            ],
            "a path with a space stays one argument; %x is dropped; a lone % at the end stays"
        );
        let only_output: Vec<String> = ["t", "%o"].map(str::to_owned).to_vec();
        assert_eq!(expand(&only_output, &inputs()), Err(FileError::MissingCode));
    }

    #[test]
    fn the_type_or_a_parent_type_finds_the_thumbnailer() {
        let t = |name: &str, types: &[&str]| Thumbnailer {
            source: PathBuf::from(name),
            try_exec: None,
            exec: Vec::new(),
            mime_types: types.iter().map(|s| (*s).to_owned()).collect(),
        };
        let all = [t("a", &["text/plain"]), t("b", &["image/png", "image/svg+xml"]), t("c", &["image/png"])];
        let is_a = |mime: &str, parent: &str| mime == "text/x-csrc" && parent == "text/plain";
        assert_eq!(find(&all, "image/png", is_a).map(|t| t.source.clone()), Some("b".into()), "the first naming it");
        assert_eq!(find(&all, "text/x-csrc", is_a).map(|t| t.source.clone()), Some("a".into()), "through its parent");
        assert_eq!(find(&all, "video/mp4", is_a), None);
        // an exact match wins over an earlier parent match
        let both = [t("parent", &["text/plain"]), t("exact", &["text/x-csrc"])];
        assert_eq!(find(&both, "text/x-csrc", is_a).map(|t| t.source.clone()), Some("exact".into()));
    }

    #[test]
    fn earlier_folders_hide_later_ones_and_missing_programs_are_skipped() {
        let root = tempfile::tempdir().expect("a folder");
        let (home, system) = (root.path().join("home"), root.path().join("system"));
        let dirs = folders(&home, &[system.clone(), home.clone()]);
        assert_eq!(dirs, [home.join(FOLDER), system.join(FOLDER)], "each folder once, the home's first");
        for (dir, name, text) in [
            (&home, "img.thumbnailer", GLYCIN.replace("glycin-thumbnailer --input", "mine --input")),
            (&system, "img.thumbnailer", GLYCIN.to_owned()),
            (&system, "missing.thumbnailer", GLYCIN.replace("TryExec=/usr/bin/glycin-thumbnailer", "TryExec=nope")),
            (&system, "broken.thumbnailer", "[Thumbnailer Entry]\nExec=x\n".to_owned()),
            (&system, "other.txt", GLYCIN.to_owned()),
        ] {
            std::fs::create_dir_all(dir.join(FOLDER)).expect("a folder");
            std::fs::write(dir.join(FOLDER).join(name), text).expect("written");
        }
        let mut refused = Vec::new();
        let found = load(&dirs, |program| program != "nope", |path, _| refused.push(path.to_owned()));
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].source, home.join(FOLDER).join("img.thumbnailer"));
        assert_eq!(found[0].exec[0], "/usr/bin/mine");
        assert_eq!(refused, [system.join(FOLDER).join("broken.thumbnailer")]);
    }
}
