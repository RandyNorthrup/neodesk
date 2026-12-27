// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! `neodesk-comp` CLI entrypoint.

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use neodesk_comp::{BackendKind, CompConfig, VirtualOutput, backend};

/// Smallest output width accepted, in physical pixels.
const MIN_OUTPUT_WIDTH: i32 = 320;
/// Smallest output height accepted, in physical pixels.
const MIN_OUTPUT_HEIGHT: i32 = 240;
/// Largest output scale accepted.
const MAX_SCALE: f64 = 4.0;

/// A scale within (0, [`MAX_SCALE`]].
fn parse_scale(raw: &str, flag: &str) -> Result<f64, String> {
    let parsed = raw.parse::<f64>().map_err(|_| format!("invalid {flag} '{raw}'"))?;
    if !parsed.is_finite() || parsed <= 0.0 || parsed > MAX_SCALE {
        return Err(format!("{flag} must be within (0, {MAX_SCALE}], got '{raw}'"));
    }
    Ok(parsed)
}

/// `WxH` or `WxH@SCALE` for `--output`, at least [`MIN_OUTPUT_WIDTH`] x [`MIN_OUTPUT_HEIGHT`].
fn parse_output(raw: &str) -> Result<VirtualOutput, String> {
    let (size, scale) = raw.split_once('@').map_or((raw, None), |(size, scale)| (size, Some(scale)));
    let invalid = || format!("invalid --output '{raw}' (expected WxH or WxH@SCALE)");
    let (w, h) = size.split_once('x').ok_or_else(invalid)?;
    let width = w.parse::<i32>().map_err(|_| invalid())?;
    let height = h.parse::<i32>().map_err(|_| invalid())?;
    if width < MIN_OUTPUT_WIDTH || height < MIN_OUTPUT_HEIGHT {
        return Err(format!("--output must be at least {MIN_OUTPUT_WIDTH}x{MIN_OUTPUT_HEIGHT}, got '{raw}'"));
    }
    let scale = scale.map_or(Ok(1.0), |s| parse_scale(s, "--output scale"))?;
    Ok(VirtualOutput { width, height, scale })
}

fn parse_args(args: &[String]) -> Result<Option<CompConfig>, String> {
    let mut cfg = CompConfig::default();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--auto" => cfg.backend = BackendKind::Auto,
            "--headless" => cfg.backend = BackendKind::Headless,
            "--nested" => cfg.backend = BackendKind::Nested,
            "--drm" => cfg.backend = BackendKind::Drm,
            "--greeter" => cfg.greeter = true,
            "--quiet" => cfg.quiet = true,
            "--width" => {
                let raw = iter.next().ok_or("--width requires a value")?;
                cfg.width = raw.parse::<i32>().map_err(|_| format!("invalid --width '{raw}'"))?.max(MIN_OUTPUT_WIDTH);
            }
            "--height" => {
                let raw = iter.next().ok_or("--height requires a value")?;
                cfg.height =
                    raw.parse::<i32>().map_err(|_| format!("invalid --height '{raw}'"))?.max(MIN_OUTPUT_HEIGHT);
            }
            "--scale" => {
                let raw = iter.next().ok_or("--scale requires a value")?;
                cfg.scale = parse_scale(raw, "--scale")?;
            }
            "--output" => {
                let raw = iter.next().ok_or("--output requires WxH or WxH@SCALE")?;
                cfg.extra_outputs.push(parse_output(raw)?);
            }
            "--socket" => {
                let raw = iter.next().ok_or("--socket requires a Wayland socket name")?;
                cfg.wayland_socket = Some(raw.clone());
            }
            "--ipc-socket" => {
                let raw = iter.next().ok_or("--ipc-socket requires a path")?;
                cfg.ipc_socket = Some(PathBuf::from(raw));
            }
            "--events-socket" => {
                let raw = iter.next().ok_or("--events-socket requires a path")?;
                cfg.events_socket = Some(PathBuf::from(raw));
            }
            "--exec" | "--" => {
                cfg.startup_command = iter.cloned().collect();
                break;
            }
            other => return Err(format!("unknown argument '{other}' (try --help)")),
        }
    }
    Ok(Some(cfg))
}

const SW_RENDER_FALLBACK_ENV: &str = "NEODESK_SW_RENDER_FALLBACK";

/// True when `err` indicates hardware DRM/EGL initialization failed (such as `VirtualBox` VMSVGA
/// with 3D acceleration disabled) and we have not yet retried with Mesa `kms_swrast`/`llvmpipe`.
fn should_retry_with_software_renderer(err: &str, already_fallback: bool) -> bool {
    !already_fallback
        && (err.contains("no usable DRM/KMS GPU could be opened") || err.contains("multi-GPU EGL manager init failed"))
}

fn exec_with_software_renderer(args: &[String]) -> String {
    use std::os::unix::process::CommandExt;
    let Ok(exe) = env::current_exe() else {
        return "could not resolve neodesk-comp executable for software fallback".to_owned();
    };
    let err = std::process::Command::new(exe)
        .args(args)
        .env(SW_RENDER_FALLBACK_ENV, "1")
        .env("LIBGL_ALWAYS_SOFTWARE", "1")
        .env("GALLIUM_DRIVER", "llvmpipe")
        .env("MESA_LOADER_DRIVER_OVERRIDE", "kms_swrast")
        .env("GSK_RENDERER", "cairo")
        .env("GDK_DISABLE", "gl,vulkan")
        .exec();
    format!("software renderer re-exec failed: {err}")
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    match parse_args(&args) {
        Ok(None) => {
            let _ = std::io::Write::write_all(
                &mut std::io::stdout(),
                b"Usage: neodesk-comp [--auto | --drm | --nested | --headless] [--greeter] [--quiet] [--width W] [--height H] [--scale S] [--output WxH[@SCALE]]... [--socket NAME] [--ipc-socket PATH] [--events-socket PATH] [--exec | -- CMD...]\n",
            );
            ExitCode::SUCCESS
        }
        Ok(Some(cfg)) => {
            if cfg.quiet || env::var("NEODESK_SILENT_SESSION").is_ok_and(|v| v == "1") {
                neodesk_comp::enable_quiet_stdio();
            }
            match backend::run(&cfg) {
                Ok(()) => ExitCode::SUCCESS,
                Err(err) => {
                    let already_sw = env::var(SW_RENDER_FALLBACK_ENV).is_ok_and(|v| v == "1");
                    if should_retry_with_software_renderer(&err, already_sw) {
                        let _ = std::io::Write::write_all(
                            &mut std::io::stderr(),
                            b"neodesk-comp: hardware EGL unavailable; retrying with software renderer (llvmpipe/cairo)\n",
                        );
                        let exec_err = exec_with_software_renderer(&args);
                        let _ = std::io::Write::write_all(
                            &mut std::io::stderr(),
                            format!("neodesk-comp: {exec_err}\n").as_bytes(),
                        );
                    } else {
                        let _ = std::io::Write::write_all(
                            &mut std::io::stderr(),
                            format!("neodesk-comp: {err}\n").as_bytes(),
                        );
                    }
                    ExitCode::FAILURE
                }
            }
        }
        Err(err) => {
            let _ = std::io::Write::write_all(&mut std::io::stderr(), format!("neodesk-comp: {err}\n").as_bytes());
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|a| (*a).to_owned()).collect()
    }

    #[test]
    fn extra_outputs_are_read_in_order_with_their_scale() {
        let cfg = parse_args(&args(&["--headless", "--output", "1920x1080", "--output", "2560x1600@2"]))
            .expect("valid")
            .expect("not --help");
        assert_eq!(
            cfg.extra_outputs,
            vec![
                VirtualOutput { width: 1920, height: 1080, scale: 1.0 },
                VirtualOutput { width: 2560, height: 1600, scale: 2.0 }
            ]
        );
    }

    #[test]
    fn malformed_small_or_badly_scaled_outputs_are_refused() {
        for (raw, wanted) in [
            ("1920", "expected WxH"),
            ("1920xabc", "expected WxH"),
            ("319x800", "at least 320x240"),
            ("1280x239", "at least 320x240"),
            ("1280x800@0", "within (0, 4]"),
            ("1280x800@4.5", "within (0, 4]"),
            ("1280x800@x", "invalid --output scale"),
        ] {
            let err = parse_args(&args(&["--output", raw])).expect_err(raw);
            assert!(err.contains(wanted), "{raw}: {err}");
        }
        assert!(parse_args(&args(&["--output"])).expect_err("missing value").contains("requires"));
    }

    #[test]
    fn software_renderer_fallback_triggers_once_on_drm_egl_failure() {
        assert!(should_retry_with_software_renderer("no usable DRM/KMS GPU could be opened", false));
        assert!(should_retry_with_software_renderer("multi-GPU EGL manager init failed: EGL_NOT_INITIALIZED", false));
        assert!(!should_retry_with_software_renderer("no usable DRM/KMS GPU could be opened", true));
        assert!(!should_retry_with_software_renderer("libseat session init failed", false));
    }
}
