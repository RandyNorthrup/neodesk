// SPDX-License-Identifier: MIT
// Copyright (c) Files Community
// Copyright (c) 2013-2022 Omar Khudeira
// Copyright (c) 2026 Randy Northrup
//
// Translated from files-community/Files 802ee68: src/Files.App/Extensions/StringExtensions.cs (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/Data/Models/ByteSize.cs (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/Data/Enums/SizeUnitTypes.cs (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/Strings/en-US/Resources.resw (MIT)
// Translated from omar/ByteSize 28f1bd5: src/ByteSizeLib/ByteSize.cs (MIT)
// Translated from omar/ByteSize 28f1bd5: src/ByteSizeLib/BinaryByteSize.cs (MIT)
// Translated from omar/ByteSize 28f1bd5: src/ByteSizeLib/DecimalByteSize.cs (MIT)

//! Sizes as Files writes them: "1.5 KiB" or "1.54 KB" by the Settings choice of units (`ToSizeString`), the long
//! form "1.5 KiB (1,536 bytes)" (`ToLongSizeString`), and Files' own `ByteSize` ("1.54 KB (1,536 B)").
//!
//! Files formats with `ByteSizeLib` 2.1.2: the largest unit of which there is at least one whole, its value with at
//! most two decimals ("0.##"), then the unit's symbol, with the symbols put through Files' strings
//! (`ConvertSizeAbbreviation`). A size is held as a `double` of bytes, so `ByteSizeLib`'s arithmetic is in doubles.

use crate::dotnet_format;

/// The units sizes are shown in (Settings › Folders, `SizeUnitFormat`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SizeUnit {
    /// Displays sizes using binary values (1 KiB = 1 024 bytes).
    Binary,
    /// Displays sizes using decimal values (1 KB = 1 000 bytes).
    Decimal,
}

const BITS_IN_BYTE: f64 = 8.0;
const BIT_SYMBOL: &str = "b";
const BYTE_SYMBOL: &str = "B";
/// `ByteSizeLib`'s units, largest first: (bytes in one, symbol), binary and decimal.
const BINARY: [(f64, &str); 5] = [
    (1_125_899_906_842_624_f64, "PiB"),
    (1_099_511_627_776_f64, "TiB"),
    (1_073_741_824_f64, "GiB"),
    (1_048_576_f64, "MiB"),
    (1_024_f64, "KiB"),
];
const DECIMAL: [(f64, &str); 5] = [
    (1_000_000_000_000_000_f64, "PB"),
    (1_000_000_000_000_f64, "TB"),
    (1_000_000_000_f64, "GB"),
    (1_000_000_f64, "MB"),
    (1_000_f64, "KB"),
];
/// Files' English strings for the symbols, in the order `ConvertSizeAbbreviation` replaces them (its dictionary's
/// order): `KiloByteSymbol` … `PetaByteSymbol`, then the bit and the byte symbol both as `ByteSymbol`.
const ABBREVIATIONS: [(&str, &str); 7] =
    [("KB", "KB"), ("MB", "MB"), ("GB", "GB"), ("TB", "TB"), ("PB", "PB"), (BIT_SYMBOL, "B"), (BYTE_SYMBOL, "B")];
/// Files' `ItemSizeBytes` string.
const BYTES_WORD: &str = "bytes";
/// What `ByteSizeLib` writes for no bytes at all, whatever the units.
const ZERO: &str = "0 B";

/// `ByteSizeLib`'s `LargestWholeNumber{Binary,Decimal}{Value,Symbol}`: the largest unit with at least one whole,
/// else bytes, else bits.
fn largest_whole(bytes: f64, units: &[(f64, &'static str); 5]) -> (f64, &'static str) {
    units
        .iter()
        .map(|&(size, symbol)| (bytes / size, symbol))
        .find(|(value, _)| value.abs() >= 1.0)
        .unwrap_or(if bytes.abs() >= 1.0 { (bytes, BYTE_SYMBOL) } else { ((bytes * BITS_IN_BYTE).ceil(), BIT_SYMBOL) })
}

/// `ByteSizeLib`'s `ToString()` (decimal) and `ToBinaryString()`.
fn bytesize_string(bytes: f64, unit: SizeUnit) -> String {
    if bytes == 0.0 {
        return ZERO.to_owned();
    }
    let (value, symbol) = largest_whole(bytes, if unit == SizeUnit::Binary { &BINARY } else { &DECIMAL });
    format!("{} {symbol}", dotnet_format::up_to_two_decimals(value))
}

/// Files' `ConvertSizeAbbreviation`: each `ByteSizeLib` symbol replaced by Files' string for it.
#[must_use]
pub fn convert_size_abbreviation(value: &str) -> String {
    ABBREVIATIONS.iter().fold(value.to_owned(), |text, (symbol, string)| text.replace(symbol, string))
}

#[expect(clippy::cast_precision_loss, reason = "Files passes the size to ByteSizeLib as a double")]
fn as_double(bytes: i64) -> f64 {
    bytes as f64
}

/// Files' `ToSizeString(this long)`.
#[must_use]
pub fn size_string(bytes: i64, unit: SizeUnit) -> String {
    convert_size_abbreviation(&bytesize_string(as_double(bytes), unit))
}

/// Files' `ToLongSizeString(this long)`: the size string, then the exact count of bytes.
#[must_use]
pub fn long_size_string(bytes: i64, unit: SizeUnit) -> String {
    format!("{} ({} {BYTES_WORD})", size_string(bytes, unit), dotnet_format::grouped_whole(as_double(bytes)))
}

/// Files' own `ByteSize` (`Files.App.Data.Models`): a count of bytes from 0 to `i64::MAX`, written in decimal
/// units.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct ByteSize(i64);

impl ByteSize {
    /// The size of `bytes` bytes; `None` above `i64::MAX`, which Files' `ByteSize` rejects.
    #[must_use]
    pub fn new(bytes: u64) -> Option<Self> {
        i64::try_from(bytes).ok().map(Self)
    }

    /// `ShortString`: "1.54 KB".
    #[must_use]
    pub fn short_string(self) -> String {
        let (value, symbol) = largest_whole(as_double(self.0), &DECIMAL);
        format!("{} {}", dotnet_format::up_to_two_decimals(value), convert_size_abbreviation(symbol))
    }

    /// `LongString`: "1.54 KB (1,536 B)".
    #[must_use]
    pub fn long_string(self) -> String {
        format!("{} ({} {BYTE_SYMBOL})", self.short_string(), dotnet_format::grouped_whole(as_double(self.0)))
    }
}

#[cfg(test)]
mod tests {
    use super::{ByteSize, SizeUnit, long_size_string, size_string};

    #[test]
    fn units_follow_the_setting() {
        assert_eq!(size_string(1536, SizeUnit::Binary), "1.5 KiB");
        assert_eq!(size_string(1536, SizeUnit::Decimal), "1.54 KB");
        assert_eq!(size_string(1000, SizeUnit::Binary), "1000 B");
        assert_eq!(size_string(0, SizeUnit::Decimal), "0 B");
        assert_eq!(long_size_string(1024, SizeUnit::Binary), "1 KiB (1,024 bytes)");
    }

    #[test]
    fn files_own_byte_size_is_decimal_and_bounded() {
        assert_eq!(ByteSize::new(1536).map(ByteSize::long_string).as_deref(), Some("1.54 KB (1,536 B)"));
        assert_eq!(ByteSize::new(0).map(ByteSize::short_string).as_deref(), Some("0 B"));
        assert_eq!(ByteSize::new(u64::MAX), None);
    }
}
