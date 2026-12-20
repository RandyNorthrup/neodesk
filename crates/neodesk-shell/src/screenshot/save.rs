// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Where captures go and how they are written: `Screenshots` in the Pictures folder, named for the moment of the
//! key as macOS names them (`Screenshot 2026-11-23 at 10.57.40.png`), as PNG.

use std::io::{self, Write};
use std::path::{Path, PathBuf};

use gtk::gdk;
use gtk::prelude::*;

use super::pixels::{self, Pixels};

/// The folder in the Pictures folder captures are saved to.
pub const FOLDER: &str = "Screenshots";
/// A screenshot's name before its time.
pub const PICTURE_PREFIX: &str = "Screenshot";
/// A screen recording's name before its time.
pub const RECORDING_PREFIX: &str = "Screen Recording";
/// The picture's file type.
pub const PICTURE_EXTENSION: &str = "png";
/// The recording's file type.
pub const RECORDING_EXTENSION: &str = "mp4";
/// The clipboard's type for the picture.
pub const PNG_MIME: &str = "image/png";
/// The Pictures folder when the user has not named one (`XDG_PICTURES_DIR`).
const DEFAULT_PICTURES: &str = "Pictures";
/// How a name is told apart from one taken in the same second.
const MAX_TWINS: u32 = 1000;
/// Owner read and write; the folder is the user's own (captures may show private things).
const FILE_MODE: u32 = 0o600;
const FOLDER_MODE: u32 = 0o700;

/// `Screenshots` in the user's Pictures folder (`XDG_PICTURES_DIR`, else `~/Pictures`).
#[must_use]
pub fn folder(home: &Path) -> PathBuf {
    pictures(home, glib::user_special_dir(glib::UserDirectory::Pictures).as_deref()).join(FOLDER)
}

fn pictures(home: &Path, configured: Option<&Path>) -> PathBuf {
    // GLib gives the home folder itself when user-dirs.dirs says nothing; that is not a Pictures folder
    configured.filter(|p| p.is_absolute() && *p != home).map_or_else(|| home.join(DEFAULT_PICTURES), Path::to_path_buf)
}

/// The file name for a capture taken at `when`: `PREFIX YYYY-MM-DD at HH.MM.SS.EXT`.
#[must_use]
pub fn name_at(prefix: &str, when: &glib::DateTime, extension: &str) -> String {
    let stamp = when.format("%Y-%m-%d at %H.%M.%S").map_or_else(|_| String::new(), |s| s.to_string());
    format!("{prefix} {stamp}.{extension}")
}

/// The name of the `number`th of several pictures taken at one key (one per screen, as macOS names them):
/// `Screenshot 2026-11-23 at 10.57.40 (1).png`.
#[must_use]
pub fn numbered(name: &str, number: usize) -> String {
    let (stem, extension) = name.rsplit_once('.').unwrap_or((name, ""));
    format!("{stem} ({number}).{extension}")
}

/// `folder/name`, or `name (2)`, `name (3)`… when it is taken (two captures in one second).
///
/// # Errors
/// A thousand names in one second are taken.
pub fn free_path(folder: &Path, name: &str) -> io::Result<PathBuf> {
    let (stem, extension) = name.rsplit_once('.').unwrap_or((name, ""));
    for twin in 1..=MAX_TWINS {
        let candidate = if twin == 1 { name.to_owned() } else { format!("{stem} ({twin}).{extension}") };
        let path = folder.join(candidate);
        if !path.exists() {
            return Ok(path);
        }
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("too many captures named {name}")))
}

/// `image` as a PNG file's bytes (its transparent pixels transparent), by GTK's own PNG writer (in this process,
/// on any thread: textures are immutable).
///
/// # Errors
/// The picture is too large to be a texture.
pub fn png(image: Pixels) -> Result<glib::Bytes, String> {
    let (width, height) = (image.width, image.height);
    let int = |v: u32| i32::try_from(v).map_err(|_| format!("a {width}x{height} picture is too large"));
    let stride = usize::try_from(width).map_err(|err| err.to_string())? * pixels::BYTES;
    let texture = gdk::MemoryTexture::new(
        int(width)?,
        int(height)?,
        gdk::MemoryFormat::B8g8r8a8,
        &glib::Bytes::from_owned(image.data),
        stride,
    );
    Ok(texture.save_to_png_bytes())
}

/// Write `bytes` to `path` (new, owner-only), through a temporary file renamed into place, so the folder never shows
/// half a picture; the folder is made (owner-only) if missing.
///
/// # Errors
/// Any I/O error; the temporary file is removed.
pub fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    let parent = path.parent().ok_or_else(|| io::Error::other("a capture's path has no folder"))?;
    std::fs::DirBuilder::new().recursive(true).mode(FOLDER_MODE).create(parent)?;
    let name = path.file_name().map_or_default(|n| n.to_string_lossy().into_owned());
    let temporary = parent.join(format!(".{name}.part"));
    let written = (|| {
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).mode(FILE_MODE).open(&temporary)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        std::fs::rename(&temporary, path)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&temporary); // what was written of it is of no use
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_macos_names_for_the_moment_of_the_key() {
        let when = glib::DateTime::from_local(2026, 11, 23, 9, 5, 7.0).unwrap();
        assert_eq!(name_at(PICTURE_PREFIX, &when, PICTURE_EXTENSION), "Screenshot 2026-11-23 at 09.05.07.png");
        assert_eq!(
            name_at(RECORDING_PREFIX, &when, RECORDING_EXTENSION),
            "Screen Recording 2026-11-23 at 09.05.07.mp4"
        );
    }

    #[test]
    fn a_name_taken_in_the_same_second_gets_a_number() {
        let folder = tempfile::tempdir().unwrap();
        let name = "Screenshot 2026-11-23 at 09.05.07.png";
        assert_eq!(free_path(folder.path(), name).unwrap(), folder.path().join(name));
        std::fs::write(folder.path().join(name), b"x").unwrap();
        assert_eq!(
            free_path(folder.path(), name).unwrap(),
            folder.path().join("Screenshot 2026-11-23 at 09.05.07 (2).png")
        );
    }

    #[test]
    fn each_screen_of_one_key_is_numbered_from_one() {
        let name = "Screenshot 2026-11-23 at 09.05.07.png";
        assert_eq!(numbered(name, 1), "Screenshot 2026-11-23 at 09.05.07 (1).png");
        assert_eq!(numbered(name, 2), "Screenshot 2026-11-23 at 09.05.07 (2).png");
    }

    #[test]
    fn the_pictures_folder_is_the_users_or_pictures_in_home() {
        let home = Path::new("/home/u");
        assert_eq!(pictures(home, None), Path::new("/home/u/Pictures"));
        assert_eq!(pictures(home, Some(Path::new("/home/u"))), Path::new("/home/u/Pictures"), "GLib's fallback");
        assert_eq!(pictures(home, Some(Path::new("/data/Bilder"))), Path::new("/data/Bilder"));
        assert_eq!(pictures(home, Some(Path::new("relative"))), Path::new("/home/u/Pictures"));
    }

    #[test]
    fn a_picture_is_written_whole_as_png_with_its_transparency() {
        use std::os::unix::fs::PermissionsExt;
        let mut image = Pixels::transparent(2, 1);
        image.data[..4].copy_from_slice(&[10, 20, 30, 255]);
        let bytes = png(image).unwrap();
        assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("Screenshots").join("a.png");
        write_new(&path, &bytes).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), &bytes[..]);
        // read back by GDK's own PNG reader (in this process)
        let decoded = gdk::Texture::from_bytes(&glib::Bytes::from(&std::fs::read(&path).unwrap())).unwrap();
        let mut downloader = gdk::TextureDownloader::new(&decoded);
        downloader.set_format(gdk::MemoryFormat::B8g8r8a8);
        let (pixels, _) = downloader.download_bytes();
        assert_eq!(&pixels[..8], &[10, 20, 30, 255, 0, 0, 0, 0], "the first pixel as drawn, the second transparent");
        assert!(write_new(&path, &bytes).is_ok(), "replaced only through rename");
        let leftovers: Vec<_> = std::fs::read_dir(path.parent().unwrap()).unwrap().collect();
        assert_eq!(leftovers.len(), 1, "no temporary file is left");
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, FILE_MODE);
    }
}
