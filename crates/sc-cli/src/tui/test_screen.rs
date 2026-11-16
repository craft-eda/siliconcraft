//! A tiny terminal emulator for the tests: cursor moves, clears, scroll regions, reverse
//! index and a scrollback. It knows only the sequences the inline terminal writes. Also the
//! helpers of the drawing tests: render into a buffer, read its text, compare a snapshot.

use std::path::PathBuf;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use super::terminal::Frame;

/// Draws into an empty buffer of `area`.
pub(super) fn render(area: Rect, draw: impl FnOnce(&mut Frame)) -> Buffer {
    let mut buf = Buffer::empty(area);
    draw(&mut Frame::new(area, &mut buf));
    buf
}

/// The text of `buf`, one line per row, trailing spaces cut.
pub(super) fn text(buf: &Buffer) -> String {
    let a = buf.area;
    (0..a.height)
        .map(|y| {
            let row: String = (0..a.width)
                .map(|x| buf[(a.x + x, a.y + y)].symbol().to_owned())
                .collect();
            row.trim_end().to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n")
        + "\n"
}

/// Compares `got` with `snapshots/NAME.txt`. `SC_BLESS=1` writes the file.
pub(super) fn snap(name: &str, got: &str) {
    let path = PathBuf::from(crate::manifest_dir())
        .join("src/tui/snapshots")
        .join(format!("{name}.txt"));
    if std::env::var("SC_BLESS").is_ok_and(|v| v == "1") {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, got).unwrap();
    }
    let want = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("no snapshot {}: {e}", path.display()));
    assert_eq!(got, want, "snapshot {name}");
}

pub(super) struct Screen {
    w: usize,
    h: usize,
    grid: Vec<Vec<char>>,
    scrollback: Vec<String>,
    row: usize,
    col: usize,
    top: usize,
    bottom: usize,
    saved: (usize, usize),
}

impl Screen {
    pub(super) fn new(w: usize, h: usize) -> Self {
        Self {
            w,
            h,
            grid: vec![vec![' '; w]; h],
            scrollback: Vec::new(),
            row: 0,
            col: 0,
            top: 0,
            bottom: h - 1,
            saved: (0, 0),
        }
    }

    pub(super) fn put_line(&mut self, row: usize, text: &str) {
        for (i, c) in text.chars().enumerate() {
            self.grid[row][i] = c;
        }
    }

    pub(super) fn set_cursor(&mut self, row: usize, col: usize) {
        self.row = row;
        self.col = col;
    }

    /// Narrows or widens the screen to `w` columns; cells beyond it are cut.
    pub(super) fn set_width(&mut self, w: usize) {
        for row in &mut self.grid {
            row.resize(w, ' ');
        }
        self.w = w;
        self.col = self.col.min(w.saturating_sub(1));
    }

    /// Gives the screen `h` rows: a taller one pulls rows back from the scrollback (blank rows
    /// at the bottom if there are none); a shorter screen loses its top rows into the scrollback. The region is reset and the cursor kept on screen.
    pub(super) fn set_height(&mut self, h: usize) {
        while self.grid.len() > h {
            let line = self.grid.remove(0);
            self.scrollback.push(trim(&line));
            self.row = self.row.saturating_sub(1);
        }
        while self.grid.len() < h {
            // A taller screen pulls the newest scrollback line back to the top, as a terminal
            // with a scrollback does; without one it adds a blank row at the bottom.
            if let Some(line) = self.scrollback.pop() {
                let mut row: Vec<char> = line.chars().collect();
                row.resize(self.w, ' ');
                self.grid.insert(0, row);
                self.row += 1;
            } else {
                self.grid.push(vec![' '; self.w]);
            }
        }
        self.h = h;
        self.top = 0;
        self.bottom = h - 1;
        self.row = self.row.min(h - 1);
    }

    /// The row of the cursor, as a terminal reports it.
    pub(super) fn cursor_row(&self) -> u16 {
        u16::try_from(self.row).unwrap_or(u16::MAX)
    }

    pub(super) fn rows(&self) -> Vec<String> {
        self.grid.iter().map(|r| trim(r)).collect()
    }

    pub(super) fn scrollback(&self) -> &[String] {
        &self.scrollback
    }

    fn scroll_up(&mut self) {
        let line = self.grid.remove(self.top);
        if self.top == 0 {
            self.scrollback.push(trim(&line));
        }
        self.grid.insert(self.bottom, vec![' '; self.w]);
    }

    fn scroll_down(&mut self) {
        self.grid.remove(self.bottom);
        self.grid.insert(self.top, vec![' '; self.w]);
    }

    fn line_feed(&mut self) {
        if self.row == self.bottom {
            self.scroll_up();
        } else if self.row + 1 < self.h {
            self.row += 1;
        }
    }

    fn put(&mut self, c: char) {
        if self.col >= self.w {
            self.col = 0;
            self.line_feed();
        }
        self.grid[self.row][self.col] = c;
        self.col += 1;
    }

    pub(super) fn feed(&mut self, bytes: &[u8]) {
        let text = String::from_utf8_lossy(bytes);
        let chars: Vec<char> = text.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            match chars[i] {
                '\x1b' => {
                    i += 1;
                    match chars.get(i) {
                        Some('[') => {
                            let start = i + 1;
                            let mut end = start;
                            while !(0x40..=0x7e).contains(&(chars[end] as u32)) {
                                end += 1;
                            }
                            let params: String = chars[start..end].iter().collect();
                            self.csi(&params, chars[end]);
                            i = end;
                        }
                        Some('M') => {
                            if self.row == self.top {
                                self.scroll_down();
                            } else {
                                self.row = self.row.saturating_sub(1);
                            }
                        }
                        Some('7') => self.saved = (self.row, self.col),
                        Some('8') => (self.row, self.col) = self.saved,
                        _ => {}
                    }
                }
                '\r' => self.col = 0,
                '\n' => self.line_feed(),
                c => self.put(c),
            }
            i += 1;
        }
    }

    fn csi(&mut self, params: &str, fin: char) {
        let nums: Vec<usize> = params.split(';').map(|p| p.parse().unwrap_or(0)).collect();
        let n = |k: usize, default: usize| match nums.get(k) {
            Some(&v) if v > 0 => v,
            _ => default,
        };
        match fin {
            'H' | 'f' => {
                self.row = (n(0, 1) - 1).min(self.h - 1);
                self.col = (n(1, 1) - 1).min(self.w - 1);
            }
            'G' => self.col = (n(0, 1) - 1).min(self.w - 1),
            'B' => {
                // Cursor down stops at the bottom margin when it starts above it.
                let limit = if self.row <= self.bottom {
                    self.bottom
                } else {
                    self.h - 1
                };
                self.row = (self.row + n(0, 1)).min(limit);
            }
            'J' => {
                for c in self.col..self.w {
                    self.grid[self.row][c] = ' ';
                }
                for r in self.row + 1..self.h {
                    self.grid[r] = vec![' '; self.w];
                }
            }
            'K' => {
                for c in self.col..self.w {
                    self.grid[self.row][c] = ' ';
                }
            }
            'r' => {
                let (top, bottom) = if params.is_empty() {
                    (0, self.h - 1)
                } else {
                    (n(0, 1) - 1, n(1, self.h) - 1)
                };
                // Like xterm, ignore a region of less than two rows.
                if top < bottom && bottom < self.h {
                    (self.top, self.bottom) = (top, bottom);
                    (self.row, self.col) = (0, 0);
                }
            }
            _ => {}
        }
    }
}

fn trim(row: &[char]) -> String {
    row.iter().collect::<String>().trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::Screen;

    #[test]
    fn a_region_of_one_row_is_ignored() {
        let mut s = Screen::new(10, 5);
        for i in 0..5 {
            s.put_line(i, &format!("r{i}"));
        }
        s.set_cursor(4, 0);
        s.feed(b"\x1b[2;2r\x1b[5;1H\n");
        assert_eq!(s.scrollback(), ["r0"], "the whole screen scrolled");
    }

    #[test]
    fn cursor_down_stops_at_the_bottom_margin() {
        let mut s = Screen::new(10, 8);
        s.feed(b"\x1b[1;3r\x1b[10B");
        assert_eq!(s.row, 2);
        // Below the region it runs to the last row.
        s.feed(b"\x1b[6;1H\x1b[10B");
        assert_eq!(s.row, 7);
    }
}
