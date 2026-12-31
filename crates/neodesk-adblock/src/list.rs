// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The names that are blocked and the names that are allowed.
//!
//! A block list has one name per line. A line that starts with [`EXCEPTION`] is a name that stays reachable although a
//! name above it is blocked.

use std::fs;

use neodesk_core::adblock::{self, Files};

/// Firefox looks this name up to ask whether it may use its own encrypted lookup, which would go around the blocker.
/// "No such name" means that it may not.
const FIREFOX_OWN_LOOKUP: &str = "use-application-dns.net";
/// What an exception in a block list starts with.
pub const EXCEPTION: char = '!';

/// A sorted set of host names in one piece of memory (200,000 names take 5 MB).
#[derive(Debug, Default)]
pub struct Names {
    /// The names, one per line.
    text: String,
    /// Where each name starts in `text`.
    starts: Vec<u32>,
}

impl Names {
    /// The set of `names`.
    #[must_use]
    pub fn new(names: impl IntoIterator<Item = String>) -> Self {
        let mut names: Vec<String> = names.into_iter().collect();
        names.sort_unstable();
        names.dedup();
        let size = names.iter().map(|name| name.len() + 1).sum();
        let mut all = Self { text: String::with_capacity(size), starts: Vec::with_capacity(names.len()) };
        for name in names {
            let Ok(start) = u32::try_from(all.text.len()) else { break };
            all.starts.push(start);
            all.text.push_str(&name);
            all.text.push('\n');
        }
        all
    }

    /// How many names there are.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.starts.len()
    }

    /// Whether there are no names.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.starts.is_empty()
    }

    fn at(&self, start: u32) -> &str {
        self.text[start as usize..].split('\n').next().unwrap_or_default()
    }

    /// The names, sorted.
    pub fn iter(&self) -> impl Iterator<Item = &str> {
        self.text.lines()
    }

    /// Whether `name` itself is here.
    #[must_use]
    pub fn contains(&self, name: &str) -> bool {
        self.starts.binary_search_by(|&start| self.at(start).cmp(name)).is_ok()
    }

    /// Whether `name`, or a name it belongs to (`ads.example.com` belongs to `example.com`), is here.
    #[must_use]
    pub fn cover(&self, name: &str) -> bool {
        let mut rest = Some(name);
        while let Some(part) = rest.filter(|part| part.contains('.')) {
            if self.contains(part) {
                return true;
            }
            rest = part.split_once('.').map(|(_, parent)| parent);
        }
        false
    }
}

/// Both lists.
#[derive(Debug, Default)]
pub struct Lists {
    blocked: Names,
    /// The names the user allows, and the block list's exceptions.
    allowed: Names,
}

impl Lists {
    /// A block list and the user's list of allowed names.
    #[must_use]
    pub fn read(blocked: &str, allowed: &str) -> Self {
        let exceptions = blocked.lines().filter_map(|line| adblock::host_name(line.strip_prefix(EXCEPTION)?));
        Self {
            blocked: Names::new(adblock::names(blocked)),
            allowed: Names::new(exceptions.chain(adblock::names(allowed))),
        }
    }

    /// Read the newest block list that has names, and the allowed names.
    ///
    /// # Errors
    /// No block list can be read, or none has names.
    pub fn load(files: &Files) -> Result<Self, String> {
        let allowed = fs::read_to_string(files.allowed()).unwrap_or_default();
        let blocked = files.blocked();
        blocked
            .iter()
            .filter_map(|path| fs::read_to_string(path).ok())
            .map(|text| Self::read(&text, &allowed))
            .find(|lists| !lists.blocked.is_empty())
            .ok_or_else(|| format!("no block list in {} or {}", blocked[0].display(), blocked[1].display()))
    }

    /// The names on the block list.
    #[must_use]
    pub const fn blocked(&self) -> &Names {
        &self.blocked
    }

    /// The names that are never blocked.
    #[must_use]
    pub const fn allowed(&self) -> &Names {
        &self.allowed
    }

    /// Whether `name` stays reachable whatever is blocked.
    #[must_use]
    pub fn allows(&self, name: &str) -> bool {
        self.allowed.cover(&plain(name))
    }

    /// Whether to answer "no such name" for `name`. A name the user allows is never blocked, nor is anything below it.
    #[must_use]
    pub fn blocks(&self, name: &str) -> bool {
        let name = plain(name);
        !self.allowed.cover(&name) && (name == FIREFOX_OWN_LOOKUP || self.blocked.cover(&name))
    }
}

/// `name` as the lists have it.
fn plain(name: &str) -> String {
    name.trim_end_matches('.').to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_listed_name_and_everything_below_it_is_blocked() {
        let lists = Lists::read("# date: 2026-12-30T12:00:00Z\nads.example\ntrack.shop.example\n", "");
        for name in ["ads.example", "ADS.example.", "a.b.ads.example", "track.shop.example", "x.track.shop.example"] {
            assert!(lists.blocks(name), "{name}");
        }
        for name in ["example", "shop.example", "badads.example", "ads.example.org", "track.example", "", ".", "ads"] {
            assert!(!lists.blocks(name), "{name}");
        }
    }

    #[test]
    fn an_allowed_name_and_everything_below_it_is_never_blocked() {
        let lists = Lists::read("ads.example\nads.shop.example\n", "shop.example\nok.ads.example\n");
        for name in ["ads.shop.example", "x.ads.shop.example", "ok.ads.example", "x.ok.ads.example"] {
            assert!(!lists.blocks(name), "{name}");
        }
        assert!(lists.blocks("ads.example") && lists.blocks("notok.ads.example"));
    }

    #[test]
    fn an_exception_in_the_block_list_stays_reachable() {
        let lists = Lists::read("ads.example\n!img.ads.example\n", "");
        assert!(lists.blocks("ads.example") && lists.blocks("x.ads.example"));
        assert!(!lists.blocks("img.ads.example") && !lists.blocks("a.img.ads.example"));
    }

    #[test]
    fn firefox_keeps_the_systems_lookup() {
        assert!(Lists::read("ads.example", "").blocks("use-application-dns.net"));
        assert!(!Lists::read("ads.example", "use-application-dns.net").blocks("use-application-dns.net"));
    }

    #[test]
    fn a_broken_updated_list_falls_back_to_the_packaged_one() {
        let dir = tempfile::tempdir().unwrap();
        let files = Files::below(dir.path());
        assert!(Lists::load(&files).is_err());
        let [updated, packaged] = files.blocked();
        for (path, text) in
            [(&updated, "# date: 2027-01-01T12:00:00Z\n"), (&packaged, "# date: 2026-12-30T12:00:00Z\nads.example\n")]
        {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        assert_eq!(files.blocked()[0], updated);
        let lists = Lists::load(&files).unwrap();
        assert_eq!((lists.blocked().len(), lists.allowed().len()), (1, 0));
        assert!(lists.blocks("ads.example"));
    }
}
