//! A waveform file: its hierarchy, names and time scale.
//!
//! Opening reads the header only. The values are read by the passes of [`crate::activity`] and
//! [`crate::sample`], never all at once.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};

use sc_api::diag::Diagnostic;
use wellen::{FileFormat, ItemRef, LoadOptions, SignalEncoding, TimescaleUnit};

use crate::codes::{
    WAV0101, WAV0102, WAV0103, WAV0105, WAV0106, WAV0107, WAV0108, WAV0109, WAV0110, WAV0112,
    WAV0119, WAV0124, WAV0125,
};
use crate::names::{bus_bit, push_segment};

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
struct ScopeInfo {
    /// The name as the file spells it.
    name: String,
    /// The path in file form (`a.b.c`).
    file: String,
    /// The path in normalised form (`a/b/c`).
    norm: String,
}

/// A variable of the hierarchy: one declaration of the file.
#[derive(Clone, Debug)]
pub struct Var {
    scope: u32,
    name: String,
    width: u32,
    range: Option<(i64, i64)>,
    kind: VarKind,
    sref: u32,
}

/// The scope index of a variable that is not in a scope.
const ROOT: u32 = u32::MAX;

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
    /// The bit index of the name, if the bit has one (see [`Var::bit_index`]).
    pub index: Option<i64>,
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
    format: Format,
    scopes: Vec<ScopeInfo>,
    vars: Vec<Var>,
    timescale: Option<Timescale>,
    pub(crate) file_end: Option<u64>,
    diagnostics: Vec<Diagnostic>,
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
    /// # Errors
    ///
    /// `WAV0101` when the file cannot be read, `WAV0102` for another format, `WAV0103` for a
    /// header that is not valid and `WAV0105` when the reader library stops on the file.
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
        let len = meta.len();
        let stream = guard("the header", || {
            wellen::stream::read_from_file(&path, &load_options())
        })?
        .map_err(|e| wellen_error(WAV0103, &e))?;
        let h = stream.hierarchy();
        let format = match h.file_format() {
            FileFormat::Vcd => Format::Vcd,
            FileFormat::Fst => Format::Fst,
            FileFormat::Ghw | FileFormat::Unknown => {
                return Err(Diagnostic::new(
                    WAV0102,
                    "the file is neither VCD nor FST (GHW is not supported)".to_owned(),
                ));
            }
        };
        let mut diagnostics = Vec::new();
        let timescale = resolve_timescale(h, &mut diagnostics);

        let (scopes, vars) = read_items(h)?;
        drop(stream);

        let file_end = match format {
            Format::Vcd => vcd_last_time(&mut file, len),
            Format::Fst => Some(fst_last_time(&path)?),
        };
        if format == Format::Vcd && file_end.is_none() {
            diagnostics.push(Diagnostic::new(
                WAV0119,
                "no time stamp in the end of the file; the end of the trace is its last change"
                    .to_owned(),
            ));
        }
        if format == Format::Vcd && vcd_ends_inside_value(&mut file, len) {
            diagnostics.push(Diagnostic::new(
                WAV0124,
                "the last line is a value without an identifier: the file is cut".to_owned(),
            ));
        }
        let mut wave = Self {
            path,
            format,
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
                let index = var.bit_index(position);
                if let Some(i) = index {
                    let suffix = format!("[{i}]");
                    file.push_str(&suffix);
                    norm.push_str(&suffix);
                }
                // A name that already ends in a bus bit (`a[3]`, one bit) has the bit as its
                // base too.
                let base = if index.is_some() {
                    &norm[..base_len]
                } else if let Some((b, _)) = bus_bit(&norm) {
                    b
                } else {
                    &norm[..]
                };
                f(&BitEntry {
                    var: v,
                    position,
                    index,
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

/// The last time stamp of a VCD, found by reading the end of the file in blocks. At most
/// `MAX_TAIL` bytes are read, so a file whose end is one huge value dump gives `None`.
fn vcd_last_time(file: &mut File, len: u64) -> Option<u64> {
    const BLOCK: u64 = 1 << 16;
    const MAX_TAIL: u64 = 16 << 20;
    const CARRY: usize = 32;
    let mut end = len;
    let mut carry: Vec<u8> = Vec::new();
    let mut scanned = 0u64;
    while end > 0 && scanned < MAX_TAIL {
        let start = end.saturating_sub(BLOCK);
        let mut buf = vec![0u8; usize::try_from(end - start).ok()?];
        file.seek(SeekFrom::Start(start)).ok()?;
        file.read_exact(&mut buf).ok()?;
        buf.extend_from_slice(&carry);
        if let Some(t) = last_time_stamp(&buf, start == 0) {
            return Some(t);
        }
        carry = buf[..buf.len().min(CARRY)].to_vec();
        scanned += end - start;
        end = start;
    }
    None
}

impl Wave {
    /// For a VCD, the diagnostic `WAV0125` when a time stamp is lower than an earlier one. The
    /// reader library drops the changes under such a stamp without a trace, so the file is
    /// scanned for the stamps here. The scan reads the file once in blocks and keeps no more
    /// than one block; it is one task next to the passes of a read.
    ///
    /// # Errors
    ///
    /// `WAV0101` when the file cannot be read.
    pub(crate) fn time_regressions(&self) -> Result<Option<Diagnostic>, Diagnostic> {
        if self.format != Format::Vcd {
            return Ok(None);
        }
        let io = |e: std::io::Error| {
            Diagnostic::new(WAV0101, format!("cannot read {}: {e}", self.path.display()))
        };
        let mut file = File::open(&self.path).map_err(io)?;
        let mut buf = vec![0u8; 1 << 20];
        let mut scan = StampScan::default();
        loop {
            let n = file.read(&mut buf).map_err(io)?;
            if n == 0 {
                break;
            }
            for &b in &buf[..n] {
                scan.byte(b);
            }
        }
        scan.end();
        Ok((scan.regressions > 0).then(|| {
            Diagnostic::new(
                WAV0125,
                format!(
                    "{} time stamps are lower than an earlier one, the first is #{} after #{}; the changes under them are dropped",
                    scan.regressions, scan.first.1, scan.first.0
                ),
            )
        }))
    }
}

/// The scan of the time stamps of a VCD, token by token. Tokens in a `$comment` are skipped.
#[derive(Default)]
struct StampScan {
    token: Vec<u8>,
    /// Bytes of the token that did not fit in `token`.
    long: bool,
    in_body: bool,
    in_comment: bool,
    max: u64,
    regressions: u64,
    /// The highest stamp before the first regression, and the stamp that went back.
    first: (u64, u64),
}

impl StampScan {
    fn byte(&mut self, b: u8) {
        if b.is_ascii_whitespace() {
            self.end();
        } else if self.token.len() < 24 {
            self.token.push(b);
        } else {
            self.long = true;
        }
    }

    fn end(&mut self) {
        let long = std::mem::take(&mut self.long);
        if self.token.is_empty() {
            return;
        }
        let token = std::mem::take(&mut self.token);
        if !self.in_body {
            self.in_body = token == b"$enddefinitions";
        } else if self.in_comment {
            self.in_comment = token != b"$end";
        } else if token == b"$comment" {
            self.in_comment = true;
        } else if let (Some(b'#'), false) = (token.first(), long) {
            let t = std::str::from_utf8(&token[1..])
                .ok()
                .and_then(|d| d.parse::<u64>().ok());
            if let Some(t) = t {
                if t < self.max {
                    if self.regressions == 0 {
                        self.first = (self.max, t);
                    }
                    self.regressions += 1;
                } else {
                    self.max = t;
                }
            }
        }
        self.token = token;
        self.token.clear();
    }
}

/// True when the last line of the file is one token that starts a vector, real or string value
/// (`b`, `r`, `s`) and the file does not end in white space: the identifier is missing. A
/// scalar value starts with 0, 1, x or z, so a lone token with another start is such a value.
fn vcd_ends_inside_value(file: &mut File, len: u64) -> bool {
    const TAIL: u64 = 4096;
    let start = len.saturating_sub(TAIL);
    let mut buf = Vec::new();
    let read = file
        .seek(SeekFrom::Start(start))
        .and_then(|_| file.take(TAIL).read_to_end(&mut buf));
    if read.is_err() {
        return false;
    }
    let Some(&last) = buf.last() else {
        return false;
    };
    if last.is_ascii_whitespace() {
        return false;
    }
    let line_start = buf.iter().rposition(|&b| b == b'\n').map_or(0, |p| p + 1);
    let line = &buf[line_start..];
    let single_token = !line.iter().any(u8::is_ascii_whitespace);
    single_token && matches!(line.first(), Some(b'b' | b'B' | b'r' | b'R' | b's' | b'S'))
}

/// The last `#<digits>` token in `buf` that starts a token (after white space, or at the start
/// of `buf` when `at_start`).
fn last_time_stamp(buf: &[u8], at_start: bool) -> Option<u64> {
    let mut i = buf.len();
    while i > 0 {
        i -= 1;
        if buf[i] != b'#' {
            continue;
        }
        let starts_token = if i == 0 {
            at_start
        } else {
            buf[i - 1].is_ascii_whitespace()
        };
        if !starts_token {
            continue;
        }
        let digits: &[u8] = {
            let rest = &buf[i + 1..];
            let n = rest.iter().take_while(|b| b.is_ascii_digit()).count();
            // The token must end at white space or at the end of the file.
            if n == 0 || (n < rest.len() && !rest[n].is_ascii_whitespace()) {
                continue;
            }
            &rest[..n]
        };
        return std::str::from_utf8(digits).ok()?.parse().ok();
    }
    None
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

#[cfg(test)]
mod tests {
    use super::last_time_stamp;

    #[test]
    fn tail_time_stamps() {
        assert_eq!(last_time_stamp(b"#0\n1!\n#10\n0!\n#25\n", true), Some(25));
        assert_eq!(last_time_stamp(b"#0\n1!\n#10", true), Some(10));
        // A `#` inside a token is not a time stamp.
        assert_eq!(last_time_stamp(b"#7\nb1 a#9\n", true), Some(7));
        // Cut at the start of a block: the token may be cut, so it is not taken.
        assert_eq!(last_time_stamp(b"#12\n", false), None);
        assert_eq!(last_time_stamp(b"1!\n0!\n", true), None);
    }
}
