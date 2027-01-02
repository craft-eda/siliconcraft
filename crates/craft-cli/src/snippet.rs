//! Source snippets for the locations of diagnostics, drawn in the layout of rustc with
//! annotate-snippets into strings.
//!
//! This code reads source files. No terminal code here.

use std::cell::OnceCell;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs::File;
use std::io::{Read as _, Seek as _, SeekFrom};
use std::ops::Range;

use annotate_snippets::{AnnotationKind, Level, Renderer, Snippet};
use craft_api::diag::{Diagnostic, Location, Severity};
use sc_app::sink::RtlText;

use crate::highlight::{self, Class, Classes};

/// The bytes between two entries of a [`LineIndex`].
const INDEX_STEP: usize = 1 << 16;

/// The largest file that is read whole and kept. A larger one (a netlist, a DEF or a SPEF
/// file of a large design) is read only where a location needs it: the lines before it are
/// counted a block at a time, and only the line of the location is kept for drawing.
const WHOLE_MAX: u64 = 16 << 20;

/// The longest line of a large file that is drawn; a longer one is given as `file:line:col`.
const LINE_MAX: usize = 64 << 10;

/// The number of lines that end before each multiple of [`INDEX_STEP`], so the line number of a
/// place costs one step of the text, not all the text before it.
struct LineIndex(Vec<usize>);

impl LineIndex {
    fn new(bytes: &[u8]) -> Self {
        let mut ended = 0;
        let mut index = vec![0];
        for block in bytes.chunks(INDEX_STEP) {
            ended += newlines(block);
            index.push(ended);
        }
        Self(index)
    }

    /// The 1-based line of `offset` in `bytes`, the text of the index, clamped to its end.
    fn line(&self, bytes: &[u8], offset: usize) -> usize {
        let offset = offset.min(bytes.len());
        let block = offset / INDEX_STEP;
        self.0[block] + newlines(&bytes[block * INDEX_STEP..offset]) + 1
    }

    /// The 1-based line and byte column of `offset`, clamped to the end of `bytes`.
    fn line_col(&self, bytes: &[u8], offset: usize) -> (usize, usize) {
        let head = &bytes[..offset.min(bytes.len())];
        let col = head.len() - head.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1) + 1;
        (self.line(bytes, offset), col)
    }
}

#[allow(
    clippy::naive_bytecount,
    reason = "the text is counted once, then by step"
)]
fn newlines(bytes: &[u8]) -> usize {
    bytes.iter().filter(|b| **b == b'\n').count()
}

/// A source file, read once.
enum Cached {
    /// Valid UTF-8, with the coloured ranges of an RTL file once they were asked for (`None`
    /// inside: the file gets no colours).
    Text(String, LineIndex, OnceCell<Option<Classes>>),
    /// Readable but not UTF-8.
    Bytes(Vec<u8>, LineIndex),
    /// Larger than [`WHOLE_MAX`]: read where a location needs it.
    Large(Large),
    /// Could not be read.
    Missing,
}

/// A large file, read a block at a time. It keeps the number of lines that end before each
/// block as far as a location has needed them, and no text.
struct Large {
    file: File,
    len: usize,
    /// The lines that end before block `k` (of [`INDEX_STEP`] bytes), for the blocks counted.
    ended: Vec<usize>,
    /// The bytes read so far, for the tests.
    read: u64,
}

impl Large {
    /// The bytes `range` of the file, clipped to its end.
    fn bytes(&mut self, range: Range<usize>) -> std::io::Result<Vec<u8>> {
        let end = range.end.min(self.len);
        let start = range.start.min(end);
        let mut buf = vec![0; end - start];
        self.file.seek(SeekFrom::Start(start as u64))?;
        self.file.read_exact(&mut buf)?;
        self.read += buf.len() as u64;
        Ok(buf)
    }

    /// The 1-based line of `offset` and the offset where that line starts.
    fn line_of(&mut self, offset: usize) -> std::io::Result<(usize, usize)> {
        let offset = offset.min(self.len);
        let block = offset / INDEX_STEP;
        if self.ended.is_empty() {
            self.ended.push(0);
        }
        while self.ended.len() <= block {
            let k = self.ended.len() - 1;
            let b = self.bytes(k * INDEX_STEP..(k + 1) * INDEX_STEP)?;
            let last = self.ended[k];
            self.ended.push(last + newlines(&b));
        }
        let head = self.bytes(block * INDEX_STEP..offset)?;
        let line = self.ended[block] + newlines(&head) + 1;
        let mut from = head
            .iter()
            .rposition(|b| *b == b'\n')
            .map(|i| block * INDEX_STEP + i + 1);
        let mut k = block;
        while from.is_none() && k > 0 {
            k -= 1;
            let b = self.bytes(k * INDEX_STEP..(k + 1) * INDEX_STEP)?;
            from = b
                .iter()
                .rposition(|b| *b == b'\n')
                .map(|i| k * INDEX_STEP + i + 1);
        }
        Ok((line, from.unwrap_or(0)))
    }

    /// The text of one location: the line it starts on drawn as [`draw`] draws it from the
    /// whole text, or `file:line:col` when the line is longer than [`LINE_MAX`], is not UTF-8
    /// or the span does not fit it. `None` when the file cannot be read.
    fn location(
        &mut self,
        file: &str,
        (start, end): (usize, usize),
        severity: Severity,
        color: bool,
    ) -> Option<String> {
        let (line, from) = self.line_of(start).ok()?;
        let col = start.min(self.len) - from + 1;
        let fallback = format!("  --> {file}:{line}:{col}\n");
        if start > end || end > self.len {
            return Some(fallback);
        }
        let mut text = self.bytes(from..from + LINE_MAX + 1).ok()?;
        match text.iter().position(|b| *b == b'\n') {
            Some(i) => text.truncate(i + 1),
            None if from + text.len() < self.len => return Some(fallback),
            None => {}
        }
        let Ok(text) = String::from_utf8(text) else {
            return Some(fallback);
        };
        let (s, e) = (start - from, (end - from).min(text.len()));
        if !text.is_char_boundary(s) || !text.is_char_boundary(e) {
            return Some(fallback);
        }
        let drawn = widen(&text, s, e)
            .and_then(|range| draw(color, severity, file, range, &text, |_| line));
        Some(drawn.unwrap_or(fallback))
    }
}

/// Draws the locations of diagnostics.
///
/// A `Span` location is drawn with the source line and a caret. If the file is not UTF-8 or the
/// span does not fit it, the text is `file:line:col` counted in bytes. If the file cannot be
/// read, it is the byte range. Every file is read once. A path that the RTL of the design
/// holds (a logical path, see [`Snippets::set_rtl`]) takes its text from there, never from disk.
pub struct Snippets {
    sources: HashMap<String, Cached>,
    rtl: Option<RtlText>,
    /// The largest file read whole: [`WHOLE_MAX`], smaller in the tests.
    whole_max: u64,
}

impl Default for Snippets {
    fn default() -> Self {
        Snippets {
            sources: HashMap::new(),
            rtl: None,
            whole_max: WHOLE_MAX,
        }
    }
}

impl std::fmt::Debug for Snippets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Snippets").finish_non_exhaustive()
    }
}

impl Snippets {
    /// An empty cache.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Takes the RTL of the design. Its files are looked up first; the cache is dropped only
    /// when the files differ from those held before.
    pub fn set_rtl(&mut self, rtl: &RtlText) {
        if self.rtl.as_ref().is_some_and(|old| old.same(rtl)) {
            return;
        }
        self.sources.clear();
        self.rtl = Some(rtl.clone());
    }

    fn source(&mut self, file: &str) -> &mut Cached {
        let rtl = &self.rtl;
        let whole_max = self.whole_max;
        self.sources.entry(file.to_owned()).or_insert_with(|| {
            if let Some(text) = rtl.as_ref().and_then(|r| r.text(file)) {
                let lines = LineIndex::new(text.as_bytes());
                return Cached::Text(text.to_owned(), lines, OnceCell::new());
            }
            if let Ok(f) = File::open(file)
                && let Ok(meta) = f.metadata()
                && meta.is_file()
                && meta.len() > whole_max
                && let Ok(len) = usize::try_from(meta.len())
            {
                return Cached::Large(Large {
                    file: f,
                    len,
                    ended: Vec::new(),
                    read: 0,
                });
            }
            match std::fs::read(file) {
                Err(_) => Cached::Missing,
                Ok(bytes) => {
                    let lines = LineIndex::new(&bytes);
                    match String::from_utf8(bytes) {
                        Ok(text) => Cached::Text(text, lines, OnceCell::new()),
                        Err(e) => Cached::Bytes(e.into_bytes(), lines),
                    }
                }
            }
        })
    }

    /// The text of one location, ending in a newline. The carets are in the colour of
    /// `severity`. With `color` the snippets use ANSI colours; without it they are plain ASCII.
    pub fn location(&mut self, loc: &Location, severity: Severity, color: bool) -> String {
        let mut buf = String::new();
        match loc {
            Location::Object { obj, at } => {
                let _ = write!(buf, "  --> {obj}");
                if let Some(p) = at {
                    let _ = write!(buf, " at ({}, {})", p.x, p.y);
                }
                buf.push('\n');
            }
            Location::Span { file, start, end } => {
                let (start, end) = (
                    craft_api::diag::text_index(*start),
                    craft_api::diag::text_index(*end),
                );
                match self.source(file) {
                    Cached::Missing => {
                        let _ = writeln!(buf, "  --> {file} bytes {start}..{end}");
                    }
                    Cached::Bytes(bytes, lines) => {
                        let (l, c) = lines.line_col(bytes, start);
                        let _ = writeln!(buf, "  --> {file}:{l}:{c}");
                    }
                    Cached::Large(large) => {
                        match large.location(file, (start, end), severity, color) {
                            Some(text) => buf.push_str(&text),
                            None => {
                                let _ = writeln!(buf, "  --> {file} bytes {start}..{end}");
                            }
                        }
                    }
                    Cached::Text(text, lines, classes) => {
                        let fits = start <= end
                            && end <= text.len()
                            && text.is_char_boundary(start)
                            && text.is_char_boundary(end);
                        let drawn =
                            fits.then(|| widen(text, start, end))
                                .flatten()
                                .and_then(|range| {
                                    draw(color, severity, file, range, text, |from| {
                                        lines.line(text.as_bytes(), from)
                                    })
                                });
                        if let Some(d) = drawn {
                            let painted = (color && highlight::is_rtl(file))
                                .then(|| {
                                    classes
                                        .get_or_init(|| highlight::classes(text))
                                        .as_deref()
                                        .and_then(|c| paint(&d, text, c, start))
                                })
                                .flatten();
                            buf.push_str(painted.as_deref().unwrap_or(&d));
                        } else {
                            let (l, c) = lines.line_col(text.as_bytes(), start);
                            let _ = writeln!(buf, "  --> {file}:{l}:{c}");
                        }
                    }
                }
            }
        }
        buf
    }

    /// The text of all locations of `d`.
    pub fn locations(&mut self, d: &Diagnostic, color: bool) -> String {
        d.locations
            .iter()
            .map(|l| self.location(l, d.severity(), color))
            .collect()
    }
}

/// Cuts a span to the line it starts on, and makes an empty span one character wide, so
/// the renderer has something to underline. An empty span at the end of a line covers the last
/// character of that line. Returns `None` if there is nothing to draw. The span must lie on
/// character boundaries; any other span gives `None`.
fn widen(text: &str, start: usize, end: usize) -> Option<Range<usize>> {
    let rest = text.get(start..)?;
    let line_end = rest.find('\n').map_or(text.len(), |i| start + i);
    let end = end.min(line_end);
    if start != end {
        return Some(start..end);
    }
    match rest.chars().next() {
        Some(c) if c != '\n' => Some(start..start + c.len_utf8()),
        _ => {
            let c = text
                .get(..start)?
                .chars()
                .next_back()
                .filter(|c| *c != '\n')?;
            Some(start - c.len_utf8()..start)
        }
    }
}

/// Colours the source row of the snippet `drawn` of the span that starts at byte `start` of
/// `text`: the text after the gutter of the row that shows the line, with the tabs expanded as
/// the renderer does. The layout is not touched: only escapes are added around pieces of the
/// text. `None` when the row is not found as expected, so the snippet stays as it is.
fn paint(
    drawn: &str,
    text: &str,
    classes: &[(Range<usize>, Class)],
    start: usize,
) -> Option<String> {
    const GUTTER_END: &str = "|\x1b[0m ";
    let line_start = text[..start].rfind('\n').map_or(0, |i| i + 1);
    let line_end = text[line_start..]
        .find('\n')
        .map_or(text.len(), |i| line_start + i);
    let line = text[line_start..line_end].trim_end_matches('\r');
    let shown = line.replace('\t', "    ");
    let mut out = String::with_capacity(drawn.len() + 32);
    let mut found = false;
    for row in drawn.split_inclusive('\n') {
        let body = row.trim_end_matches('\n');
        match body.split_once(GUTTER_END) {
            Some((gutter, rest)) if !found && rest == shown => {
                found = true;
                out.push_str(gutter);
                out.push_str(GUTTER_END);
                out.push_str(&colour_line(line, line_start, classes));
                out.push('\n');
            }
            _ => out.push_str(row),
        }
    }
    found.then_some(out)
}

/// `line` (which starts at byte `base` of the file) with its tabs expanded to four spaces and
/// the escapes of the classes that cover it.
fn colour_line(line: &str, base: usize, classes: &[(Range<usize>, Class)]) -> String {
    let first = classes.partition_point(|(r, _)| r.end <= base);
    let mut next = first;
    let mut open: Option<usize> = None;
    let mut out = String::with_capacity(line.len() + 32);
    for (i, c) in line.char_indices() {
        let at = base + i;
        while open.is_some_and(|o| classes[o].0.end <= at) {
            out.push_str("\x1b[0m");
            open = None;
        }
        if open.is_none() && next < classes.len() && classes[next].0.start <= at {
            while next < classes.len() && classes[next].0.end <= at {
                next += 1;
            }
            if next < classes.len() && classes[next].0.start <= at {
                let _ = write!(out, "\x1b[{}m", classes[next].1.sgr());
                open = Some(next);
                next += 1;
            }
        }
        if c == '\t' {
            out.push_str("    ");
        } else {
            out.push(c);
        }
    }
    if open.is_some() {
        out.push_str("\x1b[0m");
    }
    out
}

/// [`colour_line`] for the tests of the highlighter.
#[cfg(all(test, feature = "highlight"))]
pub(crate) fn colour_line_for_test(
    line: &str,
    base: usize,
    classes: &[(Range<usize>, Class)],
) -> String {
    colour_line(line, base, classes)
}

/// Draws one span in the layout of rustc: the arrow row, the gutter and the line with carets
/// under the span, with no label. `None` if the renderer gives nothing. The span lies on one
/// line (see [`widen`]), and the renderer gets that line and its number only: it reads all the
/// text it is given, which for a large file and many diagnostics takes minutes.
fn draw(
    color: bool,
    severity: Severity,
    file: &str,
    range: Range<usize>,
    text: &str,
    line_of: impl Fn(usize) -> usize,
) -> Option<String> {
    let from = text[..range.start].rfind('\n').map_or(0, |i| i + 1);
    let to = text[range.end..]
        .find('\n')
        .map_or(text.len(), |i| range.end + i + 1);
    let level = match severity {
        Severity::Error => Level::ERROR,
        Severity::Warning => Level::WARNING,
        Severity::Note => Level::NOTE,
    };
    let renderer = if color {
        Renderer::styled()
    } else {
        Renderer::plain()
    };
    let report = [level.primary_title("").element(
        Snippet::source(&text[from..to])
            .line_start(line_of(from))
            .path(file)
            .annotation(AnnotationKind::Primary.span(range.start - from..range.end - from)),
    )];
    let full = renderer.render(&report);
    // The first line is the title, which repeats our `error[CODE]: message` line.
    let (_, body) = full.split_once('\n')?;
    let mut body = body.to_owned();
    if !body.ends_with('\n') {
        body.push('\n');
    }
    Some(body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_api::diag::{Code, ObjRef};
    use craft_core::geom::Point;
    use craft_core::id::InstId;

    /// The number and the column of a line do not depend on where the steps of the index fall,
    /// and the snippet of a line is the one the renderer draws from the whole text.
    #[test]
    fn a_line_far_into_a_file_is_drawn_as_from_the_whole_text() {
        let mut text = String::new();
        while text.len() < 3 * INDEX_STEP {
            let n = text.len();
            writeln!(text, "line at {n}\twith text").unwrap();
        }
        text.push_str("the last line has no end");
        let lines = LineIndex::new(text.as_bytes());
        let places = [
            0,
            1,
            INDEX_STEP - 1,
            INDEX_STEP,
            INDEX_STEP + 1,
            2 * INDEX_STEP,
            text.len() - 3,
        ];
        for at in places {
            let before = &text[..at];
            let line = before.matches('\n').count() + 1;
            let col = at - before.rfind('\n').map_or(0, |i| i + 1) + 1;
            assert_eq!(lines.line_col(text.as_bytes(), at), (line, col), "{at}");
            let Some(range) = widen(&text, at, at + 2) else {
                continue;
            };
            let whole = [Level::ERROR.primary_title("").element(
                Snippet::source(text.as_str())
                    .path("f.def")
                    .annotation(AnnotationKind::Primary.span(range.clone())),
            )];
            let whole = Renderer::plain().render(&whole);
            let got = draw(false, Severity::Error, "f.def", range, &text, |from| {
                lines.line(text.as_bytes(), from)
            })
            .unwrap();
            assert_eq!(
                got.trim_end(),
                whole.split_once('\n').unwrap().1.trim_end(),
                "{at}"
            );
        }
        let end = lines.line_col(text.as_bytes(), text.len() + 9);
        assert_eq!(end, lines.line_col(text.as_bytes(), text.len()));
    }

    fn render(d: &Diagnostic) -> String {
        Snippets::new().locations(d, false)
    }

    fn span(file: &str, start: u64, end: u64) -> Diagnostic {
        Diagnostic::new(Code::error("LIB0001"), "bad").at(Location::Span {
            file: file.into(),
            start,
            end,
        })
    }

    #[test]
    fn objects_are_listed() {
        let d = Diagnostic::new(Code::error("DB0001"), "inst#1 is deleted")
            .at(Location::Object {
                obj: ObjRef::Inst(InstId::new(1)),
                at: None,
            })
            .at(Location::Object {
                obj: ObjRef::Inst(InstId::new(3)),
                at: Some(Point { x: 1, y: 2 }),
            });
        assert_eq!(render(&d), "  --> inst#1\n  --> inst#3 at (1, 2)\n");
    }

    #[test]
    fn liberty_error_has_a_snippet() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("bad.lib");
        let src = "library (x) {\n  time_unit : \"1ns\";\n  cell (a) { area : ; }\n}\n";
        std::fs::write(&path, src).unwrap();
        let file = path.to_str().unwrap();
        let errs = craft_liberty::read(src.as_bytes(), file).unwrap_err();
        let out = render(&errs[0]);
        assert!(out.contains("bad.lib:3:"), "{out}");
        assert!(out.contains("3 |   cell (a) { area : ; }"), "{out}");
        assert!(out.contains('^'), "{out}");
    }

    #[test]
    fn fallbacks() {
        let t = tempfile::tempdir().unwrap();
        let bin = t.path().join("bad.lib");
        std::fs::write(&bin, b"ab\ncd\xff\n").unwrap();
        let bin = bin.to_str().unwrap();
        assert_eq!(render(&span(bin, 4, 5)), format!("  --> {bin}:2:2\n"));

        let text = t.path().join("ok.lib");
        std::fs::write(&text, "ab\ncd\n").unwrap();
        let text = text.to_str().unwrap();
        assert_eq!(render(&span(text, 4, 99)), format!("  --> {text}:2:2\n"));

        let missing = t.path().join("missing.lib");
        let missing = missing.to_str().unwrap();
        assert_eq!(
            render(&span(missing, 10, 14)),
            format!("  --> {missing} bytes 10..14\n")
        );
    }

    #[test]
    fn bad_spans_use_fallback() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("u.lib");
        std::fs::write(&path, "ab\n\u{e9}cd\n").unwrap();
        let f = path.to_str().unwrap();
        // past the end
        assert_eq!(render(&span(f, 99, 100)), format!("  --> {f}:3:1\n"));
        // inside the two-byte character that starts at byte 3
        assert_eq!(render(&span(f, 4, 5)), format!("  --> {f}:2:2\n"));
    }

    #[test]
    fn point_span_is_marked() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("p.lib");
        std::fs::write(&path, "abc\ndef\n").unwrap();
        let f = path.to_str().unwrap();
        for (start, header, line, carets) in [
            (5, "2:2", "2 | def", "  |  ^"),
            (3, "1:3", "1 | abc", "  |   ^"),
            (7, "2:3", "2 | def", "  |   ^"),
        ] {
            let out = render(&span(f, start, start));
            assert_eq!(
                out,
                format!(" --> {f}:{header}\n  |\n{line}\n{carets}\n"),
                "{out}"
            );
        }
    }

    /// The layout of rustc: the arrow, the gutter, the line, carets under the span; no box and
    /// no label. A tab before the span and multi-byte characters keep the carets under it.
    #[test]
    fn layout_is_that_of_rustc() {
        let src = "module g;\n\tparameter int x = 'é' + (a ? $clog2(n) : 1'd1),\nend\n";
        let start = src.find("(a ?").unwrap() as u64;
        let out = render_rtl(src, start, start + 17, Severity::Warning, false);
        assert_eq!(
            out,
            " --> C/g.txt:2:26\n  |\n2 |     parameter int x = 'é' + (a ? $clog2(n) : 1'd1),\n  |                             ^^^^^^^^^^^^^^^^^\n"
        );
        // the carets stand under the span: the same column as its first character
        let rows: Vec<&str> = out.lines().collect();
        let col = rows[2].find("(a ?").unwrap();
        assert_eq!(rows[3].find('^').unwrap(), rows[2][..col].chars().count());
        assert!(!out.contains('\x1b') && !out.contains("here"), "{out}");
    }

    /// With colour the arrow, the gutter and the bars are bold bright blue and the carets
    /// have the colour of the severity.
    #[test]
    fn colour_marks_arrow_gutter_and_carets() {
        let src = "module g;\nfoo bar;\n";
        let blue = "\x1b[1m\x1b[94m";
        for (sev, caret) in [
            (Severity::Error, "\x1b[1m\x1b[91m"),
            (Severity::Warning, "\x1b[1m\x1b[33m"),
            (Severity::Note, "\x1b[1m\x1b[92m"),
        ] {
            let out = render_rtl(src, 10, 13, sev, true);
            assert!(
                out.contains(&format!("{blue}--> \x1b[0mC/g.txt:2:1")),
                "{out:?}"
            );
            assert!(
                out.contains(&format!("{blue}2\x1b[0m {blue}|\x1b[0m foo bar;")),
                "{out:?}"
            );
            assert!(
                out.contains(&format!("{blue}|\x1b[0m {caret}^^^\x1b[0m")),
                "{out:?}"
            );
        }
    }

    /// `text` without the escape sequences `ESC [ ... m`.
    fn strip(text: &str) -> String {
        let mut out = String::new();
        let mut chars = text.chars();
        while let Some(c) = chars.next() {
            if c == '\x1b' {
                for e in chars.by_ref() {
                    if e == 'm' {
                        break;
                    }
                }
            } else {
                out.push(c);
            }
        }
        out
    }

    const STUB: &str = "module m #(\n\tparameter int unsigned AddrWidth = (NumWords > 32'd1) ? $clog2(NumWords) : 32'd1,\n\tparameter X = 1\n);\nendmodule\n";

    fn render_file(file: &str, src: &str, start: u64, end: u64, color: bool) -> String {
        let d = Diagnostic::new(Code::warning("RTL0402"), "m")
            .with_severity(Severity::Warning)
            .at(Location::Span {
                file: file.into(),
                start,
                end,
            });
        let mut s = Snippets::new();
        s.set_rtl(&RtlText::from_files(vec![(file.into(), src.into())]).unwrap());
        s.locations(&d, color)
    }

    /// Without the feature `highlight` the source row has no escapes while the gutter has.
    #[cfg(not(feature = "highlight"))]
    #[test]
    fn without_the_feature_the_source_row_has_no_colours() {
        let start = STUB.find("(NumWords > 32").unwrap() as u64;
        let out = render_file("C/m.sv", STUB, start, start + 16, true);
        let rows: Vec<&str> = out.lines().collect();
        assert!(rows[2].contains("\x1b[1m\x1b[94m|\x1b[0m"), "{:?}", rows[2]);
        let source = rows[2].split_once("|\x1b[0m ").unwrap().1;
        assert!(!source.contains('\x1b'), "{source:?}");
        assert!(
            source.starts_with("    parameter int unsigned"),
            "{source:?}"
        );
    }

    /// The source text of an RTL snippet is coloured, and nothing else changes: the text and
    /// the caret row are the same bytes as without the highlighter (a file that is not RTL).
    #[cfg(feature = "highlight")]
    #[test]
    fn the_source_row_is_coloured_and_the_carets_do_not_move() {
        let start = STUB.find("(NumWords > 32").unwrap() as u64;
        let end = start + 16;
        let rtl = render_file("C/m.sv", STUB, start, end, true);
        let plain_file = render_file("C/m.txt", STUB, start, end, true);
        let rows = |s: &str| s.lines().map(str::to_owned).collect::<Vec<_>>();
        let (a, b) = (rows(&rtl), rows(&plain_file));
        assert_eq!(a.len(), b.len());
        // arrow differs only in the name; gutter row and caret row are equal
        assert_eq!(a[1], b[1]);
        assert_eq!(a[3], b[3]);
        assert_ne!(a[2], b[2], "the source row has colours");
        assert_eq!(strip(&a[2]), strip(&b[2]));
        assert!(a[2].contains("\x1b[1;35mparameter\x1b[0m"), "{:?}", a[2]);
        assert!(a[2].contains("\x1b[36m32'd1\x1b[0m"), "{:?}", a[2]);
        assert!(a[2].contains("\x1b[33m$clog2\x1b[0m"), "{:?}", a[2]);
        // the carets keep their severity colour and their column
        assert!(
            a[3].contains("\x1b[1m\x1b[33m^^^^^^^^^^^^^^^^\x1b[0m"),
            "{:?}",
            a[3]
        );
        let col = |row: &str| strip(row).find('^').unwrap();
        assert_eq!(col(&a[3]), strip(&a[2]).find("(NumWords > 32").unwrap());
    }

    /// Without colour the bytes are those of the plain layout, whatever the file is.
    #[test]
    fn without_colour_the_bytes_are_the_same() {
        let start = STUB.find("(NumWords > 32").unwrap() as u64;
        let end = start + 16;
        let rtl = render_file("C/m.sv", STUB, start, end, false);
        let other = render_file("C/m.txt", STUB, start, end, false);
        assert!(!rtl.contains('\x1b'), "{rtl:?}");
        assert_eq!(rtl.replace("m.sv", "m.txt"), other);
        // colour on, escapes off: the same text
        let coloured = render_file("C/m.sv", STUB, start, end, true);
        assert_eq!(strip(&coloured), rtl);
    }

    fn render_rtl(src: &str, start: u64, end: u64, severity: Severity, color: bool) -> String {
        let d = Diagnostic::new(Code::warning("RTL0402"), "m")
            .with_severity(severity)
            .at(Location::Span {
                file: "C/g.txt".into(),
                start,
                end,
            });
        let mut s = Snippets::new();
        s.set_rtl(&RtlText::from_files(vec![("C/g.txt".into(), src.into())]).unwrap());
        s.locations(&d, color)
    }

    /// A file above the size that is read whole gives the snippets of the whole text, reads
    /// only the blocks before a location and its line, and keeps no text.
    #[test]
    fn a_large_file_is_read_only_where_a_location_needs_it() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("big.spef");
        let mut text = String::new();
        let mut n = 0;
        while text.len() < 40 * INDEX_STEP {
            writeln!(text, "*{n} net_{n}\tµ {}", "x".repeat(n % 97)).unwrap();
            n += 1;
        }
        text.push_str("no end µ");
        std::fs::write(&path, &text).unwrap();
        let file = path.to_str().unwrap();
        let len = text.len() as u64;
        let mut places: Vec<(u64, u64)> = vec![(0, 1), (0, 0), (3, 9)];
        for k in [1, 2, 7, 20, 39] {
            let from = k * INDEX_STEP;
            let at = text.as_bytes()[from..]
                .iter()
                .position(|b| *b == b'\n')
                .unwrap()
                + from;
            places.extend([(at as u64, at as u64), (at as u64 + 1, at as u64 + 4)]);
            places.push((at as u64 - 2, at as u64 + 30));
        }
        let mu = text.find('µ').unwrap() as u64;
        places.extend([
            (mu + 1, mu + 2),
            (len - 3, len),
            (len, len),
            (len + 5, len + 6),
        ]);
        for color in [false, true] {
            let mut whole = Snippets::new();
            let mut large = Snippets::new();
            large.whole_max = 1024;
            for &(start, end) in &places {
                for severity in [Severity::Error, Severity::Note] {
                    let d = span(file, start, end).with_severity(severity);
                    assert_eq!(
                        large.locations(&d, color),
                        whole.locations(&d, color),
                        "{start}..{end}"
                    );
                }
            }
            let Some(Cached::Large(l)) = large.sources.get(file) else {
                panic!("the file is not read as a large file");
            };
            assert_eq!(l.ended.len(), 41, "every block is counted once");
        }
        let mut early = Snippets::new();
        early.whole_max = 1024;
        early.locations(&span(file, 10, 12), false);
        let Some(Cached::Large(l)) = early.sources.get(file) else {
            panic!("the file is not read as a large file");
        };
        assert!(
            l.read <= (2 * INDEX_STEP + LINE_MAX + 1) as u64,
            "a location near the start read {} of {len} bytes",
            l.read
        );
    }

    #[test]
    fn source_is_read_once() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("a.lib");
        std::fs::write(&path, "abc\n").unwrap();
        let file = path.to_str().unwrap();
        let mut s = Snippets::new();
        let d = span(file, 1, 2);
        s.locations(&d, false);
        std::fs::remove_file(&path).unwrap();
        let out = s.locations(&d, false);
        assert!(!out.contains("bytes"), "{out}");
    }
}
