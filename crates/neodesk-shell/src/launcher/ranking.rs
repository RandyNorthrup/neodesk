// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Turning a query into the launcher's sections: TOP HIT, APPLICATIONS, WEBSITES, FOLDERS, FILES, WEB SEARCH.
//!
//! Apps get a bonus so an app named like the query wins close calls (as in Spotlight); websites count part of their
//! visit/bookmark bonus; things you open often rank higher (usage counts in the state folder).

use std::path::Path;

use gio::prelude::*;
use neodesk_core::compositor::{self, Window as CompositorWindow};
use neodesk_core::desktop_entries::App;
use neodesk_indexer::store::{self, Hit, IndexState, lower, score as store_score, words as split_words};

use super::calculator;
use super::convert;
use super::web::{self, Site, Websites};
use crate::state::Usage;

/// Candidates read from the file index.
pub const FILE_CANDIDATES: usize = 60;
/// Apps win close calls.
pub const APP_BONUS: f64 = 20.0;
/// Every word starting a word of the app's name scores this at least.
pub const APP_WORD_START_SCORE: f64 = 80.0;
/// An app matching on a field no single word matches.
pub const APP_FALLBACK_SCORE: f64 = 25.0;
/// The part of a website's visit/bookmark bonus that counts.
pub const SITE_BONUS_WEIGHT: f64 = 0.3;
/// A website's path is shortened past this many characters.
pub const SITE_PATH_CHARS: usize = 36;
/// File types longer than this read "File".
pub const MAX_EXTENSION_CHARS: usize = 5;
const SPECIAL_FOLDER_ICONS: [(&str, &str); 6] = [
    ("Downloads", "folder-download"),
    ("Pictures", "folder-pictures"),
    ("Music", "folder-music"),
    ("Videos", "folder-videos"),
    ("Documents", "folder-documents"),
    ("Desktop", "user-desktop"),
];

/// At most this many rows of a kind.
#[must_use]
pub fn limit(kind: &str) -> usize {
    match kind {
        "app" => 6,
        "site" | "dir" => 5,
        "file" => 8,
        _ => 0,
    }
}

/// What a row is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// An installed app.
    App,
    /// A page from history or bookmarks.
    Site,
    /// A typed web address.
    Url,
    /// A web search.
    Search,
    /// A folder.
    Dir,
    /// A file.
    File,
    /// The calculator's answer (or unit conversion).
    Calc,
    /// A running Hyprland window (Enter focuses it).
    Window,
    /// A built-in desktop quick action (emoji, colour picker, clipboard, overview, snap, store, lock, keyboard).
    Action,
    /// A message (the file index is not ready); not selectable.
    Notice,
}

impl Kind {
    /// The reference's name for it.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::App => "app",
            Self::Site => "site",
            Self::Url => "url",
            Self::Search => "search",
            Self::Dir => "dir",
            Self::File => "file",
            Self::Calc => "calc",
            Self::Window => "window",
            Self::Action => "action",
            Self::Notice => "notice",
        }
    }
}

/// One row of the launcher.
#[derive(Debug, Clone)]
pub struct Row {
    /// What it is.
    pub kind: Kind,
    /// The main text.
    pub title: String,
    /// The line under it.
    pub detail: String,
    /// What kind of thing it is, in words ("Application").
    pub kind_label: String,
    /// Its usage key.
    pub key: String,
    /// What opening it opens (desktop file, path, URL, value).
    pub target: String,
    /// Its icon.
    pub icon: Option<gio::Icon>,
    /// The site whose favicon replaces the icon once looked up.
    pub favicon_of: Option<Site>,
}

impl Row {
    fn new(kind: Kind, title: &str, detail: &str, kind_label: &str, key: &str, target: &str) -> Self {
        Self {
            kind,
            title: title.to_owned(),
            detail: detail.to_owned(),
            kind_label: kind_label.to_owned(),
            key: key.to_owned(),
            target: target.to_owned(),
            icon: None,
            favicon_of: None,
        }
    }

    fn with_icon(mut self, icon: gio::Icon) -> Self {
        self.icon = Some(icon);
        self
    }
}

/// Titled groups of rows.
pub type Sections = Vec<(String, Vec<Row>)>;

fn themed(name: &str) -> gio::Icon {
    gio::ThemedIcon::with_default_fallbacks(name).upcast()
}

fn name_words(text: &str) -> Vec<String> {
    let lowered = lower(text);
    lowered
        .split(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c) || c == '-' || c == '_' || c == '.')
        .filter(|w| !w.is_empty())
        .map(str::to_owned)
        .collect()
}

/// App names are short: any word of the name starting with what was typed is strong ("chrome" → Google Chrome).
#[must_use]
pub fn app_score(text: &str, words: &[&str], query: &str) -> f64 {
    let base = store_score(text, words, query);
    let parts = name_words(text);
    if base < APP_WORD_START_SCORE && words.iter().all(|w| parts.iter().any(|nw| nw.starts_with(w))) {
        return APP_WORD_START_SCORE;
    }
    base
}

/// Apps where every word appears in a searchable field, best first.
#[must_use]
pub fn match_apps<'a>(query: &str, apps: &'a [App], usage: &Usage) -> Vec<(f64, &'a App)> {
    let lowered = lower(query);
    let words = split_words(&lowered);
    let mut found = Vec::new();
    for app in apps {
        let fields: Vec<(String, f64)> = app.match_fields().into_iter().filter(|(t, _)| !t.is_empty()).collect();
        let haystack = lower(&fields.iter().map(|(t, _)| t.as_str()).collect::<Vec<_>>().join(" "));
        if words.is_empty() || !words.iter().all(|w| haystack.contains(w)) {
            continue;
        }
        let best = fields
            .iter()
            .filter(|(t, _)| {
                let text = lower(t);
                words.iter().all(|word| text.contains(word))
            })
            .map(|(t, w)| app_score(t, &words, &lowered) * w)
            .reduce(f64::max)
            .unwrap_or(APP_FALLBACK_SCORE);
        found.push((best + usage.boost(&format!("app:{}", app.id)), app));
    }
    found.sort_by(|a, b| {
        b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal).then_with(|| lower(&a.1.name).cmp(&lower(&b.1.name)))
    });
    found
}

/// `path` with the home folder shown as ~.
#[must_use]
pub fn tilde(path: &str, home: &Path) -> String {
    let home_text = home.to_string_lossy();
    if path == home_text || path.starts_with(&format!("{home_text}/")) {
        format!("~{}", &path[home_text.len()..])
    } else {
        path.to_owned()
    }
}

fn parent_of(path: &str) -> String {
    match Path::new(path).parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_string_lossy().into_owned(),
        Some(_) => ".".to_owned(),
        None => path.to_owned(),
    }
}

fn capitalised(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
}

/// A FOLDERS or FILES row.
#[must_use]
pub fn file_row(hit: &Hit, home: &Path) -> Row {
    let parent = parent_of(&hit.path);
    let (kind, icon, label) = if hit.is_dir {
        let special = (parent == home.to_string_lossy())
            .then(|| SPECIAL_FOLDER_ICONS.iter().find(|(name, _)| *name == hit.name).map(|(_, icon)| *icon))
            .flatten();
        (Kind::Dir, themed(special.unwrap_or("folder")), "Folder".to_owned())
    } else {
        let (content_type, _uncertain) = gio::content_type_guess(Some(hit.name.as_str()), None::<&[u8]>);
        let icon = gio::content_type_get_icon(&content_type);
        let label = if gio::content_type_is_unknown(&content_type) {
            let has_dot = hit.name.chars().skip(1).any(|c| c == '.');
            let extension = if has_dot { hit.name.rsplit('.').next().unwrap_or("") } else { "" };
            let count = extension.chars().count();
            if count > 0 && count <= MAX_EXTENSION_CHARS {
                format!("{} file", extension.to_uppercase())
            } else {
                "File".to_owned()
            }
        } else {
            let description = gio::content_type_get_description(&content_type);
            capitalised(if description.is_empty() { "File" } else { description.as_str() })
        };
        (Kind::File, icon, label)
    };
    Row::new(kind, &hit.name, &tilde(&parent, home), &label, &format!("file:{}", hit.path), &hit.path).with_icon(icon)
}

/// An APPLICATIONS row.
#[must_use]
pub fn app_row(app: &App) -> Row {
    let detail = if app.generic.is_empty() { &app.description } else { &app.generic };
    let mut row = Row::new(Kind::App, &app.name, detail, "Application", &format!("app:{}", app.id), &app.filename);
    row.icon.clone_from(&app.icon);
    row
}

/// A WEBSITES row (its favicon is looked up when the row is drawn).
#[must_use]
pub fn site_row(site: &Site) -> Row {
    let path = web::urlsplit(&site.url).map_or_default(|parts| parts.path);
    let path = path.trim_end_matches('/');
    let path = if path.chars().count() <= SITE_PATH_CHARS {
        path.to_owned()
    } else {
        format!("{}…", path.chars().take(SITE_PATH_CHARS).collect::<String>())
    };
    let label = if site.bookmarked { "Bookmark" } else { "Website" };
    let detail = format!("{}{path}", site.host);
    let mut row = Row::new(Kind::Site, &site.title, &detail, label, &format!("site:{}", site.url), &site.url)
        .with_icon(themed("web-browser"));
    row.favicon_of = Some(site.clone());
    row
}

/// The WEB SEARCH section: the typed text, then the suggestions that have arrived.
#[must_use]
pub fn web_search_rows(query: &str, suggested: &[String]) -> Vec<Row> {
    let detail = format!("Search {}", web::SEARCH_NAME);
    let row = |text: &str, label: &str| {
        Row::new(Kind::Search, text, &detail, label, &format!("search:{text}"), &web::search_url(text))
            .with_icon(themed("system-search"))
    };
    let mut rows = vec![row(query, "Web search")];
    rows.extend(suggested.iter().map(|s| row(s, "Suggestion")));
    rows
}

/// Where results come from.
pub struct Sources<'a> {
    /// Installed apps.
    pub apps: &'a [App],
    /// The file index.
    pub index: &'a Path,
    /// The home folder (shown as ~).
    pub home: &'a Path,
    /// Browser history and bookmarks, once read.
    pub websites: Option<&'a Websites>,
    /// How often results were opened.
    pub usage: &'a Usage,
    /// The time to score recency at (Unix seconds).
    pub now: f64,
}

fn address_section(query: &str) -> Option<(String, Vec<Row>)> {
    let address = web::typed_address(query)?;
    let shown = address.split_once("://").map_or(address.as_str(), |(_, rest)| rest).to_owned();
    let row = Row::new(Kind::Url, &shown, &address, "Open website", &format!("site:{address}"), &address)
        .with_icon(themed("web-browser"));
    Some(("TOP HIT".to_owned(), vec![row]))
}

fn notice_for(state: IndexState) -> &'static str {
    match state {
        IndexState::Building => "File search is getting ready (the index is being built)",
        IndexState::Missing | IndexState::Ready => "File search is unavailable: the file index is not running",
    }
}

fn file_rows(query: &str, src: &Sources<'_>) -> (Vec<(f64, Row)>, Option<Row>) {
    match store::search(src.index, query, FILE_CANDIDATES, src.now) {
        Ok(hits) => (
            hits.iter()
                .map(|hit| (hit.score + src.usage.boost(&format!("file:{}", hit.path)), file_row(hit, src.home)))
                .collect(),
            None,
        ),
        Err(unavailable) => (Vec::new(), Some(Row::new(Kind::Notice, notice_for(unavailable.0), "", "", "notice", ""))),
    }
}

/// The launcher's sections for `query` (none for an empty query).
#[must_use]
pub fn results(query: &str, src: &Sources<'_>, suggested: &[String]) -> Sections {
    let query = neodesk_core::pyrepr::strip(query);
    if query.is_empty() {
        return Vec::new();
    }
    let mut sections: Sections = Vec::new();
    let address = address_section(query);
    let has_address = address.is_some();
    sections.extend(address);
    let value = calculator::calculate(query);
    if let Some(value) = &value {
        let icon: gio::Icon = gio::ThemedIcon::new("accessories-calculator-symbolic").upcast();
        let row = Row::new(Kind::Calc, value, &format!("{query} ="), "Calculator", "calc", value).with_icon(icon);
        sections.push(("CALCULATOR".to_owned(), vec![row]));
    }
    let mut scored: Vec<(f64, Row)> = match_apps(query, src.apps, src.usage)
        .into_iter()
        .take(limit("app") + 1)
        .map(|(s, a)| (s + APP_BONUS, app_row(a)))
        .collect();
    let (files, notice) = file_rows(query, src);
    scored.extend(files);
    if let Some(websites) = src.websites {
        for site in websites.search(query, limit("site") + 1, src.now) {
            let score =
                site.match_score + SITE_BONUS_WEIGHT * site.bonus + src.usage.boost(&format!("site:{}", site.url));
            scored.push((score, site_row(&site)));
        }
    }
    scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal)); // stable
    let top = (!scored.is_empty() && value.is_none() && !has_address).then_some(0);
    if let Some(index) = top {
        sections.push(("TOP HIT".to_owned(), vec![scored[index].1.clone()]));
    }
    for (kind, title) in
        [(Kind::App, "APPLICATIONS"), (Kind::Site, "WEBSITES"), (Kind::Dir, "FOLDERS"), (Kind::File, "FILES")]
    {
        let items: Vec<Row> = scored
            .iter()
            .enumerate()
            .filter(|(i, (_, r))| r.kind == kind && Some(*i) != top)
            .map(|(_, (_, r))| r.clone())
            .take(limit(kind.name()))
            .collect();
        if !items.is_empty() {
            sections.push((title.to_owned(), items));
        }
    }
    if let Some(notice) = notice {
        sections.push(("FILES".to_owned(), vec![notice]));
    }
    if value.is_none() {
        sections.push(("WEB SEARCH".to_owned(), web_search_rows(query, suggested)));
    }
    sections
}

/// Built-in launcher quick actions for instant desktop discoverability.
struct QuickAction {
    id: &'static str,
    title: &'static str,
    detail: &'static str,
    icon: &'static str,
    keywords: &'static [&'static str],
}

const QUICK_ACTIONS: &[QuickAction] = &[
    QuickAction {
        id: "emoji",
        title: "Emoji & Symbols",
        detail: "Insert emoji, math symbols, arrows and currency",
        icon: "face-smile-symbolic",
        keywords: &["emoji", "symbol", "symbols", "smiley", "emoticon"],
    },
    QuickAction {
        id: "colour-picker",
        title: "Screen Color Picker",
        detail: "Pick any pixel color from the screen (HEX / RGB / HSL)",
        icon: "color-select-symbolic",
        keywords: &["color", "colour", "picker", "eyedropper", "hex", "rgb", "pipette"],
    },
    QuickAction {
        id: "clipboard",
        title: "Clipboard History",
        detail: "Browse, search and paste recent clipboard items",
        icon: "edit-paste-symbolic",
        keywords: &["clipboard", "paste", "history", "clip"],
    },
    QuickAction {
        id: "overview",
        title: "Workspace Overview",
        detail: "See all workspaces and drag windows between them",
        icon: "view-grid-symbolic",
        keywords: &["overview", "expose", "workspaces", "mission"],
    },
    QuickAction {
        id: "snap",
        title: "Window Snap Zones",
        detail: "Snap the active window into halves, quarters or focus layout",
        icon: "view-dual-symbolic",
        keywords: &["snap", "tile", "split", "layout", "zones", "half", "quarter"],
    },
    QuickAction {
        id: "store",
        title: "App Store",
        detail: "Browse, search, install and update apps",
        icon: "system-software-install-symbolic",
        keywords: &["store", "app store", "install", "software", "packages"],
    },
    QuickAction {
        id: "lock",
        title: "Lock Screen",
        detail: "Lock this desktop session now",
        icon: "system-lock-screen-symbolic",
        keywords: &["lock", "lock screen", "sleep"],
    },
    QuickAction {
        id: "keyboard",
        title: "On-Screen Keyboard",
        detail: "Toggle the floating Wayland touch keyboard",
        icon: "input-keyboard-symbolic",
        keywords: &["keyboard", "osk", "touch", "virtual keyboard"],
    },
    QuickAction {
        id: "terminal",
        title: "NeoDesk Terminal",
        detail: "Open the native frosted-glass Wayland terminal",
        icon: "utilities-terminal-symbolic",
        keywords: &["terminal", "shell", "console", "bash", "zsh"],
    },
    QuickAction {
        id: "edit",
        title: "NeoDesk Text Editor",
        detail: "Open the multi-tab syntax-highlighted text and code editor",
        icon: "accessories-text-editor-symbolic",
        keywords: &["editor", "text editor", "code", "notepad", "edit"],
    },
    QuickAction {
        id: "camera",
        title: "Camera",
        detail: "Take photos, bursts and videos",
        icon: "camera-photo-symbolic",
        keywords: &["camera", "selfie", "photo", "webcam", "video"],
    },
    QuickAction {
        id: "player",
        title: "Media Player",
        detail: "Play video and audio files in frosted glass",
        icon: "video-x-generic-symbolic",
        keywords: &["player", "media", "video", "music", "audio"],
    },
    QuickAction {
        id: "task-manager",
        title: "Task Manager & Health",
        detail: "Inspect processes, performance, services, disks and security posture",
        icon: "computer-symbolic",
        keywords: &["task manager", "monitor", "processes", "cpu", "ram", "disks", "security", "smart", "firewall"],
    },
    QuickAction {
        id: "devices",
        title: "Device Manager",
        detail: "Inspect hardware devices, drivers, hardware IDs, resources and input gear",
        icon: "computer-symbolic",
        keywords: &[
            "device manager",
            "devices",
            "hardware",
            "drivers",
            "devmgmt",
            "pci",
            "usb",
            "trackpad",
            "touchscreen",
            "stylus",
            "pencil",
        ],
    },
    QuickAction {
        id: "game-mode",
        title: "Toggle Game Mode",
        detail: "Enable or disable VRR, direct scanout, and low-latency gaming mode (Super+G)",
        icon: "input-gaming-symbolic",
        keywords: &["game mode", "gaming", "vrr", "direct scanout", "fps", "low latency", "super+g"],
    },
    QuickAction {
        id: "settings",
        title: "NeoDesk Settings",
        detail: "Configure appearance, displays, network, sound, power and accessibility",
        icon: "preferences-system-symbolic",
        keywords: &["settings", "preferences", "config", "system settings"],
    },
];

const MAX_WINDOWS: usize = 4;
const MAX_ACTIONS: usize = 4;

fn match_windows(query: &str, windows: &[CompositorWindow], apps: &[App]) -> Vec<Row> {
    let lowered = lower(query);
    let words = split_words(&lowered);
    if words.is_empty() {
        return Vec::new();
    }
    let mut scored: Vec<(f64, Row)> = Vec::new();
    for win in windows {
        if compositor::is_hidden_away(win) {
            continue;
        }
        let title_low = lower(&win.title);
        let class_low = lower(&win.wm_class);
        let combined = format!("{title_low} {class_low}");
        if !words.iter().all(|w| combined.contains(w)) {
            continue;
        }
        let s_title = store_score(&win.title, &words, &lowered);
        let s_class = store_score(&win.wm_class, &words, &lowered);
        let score = s_title.max(s_class);
        let icon = apps
            .iter()
            .find(|a| {
                a.id.eq_ignore_ascii_case(&win.wm_class)
                    || a.id.eq_ignore_ascii_case(&win.initial_class)
                    || a.name.eq_ignore_ascii_case(&win.wm_class)
            })
            .and_then(|a| a.icon.clone())
            .unwrap_or_else(|| themed("focus-windows-symbolic"));
        let title = if win.title.trim().is_empty() { &win.wm_class } else { &win.title };
        let detail = if compositor::is_minimised(win) {
            format!("Minimized · {}", win.wm_class)
        } else if !win.workspace.is_empty() {
            format!("Workspace {} · {}", win.workspace, win.wm_class)
        } else {
            win.wm_class.clone()
        };
        let row =
            Row::new(Kind::Window, title, &detail, "Open window", &format!("window:{}", win.address), &win.address)
                .with_icon(icon);
        scored.push((score, row));
    }
    scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    scored.into_iter().take(MAX_WINDOWS).map(|(_, r)| r).collect()
}

fn match_quick_actions(query: &str) -> Vec<Row> {
    let lowered = lower(query);
    let words = split_words(&lowered);
    if words.is_empty() {
        return Vec::new();
    }
    let mut scored: Vec<(f64, Row)> = Vec::new();
    for action in QUICK_ACTIONS {
        let hay = format!("{} {}", lower(action.title), action.keywords.join(" "));
        if !words.iter().all(|w| hay.contains(w)) {
            continue;
        }
        let exact_kw = action.keywords.iter().any(|k| *k == lowered);
        let prefix_kw = action.keywords.iter().any(|k| k.starts_with(&lowered));
        let score = if exact_kw {
            140.0
        } else if prefix_kw {
            110.0
        } else {
            app_score(action.title, &words, &lowered)
        };
        let row = Row::new(
            Kind::Action,
            action.title,
            action.detail,
            "Quick action",
            &format!("action:{}", action.id),
            action.id,
        )
        .with_icon(themed(action.icon));
        scored.push((score, row));
    }
    scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    scored.into_iter().take(MAX_ACTIONS).map(|(_, r)| r).collect()
}

/// Enriched launcher results adding unit/temperature/data conversions, live running windows, and desktop quick
/// actions on top of [`results`] (kept separate so reference conformance tests on [`results`] remain exact).
#[must_use]
pub fn results_enriched(
    query: &str,
    src: &Sources<'_>,
    suggested: &[String],
    windows: &[CompositorWindow],
    include_actions: bool,
) -> Sections {
    let stripped = neodesk_core::pyrepr::strip(query);
    if stripped.is_empty() {
        return Vec::new();
    }
    let mut sections = results(stripped, src, suggested);
    // Insert unit conversion right at the top when calculator did not match.
    if calculator::calculate(stripped).is_none()
        && let Some(conv) = convert::convert(stripped)
    {
        let icon: gio::Icon =
            gio::ThemedIcon::from_names(&["object-flip-horizontal-symbolic", "system-search-symbolic"]).upcast();
        let row =
            Row::new(Kind::Calc, &conv.value, &conv.expression, "Converter", "convert", &conv.value).with_icon(icon);
        sections.insert(0, ("CONVERTER".to_owned(), vec![row]));
        sections.retain(|(title, _)| title != "WEB SEARCH");
        return sections;
    }
    let win_rows = match_windows(stripped, windows, src.apps);
    let action_rows = if include_actions { match_quick_actions(stripped) } else { Vec::new() };
    let insert_at = usize::from(sections.first().is_some_and(|(t, _)| t == "TOP HIT" || t == "CALCULATOR"));
    let mut pos = insert_at;
    if !win_rows.is_empty() {
        sections.insert(pos, ("OPEN WINDOWS".to_owned(), win_rows));
        pos += 1;
    }
    if !action_rows.is_empty() {
        sections.insert(pos, ("QUICK ACTIONS".to_owned(), action_rows));
    }
    sections
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_word_starting_a_word_of_the_name_is_strong() {
        assert_eq!(
            app_score("Google Chrome", &["chrome"], "chrome"),
            APP_WORD_START_SCORE.max(store_score("Google Chrome", &["chrome"], "chrome"))
        );
        assert_eq!(tilde("/home/u/x", Path::new("/home/u")), "~/x");
        assert_eq!(tilde("/home/u", Path::new("/home/u")), "~");
        assert_eq!(tilde("/home/user2/x", Path::new("/home/u")), "/home/user2/x");
    }

    #[test]
    fn limits_follow_the_reference() {
        assert_eq!([limit("app"), limit("site"), limit("dir"), limit("file")], [6, 5, 5, 8]);
    }

    #[test]
    fn enriched_results_surface_converter_open_windows_and_quick_actions() {
        let dir = tempfile::tempdir().expect("tempdir");
        let missing = dir.path().join("missing.db");
        let usage = Usage::new(dir.path().join("usage.json"));
        let src = Sources { apps: &[], index: &missing, home: dir.path(), websites: None, usage: &usage, now: 0.0 };
        let windows = vec![
            CompositorWindow {
                address: "0xdeadbeef".to_owned(),
                stable_id: String::new(),
                wm_class: "kitty".to_owned(),
                initial_class: "kitty".to_owned(),
                title: "NeoDesk Architecture Notes — Kitty".to_owned(),
                workspace: "2".to_owned(),
                blocked: false,
            },
            CompositorWindow {
                address: "0xsecret".to_owned(),
                stable_id: String::new(),
                wm_class: "scratch".to_owned(),
                initial_class: "scratch".to_owned(),
                title: "Hidden Scratchpad Architecture".to_owned(),
                workspace: "special:overlay".to_owned(),
                blocked: false,
            },
        ];

        let conv = results_enriched("72 f to c", &src, &[], &windows, true);
        assert_eq!(conv[0].0, "CONVERTER");
        assert_eq!(conv[0].1[0].kind, Kind::Calc);
        assert_eq!(conv[0].1[0].title, "22.2222 °C");

        let win = results_enriched("Architecture", &src, &[], &windows, true);
        let open_wins = win.iter().find(|(t, _)| t == "OPEN WINDOWS").expect("OPEN WINDOWS section");
        assert_eq!(open_wins.1.len(), 1, "special-workspace scratchpad must stay hidden");
        assert_eq!(open_wins.1[0].kind, Kind::Window);
        assert_eq!(open_wins.1[0].target, "0xdeadbeef");
        assert_eq!(open_wins.1[0].detail, "Workspace 2 · kitty");

        let act = results_enriched("emoji", &src, &[], &windows, true);
        let actions = act.iter().find(|(t, _)| t == "QUICK ACTIONS").expect("QUICK ACTIONS section");
        assert_eq!(actions.1[0].kind, Kind::Action);
        assert_eq!(actions.1[0].target, "emoji");
    }
}
