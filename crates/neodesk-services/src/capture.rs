//! Window pictures from grim (`grim -T <stableId>`, which also works on hidden workspaces), as the thumbnails and
//! the window switcher take them (`neodesk.bar.thumbnails`).

use std::fs::File;
use std::os::unix::fs::FileExt;
use std::process::{Command, Stdio};
use std::time::Duration;

use gtk::gdk_pixbuf::{Colorspace, Pixbuf};
use nix::sys::memfd::{MFdFlags, memfd_create};
use wait_timeout::ChildExt;

const GRIM: &str = "grim";
/// The in-memory file a capture is written to (its name shows only in /proc).
const CAPTURE_FILE: &str = "neodesk-capture";
/// A capture that never comes back must not block the rest.
pub const GRIM_TIMEOUT: Duration = Duration::from_secs(3);
const BITS_PER_SAMPLE: i32 = 8;
const PPM_HEADER_FIELDS: usize = 4;

/// A grim capture (binary PPM: a short header, then raw RGB) as a pixbuf sharing the pixels, or None.
///
/// No decoder runs: the pixels after the header are the picture.
#[must_use]
pub fn decode_ppm(raw: &glib::Bytes) -> Option<Pixbuf> {
    let bytes: &[u8] = raw;
    let mut fields: Vec<&[u8]> = Vec::new();
    let mut offset = 0;
    while fields.len() < PPM_HEADER_FIELDS {
        while offset < bytes.len() && bytes[offset].is_ascii_whitespace() {
            offset += 1;
        }
        if bytes.get(offset) == Some(&b'#') {
            // a comment runs to the end of its line
            offset = bytes[offset..].iter().position(|b| *b == b'\n').map_or(bytes.len(), |p| offset + p + 1);
            continue;
        }
        let end = bytes[offset..].iter().position(u8::is_ascii_whitespace).map_or(bytes.len(), |p| offset + p);
        if end == offset {
            return None;
        }
        fields.push(&bytes[offset..end]);
        offset = end;
    }
    offset += 1; // the single whitespace byte that ends the header
    let digits = |field: &[u8]| -> Option<i32> {
        (!field.is_empty() && field.iter().all(u8::is_ascii_digit))
            .then(|| std::str::from_utf8(field).ok()?.parse().ok())
            .flatten()
    };
    if fields[0] != b"P6" || fields[3] != b"255" {
        return None;
    }
    let (width, height) = (digits(fields[1])?, digits(fields[2])?);
    let size = usize::try_from(width).ok()? * usize::try_from(height).ok()? * 3;
    if width <= 0 || height <= 0 || offset + size > bytes.len() {
        return None;
    }
    let pixels = glib::Bytes::from_bytes(raw, offset..offset + size);
    Some(Pixbuf::from_bytes(&pixels, Colorspace::Rgb, false, BITS_PER_SAMPLE, width, height, width * 3))
}

/// One window's pixels from grim as PPM, or None (no id, grim failed or did not finish within [`GRIM_TIMEOUT`]).
///
/// Blocking: call it off the main loop.
#[must_use]
pub fn capture_window(stable_id: &str) -> Option<glib::Bytes> {
    capture_with(GRIM, stable_id)
}

fn capture_with(grim: &str, stable_id: &str) -> Option<glib::Bytes> {
    if stable_id.is_empty() {
        return None;
    }
    // grim writes into a file in memory rather than a pipe: nothing has to read while it writes, and the picture is
    // read once, into one buffer of its size. Read from a pipe on a new thread each time, in pieces of growing size,
    // the pictures left their memory with each thread's allocator: 148 MB after ten switcher openings at the owner's
    // 2560 x 1600 (2026-11-22).
    let file = File::from(memfd_create(CAPTURE_FILE, MFdFlags::MFD_CLOEXEC).ok()?);
    let Ok(mut child) = Command::new(grim)
        .args(["-T", stable_id, "-t", "ppm", "-"])
        .stdin(Stdio::null())
        .stdout(Stdio::from(file.try_clone().ok()?))
        .stderr(Stdio::null())
        .spawn()
    else {
        crate::log::warn("grim could not be started; window thumbnails need grim 1.5 or later");
        return None;
    };
    let Ok(Some(status)) = child.wait_timeout(GRIM_TIMEOUT) else {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    };
    let size = usize::try_from(file.metadata().ok()?.len()).ok()?;
    if !status.success() || size == 0 {
        return None;
    }
    let mut out = vec![0; size];
    file.read_exact_at(&mut out, 0).ok()?;
    Some(glib::Bytes::from_owned(out))
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Mutex;

    use super::{capture_with, decode_ppm};

    /// Serializes tests that write and immediately execute a temp shell script (avoids Linux ETXTBSY across threads).
    static SCRIPT_LOCK: Mutex<()> = Mutex::new(());

    /// A grim that runs `body` (sh), in a scratch folder.
    fn grim(body: &str) -> (tempfile::TempDir, String) {
        let folder = tempfile::tempdir().unwrap_or_else(|err| unreachable!("a scratch folder: {err}"));
        let path = folder.path().join("grim");
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap_or_else(|err| unreachable!("{err}"));
        let executable = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(&path, executable).unwrap_or_else(|err| unreachable!("{err}"));
        let path = path.to_string_lossy().into_owned();
        (folder, path)
    }

    #[test]
    fn a_capture_is_what_grim_wrote_for_the_window_it_was_asked_for() {
        let _guard = SCRIPT_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        // larger than a pipe's buffer, and written while nothing reads it
        let (_folder, program) =
            grim("[ \"$2\" = id-1 ] || exit 3\nprintf 'P6\\n600 400\\n255\\n'; head -c 720000 /dev/zero | tr '\\0' A");
        let captured = capture_with(&program, "id-1").unwrap_or_else(|| unreachable!("grim wrote a picture"));
        assert_eq!(captured.len(), 15 + 720_000);
        assert!(captured.starts_with(b"P6\n600 400\n255\n"));
        assert!(captured[15..].iter().all(|b| *b == b'A'));
        let picture = decode_ppm(&captured).unwrap_or_else(|| unreachable!("a PPM"));
        assert_eq!((picture.width(), picture.height()), (600, 400));
        assert_eq!(capture_with(&program, "id-2"), None, "another window: this grim fails");
    }

    #[test]
    fn no_capture_when_grim_fails_writes_nothing_or_there_is_no_id() {
        let _guard = SCRIPT_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let (_failing, failing) = grim("printf 'P6\\n1 1\\n255\\nabc'; exit 1");
        assert_eq!(capture_with(&failing, "id-1"), None, "grim failed");
        let (_silent, silent) = grim("exit 0");
        assert_eq!(capture_with(&silent, "id-1"), None, "nothing written");
        assert_eq!(capture_with(&silent, ""), None, "no id");
        assert_eq!(capture_with("/nonexistent/grim", "id-1"), None, "no grim");
    }
}
