// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Pure-Rust VT100 / ANSI / xterm-256color / 24-bit RGB terminal grid and escape-sequence parser.
//!
//! Strictly bounds scrollback memory (`MAX_SCROLLBACK` lines) so long-running terminal sessions stay lean.

use std::collections::VecDeque;

/// Maximum lines retained in the scrollback ring buffer.
pub const MAX_SCROLLBACK: usize = 2000;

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
const FLAG_UNDERLINE: u8 = 1 << 2;
const FLAG_INVERSE: u8 = 1 << 3;

/// Cell visual attributes (packed flags keep scrollback cell memory compact).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Attr {
    /// Foreground colour (`None` = theme default text).
    pub fg: Option<Color>,
    /// Background colour (`None` = transparent / theme glass surface).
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

    /// Whether inverse video is active.
    #[must_use]
    pub const fn inverse(self) -> bool {
        self.flags & FLAG_INVERSE != 0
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
}

impl Default for Cell {
    fn default() -> Self {
        Self { ch: ' ', attr: Attr::default() }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ParserState {
    Ground,
    Escape,
    Csi,
    Osc,
    OscEsc,
}

/// Standard 16 ANSI colours (tuned harmoniously for dark frosted-glass surfaces).
const ANSI16: [Color; 16] = [
    Color::new(34, 24, 28),    // 0 black
    Color::new(232, 102, 114), // 1 red
    Color::new(138, 212, 158), // 2 green
    Color::new(240, 190, 116), // 3 yellow
    Color::new(124, 174, 244), // 4 blue
    Color::new(212, 148, 176), // 5 magenta
    Color::new(126, 208, 214), // 6 cyan
    Color::new(234, 214, 210), // 7 white
    Color::new(126, 108, 112), // 8 bright black
    Color::new(248, 134, 144), // 9 bright red
    Color::new(166, 232, 182), // 10 bright green
    Color::new(252, 214, 148), // 11 bright yellow
    Color::new(158, 200, 255), // 12 bright blue
    Color::new(234, 174, 202), // 13 bright magenta
    Color::new(160, 232, 236), // 14 bright cyan
    Color::new(252, 244, 242), // 15 bright white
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

/// Terminal screen grid + bounded scrollback + VT100/ANSI state machine.
pub struct Screen {
    cols: usize,
    rows: usize,
    grid: Vec<Vec<Cell>>,
    scrollback: VecDeque<Vec<Cell>>,
    alt_saved: Option<(Vec<Vec<Cell>>, usize, usize)>,
    cursor_row: usize,
    cursor_col: usize,
    saved_cursor: (usize, usize),
    attr: Attr,
    state: ParserState,
    csi_buf: String,
    osc_buf: String,
    utf8_buf: Vec<u8>,
    /// Window title last set by an OSC `0` / `2` sequence.
    pub title: String,
    /// Lines scrolled back above the live viewport (`0` = live bottom).
    pub scroll_offset: usize,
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
            grid: vec![vec![Cell::default(); c]; r],
            scrollback: VecDeque::new(),
            alt_saved: None,
            cursor_row: 0,
            cursor_col: 0,
            saved_cursor: (0, 0),
            attr: Attr::default(),
            state: ParserState::Ground,
            csi_buf: String::new(),
            osc_buf: String::new(),
            utf8_buf: Vec::with_capacity(4),
            title: "Terminal".to_owned(),
            scroll_offset: 0,
        }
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
    #[must_use]
    pub const fn cursor(&self) -> (usize, usize) {
        (self.cursor_row, self.cursor_col)
    }

    /// Total scrollback lines available above the viewport.
    #[cfg(test)]
    #[must_use]
    pub fn scrollback_len(&self) -> usize {
        self.scrollback.len()
    }

    /// Adjust scroll offset (clamped to `0..=scrollback_len()`).
    pub fn scroll_by(&mut self, delta_lines: isize) {
        let next = self.scroll_offset.saturating_add_signed(delta_lines);
        self.scroll_offset = next.min(self.scrollback.len());
    }

    /// Resize the grid while preserving visible lines cleanly.
    pub fn resize(&mut self, new_cols: usize, new_rows: usize) {
        let cols = new_cols.max(10);
        let rows = new_rows.max(4);
        if cols == self.cols && rows == self.rows {
            return;
        }
        for row in &mut self.grid {
            row.resize(cols, Cell::default());
        }
        if rows > self.rows {
            self.grid.resize(rows, vec![Cell::default(); cols]);
        } else {
            while self.grid.len() > rows {
                if self.cursor_row + 1 < self.grid.len() {
                    self.grid.pop();
                } else {
                    let top = self.grid.remove(0);
                    self.push_scrollback(top);
                    self.cursor_row = self.cursor_row.saturating_sub(1);
                }
            }
        }
        self.cols = cols;
        self.rows = rows;
        self.cursor_row = self.cursor_row.min(rows - 1);
        self.cursor_col = self.cursor_col.min(cols - 1);
    }

    /// Return the row currently visible at viewport index `row_idx` (accounting for `scroll_offset`).
    #[must_use]
    pub fn visible_row(&self, row_idx: usize) -> &[Cell] {
        let sb = self.scrollback.len();
        let off = self.scroll_offset.min(sb);
        let virtual_idx = sb + row_idx - off;
        if virtual_idx < sb {
            &self.scrollback[virtual_idx]
        } else {
            let live = (virtual_idx - sb).min(self.rows.saturating_sub(1));
            &self.grid[live]
        }
    }

    /// Plain-text dump of the currently visible viewport (useful for clipboard copy & tests).
    #[must_use]
    pub fn visible_text(&self) -> String {
        let mut out = String::new();
        for r in 0..self.rows {
            let line: String = self.visible_row(r).iter().map(|c| c.ch).collect();
            out.push_str(line.trim_end());
            if r + 1 < self.rows {
                out.push('\n');
            }
        }
        out
    }

    /// Feed raw PTY bytes into the terminal state machine.
    pub fn feed(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.feed_byte(b);
        }
    }

    fn feed_byte(&mut self, b: u8) {
        match self.state {
            ParserState::Ground => self.handle_ground(b),
            ParserState::Escape => self.handle_escape(b),
            ParserState::Csi => self.handle_csi(b),
            ParserState::Osc => self.handle_osc(b),
            ParserState::OscEsc => {
                if b == b'\\' {
                    self.apply_osc();
                }
                self.osc_buf.clear();
                self.state = ParserState::Ground;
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
            b'\r' => self.cursor_col = 0,
            b'\n' | 0x0B | 0x0C => self.line_feed(),
            0x08 => self.cursor_col = self.cursor_col.saturating_sub(1),
            b'\t' => {
                let next = ((self.cursor_col / 8) + 1) * 8;
                self.cursor_col = next.min(self.cols - 1);
            }
            0x07 | 0x00..=0x1F | 0x7F => {}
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
            b'7' => {
                self.saved_cursor = (self.cursor_row, self.cursor_col);
                self.state = ParserState::Ground;
            }
            b'8' => {
                self.cursor_row = self.saved_cursor.0.min(self.rows - 1);
                self.cursor_col = self.saved_cursor.1.min(self.cols - 1);
                self.state = ParserState::Ground;
            }
            b'M' => {
                if self.cursor_row > 0 {
                    self.cursor_row -= 1;
                } else {
                    self.grid.pop();
                    self.grid.insert(0, vec![Cell::default(); self.cols]);
                }
                self.state = ParserState::Ground;
            }
            b'c' => {
                self.grid = vec![vec![Cell::default(); self.cols]; self.rows];
                self.cursor_row = 0;
                self.cursor_col = 0;
                self.attr = Attr::default();
                self.state = ParserState::Ground;
            }
            _ => self.state = ParserState::Ground,
        }
    }

    fn handle_csi(&mut self, b: u8) {
        if (0x40..=0x7E).contains(&b) {
            self.apply_csi(char::from(b));
            self.csi_buf.clear();
            self.state = ParserState::Ground;
        } else if self.csi_buf.len() < 128 {
            self.csi_buf.push(char::from(b));
        }
    }

    fn handle_osc(&mut self, b: u8) {
        match b {
            0x07 => {
                self.apply_osc();
                self.osc_buf.clear();
                self.state = ParserState::Ground;
            }
            0x1B => self.state = ParserState::OscEsc,
            _ if self.osc_buf.len() < 512 => self.osc_buf.push(char::from(b)),
            _ => {}
        }
    }

    fn apply_osc(&mut self) {
        if let Some((code, payload)) = self.osc_buf.split_once(';')
            && matches!(code, "0" | "2")
        {
            let trimmed = payload.trim();
            if !trimmed.is_empty() {
                trimmed.clone_into(&mut self.title);
            }
        }
    }

    fn apply_csi(&mut self, final_ch: char) {
        let private = self.csi_buf.starts_with('?');
        let raw = if private { &self.csi_buf[1..] } else { &self.csi_buf };
        let params: Vec<usize> =
            if raw.is_empty() { Vec::new() } else { raw.split(';').map(|s| s.parse::<usize>().unwrap_or(0)).collect() };
        let p0 = params.first().copied().unwrap_or(0);
        let p1 = params.get(1).copied().unwrap_or(0);

        if private {
            if matches!(p0, 1049 | 47 | 1047) {
                match final_ch {
                    'h' if self.alt_saved.is_none() => {
                        let saved =
                            std::mem::replace(&mut self.grid, vec![vec![Cell::default(); self.cols]; self.rows]);
                        self.alt_saved = Some((saved, self.cursor_row, self.cursor_col));
                        self.cursor_row = 0;
                        self.cursor_col = 0;
                    }
                    'l' => {
                        if let Some((saved, r, c)) = self.alt_saved.take() {
                            self.grid = saved;
                            self.resize_saved_grid();
                            self.cursor_row = r.min(self.rows - 1);
                            self.cursor_col = c.min(self.cols - 1);
                        }
                    }
                    _ => {}
                }
            }
            return;
        }

        match final_ch {
            'A' => self.cursor_row = self.cursor_row.saturating_sub(p0.max(1)),
            'B' => self.cursor_row = (self.cursor_row + p0.max(1)).min(self.rows - 1),
            'C' => self.cursor_col = (self.cursor_col + p0.max(1)).min(self.cols - 1),
            'D' => self.cursor_col = self.cursor_col.saturating_sub(p0.max(1)),
            'G' => self.cursor_col = p0.saturating_sub(1).min(self.cols - 1),
            'H' | 'f' => {
                self.cursor_row = p0.saturating_sub(1).min(self.rows - 1);
                self.cursor_col = p1.saturating_sub(1).min(self.cols - 1);
            }
            'J' => self.erase_display(p0),
            'K' => self.erase_line(p0),
            'P' => {
                let n = p0.max(1).min(self.cols - self.cursor_col);
                let row = &mut self.grid[self.cursor_row];
                row.drain(self.cursor_col..self.cursor_col + n);
                row.resize(self.cols, Cell::default());
            }
            '@' => {
                let n = p0.max(1).min(self.cols - self.cursor_col);
                let row = &mut self.grid[self.cursor_row];
                for _ in 0..n {
                    row.insert(self.cursor_col, Cell::default());
                }
                row.truncate(self.cols);
            }
            'm' => self.apply_sgr(&params),
            's' => self.saved_cursor = (self.cursor_row, self.cursor_col),
            'u' => {
                self.cursor_row = self.saved_cursor.0.min(self.rows - 1);
                self.cursor_col = self.saved_cursor.1.min(self.cols - 1);
            }
            _ => {}
        }
    }

    fn resize_saved_grid(&mut self) {
        for row in &mut self.grid {
            row.resize(self.cols, Cell::default());
        }
        self.grid.resize(self.rows, vec![Cell::default(); self.cols]);
    }

    fn erase_display(&mut self, mode: usize) {
        match mode {
            0 => {
                self.erase_line(0);
                for r in (self.cursor_row + 1)..self.rows {
                    self.grid[r].fill(Cell::default());
                }
            }
            1 => {
                for r in 0..self.cursor_row {
                    self.grid[r].fill(Cell::default());
                }
                self.erase_line(1);
            }
            2 | 3 => {
                for row in &mut self.grid {
                    row.fill(Cell::default());
                }
                if mode == 3 {
                    self.scrollback.clear();
                    self.scroll_offset = 0;
                }
            }
            _ => {}
        }
    }

    fn erase_line(&mut self, mode: usize) {
        let row = &mut self.grid[self.cursor_row];
        match mode {
            0 => row[self.cursor_col..].fill(Cell::default()),
            1 => row[..=self.cursor_col.min(self.cols - 1)].fill(Cell::default()),
            2 => row.fill(Cell::default()),
            _ => {}
        }
    }

    fn apply_sgr(&mut self, params: &[usize]) {
        if params.is_empty() {
            self.attr = Attr::default();
            return;
        }
        let mut i = 0;
        while i < params.len() {
            match params[i] {
                0 => self.attr = Attr::default(),
                1 => self.attr.set_flag(FLAG_BOLD, true),
                2 => self.attr.set_flag(FLAG_DIM, true),
                4 => self.attr.set_flag(FLAG_UNDERLINE, true),
                7 => self.attr.set_flag(FLAG_INVERSE, true),
                22 => {
                    self.attr.set_flag(FLAG_BOLD, false);
                    self.attr.set_flag(FLAG_DIM, false);
                }
                24 => self.attr.set_flag(FLAG_UNDERLINE, false),
                27 => self.attr.set_flag(FLAG_INVERSE, false),
                c @ 30..=37 => self.attr.fg = Some(ANSI16[c - 30]),
                39 => self.attr.fg = None,
                c @ 40..=47 => self.attr.bg = Some(ANSI16[c - 40]),
                49 => self.attr.bg = None,
                c @ 90..=97 => self.attr.fg = Some(ANSI16[8 + c - 90]),
                c @ 100..=107 => self.attr.bg = Some(ANSI16[8 + c - 100]),
                38 | 48 => {
                    let is_fg = params[i] == 38;
                    if let Some(&mode) = params.get(i + 1) {
                        if mode == 5
                            && let Some(&idx) = params.get(i + 2)
                        {
                            let col = ansi256_color(u8::try_from(idx.min(255)).unwrap_or(0));
                            if is_fg {
                                self.attr.fg = Some(col);
                            } else {
                                self.attr.bg = Some(col);
                            }
                            i += 2;
                        } else if mode == 2
                            && let (Some(&r), Some(&g), Some(&b)) =
                                (params.get(i + 2), params.get(i + 3), params.get(i + 4))
                        {
                            let col = Color::new(
                                u8::try_from(r.min(255)).unwrap_or(0),
                                u8::try_from(g.min(255)).unwrap_or(0),
                                u8::try_from(b.min(255)).unwrap_or(0),
                            );
                            if is_fg {
                                self.attr.fg = Some(col);
                            } else {
                                self.attr.bg = Some(col);
                            }
                            i += 4;
                        }
                    }
                }
                _ => {}
            }
            i += 1;
        }
    }

    fn put_char(&mut self, ch: char) {
        if self.cursor_col >= self.cols {
            self.cursor_col = 0;
            self.line_feed();
        }
        self.grid[self.cursor_row][self.cursor_col] = Cell { ch, attr: self.attr };
        self.cursor_col += 1;
        if self.cursor_col >= self.cols {
            self.cursor_col = self.cols - 1;
        }
        self.scroll_offset = 0;
    }

    fn line_feed(&mut self) {
        if self.cursor_row + 1 < self.rows {
            self.cursor_row += 1;
        } else {
            let top = self.grid.remove(0);
            self.push_scrollback(top);
            self.grid.push(vec![Cell::default(); self.cols]);
        }
    }

    fn push_scrollback(&mut self, line: Vec<Cell>) {
        if self.alt_saved.is_some() {
            return;
        }
        if self.scrollback.len() >= MAX_SCROLLBACK {
            self.scrollback.pop_front();
        }
        self.scrollback.push_back(line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_text_sgr_colors_cursor_moves_and_osc_title() {
        let mut s = Screen::new(40, 10);
        s.feed(b"\x1b]0;NeoDesk Shell\x07\x1b[1;32mHello\x1b[0m World\r\nLine 2");
        assert_eq!(s.title, "NeoDesk Shell");
        assert!(s.visible_text().starts_with("Hello World\nLine 2"));
        assert!(s.visible_row(0)[0].attr.bold());
        assert_eq!(s.visible_row(0)[0].attr.fg, Some(ANSI16[2]));
        assert!(!s.visible_row(0)[6].attr.bold());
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
        assert!(s.visible_text().starts_with("ALT SCREEN"));
        s.feed(b"\x1b[?1049l");
        assert_eq!(s.visible_text(), before);
    }
}
