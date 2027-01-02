//! The SDF writer.
//!
//! The text is canonical: the same [`Sdf`] gives the same bytes. Layout is fixed (two spaces per
//! level, one construct per line, one space between the fields of a construct), the order of
//! cells and entries is the order given, nothing depends on a clock, a hash order or a thread.
//! Times are written in the unit of the header `TIMESCALE`, by moving the decimal point of the
//! shortest exact text of the value in picoseconds, so a value reads back as the same number.
//! `-0.0` is written as `0`. A name or condition is written as given.
//!
//! [`write()`] checks the whole model first ([`check`]) and writes nothing when it fails. It
//! writes to `out` as it goes, so the caller buffers. [`Writer`] writes a file cell by cell for a
//! caller that does not hold the model: it checks each cell before it writes it, so a failure
//! can come after the first cells are written.
//!
//! # Written constructs
//!
//! | Written | IEEE Std 1497-2001 |
//! |---|---|
//! | `DELAYFILE`, `SDFVERSION "3.0"` | 5.1, p. 11; 5.2.1, p. 13; A.1.1, p. 67 |
//! | `DESIGN`, `VENDOR`, `PROGRAM`, `VERSION`, `PROCESS` | 5.2.2 to 5.2.9, pp. 13 to 16 |
//! | `DIVIDER`, `VOLTAGE`, `TEMPERATURE`, `TIMESCALE` | 5.2.7, 5.2.8, 5.2.10, 5.2.11, pp. 15 to 17 |
//! | `CELL`, `CELLTYPE`, `INSTANCE` (path, empty, `*`) | 5.3, pp. 18 to 19 |
//! | `DELAY`, `ABSOLUTE` | 5.4.3, p. 26 |
//! | `IOPATH` with `COND` and edge | 5.4.6, p. 28; 5.4.7, p. 30 |
//! | `INTERCONNECT` | 5.4.11, p. 33 |
//! | `TIMINGCHECK`, `SETUP`, `HOLD`, `SETUPHOLD`, `RECOVERY`, `REMOVAL`, `RECREM`, `WIDTH`, `PERIOD` | 5.5, p. 39 to 5.5.13, p. 51 |
//! | `COND` on a check port, `SCOND`, `CCOND` | 5.5.1, p. 41 |
//! | delay value lists of 1, 2, 3, 6 or 12 values; `rvalue` and `value` | 5.4.1, p. 22; A.1.4, p. 72 |
//!
//! Not written: `DATE` (it would make the bytes depend on the clock), `INCREMENT`, `PATHPULSE`,
//! `PATHPULSEPERCENT`, `PORT`, `NETDELAY`, `DEVICE`, `RETAIN`, `CONDELSE`, pulse limits inside a
//! delay value, `SKEW`, `BIDIRECTSKEW`, `NOCHANGE`, labels and timing environments.

use std::fmt::{self, Write as _};
use std::io::{self, Write};

use craft_api::diag::Code;

use crate::codes::{
    SDF0001, SDF0002, SDF0003, SDF0004, SDF0005, SDF0006, SDF0007, SDF0008, SDF0009,
};
use crate::model::{Cell, Entry, Header, Instance, PortSpec, PortTchk, RValue, Sdf, TimingCheck};
use crate::num::text_in_unit;

/// A model the writer cannot write: the code and a message that names the cell and construct.
/// [`write()`] gives it inside an [`io::Error`] of kind `InvalidData`; downcast with
/// `err.get_ref().and_then(|e| e.downcast_ref::<WriteError>())`.
#[derive(Clone, Debug)]
pub struct WriteError {
    /// The code, one of `SDF0001` to `SDF0009`.
    pub code: Code,
    /// What is wrong and where.
    pub message: String,
}

impl fmt::Display for WriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code.as_str(), self.message)
    }
}

impl std::error::Error for WriteError {}

impl From<WriteError> for io::Error {
    fn from(e: WriteError) -> Self {
        Self::new(io::ErrorKind::InvalidData, e)
    }
}

fn fail<T>(code: Code, message: String) -> Result<T, WriteError> {
    Err(WriteError { code, message })
}

/// A character that may stand in a quoted text or a condition: not a control character.
fn plain(c: char) -> bool {
    !c.is_control()
}

/// A name (A.1.7, p. 74): not empty; ASCII letters, digits, `_`, `$` and the dividers `.` and `/`
/// as they are; any other printable ASCII character only after a backslash (a space is not
/// one); an optional trailing `[int]` or `[int:int]` (A.1.1, p. 71).
fn name_ok(s: &str) -> bool {
    let body = match s.rfind('[') {
        Some(at) if s.ends_with(']') && !s[..at].ends_with('\\') => {
            let idx = &s[at + 1..s.len() - 1];
            let digits = |x: &str| !x.is_empty() && x.bytes().all(|b| b.is_ascii_digit());
            let good = match idx.split_once(':') {
                Some((x, y)) => digits(x) && digits(y),
                None => digits(idx),
            };
            if !good {
                return false;
            }
            &s[..at]
        }
        _ => s,
    };
    let mut it = body.chars();
    let mut any = false;
    while let Some(c) = it.next() {
        any = true;
        if c == '\\' {
            match it.next() {
                Some(n) if n.is_ascii_graphic() => {}
                _ => return false,
            }
        } else if !(c.is_ascii_alphanumeric() || matches!(c, '_' | '$' | '.' | '/')) {
            return false;
        }
    }
    any
}

/// A timing check condition (A.1.6, p. 73): `node`, `~node`, `!node` or `node op constant`
/// with `==`, `!=`, `===` or `!==` and a constant 0 or 1 (A.1.8, p. 74).
fn tcond_ok(s: &str) -> bool {
    let node = |n: &str| name_ok(n.strip_prefix(['~', '!']).unwrap_or(n));
    let parts: Vec<&str> = s.split(' ').collect();
    match parts.as_slice() {
        [n] => node(n),
        [n, op, c] => {
            !n.starts_with(['~', '!'])
                && node(n)
                && matches!(*op, "==" | "!=" | "===" | "!==")
                && matches!(
                    *c,
                    "0" | "1" | "b0" | "b1" | "B0" | "B1" | "1'b0" | "1'b1" | "1'B0" | "1'B1"
                )
        }
        _ => false,
    }
}

/// A condition: not empty, no white space at the ends, no control characters, balanced
/// parentheses outside escapes.
fn cond_ok(s: &str) -> bool {
    if s.trim() != s {
        return false;
    }
    let mut depth = 0usize;
    let mut it = s.chars();
    let mut any = false;
    while let Some(c) = it.next() {
        if !plain(c) || c == '"' {
            return false;
        }
        any |= !c.is_whitespace();
        match c {
            '\\' => match it.next() {
                Some(n) if plain(n) => {}
                _ => return false,
            },
            '(' => depth += 1,
            ')' => {
                if depth == 0 {
                    return false;
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    any && depth == 0
}

/// Whether `s` is a condition of a path delay (`COND`, A.1.5, p. 73) that [`write()`] accepts as
/// it stands: for a caller that builds conditions and counts those the writer would refuse.
#[must_use]
pub fn path_condition_ok(s: &str) -> bool {
    cond_ok(s)
}

/// Whether `s` is a timing check condition (A.1.6, p. 73) that [`write()`] accepts as it stands:
/// `node`, `~node`, `!node` or `node == constant`.
#[must_use]
pub fn check_condition_ok(s: &str) -> bool {
    tcond_ok(s)
}

/// A quoted text: only `\"` is an escape inside it and every other special character, the
/// backslash too, loses its meaning (3.2.6, p. 4), so a backslash stands for itself. One at the
/// end would escape the closing quote, which the grammar cannot express otherwise.
fn quoted_ok(s: &str) -> bool {
    s.chars().all(plain) && !s.ends_with('\\')
}

/// Checks the model the way the writer needs it: the first problem found, in file order.
///
/// # Errors
///
/// A [`WriteError`] with the code of the problem: `SDF0001` to `SDF0009`.
pub fn check(sdf: &Sdf) -> Result<(), WriteError> {
    check_header(&sdf.header)?;
    if sdf.cells.is_empty() {
        return fail(SDF0008, "the model has no cell".into());
    }
    let mut singles = false;
    let mut triples = false;
    for cell in &sdf.cells {
        check_cell(cell, &mut singles, &mut triples)?;
    }
    if singles && triples {
        return fail(
            SDF0005,
            "the model has single values and triples; one file holds one of them".into(),
        );
    }
    Ok(())
}

fn check_header(h: &Header) -> Result<(), WriteError> {
    for (what, text) in [
        ("DESIGN", &h.design),
        ("VENDOR", &h.vendor),
        ("PROGRAM", &h.program),
        ("VERSION", &h.program_version),
        ("PROCESS", &h.process),
    ] {
        if let Some(t) = text
            && !quoted_ok(t)
        {
            return fail(
                SDF0006,
                format!("header {what}: a control character or a final backslash in {t:?}"),
            );
        }
    }
    for (what, v) in [("VOLTAGE", &h.voltage), ("TEMPERATURE", &h.temperature)] {
        match v {
            Some(RValue::Empty) => {
                return fail(SDF0007, format!("header {what} has no number"));
            }
            Some(v) => check_value(v, &format!("header {what}"), true, &mut false, &mut false)?,
            None => {}
        }
    }
    Ok(())
}

/// Checks one value: finite, signed or not, a triple with a number. Counts what it saw.
fn check_value(
    v: &RValue,
    ctx: &str,
    signed: bool,
    singles: &mut bool,
    triples: &mut bool,
) -> Result<(), WriteError> {
    let nums: [Option<f64>; 3] = match *v {
        RValue::Empty => return Ok(()),
        RValue::Single(x) => {
            *singles = true;
            [Some(x), None, None]
        }
        RValue::Triple { min, typ, max } => {
            *triples = true;
            if min.is_none() && typ.is_none() && max.is_none() {
                return fail(SDF0007, format!("{ctx}: a triple without a number"));
            }
            [min, typ, max]
        }
    };
    for x in nums.into_iter().flatten() {
        if !x.is_finite() {
            return fail(SDF0001, format!("{ctx}: {x} is not a finite number"));
        }
        if !signed && x < 0.0 {
            return fail(SDF0002, format!("{ctx}: {x} is negative"));
        }
    }
    Ok(())
}

fn check_port(p: &PortSpec, ctx: &str) -> Result<(), WriteError> {
    if name_ok(&p.port) {
        Ok(())
    } else {
        fail(
            SDF0006,
            format!("{ctx}: port name {:?} cannot be written", p.port),
        )
    }
}

fn check_cond(c: &str, ctx: &str) -> Result<(), WriteError> {
    if cond_ok(c) {
        Ok(())
    } else {
        fail(SDF0006, format!("{ctx}: condition {c:?} cannot be written"))
    }
}

fn check_tcond(c: &str, ctx: &str) -> Result<(), WriteError> {
    if tcond_ok(c) {
        Ok(())
    } else {
        fail(
            SDF0006,
            format!(
                "{ctx}: check condition {c:?} is not `node`, `~node`, `!node` or `node == constant`"
            ),
        )
    }
}

/// The sum of the two limits of `SETUPHOLD` and `RECREM` is greater than zero in every corner
/// that has both (5.5.6, p. 46; 5.5.9, p. 48).
fn check_sum(c: &TimingCheck, ctx: &str) -> Result<(), WriteError> {
    let parts = |v: &RValue| match *v {
        RValue::Empty => [None; 3],
        RValue::Single(x) => [Some(x), None, None],
        RValue::Triple { min, typ, max } => [min, typ, max],
    };
    if let [a, b] = c.values.as_slice() {
        for (x, y) in parts(a).into_iter().zip(parts(b)) {
            if let (Some(x), Some(y)) = (x, y)
                && x + y <= 0.0
            {
                return fail(
                    SDF0009,
                    format!("{ctx}: the limits {x} and {y} add up to {}", x + y),
                );
            }
        }
    }
    Ok(())
}

fn check_cell(cell: &Cell, singles: &mut bool, triples: &mut bool) -> Result<(), WriteError> {
    let inst = match &cell.instance {
        Instance::Top => "the top".to_string(),
        Instance::All => "*".to_string(),
        Instance::Path(p) => {
            if !name_ok(p) {
                return fail(SDF0006, format!("instance path {p:?} cannot be written"));
            }
            p.clone()
        }
    };
    if !quoted_ok(&cell.celltype) {
        return fail(
            SDF0006,
            format!(
                "cell type {:?} has a control character or ends in a backslash",
                cell.celltype
            ),
        );
    }
    let at = format!("cell {} instance {inst}", cell.celltype);
    for e in &cell.entries {
        match e {
            Entry::IoPath {
                cond,
                input,
                output,
                values,
            } => {
                let ctx = format!("{at}: IOPATH {} {output}", input.port);
                check_port(input, &ctx)?;
                if !name_ok(output) {
                    return fail(
                        SDF0006,
                        format!("{ctx}: port name {output:?} cannot be written"),
                    );
                }
                if let Some(c) = cond {
                    check_cond(c, &ctx)?;
                }
                check_list(values, &ctx, singles, triples)?;
            }
            Entry::Interconnect { from, to, values } => {
                let ctx = format!("{at}: INTERCONNECT {from} {to}");
                for n in [from, to] {
                    if !name_ok(n) {
                        return fail(SDF0006, format!("{ctx}: port name {n:?} cannot be written"));
                    }
                }
                check_list(values, &ctx, singles, triples)?;
            }
            Entry::Check(c) => check_tchk(c, &at, singles, triples)?,
        }
    }
    Ok(())
}

fn check_list(
    values: &[RValue],
    ctx: &str,
    singles: &mut bool,
    triples: &mut bool,
) -> Result<(), WriteError> {
    if !matches!(values.len(), 1 | 2 | 3 | 6 | 12) {
        return fail(
            SDF0003,
            format!(
                "{ctx}: {} values; a delay list has 1, 2, 3, 6 or 12",
                values.len()
            ),
        );
    }
    for v in values {
        check_value(v, ctx, true, singles, triples)?;
    }
    Ok(())
}

fn check_tchk(
    c: &TimingCheck,
    at: &str,
    singles: &mut bool,
    triples: &mut bool,
) -> Result<(), WriteError> {
    let k = c.kind;
    let ctx = format!("{at}: {} {}", k.keyword(), c.reference.spec.port);
    if k.single_port() == c.data.is_some() {
        return fail(
            SDF0004,
            format!(
                "{ctx}: {} has {} port",
                k.keyword(),
                if k.single_port() { "one" } else { "two" }
            ),
        );
    }
    let port_cond = c.data.as_ref().is_some_and(|d| d.cond.is_some()) || c.reference.cond.is_some();
    if (c.scond.is_some() || c.ccond.is_some()) && !k.signed() {
        return fail(
            SDF0004,
            format!("{ctx}: SCOND and CCOND are only for SETUPHOLD and RECREM"),
        );
    }
    if (c.scond.is_some() || c.ccond.is_some()) && port_cond {
        return fail(
            SDF0004,
            format!("{ctx}: a condition on a port and SCOND or CCOND in one check"),
        );
    }
    for p in c.data.iter().chain(std::iter::once(&c.reference)) {
        check_port(&p.spec, &ctx)?;
        if let Some(cond) = &p.cond {
            check_tcond(cond, &ctx)?;
        }
    }
    for cond in [&c.scond, &c.ccond].into_iter().flatten() {
        check_tcond(cond, &ctx)?;
    }
    if c.values.len() != k.limits() {
        return fail(
            SDF0003,
            format!(
                "{ctx}: {} limits; {} has {}",
                c.values.len(),
                k.keyword(),
                k.limits()
            ),
        );
    }
    for v in &c.values {
        check_value(v, &ctx, k.signed(), singles, triples)?;
    }
    if k.signed() {
        check_sum(c, &ctx)?;
    }
    Ok(())
}

/// Writes `sdf` as SDF 3.0.
///
/// # Errors
///
/// An [`io::Error`] of kind `InvalidData` holding a [`WriteError`] when the model cannot be
/// written (nothing is written then), or the error of `out`.
pub fn write(sdf: &Sdf, out: &mut impl Write) -> io::Result<()> {
    check(sdf)?;
    let exp = sdf.header.timescale.exp10_ps();
    writeln!(out, "(DELAYFILE")?;
    write_header(&sdf.header, out)?;
    for cell in &sdf.cells {
        write_cell(cell, exp, out)?;
    }
    writeln!(out, ")")
}

/// Escapes `name` for an SDF identifier (A.1.7, p. 74): the letters, digits, `_` and `$` as they
/// are, every other printable ASCII character (the dividers `.` and `/`, the brackets of a bus
/// bit, `\`) after a backslash. A character that is not printable ASCII stays as it is, so the
/// writer refuses the name (`SDF0006`) and nothing is written wrong.
#[must_use]
pub fn escape_name(name: &str) -> String {
    let mut o = String::with_capacity(name.len() + 2);
    for c in name.chars() {
        if c.is_ascii_graphic() && !(c.is_ascii_alphanumeric() || matches!(c, '_' | '$')) {
            o.push('\\');
        }
        o.push(c);
    }
    o
}

/// Writes a file cell by cell: [`Writer::new`] writes the header, [`Writer::cell`] one cell,
/// [`Writer::finish`] the end. Each cell is checked as [`check`] checks it, before its first
/// byte; the rule that a file holds single values or triples and not both is kept across the
/// cells; a file without a cell is refused at the end. The bytes are those of [`write()`] for the
/// same cells.
pub struct Writer<W: Write> {
    out: W,
    exp: i32,
    singles: bool,
    triples: bool,
    cells: usize,
}

impl<W: Write> Writer<W> {
    /// Checks `header` and writes it.
    ///
    /// # Errors
    ///
    /// As [`write()`], for the header.
    pub fn new(header: &Header, mut out: W) -> io::Result<Self> {
        check_header(header)?;
        writeln!(out, "(DELAYFILE")?;
        write_header(header, &mut out)?;
        Ok(Self {
            out,
            exp: header.timescale.exp10_ps(),
            singles: false,
            triples: false,
            cells: 0,
        })
    }

    /// Checks `cell` and writes it.
    ///
    /// # Errors
    ///
    /// An [`io::Error`] of kind `InvalidData` holding a [`WriteError`] for a cell that cannot be
    /// written, or `SDF0005` when it mixes single values and triples with the cells before it.
    /// Nothing of the cell is written then.
    pub fn cell(&mut self, cell: &Cell) -> io::Result<()> {
        let (mut singles, mut triples) = (self.singles, self.triples);
        check_cell(cell, &mut singles, &mut triples)?;
        if singles && triples {
            return Err(WriteError {
                code: SDF0005,
                message: "the model has single values and triples; one file holds one of them"
                    .into(),
            }
            .into());
        }
        (self.singles, self.triples) = (singles, triples);
        self.cells += 1;
        write_cell(cell, self.exp, &mut self.out)
    }

    /// Writes the end of the file and gives back `out`.
    ///
    /// # Errors
    ///
    /// `SDF0008` when no cell was written.
    pub fn finish(mut self) -> io::Result<W> {
        if self.cells == 0 {
            return Err(WriteError {
                code: SDF0008,
                message: "the model has no cell".into(),
            }
            .into());
        }
        writeln!(self.out, ")")?;
        Ok(self.out)
    }
}

fn quote(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        if c == '"' {
            o.push('\\');
        }
        o.push(c);
    }
    o.push('"');
    o
}

fn write_header(h: &Header, out: &mut impl Write) -> io::Result<()> {
    writeln!(out, "  (SDFVERSION \"3.0\")")?;
    for (key, v) in [
        ("DESIGN", &h.design),
        ("VENDOR", &h.vendor),
        ("PROGRAM", &h.program),
        ("VERSION", &h.program_version),
    ] {
        if let Some(t) = v {
            writeln!(out, "  ({key} {})", quote(t))?;
        }
    }
    writeln!(out, "  (DIVIDER {})", h.divider.as_char())?;
    if let Some(v) = &h.voltage {
        writeln!(out, "  (VOLTAGE {})", bare(v))?;
    }
    if let Some(t) = &h.process {
        writeln!(out, "  (PROCESS {})", quote(t))?;
    }
    if let Some(v) = &h.temperature {
        writeln!(out, "  (TEMPERATURE {})", bare(v))?;
    }
    writeln!(
        out,
        "  (TIMESCALE {} {})",
        h.timescale.number_text(),
        h.timescale.unit_text()
    )
}

/// A value without parentheses, in its own unit (the header voltage and temperature).
fn bare(v: &RValue) -> String {
    inner(v, 0)
}

/// The text inside the parentheses of a value; `exp` is the exponent of the unit in
/// picoseconds (0 for a value that is not a time).
fn inner(v: &RValue, exp: i32) -> String {
    let n = |x: f64| text_in_unit(x, exp);
    match *v {
        RValue::Empty => String::new(),
        RValue::Single(x) => n(x),
        RValue::Triple { min, typ, max } => {
            let p = |x: Option<f64>| x.map(n).unwrap_or_default();
            format!("{}:{}:{}", p(min), p(typ), p(max))
        }
    }
}

fn rvalue(v: &RValue, exp: i32) -> String {
    format!("({})", inner(v, exp))
}

fn values(vs: &[RValue], exp: i32) -> String {
    vs.iter()
        .map(|v| rvalue(v, exp))
        .collect::<Vec<_>>()
        .join(" ")
}

fn spec(p: &PortSpec) -> String {
    match p.edge {
        Some(e) => format!("({} {})", e.keyword(), p.port),
        None => p.port.clone(),
    }
}

fn tchk_port(p: &PortTchk) -> String {
    match &p.cond {
        Some(c) => format!("(COND {c} {})", spec(&p.spec)),
        None => spec(&p.spec),
    }
}

fn is_check(e: &Entry) -> bool {
    matches!(e, Entry::Check(_))
}

fn write_cell(cell: &Cell, exp: i32, out: &mut impl Write) -> io::Result<()> {
    writeln!(out, "  (CELL")?;
    writeln!(out, "    (CELLTYPE {})", quote(&cell.celltype))?;
    match &cell.instance {
        Instance::Top => writeln!(out, "    (INSTANCE)")?,
        Instance::All => writeln!(out, "    (INSTANCE *)")?,
        Instance::Path(p) => writeln!(out, "    (INSTANCE {p})")?,
    }
    let mut i = 0;
    while i < cell.entries.len() {
        let checks = is_check(&cell.entries[i]);
        let run = cell.entries[i..]
            .iter()
            .take_while(|e| is_check(e) == checks)
            .count();
        if checks {
            writeln!(out, "    (TIMINGCHECK")?;
        } else {
            writeln!(out, "    (DELAY")?;
            writeln!(out, "      (ABSOLUTE")?;
        }
        for e in &cell.entries[i..i + run] {
            write_entry(e, exp, checks, out)?;
        }
        if checks {
            writeln!(out, "    )")?;
        } else {
            writeln!(out, "      )")?;
            writeln!(out, "    )")?;
        }
        i += run;
    }
    writeln!(out, "  )")
}

fn write_entry(e: &Entry, exp: i32, checks: bool, out: &mut impl Write) -> io::Result<()> {
    let pad = if checks { "      " } else { "        " };
    match e {
        Entry::IoPath {
            cond,
            input,
            output,
            values: vs,
        } => {
            let path = format!("(IOPATH {} {output} {})", spec(input), values(vs, exp));
            match cond {
                Some(c) => writeln!(out, "{pad}(COND {c} {path})"),
                None => writeln!(out, "{pad}{path}"),
            }
        }
        Entry::Interconnect {
            from,
            to,
            values: vs,
        } => writeln!(out, "{pad}(INTERCONNECT {from} {to} {})", values(vs, exp)),
        Entry::Check(c) => {
            let mut s = format!("({}", c.kind.keyword());
            if let Some(d) = &c.data {
                s.push(' ');
                s.push_str(&tchk_port(d));
            }
            s.push(' ');
            s.push_str(&tchk_port(&c.reference));
            s.push(' ');
            s.push_str(&values(&c.values, exp));
            if let Some(x) = &c.scond {
                let _ = write!(s, " (SCOND {x})");
            }
            if let Some(x) = &c.ccond {
                let _ = write!(s, " (CCOND {x})");
            }
            s.push(')');
            writeln!(out, "{pad}{s}")
        }
    }
}
