// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Where an item is: a GIO URI (`file:///home/me/a.txt`, `trash:///a.txt`, `sftp://host/x`). Local files are
//! copied by File Explorer itself; everything else goes through GIO (and `GVfs`). A plain local location is read and
//! made without a `GFile` (a paste of thousands of files asks each of its locations many times); what that cannot
//! read is asked of GIO, which answers the same.

use std::ffi::OsString;
use std::fmt;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use gio::prelude::*;

/// How a local path's URI starts.
const LOCAL: &str = "file:///";

/// Whether `path` is written the one way GIO writes it: absolute, with no empty, `.` or `..` part.
fn is_plain(path: &Path) -> bool {
    let bytes = path.as_os_str().as_bytes();
    let Some((b'/', parts)) = bytes.split_first() else { return false };
    bytes.len() == 1 || parts.split(|b| *b == b'/').all(|part| !matches!(part, b"" | b"." | b".."))
}

/// A file or folder, by its URI.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Location(pub String);

impl Location {
    /// The location of a local path (made absolute against nothing: give an absolute path).
    #[must_use]
    pub fn from_path(path: &Path) -> Self {
        if is_plain(path) {
            let bytes = path.as_os_str().as_bytes();
            if bytes.iter().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'.' | b'_' | b'~'))
                && let Ok(text) = std::str::from_utf8(bytes)
            {
                let mut uri = String::with_capacity(7 + text.len());
                uri.push_str("file://");
                uri.push_str(text);
                return Self(uri);
            }
            if let Ok(uri) = glib::filename_to_uri(path, None) {
                return Self(uri.to_string());
            }
        }
        Self(gio::File::for_path(path).uri().to_string())
    }

    /// The location a URI names (GIO's own parsing; a plain path is taken as a local path).
    #[must_use]
    pub fn from_uri(uri: &str) -> Self {
        if uri.starts_with('/') {
            return Self::from_path(Path::new(uri));
        }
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
        if let Some(path) = self.plain() {
            return Some(path);
        }
        if self.is_local() { self.file().path() } else { None }
    }

    /// Whether it is on a local filesystem (`file://`), which File Explorer copies itself.
    #[must_use]
    pub fn is_local(&self) -> bool {
        self.0.starts_with(LOCAL) || self.file().uri_scheme().is_some_and(|scheme| scheme == "file")
    }

    /// Its URI scheme ("file", "trash", "sftp" …).
    #[must_use]
    pub fn scheme(&self) -> String {
        self.file().uri_scheme().map_or_default(|s| s.to_string())
    }

    /// Its last part, as a name ("" for a root).
    #[must_use]
    pub fn name(&self) -> String {
        if let Some(escaped) = self.0.strip_prefix(LOCAL)
            && !escaped.is_empty()
            && !escaped.contains(['%', '?', '#'])
            && is_plain(Path::new(&self.0[7..]))
        {
            return escaped.rsplit_once('/').map_or(escaped, |(_, tail)| tail).to_owned();
        }
        if let Some(name) = self.plain().as_deref().and_then(Path::file_name) {
            return name.to_string_lossy().into_owned();
        }
        self.file().basename().map_or_default(|b| b.to_string_lossy().into_owned())
    }

    /// The folder it is in (None for a root).
    #[must_use]
    pub fn parent(&self) -> Option<Self> {
        if let Some(parent) = self.plain().as_deref().and_then(Path::parent) {
            return Some(Self::from_path(parent));
        }
        self.file().parent().map(|parent| Self(parent.uri().to_string()))
    }

    /// The item called `name` in this folder.
    #[must_use]
    pub fn child(&self, name: &str) -> Self {
        if self.0.starts_with(LOCAL)
            && !self.0.contains(['?', '#'])
            && is_plain(Path::new(&self.0[7..]))
            && !name.is_empty()
            && name != "."
            && name != ".."
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~'))
        {
            let mut uri = String::with_capacity(self.0.len() + 1 + name.len());
            uri.push_str(&self.0);
            if !uri.ends_with('/') {
                uri.push('/');
            }
            uri.push_str(name);
            return Self(uri);
        }
        if let Some(path) = self.plain()
            && !name.contains('/')
        {
            return Self::from_path(&path.join(name));
        }
        Self(self.file().child(name).uri().to_string())
    }

    /// Whether `self` is `other` or inside it.
    #[must_use]
    pub fn is_within(&self, other: &Self) -> bool {
        let (me, folder) = (self.file(), other.file());
        me.equal(&folder) || me.has_prefix(&folder)
    }

    /// Whether both are the same place.
    #[must_use]
    pub fn is_same(&self, other: &Self) -> bool {
        match (self.plain(), other.plain()) {
            (Some(a), Some(b)) => a == b,
            _ => self.file().equal(&other.file()),
        }
    }

    /// The path of a plain local location: an absolute path, its parts escaped as GIO escapes them.
    fn plain(&self) -> Option<PathBuf> {
        let escaped = self.0.strip_prefix(LOCAL)?;
        if escaped.contains(['?', '#']) {
            return None;
        }
        if !escaped.contains('%') {
            let path = PathBuf::from(&self.0[7..]);
            return is_plain(&path).then_some(path);
        }
        let mut bytes = Vec::with_capacity(escaped.len() + 1);
        bytes.push(b'/');
        let mut rest = escaped.bytes();
        while let Some(byte) = rest.next() {
            if byte != b'%' {
                bytes.push(byte);
                continue;
            }
            let digit = |b: Option<u8>| b.and_then(|b| char::from(b).to_digit(16)).and_then(|d| u8::try_from(d).ok());
            let value = digit(rest.next())? * 16 + digit(rest.next())?;
            if value == 0 || value == b'/' {
                return None; // no path has such a part
            }
            bytes.push(value);
        }
        let path = PathBuf::from(OsString::from_vec(bytes));
        is_plain(&path).then_some(path)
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
    fn plain_local_locations_are_exactly_what_gio_says() {
        let names: &[&[u8]] = &[
            b"/",
            b"/a",
            b"/home/me/a b.txt",
            b"/x/100%",
            b"/q?#&=+;,~!$'()*@:[]{}|\\^`\"<>",
            b"/caf\xc3\xa9",
            b"/not-utf8-\xff\xfe",
            b"/a//b",
            b"/a/./b",
            b"/a/../b",
            b"/a/",
            b"/tab\there",
            b"/new\nline",
        ];
        for name in names {
            let path = Path::new(std::ffi::OsStr::from_bytes(name));
            let gfile = gio::File::for_path(path);
            let here = Location::from_path(path);
            assert_eq!(here.0, gfile.uri().as_str(), "{path:?}");
            assert_eq!(here.path(), gfile.path(), "{path:?}");
            assert_eq!(here.name(), gfile.basename().unwrap().to_string_lossy(), "{path:?}");
            assert_eq!(here.parent().map(|p| p.0), gfile.parent().map(|p| p.uri().to_string()), "{path:?}");
            for child in ["x", "a b%", "..", ".", "deep/er", "é?#"] {
                assert_eq!(here.child(child).0, gfile.child(child).uri().as_str(), "{path:?} {child}");
            }
            assert!(here.is_same(&Location::from_path(path)) && here.is_local());
        }
        for uri in
            ["file:///a%2Fb", "file:///a%00", "file:///a%zz", "file://host/a", "file:///a?b", "file:///a#b", "file:a"]
        {
            let here = Location(uri.to_owned());
            assert_eq!(here.path(), gio::File::for_uri(uri).path().filter(|_| here.is_local()), "{uri}");
        }
    }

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
