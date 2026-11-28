//! A waveform file: its hierarchy, names and time scale.
//!
//! Opening reads the header only. The values are read by the passes of [`crate::activity`] and
//! [`crate::sample`], never all at once.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use fst_reader::FstMeta;
use sc_api::diag::Diagnostic;

use crate::codes::{
    WAV0101, WAV0102, WAV0108, WAV0109, WAV0110, WAV0112, WAV0119, WAV0124, WAV0144,
};
use crate::names::{push_segment, split_bus_bit};
use crate::vcd::Source;
use crate::vcd::body::{self, Sink};
use crate::vcd::header::{self, Sig};
use crate::vcd::ids::IdTable;
use crate::vcd::lex::{LexError, Windows, is_space};

/// How many lines that start a time stamp the scan of the end of a VCD tries.
const TAIL_TRIES: usize = 8;
/// How many names a message of a summary diagnostic lists.
const NAMES_IN_MESSAGE: usize = 3;

/// The file format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    /// Value Change Dump, IEEE Std 1364-2005 clause 18.
    Vcd,
    /// Fast Signal Trace.
    Fst,
}

/// What a variable holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VarKind {
    /// A bit vector (width 1 or more): counted.
    Bits,
    /// A real: not counted, see `WAV0108`.
    Real,
    /// A string: not counted, see `WAV0109`.
    Text,
    /// An event: not counted, see `WAV0110`.
    Event,
}

/// The time scale of the file: one tick is `factor * 10^exponent` seconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timescale {
    /// The number before the unit (1, 10 or 100 in VCD).
    pub factor: u32,
    /// The power of ten of the unit in seconds (-9 for ns).
    pub exponent: i8,
}

impl Timescale {
    /// Seconds per tick.
    #[must_use]
    #[doc(hidden)]
    pub fn seconds_per_tick(self) -> f64 {
        f64::from(self.factor) * 10f64.powi(i32::from(self.exponent))
    }
}

/// A scope of the hierarchy: its name and its parent, never its path. The memory of the
/// scopes is the bytes of their names, so it does not grow with depth times scopes; a path is
/// built when it is asked for.
#[derive(Clone, Debug)]
pub(crate) struct ScopeInfo {
    /// The name as the file spells it.
    pub(crate) name: String,
    /// The index of the parent scope, or [`ROOT`].
    pub(crate) parent: u32,
}

/// A variable of the hierarchy: one declaration of the file.
#[derive(Clone, Debug)]
pub struct Var {
    pub(crate) scope: u32,
    pub(crate) name: String,
    pub(crate) width: u32,
    pub(crate) range: Option<(i64, i64)>,
    pub(crate) kind: VarKind,
    pub(crate) sref: u32,
}

/// The scope index of a variable that is not in a scope.
pub(crate) const ROOT: u32 = u32::MAX;

impl Var {
    /// The name as the file spells it, without the scope.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The number of bits (0 for anything but a bit vector).
    #[must_use]
    pub fn width(&self) -> u32 {
        self.width
    }

    /// What the variable holds.
    #[must_use]
    pub fn kind(&self) -> VarKind {
        self.kind
    }

    /// The range `[msb:lsb]` of the declaration, if it has one that matches the width.
    #[must_use]
    pub fn range(&self) -> Option<(i64, i64)> {
        self.range
    }

    /// The index of the bit at `position` (0 is the least significant bit), if the variable
    /// has a range or is a vector. A scalar without a range has none.
    #[must_use]
    pub fn bit_index(&self, position: u32) -> Option<i64> {
        match self.range {
            Some((msb, lsb)) => {
                let p = i64::from(position);
                Some(if msb >= lsb { lsb + p } else { lsb - p })
            }
            None if self.width > 1 => Some(i64::from(position)),
            None => None,
        }
    }

    /// True when the name is a Verilog escaped identifier (it starts with `\`), so brackets in
    /// it are part of the name and no bit select.
    #[must_use]
    pub fn escaped(&self) -> bool {
        self.name.starts_with('\\')
    }

    /// The index of the signal in the file: variables that share it are aliases.
    #[must_use]
    pub fn signal(&self) -> u32 {
        self.sref
    }

    /// The index of the scope of the variable, `None` for a variable outside any scope. Two
    /// variables with the same index are in the same scope.
    #[must_use]
    pub fn scope(&self) -> Option<usize> {
        (self.scope != ROOT).then_some(self.scope as usize)
    }
}

/// One bit of a variable, with its names (see the module `names`).
#[derive(Clone, Copy, Debug)]
pub struct BitEntry<'a> {
    /// The index of the variable in [`Wave::vars`].
    pub var: usize,
    /// The position of the bit in the variable (0 is the least significant bit).
    pub position: u32,
    /// The bus bit of the name: the trailing `[digits]` of the normalised name, which is the
    /// index of the range or the index the name itself ends in. `None` for a name without one,
    /// and for an index below 0 or above `u32::MAX` (the name still shows it).
    pub index: Option<u32>,
    /// True when the bus bit is part of an escaped identifier (`\a[3] `) and not a bit
    /// select, as `a\[3\]` is in SAIF.
    pub escaped: bool,
    /// The full name as the file spells it, with the bit index appended.
    pub file: &'a str,
    /// The normalised full name, with the bit index appended.
    pub normalised: &'a str,
    /// The normalised full name without the bit index.
    pub base: &'a str,
}

/// An open waveform file.
#[derive(Debug)]
pub struct Wave {
    pub(crate) path: PathBuf,
    pub(crate) src: Source,
    vcd: Option<VcdInfo>,
    fst: Option<Arc<FstMeta>>,
    format: Format,
    scopes: Vec<ScopeInfo>,
    vars: Vec<Var>,
    timescale: Option<Timescale>,
    pub(crate) file_end: Option<u64>,
    /// The first time of the file.
    start: u64,
    diagnostics: Vec<Diagnostic>,
}

/// What a VCD header gives for the passes.
#[derive(Debug)]
pub(crate) struct VcdInfo {
    pub(crate) ids: IdTable,
    pub(crate) sigs: Vec<Sig>,
    pub(crate) body_offset: u64,
    pub(crate) len: u64,
}

/// The error of a list of faults of a file: the first with the others related, and a note when
/// the list was cut.
pub(crate) fn errors_of(mut errors: Vec<Diagnostic>, more: bool, name: &str) -> Diagnostic {
    if more {
        errors.push(Diagnostic::new(
            WAV0144,
            format!(
                "more errors in {name}, the list stops at {}",
                header::MAX_ERRORS
            ),
        ));
    }
    let first = errors.remove(0);
    first.with_related(&errors)
}

impl Wave {
    /// Opens `path` and reads its header.
    ///
    /// A file whose first word starts with `$` is read as a VCD by the reader of this crate; any
    /// other file is tried as an FST.
    ///
    /// # Errors
    ///
    /// `WAV0101` when the file cannot be read, `WAV0102` for another format, the header codes
    /// of a VCD (`WAV0126` to `WAV0133`, `WAV0141`, `WAV0143`, `WAV0144`) or `WAV0103`,
    /// `WAV0146`, `WAV0147` and `WAV0148` for an FST.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, Diagnostic> {
        let path = path.as_ref().to_path_buf();
        let mut file = File::open(&path).map_err(|e| {
            Diagnostic::new(WAV0101, format!("cannot open {}: {e}", path.display()))
        })?;
        let meta = file.metadata().map_err(|e| {
            Diagnostic::new(WAV0101, format!("cannot read {}: {e}", path.display()))
        })?;
        if !meta.is_file() {
            return Err(Diagnostic::new(
                WAV0101,
                format!("{} is not a regular file", path.display()),
            ));
        }
        let mut head = Vec::new();
        file.by_ref()
            .take(4096)
            .read_to_end(&mut head)
            .map_err(|e| {
                Diagnostic::new(WAV0101, format!("cannot read {}: {e}", path.display()))
            })?;
        drop(file);
        if head.iter().find(|&&b| !is_space(b)) == Some(&b'$') {
            Self::open_vcd(path.clone(), Source::File(path))
        } else if matches!(head.first(), Some(0 | 254)) {
            // The first block of an FST is its header (type 0), or the whole file is wrapped
            // (type 254).
            Self::open_fst(path.clone(), Source::File(path))
        } else {
            Err(Diagnostic::new(
                WAV0102,
                format!(
                    "{} is neither VCD (it does not start with a `$` command) nor FST (it does not start with a header block)",
                    path.display()
                ),
            ))
        }
    }

    /// Opens a VCD held in memory (for the fuzz target and tests).
    ///
    /// # Errors
    ///
    /// The header codes of a VCD.
    pub fn from_vcd_bytes(bytes: &[u8]) -> Result<Self, Diagnostic> {
        Self::open_vcd(PathBuf::from("<memory>"), Source::Mem(bytes.into()))
    }

    /// Opens an FST held in memory (for the fuzz target and tests).
    ///
    /// # Errors
    ///
    /// The header codes of an FST.
    pub fn from_fst_bytes(bytes: &[u8]) -> Result<Self, Diagnostic> {
        Self::open_fst(PathBuf::from("<memory>"), Source::Mem(bytes.into()))
    }

    fn open_vcd(path: PathBuf, src: Source) -> Result<Self, Diagnostic> {
        let p = header::parse(&src)?;
        let len = src
            .len()
            .map_err(|e| Diagnostic::new(WAV0101, format!("cannot read {}: {e}", src.name())))?;
        let mut diagnostics = p.notes;
        let (file_end, cut) = tail_scan(&src, &p.ids, &p.sigs, p.body_offset, len)?;
        let start = first_stamp(&src, p.body_offset, len)?;
        if file_end.is_none() {
            diagnostics.push(Diagnostic::new(
                WAV0119,
                "no time stamp in the last 16 MiB of the file; the end of the trace is its last change"
                    .to_owned(),
            ));
        }
        if cut {
            diagnostics.push(Diagnostic::new(
                WAV0124,
                "the file ends after a value that has no identifier code: it is cut".to_owned(),
            ));
        }
        let mut wave = Self {
            path,
            src,
            vcd: Some(VcdInfo {
                ids: p.ids,
                sigs: p.sigs,
                body_offset: p.body_offset,
                len,
            }),
            fst: None,
            format: Format::Vcd,
            scopes: p.scopes,
            vars: p.vars,
            timescale: p.timescale,
            file_end,
            start,
            diagnostics,
        };
        let all: Vec<usize> = (0..wave.vars.len()).collect();
        let mut more = wave.uncounted(&all);
        more.extend(wave.range_notes(&all));
        wave.diagnostics.extend(more);
        Ok(wave)
    }

    fn open_fst(path: PathBuf, src: Source) -> Result<Self, Diagnostic> {
        let o = crate::fst::open(&src)?;
        let file_end = Some(o.meta.header().end_time);
        let mut wave = Self {
            src,
            path,
            vcd: None,
            fst: Some(o.meta.clone()),
            format: Format::Fst,
            scopes: o.scopes,
            vars: o.vars,
            timescale: o.timescale,
            file_end,
            start: o.meta.header().start_time,
            diagnostics: o.notes,
        };
        let all: Vec<usize> = (0..wave.vars.len()).collect();
        let mut more = wave.uncounted(&all);
        more.extend(wave.range_notes(&all));
        wave.diagnostics.extend(more);
        Ok(wave)
    }

    /// What the header of a VCD gave. Only called for a VCD.
    #[allow(
        clippy::expect_used,
        reason = "an internal call on a format that the caller checked"
    )]
    pub(crate) fn vcd_info(&self) -> &VcdInfo {
        self.vcd.as_ref().expect("vcd_info is only called on a VCD")
    }

    /// What the header of an FST gave. Only called for an FST.
    #[allow(
        clippy::expect_used,
        reason = "an internal call on a format that the caller checked"
    )]
    pub(crate) fn fst_meta(&self) -> &FstMeta {
        self.fst
            .as_ref()
            .expect("fst_meta is only called on an FST")
    }

    /// The format of the file.
    #[must_use]
    pub fn format(&self) -> Format {
        self.format
    }

    /// The path the file was opened from.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The time scale, if the file has a usable one.
    #[must_use]
    pub fn timescale(&self) -> Option<Timescale> {
        self.timescale
    }

    /// The last time of the trace in ticks: the last time stamp, or for a VCD without one in
    /// its end `None` (a pass then uses its last change).
    #[must_use]
    pub fn end_time(&self) -> Option<u64> {
        self.file_end
    }

    /// The first time of the file in ticks: the first time stamp of a VCD (0 when it has none),
    /// the start time of an FST. A first value of a clock there is its initial level.
    #[must_use]
    pub fn start_time(&self) -> u64 {
        self.start
    }

    /// The variables in the order of the file.
    #[must_use]
    pub fn vars(&self) -> &[Var] {
        &self.vars
    }

    /// The notes of opening the file: time scale, variables that are not counted, vectors
    /// without range.
    #[must_use]
    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.diagnostics
    }

    /// Writes the path of scope `s` (or nothing for [`ROOT`]) into `file` (`a.b.c`, the names
    /// as the file spells them) and `norm` (`a/b/c`, normalised). Both are cleared first.
    pub(crate) fn scope_paths(&self, s: u32, file: &mut String, norm: &mut String) {
        file.clear();
        norm.clear();
        let mut chain = [0u32; crate::vcd::header::MAX_SCOPE_DEPTH];
        let mut depth = 0;
        let mut at = s;
        while at != ROOT && depth < chain.len() {
            chain[depth] = at;
            depth += 1;
            at = self.scopes[at as usize].parent;
        }
        for &i in chain[..depth].iter().rev() {
            let name = &self.scopes[i as usize].name;
            if !file.is_empty() {
                file.push('.');
            }
            file.push_str(name);
            push_segment(norm, name);
        }
    }

    /// The scope path of variable `v` in file form (`a.b`), empty for a variable outside any
    /// scope.
    #[must_use]
    pub fn scope_file_path(&self, v: usize) -> String {
        let (mut file, mut norm) = (String::new(), String::new());
        self.scope_paths(self.vars[v].scope, &mut file, &mut norm);
        file
    }

    /// True when a scope of the path of variable `v`, after the first `skip` scopes, is a Verilog
    /// escaped identifier (its name starts with `\`).
    #[must_use]
    pub fn scope_escaped_below(&self, v: usize, skip: usize) -> bool {
        let mut chain = [0u32; crate::vcd::header::MAX_SCOPE_DEPTH];
        let mut depth = 0;
        let mut at = self.vars[v].scope;
        while at != ROOT && depth < chain.len() {
            chain[depth] = at;
            depth += 1;
            at = self.scopes[at as usize].parent;
        }
        chain[..depth]
            .iter()
            .rev()
            .skip(skip)
            .any(|&i| self.scopes[i as usize].name.starts_with('\\'))
    }

    /// The scope path of variable `v` in normalised form (`a/b`).
    #[must_use]
    pub fn scope_normalised_path(&self, v: usize) -> String {
        let (mut file, mut norm) = (String::new(), String::new());
        self.scope_paths(self.vars[v].scope, &mut file, &mut norm);
        norm
    }

    /// The paths of all scopes in normalised form, in the order of the file.
    pub fn scope_names(&self) -> impl Iterator<Item = String> + '_ {
        let (mut file, mut norm) = (String::new(), String::new());
        (0..self.scopes.len()).map(move |i| {
            self.scope_paths(u32::try_from(i).unwrap_or(ROOT), &mut file, &mut norm);
            norm.clone()
        })
    }

    /// The variables in the scope `path` (normalised form, `/` between names, empty for the
    /// whole file) and below it.
    ///
    /// # Errors
    ///
    /// `WAV0117` when no scope has that path.
    pub fn select_scope(&self, path: &str) -> Result<Vec<usize>, Diagnostic> {
        if path.is_empty() {
            return Ok((0..self.vars.len()).collect());
        }
        let prefix = format!("{path}/");
        let (mut file, mut norm) = (String::new(), String::new());
        let inside: Vec<bool> = (0..self.scopes.len())
            .map(|i| {
                self.scope_paths(u32::try_from(i).unwrap_or(ROOT), &mut file, &mut norm);
                norm == path || norm.starts_with(&prefix)
            })
            .collect();
        let found = (0..self.scopes.len()).any(|i| {
            self.scope_paths(u32::try_from(i).unwrap_or(ROOT), &mut file, &mut norm);
            norm == path
        });
        if !found {
            return Err(Diagnostic::new(
                crate::codes::WAV0117,
                format!("no scope `{path}` in {}", self.path.display()),
            ));
        }
        Ok((0..self.vars.len())
            .filter(|&v| {
                let s = self.vars[v].scope;
                s != ROOT && inside[s as usize]
            })
            .collect())
    }

    /// Calls `f` for every bit of the variables `vars` (a variable not counted has no bits),
    /// in the order of `vars` and, within a variable, from the least significant bit. The
    /// names are built in buffers that `f` borrows, so no entry allocates.
    pub fn walk_bits(&self, vars: &[usize], mut f: impl FnMut(&BitEntry<'_>)) {
        let mut file = String::new();
        let mut norm = String::new();
        let (mut scope_file, mut scope_norm) = (String::new(), String::new());
        for &v in vars {
            let var = &self.vars[v];
            if var.kind != VarKind::Bits {
                continue;
            }
            self.scope_paths(var.scope, &mut scope_file, &mut scope_norm);
            for position in 0..var.width {
                file.clear();
                norm.clear();
                if !scope_file.is_empty() {
                    file.push_str(&scope_file);
                    file.push('.');
                }
                file.push_str(&var.name);
                norm.push_str(&scope_norm);
                push_segment(&mut norm, &var.name);
                let base_len = norm.len();
                let (index, escaped, base) = if let Some(i) = var.bit_index(position) {
                    use std::fmt::Write as _;
                    let _ = write!(file, "[{i}]");
                    let _ = write!(norm, "[{i}]");
                    (u32::try_from(i).ok(), false, &norm[..base_len])
                } else if let Some((b, i)) = split_bus_bit(&norm) {
                    // The name itself ends in a bus bit: a bit select, or part of an escaped
                    // identifier.
                    (Some(i), var.escaped(), b)
                } else {
                    (None, false, &norm[..])
                };
                f(&BitEntry {
                    var: v,
                    position,
                    index,
                    escaped,
                    file: &file,
                    normalised: &norm,
                    base,
                });
            }
        }
    }

    /// The diagnostics for the variables of `vars` that are not counted (real, string, event):
    /// one per kind with the number and the first names.
    #[must_use]
    pub fn uncounted(&self, vars: &[usize]) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for (kind, code, what) in [
            (VarKind::Real, WAV0108, "real"),
            (VarKind::Text, WAV0109, "string"),
            (VarKind::Event, WAV0110, "event"),
        ] {
            let mut n = 0usize;
            let mut names: Vec<String> = Vec::new();
            for &v in vars.iter().filter(|&&v| self.vars[v].kind == kind) {
                n += 1;
                if names.len() < NAMES_IN_MESSAGE {
                    names.push(self.full_file_name(v));
                }
            }
            if n > 0 {
                out.push(Diagnostic::new(
                    code,
                    format!(
                        "{n} {what} variables are not counted, first: {}",
                        names.join(", ")
                    ),
                ));
            }
        }
        out
    }

    /// The note for the vectors of `vars` without a usable range.
    fn range_notes(&self, vars: &[usize]) -> Vec<Diagnostic> {
        let mut n = 0usize;
        let mut names: Vec<String> = Vec::new();
        for &v in vars {
            let var = &self.vars[v];
            if var.kind == VarKind::Bits && var.width > 1 && var.range.is_none() {
                n += 1;
                if names.len() < NAMES_IN_MESSAGE {
                    names.push(self.full_file_name(v));
                }
            }
        }
        if n == 0 {
            return Vec::new();
        }
        vec![Diagnostic::new(
            WAV0112,
            format!(
                "{n} vectors have no range of their width, numbered from 0, first: {}",
                names.join(", ")
            ),
        )]
    }

    /// The full name of variable `v` in file form, without a bit index.
    #[must_use]
    pub fn full_file_name(&self, v: usize) -> String {
        let s = self.scope_file_path(v);
        if s.is_empty() {
            self.vars[v].name.clone()
        } else {
            format!("{s}.{}", self.vars[v].name)
        }
    }

    /// The name of the scope with index `i` as the file spells it, for tests and tools.
    #[must_use]
    pub fn scope_name(&self, i: usize) -> Option<&str> {
        self.scopes.get(i).map(|s| s.name.as_str())
    }
}

/// The sink of the scan of the end of a file: the time stamps only.
struct NullSink;

impl Sink for NullSink {
    fn time(&mut self, _: u64) -> crate::stream::Flow {
        crate::stream::Flow::Continue
    }

    fn change(&mut self, _: u32, _: &[u8]) -> crate::stream::Flow {
        crate::stream::Flow::Continue
    }

    fn dump(&mut self, _: bool, _: u64) -> crate::stream::Flow {
        crate::stream::Flow::Continue
    }
}

/// The offset of the first line of `src` in `[from, to)` that is a time stamp (`#` and digits
/// alone in their word, at the start of a line), if there is one. A scan can begin there: the
/// word is a time stamp unless it is the code of a vector value on the line before, which the
/// scan of the range checks at its end.
pub(crate) fn find_stamp_line(src: &Source, from: u64, to: u64) -> Result<Option<u64>, Diagnostic> {
    let io =
        |e: std::io::Error| Diagnostic::new(WAV0101, format!("cannot read {}: {e}", src.name()));
    let reader = src.open_at(from).map_err(io)?;
    let mut windows = Windows::new(reader, from, to.saturating_sub(from));
    // The byte before the window: a window starts after white space, but a range may start in
    // the middle of a line.
    let mut prev: u8 = b'x';
    loop {
        match windows.next_window() {
            Ok(Some((base, win))) => {
                for i in 0..win.len() {
                    if win[i] != b'#' {
                        continue;
                    }
                    let before = if i == 0 { prev } else { win[i - 1] };
                    if before != b'\n' {
                        continue;
                    }
                    let rest = &win[i + 1..];
                    let n = rest.iter().take_while(|b| b.is_ascii_digit()).count();
                    if n > 0 && (n == rest.len() || is_space(rest[n])) {
                        return Ok(Some(base + i as u64));
                    }
                }
                prev = win.last().copied().unwrap_or(prev);
            }
            Ok(None) | Err(LexError::WordTooLong(_)) => return Ok(None),
            Err(LexError::Io(e)) => return Err(io(e)),
        }
    }
}

/// The first time stamp of the body of a VCD: the number of the first line that starts a time
/// stamp, or 0 when there is none.
fn first_stamp(src: &Source, body_offset: u64, len: u64) -> Result<u64, Diagnostic> {
    let Some(at) = find_stamp_line(src, body_offset, len)? else {
        return Ok(0);
    };
    let io =
        |e: std::io::Error| Diagnostic::new(WAV0101, format!("cannot read {}: {e}", src.name()));
    let mut reader = src.open_at(at + 1).map_err(io)?;
    let mut digits = Vec::new();
    let mut byte = [0u8; 1];
    while digits.len() < 20 && reader.read(&mut byte).map_err(io)? == 1 && byte[0].is_ascii_digit()
    {
        digits.push(byte[0]);
    }
    Ok(std::str::from_utf8(&digits)
        .ok()
        .and_then(|d| d.parse().ok())
        .unwrap_or(0))
}

/// The last time stamp of a VCD and whether the file ends after a value without its code. The
/// end of the file is scanned from a line that starts a time stamp, in tails of 1 MiB and then
/// 16 MiB; a file whose last 16 MiB hold no such line, or whose scan from every such line (the
/// first few) has an error, has no known end. A scan that begins inside a `$comment` or at a
/// code `#n` that is the last word of a line is an error as a rule, and the next line is tried.
fn tail_scan(
    src: &Source,
    ids: &IdTable,
    sigs: &[Sig],
    body_offset: u64,
    len: u64,
) -> Result<(Option<u64>, bool), Diagnostic> {
    for size in [1u64 << 20, 16 << 20] {
        let from = len.saturating_sub(size);
        if from <= body_offset {
            let info = body::scan(src, ids, sigs, body_offset, len, true, &mut NullSink)?;
            return Ok((
                info.errors.is_empty().then_some(info.max_stamp).flatten(),
                info.cut_value,
            ));
        }
        let mut at = from;
        for _ in 0..TAIL_TRIES {
            let Some(start) = find_stamp_line(src, at, len)? else {
                break;
            };
            let info = body::scan(src, ids, sigs, start, len, true, &mut NullSink)?;
            if info.errors.is_empty() {
                if info.max_stamp.is_some() {
                    return Ok((info.max_stamp, info.cut_value));
                }
                break;
            }
            at = start + 1;
        }
    }
    Ok((None, false))
}
