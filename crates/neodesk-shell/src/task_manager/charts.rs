// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Frosted-glass Cairo charts for the Task Manager Performance view.
//!
//! Draws smooth translucent area/line graphs (matching NeoDesk's current accent theme), mini sparkline thumbnails for
//! the left resource strip, and per-core CPU utilization bars.

use gtk::cairo;

/// Default Rose Gold accent RGB (`#d79aa3`) used when no custom theme colour is parsed.
pub const DEFAULT_ACCENT: (f64, f64, f64) = (0.84, 0.60, 0.64);
/// Secondary series tint (cool pearl/silver-rose for Write / Send lines).
pub const SECONDARY_ACCENT: (f64, f64, f64) = (0.72, 0.82, 0.90);

/// Parse a `#rrggbb` hex colour into normalized `(r, g, b)` floats (`0.0..=1.0`).
#[must_use]
pub fn parse_hex_rgb(hex: &str) -> Option<(f64, f64, f64)> {
    let raw = hex.trim().strip_prefix('#')?;
    if raw.len() != 6 || !raw.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let r = u8::from_str_radix(&raw[0..2], 16).ok()?;
    let g = u8::from_str_radix(&raw[2..4], 16).ok()?;
    let b = u8::from_str_radix(&raw[4..6], 16).ok()?;
    Some((f64::from(r) / 255.0, f64::from(g) / 255.0, f64::from(b) / 255.0))
}

/// Active theme accent colour for charts.
#[must_use]
pub fn theme_accent() -> (f64, f64, f64) {
    neodesk_services::theming::current()
        .and_then(|theme| parse_hex_rgb(&theme.accent_text.hex()).or_else(|| parse_hex_rgb(&theme.accent.hex())))
        .unwrap_or(DEFAULT_ACCENT)
}

/// Auto-scaled upper bound for throughput charts (Disk / Network) so lines stay readable even at low traffic.
#[must_use]
pub fn auto_scale_max(primary: &[f64], secondary: Option<&[f64]>, floor: f64) -> f64 {
    let mut peak = floor;
    for &v in primary {
        if v.is_finite() && v > peak {
            peak = v;
        }
    }
    if let Some(sec) = secondary {
        for &v in sec {
            if v.is_finite() && v > peak {
                peak = v;
            }
        }
    }
    peak * 1.15
}

fn trace_rounded_rect(cr: &cairo::Context, left: f64, top: f64, width: f64, height: f64, radius: f64) {
    let rad = radius.min(width / 2.0).min(height / 2.0);
    let pi = std::f64::consts::PI;
    cr.new_sub_path();
    cr.arc(left + width - rad, top + rad, rad, -pi / 2.0, 0.0);
    cr.arc(left + width - rad, top + height - rad, rad, 0.0, pi / 2.0);
    cr.arc(left + rad, top + height - rad, rad, pi / 2.0, pi);
    cr.arc(left + rad, top + rad, rad, pi, 1.5 * pi);
    cr.close_path();
}

#[allow(clippy::cast_precision_loss, clippy::too_many_arguments)]
fn draw_series(
    cr: &cairo::Context,
    samples: &[f64],
    left: f64,
    top: f64,
    width: f64,
    height: f64,
    max_value: f64,
    rgb: (f64, f64, f64),
    fill_alpha: f64,
    dashed: bool,
) {
    if samples.len() < 2 || max_value <= 0.0 {
        return;
    }
    let step = width / (samples.len() - 1) as f64;
    let point = |idx: usize, val: f64| {
        let clamped = (val / max_value).clamp(0.0, 1.0);
        (left + idx as f64 * step, top + height - clamped * height)
    };
    if fill_alpha > 0.0 {
        let (x0, y0) = point(0, samples[0]);
        cr.move_to(x0, top + height);
        cr.line_to(x0, y0);
        for (i, &val) in samples.iter().enumerate().skip(1) {
            let (px, py) = point(i, val);
            cr.line_to(px, py);
        }
        cr.line_to(left + width, top + height);
        cr.close_path();
        let grad = cairo::LinearGradient::new(0.0, top, 0.0, top + height);
        grad.add_color_stop_rgba(0.0, rgb.0, rgb.1, rgb.2, fill_alpha);
        grad.add_color_stop_rgba(1.0, rgb.0, rgb.1, rgb.2, 0.02);
        let _ = cr.set_source(&grad);
        let _ = cr.fill();
    }
    let (x0, y0) = point(0, samples[0]);
    cr.move_to(x0, y0);
    for (i, &val) in samples.iter().enumerate().skip(1) {
        let (px, py) = point(i, val);
        cr.line_to(px, py);
    }
    cr.set_source_rgba(rgb.0, rgb.1, rgb.2, 0.95);
    cr.set_line_width(if dashed { 1.5 } else { 2.0 });
    cr.set_line_join(cairo::LineJoin::Round);
    if dashed {
        cr.set_dash(&[5.0, 4.0], 0.0);
    } else {
        cr.set_dash(&[], 0.0);
    }
    let _ = cr.stroke();
    cr.set_dash(&[], 0.0);
}

/// Draw the primary Performance area/line chart with glass framing and grid lines.
pub fn draw_area_chart(
    cr: &cairo::Context,
    width: f64,
    height: f64,
    primary: &[f64],
    secondary: Option<&[f64]>,
    max_value: f64,
    accent: (f64, f64, f64),
) {
    if width <= 4.0 || height <= 4.0 {
        return;
    }
    let pad = 6.0;
    let (x, y, w, h) = (pad, pad, width - pad * 2.0, height - pad * 2.0);
    let _ = cr.save();
    trace_rounded_rect(cr, x, y, w, h, 10.0);
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.22);
    let _ = cr.fill_preserve();
    cr.clip();

    // Subtle 4x6 grid lines matching dark frosted glass.
    cr.set_source_rgba(accent.0, accent.1, accent.2, 0.12);
    cr.set_line_width(1.0);
    for row in 1..4 {
        let gy = y + h * f64::from(row) / 4.0;
        cr.move_to(x, gy);
        cr.line_to(x + w, gy);
    }
    for col in 1..6 {
        let gx = x + w * f64::from(col) / 6.0;
        cr.move_to(gx, y);
        cr.line_to(gx, y + h);
    }
    let _ = cr.stroke();

    if let Some(sec) = secondary {
        draw_series(cr, sec, x, y, w, h, max_value, SECONDARY_ACCENT, 0.14, true);
    }
    draw_series(cr, primary, x, y, w, h, max_value, accent, 0.30, false);
    let _ = cr.restore();

    trace_rounded_rect(cr, x, y, w, h, 10.0);
    cr.set_source_rgba(accent.0, accent.1, accent.2, 0.28);
    cr.set_line_width(1.0);
    let _ = cr.stroke();
}

/// Draw a compact sparkline thumbnail for the Performance left sidebar.
pub fn draw_mini_sparkline(
    cr: &cairo::Context,
    width: f64,
    height: f64,
    samples: &[f64],
    max_value: f64,
    accent: (f64, f64, f64),
) {
    if width <= 4.0 || height <= 4.0 {
        return;
    }
    let _ = cr.save();
    trace_rounded_rect(cr, 1.0, 1.0, width - 2.0, height - 2.0, 6.0);
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.24);
    let _ = cr.fill_preserve();
    cr.clip();
    draw_series(cr, samples, 2.0, 3.0, width - 4.0, height - 5.0, max_value, accent, 0.28, false);
    let _ = cr.restore();

    trace_rounded_rect(cr, 1.0, 1.0, width - 2.0, height - 2.0, 6.0);
    cr.set_source_rgba(accent.0, accent.1, accent.2, 0.28);
    cr.set_line_width(1.0);
    let _ = cr.stroke();
}

/// Draw per-core CPU utilization bars along the bottom of the CPU performance detail panel.
#[allow(clippy::cast_precision_loss)]
pub fn draw_core_bars(cr: &cairo::Context, width: f64, height: f64, cores: &[f64], accent: (f64, f64, f64)) {
    if cores.is_empty() || width <= 8.0 || height <= 8.0 {
        return;
    }
    let gap = 6.0;
    let total_gap = gap * (cores.len().saturating_sub(1)) as f64;
    let bar_w = ((width - 12.0 - total_gap) / cores.len() as f64).max(4.0);
    let max_h = height - 10.0;
    for (i, &pct) in cores.iter().enumerate() {
        let bx = 6.0 + i as f64 * (bar_w + gap);
        trace_rounded_rect(cr, bx, 5.0, bar_w, max_h, 4.0);
        cr.set_source_rgba(0.0, 0.0, 0.0, 0.22);
        let _ = cr.fill();

        let fill_h = (max_h * (pct / 100.0).clamp(0.0, 1.0)).max(2.0);
        trace_rounded_rect(cr, bx, 5.0 + max_h - fill_h, bar_w, fill_h, 4.0);
        cr.set_source_rgba(accent.0, accent.1, accent.2, 0.78);
        let _ = cr.fill();
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn hex_parser_and_auto_scale_and_cairo_drawing_succeed() {
        let rgb = parse_hex_rgb("#b76e79").unwrap();
        assert!((rgb.0 - 183.0 / 255.0).abs() < 1e-4);
        assert_eq!(parse_hex_rgb("bad"), None);
        assert_eq!(parse_hex_rgb("#12345"), None);

        let max = auto_scale_max(&[100.0, 200.0], Some(&[400.0]), 50.0);
        assert!((max - 460.0).abs() < 1e-6);
        assert!((auto_scale_max(&[0.0], None, 1024.0) - 1024.0 * 1.15).abs() < 1e-3);

        let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 320, 140).unwrap();
        let cr = cairo::Context::new(&surface).unwrap();
        draw_area_chart(&cr, 320.0, 140.0, &[10.0, 40.0, 75.0, 50.0], Some(&[5.0, 20.0, 30.0, 25.0]), 100.0, rgb);
        draw_mini_sparkline(&cr, 64.0, 32.0, &[0.0, 25.0, 50.0], 100.0, rgb);
        draw_core_bars(&cr, 320.0, 48.0, &[20.0, 85.0, 50.0, 10.0], rgb);
    }
}
