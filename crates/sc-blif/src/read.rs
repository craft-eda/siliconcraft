//! The BLIF reader.
//!
//! The reader works line by line: it joins continuation lines, cuts comments and splits the
//! words. It allocates by the bytes of the input (a word, a row, a signal), never by a number
//! that the file states, and it never recurses. It stops at the first broken rule. A
//! construct that the table of [`crate::CONSTRUCTS`] marks as ignored is counted and said once
//! per construct at the end (`BLF0101`).

use std::collections::{BTreeMap, HashMap};

use sc_api::coverage::ignored_message;
use sc_api::diag::{Code, Diagnostic, Location};

use crate::codes::{
    BLF0001, BLF0002, BLF0003, BLF0004, BLF0005, BLF0006, BLF0007, BLF0008, BLF0009, BLF0010,
    BLF0014, BLF0015, BLF0101, BLF0102,
};
use crate::constructs::{IGNORED, KISS, UNSUPPORTED};
use crate::model::{Blif, Latch, LatchKind, Model, Node};

/// One logical line: the words after the comment is cut and continuations are joined.
struct Line<'a> {
    start: usize,
    end: usize,
    words: Vec<&'a str>,
}

/// What the reader is in the middle of.
enum Open {
    None,
    /// A `.names` whose rows are being read: the index of the node.
    Names(usize),
}

#[allow(
    clippy::struct_excessive_bools,
    reason = "the states of the line reader: after the first model, in a later one, in a block"
)]
struct Reader<'a> {
    file: &'a str,
    model: Model,
    names: HashMap<&'a str, u32>,
    /// Whether the first model has ended.
    done: bool,
    /// Whether a model has started (a command or `.model` was seen).
    started: bool,
    /// The models after the first have been seen.
    later_models: u32,
    /// A model after the first is open: its lines are skipped.
    in_later: bool,
    in_exdc: bool,
    in_kiss: bool,
    open: Open,
    ignored: BTreeMap<&'static str, u64>,
}

/// Reads a BLIF file. The first model is returned, as the reference says; the notes say what
/// was skipped.
///
/// # Errors
/// The first broken rule, as a diagnostic with a byte span: `BLF0001` to `BLF0015`.
pub fn read(data: &[u8], file: &str) -> Result<(Blif, Vec<Diagnostic>), Vec<Diagnostic>> {
    if u32::try_from(data.len()).is_err() {
        return Err(vec![
            Diagnostic::new(
                BLF0010,
                format!("the input has {} bytes, more than {}", data.len(), u32::MAX),
            )
            .at(Location::Span {
                file: file.to_owned(),
                start: 0,
                end: 0,
            }),
        ]);
    }
    let text = std::str::from_utf8(data).map_err(|e| {
        let at = u32::try_from(e.valid_up_to()).unwrap_or(0);
        vec![
            Diagnostic::new(
                BLF0001,
                format!("the input is not UTF-8 at byte {}", e.valid_up_to()),
            )
            .at(Location::Span {
                file: file.to_owned(),
                start: at,
                end: at,
            }),
        ]
    })?;
    let mut r = Reader {
        file,
        model: Model::default(),
        names: HashMap::new(),
        done: false,
        started: false,
        later_models: 0,
        in_later: false,
        in_exdc: false,
        in_kiss: false,
        open: Open::None,
        ignored: BTreeMap::new(),
    };
    r.run(text).map_err(|d| vec![d])?;
    check_drivers(&r).map_err(|d| vec![d])?;
    let mut notes = Vec::new();
    if r.later_models > 0 {
        notes.push(Diagnostic::new(
            BLF0102,
            format!(
                "{} after the first model skipped",
                sc_api::coverage::times(u64::from(r.later_models))
            ),
        ));
    }
    for (name, count) in &r.ignored {
        let ctx = IGNORED
            .iter()
            .find(|(n, _)| n == name)
            .map_or("model", |(_, c)| *c);
        notes.push(Diagnostic::new(
            BLF0101,
            ignored_message(name, ctx, *count, ""),
        ));
    }
    Ok((Blif { model: r.model }, notes))
}

/// A net has one driver: an input, a `.names` output or a latch output.
fn check_drivers(r: &Reader<'_>) -> Result<(), Diagnostic> {
    let m = &r.model;
    let mut seen = vec![false; m.signals.len()];
    let drivers = m
        .inputs
        .iter()
        .chain(m.clocks.iter())
        .copied()
        .chain(m.nodes.iter().map(|n| n.out))
        .chain(m.latches.iter().map(|l| l.output));
    for s in drivers {
        let slot = &mut seen[s as usize];
        if *slot {
            return Err(Diagnostic::new(
                BLF0007,
                format!(
                    "signal `{}` is driven more than once",
                    m.signals[s as usize]
                ),
            )
            .at(Location::Span {
                file: r.file.to_owned(),
                start: 0,
                end: 0,
            }));
        }
        *slot = true;
    }
    Ok(())
}

/// The logical lines of `text`, each with its byte range.
fn lines(text: &str) -> Result<Vec<Line<'_>>, usize> {
    let mut out = Vec::new();
    let mut pending: Option<(usize, Vec<&str>)> = None;
    let mut offset = 0usize;
    for raw in text.split_inclusive('\n') {
        let start = offset;
        offset += raw.len();
        let body = raw.trim_end_matches(['\n', '\r']);
        let content_end = start + body.len();
        let body = body.find('#').map_or(body, |i| &body[..i]);
        let trimmed = body.trim_end();
        let (content, cont) = match trimmed.strip_suffix('\\') {
            Some(c) => (c, true),
            None => (trimmed, false),
        };
        let (first, mut words) = pending.take().unwrap_or((start, Vec::new()));
        words.extend(content.split_ascii_whitespace());
        if cont {
            pending = Some((first, words));
        } else if !words.is_empty() {
            out.push(Line {
                start: first,
                end: content_end,
                words,
            });
        }
    }
    if let Some((first, _)) = pending {
        return Err(first);
    }
    Ok(out)
}

impl<'a> Reader<'a> {
    fn err(&self, code: Code, l: &Line<'_>, msg: impl Into<String>) -> Diagnostic {
        let clamp = |x: usize| u32::try_from(x).unwrap_or(u32::MAX);
        Diagnostic::new(code, msg).at(Location::Span {
            file: self.file.to_owned(),
            start: clamp(l.start),
            end: clamp(l.end),
        })
    }

    fn signal(&mut self, name: &'a str) -> u32 {
        if let Some(&s) = self.names.get(name) {
            return s;
        }
        let id = u32::try_from(self.model.signals.len()).unwrap_or(u32::MAX);
        self.model.signals.push(name.to_owned());
        self.names.insert(name, id);
        id
    }

    fn run(&mut self, text: &'a str) -> Result<(), Diagnostic> {
        let all = match lines(text) {
            Ok(l) => l,
            Err(first) => {
                let at = u32::try_from(first).unwrap_or(0);
                return Err(
                    Diagnostic::new(BLF0009, "the input ends in a line continuation").at(
                        Location::Span {
                            file: self.file.to_owned(),
                            start: at,
                            end: at,
                        },
                    ),
                );
            }
        };
        for l in &all {
            self.line(l)?;
        }
        Ok(())
    }

    fn skip(&mut self, name: &str) {
        if let Some((n, _)) = IGNORED.iter().find(|(n, _)| *n == name) {
            *self.ignored.entry(n).or_insert(0) += 1;
        }
    }

    fn line(&mut self, l: &Line<'a>) -> Result<(), Diagnostic> {
        let w0 = l.words[0];
        if !w0.starts_with('.') {
            return self.row(l);
        }
        // The command ends an open cover.
        self.open = Open::None;
        // After the first model, only `.model` is looked at: the rest is skipped with it.
        if self.done {
            if w0 == ".model" {
                self.later_models += 1;
                self.in_later = true;
                return Ok(());
            }
            if self.in_later {
                return Ok(());
            }
            if IGNORED.iter().any(|(n, _)| *n == w0) {
                self.skip(w0);
                return Ok(());
            }
            return Err(self.err(
                BLF0014,
                l,
                format!("`{w0}` comes after the `.end` of the model"),
            ));
        }
        if self.in_kiss {
            if w0 == ".end_kiss" {
                self.in_kiss = false;
                self.skip(".end_kiss");
            }
            return Ok(());
        }
        if self.in_exdc {
            match w0 {
                ".end" => {
                    self.in_exdc = false;
                    self.end();
                    return Ok(());
                }
                ".model" => {
                    self.in_exdc = false;
                }
                _ => return Ok(()),
            }
        }
        match w0 {
            ".model" => self.model_line(l),
            ".inputs" | ".outputs" | ".clock" => {
                self.started = true;
                for w in &l.words[1..] {
                    let s = self.signal(w);
                    match w0 {
                        ".inputs" => self.model.inputs.push(s),
                        ".outputs" => self.model.outputs.push(s),
                        _ => self.model.clocks.push(s),
                    }
                }
                Ok(())
            }
            ".end" => {
                self.end();
                Ok(())
            }
            ".names" => self.names_line(l),
            ".latch" => self.latch_line(l),
            ".exdc" => {
                self.skip(w0);
                self.in_exdc = true;
                Ok(())
            }
            ".start_kiss" => {
                self.skip(w0);
                self.in_kiss = true;
                Ok(())
            }
            _ => self.other(l, w0),
        }
    }

    fn other(&mut self, l: &Line<'a>, w0: &str) -> Result<(), Diagnostic> {
        if let Some((n, ctx)) = UNSUPPORTED.iter().find(|(n, _)| *n == w0) {
            return Err(self.err(
                BLF0002,
                l,
                format!("`{n}` ({ctx}) is not supported; only a flat combinational model is read"),
            ));
        }
        if IGNORED.iter().any(|(n, _)| *n == w0) {
            self.skip(w0);
            return Ok(());
        }
        if KISS.contains(&w0) {
            return Err(self.err(
                BLF0003,
                l,
                format!("`{w0}` is a command of a `.start_kiss` block and there is none open"),
            ));
        }
        Err(self.err(BLF0003, l, format!("unknown command `{w0}`")))
    }

    fn model_line(&mut self, l: &Line<'a>) -> Result<(), Diagnostic> {
        if self.started {
            // A second `.model` after content without `.end` starts the next model.
            self.done = true;
            self.later_models += 1;
            self.in_later = true;
            return Ok(());
        }
        if l.words.len() > 2 {
            return Err(self.err(BLF0004, l, "`.model` takes one name"));
        }
        self.started = true;
        l.words
            .get(1)
            .copied()
            .unwrap_or_default()
            .clone_into(&mut self.model.name);
        Ok(())
    }

    fn end(&mut self) {
        if self.started || !self.model.signals.is_empty() {
            self.done = true;
        }
    }

    fn names_line(&mut self, l: &Line<'a>) -> Result<(), Diagnostic> {
        self.started = true;
        if l.words.len() < 2 {
            return Err(self.err(BLF0004, l, "`.names` has no output"));
        }
        let (out, ins) = l.words[1..]
            .split_last()
            .map_or((None, &[][..]), |(o, i)| (Some(o), i));
        let out = self.signal(out.unwrap_or(&""));
        let ins: Vec<u32> = ins.iter().map(|w| self.signal(w)).collect();
        self.model.nodes.push(Node {
            ins,
            out,
            rows: 0,
            cover: Vec::new(),
            off_set: false,
        });
        self.open = Open::Names(self.model.nodes.len() - 1);
        Ok(())
    }

    #[allow(
        clippy::many_single_char_names,
        reason = "the plane, the output and the node index"
    )]
    fn row(&mut self, l: &Line<'a>) -> Result<(), Diagnostic> {
        if self.done && !self.in_later {
            return Err(self.err(
                BLF0014,
                l,
                "a cover row comes after the `.end` of the model",
            ));
        }
        if self.in_later || self.in_exdc || self.in_kiss {
            return Ok(());
        }
        let Open::Names(i) = self.open else {
            return Err(self.err(BLF0015, l, "a cover row comes outside a `.names`"));
        };
        let n = self.model.nodes[i].ins.len();
        let (plane, out) = match (n, l.words.as_slice()) {
            (0, [o]) => ("", *o),
            (_, [p, o]) if n > 0 => (*p, *o),
            _ => {
                return Err(self.err(
                    BLF0005,
                    l,
                    format!(
                        "a cover row has {} words; with {n} inputs it needs {}",
                        l.words.len(),
                        if n == 0 { 1 } else { 2 }
                    ),
                ));
            }
        };
        if plane.len() != n {
            return Err(self.err(
                BLF0005,
                l,
                format!(
                    "the input plane `{plane}` is {} wide, the `.names` has {n} inputs",
                    plane.len()
                ),
            ));
        }
        let off = match out {
            "1" => false,
            "0" => true,
            _ => {
                return Err(self.err(
                    BLF0005,
                    l,
                    format!("the output plane `{out}` is not 0 or 1"),
                ));
            }
        };
        let mut entries = Vec::with_capacity(n);
        for b in plane.bytes() {
            entries.push(match b {
                b'0' => 0u8,
                b'1' => 1,
                b'-' => 2,
                _ => {
                    return Err(self.err(
                        BLF0005,
                        l,
                        format!("the input plane `{plane}` has a character other than 0, 1 and -"),
                    ));
                }
            });
        }
        let node = &mut self.model.nodes[i];
        if node.rows > 0 && node.off_set != off {
            return Err(self.err(BLF0006, l, "the cover has rows of output 1 and of output 0"));
        }
        node.off_set = off;
        node.rows += 1;
        node.cover.extend(entries);
        Ok(())
    }

    fn latch_line(&mut self, l: &Line<'a>) -> Result<(), Diagnostic> {
        self.started = true;
        let w = &l.words[1..];
        // `.latch <input> <output> [<type> <control>] [<init-val>]`
        let (kind, control, init) = match w.len() {
            2 => (Some(LatchKind::Unspecified), None, None),
            3 => (Some(LatchKind::Unspecified), None, Some(w[2])),
            4 => (parse_kind(w[2]), Some(w[3]), None),
            5 => (parse_kind(w[2]), Some(w[3]), Some(w[4])),
            _ => {
                return Err(self.err(
                    BLF0008,
                    l,
                    format!(
                        "`.latch` has {} words after the command, it takes 2 to 5",
                        w.len()
                    ),
                ));
            }
        };
        let kind = kind.ok_or_else(|| {
            self.err(
                BLF0008,
                l,
                format!("`{}` is not a latch type (fe, re, ah, al, as)", w[2]),
            )
        })?;
        let init = match init {
            Some("0") => 0,
            Some("1") => 1,
            Some("2") => 2,
            None | Some("3") => 3,
            Some(o) => {
                return Err(self.err(
                    BLF0008,
                    l,
                    format!("`{o}` is not an initial value (0, 1, 2, 3)"),
                ));
            }
        };
        let input = self.signal(w[0]);
        let output = self.signal(w[1]);
        let control = control.filter(|c| *c != "NIL").map(|c| self.signal(c));
        self.model.latches.push(Latch {
            input,
            output,
            kind,
            control,
            init,
        });
        Ok(())
    }
}

fn parse_kind(w: &str) -> Option<LatchKind> {
    Some(match w {
        "fe" => LatchKind::FallingEdge,
        "re" => LatchKind::RisingEdge,
        "ah" => LatchKind::ActiveHigh,
        "al" => LatchKind::ActiveLow,
        "as" => LatchKind::Asynchronous,
        _ => return None,
    })
}
