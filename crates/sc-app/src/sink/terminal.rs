//! The terminal sink: human-readable steps and diagnostics, with source snippets.
//!
//! This sink is not deterministic: it reads source files and may use colour.

use std::collections::HashMap;
use std::io::Write;
use std::ops::Range;

use ariadne::{Color, Config, IndexType, Label, Report, ReportKind, Source};
use sc_api::diag::{Diagnostic, Location, Severity};
use sc_api::event::{Event, EventBody, StepStatus};

use super::Sink;

/// A source file, read once.
enum Cached {
    /// Valid UTF-8, ready for ariadne.
    Text(Source<String>),
    /// Readable but not UTF-8.
    Bytes(Vec<u8>),
    /// Could not be read.
    Missing,
}

/// Prints steps and diagnostics to a stream.
///
/// A `Span` location is drawn with the source line and a caret. If the file is not UTF-8 or the
/// span does not fit it, the sink prints `file:line:col` counted in bytes. If the file cannot
/// be read, it prints the byte range.
pub struct TerminalSink {
    out: Box<dyn Write + Send>,
    color: bool,
    sources: HashMap<String, Cached>,
}

impl std::fmt::Debug for TerminalSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TerminalSink")
            .field("color", &self.color)
            .finish_non_exhaustive()
    }
}

fn write_error(e: &std::io::Error) -> Diagnostic {
    Diagnostic::new(sc_io::IO0002, format!("cannot write to the terminal: {e}"))
}

fn status_text(s: StepStatus) -> &'static str {
    match s {
        StepStatus::Ok => "ok",
        StepStatus::Failed => "failed",
        StepStatus::Disabled => "disabled",
    }
}

const RESET: &str = "\x1b[0m";
const BOLD: &str = "\x1b[1m";

fn severity_style(s: Severity) -> &'static str {
    match s {
        Severity::Error => "\x1b[1;31m",
        Severity::Warning => "\x1b[1;33m",
        Severity::Note => "\x1b[1;36m",
    }
}

fn status_style(s: StepStatus) -> &'static str {
    match s {
        StepStatus::Ok => "\x1b[32m",
        StepStatus::Failed => "\x1b[1;31m",
        StepStatus::Disabled => "\x1b[2m",
    }
}

fn severity_text(s: Severity) -> &'static str {
    match s {
        Severity::Error => "error",
        Severity::Warning => "warning",
        Severity::Note => "note",
    }
}

/// The 1-based line and byte column of `offset`, clamped to the end of `bytes`.
fn line_col(bytes: &[u8], offset: usize) -> (usize, usize) {
    let head = &bytes[..offset.min(bytes.len())];
    let line = head.split(|b| *b == b'\n').count();
    let col = head.len() - head.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1) + 1;
    (line, col)
}

impl TerminalSink {
    /// A sink that writes to `out`. With `color`, the snippets use ANSI colours and Unicode
    /// box characters. Without it they are plain ASCII.
    #[must_use]
    pub fn new(out: Box<dyn Write + Send>, color: bool) -> Self {
        Self {
            out,
            color,
            sources: HashMap::new(),
        }
    }

    fn source(&mut self, file: &str) -> &Cached {
        self.sources
            .entry(file.to_owned())
            .or_insert_with(|| match std::fs::read(file) {
                Err(_) => Cached::Missing,
                Ok(bytes) => match String::from_utf8(bytes) {
                    Ok(text) => Cached::Text(Source::from(text)),
                    Err(e) => Cached::Bytes(e.into_bytes()),
                },
            })
    }

    fn location(&mut self, loc: &Location, buf: &mut Vec<u8>) -> std::io::Result<()> {
        match loc {
            Location::Object { obj, at } => {
                write!(buf, "  --> {obj}")?;
                if let Some(p) = at {
                    write!(buf, " at ({}, {})", p.x, p.y)?;
                }
                writeln!(buf)
            }
            Location::Span { file, start, end } => {
                let (start, end) = (*start as usize, *end as usize);
                let color = self.color;
                match self.source(file) {
                    Cached::Missing => writeln!(buf, "  --> {file} bytes {start}..{end}"),
                    Cached::Bytes(bytes) => {
                        let (l, c) = line_col(bytes, start);
                        writeln!(buf, "  --> {file}:{l}:{c}")
                    }
                    Cached::Text(src) => {
                        let text = src.text();
                        let fits = start <= end
                            && end <= text.len()
                            && text.is_char_boundary(start)
                            && text.is_char_boundary(end);
                        if let Some(range) = fits.then(|| widen(text, start, end)).flatten() {
                            draw(buf, color, file, range, src)
                        } else {
                            let (l, c) = line_col(text.as_bytes(), start);
                            writeln!(buf, "  --> {file}:{l}:{c}")
                        }
                    }
                }
            }
        }
    }

    fn diagnostic(&mut self, d: &Diagnostic) -> std::io::Result<()> {
        let mut buf = Vec::new();
        let (sev, code) = (severity_text(d.severity()), d.code().as_str());
        if self.color {
            let style = severity_style(d.severity());
            writeln!(
                buf,
                "{style}{sev}{RESET}{BOLD}[{code}]{RESET}: {}",
                d.message
            )?;
        } else {
            writeln!(buf, "{sev}[{code}]: {}", d.message)?;
        }
        for loc in &d.locations {
            self.location(loc, &mut buf)?;
        }
        self.out.write_all(&buf)
    }
}

/// Cuts a span to the line it starts on, and makes an empty span one character wide, so
/// ariadne has something to underline. An empty span at the end of a line covers the last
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

/// Draws one span with ariadne into `buf`.
fn draw(
    buf: &mut Vec<u8>,
    color: bool,
    file: &str,
    range: Range<usize>,
    src: &Source<String>,
) -> std::io::Result<()> {
    let mut config = Config::default()
        .with_index_type(IndexType::Byte)
        .with_color(color);
    if !color {
        config = config.with_char_set(ariadne::CharSet::Ascii);
    }
    let id = file.to_owned();
    let report = Report::build(ReportKind::Error, (id.clone(), range.clone()))
        .with_config(config)
        .with_label(
            Label::new((id.clone(), range))
                .with_message("here")
                .with_color(Color::Primary),
        )
        .finish();
    let mut full = Vec::new();
    report.write((id, src), &mut full)?;
    // The first line is ariadne's own header, which repeats our `error[CODE]: message` line.
    let body = full.iter().position(|b| *b == b'\n').map_or(0, |i| i + 1);
    buf.extend_from_slice(&full[body..]);
    Ok(())
}

impl Sink for TerminalSink {
    fn events(&mut self, events: &[Event]) -> Result<(), Diagnostic> {
        for e in events {
            let r = match &e.body {
                EventBody::StepBegin { .. } if self.color => {
                    writeln!(self.out, "{BOLD}step {}{RESET}", e.step)
                }
                EventBody::StepBegin { .. } => writeln!(self.out, "step {}", e.step),
                EventBody::StepEnd { status, .. } if self.color => writeln!(
                    self.out,
                    "{BOLD}step {}{RESET}: {}{}{RESET}",
                    e.step,
                    status_style(*status),
                    status_text(*status)
                ),
                EventBody::StepEnd { status, .. } => {
                    writeln!(self.out, "step {}: {}", e.step, status_text(*status))
                }
                EventBody::Diagnostic { diagnostic, .. } => self.diagnostic(diagnostic),
            };
            r.map_err(|e| write_error(&e))?;
        }
        self.out.flush().map_err(|e| write_error(&e))
    }

    fn finish(&mut self) -> Result<(), Diagnostic> {
        self.out.flush().map_err(|e| write_error(&e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_api::diag::{Code, ObjRef};
    use sc_core::geom::Point;
    use sc_core::id::InstId;
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    struct Buf(Arc<Mutex<Vec<u8>>>);

    impl Write for Buf {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Buf {
        fn text(&self) -> String {
            String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
        }
    }

    fn sink() -> (TerminalSink, Buf) {
        let b = Buf::default();
        (TerminalSink::new(Box::new(b.clone()), false), b)
    }

    fn diag_event(d: Diagnostic) -> Event {
        Event {
            step: "s".into(),
            body: EventBody::Diagnostic {
                task: None,
                seq: 0,
                diagnostic: Box::new(d),
            },
        }
    }

    #[test]
    fn terminal_plain() {
        let (mut s, b) = sink();
        let d = Diagnostic::new(Code::error("DB0001"), "inst#1 is deleted")
            .at(Location::Object {
                obj: ObjRef::Inst(InstId::new(1)),
                at: None,
            })
            .at(Location::Object {
                obj: ObjRef::Inst(InstId::new(3)),
                at: Some(Point { x: 1, y: 2 }),
            });
        s.events(&[diag_event(d)]).unwrap();
        let t = b.text();
        assert!(t.contains("error[DB0001]: inst#1 is deleted\n"), "{t}");
        assert!(t.contains("  --> inst#1\n"), "{t}");
        assert!(t.contains("  --> inst#3 at (1, 2)\n"), "{t}");
        let (mut s, b) = sink();
        s.events(&[
            diag_event(
                Diagnostic::new(sc_api::diag::API0001, "w").with_severity(Severity::Warning),
            ),
            diag_event(Diagnostic::new(sc_api::diag::API0001, "n").with_severity(Severity::Note)),
        ])
        .unwrap();
        assert_eq!(b.text(), "warning[API0001]: w\nnote[API0001]: n\n");
    }

    #[test]
    fn terminal_colour_headers() {
        let b = Buf::default();
        let mut s = TerminalSink::new(Box::new(b.clone()), true);
        s.events(&[
            diag_event(Diagnostic::new(sc_api::diag::API0001, "e")),
            diag_event(
                Diagnostic::new(sc_api::diag::API0001, "w").with_severity(Severity::Warning),
            ),
            diag_event(Diagnostic::new(sc_api::diag::API0001, "n").with_severity(Severity::Note)),
            Event {
                step: "a".into(),
                body: EventBody::StepEnd {
                    status: StepStatus::Failed,
                    backends: BTreeMap::new(),
                },
            },
        ])
        .unwrap();
        let t = b.text();
        assert!(
            t.contains("\x1b[1;31merror\x1b[0m\x1b[1m[API0001]\x1b[0m: e\n"),
            "{t:?}"
        );
        assert!(t.contains("\x1b[1;33mwarning"), "{t:?}");
        assert!(t.contains("\x1b[1;36mnote"), "{t:?}");
        assert!(t.contains("\x1b[1;31mfailed"), "{t:?}");
    }

    #[test]
    fn terminal_step_lines() {
        let (mut s, b) = sink();
        let end = |status| Event {
            step: "a.b".into(),
            body: EventBody::StepEnd {
                status,
                backends: BTreeMap::new(),
            },
        };
        s.events(&[
            Event {
                step: "a.b".into(),
                body: EventBody::StepBegin {
                    command: "db.stats".into(),
                },
            },
            end(StepStatus::Ok),
            end(StepStatus::Failed),
            end(StepStatus::Disabled),
        ])
        .unwrap();
        s.finish().unwrap();
        assert_eq!(
            b.text(),
            "step a.b\nstep a.b: ok\nstep a.b: failed\nstep a.b: disabled\n"
        );
    }

    #[test]
    fn terminal_liberty_error() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("bad.lib");
        let src = "library (x) {\n  time_unit : \"1ns\";\n  cell (a) { area : ; }\n}\n";
        std::fs::write(&path, src).unwrap();
        let file = path.to_str().unwrap();
        let errs = sc_io::liberty::read(src.as_bytes(), file).unwrap_err();
        let (mut s, b) = sink();
        s.events(&[diag_event(errs[0].clone())]).unwrap();
        let out = b.text();
        assert!(out.contains("bad.lib:3:"), "{out}");
        assert!(out.contains("cell (a) { area : ; }"), "{out}");
        assert!(out.contains('^'), "{out}");
    }

    fn span(file: &str, start: u32, end: u32) -> Event {
        diag_event(
            Diagnostic::new(Code::error("LIB0001"), "bad").at(Location::Span {
                file: file.into(),
                start,
                end,
            }),
        )
    }

    #[test]
    fn terminal_fallbacks() {
        let t = tempfile::tempdir().unwrap();
        let bin = t.path().join("bad.lib");
        std::fs::write(&bin, b"ab\ncd\xff\n").unwrap();
        let bin = bin.to_str().unwrap();
        let (mut s, b) = sink();
        s.events(&[span(bin, 4, 5)]).unwrap();
        let out = b.text();
        assert!(out.contains(&format!("  --> {bin}:2:2\n")), "{out}");

        let text = t.path().join("ok.lib");
        std::fs::write(&text, "ab\ncd\n").unwrap();
        let text = text.to_str().unwrap();
        let (mut s, b) = sink();
        s.events(&[span(text, 4, 99)]).unwrap();
        let out = b.text();
        assert!(out.contains(&format!("  --> {text}:2:2\n")), "{out}");

        let missing = t.path().join("missing.lib");
        let missing = missing.to_str().unwrap();
        let (mut s, b) = sink();
        s.events(&[span(missing, 10, 14)]).unwrap();
        let out = b.text();
        assert!(
            out.contains(&format!("  --> {missing} bytes 10..14\n")),
            "{out}"
        );
    }

    #[test]
    fn terminal_bad_spans_use_fallback() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("u.lib");
        std::fs::write(&path, "ab\n\u{e9}cd\n").unwrap();
        let f = path.to_str().unwrap();
        // past the end
        let (mut s, b) = sink();
        s.events(&[span(f, 99, 100)]).unwrap();
        assert!(
            b.text().contains(&format!("  --> {f}:3:1\n")),
            "{}",
            b.text()
        );
        // inside the two-byte character that starts at byte 3
        let (mut s, b) = sink();
        s.events(&[span(f, 4, 5)]).unwrap();
        assert!(
            b.text().contains(&format!("  --> {f}:2:2\n")),
            "{}",
            b.text()
        );
    }

    #[test]
    fn terminal_point_span_is_marked() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("p.lib");
        std::fs::write(&path, "abc\ndef\n").unwrap();
        let f = path.to_str().unwrap();
        // ariadne draws a one-character span as `|`, not `^`
        for (start, header, line) in [
            (5, "2:2", " 2 | def"),
            (3, "1:3", " 1 | abc"),
            (7, "2:3", " 2 | def"),
        ] {
            let (mut s, b) = sink();
            s.events(&[span(f, start, start)]).unwrap();
            let out = b.text();
            assert!(out.contains(&format!(",-[ {f}:{header} ]")), "{out}");
            assert!(out.contains(line), "{out}");
            assert!(out.contains("`-- here"), "{out}");
            assert!(!out.contains("Error"), "{out}");
        }
    }

    #[test]
    fn source_is_read_once() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("a.lib");
        std::fs::write(&path, "abc\n").unwrap();
        let file = path.to_str().unwrap();
        let (mut s, b) = sink();
        s.events(&[span(file, 1, 2)]).unwrap();
        std::fs::remove_file(&path).unwrap();
        s.events(&[span(file, 1, 2)]).unwrap();
        assert!(!b.text().contains("bytes"), "{}", b.text());
    }
}
