//! Source snippets for the locations of diagnostics, drawn in the layout of rustc with
//! annotate-snippets into strings.
//!
//! This code reads source files. No terminal code here.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::ops::Range;

use annotate_snippets::{AnnotationKind, Level, Renderer, Snippet};
use sc_api::diag::{Diagnostic, Location, Severity};
use sc_app::sink::RtlText;

/// A source file, read once.
enum Cached {
    /// Valid UTF-8.
    Text(String),
    /// Readable but not UTF-8.
    Bytes(Vec<u8>),
    /// Could not be read.
    Missing,
}

/// Draws the locations of diagnostics.
///
/// A `Span` location is drawn with the source line and a caret. If the file is not UTF-8 or the
/// span does not fit it, the text is `file:line:col` counted in bytes. If the file cannot be
/// read, it is the byte range. Every file is read once. A path that the RTL of the design
/// holds (a logical path, see [`Snippets::set_rtl`]) takes its text from there, never from disk.
#[derive(Default)]
pub struct Snippets {
    sources: HashMap<String, Cached>,
    rtl: Option<RtlText>,
}

impl std::fmt::Debug for Snippets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Snippets").finish_non_exhaustive()
    }
}

/// The 1-based line and byte column of `offset`, clamped to the end of `bytes`.
fn line_col(bytes: &[u8], offset: usize) -> (usize, usize) {
    let head = &bytes[..offset.min(bytes.len())];
    let line = head.split(|b| *b == b'\n').count();
    let col = head.len() - head.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1) + 1;
    (line, col)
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

    fn source(&mut self, file: &str) -> &Cached {
        let rtl = &self.rtl;
        self.sources.entry(file.to_owned()).or_insert_with(|| {
            if let Some(text) = rtl.as_ref().and_then(|r| r.text(file)) {
                return Cached::Text(text.to_owned());
            }
            match std::fs::read(file) {
                Err(_) => Cached::Missing,
                Ok(bytes) => match String::from_utf8(bytes) {
                    Ok(text) => Cached::Text(text),
                    Err(e) => Cached::Bytes(e.into_bytes()),
                },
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
                let (start, end) = (*start as usize, *end as usize);
                match self.source(file) {
                    Cached::Missing => {
                        let _ = writeln!(buf, "  --> {file} bytes {start}..{end}");
                    }
                    Cached::Bytes(bytes) => {
                        let (l, c) = line_col(bytes, start);
                        let _ = writeln!(buf, "  --> {file}:{l}:{c}");
                    }
                    Cached::Text(text) => {
                        let fits = start <= end
                            && end <= text.len()
                            && text.is_char_boundary(start)
                            && text.is_char_boundary(end);
                        let drawn = fits
                            .then(|| widen(text, start, end))
                            .flatten()
                            .and_then(|range| draw(color, severity, file, range, text));
                        if let Some(d) = drawn {
                            buf.push_str(&d);
                        } else {
                            let (l, c) = line_col(text.as_bytes(), start);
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

/// Draws one span in the layout of rustc: the arrow row, the gutter and the line with carets
/// under the span, with no label. `None` if the renderer gives nothing.
fn draw(
    color: bool,
    severity: Severity,
    file: &str,
    range: Range<usize>,
    text: &str,
) -> Option<String> {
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
        Snippet::source(text)
            .path(file)
            .annotation(AnnotationKind::Primary.span(range)),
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
    use sc_api::diag::{Code, ObjRef};
    use sc_core::geom::Point;
    use sc_core::id::InstId;

    fn render(d: &Diagnostic) -> String {
        Snippets::new().locations(d, false)
    }

    fn span(file: &str, start: u32, end: u32) -> Diagnostic {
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
        let errs = sc_io::liberty::read(src.as_bytes(), file).unwrap_err();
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
        let start = src.find("(a ?").unwrap() as u32;
        let out = render_rtl(src, start, start + 17, Severity::Warning, false);
        assert_eq!(
            out,
            " --> C/g.sv:2:26\n  |\n2 |     parameter int x = 'é' + (a ? $clog2(n) : 1'd1),\n  |                             ^^^^^^^^^^^^^^^^^\n"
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
        let src = "module g;\nwire w;\n";
        let blue = "\x1b[1m\x1b[94m";
        for (sev, caret) in [
            (Severity::Error, "\x1b[1m\x1b[91m"),
            (Severity::Warning, "\x1b[1m\x1b[33m"),
            (Severity::Note, "\x1b[1m\x1b[92m"),
        ] {
            let out = render_rtl(src, 10, 14, sev, true);
            assert!(
                out.contains(&format!("{blue}--> \x1b[0mC/g.sv:2:1")),
                "{out:?}"
            );
            assert!(
                out.contains(&format!("{blue}2\x1b[0m {blue}|\x1b[0m wire w;")),
                "{out:?}"
            );
            assert!(
                out.contains(&format!("{blue}|\x1b[0m {caret}^^^^\x1b[0m")),
                "{out:?}"
            );
        }
    }

    fn render_rtl(src: &str, start: u32, end: u32, severity: Severity, color: bool) -> String {
        let d = Diagnostic::new(Code::warning("RTL0402"), "m")
            .with_severity(severity)
            .at(Location::Span {
                file: "C/g.sv".into(),
                start,
                end,
            });
        let mut s = Snippets::new();
        s.set_rtl(&RtlText::from_files(vec![("C/g.sv".into(), src.into())]).unwrap());
        s.locations(&d, color)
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
