//! Where a dragged screen lands: touching another screen's edge, never overlapping one
//! (`neodesk.settings.arrangement`), and how the screens fit the drawing (`arrangement_view.fit`).

use super::controls::Screen;

/// Within this many logical pixels, edges line up.
pub const ALIGN_PX: i64 = 64;
/// Neighbouring screens share at least this much edge.
pub const SHARED_PX: i64 = 100;
/// The drawing's size.
pub const WIDTH_PX: i32 = 320;
/// The drawing's height.
pub const HEIGHT_PX: i32 = 180;
/// The drawing leaves room around the screens to drag into.
pub const ROOM: f64 = 1.4;

fn overlaps(a: &Screen, b: &Screen) -> bool {
    a.x < b.x + b.width && b.x < a.x + a.width && a.y < b.y + b.height && b.y < a.y + a.height
}

fn clamp(value: i64, low: i64, high: i64) -> i64 {
    low.max(high.min(value))
}

fn align(value: i64, targets: &[i64]) -> i64 {
    targets.iter().copied().find(|t| (value - t).abs() <= ALIGN_PX).unwrap_or(value)
}

/// The free spot touching another screen nearest to where `moving` was dropped (its top-left at x, y).
#[must_use]
pub fn snap(moving: &Screen, x: i64, y: i64, others: &[Screen]) -> (i64, i64) {
    if others.is_empty() {
        return (0, 0);
    }
    let mut candidates = Vec::with_capacity(others.len() * 4);
    for o in others {
        // Beside: the screens must share part of an edge, or the pointer cannot cross between them.
        let row = clamp(
            align(y, &[o.y, o.y + o.height - moving.height]),
            o.y - moving.height + SHARED_PX,
            o.y + o.height - SHARED_PX,
        );
        let column = clamp(
            align(x, &[o.x, o.x + o.width - moving.width]),
            o.x - moving.width + SHARED_PX,
            o.x + o.width - SHARED_PX,
        );
        candidates.extend([
            (o.x + o.width, row),
            (o.x - moving.width, row),
            (column, o.y + o.height),
            (column, o.y - moving.height),
        ]);
    }
    let free: Vec<(i64, i64)> = candidates
        .iter()
        .copied()
        .filter(|(cx, cy)| {
            let placed =
                Screen { name: moving.name.clone(), x: *cx, y: *cy, width: moving.width, height: moving.height };
            !others.iter().any(|o| overlaps(&placed, o))
        })
        .collect();
    let pool = if free.is_empty() { &candidates } else { &free };
    // Python's min() keeps the first of equal keys; the key ends with the point itself, so ties cannot remain.
    pool.iter().copied().min_by_key(|&(px, py)| ((px - x).pow(2) + (py - y).pow(2), px, py)).unwrap_or((0, 0))
}

/// How logical pixels map onto the drawing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fit {
    /// Drawing pixels per logical pixel.
    pub scale: f64,
    /// The logical x at the drawing's left edge.
    pub left: f64,
    /// The logical y at the drawing's top edge.
    pub top: f64,
}

impl Fit {
    /// A logical point on the drawing.
    #[must_use]
    pub fn to_view(&self, x: f64, y: f64) -> (f64, f64) {
        ((x - self.left) * self.scale, (y - self.top) * self.scale)
    }
}

/// Scale and origin that show every screen with room around them.
#[must_use]
#[allow(clippy::cast_precision_loss)] // logical pixels, far below 2^52
pub fn fit(screens: &[Screen]) -> Fit {
    let (Some(left), Some(top), Some(right), Some(bottom)) = (
        screens.iter().map(|s| s.x).min(),
        screens.iter().map(|s| s.y).min(),
        screens.iter().map(|s| s.x + s.width).max(),
        screens.iter().map(|s| s.y + s.height).max(),
    ) else {
        return Fit { scale: 1.0, left: 0.0, top: 0.0 };
    };
    let (width, height) = ((right - left) as f64, (bottom - top) as f64);
    let scale = (f64::from(WIDTH_PX) / (width * ROOM)).min(f64::from(HEIGHT_PX) / (height * ROOM));
    // centred both ways, whichever side limits the scale
    let (centre_x, centre_y) = (left as f64 + width / 2.0, top as f64 + height / 2.0);
    Fit {
        scale,
        left: centre_x - f64::from(WIDTH_PX) / (2.0 * scale),
        top: centre_y - f64::from(HEIGHT_PX) / (2.0 * scale),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(name: &str, x: i64, y: i64, width: i64, height: i64) -> Screen {
        Screen { name: name.to_owned(), x, y, width, height }
    }

    #[test]
    fn a_screen_dropped_on_another_lands_beside_it() {
        let panel = screen("eDP-1", 0, 0, 1280, 800);
        let moving = screen("HDMI-A-1", 0, 0, 1920, 1080);
        assert_eq!(snap(&moving, 600, 100, std::slice::from_ref(&panel)), (1280, 100)); // 100 px down is past the alignment pull
        assert_eq!(snap(&moving, 600, 40, &[panel]), (1280, 0)); // within 64 px: the top edges line up
    }

    #[test]
    fn alone_it_goes_to_the_origin() {
        assert_eq!(snap(&screen("a", 500, 500, 100, 100), 500, 500, &[]), (0, 0));
    }

    #[test]
    fn nothing_to_fit_is_drawn_at_scale_one() {
        assert_eq!(fit(&[]), Fit { scale: 1.0, left: 0.0, top: 0.0 });
    }
}
