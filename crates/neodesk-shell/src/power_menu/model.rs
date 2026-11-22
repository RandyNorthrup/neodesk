//! What the power menu shows and does, as the owner's `~/.local/bin/power-menu` did with fuzzel 1.15
//! (`neodesk.power_menu.model`).
//!
//! The script piped six lines into `fuzzel --dmenu` and ran a command for the line fuzzel printed: Lock, Sleep,
//! Restart, Shut down and Log out; Cancel (or anything else) did nothing. The lines begin with two spaces where the
//! script's Nerd Font icons were meant to be; the script holds none, so fuzzel drew the spaces.
//!
//! The search is fuzzel's default "fzf" match: each word of the search (lowercased, split on spaces) must appear in
//! order in the lowercased title, each as the longest run of characters found from where the previous one ended.
//! The matches are sorted by their longest run, then whether the first run starts a word, then fewer runs, then an
//! earlier start, then a shorter title, keeping the previous order for ties. Typing a character searches the current
//! matches and selects the first; deleting searches every line again and keeps the selection where it was when it
//! can.
//!
//! Keys are fuzzel's default bindings (paste is the one not recreated). Enter prints (here: chooses) the selected
//! line, or the search text when nothing matches; Shift+Enter chooses the search text as typed.

/// The prompt.
pub const PROMPT: &str = "Power  ";
/// `--lines 6`: one page shows six matches.
pub const LINES: u128 = 6;
/// The script's lines.
pub const ENTRIES: [&str; 6] = ["  Lock", "  Sleep", "  Restart", "  Shut down", "  Log out", "  Cancel"];
/// fuzzel's selection is a `size_t`: with no matches it can wrap to this and come back at the end.
pub const SIZE_MAX: u128 = u64::MAX as u128;

/// What choosing a line does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// `loginctl lock-session`.
    Lock,
    /// `systemctl suspend`.
    Sleep,
    /// `systemctl reboot`.
    Restart,
    /// `systemctl poweroff`.
    ShutDown,
    /// `hyprctl dispatch 'hl.dsp.exit()'`.
    LogOut,
}

const CHOICES: [(&str, Action); 5] = [
    ("Lock", Action::Lock),
    ("Sleep", Action::Sleep),
    ("Restart", Action::Restart),
    ("Shut down", Action::ShutDown),
    ("Log out", Action::LogOut),
];

/// The script's `case "$choice"`: the first pattern the choice ends with, None for Cancel or anything else.
#[must_use]
pub fn action_for(choice: &str) -> Option<Action> {
    CHOICES.iter().find(|(suffix, _)| choice.ends_with(suffix)).map(|(_, action)| *action)
}

/// Python's `str.isspace` for one character.
fn is_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// fuzzel's per-character lowercasing (a character whose lowercase is longer stays as it is).
#[must_use]
pub fn lower(text: &str) -> String {
    text.chars()
        .map(|c| {
            let mut low = c.to_lowercase();
            match (low.next(), low.next()) {
                (Some(only), None) => only,
                _ => c,
            }
        })
        .collect()
}

/// The search's words: lowercased, split on spaces, empty ones dropped.
#[must_use]
pub fn tokens(search: &str) -> Vec<String> {
    lower(search).split(' ').filter(|w| !w.is_empty()).map(str::to_owned).collect()
}

/// One line of the menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Its place among the lines.
    pub index: usize,
    /// Its text.
    pub title: String,
}

impl Entry {
    fn lowercase(&self) -> Vec<char> {
        lower(&self.title).chars().collect()
    }
}

/// An entry the search matched, with the runs of its title that matched as (start, length).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Match {
    /// The line.
    pub entry: Entry,
    /// The runs, in characters.
    pub spans: Vec<(usize, usize)>,
}

impl Match {
    fn score(&self) -> usize {
        self.spans.iter().map(|(_, length)| *length).max().unwrap_or(0)
    }

    fn at_word(&self) -> bool {
        let Some(&(start, _)) = self.spans.first() else { return false };
        start == 0 || self.entry.lowercase().get(start - 1).is_some_and(|c| is_space(*c))
    }
}

/// fuzzel's `match_fzf` of one word from `start`: its runs, or None when it does not match.
#[must_use]
pub fn fzf_spans(haystack: &[char], needle: &[char], from: usize) -> Option<Vec<(usize, usize)>> {
    let mut spans = Vec::new();
    let mut rest = needle;
    let mut start = from;
    while !rest.is_empty() {
        if start >= haystack.len() {
            return None;
        }
        let (mut longest, mut longest_at) = (0, 0);
        for at in start..haystack.len() {
            let mut length = 0;
            while length < rest.len() && at + length < haystack.len() && rest[length] == haystack[at + length] {
                length += 1;
            }
            if length > longest {
                (longest, longest_at) = (length, at);
            }
            if length == rest.len() {
                break;
            }
        }
        if longest == 0 {
            return None;
        }
        spans.push((longest_at, longest));
        rest = &rest[longest..];
        start = longest_at + longest;
    }
    Some(spans)
}

/// `match_app` for a dmenu line: every word must match (each from the title's start), runs accumulate.
#[must_use]
pub fn matched(entry: &Entry, words: &[String]) -> Option<Match> {
    if words.is_empty() {
        return None;
    }
    let haystack = entry.lowercase();
    let mut spans = Vec::new();
    for word in words {
        let needle: Vec<char> = word.chars().collect();
        spans.extend(fzf_spans(&haystack, &needle, 0)?);
    }
    Some(Match { entry: entry.clone(), spans })
}

/// The matches for `text` among `entries` (in that order before sorting); every entry for no text.
#[must_use]
pub fn search(entries: &[Entry], text: &str) -> Vec<Match> {
    if text.is_empty() {
        return entries.iter().map(|e| Match { entry: e.clone(), spans: Vec::new() }).collect();
    }
    let words = tokens(text);
    let mut found: Vec<Match> = entries.iter().filter_map(|e| matched(e, &words)).collect();
    // fuzzel's `match_compar` (a stable sort keeps ties in order, as glibc's did)
    found.sort_by_key(|m| {
        (std::cmp::Reverse(m.score()), !m.at_word(), m.spans.len(), m.spans[0].0, m.entry.title.chars().count())
    });
    found
}

/// How a key or click left the menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Still showing.
    Open,
    /// Closed without a choice.
    Cancelled,
    /// A line (or the search text) was chosen.
    Chosen,
}

/// Where a cursor movement or deletion goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edit {
    /// The start.
    Home,
    /// The end.
    End,
    /// One character left.
    Left,
    /// One character right.
    Right,
    /// A word left.
    WordLeft,
    /// A word right.
    WordRight,
    /// The whole line.
    Line,
}

/// The prompt, the matches and the selection: fuzzel's `prompt` and `matches` for the power menu.
#[derive(Debug, Clone)]
pub struct Menu {
    /// The lines.
    pub entries: Vec<Entry>,
    /// The prompt.
    pub prompt: String,
    /// The search, as characters.
    pub text: Vec<char>,
    /// Where the cursor is in it.
    pub cursor: usize,
    /// The selected match (a `size_t` in fuzzel, held wider here so it never overflows).
    pub selected: u128,
    /// The matches.
    pub matches: Vec<Match>,
    /// What fuzzel would have printed.
    pub choice: Option<String>,
}

impl Default for Menu {
    fn default() -> Self {
        let entries: Vec<Entry> =
            ENTRIES.iter().enumerate().map(|(index, title)| Entry { index, title: (*title).to_owned() }).collect();
        let matches = search(&entries, "");
        Self { entries, prompt: PROMPT.to_owned(), text: Vec::new(), cursor: 0, selected: 0, matches, choice: None }
    }
}

fn count(n: usize) -> u128 {
    n as u128
}

impl Menu {
    /// The search as a string.
    #[must_use]
    pub fn text(&self) -> String {
        self.text.iter().collect()
    }

    fn update(&mut self, incremental: bool) {
        let source: Vec<Entry> =
            if incremental { self.matches.iter().map(|m| m.entry.clone()).collect() } else { self.entries.clone() };
        self.matches = search(&source, &self.text());
        let total = count(self.matches.len());
        if self.selected >= total && self.selected > 0 {
            // (len - 1) modulo 2^64: no matches wraps to SIZE_MAX, as fuzzel's size_t does
            self.selected = (total + SIZE_MAX) % (SIZE_MAX + 1);
        }
    }

    /// Insert typed characters at the cursor; the first match is selected.
    pub fn type_text(&mut self, chars: &str) {
        if chars.is_empty() {
            return;
        }
        let typed: Vec<char> = chars.chars().collect();
        let at = self.cursor;
        self.text.splice(at..at, typed.iter().copied());
        self.cursor += typed.len();
        self.update(true);
        if !self.matches.is_empty() {
            self.selected = 0;
        }
    }

    fn edit(&mut self, text: Vec<char>, cursor: usize) {
        if text == self.text && cursor == self.cursor {
            return;
        }
        self.text = text;
        self.cursor = cursor;
        self.update(false);
    }

    /// The matches on the selection's page and the selection's row on it.
    #[must_use]
    pub fn page(&self, lines: u128) -> (&[Match], u128) {
        let number = self.selected / lines;
        let total = count(self.matches.len());
        let start = (number * lines).min(total);
        let end = ((number + 1) * lines).min(total);
        #[allow(clippy::cast_possible_truncation)] // both are at most the number of matches
        (&self.matches[start as usize..end as usize], self.selected % lines)
    }

    /// The selected match (None when nothing matches).
    #[must_use]
    pub fn current(&self) -> Option<&Match> {
        if self.matches.is_empty() {
            return None;
        }
        usize::try_from(self.selected).ok().and_then(|i| self.matches.get(i))
    }

    /// Select the match above (from the first to the last with `wrap`).
    pub fn previous(&mut self, wrap: bool) {
        if self.selected > 0 {
            self.selected -= 1;
        } else if wrap && self.matches.len() > 1 {
            self.selected = count(self.matches.len()) - 1;
        }
    }

    /// Select the match below (from the last to the first with `wrap`).
    pub fn next(&mut self, wrap: bool) {
        if self.selected + 1 < count(self.matches.len()) {
            self.selected += 1;
        } else if wrap && self.matches.len() > 1 {
            self.selected = 0;
        }
    }

    /// A page up, or to the first match on the first page.
    pub fn previous_page(&mut self, lines: u128) {
        if self.selected / lines > 0 {
            self.selected -= lines;
        } else if self.selected > 0 {
            self.selected = 0;
        }
    }

    /// A page down, or to the last match on the last page.
    pub fn next_page(&mut self, lines: u128) {
        let total = count(self.matches.len());
        let pages = total.div_ceil(lines);
        if self.selected / lines + 1 < pages {
            self.selected = (self.selected + lines).min(total - 1);
        } else if total > 0 && self.selected < total - 1 {
            self.selected = total - 1;
        }
    }

    /// Select the first match.
    pub fn first(&mut self) {
        if !self.matches.is_empty() {
            self.selected = 0;
        }
    }

    /// Select the last match.
    pub fn last(&mut self) {
        if !self.matches.is_empty() {
            self.selected = count(self.matches.len()) - 1;
        }
    }

    /// Select row `row` of the current page (the pointer moved onto it).
    pub fn select_row(&mut self, row: u128, lines: u128) {
        self.selected = (self.selected / lines) * lines + row;
    }

    /// Choose the selected line, or the search text when nothing matches or `as_typed`.
    pub fn execute(&mut self, as_typed: bool) -> Outcome {
        let chosen = if as_typed { None } else { self.current().map(|m| m.entry.title.clone()) };
        self.choice = Some(chosen.unwrap_or_else(|| self.text()));
        Outcome::Chosen
    }

    /// Enter: nothing with an empty search and no matches, otherwise choose.
    pub fn enter(&mut self) -> Outcome {
        if self.text.is_empty() && self.matches.is_empty() {
            return Outcome::Open;
        }
        self.execute(false)
    }

    /// Tab: choose the only match, otherwise select the next (wrapping).
    pub fn tab(&mut self) -> Outcome {
        if self.matches.len() == 1 {
            return self.execute(false);
        }
        self.next(true);
        Outcome::Open
    }

    /// Shift+Delete: fuzzel forgets how often the selection was chosen (dmenu counts none) and searches again.
    pub fn expunge(&mut self) {
        self.update(false);
    }

    /// Ctrl+Tab: put the selected line in the search.
    pub fn insert_selected(&mut self) {
        let Some(chosen) = self.current() else { return };
        self.text = chosen.entry.title.chars().collect();
        self.cursor = self.text.len();
        self.update(false);
    }

    fn char_at(&self, at: usize) -> char {
        self.text.get(at).copied().unwrap_or('\0') // fuzzel's text ends in a NUL
    }

    fn previous_word(&self) -> usize {
        let mut at = isize::try_from(self.cursor.max(1)).unwrap_or(isize::MAX) - 1;
        #[allow(clippy::cast_sign_loss)] // at >= 0 when read
        while at >= 0 && is_space(self.char_at(at as usize)) {
            at -= 1;
        }
        #[allow(clippy::cast_sign_loss)]
        while at >= 0 && !is_space(self.char_at(at as usize)) {
            at -= 1;
        }
        #[allow(clippy::cast_sign_loss)] // at + 1 >= 0
        let start = (at + 1) as usize;
        start
    }

    fn next_word(&self) -> usize {
        let mut at = self.cursor;
        while at < self.text.len() && !is_space(self.text[at]) {
            at += 1;
        }
        while at < self.text.len() && is_space(self.text[at]) {
            at += 1;
        }
        at
    }

    /// Move the cursor without changing the search.
    pub fn move_cursor(&mut self, to: Edit) {
        self.cursor = match to {
            Edit::Home | Edit::Line => 0,
            Edit::End => self.text.len(),
            Edit::Left => self.cursor.saturating_sub(1),
            Edit::Right => (self.cursor + 1).min(self.text.len()),
            Edit::WordLeft => self.previous_word(),
            Edit::WordRight => self.next_word(),
        };
    }

    /// Delete part of the search and search every line again.
    pub fn delete(&mut self, what: Edit) {
        let (text, cursor) = (self.text.clone(), self.cursor);
        let joined = |a: &[char], b: &[char]| -> Vec<char> { a.iter().chain(b).copied().collect() };
        match what {
            Edit::Line => {
                self.text.clear();
                self.cursor = 0;
                self.update(false);
            }
            Edit::Left if cursor > 0 => self.edit(joined(&text[..cursor - 1], &text[cursor..]), cursor - 1),
            Edit::Right if cursor < text.len() => self.edit(joined(&text[..cursor], &text[cursor + 1..]), cursor),
            Edit::WordLeft => {
                let start = self.previous_word();
                self.edit(joined(&text[..start], &text[cursor..]), start);
            }
            Edit::WordRight => {
                let end = self.next_word();
                self.edit(joined(&text[..cursor], &text[end..]), cursor);
            }
            Edit::Home if cursor > 0 => self.edit(text[cursor..].to_vec(), 0),
            Edit::End => {
                self.text.truncate(cursor);
                self.update(false);
            }
            _ => {}
        }
    }
}

/// A modifier fuzzel's bindings use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Modifiers {
    /// Control.
    pub ctrl: bool,
    /// Alt.
    pub alt: bool,
    /// Shift.
    pub shift: bool,
}

const NONE: Modifiers = Modifiers { ctrl: false, alt: false, shift: false };
const CTRL: Modifiers = Modifiers { ctrl: true, alt: false, shift: false };
const ALT: Modifiers = Modifiers { ctrl: false, alt: true, shift: false };
const SHIFT: Modifiers = Modifiers { ctrl: false, alt: false, shift: true };
const CTRL_SHIFT: Modifiers = Modifiers { ctrl: true, alt: false, shift: true };

/// Alt+1 … Alt+( : fuzzel prints the selection with another exit code; the script ran it.
const CUSTOM_KEYS: [&str; 19] = [
    "1",
    "2",
    "3",
    "4",
    "5",
    "6",
    "7",
    "8",
    "9",
    "0",
    "exclam",
    "at",
    "numbersign",
    "dollar",
    "percent",
    "dead_circumflex",
    "ampersand",
    "asterisk",
    "parenleft",
];

/// fuzzel's binding for a key (None: the key has none).
#[allow(clippy::too_many_lines)] // one table
fn binding(menu: &mut Menu, key: &str, modifiers: Modifiers) -> Option<Outcome> {
    match (key, modifiers) {
        ("Escape", NONE) | ("g" | "c" | "bracketleft", CTRL) => Some(Outcome::Cancelled),
        ("Home", NONE) | ("a", CTRL) => {
            menu.move_cursor(Edit::Home);
            Some(Outcome::Open)
        }
        ("End", NONE) | ("e", CTRL) => {
            menu.move_cursor(Edit::End);
            Some(Outcome::Open)
        }
        ("Left", NONE) | ("b", CTRL) => {
            menu.move_cursor(Edit::Left);
            Some(Outcome::Open)
        }
        ("b", ALT) | ("Left", CTRL) => {
            menu.move_cursor(Edit::WordLeft);
            Some(Outcome::Open)
        }
        ("Right", NONE) | ("f", CTRL) => {
            menu.move_cursor(Edit::Right);
            Some(Outcome::Open)
        }
        ("f", ALT) | ("Right", CTRL) => {
            menu.move_cursor(Edit::WordRight);
            Some(Outcome::Open)
        }
        ("BackSpace", CTRL_SHIFT) => {
            menu.delete(Edit::Line);
            Some(Outcome::Open)
        }
        ("BackSpace", NONE) | ("h", CTRL) => {
            menu.delete(Edit::Left);
            Some(Outcome::Open)
        }
        ("BackSpace", CTRL | ALT) | ("w", CTRL) => {
            menu.delete(Edit::WordLeft);
            Some(Outcome::Open)
        }
        ("Delete" | "KP_Delete", NONE) | ("d", CTRL) => {
            menu.delete(Edit::Right);
            Some(Outcome::Open)
        }
        ("d", ALT) | ("Delete" | "KP_Delete", CTRL) => {
            menu.delete(Edit::WordRight);
            Some(Outcome::Open)
        }
        ("u", CTRL) => {
            menu.delete(Edit::Home);
            Some(Outcome::Open)
        }
        ("k", CTRL) => {
            menu.delete(Edit::End);
            Some(Outcome::Open)
        }
        ("Tab", CTRL) => {
            menu.insert_selected();
            Some(Outcome::Open)
        }
        ("Delete" | "KP_Delete", SHIFT) => {
            menu.expunge();
            Some(Outcome::Open)
        }
        ("Return" | "KP_Enter", NONE) | ("y", CTRL) => Some(menu.enter()),
        ("Tab", NONE) => Some(menu.tab()),
        ("Return" | "KP_Enter", SHIFT) => Some(menu.execute(true)),
        ("Up", NONE) | ("p", CTRL) => {
            menu.previous(false);
            Some(Outcome::Open)
        }
        ("ISO_Left_Tab", NONE) => {
            menu.previous(true);
            Some(Outcome::Open)
        }
        ("Page_Up" | "KP_Page_Up", NONE) => {
            menu.previous_page(LINES);
            Some(Outcome::Open)
        }
        ("Down", NONE) | ("n", CTRL) => {
            menu.next(false);
            Some(Outcome::Open)
        }
        ("Page_Down" | "KP_Page_Down", NONE) => {
            menu.next_page(LINES);
            Some(Outcome::Open)
        }
        ("Home", CTRL) => {
            menu.first();
            Some(Outcome::Open)
        }
        ("End", CTRL) => {
            menu.last();
            Some(Outcome::Open)
        }
        (key, ALT) if CUSTOM_KEYS.contains(&key) => Some(menu.execute(false)),
        _ => None,
    }
}

/// Python's `str.isprintable` for typed text (keys type letters, digits, punctuation and spaces).
fn printable(text: &str) -> bool {
    text.chars().all(|c| c == ' ' || !(c.is_control() || c.is_whitespace() || ('\u{200b}'..='\u{200f}').contains(&c)))
}

/// A key press: its binding if it has one, otherwise the character it types (if any).
pub fn press(menu: &mut Menu, key: &str, modifiers: Modifiers, text: &str) -> Outcome {
    if let Some(outcome) = binding(menu, key, modifiers) {
        return outcome;
    }
    if !text.is_empty() && printable(text) && !modifiers.ctrl && !modifiers.alt {
        menu.type_text(text);
    }
    Outcome::Open
}
