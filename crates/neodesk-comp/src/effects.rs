// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Compositor visual theming, frosted-glass parameters, and zero-idle-CPU cubic ease-out animations.
//!
//! Reads `~/.config/neodesk/config.toml` (`neodesk_core::config::Config`) so `neodesk-comp`'s backdrop tint,
//! frosted-glass blur radius, corner radius, and motion preference stay synchronized with NeoDesk Settings
//! without any Hyprland config glue.

use std::time::{Duration, Instant};

use neodesk_core::config::{self, Config};
use neodesk_core::paths;
use neodesk_core::theme::model::{self, Rgb};
use smithay::utils::{Logical, Point, Rectangle, Size};

/// Workspace slide transition duration when `animations = "full"`.
pub const WORKSPACE_TRANSITION_MS: u64 = 180;
/// Window fade/open transition duration when `animations = "full"`.
pub const WINDOW_TRANSITION_MS: u64 = 140;
/// Smooth window resize / shape-change / menubar-relayout morph duration (`H190`).
/// Matches `neodesk-bar` slide-out menu bar `SLIDE_DURATION_MS` (`180 ms`) for exact lockstep motion.
pub const WINDOW_RESIZE_TRANSITION_MS: u64 = 180;
/// Duration of the GPU cross-dissolve once the client commits its newly sized buffer (`H190`).
pub const WINDOW_CROSSFADE_MS: u64 = 110;
/// Fallback dark Slate backdrop when config cannot be read (`#0b0e12`).
const DEFAULT_BACKDROP: [f32; 4] = [0.043, 0.055, 0.071, 1.0];

/// Motion tier matching `config.toml` `[appearance] animations`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MotionMode {
    /// Smooth 180 ms workspace slides and 140 ms window fades.
    Full,
    /// Instantaneous transitions with reduced visual motion.
    Reduced,
    /// Zero compositor animations.
    Off,
}

impl MotionMode {
    /// Parse `appearance.animations` string (`"full"`, `"reduced"`, `"off"`).
    #[must_use]
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "reduced" => Self::Reduced,
            "off" => Self::Off,
            _ => Self::Full,
        }
    }

    /// Whether animated transitions should run.
    #[must_use]
    pub const fn enabled(self) -> bool {
        matches!(self, Self::Full)
    }
}

/// Active workspace transition state (slides smoothly on workspace switch, idle at rest).
#[derive(Debug, Clone, Copy)]
struct WorkspaceSlide {
    started: Instant,
    duration: Duration,
    direction: f32,
}

/// Active smooth window geometry morph + snapshot cross-dissolve state (`H190`).
///
/// Interpolates a window's visual rectangle (content, rounded corners, border, and focus glow)
/// smoothly along a cubic ease-out curve from `from` to `to` while cross-dissolving from a
/// pre-resize GPU snapshot into the client's newly committed buffer once it arrives.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WindowTransition {
    /// Starting visual rectangle in global logical coordinates (captured C0-continuously).
    pub from: Rectangle<f64, Logical>,
    /// Target visual rectangle in global logical coordinates.
    pub to: Rectangle<f64, Logical>,
    /// Start timestamp of this transition.
    pub started: Instant,
    /// Total duration of the geometry morph.
    pub duration: Duration,
    /// Monotonic generation token so `RenderCaches` knows when to capture/replace a pre-resize snapshot.
    pub generation: u64,
    /// Timestamp when the client committed a buffer matching `to.size`, starting the smooth cross-dissolve.
    pub new_buffer_at: Option<Instant>,
}

impl WindowTransition {
    /// Start a new smooth geometry transition from `from` to `to`.
    #[must_use]
    pub fn start(from: Rectangle<f64, Logical>, to: Rectangle<f64, Logical>, generation: u64, now: Instant) -> Self {
        let pure_move = (from.size.w - to.size.w).abs() < 0.5 && (from.size.h - to.size.h).abs() < 0.5;
        Self {
            from,
            to,
            started: now,
            duration: Duration::from_millis(WINDOW_RESIZE_TRANSITION_MS),
            generation,
            new_buffer_at: pure_move.then_some(now),
        }
    }

    /// Whether this transition is pure translation (same width and height, no resize snapshot needed).
    #[must_use]
    pub fn is_pure_move(&self) -> bool {
        (self.from.size.w - self.to.size.w).abs() < 0.5 && (self.from.size.h - self.to.size.h).abs() < 0.5
    }

    /// Whether the geometry morph still has remaining frames at `now`.
    #[must_use]
    pub fn is_active(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.started) < self.duration
    }

    /// Rounded target logical size (`to.size`).
    #[must_use]
    #[allow(clippy::cast_possible_truncation)] // logical window dimensions fit in i32
    pub fn to_size_i32(&self) -> Size<i32, Logical> {
        Size::from(((self.to.size.w.round() as i32).max(1), (self.to.size.h.round() as i32).max(1)))
    }

    /// Cubic ease-out interpolated rectangle in logical `f64` coordinates at `now`.
    #[must_use]
    pub fn current_rect(&self, now: Instant) -> Rectangle<f64, Logical> {
        let elapsed = now.saturating_duration_since(self.started);
        if elapsed >= self.duration || self.duration.is_zero() {
            return self.to;
        }
        let t = (elapsed.as_secs_f32() / self.duration.as_secs_f32()).clamp(0.0, 1.0);
        let p = f64::from(cubic_out(t));
        let lerp = |a: f64, b: f64| a + (b - a) * p;
        Rectangle::new(
            Point::from((lerp(self.from.loc.x, self.to.loc.x), lerp(self.from.loc.y, self.to.loc.y))),
            Size::from((
                lerp(self.from.size.w, self.to.size.w).max(1.0),
                lerp(self.from.size.h, self.to.size.h).max(1.0),
            )),
        )
    }

    /// Cubic ease-out interpolated rectangle rounded to integer logical pixels at `now`.
    #[must_use]
    #[allow(clippy::cast_possible_truncation)] // logical screen coordinates fit in i32
    pub fn current_rect_i32(&self, now: Instant) -> Rectangle<i32, Logical> {
        let r = self.current_rect(now);
        Rectangle::new(
            Point::from((r.loc.x.round() as i32, r.loc.y.round() as i32)),
            Size::from(((r.size.w.round() as i32).max(1), (r.size.h.round() as i32).max(1))),
        )
    }

    /// Record that the client committed its newly sized buffer at `now`, initiating the smooth cross-dissolve.
    pub fn mark_new_buffer(&mut self, now: Instant) {
        if self.new_buffer_at.is_none() {
            self.new_buffer_at = Some(now);
        }
    }

    /// Smoothstep blend weight (`0.0` = pre-resize snapshot, `1.0` = newly committed buffer) at `now`.
    #[must_use]
    #[allow(clippy::cast_precision_loss)] // tiny millisecond constant
    pub fn crossfade_alpha(&self, now: Instant) -> f32 {
        if self.is_pure_move() || !self.is_active(now) {
            return 1.0;
        }
        let Some(at) = self.new_buffer_at else {
            return 0.0;
        };
        let elapsed = now.saturating_duration_since(at).as_secs_f32();
        let remaining_at_commit =
            self.duration.saturating_sub(at.saturating_duration_since(self.started)).as_secs_f32();
        let fade_secs = (WINDOW_CROSSFADE_MS as f32 / 1000.0).min(remaining_at_commit.max(0.055));
        let u = (elapsed / fade_secs).clamp(0.0, 1.0);
        u * u * (3.0 - 2.0 * u)
    }
}

/// Active theme-matched frosted-glass & animation controller for `neodesk-comp`.
#[derive(Debug, Clone)]
pub struct EffectsState {
    /// Theme-derived backdrop RGBA (`bg` token from the active NeoDesk theme).
    pub backdrop_rgba: [f32; 4],
    /// Theme-derived backdrop RGB bytes (`[r, g, b]` for software/screencopy fallback fills).
    pub backdrop_rgb8: [u8; 3],
    /// Theme accent RGBA (`accent` token for active borders & focus highlights).
    pub accent_rgba: [f32; 4],
    /// Theme light RGBA (`light` token: the far end of the focused window's border gradient).
    pub light_rgba: [f32; 4],
    /// Frosted-glass blur radius in logical pixels (`10..=48`).
    pub glass_blur_px: u32,
    /// Frosted-glass surface opacity (`0.88..=1.0`).
    pub glass_opacity: f64,
    /// Uniform rounded corner radius in logical pixels (`6..=36`).
    pub corner_radius_px: u32,
    /// User motion preference (`full`, `reduced`, `off`).
    pub motion: MotionMode,
    workspace_slide: Option<WorkspaceSlide>,
}

impl Default for EffectsState {
    fn default() -> Self {
        Self::from_config(&Config::default())
    }
}

impl EffectsState {
    /// Load active theme and appearance settings from `$XDG_CONFIG_HOME/neodesk/config.toml` (falling back to defaults).
    ///
    /// Strictly read-only: the compositor never materializes a default `config.toml` before user setup or tests write one.
    #[must_use]
    pub fn load_or_default() -> Self {
        let cfg = paths::resolve()
            .ok()
            .and_then(|dirs| {
                let path = dirs.config_file();
                std::fs::read_to_string(&path).ok().and_then(|text| config::parse(&text, &path).ok())
            })
            .unwrap_or_default();
        Self::from_config(&cfg)
    }

    /// Construct compositor visual parameters directly from a validated [`Config`].
    #[must_use]
    pub fn from_config(cfg: &Config) -> Self {
        let theme = model::builtin(&cfg.appearance.theme).or_else(|_| model::builtin("slate")).ok();
        let (backdrop_rgba, bg_bytes, accent_rgba, light_rgba) = theme
            .map_or((DEFAULT_BACKDROP, [11, 14, 18], [0.541, 0.616, 0.714, 1.0], [0.788, 0.827, 0.875, 1.0]), |t| {
                (rgb_to_rgba_f32(t.bg), [t.bg.r, t.bg.g, t.bg.b], rgb_to_rgba_f32(t.accent), rgb_to_rgba_f32(t.light))
            });
        Self {
            backdrop_rgba,
            backdrop_rgb8: bg_bytes,
            accent_rgba,
            light_rgba,
            glass_blur_px: u32::try_from(cfg.appearance.glass_blur).unwrap_or(22),
            glass_opacity: cfg.appearance.glass_opacity,
            corner_radius_px: u32::try_from(cfg.appearance.corner_radius).unwrap_or(24),
            motion: MotionMode::parse(&cfg.appearance.animations),
            workspace_slide: None,
        }
    }

    /// Trigger a smooth cubic ease-out workspace slide (`direction`: `+1.0` forward, `-1.0` backward).
    pub fn start_workspace_slide(&mut self, direction: f32) {
        if !self.motion.enabled() {
            self.workspace_slide = None;
            return;
        }
        self.workspace_slide = Some(WorkspaceSlide {
            started: Instant::now(),
            duration: Duration::from_millis(WORKSPACE_TRANSITION_MS),
            direction: if direction < 0.0 { -1.0 } else { 1.0 },
        });
    }

    /// Current horizontal offset fraction (`-1.0..=1.0`, `0.0` at rest) and whether another frame is needed.
    #[must_use]
    pub fn workspace_slide_offset(&mut self, now: Instant) -> (f32, bool) {
        let Some(slide) = self.workspace_slide else {
            return (0.0, false);
        };
        let elapsed = now.saturating_duration_since(slide.started);
        if elapsed >= slide.duration {
            self.workspace_slide = None;
            return (0.0, false);
        }
        let progress = elapsed.as_secs_f32() / slide.duration.as_secs_f32();
        let remaining = 1.0 - cubic_out(progress);
        (slide.direction * remaining, true)
    }

    /// Whether any compositor animation is currently active (returns `false` at rest for 0.0% idle CPU).
    #[must_use]
    pub fn has_active_animation(&self) -> bool {
        self.workspace_slide.is_some()
    }
}

/// Smooth cubic ease-out curve (`1 - (1 - t)^3`), clamped to `[0.0, 1.0]`.
#[must_use]
pub fn cubic_out(t: f32) -> f32 {
    let clamped = t.clamp(0.0, 1.0);
    let inv = 1.0 - clamped;
    1.0 - inv * inv * inv
}

fn rgb_to_rgba_f32(rgb: Rgb) -> [f32; 4] {
    [f32::from(rgb.r) / 255.0, f32::from(rgb.g) / 255.0, f32::from(rgb.b) / 255.0, 1.0]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cubic_out_starts_at_zero_and_settles_at_one() {
        assert!((cubic_out(0.0) - 0.0).abs() < f32::EPSILON);
        assert!(cubic_out(0.5) > 0.8);
        assert!((cubic_out(1.0) - 1.0).abs() < f32::EPSILON);
        assert!((cubic_out(2.0) - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn effects_state_derives_theme_colors_and_respects_reduced_motion() {
        let default_effects = EffectsState::from_config(&Config::default());
        assert_eq!(default_effects.backdrop_rgb8, [11, 14, 18], "default fresh-install theme must be Slate");
        assert!(default_effects.accent_rgba[2] > default_effects.accent_rgba[0], "Slate accent is cool blue-slate");

        let mut cfg = Config::default();
        cfg.appearance.theme = "sand".to_owned();
        cfg.appearance.animations = "off".to_owned();
        let mut effects = EffectsState::from_config(&cfg);
        assert_eq!(effects.backdrop_rgb8, [17, 14, 10]);
        assert!(effects.accent_rgba[0] > effects.accent_rgba[2], "Sand accent is warm gold");
        assert_eq!(effects.motion, MotionMode::Off);

        effects.start_workspace_slide(1.0);
        assert!(!effects.has_active_animation(), "animations=off must never schedule animation frames");

        cfg.appearance.animations = "full".to_owned();
        let mut animated = EffectsState::from_config(&cfg);
        animated.start_workspace_slide(1.0);
        assert!(animated.has_active_animation());
        let (offset, active) = animated.workspace_slide_offset(Instant::now() + Duration::from_secs(1));
        assert!(!active);
        assert!((offset - 0.0).abs() < f32::EPSILON);
    }

    #[test]
    fn window_transition_interpolates_smoothly_and_crossfades_on_commit() {
        let t0 = Instant::now();
        let from = Rectangle::new(Point::from((4.0, 34.0)), Size::from((1272.0, 762.0)));
        let to = Rectangle::new(Point::from((4.0, 64.0)), Size::from((1272.0, 732.0)));
        let mut tr = WindowTransition::start(from, to, 1, t0);
        assert!(tr.is_active(t0));
        assert!(!tr.is_pure_move());
        assert!((tr.crossfade_alpha(t0) - 0.0).abs() < f32::EPSILON);

        let mid = tr.current_rect(t0 + Duration::from_millis(90));
        assert!(mid.loc.y > 50.0 && mid.loc.y < 64.0, "cubic ease-out should pass halfway smoothly: {mid:?}");
        assert!(mid.size.h < 746.0 && mid.size.h > 732.0, "height should shrink smoothly: {mid:?}");

        // Client commits resized buffer at t = 30 ms → smooth crossfade ramps 0 -> 1 cleanly.
        tr.mark_new_buffer(t0 + Duration::from_millis(30));
        let fade_early = tr.crossfade_alpha(t0 + Duration::from_millis(55));
        let fade_mid = tr.crossfade_alpha(t0 + Duration::from_millis(85));
        let fade_end = tr.crossfade_alpha(t0 + Duration::from_millis(200));
        assert!(fade_early > 0.0 && fade_early < fade_mid && fade_mid < 1.0);
        assert!((fade_end - 1.0).abs() < f32::EPSILON);
        assert!(!tr.is_active(t0 + Duration::from_millis(200)));
        assert_eq!(
            tr.current_rect_i32(t0 + Duration::from_millis(200)),
            Rectangle::new((4, 64).into(), (1272, 732).into())
        );

        // Pure translation (same size) skips snapshot waiting and starts at alpha = 1.0.
        let move_only = WindowTransition::start(
            Rectangle::new((0.0, 0.0).into(), (600.0, 400.0).into()),
            Rectangle::new((640.0, 0.0).into(), (600.0, 400.0).into()),
            2,
            t0,
        );
        assert!(move_only.is_pure_move());
        assert!((move_only.crossfade_alpha(t0) - 1.0).abs() < f32::EPSILON);
    }
}
