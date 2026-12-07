// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Off-thread PDF page inspection and high-DPI rasterization for `neodesk-view`.
//!
//! Renders individual pages on demand via `pdftoppm` piped directly to stdout (zero temp files, bounded memory)
//! so `neodesk-view` works as a unified macOS Preview-style image + PDF viewer and markup tool.

use std::path::Path;
use std::process::Command;

use gdk_pixbuf::Pixbuf;
use gdk_pixbuf::prelude::*;

/// Crisp high-DPI render resolution for PDF pages.
pub const RENDER_DPI: u32 = 160;

/// Whether `path` has a `.pdf` extension (case-insensitive).
#[must_use]
pub fn is_pdf(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
}

/// Parse `Pages: N` from `pdfinfo` stdout.
#[must_use]
pub fn parse_pdfinfo_pages(output: &str) -> Option<usize> {
    for line in output.lines() {
        if let Some(rest) = line.strip_prefix("Pages:")
            && let Ok(count) = rest.trim().parse::<usize>()
            && count > 0
        {
            return Some(count);
        }
    }
    None
}

/// Lightweight fallback page counter scanning `/Type /Page` markers when `pdfinfo` is unavailable.
#[must_use]
pub fn count_pdf_pages_fallback(bytes: &[u8]) -> usize {
    let text = String::from_utf8_lossy(bytes);
    let mut count = 0usize;
    let mut rest = text.as_ref();
    while let Some(pos) = rest.find("/Type") {
        let after = rest[pos + 5..].trim_start();
        if let Some(tail) = after.strip_prefix("/Page")
            && !tail.starts_with('s')
            && !tail.starts_with(|c: char| c.is_ascii_alphanumeric())
        {
            count += 1;
        }
        rest = &rest[pos + 5..];
    }
    count.max(1)
}

/// Return the number of pages in `path` (always `>= 1` for a readable PDF).
///
/// # Errors
/// Returns a user-readable error if the file cannot be read or is not a valid PDF.
pub fn page_count(path: &Path) -> Result<usize, String> {
    let head = std::fs::read(path).map_err(|e| format!("cannot read PDF: {e}"))?;
    if !head.starts_with(b"%PDF-") {
        return Err("file does not start with %PDF- header".to_owned());
    }
    if let Ok(out) = Command::new("pdfinfo").arg("--").arg(path).output()
        && out.status.success()
        && let Some(pages) = parse_pdfinfo_pages(&String::from_utf8_lossy(&out.stdout))
    {
        return Ok(pages);
    }
    Ok(count_pdf_pages_fallback(&head))
}

/// Render 1-based `page` of `path` at `dpi` directly into a `gdk_pixbuf::Pixbuf`.
///
/// # Errors
/// Returns an error if `pdftoppm` is missing, exits non-zero, or emits invalid PNG bytes.
pub fn render_page(path: &Path, page: usize, dpi: u32) -> Result<Pixbuf, String> {
    let page_num = page.max(1).to_string();
    let dpi_str = dpi.clamp(72, 300).to_string();
    let out = Command::new("pdftoppm")
        .args(["-png", "-r", &dpi_str, "-f", &page_num, "-l", &page_num, "-singlefile"])
        .arg(path)
        .output()
        .map_err(|e| format!("PDF rendering requires poppler (pdftoppm): {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let msg = stderr.trim();
        return Err(if msg.is_empty() {
            format!("pdftoppm failed on page {page_num}")
        } else {
            format!("PDF render error: {msg}")
        });
    }
    if out.stdout.is_empty() {
        return Err(format!("pdftoppm produced empty output for page {page_num}"));
    }
    let loader = gdk_pixbuf::PixbufLoader::with_type("png").map_err(|e| format!("PNG loader error: {e}"))?;
    loader.write(&out.stdout).map_err(|e| format!("PNG decode error: {e}"))?;
    loader.close().map_err(|e| format!("PNG close error: {e}"))?;
    loader.pixbuf().ok_or_else(|| "decoded PDF page was empty".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_pdf_extensions_and_parses_pdfinfo_output() {
        assert!(is_pdf(Path::new("/tmp/report.pdf")));
        assert!(is_pdf(Path::new("/tmp/REPORT.PDF")));
        assert!(!is_pdf(Path::new("/tmp/photo.png")));

        let sample = "Title: Spec\nPages:          14\nEncrypted:      no\n";
        assert_eq!(parse_pdfinfo_pages(sample), Some(14));
        assert_eq!(parse_pdfinfo_pages("Pages: 0\n"), None);
    }

    #[test]
    fn fallback_page_counter_ignores_pages_catalog_and_counts_leaf_pages() {
        let minimal_pdf = b"%PDF-1.4\n1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n\
            2 0 obj << /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >> endobj\n\
            3 0 obj << /Type /Page /Parent 2 0 R >> endobj\n\
            4 0 obj << /Type /Page /Parent 2 0 R >> endobj\n%%EOF\n";
        assert_eq!(count_pdf_pages_fallback(minimal_pdf), 2);
    }
}
