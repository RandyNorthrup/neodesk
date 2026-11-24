// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

#![allow(clippy::panic, clippy::unwrap_used)] // test helpers: a failure to read the cases is a failed test

//! File Explorer's core answers as Files does, case by case: the cases in `tests/conformance/files_*_cases.json`
//! were written by running Files' own C# under .NET (`tests/conformance/make_files_cases.py`).

use std::cmp::Ordering;
use std::path::Path;

use neodesk_explorer_core::calendar::{Date, LocalTime};
use neodesk_explorer_core::grouping::{self, GroupByDateUnit};
use neodesk_explorer_core::size::{self, ByteSize, SizeUnit};
use neodesk_explorer_core::{names, natural};
use serde_json::Value;

fn cases(name: &str) -> Value {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/conformance").join(name);
    let text = std::fs::read_to_string(&file).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", file.display()))
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_else(|| panic!("not a string: {value}"))
}

fn texts(value: &Value) -> Vec<String> {
    value.as_array().into_iter().flatten().map(|v| text(v).to_owned()).collect()
}

fn sign(ordering: Ordering) -> i64 {
    match ordering {
        Ordering::Less => -1,
        Ordering::Equal => 0,
        Ordering::Greater => 1,
    }
}

#[test]
fn every_pair_of_names_compares_as_files_compares_it() {
    let all = cases("files_natural_sort_cases.json");
    let names = texts(&all["names"]);
    let mut wrong = Vec::new();
    for (row, x) in all["compare"].as_array().unwrap().iter().zip(&names) {
        for (expected, y) in row.as_array().unwrap().iter().zip(&names) {
            let got = sign(natural::compare(x, y));
            if Some(got) != expected.as_i64() {
                wrong.push(format!("{x:?} vs {y:?}: Files {expected}, native {got}"));
            }
        }
    }
    assert!(names.len() * names.len() > 1000, "there are cases");
    assert!(wrong.is_empty(), "{} of {} pairs differ:\n{}", wrong.len(), names.len().pow(2), wrong.join("\n"));
}

#[test]
fn lists_sort_as_files_sorts_them() {
    for list in cases("files_natural_sort_cases.json")["lists"].as_array().unwrap() {
        let mut names = texts(&list["names"]);
        names.sort_by(|x, y| natural::compare(x, y));
        assert_eq!(names, texts(&list["sorted"]));
    }
}

#[test]
fn sizes_are_written_as_files_writes_them() {
    let all = cases("files_size_cases.json");
    let records = all["sizes"].as_array().unwrap();
    assert!(records.len() > 40, "there are cases");
    for case in records {
        let bytes = case["bytes"].as_i64().unwrap();
        assert_eq!(size::size_string(bytes, SizeUnit::Binary), text(&case["binary"]), "{bytes} in binary units");
        assert_eq!(size::size_string(bytes, SizeUnit::Decimal), text(&case["decimal"]), "{bytes} in decimal units");
        assert_eq!(size::long_size_string(bytes, SizeUnit::Binary), text(&case["long_binary"]), "{bytes}");
        assert_eq!(size::long_size_string(bytes, SizeUnit::Decimal), text(&case["long_decimal"]), "{bytes}");
        let model = u64::try_from(bytes).ok().and_then(ByteSize::new);
        assert_eq!(model.map(ByteSize::short_string).as_deref(), case["model_short"].as_str(), "{bytes}");
        assert_eq!(model.map(ByteSize::long_string).as_deref(), case["model_long"].as_str(), "{bytes}");
    }
}

#[test]
fn items_are_grouped_by_size_name_type_and_folder_as_files_groups_them() {
    let all = cases("files_grouping_cases.json");
    for case in all["size"].as_array().unwrap() {
        let bytes = case["bytes"].as_i64().unwrap();
        let group = grouping::size_group(bytes);
        assert_eq!(group.key, text(&case["key"]), "{bytes}");
        assert_eq!(group.text, text(&case["text"]), "{bytes}");
        assert_eq!(group.range, text(&case["range"]), "{bytes}");
        assert_eq!(u64::try_from(group.index).ok(), case["index"].as_u64(), "{bytes}");
        assert_eq!(grouping::size_key(bytes), text(&case["selector_key"]), "{bytes}");
    }
    for case in all["name"].as_array().unwrap() {
        assert_eq!(grouping::name_key(text(&case["name"])), text(&case["key"]), "{case}");
    }
    for case in all["type"].as_array().unwrap() {
        let key = grouping::type_key(
            case["folder"].as_bool().unwrap(),
            case["shortcut"].as_bool().unwrap(),
            text(&case["item_type"]),
            case["extension"].as_str(),
        );
        assert_eq!(key, text(&case["key"]), "{case}");
    }
    for case in all["folder"].as_array().unwrap() {
        assert_eq!(grouping::folder_key(text(&case["path"])), text(&case["key"]), "{case}");
    }
}

/// An ISO 8601 moment with an offset ("2026-11-23T16:00:00+00:00"), as the cases write them.
fn moment(iso: &str) -> LocalTime {
    let number = |range: std::ops::Range<usize>| iso[range].parse::<i64>().unwrap();
    let date = Date {
        year: i32::try_from(number(0..4)).unwrap(),
        month: u8::try_from(number(5..7)).unwrap(),
        day: u8::try_from(number(8..10)).unwrap(),
    };
    let offset = (number(20..22) * 3600 + number(23..25) * 60) * if &iso[19..20] == "-" { -1 } else { 1 };
    let clock = number(11..13) * 3600 + number(14..16) * 60 + number(17..19);
    LocalTime {
        unix_seconds: date.days() * 86_400 + clock - offset,
        utc_offset_seconds: i32::try_from(offset).unwrap(),
    }
}

#[test]
fn dates_are_grouped_as_files_groups_them() {
    let all = cases("files_grouping_cases.json");
    let dates = all["date"].as_array().unwrap();
    assert!(dates.len() > 200, "there are cases");
    for case in dates {
        let unit = match text(&case["unit"]) {
            "Year" => GroupByDateUnit::Year,
            "Month" => GroupByDateUnit::Month,
            "Day" => GroupByDateUnit::Day,
            other => panic!("unit {other}"),
        };
        let label = grouping::time_span_label(moment(text(&case["now"])), moment(text(&case["time"])), unit);
        assert_eq!(label.text, text(&case["text"]), "{case}");
        assert_eq!(label.glyph, text(&case["glyph"]), "{case}");
        assert_eq!(Some(label.index), case["index"].as_i64(), "{case}");
    }
}

#[test]
fn names_are_checked_and_made_as_files_does() {
    let all = cases("files_unique_names_cases.json");
    for case in all["valid"].as_array().unwrap() {
        let name = text(&case["name"]);
        for (streams, expected) in [(false, &case["streams_hidden"]), (true, &case["streams_shown"])] {
            assert_eq!(Some(names::is_valid_for_filename(name, streams)), expected["valid"].as_bool(), "{name:?}");
            assert_eq!(
                Some(names::contains_restricted_characters(name, streams)),
                expected["restricted_characters"].as_bool(),
                "{name:?}"
            );
            assert_eq!(
                Some(names::contains_restricted_file_name(name)),
                expected["restricted_name"].as_bool(),
                "{name:?}"
            );
            assert_eq!(names::filter_restricted_characters(name, streams), text(&expected["filtered"]), "{name:?}");
        }
    }
    for case in all["shortcut"].as_array().unwrap() {
        assert_eq!(
            names::shortcut_name(case["name"].as_str(), case["template"].as_str()),
            text(&case["result"]),
            "{case}"
        );
    }
    for case in all["unique"].as_array().unwrap() {
        let mut taken: std::collections::HashSet<String> = texts(&case["existing"]).into_iter().collect();
        let (created, attempts) = names::unique_copy_name(text(&case["name"]), |name| taken.insert(name.to_owned()));
        assert_eq!(created.as_deref(), case["created"].as_str(), "{}", case["name"]);
        assert_eq!(Some(u64::from(attempts)), case["attempts"].as_u64(), "{}", case["name"]);
    }
}
