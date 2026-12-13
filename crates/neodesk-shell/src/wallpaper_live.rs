// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Live wallpaper format detection and popular live wallpaper app package parsers.
//!
//! Supports:
//! - Direct looping videos (`.mp4`, `.webm`, `.mkv`, `.mov`, `.m4v`, `.avi`, `.ogv`)
//! - Animated images (`.gif` and animated `.webp` with RIFF/VP8X `ANIM` flag; static `.webp` stays on the
//!   zero-wakeup static image pipeline)
//! - **Wallpaper Engine** (`project.json` or package directory — `video`, `web`/`scene` preview fallback)
//! - **Lively Wallpaper** (`LivelyInfo.json` or package directory — video, gif, picture, preview fallback)
//! - **Hidamari / generic live wallpaper folders** (`info.json` or folder containing a video file)
//!
//! All relative manifest paths are strictly confined inside their package directory (no `..` escape).

use std::fs::{self, File};
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use serde_json::Value;

use crate::wallpaper::IMAGE_SUFFIXES;

/// Direct video file extensions playable natively via GTK 4 `MediaFile` (GStreamer/FFmpeg).
pub const VIDEO_SUFFIXES: [&str; 7] = ["mp4", "webm", "mkv", "mov", "m4v", "avi", "ogv"];
/// Always-animated image extensions routed to the live media pipeline.
pub const ANIMATED_IMAGE_SUFFIXES: [&str; 1] = ["gif"];

/// Which popular live wallpaper ecosystem or direct format a live source came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveSource {
    /// Standalone video file (`.mp4`, `.webm`, `.mkv`, `.mov`, `.m4v`, `.avi`, `.ogv`).
    DirectVideo,
    /// Animated `.gif` or animated `.webp`.
    AnimatedImage,
    /// Steam Workshop / Wallpaper Engine `project.json` package.
    WallpaperEngine,
    /// Lively Wallpaper `LivelyInfo.json` package.
    LivelyWallpaper,
    /// Hidamari or generic folder containing `info.json` or a video file.
    HidamariFolder,
}

/// Resolved media payload for a desktop background surface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedWallpaper {
    /// Zero-wakeup static GPU texture (PNG/JPEG/static WebP or preview fallback for unsupported scene packages).
    StaticImage(PathBuf),
    /// Hardware-friendly looping muted live video or animated image (paused automatically for Game Mode / fullscreen).
    LiveMedia {
        /// Video or animated image file to play.
        path: PathBuf,
        /// Origin ecosystem / format.
        source: LiveSource,
        /// Optional human-readable package title from `project.json` / `LivelyInfo.json`.
        title: Option<String>,
        /// Optional static poster/thumbnail image from the package.
        poster: Option<PathBuf>,
    },
}

/// Whether `path` has a supported video suffix.
#[must_use]
pub fn is_video(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| VIDEO_SUFFIXES.contains(&e.to_ascii_lowercase().as_str()))
}

/// Whether `path` has a static image suffix (`png`, `jpg`, `jpeg`, `webp`).
#[must_use]
fn has_image_suffix(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| IMAGE_SUFFIXES.contains(&e.to_ascii_lowercase().as_str()))
}

/// Detect animated `.webp` by inspecting the RIFF `WEBP` header for a `VP8X` extended chunk with bit 1 (`ANIM`, `0x02`).
/// Static `.webp` images return `false` so they remain on the zero-wakeup static GPU texture path.
#[must_use]
pub fn is_animated_webp(path: &Path) -> bool {
    if !path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("webp")) {
        return false;
    }
    let Ok(mut file) = File::open(path) else { return false };
    let mut header = [0_u8; 32];
    let Ok(n) = file.read(&mut header) else { return false };
    if n < 21 || &header[0..4] != b"RIFF" || &header[8..12] != b"WEBP" {
        return false;
    }
    &header[12..16] == b"VP8X" && (header[20] & 0x02) != 0
}

/// Whether `path` is an animated image (`.gif` or animated `.webp`).
#[must_use]
pub fn is_animated_image(path: &Path) -> bool {
    if path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| ANIMATED_IMAGE_SUFFIXES.contains(&e.to_ascii_lowercase().as_str()))
    {
        return true;
    }
    is_animated_webp(path)
}

/// Resolve a relative manifest path safely inside `root`, rejecting absolute paths or `..` traversal.
fn resolve_confined(root: &Path, raw_rel: &str) -> Option<PathBuf> {
    let trimmed = raw_rel.trim();
    if trimmed.is_empty() {
        return None;
    }
    let normalized = trimmed.replace('\\', "/");
    let rel = Path::new(&normalized);
    if rel.is_absolute() {
        return None;
    }
    let mut clean = PathBuf::new();
    for comp in rel.components() {
        match comp {
            Component::Normal(seg) => clean.push(seg),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    if clean.as_os_str().is_empty() {
        return None;
    }
    let candidate = root.join(clean);
    candidate.is_file().then_some(candidate)
}

/// Parse a Wallpaper Engine `project.json` inside `root`.
fn parse_wallpaper_engine(root: &Path, json_path: &Path) -> Option<ResolvedWallpaper> {
    let raw = fs::read_to_string(json_path).ok()?;
    let val: Value = serde_json::from_str(&raw).ok()?;
    let title = val.get("title").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
    let poster = val
        .get("preview")
        .and_then(Value::as_str)
        .and_then(|p| resolve_confined(root, p))
        .filter(|p| has_image_suffix(p) || is_animated_image(p));
    let kind = val.get("type").and_then(Value::as_str).unwrap_or("").trim().to_ascii_lowercase();

    if let Some(file_str) = val.get("file").and_then(Value::as_str)
        && let Some(target) = resolve_confined(root, file_str)
    {
        if is_video(&target) || is_animated_image(&target) {
            return Some(ResolvedWallpaper::LiveMedia {
                path: target,
                source: LiveSource::WallpaperEngine,
                title,
                poster,
            });
        }
        if kind == "picture" && has_image_suffix(&target) {
            return Some(ResolvedWallpaper::StaticImage(target));
        }
    }
    // Proprietary Wallpaper Engine `scene` (.pkg) or `web` packages fall back cleanly to their animated GIF
    // or static preview artwork when no playable video file is present.
    if let Some(preview) = poster {
        if is_animated_image(&preview) {
            return Some(ResolvedWallpaper::LiveMedia {
                path: preview,
                source: LiveSource::WallpaperEngine,
                title,
                poster: None,
            });
        }
        return Some(ResolvedWallpaper::StaticImage(preview));
    }
    None
}

/// Parse a Lively Wallpaper `LivelyInfo.json` inside `root`.
fn parse_lively_wallpaper(root: &Path, json_path: &Path) -> Option<ResolvedWallpaper> {
    let raw = fs::read_to_string(json_path).ok()?;
    let val: Value = serde_json::from_str(&raw).ok()?;
    let title = val
        .get("Title")
        .or_else(|| val.get("title"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let poster = val
        .get("Preview")
        .or_else(|| val.get("Thumbnail"))
        .or_else(|| val.get("preview"))
        .or_else(|| val.get("thumbnail"))
        .and_then(Value::as_str)
        .and_then(|p| resolve_confined(root, p))
        .filter(|p| has_image_suffix(p) || is_animated_image(p));
    let file_str =
        val.get("FileName").or_else(|| val.get("fileName")).or_else(|| val.get("file")).and_then(Value::as_str);

    if let Some(rel) = file_str
        && let Some(target) = resolve_confined(root, rel)
    {
        if is_video(&target) || is_animated_image(&target) {
            return Some(ResolvedWallpaper::LiveMedia {
                path: target,
                source: LiveSource::LivelyWallpaper,
                title,
                poster,
            });
        }
        if has_image_suffix(&target) {
            return Some(ResolvedWallpaper::StaticImage(target));
        }
    }
    if let Some(preview) = poster {
        if is_animated_image(&preview) {
            return Some(ResolvedWallpaper::LiveMedia {
                path: preview,
                source: LiveSource::LivelyWallpaper,
                title,
                poster: None,
            });
        }
        return Some(ResolvedWallpaper::StaticImage(preview));
    }
    None
}

/// Parse a Hidamari or generic folder containing `info.json` or a video/GIF wallpaper.
fn parse_hidamari_or_folder(root: &Path) -> Option<ResolvedWallpaper> {
    let info_json = root.join("info.json");
    if info_json.is_file()
        && let Ok(raw) = fs::read_to_string(&info_json)
        && let Ok(val) = serde_json::from_str::<Value>(&raw)
    {
        let title = val.get("title").or_else(|| val.get("name")).and_then(Value::as_str).map(str::to_owned);
        for key in ["video", "file", "wallpaper", "path"] {
            if let Some(rel) = val.get(key).and_then(Value::as_str)
                && let Some(target) = resolve_confined(root, rel)
                && (is_video(&target) || is_animated_image(&target))
            {
                return Some(ResolvedWallpaper::LiveMedia {
                    path: target,
                    source: LiveSource::HidamariFolder,
                    title,
                    poster: None,
                });
            }
        }
    }
    let entries = fs::read_dir(root).ok()?;
    let mut videos: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.is_file() && (is_video(p) || is_animated_image(p)))
        .collect();
    videos.sort();
    videos.into_iter().next().map(|path| ResolvedWallpaper::LiveMedia {
        path,
        source: LiveSource::HidamariFolder,
        title: root.file_name().and_then(|s| s.to_str()).map(str::to_owned),
        poster: None,
    })
}

/// Resolve any supported wallpaper source (static image, direct video, GIF/animated WebP, Wallpaper Engine
/// `project.json` / folder, Lively Wallpaper `LivelyInfo.json` / folder, or Hidamari folder).
#[must_use]
pub fn resolve_media_source(path: &Path) -> Option<ResolvedWallpaper> {
    if path.is_dir() {
        let we_manifest = path.join("project.json");
        if we_manifest.is_file() {
            return parse_wallpaper_engine(path, &we_manifest);
        }
        for lively_name in ["LivelyInfo.json", "livelyinfo.json"] {
            let lively_manifest = path.join(lively_name);
            if lively_manifest.is_file() {
                return parse_lively_wallpaper(path, &lively_manifest);
            }
        }
        return parse_hidamari_or_folder(path);
    }
    if !path.is_file() {
        return None;
    }
    if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
        if name.eq_ignore_ascii_case("project.json") {
            return parse_wallpaper_engine(path.parent()?, path);
        }
        if name.eq_ignore_ascii_case("LivelyInfo.json") {
            return parse_lively_wallpaper(path.parent()?, path);
        }
        if name.eq_ignore_ascii_case("info.json") {
            return parse_hidamari_or_folder(path.parent()?);
        }
    }
    if is_video(path) {
        return Some(ResolvedWallpaper::LiveMedia {
            path: path.to_path_buf(),
            source: LiveSource::DirectVideo,
            title: None,
            poster: None,
        });
    }
    if is_animated_image(path) {
        return Some(ResolvedWallpaper::LiveMedia {
            path: path.to_path_buf(),
            source: LiveSource::AnimatedImage,
            title: None,
            poster: None,
        });
    }
    if has_image_suffix(path) {
        return Some(ResolvedWallpaper::StaticImage(path.to_path_buf()));
    }
    None
}

/// Whether `path` resolves to any supported static or live wallpaper format.
#[must_use]
pub fn is_supported_wallpaper_source(path: &Path) -> bool {
    resolve_media_source(path).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_webp(animated: bool) -> Vec<u8> {
        let mut bytes = Vec::from(&b"RIFF\x20\x00\x00\x00WEBPVP8X\x0a\x00\x00\x00"[..]);
        bytes.push(if animated { 0x02 } else { 0x00 });
        bytes.extend_from_slice(&[0_u8; 16]);
        bytes
    }

    #[test]
    fn resolves_direct_videos_gif_and_distinguishes_animated_vs_static_webp() {
        let dir = tempfile::tempdir().unwrap();
        let mp4 = dir.path().join("nebula.mp4");
        let gif = dir.path().join("rain.gif");
        let anim_webp = dir.path().join("anim.webp");
        let static_webp = dir.path().join("still.webp");
        fs::write(&mp4, b"ftypmp42").unwrap();
        fs::write(&gif, b"GIF89a").unwrap();
        fs::write(&anim_webp, fake_webp(true)).unwrap();
        fs::write(&static_webp, fake_webp(false)).unwrap();

        assert_eq!(
            resolve_media_source(&mp4),
            Some(ResolvedWallpaper::LiveMedia {
                path: mp4,
                source: LiveSource::DirectVideo,
                title: None,
                poster: None,
            })
        );
        assert_eq!(
            resolve_media_source(&gif),
            Some(ResolvedWallpaper::LiveMedia {
                path: gif,
                source: LiveSource::AnimatedImage,
                title: None,
                poster: None,
            })
        );
        assert_eq!(
            resolve_media_source(&anim_webp),
            Some(ResolvedWallpaper::LiveMedia {
                path: anim_webp,
                source: LiveSource::AnimatedImage,
                title: None,
                poster: None,
            })
        );
        assert_eq!(resolve_media_source(&static_webp), Some(ResolvedWallpaper::StaticImage(static_webp)));
    }

    #[test]
    fn parses_wallpaper_engine_and_lively_packages_and_blocks_traversal() {
        let dir = tempfile::tempdir().unwrap();

        // Wallpaper Engine video package (accepted by folder OR project.json).
        let we_dir = dir.path().join("we-cyber");
        fs::create_dir_all(&we_dir).unwrap();
        let we_video = we_dir.join("loop.webm");
        let we_preview = we_dir.join("preview.jpg");
        fs::write(&we_video, b"webm").unwrap();
        fs::write(&we_preview, b"jpg").unwrap();
        let we_json = we_dir.join("project.json");
        fs::write(&we_json, r#"{"title":"Neon Horizon","type":"video","file":"loop.webm","preview":"preview.jpg"}"#)
            .unwrap();

        let from_dir = resolve_media_source(&we_dir).expect("WE folder");
        let from_json = resolve_media_source(&we_json).expect("WE project.json");
        assert_eq!(from_dir, from_json);
        assert_eq!(
            from_dir,
            ResolvedWallpaper::LiveMedia {
                path: we_video,
                source: LiveSource::WallpaperEngine,
                title: Some("Neon Horizon".to_owned()),
                poster: Some(we_preview),
            }
        );

        // Wallpaper Engine scene package falls back cleanly to its preview image (or animated GIF).
        let scene_dir = dir.path().join("we-scene");
        fs::create_dir_all(&scene_dir).unwrap();
        let scene_preview = scene_dir.join("preview.gif");
        fs::write(&scene_preview, b"GIF89a").unwrap();
        fs::write(
            scene_dir.join("project.json"),
            r#"{"title":"Rainy Tokyo","type":"scene","file":"scene.pkg","preview":"preview.gif"}"#,
        )
        .unwrap();
        assert_eq!(
            resolve_media_source(&scene_dir),
            Some(ResolvedWallpaper::LiveMedia {
                path: scene_preview,
                source: LiveSource::WallpaperEngine,
                title: Some("Rainy Tokyo".to_owned()),
                poster: None,
            })
        );

        // Lively Wallpaper package (with backslash path normalization).
        let lively_dir = dir.path().join("lively-fluid");
        fs::create_dir_all(lively_dir.join("media")).unwrap();
        let lively_video = lively_dir.join("media/fluid.mp4");
        fs::write(&lively_video, b"mp4").unwrap();
        fs::write(
            lively_dir.join("LivelyInfo.json"),
            r#"{"Title":"Fluid Glass","Type":1,"FileName":"media\\fluid.mp4"}"#,
        )
        .unwrap();
        assert_eq!(
            resolve_media_source(&lively_dir),
            Some(ResolvedWallpaper::LiveMedia {
                path: lively_video,
                source: LiveSource::LivelyWallpaper,
                title: Some("Fluid Glass".to_owned()),
                poster: None,
            })
        );

        // Path traversal in manifest is strictly refused.
        let evil_dir = dir.path().join("evil-pkg");
        fs::create_dir_all(&evil_dir).unwrap();
        let outside = dir.path().join("outside.mp4");
        fs::write(&outside, b"secret").unwrap();
        fs::write(evil_dir.join("project.json"), r#"{"title":"Bad","type":"video","file":"../outside.mp4"}"#).unwrap();
        assert_eq!(resolve_media_source(&evil_dir), None);
    }

    #[test]
    fn parses_hidamari_folder_and_info_json() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("hidamari-waves");
        fs::create_dir_all(&folder).unwrap();
        let vid = folder.join("waves.mkv");
        fs::write(&vid, b"mkv").unwrap();
        fs::write(folder.join("info.json"), r#"{"title":"Ocean Waves","video":"waves.mkv"}"#).unwrap();
        assert_eq!(
            resolve_media_source(&folder),
            Some(ResolvedWallpaper::LiveMedia {
                path: vid,
                source: LiveSource::HidamariFolder,
                title: Some("Ocean Waves".to_owned()),
                poster: None,
            })
        );
    }
}
