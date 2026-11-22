//! Splits a UPF file into its top-level Tcl commands, with the line of each.
//!
//! The interpreter keeps no line numbers, so the reader evaluates the commands one by one
//! and knows the line of the one it runs. The rules are those of Tcl (the Tcl manual, `Tcl`
//! man page, rules 1 to 11): a command ends at a newline or a `;` that is outside braces,
//! double quotes and brackets; a backslash and a newline join the lines (it is a word
//! separator outside braces); `#` starts a comment only where a command could start; a brace
//! or a double quote opens a group only at the start of a word; inside braces a backslash
//! protects the next character from the count; a `[` starts a nested script, also inside
//! double quotes and in a bare word. A construct that is not closed at the end of the file
//! makes the rest of the file one command, so the interpreter reports it.

/// The deepest nesting of brackets the splitter follows; deeper text becomes one command and
/// the interpreter reports its own nesting limit.
const MAX_NEST: usize = 256;

/// A top-level command: the bytes `start..end` of the text and the line it starts on (from 1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Command {
    /// The first byte.
    pub start: usize,
    /// One past the last byte; the terminator and trailing white space are not part of the
    /// command.
    pub end: usize,
    /// The line of the first byte, from 1.
    pub line: u32,
}

/// The top-level commands of `text`, in order.
#[must_use]
pub fn commands(text: &str) -> Commands<'_> {
    Commands {
        b: text.as_bytes(),
        pos: 0,
        counted: 0,
        line: 1,
        no_close_brace: false,
        paren_dead: 0,
    }
}

/// The iterator of [`commands`].
pub struct Commands<'a> {
    b: &'a [u8],
    pos: usize,
    counted: usize,
    line: u32,
    no_close_brace: bool,
    paren_dead: usize,
}

/// How a command ended.
#[derive(PartialEq, Eq)]
enum End {
    /// A newline, consumed.
    Newline,
    /// A `;`, consumed.
    Semi,
    /// A `]` of the enclosing bracket, not consumed.
    Bracket,
    /// The end of the text.
    Eof,
    /// A group that is not closed, or too deep.
    Bad,
}

impl Iterator for Commands<'_> {
    type Item = Command;

    fn next(&mut self) -> Option<Command> {
        let mut s = Scan {
            b: self.b,
            pos: self.pos,
            no_close_brace: self.no_close_brace,
            paren_dead: self.paren_dead,
        };
        loop {
            s.skip_separators(true);
            if s.pos >= s.b.len() {
                self.pos = s.pos;
                return None;
            }
            if s.b[s.pos] == b'#' {
                s.skip_comment();
                continue;
            }
            break;
        }
        let start = s.pos;
        let end = match s.command(false, 0) {
            End::Newline | End::Semi => s.pos - 1,
            End::Eof | End::Bracket => s.pos,
            End::Bad => {
                s.pos = s.b.len();
                s.pos
            }
        };
        self.pos = s.pos;
        self.no_close_brace = s.no_close_brace;
        self.paren_dead = s.paren_dead;
        // White space at the end is not part of the command.
        let mut end = end;
        while end > start && is_space(self.b[end - 1]) {
            end -= 1;
        }
        #[allow(clippy::naive_bytecount, reason = "the text is scanned once, by line")]
        let newlines = self.b[self.counted..start]
            .iter()
            .filter(|&&c| c == b'\n')
            .count();
        self.line = self
            .line
            .saturating_add(u32::try_from(newlines).unwrap_or(u32::MAX));
        self.counted = start;
        Some(Command {
            start,
            end,
            line: self.line,
        })
    }
}

struct Scan<'a> {
    b: &'a [u8],
    pos: usize,
    /// No `}` follows the text before this offset: a later `${` cannot find one either.
    no_close_brace: bool,
    /// A variable index that starts before this offset has no `)` before it.
    paren_dead: usize,
}

fn is_space(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\r' | 0x0b | 0x0c)
}

impl Scan<'_> {
    fn at(&self, i: usize) -> Option<u8> {
        self.b.get(i).copied()
    }

    /// Skips white space, backslash-newline and, if `lines`, newlines and `;`.
    fn skip_separators(&mut self, lines: bool) {
        while let Some(c) = self.at(self.pos) {
            if is_space(c) || (lines && (c == b'\n' || c == b';')) {
                self.pos += 1;
            } else if c == b'\\' && self.at(self.pos + 1) == Some(b'\n') {
                self.pos += 2;
            } else {
                break;
            }
        }
    }

    /// Skips a comment: to the end of the line, where a backslash-newline does not end it.
    fn skip_comment(&mut self) {
        while let Some(c) = self.at(self.pos) {
            self.pos += 1;
            if c == b'\\' {
                self.pos += 1;
            } else if c == b'\n' {
                return;
            }
        }
        self.pos = self.pos.min(self.b.len());
    }

    /// One command: words up to its terminator.
    fn command(&mut self, in_bracket: bool, depth: usize) -> End {
        loop {
            self.skip_separators(false);
            match self.at(self.pos) {
                None => return End::Eof,
                Some(b'\n') => {
                    self.pos += 1;
                    return End::Newline;
                }
                Some(b';') => {
                    self.pos += 1;
                    return End::Semi;
                }
                Some(b']') if in_bracket => return End::Bracket,
                Some(_) => {
                    if !self.word(in_bracket, depth) {
                        return End::Bad;
                    }
                }
            }
        }
    }

    /// The commands of a bracket, after the `[`, up to and including the `]`. False if the
    /// text ends first or the nesting is too deep.
    fn script(&mut self, depth: usize) -> bool {
        if depth > MAX_NEST {
            return false;
        }
        loop {
            self.skip_separators(true);
            match self.at(self.pos) {
                None => return false,
                Some(b']') => {
                    self.pos += 1;
                    return true;
                }
                Some(b'#') => {
                    self.skip_comment();
                    continue;
                }
                Some(_) => {}
            }
            match self.command(true, depth) {
                End::Bracket => {
                    self.pos += 1;
                    return true;
                }
                End::Newline | End::Semi => {}
                End::Eof | End::Bad => return false,
            }
        }
    }

    /// One word, from its first byte. False if a group is not closed.
    fn word(&mut self, in_bracket: bool, depth: usize) -> bool {
        // `{*}` before a word expands it; the word after it starts a group as usual.
        if self.b[self.pos..].starts_with(b"{*}")
            && self.at(self.pos + 3).is_some_and(|c| {
                !is_space(c) && c != b'\n' && c != b';' && !(in_bracket && c == b']')
            })
        {
            self.pos += 3;
        }
        match self.at(self.pos) {
            Some(b'{') => {
                if !self.braces() {
                    return false;
                }
            }
            Some(b'"') if !self.quoted(depth) => {
                return false;
            }
            _ => {}
        }
        self.tail(in_bracket, depth)
    }

    /// A brace group, from the `{` to the matching `}`.
    fn braces(&mut self) -> bool {
        let mut n = 0usize;
        while let Some(c) = self.at(self.pos) {
            match c {
                b'\\' => self.pos += 1,
                b'{' => n += 1,
                b'}' => {
                    n -= 1;
                    if n == 0 {
                        self.pos += 1;
                        return true;
                    }
                }
                _ => {}
            }
            self.pos += 1;
        }
        self.pos = self.b.len();
        false
    }

    /// A double-quoted group, from the opening quote to the closing one.
    fn quoted(&mut self, depth: usize) -> bool {
        self.pos += 1;
        while let Some(c) = self.at(self.pos) {
            match c {
                b'\\' => self.pos += 2,
                b'"' => {
                    self.pos += 1;
                    return true;
                }
                b'[' => {
                    self.pos += 1;
                    if !self.script(depth + 1) {
                        return false;
                    }
                }
                b'$' => {
                    self.pos += 1;
                    self.variable();
                }
                _ => self.pos += 1,
            }
        }
        self.pos = self.b.len();
        false
    }

    /// The rest of a word: up to white space, a newline, a `;` or, in a bracket, a `]`.
    fn tail(&mut self, in_bracket: bool, depth: usize) -> bool {
        while let Some(c) = self.at(self.pos) {
            match c {
                b'\\' => {
                    if self.at(self.pos + 1) == Some(b'\n') {
                        return true;
                    }
                    self.pos += 2;
                }
                b'[' => {
                    self.pos += 1;
                    if !self.script(depth + 1) {
                        return false;
                    }
                }
                b'$' => {
                    self.pos += 1;
                    self.variable();
                }
                b'\n' | b';' => return true,
                b']' if in_bracket => return true,
                c if is_space(c) => return true,
                _ => self.pos += 1,
            }
        }
        self.pos = self.pos.min(self.b.len());
        true
    }

    /// After a `$`: `{name}` is skipped to its `}`; a name followed by `(` has an index up to
    /// the `)`. Anything else is left to the caller.
    fn variable(&mut self) {
        if self.at(self.pos) == Some(b'{') {
            if self.no_close_brace {
                return;
            }
            if let Some(i) = self.b[self.pos..].iter().position(|&c| c == b'}') {
                self.pos += i + 1;
            } else {
                self.no_close_brace = true;
            }
            return;
        }
        while let Some(c) = self.at(self.pos) {
            if c.is_ascii_alphanumeric() || c == b'_' || c == b':' {
                self.pos += 1;
            } else {
                break;
            }
        }
        if self.at(self.pos) == Some(b'(') && self.pos >= self.paren_dead {
            let mut i = self.pos + 1;
            while let Some(c) = self.at(i) {
                match c {
                    b')' => {
                        self.pos = i + 1;
                        return;
                    }
                    b'\n' | b'[' | b']' | b'"' | b'{' | b'}' => {
                        // A scan from anywhere before here meets the same stop.
                        self.paren_dead = i;
                        return;
                    }
                    b'\\' => i += 2,
                    _ => i += 1,
                }
            }
            self.paren_dead = self.b.len();
        }
    }
}
