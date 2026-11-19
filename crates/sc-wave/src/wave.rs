//! A waveform file: its hierarchy, names and time scale.
//!
//! Opening reads the header only. The values are read by the passes of [`crate::activity`] and
//! [`crate::sample`], never all at once.

use std::fs::File;
use std::io::Read;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};

use sc_api::diag::Diagnostic;
use wellen::{FileFormat, ItemRef, LoadOptions, SignalEncoding, TimescaleUnit};

use crate::codes::{
    WAV0101, WAV0102, WAV0103, WAV0105, WAV0106, WAV0107, WAV0108, WAV0109, WAV0110, WAV0112,
    WAV0119, WAV0124, WAV0144,
};
use crate::names::{push_segment, split_bus_bit};
use crate::vcd::Source;
use crate::vcd::body::{self, Sink};
use crate::vcd::header::{self, Sig};
use crate::vcd::ids::IdTable;
use crate::vcd::lex::{LexError, Windows, is_space};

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
    pub fn seconds_per_tick(self) -> f64 {
        f64::from(self.factor) * 10f64.powi(i32::from(self.exponent))
    }
}

/// A scope of the hierarchy.
#[derive(Clone, Debug)]
pub(crate) struct ScopeInfo {
    /// The name as the file spells it.
    pub(crate) name: String,
    /// The path in file form (`a.b.c`).
    pub(crate) file: String,
    /// The path in normalised form (`a/b/c`).
    pub(crate) norm: String,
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
    format: Format,
    scopes: Vec<ScopeInfo>,
    vars: Vec<Var>,
    timescale: Option<Timescale>,
    pub(crate) file_end: Option<u64>,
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

/// The text of a panic payload.
fn panic_text(p: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = p.downcast_ref::<&str>() {
        (*s).to_owned()
    } else if let Some(s) = p.downcast_ref::<String>() {
        s.clone()
    } else {
        "no message".to_owned()
    }
}

/// Runs `f` and turns a panic of the reader library into [`WAV0105`]. The library has
/// `assert!` and `unwrap` on file content in places; a file must never take the process down.
pub(crate) fn guard<T>(stage: &str, f: impl FnOnce() -> T) -> Result<T, Diagnostic> {
    catch_unwind(AssertUnwindSafe(f)).map_err(|p| {
        Diagnostic::new(
            WAV0105,
            format!("the reader stopped in {stage}: {}", panic_text(p.as_ref())),
        )
    })
}

/// The diagnostic for a failure of the reader library.
pub(crate) fn wellen_error(code: sc_api::diag::Code, e: &wellen::WellenError) -> Diagnostic {
    match e {
        wellen::WellenError::Io(io) => Diagnostic::new(WAV0101, format!("io error: {io}")),
        wellen::WellenError::UnknownFileFormat => Diagnostic::new(
            WAV0102,
            "the file is neither VCD nor FST (GHW is not supported)".to_owned(),
        ),
        wellen::WellenError::FailedToLoad(_, msg) => {
            Diagnostic::new(code, msg.trim().replace('\n', " "))
        }
    }
}

/// The options of every pass: one thread, as our own pool does the parallel work.
pub(crate) fn load_options() -> LoadOptions {
    LoadOptions {
        multi_thread: false,
        remove_scopes_with_empty_name: false,
    }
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
    /// of a VCD (`WAV0126` to `WAV0133`, `WAV0141`, `WAV0143`, `WAV0144`) or `WAV0103` and
    /// `WAV0105` for an FST.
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
        } else {
            Self::open_fst(path)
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

    fn open_vcd(path: PathBuf, src: Source) -> Result<Self, Diagnostic> {
        let p = header::parse(&src)?;
        let len = src
            .len()
            .map_err(|e| Diagnostic::new(WAV0101, format!("cannot read {}: {e}", src.name())))?;
        let mut diagnostics = p.notes;
        let (file_end, cut) = tail_scan(&src, &p.ids, &p.sigs, p.body_offset, len)?;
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
            format: Format::Vcd,
            scopes: p.scopes,
            vars: p.vars,
            timescale: p.timescale,
            file_end,
            diagnostics,
        };
        let all: Vec<usize> = (0..wave.vars.len()).collect();
        let mut more = wave.uncounted(&all);
        more.extend(wave.range_notes(&all));
        wave.diagnostics.extend(more);
        Ok(wave)
    }

    fn open_fst(path: PathBuf) -> Result<Self, Diagnostic> {
        let stream = guard("the header", || {
            wellen::stream::read_from_file(&path, &load_options())
        })?
        .map_err(|e| wellen_error(WAV0103, &e))?;
        let h = stream.hierarchy();
        if h.file_format() != FileFormat::Fst {
            return Err(Diagnostic::new(
                WAV0102,
                "the file is neither VCD nor FST (GHW is not supported)".to_owned(),
            ));
        }
        let mut diagnostics = Vec::new();
        let timescale = resolve_timescale(h, &mut diagnostics);
        let (scopes, vars) = read_items(h)?;
        drop(stream);
        let file_end = Some(fst_last_time(&path)?);
        let mut wave = Self {
            src: Source::File(path.clone()),
            path,
            vcd: None,
            format: Format::Fst,
            scopes,
            vars,
            timescale,
            file_end,
            diagnostics,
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

    /// The scope path of variable `v` in file form (`a.b`), empty for a variable outside any
    /// scope.
    #[must_use]
    pub fn scope_file_path(&self, v: usize) -> &str {
        match self.vars[v].scope {
            ROOT => "",
            s => &self.scopes[s as usize].file,
        }
    }

    /// The scope path of variable `v` in normalised form (`a/b`).
    #[must_use]
    pub fn scope_normalised_path(&self, v: usize) -> &str {
        match self.vars[v].scope {
            ROOT => "",
            s => &self.scopes[s as usize].norm,
        }
    }

    /// The names of all scopes in normalised form, in the order of the file.
    pub fn scope_names(&self) -> impl Iterator<Item = &str> {
        self.scopes.iter().map(|s| s.norm.as_str())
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
        if !self.scopes.iter().any(|s| s.norm == path) {
            return Err(Diagnostic::new(
                crate::codes::WAV0117,
                format!("no scope `{path}` in {}", self.path.display()),
            ));
        }
        Ok((0..self.vars.len())
            .filter(|&v| {
                let s = self.scope_normalised_path(v);
                s == path || s.starts_with(&prefix)
            })
            .collect())
    }

    /// Calls `f` for every bit of the variables `vars` (a variable not counted has no bits),
    /// in the order of `vars` and, within a variable, from the least significant bit. The
    /// names are built in buffers that `f` borrows, so no entry allocates.
    pub fn walk_bits(&self, vars: &[usize], mut f: impl FnMut(&BitEntry<'_>)) {
        let mut file = String::new();
        let mut norm = String::new();
        for &v in vars {
            let var = &self.vars[v];
            if var.kind != VarKind::Bits {
                continue;
            }
            for position in 0..var.width {
                file.clear();
                norm.clear();
                let sf = self.scope_file_path(v);
                if !sf.is_empty() {
                    file.push_str(sf);
                    file.push('.');
                }
                file.push_str(&var.name);
                norm.push_str(self.scope_normalised_path(v));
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

/// The last time stamp of a VCD and whether the file ends after a value without its code. The
/// end of the file is scanned from a line that starts a time stamp, in tails of 1 MiB and then
/// 16 MiB; a file whose last 16 MiB hold no such line has no known end.
fn tail_scan(
    src: &Source,
    ids: &IdTable,
    sigs: &[Sig],
    body_offset: u64,
    len: u64,
) -> Result<(Option<u64>, bool), Diagnostic> {
    for size in [1u64 << 20, 16 << 20] {
        let from = len.saturating_sub(size);
        let start = if from <= body_offset {
            body_offset
        } else {
            match find_stamp_line(src, from, len)? {
                Some(s) => s,
                None => continue,
            }
        };
        let info = body::scan(src, ids, sigs, start, len, true, &mut NullSink)?;
        if info.max_stamp.is_some() || from <= body_offset {
            return Ok((info.max_stamp, info.cut_value));
        }
    }
    Ok((None, false))
}

/// The time scale of the hierarchy, with a note when it is missing or its unit is not known.
fn resolve_timescale(
    h: &wellen::Hierarchy,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<Timescale> {
    match h.timescale() {
        None => {
            diagnostics.push(Diagnostic::new(
                WAV0106,
                "the file has no timescale, times stay in ticks of the file".to_owned(),
            ));
            None
        }
        Some(t) => {
            if let Some(exponent) = t.unit.to_exponent() {
                Some(Timescale {
                    factor: t.factor,
                    exponent,
                })
            } else {
                debug_assert_eq!(t.unit, TimescaleUnit::Unknown);
                diagnostics.push(Diagnostic::new(
                    WAV0107,
                    "the timescale unit is not known, times stay in ticks of the file".to_owned(),
                ));
                None
            }
        }
    }
}

/// The scopes and variables of the hierarchy, depth first in the order of the file.
fn read_items(h: &wellen::Hierarchy) -> Result<(Vec<ScopeInfo>, Vec<Var>), Diagnostic> {
    let mut scopes: Vec<ScopeInfo> = Vec::new();
    let mut vars: Vec<Var> = Vec::new();
    // Depth first in file order; the stack holds the items still to visit.
    let mut stack: Vec<(ItemRef, u32)> = h.items().map(|i| (i, ROOT)).collect();
    stack.reverse();
    while let Some((item, parent)) = stack.pop() {
        match item {
            ItemRef::Scope(s) => {
                let scope = &h[s];
                let name = scope.name(h).to_owned();
                let (mut file_path, mut norm) = if parent == ROOT {
                    (String::new(), String::new())
                } else {
                    let p = &scopes[parent as usize];
                    (p.file.clone(), p.norm.clone())
                };
                if !file_path.is_empty() {
                    file_path.push('.');
                }
                file_path.push_str(&name);
                push_segment(&mut norm, &name);
                let idx = u32::try_from(scopes.len())
                    .map_err(|_| Diagnostic::new(WAV0103, "more than 2^32 scopes".to_owned()))?;
                scopes.push(ScopeInfo {
                    name,
                    file: file_path,
                    norm,
                });
                let mut children: Vec<ItemRef> = scope.items(h).collect();
                children.reverse();
                stack.extend(children.into_iter().map(|c| (c, idx)));
            }
            ItemRef::Var(v) => {
                let var = &h[v];
                let (kind, width) = match var.signal_encoding(h) {
                    SignalEncoding::BitVector(0) => (VarKind::Event, 0),
                    SignalEncoding::BitVector(n) => (VarKind::Bits, n),
                    SignalEncoding::Real => (VarKind::Real, 0),
                    SignalEncoding::String => (VarKind::Text, 0),
                };
                let range = var
                    .index()
                    .filter(|r| r.width() == width)
                    .map(|r| (r.msb(), r.lsb()));
                vars.push(Var {
                    scope: parent,
                    name: var.name(h).to_owned(),
                    width,
                    range,
                    kind,
                    sref: u32::try_from(var.signal_ref().index()).map_err(|_| {
                        Diagnostic::new(WAV0103, "more than 2^32 signals".to_owned())
                    })?,
                });
            }
        }
    }
    Ok((scopes, vars))
}

/// The last time of an FST from its time table.
fn fst_last_time(path: &Path) -> Result<u64, Diagnostic> {
    let header = guard("the FST header", || {
        wellen::viewers::read_header_from_file(path, &load_options())
    })?
    .map_err(|e| wellen_error(WAV0103, &e))?;
    let body = guard("the FST time table", || {
        wellen::viewers::read_body(header.body, &header.hierarchy, None)
    })?
    .map_err(|e| wellen_error(WAV0103, &e))?;
    Ok(body.time_table.last().copied().unwrap_or(0))
}
