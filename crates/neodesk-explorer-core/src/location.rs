// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Where an item is: a GIO URI (`file:///home/me/a.txt`, `trash:///a.txt`, `sftp://host/x`). Local files are
//! copied by File Explorer itself; everything else goes through GIO (and `GVfs`).

use std::fmt;
use std::path::{Path, PathBuf};

use gio::prelude::*;

/// A file or folder, by its URI.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Location(pub String);

impl Location {
    /// The location of a local path (made absolute against nothing: give an absolute path).
    #[must_use]
    pub fn from_path(path: &Path) -> Self {
        Self(gio::File::for_path(path).uri().to_string())
    }

    /// The location a URI names (GIO's own parsing; a plain path is taken as a local path).
    #[must_use]
    pub fn from_uri(uri: &str) -> Self {
        Self(gio::File::for_commandline_arg(uri).uri().to_string())
    }

    /// The GIO file.
    #[must_use]
    pub fn file(&self) -> gio::File {
        gio::File::for_uri(&self.0)
    }

    /// The local path, for a `file://` location.
    #[must_use]
    pub fn path(&self) -> Option<PathBuf> {
        if self.is_local() { self.file().path() } else { None }
    }

    /// Whether it is on a local filesystem (`file://`), which File Explorer copies itself.
    #[must_use]
    pub fn is_local(&self) -> bool {
        self.file().uri_scheme().is_some_and(|scheme| scheme == "file")
    }

    /// Its URI scheme ("file", "trash", "sftp" …).
    #[must_use]
    pub fn scheme(&self) -> String {
        self.file().uri_scheme().map(|s| s.to_string()).unwrap_or_default()
    }

    /// Its last part, as a name ("" for a root).
    #[must_use]
    pub fn name(&self) -> String {
        self.file().basename().map(|b| b.to_string_lossy().into_owned()).unwrap_or_default()
    }

    /// The folder it is in (None for a root).
    #[must_use]
    pub fn parent(&self) -> Option<Self> {
        self.file().parent().map(|parent| Self(parent.uri().to_string()))
    }

    /// The item called `name` in this folder.
    #[must_use]
    pub fn child(&self, name: &str) -> Self {
        Self(self.file().child(name).uri().to_string())
    }

    /// Whether `self` is `other` or inside it.
    #[must_use]
    pub fn is_within(&self, other: &Self) -> bool {
        let (me, folder) = (self.file(), other.file());
        me.equal(&folder) || me.has_prefix(&folder)
    }

    /// The URI.
    #[must_use]
    pub fn uri(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Location {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.path() {
            Some(path) => write!(f, "{}", path.display()),
            None => f.write_str(&self.0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_and_remote_locations() {
        let here = Location::from_path(Path::new("/tmp/a b.txt"));
        assert_eq!(here.uri(), "file:///tmp/a%20b.txt");
        assert!(here.is_local());
        assert_eq!(here.path(), Some(PathBuf::from("/tmp/a b.txt")));
        assert_eq!(here.name(), "a b.txt");
        assert_eq!(here.parent(), Some(Location::from_path(Path::new("/tmp"))));
        assert_eq!(here.to_string(), "/tmp/a b.txt");
        let trash = Location::from_uri("trash:///x.txt");
        assert!(!trash.is_local());
        assert_eq!(trash.path(), None);
        assert_eq!(trash.scheme(), "trash");
        assert!(Location::from_path(Path::new("/tmp/a/b")).is_within(&Location::from_path(Path::new("/tmp/a"))));
        assert!(!Location::from_path(Path::new("/tmp/ab")).is_within(&Location::from_path(Path::new("/tmp/a"))));
        assert_eq!(Location::from_uri("/tmp/x"), Location::from_path(Path::new("/tmp/x")));
    }
}
