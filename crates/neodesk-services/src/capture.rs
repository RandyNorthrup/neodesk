//! Window pictures from grim (`grim -T <stableId>`, which also works on hidden workspaces), as the thumbnails and
//! the window switcher take them (`neodesk.bar.thumbnails`).

use std::io::Read;
use std::process::{Command, Stdio};
use std::time::Duration;

use gtk::gdk_pixbuf::{Colorspace, Pixbuf};
use wait_timeout::ChildExt;

const GRIM: &str = "grim";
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
    if stable_id.is_empty() {
        return None;
    }
    let Ok(mut child) = Command::new(GRIM)
        .args(["-T", stable_id, "-t", "ppm", "-"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        crate::log::warn("grim could not be started; window thumbnails need grim 1.5 or later");
        return None;
    };
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = stdout.read_to_end(&mut out);
        out
    });
    let Ok(Some(status)) = child.wait_timeout(GRIM_TIMEOUT) else {
        let _ = child.kill();
        let _ = child.wait();
        let _ = reader.join();
        return None;
    };
    let out = reader.join().ok()?;
    (status.success() && !out.is_empty()).then(|| glib::Bytes::from_owned(out))
}
