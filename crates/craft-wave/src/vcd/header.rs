//! The declarations of a VCD: everything before `$enddefinitions $end`.
//!
//! One pass over the words of the header builds the scopes, the variables, the table of
//! identifier codes and the time scale. Errors that leave the header readable are collected, at
//! most [`MAX_ERRORS`]; the result is an error when there is one.

use craft_api::diag::Diagnostic;

use super::Source;
use super::ids::{Full, IdTable};
use super::lex::{LexError, Windows, Words};
use crate::codes::{
    WAV0101, WAV0106, WAV0107, WAV0126, WAV0127, WAV0128, WAV0129, WAV0130, WAV0131, WAV0132,
    WAV0133, WAV0140, WAV0141, WAV0143, WAV0144,
};
use crate::wave::{ROOT, ScopeInfo, Timescale, Var, VarKind};

/// The most errors of a file that are listed.
pub(crate) const MAX_ERRORS: usize = 16;
/// The deepest nesting of scopes.
pub(crate) const MAX_SCOPE_DEPTH: usize = 256;
/// The widest variable in bits.
pub(crate) const MAX_VAR_WIDTH: u64 = 1 << 20;
/// The most bits of all signals of a file.
pub(crate) const MAX_TOTAL_BITS: u64 = 1 << 28;
/// How many names a message lists.
const NAMES: usize = 3;
/// The fields of a command that are kept; more are an error for the commands that have a
/// fixed number of fields.
const MAX_FIELDS: usize = 8;

/// A signal: what an identifier code holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Sig {
    pub kind: VarKind,
    /// The size of the declaration in bits (for every kind).
    pub size: u32,
}

/// What the header gives.
pub(crate) struct Parsed {
    pub scopes: Vec<ScopeInfo>,
    pub vars: Vec<Var>,
    pub ids: IdTable,
    pub sigs: Vec<Sig>,
    pub timescale: Option<Timescale>,
    /// The offset of the first byte after `$enddefinitions $end`.
    pub body_offset: u64,
    /// Time scale and type word notes.
    pub notes: Vec<Diagnostic>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Cmd {
    /// A command whose fields are skipped (`$comment`, `$date`, `$version`, an unknown or
    /// misplaced command that was reported).
    Skip(&'static str),
    Timescale,
    Scope,
    Var,
    Upscope,
    End,
}

impl Cmd {
    fn name(self) -> &'static str {
        match self {
            Cmd::Skip(n) => n,
            Cmd::Timescale => "$timescale",
            Cmd::Scope => "$scope",
            Cmd::Var => "$var",
            Cmd::Upscope => "$upscope",
            Cmd::End => "$enddefinitions",
        }
    }
}

/// The type words of IEEE Std 1364-2005 that make a bit vector.
const BIT_TYPES: &[&str] = &[
    "integer",
    "parameter",
    "reg",
    "supply0",
    "supply1",
    "time",
    "tri",
    "triand",
    "trior",
    "trireg",
    "tri0",
    "tri1",
    "wand",
    "wire",
    "wor",
];
/// The scope types of IEEE Std 1364-2005.
const SCOPE_TYPES: &[&str] = &["begin", "fork", "function", "module", "task"];
/// Variable types of `SystemVerilog` dumps that make a bit vector.
const LATER_BIT_TYPES: &[&str] = &["logic", "bit", "int", "shortint", "longint", "byte", "enum"];
/// Scope types of `SystemVerilog` dumps.
const LATER_SCOPE_TYPES: &[&str] = &[
    "struct",
    "union",
    "class",
    "interface",
    "package",
    "program",
];

/// The kind of a variable type word and whether the word is from a later standard.
fn var_kind(word: &str) -> Option<(VarKind, bool)> {
    if BIT_TYPES.contains(&word) {
        Some((VarKind::Bits, false))
    } else if word == "real" || word == "realtime" {
        Some((VarKind::Real, false))
    } else if word == "event" {
        Some((VarKind::Event, false))
    } else if LATER_BIT_TYPES.contains(&word) {
        Some((VarKind::Bits, true))
    } else if word == "shortreal" {
        Some((VarKind::Real, true))
    } else if word == "string" {
        Some((VarKind::Text, true))
    } else {
        None
    }
}

struct Reader<'a> {
    path: &'a str,
    scopes: Vec<ScopeInfo>,
    vars: Vec<Var>,
    ids: IdTable,
    sigs: Vec<Sig>,
    stack: Vec<u32>,
    timescale: Option<Timescale>,
    timescales: u64,
    /// The bits of all signals declared so far.
    total_bits: u64,
    notes: Vec<Diagnostic>,
    errors: Vec<Diagnostic>,
    /// Type words of later standards: how many and the first words.
    later: u64,
    later_words: Vec<String>,
    cmd: Option<Cmd>,
    cmd_at: u64,
    args: Vec<Vec<u8>>,
    /// More fields than `MAX_FIELDS` in the command.
    overflow: bool,
    halted: bool,
    body_offset: Option<u64>,
}

impl Reader<'_> {
    fn error(&mut self, d: Diagnostic) {
        if self.errors.len() >= MAX_ERRORS {
            self.halted = true;
        } else {
            self.errors.push(d);
        }
    }

    fn start(&mut self, at: u64, word: &[u8]) {
        let (cmd, known) = match word {
            b"$comment" => (Cmd::Skip("$comment"), true),
            b"$date" => (Cmd::Skip("$date"), true),
            b"$version" => (Cmd::Skip("$version"), true),
            b"$timescale" => (Cmd::Timescale, true),
            b"$scope" => (Cmd::Scope, true),
            b"$var" => (Cmd::Var, true),
            b"$upscope" => (Cmd::Upscope, true),
            b"$enddefinitions" => (Cmd::End, true),
            _ => (Cmd::Skip("a command"), false),
        };
        if !known {
            let w = String::from_utf8_lossy(word);
            let why = match word {
                b"$end" => "`$end` without a command".to_owned(),
                b"$dumpvars" | b"$dumpoff" | b"$dumpon" | b"$dumpall" => {
                    format!("the simulation command `{w}` before `$enddefinitions`")
                }
                _ if word.starts_with(b"$dumpports") || word == b"$vcdclose" => {
                    self.error(Diagnostic::new(
                        WAV0140,
                        format!("extended VCD command `{w}` at byte {at}"),
                    ));
                    self.cmd = Some(cmd);
                    self.cmd_at = at;
                    self.args.clear();
                    return;
                }
                _ => format!("`{w}` is no command of clause 18"),
            };
            self.error(Diagnostic::new(
                WAV0132,
                format!("{why} in {} at byte {at}", self.path),
            ));
            if word == b"$end" {
                return;
            }
        }
        self.cmd = Some(cmd);
        self.cmd_at = at;
        self.args.clear();
        self.overflow = false;
    }

    fn field(&mut self, word: &[u8]) {
        if matches!(self.cmd, Some(Cmd::Skip(_))) {
            return;
        }
        if self.args.len() < MAX_FIELDS {
            self.args.push(word.to_vec());
        } else {
            self.overflow = true;
        }
    }

    fn word(&mut self, at: u64, word: &[u8]) {
        match self.cmd {
            None => {
                if word.first() == Some(&b'$') {
                    self.start(at, word);
                } else {
                    self.error(Diagnostic::new(
                        WAV0132,
                        format!(
                            "`{}` is text outside a command in the header of {} at byte {at}",
                            String::from_utf8_lossy(&word[..word.len().min(32)]),
                            self.path
                        ),
                    ));
                }
            }
            Some(cmd) => {
                if word == b"$end" {
                    self.finish(cmd, at + word.len() as u64);
                } else {
                    self.field(word);
                }
            }
        }
    }

    fn finish(&mut self, cmd: Cmd, after: u64) {
        let at = self.cmd_at;
        self.cmd = None;
        match cmd {
            Cmd::Timescale => self.timescale_command(at),
            Cmd::Scope => self.scope_command(at),
            Cmd::Var => self.var_command(at),
            Cmd::Upscope => {
                if self.stack.pop().is_none() {
                    self.error(Diagnostic::new(
                        WAV0128,
                        format!("`$upscope` at byte {at} of {} has no open scope", self.path),
                    ));
                }
            }
            Cmd::End => self.body_offset = Some(after),
            Cmd::Skip(_) => {}
        }
        self.args.clear();
    }

    fn timescale_command(&mut self, at: u64) {
        self.timescales += 1;
        if self.timescales > 1 {
            return;
        }
        let args: Vec<String> = self
            .args
            .iter()
            .map(|a| String::from_utf8_lossy(a).into_owned())
            .collect();
        // `1 ns` or `1ns`.
        let (number, unit) = match args.as_slice() {
            [one] => {
                let d = one.bytes().take_while(u8::is_ascii_digit).count();
                (one[..d].to_owned(), one[d..].to_owned())
            }
            [n, u] => (n.clone(), u.clone()),
            _ => (String::new(), String::new()),
        };
        let factor = match number.as_str() {
            "1" => Some(1u32),
            "10" => Some(10),
            "100" => Some(100),
            _ => None,
        };
        if factor.is_none() {
            self.notes.push(Diagnostic::new(
                WAV0130,
                format!(
                    "the timescale at byte {at} of {} is `{}`, times stay in ticks of the file",
                    self.path,
                    args.join(" ")
                ),
            ));
        }
        let exponent = match unit.as_str() {
            "s" => Some(0i8),
            "ms" => Some(-3),
            "us" => Some(-6),
            "ns" => Some(-9),
            "ps" => Some(-12),
            "fs" => Some(-15),
            _ => None,
        };
        if exponent.is_none() && factor.is_some() {
            self.notes.push(Diagnostic::new(
                WAV0107,
                format!(
                    "the timescale unit `{unit}` at byte {at} of {} is not known, times stay in ticks of the file",
                    self.path
                ),
            ));
        }
        if let (Some(factor), Some(exponent)) = (factor, exponent) {
            self.timescale = Some(Timescale { factor, exponent });
        }
    }

    fn later_word(&mut self, word: &str) {
        self.later += 1;
        if self.later_words.len() < NAMES && !self.later_words.iter().any(|w| w == word) {
            self.later_words.push(word.to_owned());
        }
    }

    fn scope_command(&mut self, at: u64) {
        let bad = |this: &mut Self, why: String| {
            this.error(Diagnostic::new(
                WAV0128,
                format!("`$scope` at byte {at} of {} {why}", this.path),
            ));
        };
        if self.args.len() != 2 || self.overflow {
            bad(
                self,
                format!("has {} fields, it needs a type and a name", self.args.len()),
            );
            return;
        }
        let ty = String::from_utf8_lossy(&self.args[0]).into_owned();
        if !SCOPE_TYPES.contains(&ty.as_str()) {
            if LATER_SCOPE_TYPES.contains(&ty.as_str()) {
                self.later_word(&ty);
            } else {
                bad(self, format!("has the type `{ty}`, which is not known"));
                return;
            }
        }
        if self.stack.len() >= MAX_SCOPE_DEPTH {
            self.error(Diagnostic::new(
                WAV0141,
                format!(
                    "scopes nest deeper than {MAX_SCOPE_DEPTH} at byte {at} of {}",
                    self.path
                ),
            ));
            self.halted = true;
            return;
        }
        let Ok(name) = String::from_utf8(self.args[1].clone()) else {
            bad(
                self,
                "has a name that is not UTF-8 text, which is not read as another name".to_owned(),
            );
            return;
        };
        let parent = self.stack.last().copied().unwrap_or(ROOT);
        let Ok(idx) = u32::try_from(self.scopes.len()) else {
            self.error(Diagnostic::new(
                WAV0141,
                format!("more than 2^32 scopes in {}", self.path),
            ));
            self.halted = true;
            return;
        };
        self.scopes.push(ScopeInfo { name, parent });
        self.stack.push(idx);
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one command with its checks, in file order"
    )]
    fn var_command(&mut self, at: u64) {
        let path = self.path.to_owned();
        let bad = |this: &mut Self, why: String| {
            this.error(Diagnostic::new(
                WAV0126,
                format!("`$var` at byte {at} of {path} {why}"),
            ));
        };
        let n = self.args.len();
        if self.overflow || !(4..=5).contains(&n) {
            bad(
                self,
                format!(
                    "has {n} fields, it needs type, size, code and name, and an optional index"
                ),
            );
            return;
        }
        let ty = String::from_utf8_lossy(&self.args[0]).into_owned();
        if ty == "port" {
            self.error(Diagnostic::new(
                WAV0140,
                format!("extended VCD variable `$var port` at byte {at} of {path}"),
            ));
            return;
        }
        let Some((kind, later)) = var_kind(&ty) else {
            self.error(Diagnostic::new(
                WAV0127,
                format!("`$var` at byte {at} of {path} has the type `{ty}`, which is not known"),
            ));
            return;
        };
        if later {
            self.later_word(&ty);
        }
        let size_text = String::from_utf8_lossy(&self.args[1]).into_owned();
        let size: u64 = if !size_text.is_empty() && size_text.bytes().all(|b| b.is_ascii_digit()) {
            // More than 20 digits overflow `u64`: they are over the limit too.
            size_text.parse().unwrap_or(u64::MAX)
        } else {
            bad(
                self,
                format!("has the size `{size_text}`, which is not a decimal number"),
            );
            return;
        };
        if size == 0 {
            bad(self, "has the size 0, it needs 1 or more".to_owned());
            return;
        }
        if size > MAX_VAR_WIDTH {
            self.error(Diagnostic::new(
                WAV0141,
                format!(
                    "`$var` at byte {at} of {path} has the size {size_text}, the limit is {MAX_VAR_WIDTH} bits"
                ),
            ));
            return;
        }
        let size = u32::try_from(size).unwrap_or(u32::MAX);
        let id = self.args[2].clone();
        if id.iter().any(|b| !(b'!'..=b'~').contains(b)) {
            bad(
                self,
                "has an identifier code with a character outside `!` to `~`".to_owned(),
            );
            return;
        }
        let Ok(name) = String::from_utf8(self.args[3].clone()) else {
            bad(
                self,
                "has a name that is not UTF-8 text, which is not read as another name".to_owned(),
            );
            return;
        };
        let mut range = None;
        if n == 5 {
            let idx = String::from_utf8_lossy(&self.args[4]).into_owned();
            let Some(r) = parse_index(&idx) else {
                bad(
                    self,
                    format!("has the index `{idx}`, which is no `[i]` or `[msb:lsb]`"),
                );
                return;
            };
            range = Some(r);
        }
        // An index joined to the name (`cnt[3:0]`) is split off like the index field and like
        // the name of an FST.
        let name = if n == 4 && kind == VarKind::Bits {
            match crate::names::split_index(&name, size) {
                (base, Some(r)) => {
                    range = Some(r);
                    base.to_owned()
                }
                _ => name,
            }
        } else {
            name
        };
        let sig = Sig { kind, size };
        let (sref, new) = match self.ids.insert(&id) {
            Ok(r) => r,
            Err(f) => {
                self.error(Diagnostic::new(
                    WAV0141,
                    format!(
                        "more than {} of identifier codes in {} at byte {at}",
                        if f == Full::Signals {
                            "2^32 - 1 signals"
                        } else {
                            "4 GiB"
                        },
                        path
                    ),
                ));
                self.halted = true;
                return;
            }
        };
        // Every variable counts, an alias too: a read gives its bits for each of them.
        self.total_bits += u64::from(size);
        if self.total_bits > MAX_TOTAL_BITS {
            self.error(Diagnostic::new(
                WAV0141,
                format!(
                    "the variables of {path} have more than {MAX_TOTAL_BITS} bits in all, aliases included (at byte {at})"
                ),
            ));
            self.halted = true;
            return;
        }
        if new {
            self.sigs.push(sig);
        } else if self.sigs[sref as usize] != sig {
            let other = self.sigs[sref as usize];
            self.error(Diagnostic::new(
                WAV0143,
                format!(
                    "code `{}` at byte {at} of {path} is declared with size {} ({:?}) and with size {} ({:?})",
                    String::from_utf8_lossy(&id),
                    other.size,
                    other.kind,
                    sig.size,
                    sig.kind
                ),
            ));
            return;
        }
        let width = if kind == VarKind::Bits { size } else { 0 };
        let range = range.filter(|&(msb, lsb)| {
            u64::from(size) == msb.abs_diff(lsb).saturating_add(1) && kind == VarKind::Bits
        });
        self.vars.push(Var {
            scope: self.stack.last().copied().unwrap_or(ROOT),
            name,
            width,
            range,
            kind,
            sref,
        });
    }
}

/// `[i]` or `[msb:lsb]`.
fn parse_index(s: &str) -> Option<(i64, i64)> {
    let inner = s.strip_prefix('[')?.strip_suffix(']')?;
    if let Some((a, b)) = inner.split_once(':') {
        Some((a.parse().ok()?, b.parse().ok()?))
    } else {
        let a: i64 = inner.parse().ok()?;
        Some((a, a))
    }
}

/// Reads the header of the VCD in `src`.
///
/// # Errors
///
/// The first error of the header with the others related to it.
#[allow(
    clippy::too_many_lines,
    reason = "one pass over the header and its notes"
)]
pub(crate) fn parse(src: &Source) -> Result<Parsed, Diagnostic> {
    let path = src.name();
    let len = src
        .len()
        .map_err(|e| Diagnostic::new(WAV0101, format!("cannot read {path}: {e}")))?;
    let reader = src
        .open_at(0)
        .map_err(|e| Diagnostic::new(WAV0101, format!("cannot read {path}: {e}")))?;
    let mut windows = Windows::new(reader, 0, len);
    let mut r = Reader {
        path: &path,
        scopes: Vec::new(),
        vars: Vec::new(),
        ids: IdTable::default(),
        sigs: Vec::new(),
        stack: Vec::new(),
        timescale: None,
        timescales: 0,
        total_bits: 0,
        notes: Vec::new(),
        errors: Vec::new(),
        later: 0,
        later_words: Vec::new(),
        cmd: None,
        cmd_at: 0,
        args: Vec::new(),
        overflow: false,
        halted: false,
        body_offset: None,
    };
    'windows: loop {
        let (base, win) = match windows.next_window() {
            Ok(Some(w)) => w,
            Ok(None) => break,
            Err(LexError::Io(e)) => {
                return Err(Diagnostic::new(WAV0101, format!("cannot read {path}: {e}")));
            }
            Err(LexError::WordTooLong(at)) => {
                r.error(Diagnostic::new(
                    WAV0141,
                    format!(
                        "a word of {path} at byte {at} is longer than the read window of {} bytes",
                        super::lex::WINDOW
                    ),
                ));
                break;
            }
        };
        for (rel, word) in Words::new(win) {
            r.word(base + rel as u64, word);
            if r.halted || r.body_offset.is_some() {
                break 'windows;
            }
        }
    }
    if r.body_offset.is_none() && !r.halted && r.errors.len() < MAX_ERRORS {
        let name = r.cmd.map_or("$enddefinitions", Cmd::name);
        let at = if r.cmd.is_some() { r.cmd_at } else { len };
        r.error(Diagnostic::new(
            WAV0133,
            format!("{path} ends before the `$end` of `{name}` (byte {at})"),
        ));
    }
    if r.halted && r.errors.len() >= MAX_ERRORS {
        r.errors.push(Diagnostic::new(
            WAV0144,
            format!("more errors in the header of {path}, the list stops at {MAX_ERRORS}"),
        ));
    }
    if !r.errors.is_empty() {
        let first = r.errors.remove(0);
        return Err(first.with_related(&r.errors));
    }
    if r.timescales == 0 {
        r.notes.push(Diagnostic::new(
            WAV0106,
            "the file has no timescale, times stay in ticks of the file".to_owned(),
        ));
    }
    if r.timescales > 1 {
        r.notes.push(Diagnostic::new(
            WAV0129,
            format!(
                "{} more `$timescale` commands are ignored, the first is used",
                r.timescales - 1
            ),
        ));
    }
    if r.later > 0 {
        r.notes.push(Diagnostic::new(
            WAV0131,
            format!(
                "{} type words of a later standard are read in their general form, first: {}",
                r.later,
                r.later_words.join(", ")
            ),
        ));
    }
    Ok(Parsed {
        scopes: r.scopes,
        vars: r.vars,
        ids: r.ids,
        sigs: r.sigs,
        timescale: r.timescale,
        body_offset: r.body_offset.unwrap_or(len),
        notes: r.notes,
    })
}
