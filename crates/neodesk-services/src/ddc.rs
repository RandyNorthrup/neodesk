// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! External monitor hardware brightness control via DDC/CI (`ddcutil`).
//!
//! Pure safe Rust with strict numeric validation (display `1..=64`, brightness `0..=100`), zero shell invocation,
//! and graceful `Err` reporting when `ddcutil` is unavailable or no DDC/CI displays are connected.

use std::process::Command;

/// Minimum valid DDC/CI display number.
pub const MIN_DISPLAY: u8 = 1;
/// Maximum valid DDC/CI display number.
pub const MAX_DISPLAY: u8 = 64;

/// Discovered external monitor supporting DDC/CI brightness control.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DdcDisplay {
    /// 1-based `ddcutil` display index (`--display N`).
    pub display_num: u8,
    /// Human-readable monitor model string.
    pub model: String,
    /// Linux I2C bus number if reported (`/dev/i2c-N`).
    pub i2c_bus: Option<u8>,
}

/// Parse `ddcutil detect --brief` / `ddcutil detect` stdout into discovered external displays.
#[must_use]
pub fn parse_detect_output(output: &str) -> Vec<DdcDisplay> {
    let mut found = Vec::new();
    let mut current_num: Option<u8> = None;
    let mut current_bus: Option<u8> = None;
    let mut current_model = String::new();

    let flush = |num: &mut Option<u8>, bus: &mut Option<u8>, model: &mut String, out: &mut Vec<DdcDisplay>| {
        if let Some(n) = num.take() {
            let clean = if model.trim().is_empty() { format!("External Display {n}") } else { model.trim().to_owned() };
            out.push(DdcDisplay { display_num: n, model: clean, i2c_bus: bus.take() });
        }
        model.clear();
        *bus = None;
    };

    for line in output.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("Display ") {
            flush(&mut current_num, &mut current_bus, &mut current_model, &mut found);
            current_num = rest.split_whitespace().next().and_then(|n| n.parse::<u8>().ok());
        } else if let Some(rest) = trimmed.strip_prefix("I2C bus:") {
            current_bus = rest.trim().strip_prefix("/dev/i2c-").and_then(|b| b.parse::<u8>().ok());
        } else if let Some(rest) = trimmed.strip_prefix("Model:") {
            rest.trim().clone_into(&mut current_model);
        } else if let Some(rest) = trimmed.strip_prefix("Monitor:") {
            let label = rest.split(':').nth(1).unwrap_or(rest).trim();
            if !label.is_empty() {
                label.clone_into(&mut current_model);
            }
        }
    }
    flush(&mut current_num, &mut current_bus, &mut current_model, &mut found);
    found
}

/// Parse `ddcutil getvcp 10 --brief` (`VCP 10 C 65 100`) or long output into `(current, max)`.
#[must_use]
pub fn parse_vcp_brightness(output: &str) -> Option<(u16, u16)> {
    for line in output.lines() {
        let tokens: Vec<&str> = line.split_whitespace().collect();
        if tokens.len() >= 5 && tokens[0] == "VCP" && tokens[1] == "10" && tokens[2] == "C" {
            let cur = tokens[3].parse::<u16>().ok()?;
            let max = tokens[4].parse::<u16>().ok()?;
            if max > 0 {
                return Some((cur.min(max), max));
            }
        }
        if let (Some(cur_pos), Some(max_pos)) = (line.find("current value ="), line.find("max value =")) {
            let cur_str = line[cur_pos + 15..].split(',').next()?.trim();
            let max_str = line[max_pos + 11..].split(',').next()?.trim();
            let cur = cur_str.parse::<u16>().ok()?;
            let max = max_str.parse::<u16>().ok()?;
            if max > 0 {
                return Some((cur.min(max), max));
            }
        }
    }
    None
}

/// Convert raw `(current, max)` VCP values to a `0..=100` brightness percentage.
#[must_use]
pub fn vcp_to_percent(current: u16, max: u16) -> u8 {
    if max == 0 {
        return 0;
    }
    let pct = (u32::from(current.min(max)) * 100 + u32::from(max) / 2) / u32::from(max);
    u8::try_from(pct.min(100)).unwrap_or(100)
}

/// Discover connected DDC/CI external displays via `ddcutil detect --brief`.
///
/// # Errors
/// Returns an error if `ddcutil` is not installed or exits non-zero.
pub fn list_displays() -> Result<Vec<DdcDisplay>, String> {
    let out = Command::new("ddcutil")
        .args(["detect", "--brief"])
        .output()
        .map_err(|e| format!("ddcutil unavailable: {e}"))?;
    if !out.status.success() {
        return Err(format!("ddcutil detect failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(parse_detect_output(&String::from_utf8_lossy(&out.stdout)))
}

/// Read current hardware brightness (`0..=100`) of external DDC/CI display `display_num`.
///
/// # Errors
/// Returns an error for out-of-range display indices or if `ddcutil` fails.
pub fn get_brightness(display_num: u8) -> Result<u8, String> {
    if !(MIN_DISPLAY..=MAX_DISPLAY).contains(&display_num) {
        return Err(format!("display index {display_num} out of range ({MIN_DISPLAY}..={MAX_DISPLAY})"));
    }
    let idx = display_num.to_string();
    let out = Command::new("ddcutil")
        .args(["--display", &idx, "getvcp", "10", "--brief"])
        .output()
        .map_err(|e| format!("ddcutil unavailable: {e}"))?;
    if !out.status.success() {
        return Err(format!("ddcutil getvcp failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    let (cur, max) = parse_vcp_brightness(&String::from_utf8_lossy(&out.stdout))
        .ok_or_else(|| "could not parse DDC/CI brightness reply".to_owned())?;
    Ok(vcp_to_percent(cur, max))
}

/// Set hardware brightness (`0..=100`) of external DDC/CI display `display_num`.
///
/// # Errors
/// Returns an error for invalid arguments or if `ddcutil` fails.
pub fn set_brightness(display_num: u8, percent: u8) -> Result<(), String> {
    if !(MIN_DISPLAY..=MAX_DISPLAY).contains(&display_num) {
        return Err(format!("display index {display_num} out of range ({MIN_DISPLAY}..={MAX_DISPLAY})"));
    }
    if percent > 100 {
        return Err(format!("brightness {percent}% out of range (0..=100)"));
    }
    let idx = display_num.to_string();
    let val = percent.to_string();
    let out = Command::new("ddcutil")
        .args(["--display", &idx, "setvcp", "10", &val])
        .output()
        .map_err(|e| format!("ddcutil unavailable: {e}"))?;
    if !out.status.success() {
        return Err(format!("ddcutil setvcp failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ddcutil_detect_and_vcp_outputs() {
        let detect = "\
Display 1
   I2C bus:  /dev/i2c-5
   Monitor:  DEL:DELL U2723QE:ABC123

Display 2
   I2C bus:  /dev/i2c-7
   Model:    LG UltraFine 5K
";
        let list = parse_detect_output(detect);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0], DdcDisplay { display_num: 1, model: "DELL U2723QE".to_owned(), i2c_bus: Some(5) });
        assert_eq!(list[1], DdcDisplay { display_num: 2, model: "LG UltraFine 5K".to_owned(), i2c_bus: Some(7) });

        assert_eq!(parse_vcp_brightness("VCP 10 C 65 100\n"), Some((65, 100)));
        assert_eq!(
            parse_vcp_brightness("VCP code 0x10 (Brightness): current value = 50, max value = 100"),
            Some((50, 100))
        );
        assert_eq!(vcp_to_percent(128, 255), 50);
    }

    #[test]
    fn rejects_invalid_display_and_percent_bounds() {
        assert!(get_brightness(0).is_err());
        assert!(set_brightness(0, 50).is_err());
        assert!(set_brightness(1, 101).is_err());
    }
}
