// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The weekly update of the block list: `AdGuard`'s DNS filter, reduced to plain names.

use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
use std::process::Command;

use neodesk_core::adblock::{self, Files};

use crate::list::{EXCEPTION, Lists, Names};

const CURL: &str = "/usr/bin/curl";
/// Where the block list comes from (GPL-3.0, <https://github.com/AdguardTeam/AdGuardSDNSFilter>).
pub const SOURCE: &str = "https://adguardteam.github.io/AdGuardSDNSFilter/Filters/filter.txt";
/// Seconds a download may take.
const DOWNLOAD_LIMIT: &str = "300";
/// Bytes a download may have (the list has 5 MB).
const SIZE_LIMIT: &str = "50000000";
/// A list with fewer names than this is broken.
const FEWEST_NAMES: usize = 50_000;
/// The comments below the date in a list.
const ABOUT: &str = "\
# AdGuard DNS filter, https://github.com/AdguardTeam/AdGuardSDNSFilter
# License: GPL-3.0. Changed by NeoDesk: only plain names, without those that another name covers.
";
/// Names that people and NeoDesk need: a list that blocks one of them is broken.
const NEEDED: [&str; 24] = [
    "neodesk-updates.objectipy.workers.dev",
    "raw.githubusercontent.com",
    "objects.githubusercontent.com",
    "adguardteam.github.io",
    "geo.mirror.pkgbuild.com",
    "ping.archlinux.org",
    "dl.flathub.org",
    "cdn.winget.microsoft.com",
    "login.microsoftonline.com",
    "accounts.google.com",
    "www.googleapis.com",
    "fonts.gstatic.com",
    "www.youtube.com",
    "www.google.co.uk",
    "www.amazon.co.jp",
    "appleid.apple.com",
    "www.icloud.com",
    "www.facebook.com",
    "www.wikipedia.org",
    "cdn.jsdelivr.net",
    "cdnjs.cloudflare.com",
    "d111111abcdef8.cloudfront.net",
    "example.s3.amazonaws.com",
    "example.herokuapp.com",
];

/// What one line of a filter means for lookups.
#[derive(Debug, PartialEq, Eq)]
enum Rule<'a> {
    Block(&'a str),
    Except(&'a str),
    /// Takes the `Block` rule for this name out again.
    Cancel(&'a str),
}

/// Read a line of `AdGuard`'s filter. Only the rules that name a host whole are used; patterns (`ads*.example`),
/// regular expressions and comments, less than one in 200 lines, are left out.
fn rule(line: &str) -> Option<Rule<'_>> {
    let line = line.trim();
    if let Some(rest) = line.strip_prefix("@@||") {
        return rest.strip_suffix("^|").or_else(|| rest.strip_suffix('^')).map(Rule::Except);
    }
    if let Some(rest) = line.strip_suffix("$badfilter") {
        let name = rest.strip_prefix("||").unwrap_or(rest);
        return Some(Rule::Cancel(name.strip_suffix('^').unwrap_or(name)));
    }
    let rest = line.strip_prefix("||")?;
    let rest = rest.strip_suffix("$important").unwrap_or(rest);
    rest.strip_suffix('^').map(Rule::Block)
}

/// Turn `AdGuard`'s filter into a block list.
///
/// # Errors
/// The filter has no date.
pub fn block_list(filter: &str) -> Result<String, String> {
    let mut list = filter
        .lines()
        .find_map(|line| line.strip_prefix("! Last modified: "))
        .and_then(|time| adblock::date_line(time.trim()))
        .ok_or("the list has no date")?;
    let (mut blocked, mut excepted, mut canceled) = (Vec::new(), Vec::new(), Vec::new());
    for rule in filter.lines().filter_map(rule) {
        let (to, name) = match rule {
            Rule::Block(name) => (&mut blocked, name),
            Rule::Except(name) => (&mut excepted, name),
            Rule::Cancel(name) => (&mut canceled, name),
        };
        to.extend(adblock::host_name(name));
    }
    let canceled = Names::new(canceled);
    let blocked = Names::new(blocked.into_iter().filter(|name| !canceled.contains(name)));
    let covered = |name: &str| name.split_once('.').is_some_and(|(_, parent)| blocked.cover(parent));
    list.push('\n');
    list.push_str(ABOUT);
    for name in Names::new(excepted).iter().filter(|name| blocked.cover(name)) {
        list.push(EXCEPTION);
        list.push_str(name);
        list.push('\n');
    }
    for name in blocked.iter().filter(|name| !covered(name)) {
        list.push_str(name);
        list.push('\n');
    }
    Ok(list)
}

/// Whether `list` can replace the one in use, which has `now` names.
fn check(list: &str, now: usize) -> Result<usize, String> {
    let lists = Lists::read(list, "");
    let names = lists.blocked().len();
    if names < FEWEST_NAMES.max(now / 2) {
        return Err(format!("the new list has only {names} names (the one in use has {now})"));
    }
    match NEEDED.iter().find(|name| lists.blocks(name)) {
        Some(name) => Err(format!("the new list blocks {name}")),
        None => Ok(names),
    }
}

/// Write `list` so that a reader sees the old list or the new one, also after a power loss.
fn replace(path: &Path, list: &str) -> std::io::Result<()> {
    let new = path.with_extension("new");
    let mut file = File::create(&new)?;
    file.write_all(list.as_bytes())?;
    file.sync_all()?;
    fs::rename(&new, path)
}

/// Fetch `source`, check it, and make it the block list. Returns how many names it has.
///
/// # Errors
/// The download failed, or the new list is broken; the list in use stays.
pub fn run(files: &Files, source: &str) -> Result<usize, String> {
    let out = Command::new(CURL)
        .args(["--fail", "--silent", "--show-error", "--location", "--compressed"])
        .args(["--proto", "=https,file", "--proto-redir", "=https"])
        .args(["--max-time", DOWNLOAD_LIMIT, "--max-filesize", SIZE_LIMIT, "--", source])
        .output()
        .map_err(|err| format!("{CURL}: {err}"))?;
    if !out.status.success() {
        return Err(format!("the download failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    let filter = String::from_utf8(out.stdout).map_err(|_| "the list isn't text".to_owned())?;
    let list = block_list(&filter)?;
    let now = Lists::load(files).map_or(0, |lists| lists.blocked().len());
    let names = check(&list, now)?;
    let path = files.updated();
    replace(&path, &list).map_err(|err| format!("{}: {err}", path.display()))?;
    Ok(names)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILTER: &str = "\
! Title: AdGuard DNS filter
! Last modified: 2026-12-31T02:12:00.781Z
||ads.example^
||x.ads.example^
||Track.shop.example^$important
||wrong.example^
||wrong.example^$badfilter
||ads*.pattern.example^
||half.example.
/^ads[0-9]/
@@||ok.ads.example^|
@@||nothing.blocked.example^
0.0.0.0 hosts.example
";

    #[test]
    fn a_filter_becomes_a_short_list_of_names() {
        let list = block_list(FILTER).unwrap();
        let expected =
            format!("# date: 2026-12-31T02:12:00.781Z\n{ABOUT}!ok.ads.example\nads.example\ntrack.shop.example\n");
        assert_eq!(list, expected);
        assert!(block_list("||ads.example^\n").is_err(), "no date");
    }

    /// A list of `count` names and `extra`.
    fn long(count: usize, extra: &str) -> String {
        let names = (0..count).map(|n| format!("n{n}.example\n")).collect::<Vec<_>>().concat();
        format!("{names}{extra}")
    }

    #[test]
    fn a_broken_list_is_refused() {
        assert_eq!(check(&long(FEWEST_NAMES, ""), 0), Ok(FEWEST_NAMES));
        assert!(check(&long(FEWEST_NAMES - 1, ""), 0).unwrap_err().contains("only"));
        assert!(check(&long(FEWEST_NAMES, ""), FEWEST_NAMES * 2 + 2).unwrap_err().contains("only"));
        for needed in ["google.com", "co.uk", "cloudfront.net", "workers.dev", "www.youtube.com"] {
            let refused = check(&long(FEWEST_NAMES, needed), 0).unwrap_err();
            assert!(refused.contains("blocks"), "{needed}: {refused}");
        }
    }
}
