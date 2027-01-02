//! The value changes of a VCD: the scan of a byte range of the body.
//!
//! The scan is a state machine over the words of the range. It is the only place that knows the
//! grammar of the body: a word that starts with `#` is a time stamp, a word that starts with
//! `b`, `B`, `r`, `R`, `s` or `S` is a value and the next word is its identifier code (whatever
//! that word looks like, so a code such as `#3` is no time stamp), a word that starts with
//! `0`, `1`, `x`, `X`, `z` or `Z` is a scalar value followed by its code in the same word.
//!
//! The scan keeps the current time, the state of the command it is in, the errors (at most
//! `MAX_ERRORS`) and a few counts. It never allocates by a number of the file: the scratch
//! vector for the bits of a value has the size of the variable, which the header limits.

use craft_api::diag::Diagnostic;

use super::Source;
use super::header::{MAX_ERRORS, Sig};
use super::ids::IdTable;
use super::lex::{LexError, WINDOW, Windows, Words};
use crate::codes::{
    WAV0101, WAV0132, WAV0133, WAV0134, WAV0135, WAV0136, WAV0137, WAV0140, WAV0141,
};
use crate::stream::Flow;
use crate::wave::VarKind;

/// How many undeclared codes a message names.
const NAMES: usize = 3;

/// What the scan hands its caller.
pub(crate) trait Sink {
    /// A time stamp was read. `Stop` ends the scan.
    fn time(&mut self, t: u64) -> Flow;
    /// A bit vector signal changed at the current time. `states` is one byte per bit, least
    /// significant bit first: 0, 1, 2 for X, 3 for Z. `Stop` ends the scan.
    fn change(&mut self, sig: u32, states: &[u8]) -> Flow;
    /// The dump went off (`$dumpoff`, `off` true) or on (`$dumpon`) at time `t`. The values of
    /// a `$dumpoff` command are not delivered: they are unobserved time, not X. `Stop` ends
    /// the scan.
    fn dump(&mut self, off: bool, t: u64) -> Flow;
}

/// What a scan found, besides what the sink took.
#[derive(Debug, Default)]
#[allow(clippy::struct_excessive_bools, reason = "the flags of one scan")]
pub(crate) struct ScanInfo {
    /// The first time stamp and the byte offset of its word.
    pub first_stamp: Option<(u64, u64)>,
    /// The highest time stamp (equal to the last one while the file is in order).
    pub max_stamp: Option<u64>,
    /// The errors, in file order, at most `MAX_ERRORS`.
    pub errors: Vec<Diagnostic>,
    /// More errors than listed.
    pub more_errors: bool,
    /// The sink stopped the scan.
    pub stopped: bool,
    /// The scan ended in no command and with no value waiting for its code.
    pub idle_end: bool,
    /// The range ended after a value word that has no code (only meaningful for the last range).
    pub cut_value: bool,
    /// Value changes with a code that no `$var` declares, and the first codes.
    pub undeclared: u64,
    pub undeclared_first: Vec<String>,
    /// `$dumpoff` (true) and `$dumpon` (false) commands with their times.
    pub dumps: Vec<(bool, u64)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Normal,
    /// In `$dumpvars`, `$dumpall`, `$dumpon` or `$dumpoff`: values until `$end`.
    Dump(&'static str),
    /// In a command whose words are skipped until `$end`.
    Skip(&'static str),
}

struct Scan<'a, S: Sink> {
    path: String,
    ids: &'a IdTable,
    sigs: &'a [Sig],
    sink: &'a mut S,
    mode: Mode,
    time: Option<u64>,
    info: ScanInfo,
    /// A value word waiting for its code at the end of a window: its kind byte and text.
    carry_kind: u8,
    carry: Vec<u8>,
    carry_at: u64,
    /// Words to skip (the three fields after a port value `p`).
    skip: u8,
    scratch: Vec<u8>,
    halted: bool,
}

#[inline]
fn state(c: u8) -> Option<u8> {
    match c {
        b'0' => Some(0),
        b'1' => Some(1),
        b'x' | b'X' => Some(2),
        b'z' | b'Z' => Some(3),
        _ => None,
    }
}

fn shown(w: &[u8]) -> String {
    String::from_utf8_lossy(&w[..w.len().min(32)]).into_owned()
}

impl<S: Sink> Scan<'_, S> {
    fn error(&mut self, d: Diagnostic) {
        if self.info.errors.len() >= MAX_ERRORS {
            self.info.more_errors = true;
            self.halted = true;
        } else {
            self.info.errors.push(d);
        }
    }

    #[allow(
        clippy::needless_pass_by_value,
        reason = "the call sites build the message"
    )]
    fn err(&mut self, code: craft_api::diag::Code, at: u64, what: String) {
        let d = Diagnostic::new(code, format!("{what} in {} at byte {at}", self.path));
        self.error(d);
    }

    fn undeclared(&mut self, id: &[u8]) {
        self.info.undeclared += 1;
        let first = &mut self.info.undeclared_first;
        if first.len() < NAMES {
            let s = String::from_utf8_lossy(id).into_owned();
            if !first.contains(&s) {
                first.push(s);
            }
        }
    }

    fn stamp(&mut self, at: u64, w: &[u8]) {
        let digits = &w[1..];
        let mut t: Option<u64> = (!digits.is_empty()).then_some(0);
        for &c in digits {
            t = match t {
                Some(v) if c.is_ascii_digit() => v
                    .checked_mul(10)
                    .and_then(|v| v.checked_add(u64::from(c - b'0'))),
                _ => None,
            };
        }
        let Some(t) = t else {
            self.err(
                WAV0134,
                at,
                format!("`{}` is no unsigned decimal time stamp", shown(w)),
            );
            return;
        };
        if let Some(m) = self.info.max_stamp
            && t < m
        {
            self.err(WAV0137, at, format!("time stamp #{t} comes after #{m}"));
            return;
        }
        if self.info.first_stamp.is_none() {
            self.info.first_stamp = Some((t, at));
        }
        self.info.max_stamp = Some(t);
        self.time = Some(t);
        if matches!(self.sink.time(t), Flow::Stop) {
            self.info.stopped = true;
            self.halted = true;
        }
    }

    fn deliver(&mut self, sig: u32) {
        // The X values that `$dumpoff` writes say that dumping stopped, not that the
        // variables are X.
        if self.mode == Mode::Dump("$dumpoff") {
            return;
        }
        if matches!(self.sink.change(sig, &self.scratch), Flow::Stop) {
            self.info.stopped = true;
            self.halted = true;
        }
    }

    /// A scalar word: the value and the code.
    fn scalar(&mut self, at: u64, w: &[u8]) {
        let Some(s) = state(w[0]) else {
            self.err(WAV0135, at, format!("`{}` is no value change", shown(w)));
            return;
        };
        let id = &w[1..];
        if id.is_empty() {
            self.err(
                WAV0135,
                at,
                format!("the value `{}` has no identifier code", shown(w)),
            );
            return;
        }
        let Some(sig) = self.ids.get(id) else {
            self.undeclared(id);
            return;
        };
        let Sig { kind, size } = self.sigs[sig as usize];
        if kind != VarKind::Bits {
            return;
        }
        self.scratch.clear();
        if size == 1 {
            self.scratch.push(s);
        } else {
            // A one bit value for a vector is extended on the left (clause 18).
            let pad = if s >= 2 { s } else { 0 };
            self.scratch.resize(size as usize, pad);
            self.scratch[0] = s;
        }
        self.deliver(sig);
    }

    /// A vector, real or string value `kind` with text `val` and its code `id`.
    fn valued(&mut self, at: u64, kind: u8, val: &[u8], id: &[u8]) {
        let Some(sig) = self.ids.get(id) else {
            self.undeclared(id);
            return;
        };
        let Sig { kind: k, size } = self.sigs[sig as usize];
        match kind {
            b'b' | b'B' => {
                if k != VarKind::Bits {
                    self.err(
                        WAV0135,
                        at,
                        format!(
                            "the bit vector value `{}` is for a variable that is not one",
                            shown(val)
                        ),
                    );
                    return;
                }
                let digits = &val[1..];
                let width = size as usize;
                if digits.is_empty() {
                    self.err(WAV0135, at, "a vector value without digits".to_owned());
                    return;
                }
                if digits.len() > width {
                    self.err(
                        WAV0136,
                        at,
                        format!(
                            "the value has {} digits, the variable {width} bits",
                            digits.len()
                        ),
                    );
                    return;
                }
                let pad = match digits[0] {
                    b'x' | b'X' => 2,
                    b'z' | b'Z' => 3,
                    _ => 0,
                };
                self.scratch.clear();
                self.scratch.resize(width, pad);
                for (i, &c) in digits.iter().rev().enumerate() {
                    let Some(s) = state(c) else {
                        self.err(
                            WAV0135,
                            at,
                            format!(
                                "`{}` has a digit that is not 0, 1, x, X, z or Z",
                                shown(val)
                            ),
                        );
                        return;
                    };
                    self.scratch[i] = s;
                }
                self.deliver(sig);
            }
            _ => {
                // Real and string values: the variable must be of that kind; they are not
                // counted (the header notes them).
                let want = if matches!(kind, b'r' | b'R') {
                    VarKind::Real
                } else {
                    VarKind::Text
                };
                if k != want {
                    self.err(
                        WAV0135,
                        at,
                        format!(
                            "the value `{}` is for a variable of another kind",
                            shown(val)
                        ),
                    );
                }
            }
        }
    }

    fn dump_event(&mut self, off: bool, t: u64) {
        if matches!(self.sink.dump(off, t), Flow::Stop) {
            self.info.stopped = true;
            self.halted = true;
        }
    }

    fn command(&mut self, at: u64, w: &[u8]) {
        let t = self.time.unwrap_or(0);
        match w {
            b"$end" => {
                if matches!(self.mode, Mode::Normal) {
                    self.err(WAV0132, at, "`$end` without a command".to_owned());
                }
                self.mode = Mode::Normal;
            }
            b"$comment" => self.mode = Mode::Skip("$comment"),
            b"$dumpvars" => self.mode = Mode::Dump("$dumpvars"),
            b"$dumpall" => self.mode = Mode::Dump("$dumpall"),
            b"$dumpon" => {
                self.info.dumps.push((false, t));
                self.mode = Mode::Dump("$dumpon");
                self.dump_event(false, t);
            }
            b"$dumpoff" => {
                self.info.dumps.push((true, t));
                self.mode = Mode::Dump("$dumpoff");
                self.dump_event(true, t);
            }
            b"$var" | b"$scope" | b"$upscope" | b"$timescale" | b"$date" | b"$version"
            | b"$enddefinitions" => {
                self.err(
                    WAV0132,
                    at,
                    format!("the declaration `{}` after `$enddefinitions`", shown(w)),
                );
                self.mode = Mode::Skip("a declaration");
            }
            _ if w.starts_with(b"$dumpports") || w == b"$vcdclose" => {
                self.err(
                    WAV0140,
                    at,
                    format!("the extended VCD command `{}`", shown(w)),
                );
                self.mode = Mode::Skip("an extended command");
            }
            _ => self.err(
                WAV0132,
                at,
                format!("`{}` is no command of clause 18", shown(w)),
            ),
        }
    }

    fn window(&mut self, base: u64, win: &[u8]) {
        let mut words = Words::new(win);
        if self.carry_kind != 0 {
            let Some((rel, id)) = words.next() else {
                return;
            };
            let kind = self.carry_kind;
            self.carry_kind = 0;
            let val = std::mem::take(&mut self.carry);
            let at = self.carry_at;
            let _ = rel;
            self.valued(at, kind, &val, id);
            self.carry = val;
            self.carry.clear();
        }
        while let Some((rel, w)) = words.next() {
            if self.halted {
                return;
            }
            let at = base + rel as u64;
            if self.skip > 0 {
                self.skip -= 1;
                continue;
            }
            if let Mode::Skip(_) = self.mode {
                if w == b"$end" {
                    self.mode = Mode::Normal;
                }
                continue;
            }
            match w[0] {
                b'#' => self.stamp(at, w),
                b'0' | b'1' | b'x' | b'X' | b'z' | b'Z' => self.scalar(at, w),
                b'b' | b'B' | b'r' | b'R' | b's' | b'S' => {
                    if let Some((_, id)) = words.next() {
                        self.valued(at, w[0], w, id);
                    } else {
                        self.carry_kind = w[0];
                        self.carry.clear();
                        self.carry.extend_from_slice(w);
                        self.carry_at = at;
                    }
                }
                b'$' => self.command(at, w),
                b'p' | b'P' => {
                    self.err(
                        WAV0140,
                        at,
                        format!("the port value `{}` of extended VCD", shown(w)),
                    );
                    self.skip = 3;
                }
                _ => self.err(WAV0135, at, format!("`{}` is no value change", shown(w))),
            }
        }
    }
}

/// Scans the bytes `[start, end)` of `src`, which must begin at a word and end after white
/// space (or at the end of the file). `last` says that the range ends at the end of the file,
/// so a command that is still open is an error.
///
/// # Errors
///
/// `WAV0101` when the file cannot be read. Faults of the content are in the `errors` of the
/// result.
pub(crate) fn scan<S: Sink>(
    src: &Source,
    ids: &IdTable,
    sigs: &[Sig],
    start: u64,
    end: u64,
    last: bool,
    sink: &mut S,
) -> Result<ScanInfo, Diagnostic> {
    let path = src.name();
    let io = |e: std::io::Error| Diagnostic::new(WAV0101, format!("cannot read {path}: {e}"));
    let reader = src.open_at(start).map_err(io)?;
    let mut windows = Windows::new(reader, start, end.saturating_sub(start));
    let mut s = Scan {
        path: path.clone(),
        ids,
        sigs,
        sink,
        mode: Mode::Normal,
        time: None,
        info: ScanInfo::default(),
        carry_kind: 0,
        carry: Vec::new(),
        carry_at: 0,
        skip: 0,
        scratch: Vec::new(),
        halted: false,
    };
    while !s.halted {
        match windows.next_window() {
            Ok(Some((base, win))) => s.window(base, win),
            Ok(None) => break,
            Err(LexError::Io(e)) => return Err(io(e)),
            Err(LexError::WordTooLong(at)) => {
                s.err(
                    WAV0141,
                    at,
                    format!("a word is longer than the read window of {WINDOW} bytes"),
                );
                s.halted = true;
            }
        }
    }
    s.info.idle_end = s.mode == Mode::Normal && s.carry_kind == 0 && s.skip == 0;
    if last && !s.halted {
        s.info.cut_value = s.carry_kind != 0;
        if let Mode::Dump(n) | Mode::Skip(n) = s.mode {
            let msg = format!("{path} ends before the `$end` of `{n}`");
            s.error(Diagnostic::new(WAV0133, msg));
        }
    }
    Ok(s.info)
}
