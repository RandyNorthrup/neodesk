// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Websites for the launcher: history and bookmarks of Chromium-family browsers, typed addresses, web searches.
//!
//! History and favicons are read from the browsers' own SQLite files with `immutable=1`: the browser keeps them
//! open and locked while it runs, and immutable read-only access neither waits for nor disturbs it. Bookmarks are
//! the JSON files the browser writes (`Bookmarks` and `AccountBookmarks`).
//!
//! [`suggestion_url`] and [`parse_suggestions`] are the only part of NeoDesk that sends anything off the machine:
//! what you type, to Google's public suggestion endpoint, and only when web suggestions are enabled (the launcher
//! fetches it with libsoup). Replies are size-limited, time out, and are parsed defensively; any failure means no
//! suggestions, never an error.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

use fancy_regex::Regex;
use indexmap::IndexMap;
use neodesk_core::pyrepr;
use neodesk_indexer::store::{lower, score as name_score, words as split_words};
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;

/// Config name → (display name, profile root under `$XDG_CONFIG_HOME`).
pub const BROWSERS: [(&str, &str, &str); 5] = [
    ("google-chrome", "Google Chrome", "google-chrome"),
    ("chromium", "Chromium", "chromium"),
    ("brave", "Brave", "BraveSoftware/Brave-Browser"),
    ("vivaldi", "Vivaldi", "vivaldi"),
    ("microsoft-edge", "Microsoft Edge", "microsoft-edge"),
];
/// The search engine's name.
pub const SEARCH_NAME: &str = "Google";
const SEARCH_URL_PREFIX: &str = "https://www.google.com/search?q=";
/// The only address the launcher fetches.
pub const SUGGEST_ENDPOINT: &str = "https://suggestqueries.google.com/complete/search?";
const SUGGEST_QUERY_PREFIX: &str = "client=firefox&q=";
/// At most this many suggestions are shown.
pub const SUGGEST_LIMIT: usize = 4;
/// A suggestion request gives up after this long.
pub const SUGGEST_TIMEOUT: Duration = Duration::from_secs(2);
/// A longer reply is ignored.
pub const SUGGEST_MAX_BYTES: usize = 64 * 1024;
/// Shorter queries are not sent (and do not search websites).
pub const SUGGEST_MIN_CHARS: usize = 2;
/// The user agent of suggestion requests: a generic one, so the request says nothing about the machine.
pub const USER_AGENT: &str = "Mozilla/5.0";
const CANDIDATES: usize = 300;
const PER_HOST: usize = 2;
const BOOKMARK_BONUS: f64 = 20.0;
const PATH_ONLY_MATCH: f64 = 25.0;
const HOST_MATCH_BONUS: f64 = 5.0;
const CHROME_EPOCH_S: f64 = 11_644_473_600.0; // 1601-01-01 to 1970-01-01
const MICROSECONDS: f64 = 1_000_000.0;
const SECONDS_PER_DAY: f64 = 86_400.0;
const NEVER_VISITED_DAYS: f64 = 365.0;
const RECENCY: [(f64, f64); 3] = [(3.0, 12.0), (14.0, 8.0), (60.0, 4.0)]; // (younger than days, bonus)
const FRECENCY_CAP: f64 = 25.0;
const VISIT_WEIGHT: f64 = 5.0;
const TYPED_WEIGHT: f64 = 4.0;
const TYPED_CAP: i64 = 5;
/// The favicon size asked for.
pub const FAVICON_PX: i64 = 64;
const SQLITE_TIMEOUT: Duration = Duration::from_millis(500);
const FILE_SUFFIXES: [&str; 26] = [
    "txt", "md", "py", "sh", "js", "json", "lua", "conf", "png", "jpg", "pdf", "svg", "c", "h", "go", "rs", "toml",
    "yaml", "yml", "css", "html", "log", "csv", "desktop", "service", "so",
];
const LOCAL_PREFIXES: [&str; 4] = ["localhost", "127.", "192.168.", "10."];
const RECORD_END: char = '\n'; // separates haystacks in a profile's joined text; removed from the haystacks themselves
const HISTORY_SQL: &str = "SELECT url, title, visit_count, typed_count, last_visit_time FROM urls \
    WHERE hidden = 0 AND url LIKE 'http%' ORDER BY visit_count DESC";
const FAVICON_SQL: &str = "SELECT b.image_data FROM icon_mapping m JOIN favicon_bitmaps b ON b.icon_id = m.icon_id \
    WHERE m.page_url IN (?, ?) AND length(b.image_data) > 0 ORDER BY m.page_url = ? DESC, abs(b.width - ?) LIMIT 1";
/// Characters whose compatibility form has one of `/?#@:` in it: a host containing one is not a host.
const NETLOC_LOOKALIKES: [char; 19] = [
    '\u{2047}', '\u{2048}', '\u{2049}', '\u{2100}', '\u{2101}', '\u{2105}', '\u{2106}', '\u{2a74}', '\u{fe13}',
    '\u{fe16}', '\u{fe55}', '\u{fe56}', '\u{fe5f}', '\u{fe6b}', '\u{ff03}', '\u{ff0f}', '\u{ff1a}', '\u{ff1f}',
    '\u{ff20}',
];

static URL_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^(https?://\S+|localhost(:\d+)?(/\S*)?|\d{1,3}(\.\d{1,3}){3}(:\d+)?(/\S*)?|[a-z0-9-]+(\.[a-z0-9-]+)*\.[a-z]{2,}(:\d+)?(/\S*)?)$",
    )
    .ok()
});
static SEARCH_PAGES: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^(www\.)?(google\.[a-z.]+|bing\.com|duckduckgo\.com|search\.brave\.com)$").ok());

fn full_match(pattern: &LazyLock<Option<Regex>>, text: &str) -> bool {
    pattern.as_ref().is_some_and(|re| re.is_match(text).unwrap_or(false))
}

/// Python's `str.split(sep, 1)`-style helper: the text after the first `sep`.
fn after<'a>(text: &'a str, sep: &str) -> &'a str {
    text.split_once(sep).map_or("", |(_, rest)| rest)
}

/// The URL to open when `query` is a web address, else None (`notes.md` is a file name, not a site).
#[must_use]
pub fn typed_address(query: &str) -> Option<String> {
    let text = pyrepr::strip(query);
    if text.contains(' ') || !full_match(&URL_RE, text) {
        return None;
    }
    let suffix = text.rsplit('.').next().unwrap_or(text);
    if !text.contains("://") && !text.contains('/') && FILE_SUFFIXES.contains(&lower(suffix).as_str()) {
        return None;
    }
    if text.contains("://") {
        return Some(text.to_owned());
    }
    let scheme = if LOCAL_PREFIXES.iter().any(|p| text.starts_with(p)) { "http://" } else { "https://" };
    Some(format!("{scheme}{text}"))
}

/// Python's `urllib.parse.quote(text, safe)`: UTF-8 bytes outside the always-safe set as `%XX`.
#[must_use]
pub fn quote(text: &str, safe: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        let c = char::from(byte);
        if byte.is_ascii_alphanumeric() || "_.-~".contains(c) || (byte.is_ascii() && safe.contains(c)) {
            out.push(c);
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

/// Python's `urllib.parse.quote_plus(text)`: spaces as `+`, everything else but the safe set as `%XX`.
#[must_use]
pub fn quote_plus(text: &str) -> String {
    quote(text, " ").replace(' ', "+")
}

/// The web-search URL for `query`.
#[must_use]
pub fn search_url(query: &str) -> String {
    format!("{SEARCH_URL_PREFIX}{}", quote_plus(pyrepr::strip(query)))
}

/// The suggestion request for `query`, or None when it is too short to send.
#[must_use]
pub fn suggestion_url(query: &str) -> Option<String> {
    let text = pyrepr::strip(query);
    (text.chars().count() >= SUGGEST_MIN_CHARS)
        .then(|| format!("{SUGGEST_ENDPOINT}{SUGGEST_QUERY_PREFIX}{}", quote(text, "/")))
}

/// The suggestions in a reply for `query`: `[query, [suggestion, ...]]`; anything unexpected means none.
#[must_use]
pub fn parse_suggestions(query: &str, body: &[u8]) -> Vec<String> {
    let text = pyrepr::strip(query);
    if body.len() > SUGGEST_MAX_BYTES {
        return Vec::new();
    }
    let Ok(data) = serde_json::from_str::<Value>(&String::from_utf8_lossy(body)) else { return Vec::new() };
    let Some(Value::Array(found)) = data.as_array().filter(|items| items.len() >= 2).map(|items| &items[1]) else {
        return Vec::new();
    };
    let typed = lower(text);
    found
        .iter()
        .filter_map(Value::as_str)
        .filter(|s| !pyrepr::strip(s).is_empty() && lower(pyrepr::strip(s)) != typed)
        .take(SUGGEST_LIMIT)
        .map(str::to_owned)
        .collect()
}

// ---------------------------------------------------------------------------------------------------------------
// URLs, split as urllib.parse.urlsplit splits them.

/// A URL's parts, as `urlsplit` gives them.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Split {
    /// Lower-cased scheme.
    pub scheme: String,
    /// `user@host:port`.
    pub netloc: String,
    /// The path.
    pub path: String,
    /// After `?`.
    pub query: String,
    /// After `#`.
    pub fragment: String,
}

fn is_c0_or_space(c: char) -> bool {
    c <= ' '
}

fn check_bracketed_host(hostname: &str) -> bool {
    if let Some(rest) = hostname.strip_prefix('v') {
        let Some((version, address)) = rest.split_once('.') else { return false };
        return !version.is_empty() && version.chars().all(|c| c.is_ascii_hexdigit()) && !address.is_empty();
    }
    let address = hostname.split_once('%').map_or(hostname, |(a, _)| a);
    address.parse::<std::net::Ipv6Addr>().is_ok()
}

fn check_bracketed_netloc(netloc: &str) -> bool {
    let host_port = netloc.rsplit_once('@').map_or(netloc, |(_, h)| h);
    match host_port.split_once('[') {
        Some((before, bracketed)) => {
            if !before.is_empty() {
                return false;
            }
            let (hostname, port) = bracketed.split_once(']').unwrap_or((bracketed, ""));
            (port.is_empty() || port.starts_with(':')) && check_bracketed_host(hostname)
        }
        None => check_bracketed_host(host_port.split_once(':').map_or(host_port, |(h, _)| h)),
    }
}

/// `urllib.parse.urlsplit(url)`; None where it raises `ValueError` (a broken IPv6 host, a look-alike character).
#[must_use]
pub fn urlsplit(url: &str) -> Option<Split> {
    let mut rest: String = url.trim_start_matches(is_c0_or_space).chars().filter(|c| !"\t\r\n".contains(*c)).collect();
    let mut split = Split::default();
    if let Some(colon) = rest.find(':')
        && colon > 0
        && rest.starts_with(|c: char| c.is_ascii_alphabetic())
        && rest[..colon].chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
    {
        split.scheme = rest[..colon].to_ascii_lowercase();
        rest = rest.split_off(colon + 1);
    }
    if let Some(after_slashes) = rest.strip_prefix("//") {
        let end = after_slashes.find(['/', '?', '#']).unwrap_or(after_slashes.len());
        after_slashes[..end].clone_into(&mut split.netloc);
        let tail = after_slashes[end..].to_owned();
        rest = tail;
        let (open, close) = (split.netloc.contains('['), split.netloc.contains(']'));
        if open != close || (open && !check_bracketed_netloc(&split.netloc)) {
            return None;
        }
    }
    if let Some((before, fragment)) = rest.split_once('#') {
        fragment.clone_into(&mut split.fragment);
        let kept = before.to_owned();
        rest = kept;
    }
    if let Some((before, query)) = rest.split_once('?') {
        query.clone_into(&mut split.query);
        let kept = before.to_owned();
        rest = kept;
    }
    split.path = rest;
    let bare: String = split.netloc.chars().filter(|c| !"@:#?".contains(*c)).collect();
    if bare.chars().any(|c| NETLOC_LOOKALIKES.contains(&c)) {
        return None;
    }
    Some(split)
}

impl Split {
    /// `SplitResult.hostname`: lower-cased (not an IPv6 zone), without brackets, user or port; "" for none.
    #[must_use]
    pub fn hostname(&self) -> String {
        let info = self.netloc.rsplit_once('@').map_or(self.netloc.as_str(), |(_, h)| h);
        let host = match info.split_once('[') {
            Some((_, bracketed)) => bracketed.split_once(']').map_or(bracketed, |(h, _)| h),
            None => info.split_once(':').map_or(info, |(h, _)| h),
        };
        match host.split_once('%') {
            Some((address, zone)) => format!("{}%{zone}", lower(address)),
            None => lower(host),
        }
    }
}

/// (host, path, query) exactly as `urlsplit` gives them; a URL `urlsplit` refuses has none of them.
///
/// Plain http(s) URLs take a fast path (history has tens of thousands of them): the same answer without the
/// general parser.
#[must_use]
pub fn split_url(url: &str) -> (String, String, String) {
    let unsafe_char = |c: char| "\t\r\n[]".contains(c);
    if (url.starts_with("http://") || url.starts_with("https://")) && !url.chars().any(unsafe_char) {
        let rest = after(url, "://");
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let (netloc, tail) = rest.split_at(end);
        if netloc.is_ascii() {
            let tail = tail.split_once('#').map_or(tail, |(t, _)| t);
            let (path, query) = tail.split_once('?').unwrap_or((tail, ""));
            let host_port = netloc.rsplit_once('@').map_or(netloc, |(_, h)| h);
            let host = host_port.split_once(':').map_or(host_port, |(h, _)| h).to_ascii_lowercase();
            return (host, path.to_owned(), query.to_owned());
        }
    }
    urlsplit(url).map_or_else(Default::default, |parts| (parts.hostname(), parts.path, parts.query))
}

/// The host without `www.`.
#[must_use]
pub fn host_of(url: &str) -> String {
    let (host, _, _) = split_url(url);
    host.strip_prefix("www.").map(str::to_owned).unwrap_or(host)
}

/// The same page whatever the scheme, `www.`, fragment or trailing slash.
#[must_use]
pub fn page_key(url: &str) -> String {
    let (host, path, query) = split_url(url);
    format!("{}{}?{query}", host.strip_prefix("www.").unwrap_or(&host), path.trim_end_matches('/'))
}

/// Whether `url` is a results page of a search engine (old searches are not "websites").
#[must_use]
pub fn is_search_page(url: &str) -> bool {
    let (host, path, _) = split_url(url);
    full_match(&SEARCH_PAGES, &host) && ["/search", "", "/html"].contains(&path.trim_end_matches('/'))
}

// ---------------------------------------------------------------------------------------------------------------
// History and bookmarks.

/// A page from history or bookmarks.
#[derive(Debug, Clone, PartialEq)]
pub struct Site {
    /// Its address.
    pub url: String,
    /// Its title.
    pub title: String,
    /// How well it matched the query.
    pub match_score: f64,
    /// Visits, recency or the bookmark bonus.
    pub bonus: f64,
    /// The browser profile it came from.
    pub profile: PathBuf,
    /// A bookmark rather than history.
    pub bookmarked: bool,
    /// Its host without `www.`.
    pub host: String,
}

impl Site {
    fn new(url: String, title: String, match_score: f64, bonus: f64, profile: PathBuf, bookmarked: bool) -> Self {
        let host = host_of(&url);
        Self { url, title, match_score, bonus, profile, bookmarked, host }
    }

    /// Match plus visits/recency/bookmark bonus.
    #[must_use]
    pub fn score(&self) -> f64 {
        self.match_score + self.bonus
    }
}

/// What the websites are read from, as the file system has it: each profile's history and bookmarks files (their
/// modification time and size, or absent). The same stamp means the same files, so reading them again would give
/// the same websites.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stamp(Vec<(PathBuf, Option<(std::time::SystemTime, u64)>)>);

/// The files of `profile_dirs` that websites are read from (the history with its write-ahead log, the bookmarks).
#[must_use]
pub fn stamp(profile_dirs: &[PathBuf]) -> Stamp {
    let mut files = Vec::new();
    for profile in profile_dirs {
        for name in ["History", "History-wal", "Bookmarks", "AccountBookmarks"] {
            let path = profile.join(name);
            let seen = fs::metadata(&path).ok().and_then(|m| Some((m.modified().ok()?, m.len())));
            files.push((path, seen));
        }
    }
    Stamp(files)
}

/// Every profile folder of the chosen installed browsers, each browser's last used first.
#[must_use]
pub fn profiles(config_home: &Path, browsers: &[String]) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for name in browsers {
        let Some((_, _, folder)) = BROWSERS.iter().find(|(key, _, _)| key == name) else { continue };
        let root = config_home.join(folder);
        let state = fs::read_to_string(root.join("Local State"))
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .and_then(|state| state.as_object().map(|s| s.get("profile").cloned().unwrap_or(Value::Null)));
        let names = match state {
            Some(Value::Object(profile)) => {
                let mut names: Vec<String> = match profile.get("info_cache") {
                    None => Vec::new(),
                    Some(Value::Object(cache)) => cache.keys().cloned().collect(),
                    Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
                    Some(Value::String(text)) => text.chars().map(String::from).collect(),
                    Some(_) => vec!["Default".to_owned()],
                };
                let last = profile.get("last_used").and_then(Value::as_str).map(str::to_owned);
                names.sort_by_key(|n| Some(n) != last.as_ref());
                names
            }
            Some(Value::Null) => Vec::new(),
            _ => vec!["Default".to_owned()],
        };
        found.extend(names.iter().map(|n| root.join(n)).filter(|p| p.is_dir()));
    }
    found
}

fn readonly(path: &Path) -> rusqlite::Result<Connection> {
    let uri = format!("file:{}?immutable=1", quote(&path.to_string_lossy(), "/"));
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(uri, flags)?;
    conn.busy_timeout(SQLITE_TIMEOUT)?;
    Ok(conn)
}

fn walk_bookmarks(node: &Value, found: &mut Vec<(String, String)>) {
    let Value::Object(map) = node else { return };
    if let Some(Value::String(url)) = map.get("url")
        && map.get("type").and_then(Value::as_str) == Some("url")
        && (url.starts_with("http://") || url.starts_with("https://"))
    {
        let name = match map.get("name") {
            Some(Value::String(name)) if !name.is_empty() => name.clone(),
            Some(value) if neodesk_core::pyvalue::truthy(value) => neodesk_core::pyvalue::to_str(value),
            _ => url.clone(),
        };
        found.push((url.clone(), name));
    }
    if let Some(Value::Array(children)) = map.get("children") {
        for child in children {
            walk_bookmarks(child, found);
        }
    }
}

fn bookmarks(profile: &Path) -> Vec<(String, String)> {
    let mut found = Vec::new();
    for name in ["Bookmarks", "AccountBookmarks"] {
        let Some(data) =
            fs::read_to_string(profile.join(name)).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok())
        else {
            continue;
        };
        if let Some(Value::Object(roots)) = data.get("roots") {
            for root in roots.values() {
                walk_bookmarks(root, &mut found);
            }
        }
    }
    found
}

fn match_lowered(words: &[&str], query: &str, title: &str, title_l: &str, url: &str, url_l: &str) -> f64 {
    if !words.iter().all(|w| title_l.contains(w) || url_l.contains(w)) {
        return 0.0;
    }
    let host = lower(&host_of(url));
    let by_title = if words.iter().all(|w| title_l.contains(w)) { name_score(title, words, query) } else { 0.0 };
    let by_host =
        if words.iter().all(|w| host.contains(w)) { name_score(&host, words, query) + HOST_MATCH_BONUS } else { 0.0 };
    let best = by_title.max(by_host);
    if best == 0.0 { PATH_ONLY_MATCH } else { best }
}

/// How well a page matches: title, then host, then anywhere in the URL; 0 if a word is missing.
fn match_page(words: &[&str], query: &str, title: &str, url: &str) -> f64 {
    match_lowered(words, query, title, &lower(title), url, &lower(url))
}

fn weight(visits: i64, typed: i64) -> f64 {
    #[allow(clippy::cast_precision_loss)] // visit counts
    let (visits, typed) = (visits as f64, typed.min(TYPED_CAP) as f64);
    FRECENCY_CAP.min(VISIT_WEIGHT * (1.0 + visits).log2() + TYPED_WEIGHT * typed)
}

fn recency(last_visit: i64, now: f64) -> f64 {
    #[allow(clippy::cast_precision_loss)] // microseconds since 1601 fit a double to well under a second
    let age_days = if last_visit == 0 {
        NEVER_VISITED_DAYS
    } else {
        0f64.max((now - (last_visit as f64 / MICROSECONDS - CHROME_EPOCH_S)) / SECONDS_PER_DAY)
    };
    RECENCY.iter().find(|(days, _)| age_days < *days).map_or(0.0, |(_, bonus)| *bonus)
}

/// The first `count` characters of `text` (Python slices by characters).
fn chars_prefix(text: &str, count: usize) -> &str {
    text.char_indices().nth(count).map_or(text, |(i, _)| &text[..i])
}

/// The characters of `text` from `start` on.
fn chars_from(text: &str, start: usize) -> &str {
    text.char_indices().nth(start).map_or("", |(i, _)| &text[i..])
}

#[derive(Debug, Clone)]
struct Visit {
    url: String,
    title: String,
    weight: f64,
    last: i64,
    haystack: String, // lower-case "title url", what words are matched against
}

impl Visit {
    /// The lower-case title: the start of the haystack (as long as the title, in characters).
    fn title_l(&self) -> &str {
        chars_prefix(&self.haystack, self.title.chars().count())
    }

    /// The lower-case URL: the end of the haystack.
    fn url_l(&self) -> &str {
        chars_from(&self.haystack, self.title.chars().count() + 1)
    }
}

fn load_history(path: &Path) -> Vec<Visit> {
    let rows = readonly(path).and_then(|conn| {
        let mut statement = conn.prepare(HISTORY_SQL)?;
        let rows = statement
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, i64>(4)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>();
        #[allow(clippy::let_and_return)] // the rows borrow the statement, which must outlive them
        rows
    });
    let Ok(rows) = rows else { return Vec::new() };
    rows.into_iter()
        .map(|(url, title, visits, typed, last)| {
            let title = title.unwrap_or_default();
            // lower("title url"), built without the joined copy: lowering each part apart gives the same text (the
            // space between them is no letter, so a final sigma reads the same either way).
            let mut haystack = lower(&title);
            haystack.push(' ');
            haystack.push_str(&lower(&url));
            if haystack.contains(RECORD_END) {
                haystack = haystack.replace(RECORD_END, " ");
            }
            let title = if title.contains(RECORD_END) { title.replace(RECORD_END, " ") } else { title };
            Visit { title, weight: weight(visits, typed), last, haystack, url }
        })
        .collect()
}

/// A profile's visits, most visited first, with every haystack joined into one text for fast scanning.
#[derive(Debug, Clone)]
struct History {
    visits: Vec<Visit>,
    text: String,
    starts: Vec<usize>, // where each visit's haystack begins in `text` (bytes)
}

impl History {
    fn of(visits: Vec<Visit>) -> Self {
        let mut starts = Vec::with_capacity(visits.len());
        let mut text = String::new();
        for (i, visit) in visits.iter().enumerate() {
            if i > 0 {
                text.push(RECORD_END);
            }
            starts.push(text.len());
            text.push_str(&visit.haystack);
        }
        Self { visits, text, starts }
    }

    /// Visits whose haystack has every word, in order (the longest word is found in the joined text).
    fn containing<'a>(&'a self, words: &[&'a str]) -> impl Iterator<Item = &'a Visit> + 'a {
        let mut ordered: Vec<&str> = words.to_vec();
        ordered.sort_by_key(|w| std::cmp::Reverse(w.chars().count())); // stable, as sorted(reverse=True) is
        let first = ordered.first().copied().unwrap_or("");
        let rest: Vec<&str> = ordered.iter().skip(1).copied().collect();
        let mut position = self.text.find(first);
        std::iter::from_fn(move || {
            while let Some(found) = position {
                let index = self.starts.partition_point(|s| *s <= found) - 1;
                let visit = &self.visits[index];
                let following = index + 1;
                position = self.starts.get(following).and_then(|&s| self.text[s..].find(first).map(|p| p + s));
                if rest.iter().all(|w| visit.haystack.contains(w)) {
                    return Some(visit);
                }
            }
            None
        })
    }
}

/// Searches history and bookmarks of the given profiles.
///
/// History is read once (most visited first) when the launcher opens and filtered in memory.
#[derive(Debug, Clone)]
pub struct Websites {
    history: Vec<(PathBuf, History)>,
    bookmarks: Vec<(PathBuf, Vec<(String, String)>)>,
}

impl Websites {
    /// Read the history and bookmarks of each profile (missing files are skipped).
    #[must_use]
    pub fn new(profile_dirs: &[PathBuf]) -> Self {
        let mut history: Vec<(PathBuf, History)> = Vec::new();
        for profile in profile_dirs.iter().filter(|p| p.join("History").exists()) {
            let loaded = History::of(load_history(&profile.join("History")));
            match history.iter_mut().find(|(p, _)| p == profile) {
                Some(entry) => entry.1 = loaded,
                None => history.push((profile.clone(), loaded)),
            }
        }
        let mut marks: Vec<(PathBuf, Vec<(String, String)>)> = Vec::new();
        for profile in profile_dirs {
            let loaded = bookmarks(profile);
            match marks.iter_mut().find(|(p, _)| p == profile) {
                Some(entry) => entry.1 = loaded,
                None => marks.push((profile.clone(), loaded)),
            }
        }
        Self { history, bookmarks: marks }
    }

    fn history_sites(&self, words: &[&str], joined: &str, now: f64) -> Vec<Site> {
        let mut found = Vec::new();
        for (profile, history) in &self.history {
            for (candidates, visit) in history.containing(words).enumerate() {
                let score = match_lowered(words, joined, &visit.title, visit.title_l(), &visit.url, visit.url_l());
                if score != 0.0 {
                    let bonus = visit.weight + recency(visit.last, now);
                    let title = if visit.title.is_empty() { host_of(&visit.url) } else { visit.title.clone() };
                    found.push(Site::new(visit.url.clone(), title, score, bonus, profile.clone(), false));
                }
                if candidates + 1 >= CANDIDATES {
                    break;
                }
            }
        }
        found
    }

    fn bookmark_sites(&self, words: &[&str], joined: &str) -> Vec<Site> {
        let mut found = Vec::new();
        for (profile, marks) in &self.bookmarks {
            for (url, title) in marks {
                let score = match_page(words, joined, title, url);
                if score != 0.0 {
                    found.push(Site::new(url.clone(), title.clone(), score, BOOKMARK_BONUS, profile.clone(), true));
                }
            }
        }
        found
    }

    /// Pages matching every word, best first, at most two per site, scored at `now` (Unix seconds).
    #[must_use]
    pub fn search(&self, query: &str, limit: usize, now: f64) -> Vec<Site> {
        let lowered = lower(query);
        let words = split_words(&lowered);
        if words.is_empty() || pyrepr::strip(query).chars().count() < SUGGEST_MIN_CHARS {
            return Vec::new();
        }
        let joined = words.join(" ");
        let mut best: IndexMap<String, Site> = IndexMap::new();
        for site in self.history_sites(&words, &joined, now).into_iter().chain(self.bookmark_sites(&words, &joined)) {
            let key = page_key(&site.url);
            if !is_search_page(&site.url) && best.get(&key).is_none_or(|kept| kept.score() < site.score()) {
                best.insert(key, site);
            }
        }
        let mut sorted: Vec<Site> = best.into_values().collect();
        sorted.sort_by(|a, b| {
            b.score()
                .partial_cmp(&a.score())
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.url.chars().count().cmp(&b.url.chars().count()))
        });
        let mut ranked = Vec::new();
        let mut per_host: HashMap<String, usize> = HashMap::new();
        for site in sorted {
            let shown = per_host.entry(site.host.clone()).or_insert(0);
            if *shown < PER_HOST {
                *shown += 1;
                ranked.push(site);
            }
            if ranked.len() >= limit {
                break;
            }
        }
        ranked
    }

    /// PNG bytes of the site's favicon from the browser cache, or None.
    #[must_use]
    pub fn favicon(site: &Site) -> Option<Vec<u8>> {
        let parts = urlsplit(&site.url)?;
        let root = format!("{}://{}/", parts.scheme, parts.netloc);
        let conn = readonly(&site.profile.join("Favicons")).ok()?;
        conn.query_row(FAVICON_SQL, rusqlite::params![site.url, root, site.url, FAVICON_PX], |row| {
            row.get::<_, Vec<u8>>(0)
        })
        .ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_addresses_are_recognised_and_file_names_are_not() {
        assert_eq!(typed_address("example.com").as_deref(), Some("https://example.com"));
        assert_eq!(typed_address("localhost:8080/x").as_deref(), Some("http://localhost:8080/x"));
        assert_eq!(typed_address("192.168.1.1").as_deref(), Some("http://192.168.1.1"));
        assert_eq!(typed_address("https://a.b/c d"), None);
        assert_eq!(typed_address("notes.md"), None);
        assert_eq!(typed_address("Example.COM").as_deref(), Some("https://Example.COM"));
        assert_eq!(typed_address("plain words"), None);
    }

    #[test]
    fn urls_split_as_urllib_splits_them() {
        assert_eq!(page_key("https://www.Example.com/a/?q=1#top"), "example.com/a?q=1");
        assert_eq!(host_of("HTTPS://WWW.Example.COM:80/a"), "example.com");
        assert_eq!(host_of("http://user@[::1]:8/x"), "::1");
        assert_eq!(host_of("http://exa\tmple.com/p"), "example.com");
        assert_eq!(split_url("http://[bad/x"), (String::new(), String::new(), String::new()));
        assert!(is_search_page("https://www.google.com/search?q=x"));
        assert!(!is_search_page("https://www.google.com/maps"));
        assert_eq!(search_url(" a b/c "), "https://www.google.com/search?q=a+b%2Fc");
        assert_eq!(
            suggestion_url("café au").as_deref(),
            Some("https://suggestqueries.google.com/complete/search?client=firefox&q=caf%C3%A9%20au")
        );
        assert_eq!(suggestion_url("a"), None);
    }

    #[test]
    fn suggestions_are_parsed_defensively() {
        let body = br#"["brow",["brow","browser","  ","brown",3,"brows","more"]]"#;
        assert_eq!(parse_suggestions("brow", body), ["browser", "brown", "brows", "more"]);
        assert_eq!(parse_suggestions("brow", b"{}"), Vec::<String>::new());
        assert_eq!(parse_suggestions("brow", b"[\"brow\"]"), Vec::<String>::new());
        assert_eq!(parse_suggestions("brow", &vec![b' '; SUGGEST_MAX_BYTES + 1]), Vec::<String>::new());
    }
}
