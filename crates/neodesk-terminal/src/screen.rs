// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Pure-Rust VT100 / VT220 / xterm-256color / 24-bit RGB terminal grid and escape-sequence emulator.
//!
//! Supports full daily-driver CLI & TUI workloads (`bash`, `zsh`, `nvim`, `htop`, `tmux`, `less`, `fzf`,
//! interactive AI CLIs): `DECSTBM` scroll regions, `IL`/`DL`/`SU`/`SD`/`IND`/`NEL`/`RI`, deferred wrap
//! (`DECAWM`), wide Unicode/CJK/Emoji cells, `DECTCEM` cursor visibility, `DECSCUSR` cursor styles,
//! alternate screen buffer, bracketed paste (`?2004`), application cursor keys (`?1`), SGR mouse reporting
//! (`?1000`/`?1002`/`?1003`/`?1006`), focus events (`?1004`), synchronized output (`?2026`), DSR/DA/OSC 10-11
//! queries, colon-separated SGR (`38:2::r:g:b`), BCE erases, DCS/APC/PM/SOS string framing, bounded 10,000-line
//! scrollback, text selection extraction, URL detection, and scrollback search.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Maximum lines retained in the scrollback ring buffer.
pub const MAX_SCROLLBACK: usize = 10_000;
/// Window after the first output byte following `SIGWINCH` during which a sudden primary-screen
/// collapse to a handful of lines (e.g. Ink/Node TUIs debouncing resize redraws) is treated as a
/// transient broken frame (`H254`, `#119`).
const SIGWINCH_TRANSIENT_WINDOW: Duration = Duration::from_millis(500);
/// Outer ceiling after `SIGWINCH` to still arm transient-collapse protection when a CPU-starved
/// process takes seconds to emit its first post-resize byte (`#119`).
const SIGWINCH_OUTER_WINDOW: Duration = Duration::from_secs(10);
/// Window after a resize during which a TUI-emitted `CSI 3 J` preserves the user's scrolled-up offset (`H254`).
const RESIZE_SCROLL_PRESERVE_WINDOW: Duration = Duration::from_secs(2);

/// RGB colour triple (`0..=255`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Color {
    /// Red channel.
    pub r: u8,
    /// Green channel.
    pub g: u8,
    /// Blue channel.
    pub b: u8,
}

impl Color {
    /// Construct an RGB colour.
    #[must_use]
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }
}

const FLAG_BOLD: u8 = 1 << 0;
const FLAG_DIM: u8 = 1 << 1;
const FLAG_ITALIC: u8 = 1 << 2;
const FLAG_UNDERLINE: u8 = 1 << 3;
const FLAG_INVERSE: u8 = 1 << 4;
const FLAG_HIDDEN: u8 = 1 << 5;
const FLAG_STRIKE: u8 = 1 << 6;

/// Cell visual attributes (packed flags keep scrollback cell memory compact).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Attr {
    /// Foreground colour (`None` = theme default text).
    pub fg: Option<Color>,
    /// Background colour (`None` = transparent / theme glass + wallpaper surface).
    pub bg: Option<Color>,
    flags: u8,
}

impl Attr {
    /// Whether bold weight is active.
    #[must_use]
    pub const fn bold(self) -> bool {
        self.flags & FLAG_BOLD != 0
    }

    /// Whether dim opacity is active.
    #[must_use]
    pub const fn dim(self) -> bool {
        self.flags & FLAG_DIM != 0
    }

    /// Whether italic slant is active.
    #[must_use]
    pub const fn italic(self) -> bool {
        self.flags & FLAG_ITALIC != 0
    }

    /// Whether underline is active.
    #[must_use]
    pub const fn underline(self) -> bool {
        self.flags & FLAG_UNDERLINE != 0
    }

    /// Whether inverse video is active.
    #[must_use]
    pub const fn inverse(self) -> bool {
        self.flags & FLAG_INVERSE != 0
    }

    /// Whether invisible/hidden text is active (`SGR 8`).
    #[must_use]
    pub const fn hidden(self) -> bool {
        self.flags & FLAG_HIDDEN != 0
    }

    /// Raw packed style flags byte for fast dirty-row hashing.
    #[must_use]
    pub const fn flags_bits(self) -> u8 {
        self.flags
    }

    /// Whether strikethrough is active (`SGR 9`).
    #[must_use]
    pub const fn strikethrough(self) -> bool {
        self.flags & FLAG_STRIKE != 0
    }

    fn set_flag(&mut self, mask: u8, on: bool) {
        if on {
            self.flags |= mask;
        } else {
            self.flags &= !mask;
        }
    }
}

/// One character cell in the terminal grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cell {
    /// Unicode scalar drawn in this cell.
    pub ch: char,
    /// Active SGR attributes.
    pub attr: Attr,
    /// Display width in cells (`1` = normal, `2` = wide CJK/emoji head, `0` = trailing spacer of a 2-cell glyph).
    pub width: u8,
}

impl Default for Cell {
    fn default() -> Self {
        Self { ch: ' ', attr: Attr::default(), width: 1 }
    }
}

impl Cell {
    fn blank_with_bg(bg: Option<Color>) -> Self {
        Self { ch: ' ', attr: Attr { fg: None, bg, flags: 0 }, width: 1 }
    }
}

/// One row of cells with wrap metadata (for clean copy/selection across auto-wrapped lines).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// Fixed-width cells of this line.
    pub cells: Vec<Cell>,
    /// True when the line auto-wrapped onto the following row (so selection joins without inserting `\n`).
    pub wrapped: bool,
}

impl Row {
    fn blank(cols: usize, bg: Option<Color>) -> Self {
        Self { cells: vec![Cell::blank_with_bg(bg); cols], wrapped: false }
    }

    fn is_blank(&self) -> bool {
        self.cells.iter().all(|c| c.ch == ' ' && c.width == 1 && c.attr.bg.is_none())
    }

    fn trimmed_len(&self) -> usize {
        self.cells.iter().rposition(|c| c.ch != ' ' || c.width != 1 || c.attr.bg.is_some()).map_or(0, |idx| idx + 1)
    }

    fn clear_with_bg(&mut self, bg: Option<Color>) {
        self.cells.fill(Cell::blank_with_bg(bg));
        self.wrapped = false;
    }
}

/// Terminal cursor visual shape (`DECSCUSR`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CursorStyle {
    /// Solid filled cell block (`CSI 0/1/2 SP q`).
    #[default]
    Block,
    /// Bottom underline bar (`CSI 3/4 SP q`).
    Underline,
    /// Thin vertical I-beam (`CSI 5/6 SP q`).
    Bar,
}

/// Active mouse reporting mode requested by the running terminal application.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MouseMode {
    /// Mouse events belong to the terminal emulator (selection, scrollback, URL click).
    #[default]
    None,
    /// Button press/release & scroll wheel (`?1000`).
    Normal,
    /// Press/release, scroll wheel, and motion while a button is held (`?1002`).
    Button,
    /// All mouse motion (`?1003`).
    Any,
}

/// Virtual-line coordinate (`row` indexed across `0..scrollback.len() + rows`, `col` in `0..cols`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct GridPos {
    /// Virtual row index (`0` = oldest scrollback line).
    pub row: usize,
    /// Column index (`0..cols`).
    pub col: usize,
}

/// One search match inside the terminal's scrollback + live screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchHit {
    /// Virtual row index.
    pub row: usize,
    /// Inclusive start column.
    pub start_col: usize,
    /// Exclusive end column.
    pub end_col: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ParserState {
    Ground,
    Escape,
    EscapeCharset,
    Csi,
    Osc,
    OscEsc,
    StringSkip,
    StringSkipEsc,
}

/// Standard 16 ANSI colours (tuned harmoniously for dark frosted-glass surfaces).
pub const ANSI16: [Color; 16] = [
    Color::new(43, 26, 30),    // 0 black
    Color::new(232, 115, 124), // 1 red
    Color::new(168, 196, 143), // 2 green
    Color::new(232, 194, 127), // 3 yellow
    Color::new(143, 168, 220), // 4 blue
    Color::new(214, 143, 160), // 5 magenta
    Color::new(140, 197, 188), // 6 cyan
    Color::new(224, 191, 184), // 7 white
    Color::new(128, 100, 104), // 8 bright black
    Color::new(242, 149, 156), // 9 bright red
    Color::new(192, 217, 168), // 10 bright green
    Color::new(243, 215, 161), // 11 bright yellow
    Color::new(173, 192, 234), // 12 bright blue
    Color::new(235, 176, 189), // 13 bright magenta
    Color::new(172, 220, 212), // 14 bright cyan
    Color::new(247, 233, 229), // 15 bright white
];

/// Map an xterm-256 index (`0..=255`) to an RGB [`Color`].
#[must_use]
pub fn ansi256_color(idx: u8) -> Color {
    if idx < 16 {
        return ANSI16[usize::from(idx)];
    }
    if idx < 232 {
        let n = idx - 16;
        let r = n / 36;
        let g = (n % 36) / 6;
        let b = n % 6;
        let level = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
        return Color::new(level(r), level(g), level(b));
    }
    let gray = 8 + (idx - 232) * 10;
    Color::new(gray, gray, gray)
}

/// Terminal column width of Unicode scalar `ch`: `0` for zero-width/combining marks, `2` for East Asian wide
/// characters and emoji, and `1` for normal/ASCII/box-drawing characters.
#[must_use]
pub fn char_width(ch: char) -> u8 {
    let cp = u32::from(ch);
    if cp < 0x20 || (0x7F..0xA0).contains(&cp) {
        return 0;
    }
    // Combining marks, zero-width joiners, variation selectors.
    if matches!(
        cp,
        0x0300..=0x036F
            | 0x0483..=0x0489
            | 0x0591..=0x05BD
            | 0x0610..=0x061A
            | 0x064B..=0x065F
            | 0x0670
            | 0x1AB0..=0x1AFF
            | 0x1DC0..=0x1DFF
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x206F
            | 0x20D0..=0x20FF
            | 0xFE00..=0xFE0F
            | 0xFE20..=0xFE2F
            | 0xFEFF
            | 0xE0100..=0xE01EF
    ) {
        return 0;
    }
    // Wide CJK, Hangul, Fullwidth, and Emoji blocks.
    if matches!(
        cp,
        0x1100..=0x115F
            | 0x231A..=0x231B
            | 0x2329..=0x232A
            | 0x23E9..=0x23EC
            | 0x23F0
            | 0x23F3
            | 0x25FD..=0x25FE
            | 0x2614..=0x2615
            | 0x2648..=0x2653
            | 0x267F
            | 0x2693
            | 0x26A1
            | 0x26AA..=0x26AB
            | 0x26BD..=0x26BE
            | 0x26C4..=0x26C5
            | 0x26CE
            | 0x26D4
            | 0x26EA
            | 0x26F2..=0x26F3
            | 0x26F5
            | 0x26FA
            | 0x26FD
            | 0x2705
            | 0x270A..=0x270B
            | 0x2728
            | 0x274C
            | 0x274E
            | 0x2753..=0x2755
            | 0x2757
            | 0x2795..=0x2797
            | 0x27B0
            | 0x27BF
            | 0x2B1B..=0x2B1C
            | 0x2B50
            | 0x2B55
            | 0x2E80..=0x303E
            | 0x3041..=0x33FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0xA4CF
            | 0xA960..=0xA97C
            | 0xAC00..=0xD7A3
            | 0xF900..=0xFAFF
            | 0xFE10..=0xFE19
            | 0xFE30..=0xFE6B
            | 0xFF01..=0xFF60
            | 0xFFE0..=0xFFE6
            | 0x1F004
            | 0x1F0CF
            | 0x1F18E
            | 0x1F191..=0x1F19A
            | 0x1F1E6..=0x1F1FF
            | 0x1F200..=0x1F2FF
            | 0x1F300..=0x1F64F
            | 0x1F680..=0x1F6FF
            | 0x1F7E0..=0x1F7EB
            | 0x1F900..=0x1F9FF
            | 0x1FA70..=0x1FAFF
            | 0x20000..=0x3FFFD
    ) {
        return 2;
    }
    1
}

struct SavedMainScreen {
    grid: Vec<Row>,
    cols: usize,
    rows: usize,
    cursor_row: usize,
    cursor_col: usize,
    pending_wrap: bool,
    scroll_top: usize,
    scroll_bottom: usize,
    attr: Attr,
}

/// Frozen clean viewport captured when `CSI ? 2026 h` (Synchronized Output) or a full-screen
/// resize/history replay (`H254`) begins so repaints never expose blank, collapsed, or mid-replay frames.
#[derive(Clone)]
struct SyncSnapshot {
    grid: Vec<Row>,
    cursor_row: usize,
    cursor_col: usize,
    cursor_visible: bool,
    cursor_style: CursorStyle,
}

/// Active viewport freeze reason during non-synchronized TUI resize/replay redraws (`H254`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplayFreezeKind {
    /// Post-`SIGWINCH` transient collapse (e.g. Ink/Node clearing rows 2..N for ~150 ms before full redraw).
    SigwinchTransient,
    /// Un-bracketed `CSI 2 J` full-screen erase + multi-chunk history replay (e.g. 500 KiB transcript blast).
    FullReplay,
}

/// Count rows containing at least one non-blank visible cell.
fn count_non_blank_rows(grid: &[Row]) -> usize {
    grid.iter().filter(|r| !r.is_blank()).count()
}

/// Index of the lowest non-blank row in `grid` (or `0` if blank).
fn last_non_blank_row(grid: &[Row]) -> usize {
    grid.iter().rposition(|r| !r.is_blank()).unwrap_or(0)
}

/// Adjust a frozen snapshot's dimensions cleanly when a second resize arrives mid-freeze (`H254`).
fn resize_snapshot_grid(snap: &mut SyncSnapshot, new_cols: usize, new_rows: usize) {
    for row in &mut snap.grid {
        row.cells.resize(new_cols, Cell::default());
        row.wrapped = false;
    }
    while snap.grid.len() > new_rows {
        let can_pop_blank_bottom = snap.cursor_row + 1 < snap.grid.len() && snap.grid.last().is_some_and(Row::is_blank);
        if can_pop_blank_bottom {
            snap.grid.pop();
        } else {
            snap.grid.remove(0);
            snap.cursor_row = snap.cursor_row.saturating_sub(1);
        }
    }
    let bottom_aligned = count_non_blank_rows(&snap.grid) > 0 && snap.cursor_row + 2 >= snap.grid.len();
    while snap.grid.len() < new_rows {
        if bottom_aligned {
            snap.grid.insert(0, Row::blank(new_cols, None));
            snap.cursor_row += 1;
        } else {
            snap.grid.push(Row::blank(new_cols, None));
        }
    }
    snap.cursor_row = snap.cursor_row.min(new_rows.saturating_sub(1));
    snap.cursor_col = snap.cursor_col.min(new_cols.saturating_sub(1));
}

/// Terminal screen grid + bounded 10,000-line scrollback + full VT100/VT220/xterm state machine.
#[allow(clippy::struct_excessive_bools)] // distinct standard DEC private mode flags
pub struct Screen {
    cols: usize,
    rows: usize,
    grid: Vec<Row>,
    scrollback: VecDeque<Row>,
    alt_saved: Option<SavedMainScreen>,
    sync_snapshot: Option<SyncSnapshot>,
    replay_snapshot: Option<SyncSnapshot>,
    replay_freeze_kind: Option<ReplayFreezeKind>,
    sigwinch_sent_at: Option<Instant>,
    sigwinch_first_output_at: Option<Instant>,
    sigwinch_pre_non_blank: usize,
    sigwinch_pre_bottom_row: usize,
    sigwinch_baseline: Option<SyncSnapshot>,
    resize_saved_scroll: Option<(usize, Instant)>,
    pending_scroll_restore: Option<usize>,
    cursor_row: usize,
    cursor_col: usize,
    pending_wrap: bool,
    saved_cursor: (usize, usize, Attr, bool, bool),
    scroll_top: usize,
    scroll_bottom: usize,
    tab_stops: Vec<bool>,
    insert_mode: bool,
    origin_mode: bool,
    attr: Attr,
    last_char: Option<char>,
    state: ParserState,
    csi_buf: String,
    osc_buf: Vec<u8>,
    utf8_buf: Vec<u8>,
    pending_replies: Vec<Vec<u8>>,
    default_fg: Color,
    default_bg: Color,
    /// Window title last set by an OSC `0` / `2` sequence.
    pub title: String,
    /// Lines scrolled back above the live viewport (`0` = live bottom).
    pub scroll_offset: usize,
    /// Whether the cursor is visible (`DECTCEM`, `CSI ? 25 h/l`).
    pub cursor_visible: bool,
    /// Active cursor visual shape (`DECSCUSR`).
    pub cursor_style: CursorStyle,
    /// Auto-wrap at right margin (`DECAWM`, `CSI ? 7 h/l`).
    pub auto_wrap: bool,
    /// Application cursor keys mode (`DECCKM`, `CSI ? 1 h/l`).
    pub app_cursor_keys: bool,
    /// Bracketed paste mode (`CSI ? 2004 h/l`).
    pub bracketed_paste: bool,
    /// Focus in/out reporting (`CSI ? 1004 h/l`).
    pub focus_reporting: bool,
    /// Synchronized output batching (`CSI ? 2026 h/l`).
    pub sync_output: bool,
    /// Active mouse tracking level (`?1000`/`?1002`/`?1003`).
    pub mouse_mode: MouseMode,
    /// SGR extended mouse coordinate encoding (`?1006`).
    pub mouse_sgr: bool,
}

impl Screen {
    /// Allocate a blank `cols x rows` screen.
    #[must_use]
    pub fn new(cols: usize, rows: usize) -> Self {
        let c = cols.max(10);
        let r = rows.max(4);
        Self {
            cols: c,
            rows: r,
            grid: (0..r).map(|_| Row::blank(c, None)).collect(),
            scrollback: VecDeque::new(),
            alt_saved: None,
            sync_snapshot: None,
            replay_snapshot: None,
            replay_freeze_kind: None,
            sigwinch_sent_at: None,
            sigwinch_first_output_at: None,
            sigwinch_pre_non_blank: 0,
            sigwinch_pre_bottom_row: 0,
            sigwinch_baseline: None,
            resize_saved_scroll: None,
            pending_scroll_restore: None,
            cursor_row: 0,
            cursor_col: 0,
            pending_wrap: false,
            saved_cursor: (0, 0, Attr::default(), false, false),
            scroll_top: 0,
            scroll_bottom: r - 1,
            tab_stops: default_tab_stops(c),
            insert_mode: false,
            origin_mode: false,
            attr: Attr::default(),
            last_char: None,
            state: ParserState::Ground,
            csi_buf: String::new(),
            osc_buf: Vec::new(),
            utf8_buf: Vec::with_capacity(4),
            pending_replies: Vec::new(),
            default_fg: Color::new(224, 191, 184),
            default_bg: Color::new(13, 8, 9),
            title: "Terminal".to_owned(),
            scroll_offset: 0,
            cursor_visible: true,
            cursor_style: CursorStyle::Block,
            auto_wrap: true,
            app_cursor_keys: false,
            bracketed_paste: false,
            focus_reporting: false,
            sync_output: false,
            mouse_mode: MouseMode::None,
            mouse_sgr: false,
        }
    }

    /// Update theme default colours reported to `OSC 10 ; ?` / `OSC 11 ; ?` queries.
    pub fn set_default_colors(&mut self, fg: Color, bg: Color) {
        self.default_fg = fg;
        self.default_bg = bg;
    }

    /// Drain any pending terminal query replies (DSR, DA1, DA2, OSC 10/11) to write back to the PTY.
    pub fn take_replies(&mut self) -> Vec<Vec<u8>> {
        std::mem::take(&mut self.pending_replies)
    }

    /// Current column count.
    #[must_use]
    pub const fn cols(&self) -> usize {
        self.cols
    }

    /// Current row count.
    #[must_use]
    pub const fn rows(&self) -> usize {
        self.rows
    }

    /// Cursor `(row, col)` inside the live grid.
    #[cfg(test)]
    #[must_use]
    pub const fn cursor(&self) -> (usize, usize) {
        (self.cursor_row, self.cursor_col)
    }

    /// True while the alternate screen buffer (`nvim`, `htop`, `less`, `tmux`) is active.
    #[must_use]
    pub const fn in_alt_screen(&self) -> bool {
        self.alt_saved.is_some()
    }

    /// Total scrollback lines available above the live viewport.
    #[must_use]
    pub fn scrollback_len(&self) -> usize {
        self.scrollback.len()
    }

    /// Total virtual lines (`scrollback + live rows`).
    #[must_use]
    pub fn total_lines(&self) -> usize {
        self.scrollback.len() + self.rows
    }

    /// Map a viewport row (`0..rows`) to a virtual row index (`0..total_lines()`).
    #[must_use]
    pub fn viewport_to_virtual_row(&self, view_row: usize) -> usize {
        let sb = self.scrollback.len();
        let off = self.scroll_offset.min(sb);
        sb + view_row.min(self.rows.saturating_sub(1)) - off
    }

    /// Adjust scroll offset (clamped to `0..=scrollback_len()`).
    pub fn scroll_by(&mut self, delta_lines: isize) {
        self.pending_scroll_restore = None;
        if self.in_alt_screen() {
            self.scroll_offset = 0;
            return;
        }
        let next = self.scroll_offset.saturating_add_signed(delta_lines);
        self.scroll_offset = next.min(self.scrollback.len());
    }

    /// Scroll so that `virt_row` is centered inside the viewport.
    pub fn scroll_to_virtual_row(&mut self, virt_row: usize) {
        self.pending_scroll_restore = None;
        if self.in_alt_screen() {
            return;
        }
        let sb = self.scrollback.len();
        let desired_top = virt_row.saturating_sub(self.rows / 2);
        self.scroll_offset = sb.saturating_sub(desired_top).min(sb);
    }

    /// Clear scrollback history and live screen (`Clear Scrollback` menu action).
    pub fn clear_scrollback(&mut self) {
        self.scrollback.clear();
        self.scroll_offset = 0;
        self.resize_saved_scroll = None;
        self.pending_scroll_restore = None;
    }

    /// Number of rows in the live grid containing visible non-blank content.
    #[must_use]
    pub fn non_blank_row_count(&self) -> usize {
        count_non_blank_rows(&self.grid)
    }

    /// Active replay-freeze kind (`SigwinchTransient` or `FullReplay`), if any (`H254`).
    #[must_use]
    pub const fn replay_freeze_kind(&self) -> Option<ReplayFreezeKind> {
        self.replay_freeze_kind
    }

    /// True while a frozen pre-clear/pre-collapse snapshot is hiding an in-progress TUI replay (`H254`).
    #[must_use]
    pub const fn replay_freeze_active(&self) -> bool {
        self.replay_snapshot.is_some()
    }

    fn capture_viewport_snapshot(&self) -> SyncSnapshot {
        let grid = if self.scroll_offset == 0 {
            self.grid.clone()
        } else {
            (0..self.rows).map(|r| self.virtual_row(self.viewport_to_virtual_row(r)).clone()).collect()
        };
        SyncSnapshot {
            grid,
            cursor_row: self.cursor_row,
            cursor_col: self.cursor_col,
            cursor_visible: self.scroll_offset == 0 && self.cursor_visible,
            cursor_style: self.cursor_style,
        }
    }

    /// Record that `SIGWINCH` was just delivered to the foreground PTY process and snapshot the cleanly
    /// reflowed viewport so post-`SIGWINCH` debounce collapses (e.g. footer jumping to row 0 for 150 ms)
    /// can be hidden cleanly until the TUI completes its redraw (`H254`).
    pub fn note_sigwinch_sent(&mut self) {
        if self.in_alt_screen() {
            return;
        }
        let now = Instant::now();
        self.sigwinch_sent_at = Some(now);
        self.sigwinch_first_output_at = None;
        if self.scroll_offset > 0 {
            self.resize_saved_scroll = Some((self.scroll_offset, now));
        }
        if self.replay_snapshot.is_none() {
            let non_blank = self.non_blank_row_count();
            if non_blank >= 2 {
                self.sigwinch_pre_non_blank = non_blank;
                self.sigwinch_pre_bottom_row = last_non_blank_row(&self.grid);
                self.sigwinch_baseline = Some(self.capture_viewport_snapshot());
            }
        }
    }

    /// True once a post-`SIGWINCH` transient collapse has visibly recovered its pre-collapse rows (`H254`).
    #[must_use]
    pub fn replay_transient_recovered(&self) -> bool {
        let now_non_blank = self.non_blank_row_count();
        let now_bottom = last_non_blank_row(&self.grid);
        now_non_blank + 2 >= self.sigwinch_pre_non_blank
            || (now_non_blank >= 4 && now_bottom + 3 >= self.sigwinch_pre_bottom_row)
    }

    /// Detect a post-`SIGWINCH` transient viewport collapse (where a populated primary screen suddenly
    /// shrinks to `<= 3` rows OR an inline TUI erases `>= 6` bottom rows within [`SIGWINCH_TRANSIENT_WINDOW`],
    /// such as Ink/Node TUIs collapsing to their status line for ~150 ms before issuing `CSI 2 J` + full redraw)
    /// and freeze the clean pre-collapse baseline until the full redraw completes (`H254`).
    pub fn check_post_sigwinch_collapse(&mut self) -> bool {
        if self.in_alt_screen() || self.sync_output || self.replay_snapshot.is_some() {
            return false;
        }
        let Some(sent_at) = self.sigwinch_sent_at else {
            return false;
        };
        if sent_at.elapsed() > SIGWINCH_OUTER_WINDOW {
            self.sigwinch_sent_at = None;
            self.sigwinch_first_output_at = None;
            self.sigwinch_baseline = None;
            return false;
        }
        if let Some(first_out) = self.sigwinch_first_output_at
            && first_out.elapsed() > SIGWINCH_TRANSIENT_WINDOW
        {
            self.sigwinch_sent_at = None;
            self.sigwinch_first_output_at = None;
            self.sigwinch_baseline = None;
            return false;
        }
        let now_non_blank = self.non_blank_row_count();
        let now_bottom = last_non_blank_row(&self.grid);
        let collapsed = (self.sigwinch_pre_non_blank >= 4 && now_non_blank <= 2)
            || (self.sigwinch_pre_non_blank >= 6 && now_non_blank <= 3)
            || (self.sigwinch_pre_non_blank >= 2 && now_non_blank == 0)
            || (self.sigwinch_pre_bottom_row >= now_bottom + 6 && self.sigwinch_pre_non_blank >= now_non_blank + 4);
        if collapsed && let Some(baseline) = self.sigwinch_baseline.clone() {
            self.replay_snapshot = Some(baseline);
            self.replay_freeze_kind = Some(ReplayFreezeKind::SigwinchTransient);
            return true;
        }
        false
    }

    fn clear_replay_freeze_state(&mut self) {
        self.sync_snapshot = None;
        self.replay_snapshot = None;
        self.replay_freeze_kind = None;
        self.sigwinch_sent_at = None;
        self.sigwinch_first_output_at = None;
        self.sigwinch_baseline = None;
        self.pending_scroll_restore = None;
    }

    fn set_sync_output(&mut self, on: bool) {
        if on && !self.sync_output {
            self.sync_snapshot = Some(self.capture_viewport_snapshot());
        } else if !on {
            let prev_sync = self.sync_snapshot.take();
            if !self.in_alt_screen()
                && self.replay_snapshot.is_none()
                && self.non_blank_row_count() == 0
                && let Some(snap) = prev_sync
                && count_non_blank_rows(&snap.grid) >= 2
            {
                // App bracketed ONLY a full clear (`2026h + CSI 2 J + 2026l`) before streaming
                // its replacement frame un-bracketed: hold the clean frame across the gap (`H254`).
                self.replay_snapshot = Some(snap);
                self.replay_freeze_kind = Some(ReplayFreezeKind::FullReplay);
            } else if self.replay_freeze_kind == Some(ReplayFreezeKind::SigwinchTransient)
                && self.replay_transient_recovered()
            {
                // A clean synchronized repaint restored the full UI after a transient collapse.
                self.finish_replay_freeze();
            } else if self.replay_snapshot.is_none()
                && let Some(saved) = self.pending_scroll_restore.take()
            {
                // Consume scroll restore at `CSI ? 2026 l` when no replay freeze is active so synchronized
                // `2026h + 2J + 3J + content + 2026l` redraws preserve scroll position without leaking it (`M15`).
                self.scroll_offset = saved.min(self.scrollback.len());
            }
        }
        self.sync_output = on;
    }

    /// Release an active replay freeze once PTY output settles and restore any scrollback offset
    /// preserved across a `SIGWINCH`-triggered `CSI 3 J` history replay (`H254`).
    pub fn finish_replay_freeze(&mut self) {
        self.replay_snapshot = None;
        self.replay_freeze_kind = None;
        if let Some(saved) = self.pending_scroll_restore.take() {
            self.scroll_offset = saved.min(self.scrollback.len());
        }
    }

    /// Resize the grid while preserving visible lines, bottom-pinned content, wrapped logical lines,
    /// and scrollback viewport anchor cleanly (`H243`).
    pub fn resize(&mut self, new_cols: usize, new_rows: usize) {
        let cols = new_cols.max(10);
        let rows = new_rows.max(4);
        if cols == self.cols && rows == self.rows {
            return;
        }
        if cols != self.cols && !self.in_alt_screen() {
            self.reflow_primary(cols, rows);
        } else {
            if cols != self.cols {
                for row in &mut self.grid {
                    row.cells.resize(cols, Cell::default());
                    row.wrapped = false;
                }
            }
            if rows > self.rows {
                let need = rows - self.rows;
                if self.in_alt_screen() {
                    self.grid.resize_with(rows, || Row::blank(cols, None));
                } else {
                    let mut pulled = 0_usize;
                    for _ in 0..need {
                        if let Some(mut line) = self.scrollback.pop_back() {
                            line.cells.resize(cols, Cell::default());
                            self.grid.insert(0, line);
                            self.cursor_row += 1;
                            pulled += 1;
                        } else {
                            self.grid.push(Row::blank(cols, None));
                        }
                    }
                    if self.scroll_offset > 0 {
                        let delta_rows = rows - self.rows;
                        self.scroll_offset =
                            (self.scroll_offset + delta_rows).saturating_sub(pulled).min(self.scrollback.len());
                    }
                }
            } else if rows < self.rows {
                let mut pushed = 0_usize;
                while self.grid.len() > rows {
                    // Only discard trailing completely blank rows below the cursor; never delete
                    // non-blank bottom-pinned footers/status rows (`H243`).
                    let can_pop_blank_bottom =
                        self.cursor_row + 1 < self.grid.len() && self.grid.last().is_some_and(Row::is_blank);
                    if can_pop_blank_bottom {
                        self.grid.pop();
                    } else if self.in_alt_screen() {
                        if self.cursor_row + 1 < self.grid.len() {
                            self.grid.pop();
                        } else {
                            self.grid.remove(0);
                            self.cursor_row = self.cursor_row.saturating_sub(1);
                        }
                    } else {
                        let top = self.grid.remove(0);
                        let dropped = self.push_scrollback_tracked(top);
                        if !dropped {
                            pushed += 1;
                        }
                        self.cursor_row = self.cursor_row.saturating_sub(1);
                    }
                }
                if self.scroll_offset > 0 {
                    let delta_rows = self.rows - rows;
                    self.scroll_offset =
                        (self.scroll_offset + pushed).saturating_sub(delta_rows).min(self.scrollback.len());
                }
            }
        }
        self.cols = cols;
        self.rows = rows;
        self.resize_tab_stops(cols);
        self.scroll_top = 0;
        self.scroll_bottom = rows - 1;
        self.cursor_row = self.cursor_row.min(rows - 1);
        self.cursor_col = self.cursor_col.min(cols - 1);
        self.pending_wrap = false;
        if self.sync_output {
            if let Some(snap) = self.sync_snapshot.as_mut() {
                resize_snapshot_grid(snap, cols, rows);
            } else {
                self.sync_snapshot = Some(self.capture_viewport_snapshot());
            }
        } else {
            self.sync_snapshot = None;
        }
        if let Some(snap) = self.replay_snapshot.as_mut() {
            resize_snapshot_grid(snap, cols, rows);
        } else if let Some(base) = self.sigwinch_baseline.as_mut() {
            resize_snapshot_grid(base, cols, rows);
        }
        if self.scroll_offset > 0 {
            self.resize_saved_scroll = Some((self.scroll_offset, Instant::now()));
        }
        self.scroll_offset = self.scroll_offset.min(self.scrollback.len());
    }

    /// Re-wrap contiguous `wrapped` logical lines across `scrollback` + `grid` when the primary screen
    /// changes column width, keeping the cursor, bottom-pinned content, and scroll anchor intact (`H243`).
    #[allow(clippy::too_many_lines)] // single cohesive reflow pass tracking cursor & scrollback anchor
    fn reflow_primary(&mut self, new_cols: usize, new_rows: usize) {
        let old_sb = self.scrollback.len();
        let old_cursor_virt = old_sb + self.cursor_row;
        let old_cursor_col = self.cursor_col;
        let was_scrolled = self.scroll_offset > 0;
        let old_anchor_virt = old_sb.saturating_sub(self.scroll_offset);

        // Concatenate scrollback + live grid, dropping only blank trailing live rows below the cursor.
        let mut live_keep = self.grid.len();
        while live_keep > self.cursor_row + 1 && self.grid[live_keep - 1].is_blank() {
            live_keep -= 1;
        }
        let mut all_rows: Vec<Row> = Vec::with_capacity(old_sb + live_keep);
        all_rows.extend(self.scrollback.drain(..));
        all_rows.extend(self.grid.drain(..live_keep));
        self.grid.clear();

        let mut reflowed: Vec<Row> = Vec::with_capacity(all_rows.len());
        let mut new_cursor_virt: Option<(usize, usize)> = None;
        let mut new_anchor_virt: Option<usize> = None;

        let mut idx = 0;
        while idx < all_rows.len() {
            let start = idx;
            while idx + 1 < all_rows.len() && all_rows[idx].wrapped {
                idx += 1;
            }
            let end = idx; // inclusive
            idx += 1;

            // Assemble the logical line's cells and locate cursor / scroll-anchor offsets inside it.
            let mut logical: Vec<Cell> = Vec::new();
            let mut cursor_offset: Option<usize> = None;
            let mut anchor_here = false;
            for (rel, row) in all_rows[start..=end].iter().enumerate() {
                let virt = start + rel;
                if was_scrolled && virt == old_anchor_virt {
                    anchor_here = true;
                }
                let is_last = virt == end;
                let take_len = if is_last {
                    let trimmed = row.trimmed_len();
                    if virt == old_cursor_virt { trimmed.max(old_cursor_col) } else { trimmed }
                } else {
                    row.cells.len()
                };
                if virt == old_cursor_virt {
                    cursor_offset = Some(logical.len() + old_cursor_col.min(row.cells.len()));
                }
                logical.extend_from_slice(&row.cells[..take_len.min(row.cells.len())]);
            }

            if anchor_here {
                new_anchor_virt = Some(reflowed.len());
            }

            // Re-wrap logical cells into rows of width `new_cols`, never splitting a 2-cell wide glyph.
            if logical.is_empty() {
                if cursor_offset.is_some() {
                    new_cursor_virt = Some((reflowed.len(), 0));
                }
                reflowed.push(Row::blank(new_cols, None));
                continue;
            }
            let mut pos = 0;
            while pos < logical.len() {
                let row_idx = reflowed.len();
                let mut cells = Vec::with_capacity(new_cols);
                let mut col = 0;
                while pos < logical.len() {
                    let cell = logical[pos];
                    let w = usize::from(cell.width.max(1));
                    if cell.width == 2 && col + 2 > new_cols && col > 0 {
                        break;
                    }
                    if col >= new_cols {
                        break;
                    }
                    if cursor_offset == Some(pos) {
                        new_cursor_virt = Some((row_idx, col));
                    }
                    cells.push(cell);
                    col += 1;
                    pos += 1;
                    if w == 2 && pos < logical.len() && logical[pos].width == 0 && col < new_cols {
                        cells.push(logical[pos]);
                        col += 1;
                        pos += 1;
                    }
                }
                if cursor_offset == Some(pos) && pos == logical.len() {
                    if col < new_cols {
                        new_cursor_virt = Some((row_idx, col));
                    } else {
                        new_cursor_virt = Some((row_idx, new_cols - 1));
                    }
                }
                let wrapped = pos < logical.len();
                cells.resize(new_cols, Cell::default());
                reflowed.push(Row { cells, wrapped });
            }
        }

        // Split reflowed rows into `scrollback` (capped at MAX_SCROLLBACK) and `grid` (exact `new_rows`).
        let (cur_v, cur_c) = new_cursor_virt.unwrap_or((reflowed.len().saturating_sub(1), 0));
        let split_at = reflowed.len().saturating_sub(new_rows);
        let split_at = split_at.min(cur_v);
        let mut keep_sb_start = split_at.saturating_sub(MAX_SCROLLBACK);

        let mut iter = reflowed.into_iter();
        for _ in 0..keep_sb_start {
            let _ = iter.next();
        }
        for _ in keep_sb_start..split_at {
            if let Some(r) = iter.next() {
                self.scrollback.push_back(r);
            }
        }
        self.grid.extend(iter);
        let mut grid_start_virt = split_at;
        while self.grid.len() > new_rows {
            if self.grid.last().is_some_and(Row::is_blank)
                && cur_v.saturating_sub(grid_start_virt) + 1 < self.grid.len()
            {
                self.grid.pop();
            } else {
                let top = self.grid.remove(0);
                if self.push_scrollback_tracked(top) {
                    keep_sb_start += 1;
                }
                grid_start_virt += 1;
            }
        }
        while self.grid.len() < new_rows {
            self.grid.push(Row::blank(new_cols, None));
        }

        let sb_len = self.scrollback.len();
        self.cursor_row = cur_v.saturating_sub(grid_start_virt).min(new_rows - 1);
        self.cursor_col = cur_c.min(new_cols - 1);
        if was_scrolled {
            let adjusted_anchor = new_anchor_virt.unwrap_or(0).saturating_sub(keep_sb_start);
            self.scroll_offset = sb_len.saturating_sub(adjusted_anchor).min(sb_len);
        } else {
            self.scroll_offset = 0;
        }
    }

    fn push_scrollback_tracked(&mut self, row: Row) -> bool {
        let mut dropped = false;
        if self.scrollback.len() >= MAX_SCROLLBACK {
            self.scrollback.pop_front();
            dropped = true;
        }
        self.scrollback.push_back(row);
        dropped
    }

    fn resize_tab_stops(&mut self, new_cols: usize) {
        let old_len = self.tab_stops.len();
        self.tab_stops.resize(new_cols, false);
        for (c, stop) in self.tab_stops.iter_mut().enumerate().skip(old_len) {
            *stop = c > 0 && c % 8 == 0;
        }
    }

    fn next_tab_stop(&self, from_col: usize) -> usize {
        for c in (from_col + 1)..self.cols {
            if self.tab_stops.get(c).copied().unwrap_or(false) {
                return c;
            }
        }
        self.cols.saturating_sub(1)
    }

    fn prev_tab_stop(&self, from_col: usize) -> usize {
        for c in (0..from_col).rev() {
            if self.tab_stops.get(c).copied().unwrap_or(false) {
                return c;
            }
        }
        0
    }

    /// Return the row at virtual index `virt_row` (`0..total_lines()`).
    #[must_use]
    pub fn virtual_row(&self, virt_row: usize) -> &Row {
        let sb = self.scrollback.len();
        if virt_row < sb {
            &self.scrollback[virt_row]
        } else {
            let live = (virt_row - sb).min(self.rows.saturating_sub(1));
            &self.grid[live]
        }
    }

    /// Return the cells currently visible at viewport index `row_idx` (accounting for `scroll_offset`).
    #[must_use]
    pub fn visible_row(&self, row_idx: usize) -> &[Cell] {
        &self.virtual_row(self.viewport_to_virtual_row(row_idx)).cells
    }

    /// Return the row to paint at viewport index `row_idx`, preferring any active replay/sync freeze
    /// snapshot so mid-update TUI erases, post-`SIGWINCH` collapses, and 500 KiB history replays never
    /// tear or teleport visible content (`H254`).
    #[must_use]
    pub fn render_row(&self, row_idx: usize) -> &[Cell] {
        if let Some(snap) = &self.replay_snapshot
            && let Some(row) = snap.grid.get(row_idx)
        {
            return &row.cells;
        }
        if self.scroll_offset == 0
            && self.sync_output
            && let Some(snap) = &self.sync_snapshot
            && let Some(row) = snap.grid.get(row_idx)
        {
            return &row.cells;
        }
        self.visible_row(row_idx)
    }

    /// Return `(row, col, visible, style)` for painting the cursor, frozen consistently during
    /// replay freezes and `DEC 2026` synchronized updates.
    #[must_use]
    pub fn render_cursor(&self) -> (usize, usize, bool, CursorStyle) {
        if let Some(snap) = &self.replay_snapshot {
            return (snap.cursor_row, snap.cursor_col, snap.cursor_visible, snap.cursor_style);
        }
        if self.scroll_offset == 0
            && self.sync_output
            && let Some(snap) = &self.sync_snapshot
        {
            return (snap.cursor_row, snap.cursor_col, snap.cursor_visible, snap.cursor_style);
        }
        (self.cursor_row, self.cursor_col, self.cursor_visible, self.cursor_style)
    }

    /// Abort a stalled `CSI ? 2026 h` synchronized-output block after the safety timeout so output resumes painting.
    pub fn abort_sync_output(&mut self) {
        self.sync_output = false;
        self.sync_snapshot = None;
    }

    /// Plain-text dump of the currently visible viewport.
    #[must_use]
    pub fn visible_text(&self) -> String {
        let mut out = String::new();
        for r in 0..self.rows {
            let row = self.virtual_row(self.viewport_to_virtual_row(r));
            let line: String = row.cells.iter().filter(|c| c.width > 0).map(|c| c.ch).collect();
            out.push_str(line.trim_end());
            if r + 1 < self.rows {
                out.push('\n');
            }
        }
        out
    }

    /// Extract selected text between `a` and `b` (inclusive), joining auto-wrapped lines cleanly.
    #[must_use]
    pub fn selected_text(&self, a: GridPos, b: GridPos) -> String {
        let (start, end) = if a <= b { (a, b) } else { (b, a) };
        let max_row = self.total_lines().saturating_sub(1);
        let r0 = start.row.min(max_row);
        let r1 = end.row.min(max_row);
        let mut out = String::new();
        for r in r0..=r1 {
            let row = self.virtual_row(r);
            let c0 = if r == r0 { start.col.min(row.cells.len()) } else { 0 };
            let c1 = if r == r1 { (end.col + 1).min(row.cells.len()) } else { row.cells.len() };
            let slice: String = row.cells[c0..c1].iter().filter(|c| c.width > 0).map(|c| c.ch).collect();
            if r == r1 || !row.wrapped {
                out.push_str(slice.trim_end());
            } else {
                out.push_str(&slice);
            }
            if r < r1 && !row.wrapped {
                out.push('\n');
            }
        }
        out
    }

    /// Compute inclusive `(start, end)` column range for double-click word selection at `(virt_row, col)`.
    #[must_use]
    pub fn word_bounds_at(&self, virt_row: usize, col: usize) -> (GridPos, GridPos) {
        let row = self.virtual_row(virt_row.min(self.total_lines().saturating_sub(1)));
        if row.cells.is_empty() {
            return (GridPos { row: virt_row, col: 0 }, GridPos { row: virt_row, col: 0 });
        }
        let idx = col.min(row.cells.len() - 1);
        let is_word = |ch: char| {
            ch.is_alphanumeric()
                || matches!(ch, '_' | '-' | '.' | '/' | ':' | '~' | '@' | '+' | '%' | '=' | '?' | '&' | '#')
        };
        let target = is_word(row.cells[idx].ch);
        let mut start = idx;
        while start > 0 && is_word(row.cells[start - 1].ch) == target && row.cells[start - 1].ch != ' ' {
            start -= 1;
        }
        let mut end = idx;
        while end + 1 < row.cells.len() && is_word(row.cells[end + 1].ch) == target && row.cells[end + 1].ch != ' ' {
            end += 1;
        }
        (GridPos { row: virt_row, col: start }, GridPos { row: virt_row, col: end })
    }

    /// Detect an `http://` or `https://` URL covering `(virt_row, col)` (for `Ctrl+Click` open).
    #[must_use]
    pub fn url_at(&self, virt_row: usize, col: usize) -> Option<String> {
        let row = self.virtual_row(virt_row.min(self.total_lines().saturating_sub(1)));
        if col >= row.cells.len() {
            return None;
        }
        let line: String = row.cells.iter().map(|c| if c.width == 0 { ' ' } else { c.ch }).collect();
        for prefix in ["https://", "http://"] {
            let mut search_from = 0;
            while let Some(rel) = line[search_from..].find(prefix) {
                let byte_start = search_from + rel;
                let char_start = line[..byte_start].chars().count();
                let mut byte_end = byte_start;
                for (off, ch) in line[byte_start..].char_indices() {
                    if ch.is_whitespace() || matches!(ch, '"' | '\'' | '<' | '>' | '`' | '[' | ']') {
                        break;
                    }
                    byte_end = byte_start + off + ch.len_utf8();
                }
                let trimmed = line[byte_start..byte_end].trim_end_matches(['.', ',', ';', ':', ')', '!']);
                let char_end = char_start + trimmed.chars().count();
                if col >= char_start && col < char_end && trimmed.len() > prefix.len() {
                    return Some(trimmed.to_owned());
                }
                search_from = byte_end.max(byte_start + prefix.len());
            }
        }
        None
    }

    /// Case-insensitive substring search across the full scrollback + live viewport.
    #[must_use]
    pub fn search(&self, needle: &str) -> Vec<SearchHit> {
        let query = needle.to_lowercase();
        if query.is_empty() {
            return Vec::new();
        }
        let q_chars = query.chars().count();
        let mut hits = Vec::new();
        for virt_row in 0..self.total_lines() {
            let row = self.virtual_row(virt_row);
            let mut text = String::with_capacity(row.cells.len());
            let mut col_map = Vec::with_capacity(row.cells.len());
            for (c, cell) in row.cells.iter().enumerate() {
                if cell.width == 0 {
                    continue;
                }
                for low in cell.ch.to_lowercase() {
                    text.push(low);
                    col_map.push(c);
                }
            }
            let mut start_byte = 0;
            while let Some(found) = text[start_byte..].find(&query) {
                let abs = start_byte + found;
                let char_idx = text[..abs].chars().count();
                if let (Some(&start_col), Some(&last_col)) =
                    (col_map.get(char_idx), col_map.get(char_idx + q_chars.saturating_sub(1)))
                {
                    hits.push(SearchHit { row: virt_row, start_col, end_col: (last_col + 1).min(self.cols) });
                }
                start_byte = abs + query.len().max(1);
            }
        }
        hits
    }

    /// Feed raw PTY bytes into the terminal state machine.
    pub fn feed(&mut self, bytes: &[u8]) {
        if !bytes.is_empty() && self.sigwinch_sent_at.is_some() && self.sigwinch_first_output_at.is_none() {
            self.sigwinch_first_output_at = Some(Instant::now());
        }
        for &b in bytes {
            self.feed_byte(b);
        }
    }

    fn feed_byte(&mut self, b: u8) {
        match self.state {
            ParserState::Ground => self.handle_ground(b),
            ParserState::Escape => self.handle_escape(b),
            ParserState::EscapeCharset => self.state = ParserState::Ground,
            ParserState::Csi => self.handle_csi(b),
            ParserState::Osc => self.handle_osc(b),
            ParserState::OscEsc => {
                if b == b'\\' {
                    self.apply_osc();
                    self.osc_buf.clear();
                    self.state = ParserState::Ground;
                } else {
                    self.osc_buf.clear();
                    self.state = ParserState::Escape;
                    self.handle_escape(b);
                }
            }
            ParserState::StringSkip => {
                if b == 0x1B {
                    self.state = ParserState::StringSkipEsc;
                } else if b == 0x07 {
                    self.state = ParserState::Ground;
                }
            }
            ParserState::StringSkipEsc => {
                self.state = if b == b'\\' { ParserState::Ground } else { ParserState::StringSkip };
            }
        }
    }

    fn handle_ground(&mut self, b: u8) {
        if !self.utf8_buf.is_empty() {
            if b & 0xC0 == 0x80 {
                self.utf8_buf.push(b);
                if let Ok(s) = std::str::from_utf8(&self.utf8_buf) {
                    let chars: Vec<char> = s.chars().collect();
                    self.utf8_buf.clear();
                    for ch in chars {
                        self.put_char(ch);
                    }
                } else if self.utf8_buf.len() >= 4 {
                    self.utf8_buf.clear();
                }
                return;
            }
            self.utf8_buf.clear();
        }
        match b {
            0x1B => self.state = ParserState::Escape,
            b'\r' => {
                self.cursor_col = 0;
                self.pending_wrap = false;
            }
            b'\n' | 0x0B | 0x0C => {
                self.pending_wrap = false;
                self.line_feed();
            }
            0x08 => {
                self.pending_wrap = false;
                self.cursor_col = self.cursor_col.saturating_sub(1);
            }
            b'\t' => {
                self.pending_wrap = false;
                self.cursor_col = self.next_tab_stop(self.cursor_col);
            }
            0x00..=0x1F | 0x7F => {}
            0x20..=0x7E => self.put_char(char::from(b)),
            _ => self.utf8_buf.push(b),
        }
    }

    fn handle_escape(&mut self, b: u8) {
        match b {
            b'[' => {
                self.csi_buf.clear();
                self.state = ParserState::Csi;
            }
            b']' => {
                self.osc_buf.clear();
                self.state = ParserState::Osc;
            }
            b'P' | b'_' | b'^' | b'X' => {
                // DCS, APC, PM, SOS control strings: consume cleanly until ST (`ESC \`).
                self.state = ParserState::StringSkip;
            }
            b'(' | b')' | b'*' | b'+' | b'#' => {
                self.state = ParserState::EscapeCharset;
            }
            b'7' => {
                self.saved_cursor = (self.cursor_row, self.cursor_col, self.attr, self.pending_wrap, self.origin_mode);
                self.state = ParserState::Ground;
            }
            b'8' => {
                self.cursor_row = self.saved_cursor.0.min(self.rows - 1);
                self.cursor_col = self.saved_cursor.1.min(self.cols - 1);
                self.attr = self.saved_cursor.2;
                self.pending_wrap = self.saved_cursor.3;
                self.origin_mode = self.saved_cursor.4;
                self.state = ParserState::Ground;
            }
            b'H' => {
                // HTS: Horizontal Tab Set at current column.
                if let Some(slot) = self.tab_stops.get_mut(self.cursor_col) {
                    *slot = true;
                }
                self.state = ParserState::Ground;
            }
            b'D' => {
                self.pending_wrap = false;
                self.line_feed();
                self.state = ParserState::Ground;
            }
            b'E' => {
                self.cursor_col = 0;
                self.pending_wrap = false;
                self.line_feed();
                self.state = ParserState::Ground;
            }
            b'M' => {
                self.pending_wrap = false;
                self.reverse_index();
                self.state = ParserState::Ground;
            }
            b'c' => {
                self.reset_full();
                self.state = ParserState::Ground;
            }
            _ => self.state = ParserState::Ground,
        }
    }

    fn reset_full(&mut self) {
        self.grid = (0..self.rows).map(|_| Row::blank(self.cols, None)).collect();
        self.alt_saved = None;
        self.cursor_row = 0;
        self.cursor_col = 0;
        self.pending_wrap = false;
        self.scroll_top = 0;
        self.scroll_bottom = self.rows - 1;
        self.tab_stops = default_tab_stops(self.cols);
        self.insert_mode = false;
        self.origin_mode = false;
        self.attr = Attr::default();
        self.last_char = None;
        self.cursor_visible = true;
        self.cursor_style = CursorStyle::Block;
        self.auto_wrap = true;
        self.app_cursor_keys = false;
        self.bracketed_paste = false;
        self.focus_reporting = false;
        self.sync_output = false;
        self.sync_snapshot = None;
        self.mouse_mode = MouseMode::None;
        self.mouse_sgr = false;
    }

    fn handle_csi(&mut self, b: u8) {
        match b {
            0x1B => {
                // ESC aborts any in-progress CSI and starts a fresh escape sequence.
                self.csi_buf.clear();
                self.state = ParserState::Escape;
            }
            0x18 | 0x1A => {
                // CAN / SUB cancel an escape sequence cleanly.
                self.csi_buf.clear();
                self.state = ParserState::Ground;
            }
            0x00..=0x17 | 0x19 | 0x1C..=0x1F => {
                // VT500 rule: C0 controls execute immediately inside CSI without aborting the sequence.
                self.handle_c0(b);
            }
            0x40..=0x7E => {
                self.apply_csi(char::from(b));
                self.csi_buf.clear();
                self.state = ParserState::Ground;
            }
            _ if self.csi_buf.len() < 256 => {
                self.csi_buf.push(char::from(b));
            }
            _ => {}
        }
    }

    fn handle_c0(&mut self, b: u8) {
        match b {
            b'\r' => {
                self.cursor_col = 0;
                self.pending_wrap = false;
            }
            b'\n' | 0x0B | 0x0C => {
                self.pending_wrap = false;
                self.line_feed();
            }
            0x08 => {
                self.pending_wrap = false;
                self.cursor_col = self.cursor_col.saturating_sub(1);
            }
            b'\t' => {
                self.pending_wrap = false;
                self.cursor_col = self.next_tab_stop(self.cursor_col);
            }
            _ => {}
        }
    }

    fn handle_osc(&mut self, b: u8) {
        match b {
            0x07 => {
                self.apply_osc();
                self.osc_buf.clear();
                self.state = ParserState::Ground;
            }
            0x18 | 0x1A => {
                self.osc_buf.clear();
                self.state = ParserState::Ground;
            }
            0x1B => self.state = ParserState::OscEsc,
            _ if self.osc_buf.len() < 1024 => self.osc_buf.push(b),
            _ => {}
        }
    }

    fn apply_osc(&mut self) {
        let osc_text = String::from_utf8_lossy(&self.osc_buf);
        let Some((code, payload)) = osc_text.split_once(';') else {
            return;
        };
        match code {
            "0" | "2" => {
                let trimmed = payload.trim();
                if !trimmed.is_empty() {
                    trimmed.clone_into(&mut self.title);
                }
            }
            "10" if payload.trim() == "?" => {
                let c = self.default_fg;
                self.pending_replies.push(
                    format!("\x1b]10;rgb:{0:02x}{0:02x}/{1:02x}{1:02x}/{2:02x}{2:02x}\x1b\\", c.r, c.g, c.b)
                        .into_bytes(),
                );
            }
            "11" if payload.trim() == "?" => {
                let c = self.default_bg;
                self.pending_replies.push(
                    format!("\x1b]11;rgb:{0:02x}{0:02x}/{1:02x}{1:02x}/{2:02x}{2:02x}\x1b\\", c.r, c.g, c.b)
                        .into_bytes(),
                );
            }
            _ => {}
        }
    }

    #[allow(clippy::too_many_lines)] // standard ECMA-48 CSI dispatch table
    fn apply_csi(&mut self, final_ch: char) {
        let buf = self.csi_buf.clone();
        // Private prefix (`?`, `>`, `=`, `<`) and trailing intermediate (` ` for DECSCUSR).
        let (prefix, rest) = if let Some(first) = buf.chars().next()
            && matches!(first, '?' | '>' | '=' | '<')
        {
            (Some(first), &buf[first.len_utf8()..])
        } else {
            (None, buf.as_str())
        };
        let (param_str, intermediate) = if let Some(last) = rest.chars().last()
            && matches!(last, ' ' | '$' | '!' | '"' | '\'')
        {
            (&rest[..rest.len() - last.len_utf8()], Some(last))
        } else {
            (rest, None)
        };

        if prefix == Some('>') {
            if final_ch == 'c' {
                // Secondary Device Attributes (DA2): VT220-compatible NeoDesk Terminal.
                self.pending_replies.push(b"\x1b[>0;10;1c".to_vec());
            }
            return;
        }
        if matches!(prefix, Some('=' | '<')) {
            return;
        }

        if intermediate == Some(' ') {
            if final_ch == 'q' {
                let mode = param_str.parse::<usize>().unwrap_or(0);
                self.cursor_style = match mode {
                    3 | 4 => CursorStyle::Underline,
                    5 | 6 => CursorStyle::Bar,
                    _ => CursorStyle::Block,
                };
            }
            return;
        }

        if intermediate == Some('$') {
            if final_ch == 'p' {
                // DECRQM: Request Mode (DEC private `CSI ? Ps $ p` or ANSI `CSI Ps $ p`).
                let mode = param_str.parse::<usize>().unwrap_or(0);
                if prefix == Some('?') {
                    let status = self.query_dec_mode(mode);
                    self.pending_replies.push(format!("\x1b[?{mode};{status}$y").into_bytes());
                } else if prefix.is_none() {
                    let status = match mode {
                        4 => {
                            if self.insert_mode {
                                1
                            } else {
                                2
                            }
                        }
                        _ => 0,
                    };
                    self.pending_replies.push(format!("\x1b[{mode};{status}$y").into_bytes());
                }
            }
            return;
        }

        if intermediate.is_some() {
            return;
        }

        if prefix == Some('?') {
            let modes: Vec<usize> =
                param_str.split(';').filter(|s| !s.is_empty()).map(|s| s.parse::<usize>().unwrap_or(0)).collect();
            if final_ch == 'W' && modes.contains(&5) {
                // DECST8C: reset tab stops to every 8 columns.
                self.tab_stops = default_tab_stops(self.cols);
            } else {
                self.apply_private_modes(&modes, final_ch);
            }
            return;
        }

        if final_ch == 'm' {
            self.apply_sgr_raw(param_str);
            return;
        }

        let params: Vec<usize> = if param_str.is_empty() {
            Vec::new()
        } else {
            param_str.split(';').map(|s| s.parse::<usize>().unwrap_or(0)).collect()
        };
        let p0 = params.first().copied().unwrap_or(0);
        let p1 = params.get(1).copied().unwrap_or(0);

        match final_ch {
            'A' | 'k' => {
                self.pending_wrap = false;
                let top = if self.cursor_row >= self.scroll_top { self.scroll_top } else { 0 };
                self.cursor_row = self.cursor_row.saturating_sub(p0.max(1)).max(top);
            }
            'B' | 'e' => {
                self.pending_wrap = false;
                let bot = if self.cursor_row <= self.scroll_bottom { self.scroll_bottom } else { self.rows - 1 };
                self.cursor_row = self.cursor_row.saturating_add(p0.max(1)).min(bot);
            }
            'C' | 'a' => {
                self.pending_wrap = false;
                self.cursor_col = self.cursor_col.saturating_add(p0.max(1)).min(self.cols - 1);
            }
            'D' | 'j' => {
                self.pending_wrap = false;
                self.cursor_col = self.cursor_col.saturating_sub(p0.max(1));
            }
            'E' => {
                self.pending_wrap = false;
                let bot = if self.cursor_row <= self.scroll_bottom { self.scroll_bottom } else { self.rows - 1 };
                self.cursor_row = self.cursor_row.saturating_add(p0.max(1)).min(bot);
                self.cursor_col = 0;
            }
            'F' => {
                self.pending_wrap = false;
                let top = if self.cursor_row >= self.scroll_top { self.scroll_top } else { 0 };
                self.cursor_row = self.cursor_row.saturating_sub(p0.max(1)).max(top);
                self.cursor_col = 0;
            }
            'G' | '`' => {
                self.pending_wrap = false;
                self.cursor_col = p0.saturating_sub(1).min(self.cols - 1);
            }
            'I' => {
                // CHT: Cursor Horizontal Forward Tabulation (`p0` tab stops forward).
                self.pending_wrap = false;
                for _ in 0..p0.max(1) {
                    let next = self.next_tab_stop(self.cursor_col);
                    self.cursor_col = next;
                    if next + 1 >= self.cols {
                        break;
                    }
                }
            }
            'Z' => {
                // CBT: Cursor Backward Tabulation (`p0` tab stops backward).
                self.pending_wrap = false;
                for _ in 0..p0.max(1) {
                    let prev = self.prev_tab_stop(self.cursor_col);
                    self.cursor_col = prev;
                    if prev == 0 {
                        break;
                    }
                }
            }
            'g' => {
                // TBC: Tabulation Clear (`0` current col, `3` all tab stops).
                match p0 {
                    0 => {
                        if let Some(slot) = self.tab_stops.get_mut(self.cursor_col) {
                            *slot = false;
                        }
                    }
                    3 => self.tab_stops.fill(false),
                    _ => {}
                }
            }
            'h' => {
                // SM: ANSI Set Mode (`4` = IRM Insert Mode).
                for &mode in &params {
                    if mode == 4 {
                        self.insert_mode = true;
                    }
                }
            }
            'l' => {
                // RM: ANSI Reset Mode (`4` = IRM Replace Mode).
                for &mode in &params {
                    if mode == 4 {
                        self.insert_mode = false;
                    }
                }
            }
            'd' => {
                self.pending_wrap = false;
                let base = if self.origin_mode { self.scroll_top } else { 0 };
                let max_r = if self.origin_mode { self.scroll_bottom } else { self.rows - 1 };
                self.cursor_row = base.saturating_add(p0.saturating_sub(1)).min(max_r);
            }
            'H' | 'f' => {
                self.pending_wrap = false;
                let base = if self.origin_mode { self.scroll_top } else { 0 };
                let max_r = if self.origin_mode { self.scroll_bottom } else { self.rows - 1 };
                self.cursor_row = base.saturating_add(p0.saturating_sub(1)).min(max_r);
                self.cursor_col = p1.saturating_sub(1).min(self.cols - 1);
            }
            'J' => {
                self.pending_wrap = false;
                self.erase_display(p0);
            }
            'K' => {
                self.pending_wrap = false;
                self.erase_line(p0);
            }
            'X' => {
                self.pending_wrap = false;
                let n = p0.max(1).min(self.cols - self.cursor_col);
                let bg = self.attr.bg;
                let end = self.cursor_col + n;
                clear_orphaned_wide_boundary(&mut self.grid[self.cursor_row].cells, self.cursor_col, end, bg);
                for cell in &mut self.grid[self.cursor_row].cells[self.cursor_col..end] {
                    *cell = Cell::blank_with_bg(bg);
                }
            }
            'L' => {
                self.pending_wrap = false;
                if self.cursor_row >= self.scroll_top && self.cursor_row <= self.scroll_bottom {
                    let n = p0.max(1).min(self.scroll_bottom - self.cursor_row + 1);
                    let bg = self.attr.bg;
                    for _ in 0..n {
                        self.grid.remove(self.scroll_bottom);
                        self.grid.insert(self.cursor_row, Row::blank(self.cols, bg));
                    }
                }
            }
            'M' => {
                self.pending_wrap = false;
                if self.cursor_row >= self.scroll_top && self.cursor_row <= self.scroll_bottom {
                    let n = p0.max(1).min(self.scroll_bottom - self.cursor_row + 1);
                    let bg = self.attr.bg;
                    for _ in 0..n {
                        self.grid.remove(self.cursor_row);
                        self.grid.insert(self.scroll_bottom, Row::blank(self.cols, bg));
                    }
                }
            }
            'S' => {
                let n = p0.max(1).min(self.scroll_bottom - self.scroll_top + 1);
                self.scroll_region_up(n);
            }
            'T' => {
                let n = p0.max(1).min(self.scroll_bottom - self.scroll_top + 1);
                self.scroll_region_down(n);
            }
            'P' => {
                self.pending_wrap = false;
                let n = p0.max(1).min(self.cols - self.cursor_col);
                let bg = self.attr.bg;
                let end = self.cursor_col + n;
                let row = &mut self.grid[self.cursor_row].cells;
                clear_orphaned_wide_boundary(row, self.cursor_col, end, bg);
                row.drain(self.cursor_col..end);
                row.resize(self.cols, Cell::blank_with_bg(bg));
            }
            '@' => {
                self.pending_wrap = false;
                let n = p0.max(1).min(self.cols - self.cursor_col);
                let bg = self.attr.bg;
                let row = &mut self.grid[self.cursor_row].cells;
                clear_orphaned_wide_boundary(row, self.cursor_col, self.cursor_col, bg);
                for _ in 0..n {
                    row.insert(self.cursor_col, Cell::blank_with_bg(bg));
                }
                row.truncate(self.cols);
                if let Some(last) = row.last_mut()
                    && last.width == 2
                {
                    *last = Cell::blank_with_bg(bg);
                }
            }
            'b' => {
                if let Some(ch) = self.last_char {
                    let n = p0.max(1).min(self.cols * self.rows);
                    for _ in 0..n {
                        self.put_char(ch);
                    }
                }
            }
            'r' => {
                self.pending_wrap = false;
                let top = p0.saturating_sub(1);
                let bot = if p1 == 0 { self.rows - 1 } else { p1.saturating_sub(1).min(self.rows - 1) };
                if top < bot {
                    self.scroll_top = top;
                    self.scroll_bottom = bot;
                } else {
                    self.scroll_top = 0;
                    self.scroll_bottom = self.rows - 1;
                }
                self.cursor_row = if self.origin_mode { self.scroll_top } else { 0 };
                self.cursor_col = 0;
            }
            'n' => match p0 {
                5 => self.pending_replies.push(b"\x1b[0n".to_vec()),
                6 => {
                    let row_out = if self.origin_mode {
                        self.cursor_row.saturating_sub(self.scroll_top) + 1
                    } else {
                        self.cursor_row + 1
                    };
                    self.pending_replies.push(format!("\x1b[{};{}R", row_out, self.cursor_col + 1).into_bytes());
                }
                _ => {}
            },
            'c' if p0 == 0 => {
                // Primary Device Attributes (DA1): VT220 with ANSI colour.
                self.pending_replies.push(b"\x1b[?62;22c".to_vec());
            }
            's' => {
                self.saved_cursor = (self.cursor_row, self.cursor_col, self.attr, self.pending_wrap, self.origin_mode);
            }
            'u' => {
                self.cursor_row = self.saved_cursor.0.min(self.rows - 1);
                self.cursor_col = self.saved_cursor.1.min(self.cols - 1);
                self.attr = self.saved_cursor.2;
                self.pending_wrap = self.saved_cursor.3;
                self.origin_mode = self.saved_cursor.4;
            }
            _ => {}
        }
    }

    fn query_dec_mode(&self, mode: usize) -> u8 {
        let on = match mode {
            1 => self.app_cursor_keys,
            6 => self.origin_mode,
            7 => self.auto_wrap,
            25 => self.cursor_visible,
            1000 => self.mouse_mode == MouseMode::Normal,
            1002 => self.mouse_mode == MouseMode::Button,
            1003 => self.mouse_mode == MouseMode::Any,
            1004 => self.focus_reporting,
            1006 => self.mouse_sgr,
            1049 | 47 | 1047 => self.in_alt_screen(),
            2004 => self.bracketed_paste,
            2026 => self.sync_output,
            _ => return 0,
        };
        if on { 1 } else { 2 }
    }

    fn apply_private_modes(&mut self, modes: &[usize], final_ch: char) {
        let on = match final_ch {
            'h' => true,
            'l' => false,
            _ => return,
        };
        for &mode in modes {
            match mode {
                1 => self.app_cursor_keys = on,
                6 => {
                    self.origin_mode = on;
                    self.pending_wrap = false;
                    self.cursor_row = if on { self.scroll_top } else { 0 };
                    self.cursor_col = 0;
                }
                7 => self.auto_wrap = on,
                25 => self.cursor_visible = on,
                1000 => {
                    self.mouse_mode = if on {
                        MouseMode::Normal
                    } else if self.mouse_mode == MouseMode::Normal {
                        MouseMode::None
                    } else {
                        self.mouse_mode
                    };
                }
                1002 => {
                    self.mouse_mode = if on {
                        MouseMode::Button
                    } else if self.mouse_mode == MouseMode::Button {
                        MouseMode::None
                    } else {
                        self.mouse_mode
                    };
                }
                1003 => {
                    self.mouse_mode = if on {
                        MouseMode::Any
                    } else if self.mouse_mode == MouseMode::Any {
                        MouseMode::None
                    } else {
                        self.mouse_mode
                    };
                }
                1004 => self.focus_reporting = on,
                1006 => self.mouse_sgr = on,
                1049 | 47 | 1047 => {
                    if on && self.alt_saved.is_none() {
                        let blank = (0..self.rows).map(|_| Row::blank(self.cols, None)).collect();
                        let saved = std::mem::replace(&mut self.grid, blank);
                        self.alt_saved = Some(SavedMainScreen {
                            grid: saved,
                            cols: self.cols,
                            rows: self.rows,
                            cursor_row: self.cursor_row,
                            cursor_col: self.cursor_col,
                            pending_wrap: self.pending_wrap,
                            scroll_top: self.scroll_top,
                            scroll_bottom: self.scroll_bottom,
                            attr: self.attr,
                        });
                        self.cursor_row = 0;
                        self.cursor_col = 0;
                        self.pending_wrap = false;
                        self.scroll_top = 0;
                        self.scroll_bottom = self.rows - 1;
                        self.scroll_offset = 0;
                        self.clear_replay_freeze_state();
                    } else if !on && let Some(saved) = self.alt_saved.take() {
                        let target_cols = self.cols;
                        let target_rows = self.rows;
                        self.grid = saved.grid;
                        self.cols = saved.cols;
                        self.rows = saved.rows;
                        self.cursor_row = saved.cursor_row.min(self.rows.saturating_sub(1));
                        self.cursor_col = saved.cursor_col.min(self.cols.saturating_sub(1));
                        self.pending_wrap = saved.pending_wrap;
                        self.scroll_top = saved.scroll_top.min(self.rows.saturating_sub(1));
                        self.scroll_bottom = saved.scroll_bottom.min(self.rows.saturating_sub(1)).max(self.scroll_top);
                        self.clear_replay_freeze_state();
                        if mode == 1049 {
                            self.attr = saved.attr;
                        }
                        if self.cols != target_cols || self.rows != target_rows {
                            // Reflow & push excess lines into scrollback via the standard primary-screen resize
                            // path so shrinking the window during a full-screen app never discards shell output (`H11`).
                            self.resize(target_cols, target_rows);
                        }
                    }
                }
                2004 => self.bracketed_paste = on,
                2026 => self.set_sync_output(on),
                _ => {}
            }
        }
    }

    fn erase_display(&mut self, mode: usize) {
        let bg = self.attr.bg;
        match mode {
            0 => {
                self.erase_line(0);
                for r in (self.cursor_row + 1)..self.rows {
                    self.grid[r].clear_with_bg(bg);
                }
            }
            1 => {
                for r in 0..self.cursor_row {
                    self.grid[r].clear_with_bg(bg);
                }
                self.erase_line(1);
            }
            2 => {
                if !self.in_alt_screen() && !self.sync_output {
                    if self.replay_snapshot.is_some() {
                        // Already holding a clean pre-SIGWINCH baseline: keep it intact and upgrade to FullReplay.
                        self.replay_freeze_kind = Some(ReplayFreezeKind::FullReplay);
                    } else if self.non_blank_row_count() >= 2 {
                        // Freeze the clean visible viewport before clearing so un-bracketed multi-chunk
                        // TUI history replays (`CSI 2 J + CSI 3 J + 500 KiB`) never flash mid-history (`H254`).
                        self.replay_snapshot = Some(self.capture_viewport_snapshot());
                        self.replay_freeze_kind = Some(ReplayFreezeKind::FullReplay);
                    }
                }
                for row in &mut self.grid {
                    row.clear_with_bg(bg);
                }
            }
            3 => {
                // Standard xterm/VT `CSI 3 J` erases ONLY scrollback history, preserving the live grid (`H253`).
                // If triggered shortly after a resize while the user was scrolled up, remember their scroll
                // offset so `finish_replay_freeze` restores it once the TUI finishes replaying history (`H254`).
                if self.scroll_offset > 0 {
                    self.pending_scroll_restore = Some(self.scroll_offset);
                } else if let Some((saved, at)) = self.resize_saved_scroll
                    && at.elapsed() <= RESIZE_SCROLL_PRESERVE_WINDOW
                {
                    self.pending_scroll_restore = Some(saved);
                }
                self.scrollback.clear();
                self.scroll_offset = 0;
            }
            _ => {}
        }
    }

    fn erase_line(&mut self, mode: usize) {
        let bg = self.attr.bg;
        let row = &mut self.grid[self.cursor_row];
        match mode {
            0 => {
                clear_orphaned_wide_boundary(&mut row.cells, self.cursor_col, self.cols, bg);
                row.cells[self.cursor_col..].fill(Cell::blank_with_bg(bg));
                row.wrapped = false;
            }
            1 => {
                let end = (self.cursor_col + 1).min(self.cols);
                clear_orphaned_wide_boundary(&mut row.cells, 0, end, bg);
                row.cells[..end].fill(Cell::blank_with_bg(bg));
            }
            2 => row.clear_with_bg(bg),
            _ => {}
        }
    }

    /// Parse SGR parameters supporting both semicolon (`38;2;r;g;b`) and colon subparam (`38:2::r:g:b`, `4:3`) syntax.
    fn apply_sgr_raw(&mut self, param_str: &str) {
        if param_str.is_empty() {
            self.attr = Attr::default();
            return;
        }
        let tokens: Vec<&str> = param_str.split(';').collect();
        let mut i = 0;
        while i < tokens.len() {
            let tok = tokens[i];
            if tok.contains(':') {
                let parts: Vec<Option<usize>> =
                    tok.split(':').map(|s| if s.is_empty() { None } else { s.parse::<usize>().ok() }).collect();
                match parts.first().copied().flatten().unwrap_or(0) {
                    4 => self.attr.set_flag(FLAG_UNDERLINE, parts.get(1).copied().flatten().unwrap_or(1) != 0),
                    code @ (38 | 48) => {
                        let is_fg = code == 38;
                        let mode = parts.get(1).copied().flatten().unwrap_or(0);
                        if mode == 5
                            && let Some(idx) = parts.get(2).copied().flatten()
                        {
                            self.set_color(is_fg, ansi256_color(u8::try_from(idx.min(255)).unwrap_or(0)));
                        } else if mode == 2 {
                            // `38:2:cs:r:g:b` (6 parts) or `38:2:r:g:b` (5 parts).
                            let (r_i, g_i, b_i) = if parts.len() >= 6 { (3, 4, 5) } else { (2, 3, 4) };
                            if let (Some(r), Some(g), Some(b)) = (
                                parts.get(r_i).copied().flatten(),
                                parts.get(g_i).copied().flatten(),
                                parts.get(b_i).copied().flatten(),
                            ) {
                                self.set_color(
                                    is_fg,
                                    Color::new(
                                        u8::try_from(r.min(255)).unwrap_or(0),
                                        u8::try_from(g.min(255)).unwrap_or(0),
                                        u8::try_from(b.min(255)).unwrap_or(0),
                                    ),
                                );
                            }
                        }
                    }
                    _ => {}
                }
                i += 1;
                continue;
            }

            let val = tok.parse::<usize>().unwrap_or(0);
            match val {
                0 => self.attr = Attr::default(),
                1 => self.attr.set_flag(FLAG_BOLD, true),
                2 => self.attr.set_flag(FLAG_DIM, true),
                3 => self.attr.set_flag(FLAG_ITALIC, true),
                4 => self.attr.set_flag(FLAG_UNDERLINE, true),
                7 => self.attr.set_flag(FLAG_INVERSE, true),
                8 => self.attr.set_flag(FLAG_HIDDEN, true),
                9 => self.attr.set_flag(FLAG_STRIKE, true),
                22 => {
                    self.attr.set_flag(FLAG_BOLD, false);
                    self.attr.set_flag(FLAG_DIM, false);
                }
                23 => self.attr.set_flag(FLAG_ITALIC, false),
                24 => self.attr.set_flag(FLAG_UNDERLINE, false),
                27 => self.attr.set_flag(FLAG_INVERSE, false),
                28 => self.attr.set_flag(FLAG_HIDDEN, false),
                29 => self.attr.set_flag(FLAG_STRIKE, false),
                c @ 30..=37 => self.attr.fg = Some(ANSI16[c - 30]),
                39 => self.attr.fg = None,
                c @ 40..=47 => self.attr.bg = Some(ANSI16[c - 40]),
                49 => self.attr.bg = None,
                c @ 90..=97 => self.attr.fg = Some(ANSI16[8 + c - 90]),
                c @ 100..=107 => self.attr.bg = Some(ANSI16[8 + c - 100]),
                38 | 48 => {
                    let is_fg = val == 38;
                    let mode = tokens.get(i + 1).and_then(|s| s.parse::<usize>().ok());
                    if mode == Some(5)
                        && let Some(idx) = tokens.get(i + 2).and_then(|s| s.parse::<usize>().ok())
                    {
                        self.set_color(is_fg, ansi256_color(u8::try_from(idx.min(255)).unwrap_or(0)));
                        i += 2;
                    } else if mode == Some(2)
                        && let (Some(r), Some(g), Some(b)) = (
                            tokens.get(i + 2).and_then(|s| s.parse::<usize>().ok()),
                            tokens.get(i + 3).and_then(|s| s.parse::<usize>().ok()),
                            tokens.get(i + 4).and_then(|s| s.parse::<usize>().ok()),
                        )
                    {
                        self.set_color(
                            is_fg,
                            Color::new(
                                u8::try_from(r.min(255)).unwrap_or(0),
                                u8::try_from(g.min(255)).unwrap_or(0),
                                u8::try_from(b.min(255)).unwrap_or(0),
                            ),
                        );
                        i += 4;
                    }
                }
                _ => {}
            }
            i += 1;
        }
    }

    fn set_color(&mut self, is_fg: bool, col: Color) {
        if is_fg {
            self.attr.fg = Some(col);
        } else {
            self.attr.bg = Some(col);
        }
    }

    fn put_char(&mut self, ch: char) {
        let w = usize::from(char_width(ch));
        if w == 0 {
            return;
        }
        self.last_char = Some(ch);
        if self.pending_wrap && self.auto_wrap {
            self.grid[self.cursor_row].wrapped = true;
            self.cursor_col = 0;
            self.pending_wrap = false;
            self.line_feed();
        }
        if w == 2 && self.cursor_col + 1 >= self.cols && self.auto_wrap {
            self.grid[self.cursor_row].cells[self.cursor_col] = Cell::blank_with_bg(self.attr.bg);
            self.grid[self.cursor_row].wrapped = true;
            self.cursor_col = 0;
            self.line_feed();
        }
        // When Insert Mode (IRM, `CSI 4 h`) is active, shift cells right before writing `ch`.
        if self.insert_mode {
            let row = &mut self.grid[self.cursor_row].cells;
            clear_orphaned_wide_boundary(row, self.cursor_col, self.cursor_col, self.attr.bg);
            for _ in 0..w {
                row.insert(self.cursor_col, Cell::blank_with_bg(self.attr.bg));
            }
            row.truncate(self.cols);
            if let Some(last) = row.last_mut()
                && last.width == 2
            {
                *last = Cell::blank_with_bg(self.attr.bg);
            }
        }

        // Clear orphaned half if overwriting part of an existing 2-cell glyph.
        let end = (self.cursor_col + w).min(self.cols);
        clear_orphaned_wide_boundary(&mut self.grid[self.cursor_row].cells, self.cursor_col, end, self.attr.bg);

        self.grid[self.cursor_row].cells[self.cursor_col] =
            Cell { ch, attr: self.attr, width: u8::try_from(w).unwrap_or(1) };
        if w == 2 && self.cursor_col + 1 < self.cols {
            self.grid[self.cursor_row].cells[self.cursor_col + 1] = Cell { ch: ' ', attr: self.attr, width: 0 };
        }
        if self.cursor_col + w >= self.cols {
            self.cursor_col = self.cols - 1;
            if self.auto_wrap {
                self.pending_wrap = true;
            }
        } else {
            self.cursor_col += w;
        }
    }

    fn line_feed(&mut self) {
        if self.cursor_row == self.scroll_bottom {
            self.scroll_region_up(1);
        } else if self.cursor_row + 1 < self.rows {
            self.cursor_row += 1;
        }
    }

    fn reverse_index(&mut self) {
        if self.cursor_row == self.scroll_top {
            self.scroll_region_down(1);
        } else {
            self.cursor_row = self.cursor_row.saturating_sub(1);
        }
    }

    fn scroll_region_up(&mut self, n: usize) {
        let bg = self.attr.bg;
        let full_screen = self.scroll_top == 0 && self.scroll_bottom + 1 == self.rows;
        for _ in 0..n {
            let removed = self.grid.remove(self.scroll_top);
            if full_screen {
                self.push_scrollback(removed);
            }
            self.grid.insert(self.scroll_bottom, Row::blank(self.cols, bg));
        }
    }

    fn scroll_region_down(&mut self, n: usize) {
        let bg = self.attr.bg;
        for _ in 0..n {
            self.grid.remove(self.scroll_bottom);
            self.grid.insert(self.scroll_top, Row::blank(self.cols, bg));
        }
    }

    fn push_scrollback(&mut self, line: Row) {
        if self.in_alt_screen() {
            return;
        }
        let dropped_front = self.scrollback.len() >= MAX_SCROLLBACK;
        if dropped_front {
            self.scrollback.pop_front();
        }
        self.scrollback.push_back(line);
        // Keep scrolled-back history viewports anchored on the exact lines being read while new output rolls in,
        // including after `MAX_SCROLLBACK` evicts from the front (`M16`).
        if self.scroll_offset > 0 {
            self.scroll_offset = (self.scroll_offset + 1).min(self.scrollback.len());
        }
    }
}

fn default_tab_stops(cols: usize) -> Vec<bool> {
    (0..cols).map(|c| c > 0 && c % 8 == 0).collect()
}

/// Blank any orphaned half of a 2-cell glyph that straddles `[start, end)`.
fn clear_orphaned_wide_boundary(cells: &mut [Cell], start: usize, end: usize, bg: Option<Color>) {
    if start > 0 && start < cells.len() && cells[start].width == 0 {
        cells[start - 1] = Cell::blank_with_bg(bg);
    }
    if end > 0 && end < cells.len() && cells[end].width == 0 {
        cells[end] = Cell::blank_with_bg(bg);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_text_sgr_colors_cursor_moves_and_osc_title() {
        let mut s = Screen::new(40, 10);
        s.feed(b"\x1b]0;NeoDesk Shell\x07\x1b[1;3;4;9;32mHello\x1b[0m World\r\nLine 2");
        assert_eq!(s.title, "NeoDesk Shell");
        assert!(s.visible_text().starts_with("Hello World\nLine 2"));
        let c0 = s.visible_row(0)[0];
        assert!(c0.attr.bold() && c0.attr.italic() && c0.attr.underline() && c0.attr.strikethrough());
        assert_eq!(c0.attr.fg, Some(ANSI16[2]));
        assert!(!s.visible_row(0)[6].attr.bold());
    }

    #[test]
    fn deferred_wrap_wraps_long_lines_and_joins_in_selection() {
        let mut s = Screen::new(10, 4);
        s.feed(b"0123456789ABC");
        assert_eq!(s.visible_text(), "0123456789\nABC\n\n");
        let sel = s.selected_text(GridPos { row: 0, col: 0 }, GridPos { row: 1, col: 2 });
        assert_eq!(sel, "0123456789ABC");
    }

    #[test]
    fn scroll_regions_and_insert_delete_lines_match_vt220() {
        let mut s = Screen::new(20, 5);
        s.feed(b"TOP\r\nL1\r\nL2\r\nL3\r\nBOT");
        // Set scroll region to rows 2..4 (1-based), leaving TOP and BOT pinned.
        s.feed(b"\x1b[2;4r\x1b[4;1H\nNEW");
        let text = s.visible_text();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines, vec!["TOP", "L2", "L3", "NEW", "BOT"]);
    }

    #[test]
    fn handles_dsr_da_colon_sgr_wide_emoji_modes_and_urls() {
        let mut s = Screen::new(40, 6);
        s.feed(b"\x1b[?25l\x1b[?2004h\x1b[?1h\x1b[?1000;1006h\x1b[5 q");
        assert!(!s.cursor_visible);
        assert!(s.bracketed_paste);
        assert!(s.app_cursor_keys);
        assert_eq!(s.mouse_mode, MouseMode::Normal);
        assert!(s.mouse_sgr);
        assert_eq!(s.cursor_style, CursorStyle::Bar);

        s.feed(b"\x1b[3;5H\x1b[6n\x1b[38:2::10:20:30m\xE2\x9C\x85 https://example.org/docs");
        let replies = s.take_replies();
        assert_eq!(replies, vec![b"\x1b[3;5R".to_vec()]);
        assert_eq!(s.visible_row(2)[4].width, 2);
        assert_eq!(s.visible_row(2)[5].width, 0);
        assert_eq!(s.visible_row(2)[4].attr.fg, Some(Color::new(10, 20, 30)));
        assert_eq!(s.url_at(2, 10).as_deref(), Some("https://example.org/docs"));
        assert_eq!(s.search("EXAMPLE.ORG").len(), 1);
    }

    #[test]
    fn scrollback_is_strictly_bounded_and_alt_screen_restores_primary() {
        let mut s = Screen::new(20, 4);
        for i in 0..(MAX_SCROLLBACK + 100) {
            s.feed(format!("line {i}\r\n").as_bytes());
        }
        assert_eq!(s.scrollback_len(), MAX_SCROLLBACK);

        let before = s.visible_text();
        s.feed(b"\x1b[?1049hALT SCREEN");
        assert!(s.in_alt_screen());
        assert!(s.visible_text().starts_with("ALT SCREEN"));
        s.feed(b"\x1b[?1049l");
        assert!(!s.in_alt_screen());
        assert_eq!(s.visible_text(), before);
    }

    #[test]
    fn decodes_utf8_osc_window_titles_losslessly() {
        let mut s = Screen::new(40, 6);
        s.feed("\x1b]0;NeoDesk Terminal — Ready 🚀\x07".as_bytes());
        assert_eq!(s.title, "NeoDesk Terminal — Ready 🚀");
    }

    #[test]
    fn supports_ultraviolet_cht_cbt_irm_tabstops_and_decrqm() {
        let mut s = Screen::new(48, 6);
        // Simulate charmbracelet/ultraviolet startup queries & tab stop reset.
        s.feed(b"\x1b[?5W\x1b[?2026$p\x1b[?2027$p\x1b[4$p");
        let replies = s.take_replies();
        assert_eq!(replies, vec![b"\x1b[?2026;2$y".to_vec(), b"\x1b[?2027;0$y".to_vec(), b"\x1b[4;2$y".to_vec()]);

        // CHT (`CSI n I`) jumps to exact 8-col tab stops so right-aligned timers never overwrite left text.
        s.feed(b"Explored 2 files\x1b[3I50s");
        assert_eq!(s.cursor(), (0, 43));
        assert_eq!(s.visible_text().lines().next().unwrap(), "Explored 2 files                        50s");

        // CBT (`CSI n Z`) jumps backward across tab stops cleanly.
        s.feed(b"\x1b[2ZOK");
        assert_eq!(s.cursor(), (0, 34));
        assert_eq!(s.visible_text().lines().next().unwrap(), "Explored 2 files                OK      50s");

        // IRM (`CSI 4 h` / `CSI 4 l`) inserts characters without overwriting following text.
        s.feed(b"\x1b[2;1H> hello world\x1b[2;9H\x1b[4hbig \x1b[4l");
        assert_eq!(s.visible_text().lines().nth(1).unwrap(), "> hello big world");

        // Custom tab stops (TBC `CSI 3 g` + HTS `ESC H`) + DECST8C reset (`CSI ? 5 W`).
        s.feed(b"\x1b[3;1H\x1b[3g\x1b[3;6H\x1bH\x1b[3;1H\tX");
        assert_eq!(s.cursor(), (2, 6));
        assert_eq!(s.visible_text().lines().nth(2).unwrap(), "     X");
        s.feed(b"\x1b[?5W\x1b[4;1H\x1b[I!");
        assert_eq!(s.visible_text().lines().nth(3).unwrap(), "        !");
    }

    #[test]
    fn handles_c0_inside_csi_and_origin_mode_cleanly() {
        let mut s = Screen::new(30, 6);
        // C0 backspace inside CSI must execute without corrupting parameters.
        s.feed(b"AB\x1b[\x081mC");
        assert_eq!(s.visible_text().lines().next().unwrap(), "AC");
        assert!(s.visible_row(0)[1].attr.bold());

        // DECOM (`CSI ? 6 h`) homes CUP inside scroll region `2..5`.
        s.feed(b"\x1b[2;5r\x1b[?6h\x1b[1;1HROW2\x1b[?6l");
        assert_eq!(s.visible_text().lines().nth(1).unwrap(), "ROW2");
    }

    #[test]
    fn synchronized_output_freezes_render_snapshot_until_commit_and_scrollback_stays_anchored() {
        let mut s = Screen::new(30, 4);
        s.feed(b"FRAME_1_LINE_0\r\nFRAME_1_LINE_1");

        // Enter DEC 2026 synchronized update and partially erase/overwrite the live grid.
        s.feed(b"\x1b[?2026h\x1b[2J\x1b[1;1HPARTIAL_TEAR");
        assert!(s.sync_output);
        let frozen_row0: String = s.render_row(0).iter().map(|c| c.ch).collect();
        assert!(frozen_row0.starts_with("FRAME_1_LINE_0"), "mid-sync repaint must show frozen clean frame");

        // Finish synchronized update (`CSI ? 2026 l`): new complete frame swaps atomically.
        s.feed(b"\x1b[1;1HFRAME_2_CLEAN  \x1b[?2026l");
        assert!(!s.sync_output);
        let live_row0: String = s.render_row(0).iter().map(|c| c.ch).collect();
        assert!(live_row0.starts_with("FRAME_2_CLEAN"));

        // While scrolled up in history, rolling new lines must keep the viewed line steady instead of snapping.
        for i in 0..8 {
            s.feed(format!("\r\nLOG_{i}").as_bytes());
        }
        s.scroll_by(3);
        let viewed_before: String = s.visible_row(0).iter().map(|c| c.ch).collect();
        s.feed(b"\r\nLOG_EXTRA_1\r\nLOG_EXTRA_2");
        let viewed_after: String = s.visible_row(0).iter().map(|c| c.ch).collect();
        assert_eq!(viewed_before, viewed_after, "rolling output must not jump or scramble scrolled history");
    }

    #[test]
    fn resize_preserves_bottom_pinned_footer_scroll_anchor_and_reflows_wrapped_lines() {
        // 1. Non-blank bottom footer below the cursor must NEVER be deleted on height shrink (`H243`).
        let mut s = Screen::new(40, 8);
        for i in 0..12 {
            s.feed(format!("HISTORY_{i:02}\r\n").as_bytes());
        }
        s.feed(b"> prompt_line\r\nFOOTER_STATUS_LINE");
        // Place cursor back on the prompt row (1 row above the bottom footer), just like `agy` / Ink TUIs.
        s.feed(b"\x1b[A");
        assert_eq!(s.cursor_row, 6);
        assert!(s.visible_text().contains("FOOTER_STATUS_LINE"));

        // Shrink height by 2 rows (e.g. clicking top-bar slide-out menu): footer must stay visible at the bottom!
        s.resize(40, 6);
        let shrunk = s.visible_text();
        assert!(shrunk.contains("FOOTER_STATUS_LINE"), "height shrink must not delete bottom footer:\n{shrunk}");
        assert!(shrunk.contains("> prompt_line"), "prompt must remain above footer:\n{shrunk}");
        assert_eq!(s.scroll_offset, 0, "live bottom must stay pinned at scroll_offset == 0");

        // Grow height back by 2 rows (slide-out closes): lossless round-trip with footer pinned at bottom!
        s.resize(40, 8);
        let restored = s.visible_text();
        let last_line = restored.lines().last().unwrap_or("");
        assert_eq!(last_line.trim_end(), "FOOTER_STATUS_LINE", "footer must remain pinned at bottom:\n{restored}");

        // 2. Width shrink + restore reflows wrapped lines cleanly without truncating text.
        let mut w = Screen::new(30, 6);
        w.feed(b"0123456789abcdefghij0123456789XYZ\r\nEND_FOOTER");
        w.resize(15, 6);
        let narrow = w.visible_text();
        assert!(narrow.contains("XYZ"), "narrowing width must wrap instead of truncating:\n{narrow}");
        assert!(narrow.contains("END_FOOTER"), "footer must survive width shrink:\n{narrow}");
        w.resize(30, 6);
        let wide = w.visible_text();
        assert!(wide.contains("0123456789abcdefghij0123456789"), "widening must unwrap cleanly:\n{wide}");
        assert!(wide.contains("END_FOOTER"));

        // 3. Scrolled-up viewport remains anchored across height shrink and grow.
        let mut h = Screen::new(30, 5);
        for i in 0..20 {
            h.feed(format!("LINE_{i:02}\r\n").as_bytes());
        }
        h.scroll_by(6);
        let bottom_before: String = h.visible_row(4).iter().map(|c| c.ch).collect();
        h.resize(30, 4);
        let bottom_shrunk: String = h.visible_row(3).iter().map(|c| c.ch).collect();
        assert_eq!(bottom_before, bottom_shrunk, "scrolled viewport anchor must stay steady on shrink");
    }

    #[test]
    fn csi_3j_preserves_live_screen_and_wide_narrow_reflow_keeps_footer_bottom_pinned() {
        // 1. `CSI 3 J` must erase ONLY scrollback history, never wiping the visible screen (`H253`).
        let mut s = Screen::new(40, 6);
        for i in 0..10 {
            s.feed(format!("HISTORY_{i:02}\r\n").as_bytes());
        }
        s.feed(b"> active prompt\r\nFOOTER_STATUS");
        assert!(s.scrollback_len() > 0);
        s.feed(b"\x1b[3J");
        assert_eq!(s.scrollback_len(), 0, "CSI 3 J must clear scrollback");
        let vis = s.visible_text();
        assert!(vis.contains("> active prompt"), "CSI 3 J must NOT wipe visible screen:\n{vis}");
        assert!(vis.contains("FOOTER_STATUS"), "CSI 3 J must NOT wipe visible footer:\n{vis}");

        // 2. Repeated narrow <-> wide resize with full scrollback and bottom footer below cursor (`H253`).
        let mut t = Screen::new(150, 35);
        for i in 0..80 {
            t.feed(format!("Turn {i:02}: {}", "word ".repeat(22)).as_bytes());
            t.feed(b"\r\n");
        }
        t.feed(b"----------------------------------------\r\n> input prompt\r\n----------------------------------------\r\nesc to cancel        auto");
        t.feed(b"\x1b[2A"); // cursor sits on `> input prompt`, 2 rows above footer
        assert_eq!(t.cursor_row, 32);

        // Sibling window opens -> narrows to 74 cols; then closes -> widens back to 150 cols.
        t.resize(74, 35);
        let narrow = t.visible_text();
        assert!(
            narrow.lines().last().unwrap_or("").contains("esc to cancel"),
            "footer must stay at bottom when narrowed:\n{narrow}"
        );
        t.resize(150, 35);
        let wide = t.visible_text();
        let last = wide.lines().last().unwrap_or("");
        assert!(last.contains("esc to cancel"), "footer must remain at bottom row (NOT row 0) after widening:\n{wide}");
        assert!(
            !wide.lines().next().unwrap_or("").contains("esc to cancel"),
            "footer must never jump to row 0:\n{wide}"
        );
        assert_eq!(t.scroll_offset, 0);
    }

    #[test]
    fn replay_freeze_holds_clean_frame_across_chunked_csi_2j_history_replay() {
        let mut s = Screen::new(80, 10);
        for i in 0..40 {
            s.feed(format!("OLD_SESSION_LINE_{i:03}\r\n").as_bytes());
        }
        s.feed("> active bottom prompt\r\n? for shortcuts   auto · Gemini Neon · xhigh".as_bytes());
        assert!(!s.replay_freeze_active());

        // Chunk 1: un-bracketed CSI 2 J + CSI 3 J + CSI H + first slice of old history (`Batch 28`).
        s.feed(b"\x1b[2J\x1b[3J\x1b[HBatch 28 (TransMac, JulTools, OBS Studio)\r\nMID_HISTORY_1\r\n");
        assert_eq!(s.replay_freeze_kind(), Some(ReplayFreezeKind::FullReplay));
        let rendered_bottom: String = s.render_row(9).iter().map(|c| c.ch).collect();
        assert!(
            rendered_bottom.contains("? for shortcuts"),
            "mid-replay repaint must keep clean frozen bottom frame instead of flashing old history: {rendered_bottom:?}"
        );
        let rendered_top: String = s.render_row(0).iter().map(|c| c.ch).collect();
        assert!(
            !rendered_top.contains("Batch 28"),
            "old mid-stream history must NEVER paint on row 0: {rendered_top:?}"
        );

        // Chunk 2: remainder of transcript + new bottom prompt.
        for i in 0..30 {
            s.feed(format!("REPLAYED_LINE_{i:03}\r\n").as_bytes());
        }
        s.feed("> fresh bottom prompt\r\n? for shortcuts   auto · Gemini Neon · xhigh".as_bytes());

        // Quiescence releases the freeze atomically straight onto the new bottom prompt.
        s.finish_replay_freeze();
        assert!(!s.replay_freeze_active());
        let final_bottom: String = s.render_row(9).iter().map(|c| c.ch).collect();
        assert!(final_bottom.contains("? for shortcuts"), "final frame must show bottom footer: {final_bottom:?}");
        let final_prompt: String = s.render_row(8).iter().map(|c| c.ch).collect();
        assert!(final_prompt.contains("> fresh bottom prompt"), "final frame must show new prompt: {final_prompt:?}");
    }

    #[test]
    fn sigwinch_transient_collapse_hides_one_row_footer_at_top_until_full_redraw() {
        let mut s = Screen::new(80, 12);
        for i in 0..25 {
            s.feed(format!("Conversation line {i:02}\r\n").as_bytes());
        }
        s.feed("> working...\r\n? for shortcuts   auto · Gemini Neon · xhigh".as_bytes());

        // Slide-out menu opens: height shrinks 12 -> 10, SIGWINCH delivered.
        s.resize(80, 10);
        s.note_sigwinch_sent();

        // Real `agy` t=0.021 burst: erases rows 2..N and prints ONLY footer at row 0 inside DEC 2026.
        s.feed("\x1b[?2026h\r\x1b[2d\x1b[J\x1b[1;30Hauto · Gemini Neon · xhigh\x1b[?2026l".as_bytes());
        assert!(s.check_post_sigwinch_collapse(), "must detect 1-row collapse after SIGWINCH");
        assert_eq!(s.replay_freeze_kind(), Some(ReplayFreezeKind::SigwinchTransient));

        // Rendered output must STILL show the clean 10-row bottom-anchored frame, NEVER footer at row 0!
        let row0: String = s.render_row(0).iter().map(|c| c.ch).collect();
        let row9: String = s.render_row(9).iter().map(|c| c.ch).collect();
        assert!(!row0.contains("auto · Gemini"), "row 0 must NOT flash the orphaned footer: {row0:?}");
        assert!(row9.contains("? for shortcuts"), "bottom row must stay cleanly anchored: {row9:?}");

        // Real `agy` t=0.171 burst: un-bracketed CSI 2 J + CSI 3 J + full redraw keeps the clean baseline frozen!
        s.feed(b"\x1b[2J\x1b[3J\x1b[HOLD_CHUNK_1\r\n");
        assert_eq!(s.replay_freeze_kind(), Some(ReplayFreezeKind::FullReplay));
        let still_clean_row9: String = s.render_row(9).iter().map(|c| c.ch).collect();
        assert!(still_clean_row9.contains("? for shortcuts"), "upgrade to FullReplay must keep clean baseline");

        // Second resize mid-freeze (slide-out immediately toggled back 10 -> 12) must keep snapshot valid!
        s.resize(80, 12);
        assert!(s.replay_freeze_active());
        assert_eq!(s.render_row(0).len(), 80);

        for i in 0..20 {
            s.feed(format!("Redrawn line {i:02}\r\n").as_bytes());
        }
        s.feed("> redrawn prompt\r\n? for shortcuts   auto · Gemini Neon · xhigh".as_bytes());
        s.finish_replay_freeze();
        let final_bottom: String = s.render_row(11).iter().map(|c| c.ch).collect();
        assert!(final_bottom.contains("? for shortcuts"), "final bottom row after redraw: {final_bottom:?}");
    }

    #[test]
    fn sigwinch_csi_3j_replay_preserves_scrolled_up_viewport_offset() {
        let mut s = Screen::new(60, 8);
        for i in 0..50 {
            s.feed(format!("HISTORY_ROW_{i:03}\r\n").as_bytes());
        }
        s.feed(b"> bottom prompt\r\nFOOTER");
        s.scroll_by(20);
        let viewed_before: String = s.render_row(0).iter().map(|c| c.ch).collect();
        assert!(viewed_before.contains("HISTORY_ROW_"), "scrolled up into history: {viewed_before:?}");

        // Slide-out resize while scrolled up + SIGWINCH + TUI CSI 2J/3J history replay.
        s.resize(60, 6);
        s.note_sigwinch_sent();
        s.feed(b"\x1b[2J\x1b[3J\x1b[H");
        // During replay, frozen snapshot must still show the scrolled-up history (never jumping to bottom).
        let during_replay: String = s.render_row(0).iter().map(|c| c.ch).collect();
        assert!(during_replay.contains("HISTORY_ROW_"), "must stay on scrolled view during replay: {during_replay:?}");
        for i in 0..50 {
            s.feed(format!("HISTORY_ROW_{i:03}\r\n").as_bytes());
        }
        s.feed(b"> bottom prompt\r\nFOOTER");
        s.finish_replay_freeze();
        assert!(
            s.scroll_offset >= 18,
            "scroll_offset must be restored after SIGWINCH CSI 3J replay, got {}",
            s.scroll_offset
        );
    }

    #[test]
    fn sigwinch_inline_tui_erase_below_bash_history_stays_frozen() {
        let mut s = Screen::new(80, 30);
        // 15 lines of prior bash history at the top, followed by 15 lines of inline TUI at the bottom.
        for i in 0..15 {
            s.feed(format!("BASH_HIST_{i:02}\r\n").as_bytes());
        }
        for i in 0..14 {
            s.feed(format!("TUI_PANEL_ROW_{i:02}\r\n").as_bytes());
        }
        s.feed(b"? for shortcuts   auto");

        s.resize(80, 28);
        s.note_sigwinch_sent();
        // Inline TUI erases only its own bottom 14 rows (`CSI 16 d` + `CSI J`) and prints 1 footer row mid-screen.
        s.feed(b"\x1b[?2026h\x1b[16d\x1b[J? for shortcuts   auto\x1b[?2026l");
        assert!(s.check_post_sigwinch_collapse(), "must catch inline bottom-panel collapse below bash history");
        assert_eq!(s.replay_freeze_kind(), Some(ReplayFreezeKind::SigwinchTransient));
        assert!(!s.replay_transient_recovered(), "must not prematurely treat bash history as recovered");
        let bot: String = s.render_row(27).iter().map(|c| c.ch).collect();
        assert!(bot.contains("? for shortcuts"), "frozen baseline keeps bottom footer anchored: {bot:?}");
    }

    #[test]
    fn delayed_post_sigwinch_collapse_and_taller_snapshot_resize_anchor_bottom() {
        let mut s = Screen::new(80, 12);
        for i in 0..20 {
            s.feed(format!("history {i:02}\r\n").as_bytes());
        }
        s.feed(b"> type here\r\nSTATUS LINE");

        s.resize(80, 10);
        s.note_sigwinch_sent();
        // Simulate a CPU-starved TUI that takes 2.5 s (well past 500 ms!) to emit its first erase chunk.
        s.sigwinch_sent_at = Some(Instant::now().checked_sub(Duration::from_millis(2500)).unwrap());
        s.feed(b"\r\x1b[10A\x1b[JSTATUS LINE");
        assert!(
            s.check_post_sigwinch_collapse(),
            "first post-SIGWINCH output at 2.5 s must still trigger transient collapse protection (#119)"
        );
        assert_eq!(s.replay_freeze_kind(), Some(ReplayFreezeKind::SigwinchTransient));
        assert!(!s.replay_transient_recovered());

        // Growing taller mid-freeze must keep bottom-aligned content anchored at the bottom row.
        s.resize(80, 14);
        let bottom: String = s.render_row(13).iter().map(|c| c.ch).collect();
        assert!(bottom.contains("STATUS LINE"), "bottom row must stay anchored when growing taller: {bottom:?}");
    }
}
