// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Instant unit, temperature, and data conversions right in the launcher search bar.
//!
//! Examples: `72 f to c`, `100c in f`, `5 km to mi`, `100 lbs to kg`, `2.5 gb to mb`, `1024 mib to gib`,
//! `60 mph to kmh`, `2 gal to l`. Pure, dependency-free, and safe against NaN/infinity.

/// A formatted conversion result ready for display and clipboard copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conversion {
    /// Formatted answer (e.g. `"22.22 °C"`).
    pub value: String,
    /// Human-readable input expression (e.g. `"72 °F ="`).
    pub expression: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Dimension {
    Length,
    Mass,
    Data,
    Speed,
    Volume,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Temp {
    Celsius,
    Fahrenheit,
    Kelvin,
}

#[derive(Debug, Clone, Copy)]
enum Unit {
    Linear { dim: Dimension, to_base: f64, label: &'static str },
    Temp { kind: Temp, label: &'static str },
}

impl Unit {
    const fn label(self) -> &'static str {
        match self {
            Self::Linear { label, .. } | Self::Temp { label, .. } => label,
        }
    }
}

fn parse_unit(raw: &str) -> Option<Unit> {
    let key = raw.trim().to_ascii_lowercase();
    let unit = match key.as_str() {
        // Temperature
        "c" | "°c" | "degc" | "celsius" => Unit::Temp { kind: Temp::Celsius, label: "°C" },
        "f" | "°f" | "degf" | "fahrenheit" => Unit::Temp { kind: Temp::Fahrenheit, label: "°F" },
        "k" | "kelvin" => Unit::Temp { kind: Temp::Kelvin, label: "K" },
        // Length (base: meter)
        "mm" | "millimeter" | "millimeters" | "millimetre" | "millimetres" => {
            Unit::Linear { dim: Dimension::Length, to_base: 0.001, label: "mm" }
        }
        "cm" | "centimeter" | "centimeters" | "centimetre" | "centimetres" => {
            Unit::Linear { dim: Dimension::Length, to_base: 0.01, label: "cm" }
        }
        "m" | "meter" | "meters" | "metre" | "metres" => {
            Unit::Linear { dim: Dimension::Length, to_base: 1.0, label: "m" }
        }
        "km" | "kilometer" | "kilometers" | "kilometre" | "kilometres" => {
            Unit::Linear { dim: Dimension::Length, to_base: 1000.0, label: "km" }
        }
        "in" | "inch" | "inches" => Unit::Linear { dim: Dimension::Length, to_base: 0.0254, label: "in" },
        "ft" | "foot" | "feet" => Unit::Linear { dim: Dimension::Length, to_base: 0.3048, label: "ft" },
        "yd" | "yard" | "yards" => Unit::Linear { dim: Dimension::Length, to_base: 0.9144, label: "yd" },
        "mi" | "mile" | "miles" => Unit::Linear { dim: Dimension::Length, to_base: 1609.344, label: "mi" },
        // Mass (base: kilogram)
        "mg" | "milligram" | "milligrams" => Unit::Linear { dim: Dimension::Mass, to_base: 1e-6, label: "mg" },
        "g" | "gram" | "grams" => Unit::Linear { dim: Dimension::Mass, to_base: 0.001, label: "g" },
        "kg" | "kilogram" | "kilograms" | "kilo" | "kilos" => {
            Unit::Linear { dim: Dimension::Mass, to_base: 1.0, label: "kg" }
        }
        "oz" | "ounce" | "ounces" => Unit::Linear { dim: Dimension::Mass, to_base: 0.028_349_523_125, label: "oz" },
        "lb" | "lbs" | "pound" | "pounds" => Unit::Linear { dim: Dimension::Mass, to_base: 0.453_592_37, label: "lb" },
        "st" | "stone" | "stones" => Unit::Linear { dim: Dimension::Mass, to_base: 6.350_293_18, label: "st" },
        // Data (base: byte)
        "b" | "byte" | "bytes" => Unit::Linear { dim: Dimension::Data, to_base: 1.0, label: "B" },
        "kb" | "kilobyte" | "kilobytes" => Unit::Linear { dim: Dimension::Data, to_base: 1_000.0, label: "KB" },
        "mb" | "megabyte" | "megabytes" => Unit::Linear { dim: Dimension::Data, to_base: 1_000_000.0, label: "MB" },
        "gb" | "gigabyte" | "gigabytes" => Unit::Linear { dim: Dimension::Data, to_base: 1_000_000_000.0, label: "GB" },
        "tb" | "terabyte" | "terabytes" => {
            Unit::Linear { dim: Dimension::Data, to_base: 1_000_000_000_000.0, label: "TB" }
        }
        "kib" | "kibibyte" | "kibibytes" => Unit::Linear { dim: Dimension::Data, to_base: 1_024.0, label: "KiB" },
        "mib" | "mebibyte" | "mebibytes" => Unit::Linear { dim: Dimension::Data, to_base: 1_048_576.0, label: "MiB" },
        "gib" | "gibibyte" | "gibibytes" => {
            Unit::Linear { dim: Dimension::Data, to_base: 1_073_741_824.0, label: "GiB" }
        }
        "tib" | "tebibyte" | "tebibytes" => {
            Unit::Linear { dim: Dimension::Data, to_base: 1_099_511_627_776.0, label: "TiB" }
        }
        // Speed (base: m/s)
        "m/s" | "mps" => Unit::Linear { dim: Dimension::Speed, to_base: 1.0, label: "m/s" },
        "km/h" | "kmh" | "kph" => Unit::Linear { dim: Dimension::Speed, to_base: 1.0 / 3.6, label: "km/h" },
        "mph" => Unit::Linear { dim: Dimension::Speed, to_base: 0.447_04, label: "mph" },
        "kn" | "kt" | "knot" | "knots" => Unit::Linear { dim: Dimension::Speed, to_base: 1852.0 / 3600.0, label: "kn" },
        // Volume (base: liter)
        "ml" | "milliliter" | "milliliters" | "millilitre" | "millilitres" => {
            Unit::Linear { dim: Dimension::Volume, to_base: 0.001, label: "mL" }
        }
        "l" | "liter" | "liters" | "litre" | "litres" => {
            Unit::Linear { dim: Dimension::Volume, to_base: 1.0, label: "L" }
        }
        "tsp" | "teaspoon" | "teaspoons" => {
            Unit::Linear { dim: Dimension::Volume, to_base: 0.004_928_921_593_75, label: "tsp" }
        }
        "tbsp" | "tablespoon" | "tablespoons" => {
            Unit::Linear { dim: Dimension::Volume, to_base: 0.014_786_764_781_25, label: "tbsp" }
        }
        "floz" | "fl oz" => Unit::Linear { dim: Dimension::Volume, to_base: 0.029_573_529_562_5, label: "fl oz" },
        "cup" | "cups" => Unit::Linear { dim: Dimension::Volume, to_base: 0.236_588_236_5, label: "cups" },
        "pt" | "pint" | "pints" => Unit::Linear { dim: Dimension::Volume, to_base: 0.473_176_473, label: "pt" },
        "qt" | "quart" | "quarts" => Unit::Linear { dim: Dimension::Volume, to_base: 0.946_352_946, label: "qt" },
        "gal" | "gallon" | "gallons" => Unit::Linear { dim: Dimension::Volume, to_base: 3.785_411_784, label: "gal" },
        _ => return None,
    };
    Some(unit)
}

fn convert_temp(val: f64, from: Temp, to: Temp) -> f64 {
    let celsius = match from {
        Temp::Celsius => val,
        Temp::Fahrenheit => (val - 32.0) * 5.0 / 9.0,
        Temp::Kelvin => val - 273.15,
    };
    match to {
        Temp::Celsius => celsius,
        Temp::Fahrenheit => celsius * 9.0 / 5.0 + 32.0,
        Temp::Kelvin => celsius + 273.15,
    }
}

fn split_number_and_unit(left: &str) -> Option<(f64, &str)> {
    let s = left.trim();
    if s.is_empty() {
        return None;
    }
    let bytes = s.as_bytes();
    let mut i = 0;
    if matches!(bytes.first(), Some(b'+' | b'-')) {
        i += 1;
    }
    let mut saw_digit = false;
    let mut saw_dot = false;
    while i < bytes.len() {
        match bytes[i] {
            b'0'..=b'9' => {
                saw_digit = true;
                i += 1;
            }
            b'.' if !saw_dot => {
                saw_dot = true;
                i += 1;
            }
            b',' | b'_' if saw_digit => i += 1,
            _ => break,
        }
    }
    if !saw_digit {
        return None;
    }
    let num_clean: String = s[..i].chars().filter(|c| !matches!(c, ',' | '_')).collect();
    let val: f64 = num_clean.parse().ok()?;
    if !val.is_finite() {
        return None;
    }
    let rest = s[i..].trim();
    if rest.is_empty() {
        return None;
    }
    Some((val, rest))
}

fn split_conversion_query(query: &str) -> Option<(&str, &str)> {
    let trimmed = query.trim();
    for sep in [" -> ", " => ", " to ", " in ", " as "] {
        // Case-insensitive match on ASCII connector words while preserving original slices.
        let lower = trimmed.to_ascii_lowercase();
        if let Some(pos) = lower.find(sep) {
            let left = trimmed[..pos].trim();
            let right = trimmed[pos + sep.len()..].trim();
            if !left.is_empty() && !right.is_empty() {
                return Some((left, right));
            }
        }
    }
    None
}

fn format_number(value: f64) -> String {
    let clean = if value.abs() < 1e-12 { 0.0 } else { value };
    let rounded = (clean * 10_000.0).round() / 10_000.0;
    if (rounded - rounded.round()).abs() < 1e-9 && rounded.abs() < 1e15 {
        return format!("{:.0}", rounded.round());
    }
    let raw = format!("{rounded:.4}");
    raw.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// Evaluate a natural-language unit/temperature/data conversion query.
#[must_use]
pub fn convert(query: &str) -> Option<Conversion> {
    let (left, right) = split_conversion_query(query)?;
    let (amount, from_str) = split_number_and_unit(left)?;
    let from = parse_unit(from_str)?;
    let to = parse_unit(right)?;
    let out = match (from, to) {
        (Unit::Temp { kind: fk, .. }, Unit::Temp { kind: tk, .. }) => convert_temp(amount, fk, tk),
        (Unit::Linear { dim: fd, to_base: fb, .. }, Unit::Linear { dim: td, to_base: tb, .. }) if fd == td => {
            amount * fb / tb
        }
        _ => return None,
    };
    if !out.is_finite() {
        return None;
    }
    Some(Conversion {
        value: format!("{} {}", format_number(out), to.label()),
        expression: format!("{} {} =", format_number(amount), from.label()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_temperatures_accurately() {
        let c = convert("72 f to c").expect("72 F to C");
        assert_eq!(c.value, "22.2222 °C");
        assert_eq!(c.expression, "72 °F =");

        let f = convert("100c in f").expect("100 C to F");
        assert_eq!(f.value, "212 °F");

        let k = convert("0 c -> k").expect("0 C to K");
        assert_eq!(k.value, "273.15 K");

        let neg = convert("-40 f to c").expect("-40 F to C");
        assert_eq!(neg.value, "-40 °C");
    }

    #[test]
    fn converts_length_mass_data_speed_and_volume() {
        assert_eq!(convert("5 km to mi").expect("km->mi").value, "3.1069 mi");
        assert_eq!(convert("12 in to cm").expect("in->cm").value, "30.48 cm");
        assert_eq!(convert("100 lbs to kg").expect("lb->kg").value, "45.3592 kg");
        assert_eq!(convert("2.5 gb to mb").expect("gb->mb").value, "2500 MB");
        assert_eq!(convert("1024 mib to gib").expect("mib->gib").value, "1 GiB");
        assert_eq!(convert("60 mph to kmh").expect("mph->kmh").value, "96.5606 km/h");
        assert_eq!(convert("2 gal to l").expect("gal->l").value, "7.5708 L");
    }

    #[test]
    fn rejects_mismatched_dimensions_and_non_conversion_queries() {
        assert_eq!(convert("5 km to kg"), None);
        assert_eq!(convert("100 f to gb"), None);
        assert_eq!(convert("how to install firefox"), None);
        assert_eq!(convert("2 + 2"), None);
    }
}
