//! Loads Verilog netlists into the database.
//!
//! The load has two parts. The first reads the model and checks everything without a call to
//! the transaction; it reports every error it finds. The second makes the rows, in an order
//! the writer can rely on:
//!
//! - Modules in post-order from the top: children before parents, the children of a module in
//!   the order of their first instance. Modules that the top does not reach follow, each after
//!   its own children, in file order.
//! - Per module: ports in header order (the bits of a vector from the declared msb to lsb),
//!   one bus row per vector port, then the nets of the ports, the wires in declaration order,
//!   the implicit nets in order of first use, and the constant nets at their first use. A
//!   vector wire gets a bus row only when every bit survives the joins, and the bus rows of
//!   wires follow all net rows. Then the instances in file order, each with one pin per pin of
//!   its master, connected or not.
//!
//! An `assign` of a net to a net joins the two nets before any row exists, so no dead rows
//! remain. The joined net keeps the name of the first port, or else of the left side.
//!
//! An instance pin of a library cell keeps the flattened name of the library, such as `A[0]`;
//! only the ports of a module have bit rows.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use hashbrown::{HashMap, HashSet};
use rayon::prelude::*;

use craft_api::diag::Diagnostic;
use craft_core::dsu::Dsu;
use craft_core::id::{LibCellId, ModuleId, NameId, NetId, PortId};
use craft_db::{BusKind, LibSet, MasterRef, PortDir, Txn};

use super::model::{Assign, Bit, Conns, DeclKind, Expr, Instance, Module, Name, Netlist, Sel};
use crate::Span;
use crate::codes::{
    VLG0005, VLG0006, VLG0101, VLG0102, VLG0103, VLG0104, VLG0105, VLG0106, VLG0107, VLG0108,
    VLG0109, VLG0110, VLG0111, VLG0112, VLG0113, VLG0114, VLG0115, VLG0116, VLG0117, VLG0118,
    VLG0119, VLG0120, VLG0121,
};

/// The most net bits, port rows, pin rows and assign bits one load accepts. A larger design is
/// `VLG0006`. The rows of each table are numbered by `u32` IDs and the budget is their sum, so
/// every table of a load that fits it fits its IDs. A small text may have fewer
/// (`row_bound`).
pub const MAX_NET_BITS: u64 = u32::MAX as u64;

/// The rows a load accepts whatever the size of its text.
const FREE_ROWS: u64 = 1 << 26;

/// The rows a load accepts for each byte of its text, above [`FREE_ROWS`].
const ROWS_PER_BYTE: u64 = 8;

/// The most rows a load of `bytes` bytes of text accepts. A range such as `[1048575:0]` names
/// many bits in few bytes, so without a bound that follows the text a small file could ask for
/// all the rows the IDs can number.
fn row_bound(bytes: u64) -> u64 {
    bytes
        .saturating_mul(ROWS_PER_BYTE)
        .saturating_add(FREE_ROWS)
        .min(MAX_NET_BITS)
}

/// The bytes of the texts that `netlists` were read from.
fn text_bytes(netlists: &[Netlist<'_>]) -> u64 {
    let mut texts: Vec<(*const u8, usize)> = netlists
        .iter()
        .flat_map(|n| &n.modules)
        .map(|m| (m.src.as_ptr(), m.src.len()))
        .collect();
    texts.sort_unstable();
    texts.dedup();
    texts.iter().fold(0, |a, t| a.saturating_add(t.1 as u64))
}

/// What a load made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoadSummary {
    /// The top module.
    pub top: ModuleId,
    /// The modules made.
    pub modules: u32,
    /// The instances made.
    pub insts: u32,
    /// The net rows made, constant nets included.
    pub nets: u32,
}

type Diags = Vec<Diagnostic>;

/// Counts the rows of a load against its bound ([`row_bound`]).
struct Budget<'r> {
    used: u64,
    max: u64,
    /// The rows of all modules, when several are checked at a time: each stops when they pass
    /// `max` together.
    all: Option<&'r AtomicU64>,
}

impl Budget<'_> {
    fn charge(&mut self, n: u64, file: &str, span: Span) -> Result<(), Diagnostic> {
        self.used = self.used.saturating_add(n);
        let used = self.all.map_or(self.used, |all| {
            all.fetch_add(n, Ordering::Relaxed).saturating_add(n)
        });
        if used > self.max {
            return Err(Diagnostic::new(
                VLG0006,
                format!(
                    "the design has more than {} net bits, port rows, pin rows and assign bits, the most a load accepts",
                    self.max
                ),
            )
            .at(span.loc(file)));
        }
        Ok(())
    }
}

fn error(
    code: craft_api::diag::Code,
    m: &Module<'_>,
    span: Span,
    msg: impl Into<String>,
) -> Diagnostic {
    Diagnostic::new(code, msg).at(span.loc(&m.file))
}

fn reserved_range_error(m: &Module<'_>, span: Span) -> Diagnostic {
    error(
        VLG0005,
        m,
        span,
        "-2147483648 is reserved by the database for \"no bit\" and cannot be a bound",
    )
}

fn reserved_name_error(m: &Module<'_>, name: Name) -> Diagnostic {
    error(
        VLG0118,
        m,
        name.span,
        format!("`{}` is a reserved net name", m.text(name)),
    )
}

/// A note folded per module: a count and the first place.
#[derive(Default)]
struct Fold {
    count: u64,
    first: Option<Span>,
}

impl Fold {
    fn add(&mut self, n: u64, span: Span) {
        if n > 0 {
            self.count += n;
            self.first.get_or_insert(span);
        }
    }

    fn note(&self, code: craft_api::diag::Code, m: &Module<'_>, what: &str) -> Option<Diagnostic> {
        let span = self.first?;
        Some(
            Diagnostic::new(
                code,
                format!("{} {what} in module `{}`", self.count, m.text(m.name)),
            )
            .at(span.loc(&m.file)),
        )
    }
}

/// One port of a module.
#[derive(Clone)]
struct PortSig {
    name: Box<str>,
    range: Option<(i32, i32)>,
    dir: PortDir,
    width: u32,
    /// The ID of its first bit in the bit table of the module.
    first: u32,
}

/// What a parent needs to know about a module.
#[derive(Default)]
struct ModSig {
    ports: Vec<PortSig>,
    port_ix: HashMap<Box<str>, usize>,
}

#[derive(Clone, Copy)]
struct NetDecl {
    first: u32,
    range: Option<(i32, i32)>,
    width: u32,
    is_port: bool,
}

/// One bit of a connection.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Atom {
    /// A net bit, by ID in the bit table.
    Bit(u32),
    /// A constant; `None` for `x` and `z`.
    Const(Option<bool>),
}

#[derive(Clone, Copy)]
enum Master {
    Module(usize),
    Lib(LibCellId),
}

struct InstPlan {
    /// The instance, by index in its module.
    inst: u32,
    master: Master,
    /// The connected pins by index in the master, ascending, each with the connection (its
    /// index in the instance, see [`conn_expr`]) and the position of the bit of the expression
    /// that it takes: 0 except for a pin of a bus port of a library cell.
    conns: Vec<(usize, u32, usize)>,
}

/// The expression of connection `k` of `inst`.
fn conn_expr(inst: &Instance, k: u32) -> Option<&Expr> {
    match &inst.conns {
        Conns::Named(v) => v.get(k as usize).and_then(|(_, e)| e.as_ref()),
        Conns::Ordered(v) => v.get(k as usize).and_then(Option::as_ref),
    }
}

/// A module that a plan holds: borrowed from the parse models, or read for the load and
/// shared with the plan, so that a plan can be made on one thread and used on another.
#[derive(Clone)]
enum ModRef<'a> {
    Borrowed(&'a Module<'a>),
    Shared(Arc<Module<'a>>),
}

impl<'a> std::ops::Deref for ModRef<'a> {
    type Target = Module<'a>;

    fn deref(&self) -> &Module<'a> {
        match self {
            ModRef::Borrowed(m) => m,
            ModRef::Shared(m) => m,
        }
    }
}

/// The nets and instances of one module, checked.
struct ModPlan<'a> {
    m: ModRef<'a>,
    sig: Arc<ModSig>,
    names: HashMap<&'a str, NetDecl>,
    bit_name: Vec<&'a str>,
    bit_idx: Vec<Option<i32>>,
    /// The vector wires that get a bus row, in declaration order.
    wire_buses: Vec<(&'a str, i32, i32, u32)>,
    supply: Vec<(u32, u32, bool, Span)>,
    parent: Dsu,
    lead: Vec<u32>,
    constant: Vec<Option<bool>>,
    n_port_bits: u32,
    insts: Vec<InstPlan>,
    implicit: Fold,
    joined: Fold,
    xz: Fold,
}

/// The names the database uses for its constant nets.
fn is_reserved(name: &str) -> bool {
    name == "<const0>" || name == "<const1>"
}

/// True when a bound of `range` is the value the database keeps for "no bit".
fn reserved_range(range: Option<(i32, i32)>) -> bool {
    range.is_some_and(|(a, b)| a == i32::MIN || b == i32::MIN)
}

/// The span of the first name or constant in an expression.
fn expr_span(e: &Expr) -> Option<Span> {
    match e {
        Expr::Ref { name, .. } => Some(name.span),
        Expr::Const(c) => Some(c.span),
        Expr::Concat(v) | Expr::Repl(_, v) => v.iter().find_map(expr_span),
    }
}

/// A failure that the checks should have prevented.
struct Internal(String);

impl From<craft_db::DbError> for Internal {
    fn from(e: craft_db::DbError) -> Self {
        Self(e.to_string())
    }
}

impl From<Diagnostic> for Internal {
    fn from(d: Diagnostic) -> Self {
        Self(d.message)
    }
}

impl From<Internal> for Diagnostic {
    fn from(e: Internal) -> Self {
        Diagnostic::new(VLG0121, format!("internal error of the loader: {}", e.0))
    }
}

/// The bit `k` of a range, counted from the msb.
fn bit_at((msb, lsb): (i32, i32), k: u32) -> i32 {
    let v = if msb >= lsb {
        i64::from(msb) - i64::from(k)
    } else {
        i64::from(msb) + i64::from(k)
    };
    i32::try_from(v).unwrap_or(msb)
}

/// The width of a range.
fn range_width(range: Option<(i32, i32)>) -> u32 {
    range.map_or(1, |(a, b)| {
        u32::try_from((i64::from(a) - i64::from(b)).unsigned_abs() + 1).unwrap_or(u32::MAX)
    })
}

/// The plain names (no select) in an expression.
fn plain_refs<'a>(e: &'a Expr, out: &mut Vec<&'a Name>) {
    match e {
        Expr::Ref { name, sel: None } => out.push(name),
        Expr::Ref { .. } | Expr::Const(_) => {}
        Expr::Concat(v) | Expr::Repl(_, v) => v.iter().for_each(|x| plain_refs(x, out)),
    }
}

/// The number of `x` and `z` bits of an expression and the span of the first constant that
/// has one.
fn xz_bits(e: &Expr) -> (u64, Option<Span>) {
    match e {
        Expr::Ref { .. } => (0, None),
        Expr::Const(c) => {
            let n = c
                .value
                .iter()
                .filter(|b| matches!(b, Bit::X | Bit::Z))
                .count() as u64;
            (n, (n > 0).then_some(c.span))
        }
        Expr::Concat(v) => sum_xz(v, 1),
        Expr::Repl(n, v) => sum_xz(v, u64::from(*n)),
    }
}

fn sum_xz(v: &[Expr], times: u64) -> (u64, Option<Span>) {
    let mut n = 0;
    let mut span = None;
    for x in v {
        let (c, s) = xz_bits(x);
        n += c;
        span = span.or(s);
    }
    (n.saturating_mul(times), span)
}

/// A connection of an instance: the pin index, the expression if any, the span, the position of
/// the bit of the expression that the pin takes, the width the expression must have and the
/// index of the connection in the instance.
type ConnPair<'e> = (usize, Option<&'e Expr>, Span, usize, Option<u64>, u32);

type PortSlot = Option<(DeclKind, Option<(i32, i32)>)>;

/// The header ports by name and the direction declaration of each, checked.
fn port_slots<'a>(m: &'a Module<'a>, errs: &mut Diags) -> (HashMap<&'a str, usize>, Vec<PortSlot>) {
    let mut header: HashMap<&str, usize> = HashMap::new();
    for (i, port) in m.ports.iter().enumerate() {
        if header.insert(m.text(*port), i).is_some() {
            errs.push(error(
                VLG0107,
                m,
                port.span,
                format!("port `{}` is listed twice", m.text(*port)),
            ));
        }
    }
    let mut slots: Vec<PortSlot> = vec![None; m.ports.len()];
    for d in &m.decls {
        if !matches!(d.kind, DeclKind::Input | DeclKind::Output | DeclKind::Inout) {
            continue;
        }
        for n in &d.names {
            match header.get(m.text(*n)) {
                None => errs.push(error(
                    VLG0103,
                    m,
                    n.span,
                    format!(
                        "`{}` has a direction but is not in the port list",
                        m.text(*n)
                    ),
                )),
                Some(&i) if slots[i].is_some() => errs.push(error(
                    VLG0107,
                    m,
                    n.span,
                    format!("port `{}` is declared twice", m.text(*n)),
                )),
                Some(&i) => slots[i] = Some((d.kind, d.range)),
            }
        }
    }
    (header, slots)
}

/// Everything a module needs from the other modules and the library set.
struct Ctx<'l> {
    mod_index: HashMap<Box<str>, usize>,
    sigs: Vec<Arc<ModSig>>,
    libs: &'l LibSet,
}

/// The pin indices by name of the library cells a module has looked up.
type LibPins<'l> = HashMap<u32, HashMap<&'l str, usize>>;

impl<'l> Ctx<'l> {
    fn lib_pin(&self, pins: &mut LibPins<'l>, cell: LibCellId, name: &str) -> Option<usize> {
        let libs = self.libs;
        pins.entry(cell.raw())
            .or_insert_with(|| {
                libs.master(cell)
                    .pins
                    .iter()
                    .enumerate()
                    .map(|(i, p)| (p.name.as_str(), i))
                    .collect()
            })
            .get(name)
            .copied()
    }

    /// The pins of a bus port of a library cell, most significant bit first, so the first
    /// takes the first bit of a connection. A cell built from Liberty carries the order its
    /// `type` group declares (`bit_from` is the most significant bit, Liberty Reference
    /// Manual R-2020.09 p91). A cell without a declared bus (made from LEF alone) takes the
    /// pins `name[n]` from the highest number `n` to the lowest, like a Verilog port `[hi:lo]`;
    /// the numbers must be a whole range.
    fn lib_bus(&self, cell: LibCellId, name: &str) -> Option<Vec<usize>> {
        let master = self.libs.master(cell);
        if let Some(b) = master.buses.iter().find(|b| b.name == name) {
            return Some(b.pins.iter().map(|&i| usize::from(i)).collect());
        }
        let mut pins: Vec<(u32, usize)> = Vec::new();
        for (i, p) in master.pins.iter().enumerate() {
            let n = p
                .name
                .strip_prefix(name)
                .and_then(|r| r.strip_prefix('['))
                .and_then(|r| r.strip_suffix(']'))
                .and_then(|r| r.parse::<u32>().ok());
            if let Some(n) = n {
                pins.push((n, i));
            }
        }
        pins.sort_unstable_by_key(|p| std::cmp::Reverse(p.0));
        let whole = pins.windows(2).all(|w| w[0].0 == w[1].0 + 1);
        (whole && !pins.is_empty()).then(|| pins.into_iter().map(|p| p.1).collect())
    }
}

impl<'a> ModPlan<'a> {
    fn alloc(&mut self, name: &'a str, range: Option<(i32, i32)>, is_port: bool) -> NetDecl {
        let width = range_width(range);
        let first = u32::try_from(self.bit_name.len()).unwrap_or(u32::MAX);
        for k in 0..width {
            self.bit_name.push(name);
            self.bit_idx.push(range.map(|r| bit_at(r, k)));
        }
        let d = NetDecl {
            first,
            range,
            width,
            is_port,
        };
        self.names.insert(name, d);
        d
    }

    /// The ports and declared nets of a module.
    fn declare(mr: ModRef<'a>, bud: &mut Budget, errs: &mut Diags) -> Result<Self, Diagnostic> {
        let held = mr.clone();
        let m = &*held;
        let mut p = ModPlan {
            m: mr,
            sig: Arc::new(ModSig {
                ports: vec![],
                port_ix: HashMap::new(),
            }),
            names: HashMap::new(),
            bit_name: vec![],
            bit_idx: vec![],
            wire_buses: vec![],
            supply: vec![],
            parent: Dsu::default(),
            lead: vec![],
            constant: vec![],
            n_port_bits: 0,
            insts: vec![],
            implicit: Fold::default(),
            joined: Fold::default(),
            xz: Fold::default(),
        };
        let (header, slots) = port_slots(m, errs);
        let mut ports = Vec::new();
        let mut done: HashSet<&str> = HashSet::new();
        for port in &m.ports {
            if !done.insert(m.text(*port)) {
                continue;
            }
            let Some((kind, range)) = slots[header[m.text(*port)]] else {
                errs.push(error(
                    VLG0103,
                    m,
                    port.span,
                    format!("port `{}` has no direction declaration", m.text(*port)),
                ));
                continue;
            };
            let dir = match kind {
                DeclKind::Input => PortDir::Input,
                DeclKind::Output => PortDir::Output,
                _ => PortDir::Inout,
            };
            if reserved_range(range) {
                errs.push(reserved_range_error(m, port.span));
                continue;
            }
            if is_reserved(m.text(*port)) {
                errs.push(reserved_name_error(m, *port));
            }
            let width = range_width(range);
            bud.charge(2 * u64::from(width), &m.file, port.span)?;
            let d = p.alloc(m.text(*port), range, true);
            ports.push(PortSig {
                name: m.text(*port).into(),
                range,
                dir,
                width,
                first: d.first,
            });
        }
        p.n_port_bits = u32::try_from(p.bit_name.len()).unwrap_or(u32::MAX);
        let mut port_ix = HashMap::new();
        for (i, s) in ports.iter().enumerate() {
            port_ix.insert(s.name.clone(), i);
        }
        p.sig = Arc::new(ModSig { ports, port_ix });
        p.declare_nets(bud, errs)?;
        Ok(p)
    }
}

impl ModPlan<'_> {
    /// The wires and supply nets of a module.
    fn declare_nets(&mut self, bud: &mut Budget, errs: &mut Diags) -> Result<(), Diagnostic> {
        let mr = self.m.clone();
        let m = &*mr;
        let mut redeclared: HashSet<&str> = HashSet::new();
        for d in &m.decls {
            let value = match d.kind {
                DeclKind::Wire => None,
                DeclKind::Supply0 => Some(false),
                DeclKind::Supply1 => Some(true),
                _ => continue,
            };
            if reserved_range(d.range) {
                errs.push(reserved_range_error(
                    m,
                    d.names.first().map_or(m.name.span, |n| n.span),
                ));
                continue;
            }
            for n in &d.names {
                if is_reserved(m.text(*n)) {
                    errs.push(reserved_name_error(m, *n));
                }
                let first = if let Some(old) = self.names.get(m.text(*n)).copied() {
                    if old.is_port && old.range == d.range && redeclared.insert(m.text(*n)) {
                        old.first
                    } else {
                        errs.push(error(
                            VLG0107,
                            m,
                            n.span,
                            format!("`{}` is declared twice", m.text(*n)),
                        ));
                        continue;
                    }
                } else {
                    bud.charge(u64::from(range_width(d.range)), &m.file, n.span)?;
                    let first = self.alloc(m.text(*n), d.range, false).first;
                    if let Some((msb, lsb)) = d.range {
                        self.wire_buses.push((m.text(*n), msb, lsb, first));
                    }
                    first
                };
                if let Some(v) = value {
                    self.supply.push((first, range_width(d.range), v, n.span));
                }
            }
        }
        Ok(())
    }
}

impl ModPlan<'_> {
    /// The bits a reference names: the ID of the first and the count.
    fn resolve(&self, name: Name, sel: Option<Sel>) -> Result<(u32, u32), Diagnostic> {
        let mr = self.m.clone();
        let m = &*mr;
        let bad = |msg: String| error(VLG0115, m, name.span, msg);
        let Some(d) = self.names.get(m.text(name)) else {
            let why = if m.nettype_none {
                " and `default_nettype none` is in effect"
            } else {
                ""
            };
            return Err(error(
                VLG0103,
                &self.m,
                name.span,
                format!("`{}` is not declared{why}", m.text(name)),
            ));
        };
        let Some((msb, _)) = d.range else {
            return match sel {
                None => Ok((d.first, d.width)),
                Some(_) => Err(bad(format!(
                    "`{}` is a scalar and cannot be selected",
                    m.text(name)
                ))),
            };
        };
        let offset = |i: i32| -> Result<u32, Diagnostic> {
            u32::try_from((i64::from(msb) - i64::from(i)).unsigned_abs())
                .ok()
                .filter(|o| *o < d.width && bit_at(d.range.unwrap_or((msb, msb)), *o) == i)
                .ok_or_else(|| {
                    bad(format!(
                        "bit {i} is outside the range of `{}` ({}:{})",
                        m.text(name),
                        msb,
                        d.range.map_or(msb, |r| r.1)
                    ))
                })
        };
        match sel {
            None => Ok((d.first, d.width)),
            Some(Sel::Bit(i)) => Ok((d.first + offset(i)?, 1)),
            Some(Sel::Part(a, b)) => {
                let (oa, ob) = (offset(a)?, offset(b)?);
                if oa > ob {
                    return Err(bad(format!(
                        "the select [{a}:{b}] of `{}` goes against its declared direction",
                        m.text(name)
                    )));
                }
                Ok((d.first + oa, ob - oa + 1))
            }
        }
    }

    /// The width of an expression, without expanding it.
    fn width(&self, e: &Expr) -> Result<u64, Diagnostic> {
        match e {
            Expr::Ref { name, sel } => Ok(u64::from(self.resolve(*name, *sel)?.1)),
            Expr::Const(c) => Ok(c.value.len() as u64),
            Expr::Concat(v) => v.iter().try_fold(0u64, |a, x| {
                Ok::<_, Diagnostic>(a.saturating_add(self.width(x)?))
            }),
            Expr::Repl(n, v) => {
                let inner = v.iter().try_fold(0u64, |a, x| {
                    Ok::<_, Diagnostic>(a.saturating_add(self.width(x)?))
                })?;
                Ok(inner.saturating_mul(u64::from(*n)))
            }
        }
    }

    /// The bits of an expression, most significant first. Check the width first.
    fn atoms(&self, e: &Expr, out: &mut Vec<Atom>) -> Result<(), Diagnostic> {
        match e {
            Expr::Ref { name, sel } => {
                let (first, n) = self.resolve(*name, *sel)?;
                out.extend((first..first + n).map(Atom::Bit));
            }
            Expr::Const(c) => out.extend(c.value.iter().map(|b| {
                Atom::Const(match b {
                    Bit::Zero => Some(false),
                    Bit::One => Some(true),
                    Bit::X | Bit::Z => None,
                })
            })),
            Expr::Concat(v) => {
                for x in v {
                    self.atoms(x, out)?;
                }
            }
            Expr::Repl(n, v) => {
                let mut inner = Vec::new();
                for x in v {
                    self.atoms(x, &mut inner)?;
                }
                for _ in 0..*n {
                    out.extend_from_slice(&inner);
                }
            }
        }
        Ok(())
    }

    /// The net bits on the left of an `assign`.
    fn lhs_bits(&self, e: &Expr, out: &mut Vec<u32>) -> Result<(), Diagnostic> {
        match e {
            Expr::Ref { name, sel } => {
                let (first, n) = self.resolve(*name, *sel)?;
                out.extend(first..first + n);
                Ok(())
            }
            Expr::Concat(v) => v.iter().try_for_each(|x| self.lhs_bits(x, out)),
            Expr::Const(c) => Err(error(
                VLG0110,
                &self.m,
                c.span,
                "the left side of an `assign` must be a net, not a constant",
            )),
            Expr::Repl(..) => Err(error(
                VLG0110,
                &self.m,
                expr_span(e).unwrap_or(self.m.name.span),
                "the left side of an `assign` must be nets, not a replication",
            )),
        }
    }

    fn conflict(&self, bit: u32, span: Span) -> Diagnostic {
        error(
            VLG0119,
            &self.m,
            span,
            format!(
                "net `{}` is tied to both 0 and 1",
                self.bit_name[bit as usize]
            ),
        )
    }

    /// Joins the nets of two bits. The first keeps its name unless a port outranks it.
    fn join(&mut self, a: u32, b: u32, span: Span) -> Result<(), Diagnostic> {
        let (ra, rb) = (self.parent.find(a), self.parent.find(b));
        if ra == rb {
            return Ok(());
        }
        let (ca, cb) = (self.constant[ra as usize], self.constant[rb as usize]);
        if ca.is_some() && cb.is_some() && ca != cb {
            return Err(self.conflict(a, span));
        }
        let (la, lb) = (self.lead[ra as usize], self.lead[rb as usize]);
        let p = self.n_port_bits;
        let lead = match (la < p, lb < p) {
            (true, true) => la.min(lb),
            (false, true) => lb,
            _ => la,
        };
        self.parent.union_keep(ra, rb);
        self.lead[ra as usize] = lead;
        self.constant[ra as usize] = ca.or(cb);
        self.joined.add(1, span);
        Ok(())
    }

    fn tie(&mut self, bit: u32, value: bool, span: Span) -> Result<(), Diagnostic> {
        let r = self.parent.find(bit) as usize;
        match self.constant[r] {
            Some(v) if v != value => Err(self.conflict(bit, span)),
            _ => {
                self.constant[r] = Some(value);
                Ok(())
            }
        }
    }

    /// Makes one-bit nets for the undeclared names of connections and of the left sides of
    /// `assign`, in order of first use.
    fn implicit_nets(&mut self, bud: &mut Budget, errs: &mut Diags) -> Result<(), Diagnostic> {
        let mr = self.m.clone();
        let m = &*mr;
        let mut refs = Vec::new();
        for i in &m.insts {
            match &i.conns {
                Conns::Named(v) => v
                    .iter()
                    .filter_map(|c| c.1.as_ref())
                    .for_each(|e| plain_refs(e, &mut refs)),
                Conns::Ordered(v) => v.iter().flatten().for_each(|e| plain_refs(e, &mut refs)),
            }
        }
        for a in &m.assigns {
            plain_refs(&a.lhs, &mut refs);
        }
        let mut firsts: HashMap<&str, Span> = HashMap::new();
        for r in refs {
            if !self.names.contains_key(m.text(*r)) {
                firsts
                    .entry(m.text(*r))
                    .and_modify(|s| {
                        if r.span.start < s.start {
                            *s = r.span;
                        }
                    })
                    .or_insert(r.span);
            }
        }
        let mut firsts: Vec<(&str, Span)> = firsts.into_iter().collect();
        firsts.sort_by_key(|(_, s)| s.start);
        for (name, span) in firsts {
            if m.nettype_none {
                continue;
            }
            if is_reserved(name) {
                errs.push(error(
                    VLG0118,
                    m,
                    span,
                    format!("`{name}` is a reserved net name"),
                ));
            }
            bud.charge(1, &m.file, span)?;
            self.alloc(name, None, false);
            self.implicit.add(1, span);
        }
        Ok(())
    }

    fn plan_body<'l>(
        &mut self,
        ctx: &Ctx<'l>,
        pins: &mut LibPins<'l>,
        bud: &mut Budget,
        errs: &mut Diags,
    ) -> Result<(), Diagnostic> {
        let mr = self.m.clone();
        let m = &*mr;
        self.implicit_nets(bud, errs)?;
        let n = self.bit_name.len();
        let count = u32::try_from(n).unwrap_or(u32::MAX);
        self.parent = Dsu::new(n);
        self.lead = (0..count).collect();
        self.constant = vec![None; n];
        for (first, width, v, span) in std::mem::take(&mut self.supply) {
            for b in first..first + width {
                if let Err(e) = self.tie(b, v, span) {
                    errs.push(e);
                }
            }
        }
        let mut names: HashSet<&str> = HashSet::new();
        for (inst, at) in m.insts.iter().zip(0u32..) {
            if self.names.contains_key(m.text(inst.name)) {
                errs.push(error(
                    VLG0107,
                    m,
                    inst.name.span,
                    format!("instance `{}` has the name of a net", m.text(inst.name)),
                ));
            }
            if !names.insert(m.text(inst.name)) {
                errs.push(error(
                    VLG0107,
                    m,
                    inst.name.span,
                    format!("instance `{}` is declared twice", m.text(inst.name)),
                ));
            }
            if let Some(plan) = self.plan_inst(inst, at, ctx, pins, bud, errs)? {
                self.insts.push(plan);
            }
        }
        for a in &m.assigns {
            if let Err(e) = self.plan_assign(a, bud) {
                if e.code() == VLG0006 {
                    return Err(e);
                }
                errs.push(e);
            }
        }
        Ok(())
    }

    fn plan_assign(&mut self, a: &Assign, bud: &mut Budget) -> Result<(), Diagnostic> {
        let mr = self.m.clone();
        let m = &*mr;
        let span = expr_span(&a.lhs).unwrap_or(m.name.span);
        let (wl, wr) = (self.width(&a.lhs)?, self.width(&a.rhs)?);
        if wl != wr {
            return Err(error(
                VLG0104,
                m,
                span,
                format!("the sides of an `assign` are {wl} and {wr} bits wide"),
            ));
        }
        bud.charge(wl, &m.file, span)?;
        let mut lhs = Vec::new();
        self.lhs_bits(&a.lhs, &mut lhs)?;
        let mut rhs = Vec::new();
        self.atoms(&a.rhs, &mut rhs)?;
        let mut xz = 0;
        for (l, r) in lhs.into_iter().zip(rhs) {
            match r {
                Atom::Bit(r) => self.join(l, r, span)?,
                Atom::Const(Some(v)) => self.tie(l, v, span)?,
                Atom::Const(None) => xz += 1,
            }
        }
        self.xz.add(xz, span);
        Ok(())
    }

    /// The connections of an instance as (pin index, expression, span), unsorted. `None`
    /// when a connection kind is wrong for the master.
    fn conn_pairs<'e, 'l>(
        &self,
        inst: &'e Instance,
        master: Master,
        sig: Option<&ModSig>,
        ctx: &Ctx<'l>,
        pins: &mut LibPins<'l>,
        errs: &mut Diags,
    ) -> Option<Vec<ConnPair<'e>>> {
        let mr = self.m.clone();
        let m = &*mr;
        let mname = m.text(inst.master);
        let pin_count = match master {
            Master::Module(i) => ctx.sigs[i].ports.len(),
            Master::Lib(c) => ctx.libs.master(c).pins.len(),
        };
        let mut pairs: Vec<ConnPair<'e>> = Vec::new();
        match &inst.conns {
            Conns::Named(v) => {
                // The first pin of each bus that is connected already.
                let mut buses: HashMap<&str, usize> = HashMap::new();
                for ((pin, e), k) in v.iter().zip(0u32..) {
                    let ix = match (sig, master) {
                        (Some(s), _) => s.port_ix.get(m.text(*pin)).copied(),
                        (None, Master::Lib(c)) => ctx.lib_pin(pins, c, m.text(*pin)),
                        (None, Master::Module(_)) => None,
                    };
                    let Some(ix) = ix else {
                        // A second connection is one error, with one pin of the bus, so its
                        // bits are not listed again.
                        if let Some(&ix) = buses.get(m.text(*pin)) {
                            pairs.push((ix, e.as_ref(), pin.span, 0, None, k));
                            continue;
                        }
                        if let (None, Master::Lib(c)) = (sig, master)
                            && let Some(bus) = ctx.lib_bus(c, m.text(*pin))
                        {
                            if let Some(&first) = bus.first() {
                                buses.insert(m.text(*pin), first);
                            }
                            let width = bus.len() as u64;
                            for (b, ix) in bus.into_iter().enumerate() {
                                pairs.push((ix, e.as_ref(), pin.span, b, Some(width), k));
                            }
                            continue;
                        }
                        errs.push(error(
                            VLG0102,
                            m,
                            pin.span,
                            format!("`{mname}` has no pin `{}`", m.text(*pin)),
                        ));
                        continue;
                    };
                    pairs.push((ix, e.as_ref(), pin.span, 0, None, k));
                }
            }
            Conns::Ordered(v) => {
                if sig.is_none() {
                    errs.push(error(
                        VLG0105,
                        m,
                        inst.name.span,
                        format!(
                            "instance `{}` of library cell `{mname}` connects by position, \
                             and library cells have no pin order",
                            m.text(inst.name)
                        ),
                    ));
                    return None;
                }
                if v.len() > pin_count {
                    errs.push(error(
                        VLG0102,
                        m,
                        inst.name.span,
                        format!(
                            "instance `{}` has {} connections and `{mname}` has {pin_count} ports",
                            m.text(inst.name),
                            v.len()
                        ),
                    ));
                    return None;
                }
                for ((i, e), k) in v.iter().enumerate().zip(0u32..) {
                    pairs.push((i, e.as_ref(), inst.name.span, 0, None, k));
                }
            }
        }
        Some(pairs)
    }

    fn plan_inst<'l>(
        &mut self,
        inst: &Instance,
        at: u32,
        ctx: &Ctx<'l>,
        pins: &mut LibPins<'l>,
        bud: &mut Budget,
        errs: &mut Diags,
    ) -> Result<Option<InstPlan>, Diagnostic> {
        let mr = self.m.clone();
        let m = &*mr;
        let mname = m.text(inst.master);
        let master = if let Some(&i) = ctx.mod_index.get(mname) {
            Master::Module(i)
        } else if let Some(c) = ctx.libs.cell(mname) {
            Master::Lib(c)
        } else {
            errs.push(error(
                VLG0101,
                m,
                inst.master.span,
                format!(
                    "`{mname}` (master of instance `{}`) is neither a module nor a library cell",
                    m.text(inst.name)
                ),
            ));
            return Ok(None);
        };
        let (pin_count, sig) = match master {
            Master::Module(i) => (ctx.sigs[i].ports.len(), Some(Arc::clone(&ctx.sigs[i]))),
            Master::Lib(c) => (ctx.libs.master(c).pins.len(), None),
        };
        let rows = sig.as_ref().map_or(pin_count as u64, |s| {
            s.ports.iter().map(|p| u64::from(p.width)).sum()
        });
        bud.charge(rows, &m.file, inst.name.span)?;
        let Some(mut pairs) = self.conn_pairs(inst, master, sig.as_deref(), ctx, pins, errs) else {
            return Ok(None);
        };
        pairs.sort_by_key(|p| p.0);
        let mut conns = Vec::new();
        let mut last = None;
        for (ix, e, span, bit, bus_width, k) in pairs {
            if last == Some(ix) {
                errs.push(error(
                    VLG0120,
                    m,
                    span,
                    format!(
                        "a pin of instance `{}` is connected twice",
                        m.text(inst.name)
                    ),
                ));
                continue;
            }
            last = Some(ix);
            let Some(e) = e else { continue };
            let want = bus_width
                .unwrap_or_else(|| sig.as_ref().map_or(1, |s| u64::from(s.ports[ix].width)));
            match self.width(e) {
                Err(d) => errs.push(d),
                // One error for a bus connection, with its first pin.
                Ok(w) if w != want && bit != 0 => {}
                Ok(w) if w != want => errs.push(error(
                    VLG0104,
                    m,
                    span,
                    format!("the connection is {w} bits wide and the pin is {want}"),
                )),
                Ok(_) => {
                    // The bits of a bus connection count once, with the first pin of the bus.
                    if bit == 0 {
                        let (n, s) = xz_bits(e);
                        if let Some(s) = s {
                            self.xz.add(n, s);
                        }
                    }
                    conns.push((ix, k, bit));
                }
            }
        }
        Ok(Some(InstPlan {
            inst: at,
            master,
            conns,
        }))
    }
}

/// Loads `netlists` into the empty design of `txn` and sets the top module.
///
/// `top` names the top module. Without it the top is the one module that no other module
/// instantiates. Every check runs before the first call on `txn`, so on error the transaction
/// is untouched. The notes are folded per module.
///
/// # Errors
///
/// The diagnostics of every error found: `VLG0005`, `VLG0101` to `VLG0111`, `VLG0115`,
/// `VLG0117` to `VLG0120`, and `VLG0006` when the design has more net bits, port rows, pin rows
/// and assign bits than a load of its text accepts: 2^26 and 8 for each byte, at most
/// [`MAX_NET_BITS`]. The cycle check (`VLG0108`) and the choice of
/// the top module (`VLG0106`) run only when no other error exists. A failed `Txn` call, which
/// the checks should prevent, is `VLG0121`.
pub fn load(
    netlists: &[Netlist<'_>],
    top: Option<&str>,
    txn: &mut Txn,
) -> Result<(LoadSummary, Diags), Diags> {
    load_with(netlists, top, txn, row_bound(text_bytes(netlists)))
}

fn load_with(
    netlists: &[Netlist<'_>],
    top: Option<&str>,
    txn: &mut Txn,
    max_bits: u64,
) -> Result<(LoadSummary, Diags), Diags> {
    let mods = InMemory(netlists.iter().flat_map(|n| &n.modules).collect());
    load_from(&mods, None, top, txn, max_bits, None)
}

/// One Verilog file for [`load_texts`].
pub struct Text<'t> {
    /// The name of the file in diagnostics and in the modules.
    pub file: &'t str,
    /// The text.
    pub bytes: &'t [u8],
    /// Gives back the pages of a range of `bytes` the load has gone past, for a mapped text.
    pub release: Option<&'t (dyn Fn(std::ops::Range<usize>) + Sync)>,
}

/// Reads the Verilog files `texts` and loads them, as [`craft_verilog::read()`] for each file and
/// then [`load`] do, with the same design and the same diagnostics: the notes of the reads in
/// file order, then those of the load.
///
/// The modules are read a batch at a time, a few times over, and each batch is freed once it
/// was used, so the parse trees of the whole netlist are never in memory at once. With
/// `scratch` the large tables of the design are moved to a file there as they grow
/// ([`Txn::spill`]). A text with a directive, or one that does not read in parts (an error,
/// notes or constants past the bounds of the reader), is read whole, as [`craft_verilog::read()`]
/// reads it.
///
/// # Errors
///
/// The errors of the reads, with the notes of the files that read, or the notes of the reads
/// and the errors of [`load`].
pub fn load_texts(
    texts: &[Text<'_>],
    top: Option<&str>,
    txn: &mut Txn,
    scratch: Option<&std::path::Path>,
) -> Result<(LoadSummary, Diags), Diags> {
    let max = row_bound(texts.iter().map(|t| t.bytes.len() as u64).sum());
    let libs = txn.design().libs.clone();
    if let Some(libs) = libs
        && let Some((src, mut diags, heads)) = TextModules::new(texts, &libs, max)
    {
        return match load_from(&src, Some(heads), top, txn, max, scratch) {
            Ok((s, d)) => {
                diags.extend(d);
                Ok((s, diags))
            }
            Err(e) => {
                diags.extend(e);
                Err(diags)
            }
        };
    }
    let mut diags = Diags::new();
    let mut netlists = Vec::new();
    let mut failed = false;
    for t in texts {
        match craft_verilog::read_in(t.bytes, t.file, &|n, each| {
            (0..n).into_par_iter().for_each(each);
        }) {
            Ok((nl, d)) => {
                diags.extend(d);
                netlists.push(nl);
            }
            Err(d) => {
                failed = true;
                diags.extend(d);
            }
        }
    }
    if failed {
        return Err(diags);
    }
    match load_with(&netlists, top, txn, max) {
        Ok((s, d)) => {
            diags.extend(d);
            Ok((s, diags))
        }
        Err(e) => {
            diags.extend(e);
            Err(diags)
        }
    }
}

/// The modules a load reads, numbered in file order over all files; `'s` is the life of their
/// text.
trait Modules<'s>: Sync {
    /// The number of modules.
    fn count(&self) -> usize;
    /// The bytes of text of module `i`, which bound the modules held at a time; 0 for a module
    /// that is in memory anyway.
    fn weight(&self, i: usize) -> u64;
    /// The modules `ids`, in that order; `None` when they cannot be read. A text source reads
    /// them on the thread pool when there is more than one.
    fn take(&self, ids: &[usize]) -> Option<Vec<ModRef<'s>>>;
    /// Gives back what holds the text of the modules `ids`, which the load is done with.
    fn release(&self, _ids: &[usize]) {}
}

/// Modules read before the load.
struct InMemory<'n>(Vec<&'n Module<'n>>);

impl<'n> Modules<'n> for InMemory<'n> {
    fn count(&self) -> usize {
        self.0.len()
    }

    fn weight(&self, _: usize) -> u64 {
        0
    }

    fn take(&self, ids: &[usize]) -> Option<Vec<ModRef<'n>>> {
        Some(ids.iter().map(|&i| ModRef::Borrowed(self.0[i])).collect())
    }
}

/// Modules read from their text when they are used, one module per part of each text.
struct TextModules<'t> {
    texts: &'t [Text<'t>],
    outlines: Vec<craft_verilog::Outline>,
    /// The text and the part of each module.
    parts: Vec<(usize, usize)>,
}

impl<'t> TextModules<'t> {
    /// The modules of `texts`, the notes of their reads and the heads of the modules, checked
    /// against `max` rows; `None` when a text must be read whole.
    fn new(texts: &'t [Text<'t>], libs: &LibSet, max: u64) -> Option<(Self, Diags, Vec<Head>)> {
        let mut outlines = Vec::new();
        let mut parts = Vec::new();
        for (t, text) in texts.iter().enumerate() {
            let o = craft_verilog::outline(text.bytes, text.file).ok()?;
            if o.parts() == 0 {
                return None;
            }
            parts.extend((0..o.parts()).map(|k| (t, k)));
            outlines.push(o);
        }
        let src = TextModules {
            texts,
            outlines,
            parts,
        };
        // A first read of every part, for the notes and the errors of the reader, and the
        // heads of the modules.
        let all: Vec<usize> = (0..src.count()).collect();
        let rows = AtomicU64::new(0);
        let consts: Vec<craft_verilog::ConstBits> = texts
            .iter()
            .map(|_| craft_verilog::ConstBits::default())
            .collect();
        let read = each_bounded(&|i| src.weight(i), &all, &|i| {
            let (m, n) = src.read(i, &consts[src.parts[i].0])?;
            let head = match &m[..] {
                [m] => Some((n, Head::of(m, libs, (&rows, max)))),
                _ => None,
            };
            drop(m);
            src.release_one(i);
            head
        })?;
        let mut notes: Vec<Vec<craft_verilog::PartNotes>> =
            texts.iter().map(|_| Vec::new()).collect();
        let mut heads = Vec::with_capacity(read.len());
        for (&(t, _), (n, h)) in src.parts.iter().zip(read) {
            notes[t].push(n);
            heads.push(h);
        }
        let mut diags = Diags::new();
        for ((text, o), n) in texts.iter().zip(&src.outlines).zip(notes) {
            diags.extend(craft_verilog::finish_parts(text.bytes, text.file, o, n)?);
        }
        Some((src, diags, heads))
    }

    fn read(&self, i: usize, consts: &craft_verilog::ConstBits) -> Option<craft_verilog::Part<'t>> {
        let (t, k) = self.parts[i];
        let text = &self.texts[t];
        craft_verilog::read_part(text.bytes, text.file, &self.outlines[t], k, consts)
    }

    fn range(&self, i: usize) -> std::ops::Range<usize> {
        let (t, k) = self.parts[i];
        self.outlines[t].range(k)
    }

    /// Gives back the pages of the text of module `i`.
    fn release_one(&self, i: usize) {
        if let Some(release) = self.texts[self.parts[i].0].release {
            release(self.range(i));
        }
    }

    /// Module `i` alone.
    fn one(&self, i: usize) -> Option<Module<'t>> {
        let [m] =
            <[Module<'t>; 1]>::try_from(self.read(i, &craft_verilog::ConstBits::default())?.0)
                .ok()?;
        Some(m)
    }
}

impl<'t> Modules<'t> for TextModules<'t> {
    fn count(&self) -> usize {
        self.parts.len()
    }

    fn weight(&self, i: usize) -> u64 {
        self.range(i).len() as u64
    }

    fn take(&self, ids: &[usize]) -> Option<Vec<ModRef<'t>>> {
        let one = |i: usize| self.one(i).map(|m| ModRef::Shared(Arc::new(m)));
        if let [i] = ids {
            one(*i).map(|m| vec![m])
        } else {
            ids.par_iter().map(|&i| one(i)).collect()
        }
    }

    fn release(&self, ids: &[usize]) {
        for &i in ids {
            self.release_one(i);
        }
    }
}

/// The text a batch of modules holds at most, unless one module has more.
const BATCH_BYTES: u64 = if cfg!(test) { 1 } else { 256 << 20 };

/// `ids` cut into runs of at most [`BATCH_BYTES`] of text each, or of one module.
fn batches<'i>(weight: &dyn Fn(usize) -> u64, ids: &'i [usize]) -> Vec<&'i [usize]> {
    let mut out = Vec::new();
    let (mut from, mut w) = (0, 0u64);
    for (k, &i) in ids.iter().enumerate() {
        let wi = weight(i);
        if k > from && w.saturating_add(wi) > BATCH_BYTES {
            out.push(&ids[from..k]);
            (from, w) = (k, 0);
        }
        w = w.saturating_add(wi);
    }
    if from < ids.len() {
        out.push(&ids[from..]);
    }
    out
}

/// `run` of each of `ids`, in that order, run on the thread pool, the heaviest first, with at
/// most [`BATCH_BYTES`] of weight in flight (or one item); `None` when one gives `None`.
/// `run` must not use the thread pool: a task that waits for room holds its thread.
fn each_bounded<T: Send>(
    weight: &(dyn Fn(usize) -> u64 + Sync),
    ids: &[usize],
    run: &(dyn Fn(usize) -> Option<T> + Sync),
) -> Option<Vec<T>> {
    use std::sync::{Condvar, Mutex, PoisonError};
    let mut by: Vec<usize> = (0..ids.len()).collect();
    by.sort_by_key(|&k| std::cmp::Reverse(weight(ids[k])));
    let flight = Mutex::new(0u64);
    let room = Condvar::new();
    let out: Vec<Mutex<Option<T>>> = ids.iter().map(|_| Mutex::new(None)).collect();
    by.par_iter().for_each(|&k| {
        let w = weight(ids[k]);
        let mut held = flight.lock().unwrap_or_else(PoisonError::into_inner);
        while *held > 0 && held.saturating_add(w) > BATCH_BYTES {
            held = room.wait(held).unwrap_or_else(PoisonError::into_inner);
        }
        *held += w;
        drop(held);
        let r = run(ids[k]);
        *out[k].lock().unwrap_or_else(PoisonError::into_inner) = r;
        *flight.lock().unwrap_or_else(PoisonError::into_inner) -= w;
        room.notify_all();
    });
    out.into_iter()
        .map(|m| m.into_inner().unwrap_or_else(PoisonError::into_inner))
        .collect()
}

/// `f` of each module of `ids` of `src`, as [`each_bounded`] runs it.
fn each_module<'s, T: Send>(
    src: &impl Modules<'s>,
    ids: &[usize],
    f: &(dyn Fn(&Module<'_>) -> T + Sync),
) -> Option<Vec<T>> {
    each_bounded(&|i| src.weight(i), ids, &|i| {
        let held = src.take(&[i])?;
        let r = held.first().map(|m| f(m));
        drop(held);
        src.release(&[i]);
        r
    })
}

/// A budget no load reaches, for rows that another budget counted before.
fn unbounded() -> Budget<'static> {
    Budget {
        used: 0,
        max: u64::MAX,
        all: None,
    }
}

/// What the choice of the modules needs of one module, and its declarations.
struct Head {
    name: Box<str>,
    /// The error of a second module of the name.
    twice: Diagnostic,
    /// For a module named like a library cell: the note of a stub, or the error of a module
    /// with a body.
    cell: Option<Result<Diagnostic, Diagnostic>>,
    /// For any other module.
    declared: Option<Declared>,
}

/// The signature of a module (none when the declarations stop), the rows they charge and their
/// errors.
type Declared = (Option<Arc<ModSig>>, u64, Diags);

impl Head {
    fn of(m: &Module<'_>, libs: &LibSet, rows: Counted<'_>) -> Self {
        let name = m.text(m.name);
        let twice = error(
            VLG0107,
            m,
            m.name.span,
            format!("module `{name}` is defined twice"),
        );
        if libs.cell(name).is_some() {
            let stub = m.insts.is_empty()
                && m.assigns.is_empty()
                && m.decls.iter().all(|d| {
                    matches!(d.kind, DeclKind::Input | DeclKind::Output | DeclKind::Inout)
                });
            let cell = if stub {
                Ok(Diagnostic::new(
                    VLG0116,
                    format!("module `{name}` has no body; the library cell of that name is used"),
                )
                .at(m.name.span.loc(&m.file)))
            } else {
                Err(error(
                    VLG0117,
                    m,
                    m.name.span,
                    format!("module `{name}` has the name of a library cell but is not a stub"),
                ))
            };
            return Head {
                name: name.into(),
                twice,
                cell: Some(cell),
                declared: None,
            };
        }
        let (mut bud, mut errs) = (shared(rows), Diags::new());
        let sig = ModPlan::declare(ModRef::Borrowed(m), &mut bud, &mut errs)
            .ok()
            .map(|p| p.sig);
        Head {
            name: name.into(),
            twice,
            cell: None,
            declared: Some((sig, bud.used, errs)),
        }
    }
}

/// The check of the body of one module.
struct Body {
    ok: bool,
    used: u64,
    errs: Diags,
    /// The modules it instantiates, each with the error of a cycle through that instance.
    edges: Vec<(usize, Diagnostic)>,
    notes: Diags,
}

impl Body {
    fn of(m: &Module<'_>, ctx: &Ctx<'_>, rows: Counted<'_>) -> Self {
        let (mut bud, mut errs) = (shared(rows), Diags::new());
        let Ok(mut p) = ModPlan::declare(ModRef::Borrowed(m), &mut unbounded(), &mut Diags::new())
        else {
            return Body {
                ok: false,
                used: 0,
                errs,
                edges: vec![],
                notes: vec![],
            };
        };
        let ok = p
            .plan_body(ctx, &mut LibPins::new(), &mut bud, &mut errs)
            .is_ok();
        let edges = p
            .insts
            .iter()
            .filter_map(|ip| match ip.master {
                Master::Module(j) => {
                    let inst = &m.insts[ip.inst as usize];
                    Some((
                        j,
                        error(
                            VLG0108,
                            m,
                            inst.master.span,
                            format!(
                                "module `{}` instantiates `{}`, which instantiates it",
                                m.text(m.name),
                                m.text(inst.master)
                            ),
                        ),
                    ))
                }
                Master::Lib(_) => None,
            })
            .collect();
        Body {
            ok,
            used: bud.used,
            errs,
            edges,
            notes: p.notes(),
        }
    }
}

impl ModPlan<'_> {
    /// The notes folded per module.
    fn notes(&self) -> Diags {
        let mr = self.m.clone();
        let m = &*mr;
        [
            self.implicit.note(VLG0112, m, "implicit nets made"),
            self.joined
                .note(VLG0113, m, "net bits lost their name to an `assign`"),
            self.xz.note(VLG0114, m, "`x` or `z` bits left unconnected"),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    /// The plan of `m` with its rows, checked before.
    fn planned<'m>(m: ModRef<'m>, ctx: &Ctx<'_>) -> Option<ModPlan<'m>> {
        let mut p = ModPlan::declare(m, &mut unbounded(), &mut Diags::new()).ok()?;
        p.plan_body(
            ctx,
            &mut LibPins::new(),
            &mut unbounded(),
            &mut Diags::new(),
        )
        .ok()?;
        Some(p)
    }
}

fn internal(msg: &str) -> Diags {
    vec![Diagnostic::from(Internal(msg.to_owned()))]
}

/// Loads the modules of `src`: [`load`] for modules that are read a batch at a time. `heads`
/// are those of all modules when the source has them already.
///
/// The modules are gone over three times: their heads and declarations, then their bodies,
/// each module checked alone on the thread pool and only small results kept, and last in the
/// order of creation, each batch planned on the thread pool while the rows of the batch before
/// it are made. The errors are those of a check of one module after another, which a load past
/// the budget runs, as it stops at the first row past it.
fn load_from<'s>(
    src: &impl Modules<'s>,
    heads: Option<Vec<Head>>,
    top: Option<&str>,
    txn: &mut Txn,
    max: u64,
    scratch: Option<&std::path::Path>,
) -> Result<(LoadSummary, Diags), Diags> {
    let design = txn.design();
    let Some(libs) = design.libs.clone() else {
        return Err(vec![Diagnostic::new(
            VLG0111,
            "the design has no library set; load the libraries first",
        )]);
    };
    if design.top.is_some() || (0..design.modules.len()).any(|i| *design.modules.alive.get(i)) {
        return Err(vec![Diagnostic::new(
            VLG0109,
            "the design has a netlist already",
        )]);
    }
    let all: Vec<usize> = (0..src.count()).collect();
    let heads = if let Some(h) = heads {
        h
    } else {
        let rows = AtomicU64::new(0);
        each_module(src, &all, &|m| Head::of(m, &libs, (&rows, max))).ok_or_else(unreadable)?
    };
    let mut c = Choice::of(heads)?;
    if !c.apart && c.dropped {
        // The rows of a module that was dropped for its name counted too, and may have stopped
        // a module that is kept: the kept ones are counted again, alone.
        let rows = AtomicU64::new(0);
        let heads = each_module(src, &c.selected, &|m| Head::of(m, &libs, (&rows, max)))
            .ok_or_else(unreadable)?;
        c.recount(heads);
    }
    let ctx = Ctx {
        mod_index: c.names.iter().cloned().zip(0..).collect(),
        sigs: std::mem::take(&mut c.sigs),
        libs: &libs,
    };
    let mut errs = std::mem::take(&mut c.errs);
    if !c.apart || c.used > max {
        // The declarations alone are past the bound, so no body is looked at.
        errs.extend(check_serial(src, &c.selected, &ctx, max));
        return Err(errs);
    }
    let rows = AtomicU64::new(c.used);
    let bodies = each_module(src, &c.selected, &|m| Body::of(m, &ctx, (&rows, max)))
        .ok_or_else(unreadable)?;
    let mut body_errs = Diags::new();
    let mut edges = Vec::with_capacity(c.selected.len());
    let mut folds = Diags::new();
    for b in bodies {
        c.apart &= b.ok;
        c.used = c.used.saturating_add(b.used);
        body_errs.extend(b.errs);
        edges.push(b.edges);
        folds.extend(b.notes);
    }
    if !c.apart || c.used > max {
        errs.extend(check_serial(src, &c.selected, &ctx, max));
        return Err(errs);
    }
    errs.extend(c.decl_errs);
    errs.extend(body_errs);
    if !errs.is_empty() {
        return Err(errs);
    }
    let (top, order) = order(&c.names, &ctx, &edges, top)?;
    drop(edges);
    let (made, mut sum) = make_rows(src, &c.selected, &order, &ctx, txn, scratch)?;
    let mut notes = c.notes;
    notes.extend(folds);
    let top = made[top]
        .ok_or_else(|| Internal("the top module was not made".to_owned()))
        .map_err(|e| vec![Diagnostic::from(e)])?;
    txn.set_top(Some(top))
        .map_err(|e| vec![Diagnostic::from(Internal::from(e))])?;
    sum.top = top;
    Ok((sum, notes))
}

fn unreadable() -> Diags {
    internal("a module could not be read again")
}

/// The modules to load, in file order, without the stubs of library cells and the second
/// module of a name, and what their heads found.
struct Choice {
    /// The modules, by number in the source.
    selected: Vec<usize>,
    names: Vec<Box<str>>,
    sigs: Vec<Arc<ModSig>>,
    errs: Diags,
    notes: Diags,
    decl_errs: Diags,
    used: u64,
    /// Every declaration was checked to the end.
    apart: bool,
    /// A second module of a name was left out.
    dropped: bool,
}

impl Choice {
    /// Takes the declarations of the chosen modules from `heads`, which are theirs in order.
    fn recount(&mut self, heads: Vec<Head>) {
        (self.used, self.apart) = (0, true);
        self.sigs.clear();
        self.decl_errs.clear();
        for h in heads {
            self.declared(h.declared.unwrap_or_default());
        }
    }

    /// Adds the declarations of the next chosen module.
    fn declared(&mut self, (sig, n, e): Declared) {
        self.apart &= sig.is_some();
        self.sigs.push(sig.unwrap_or_default());
        self.used = self.used.saturating_add(n);
        self.decl_errs.extend(e);
    }

    fn of(heads: Vec<Head>) -> Result<Self, Diags> {
        let mut c = Choice {
            selected: vec![],
            names: vec![],
            sigs: vec![],
            errs: vec![],
            notes: vec![],
            decl_errs: vec![],
            used: 0,
            apart: true,
            dropped: false,
        };
        let mut seen: HashSet<Box<str>> = HashSet::new();
        for (i, h) in heads.into_iter().enumerate() {
            if !seen.insert(h.name.clone()) {
                c.errs.push(h.twice);
                c.dropped = true;
                continue;
            }
            match (h.cell, h.declared) {
                (Some(Ok(note)), _) => c.notes.push(note),
                (Some(Err(e)), _) => c.errs.push(e),
                (None, Some(d)) => {
                    c.selected.push(i);
                    c.names.push(h.name);
                    c.declared(d);
                }
                (None, None) => return Err(internal("a module has no declarations")),
            }
        }
        Ok(c)
    }
}

/// What making the rows needs as it goes.
struct Making<'x, 'y, 'p> {
    txn: &'x mut Txn<'y>,
    made: Vec<Option<ModuleId>>,
    cells: CellPorts,
    sum: LoadSummary,
    spilled: Option<(&'p std::path::Path, u64)>,
}

impl Making<'_, '_, '_> {
    /// Makes the rows of the modules `chunk` (by number among the chosen) from their plans.
    fn create(
        &mut self,
        chunk: &[usize],
        plans: Vec<Option<ModPlan<'_>>>,
        ctx: &Ctx<'_>,
    ) -> Result<(), Diags> {
        for (&i, p) in chunk.iter().zip(plans) {
            let Some(mut p) = p else {
                return Err(internal("a checked module failed its plan"));
            };
            let id = p
                .create(self.txn, &self.made, ctx, &mut self.cells, &mut self.sum)
                .map_err(|e| vec![Diagnostic::from(e)])?;
            self.made[i] = Some(id);
            if let Some((dir, last)) = &mut self.spilled {
                let rows = crate::def::load::spilled_rows(self.txn.design());
                if rows.saturating_sub(*last) >= crate::def::load::SPILL_ROWS
                    && self.txn.spill(dir).is_ok()
                {
                    *last = rows;
                }
            }
        }
        Ok(())
    }
}

/// The plans of `mods`, on the thread pool.
fn plan_all<'m>(mods: Vec<ModRef<'m>>, ctx: &Ctx<'_>) -> Vec<Option<ModPlan<'m>>> {
    mods.into_par_iter()
        .map(|m| ModPlan::planned(m, ctx))
        .collect()
}

/// Makes the rows of the modules `selected` (checked) in `order`, a batch at a time: the
/// module of each and the counts. The plans of a batch are made on the thread pool while the
/// rows of the batch before it are made, and a batch is freed once its rows are made.
fn make_rows<'s>(
    src: &impl Modules<'s>,
    selected: &[usize],
    order: &[usize],
    ctx: &Ctx<'_>,
    txn: &mut Txn,
    scratch: Option<&std::path::Path>,
) -> Result<(Vec<Option<ModuleId>>, LoadSummary), Diags> {
    let spilled = scratch.map(|d| (d, crate::def::load::spilled_rows(txn.design())));
    let mut mk = Making {
        txn,
        made: vec![None; selected.len()],
        cells: CellPorts::new(),
        sum: LoadSummary {
            top: ModuleId::new(0),
            modules: 0,
            insts: 0,
            nets: 0,
        },
        spilled,
    };
    let chunks = batches(&|i| src.weight(selected[i]), order);
    let ids = |chunk: &[usize]| -> Vec<usize> { chunk.iter().map(|&i| selected[i]).collect() };
    let take = |chunk: &[usize]| src.take(&ids(chunk)).ok_or_else(unreadable);
    let Some((&first, rest)) = chunks.split_first() else {
        return Ok((mk.made, mk.sum));
    };
    // The next batch is read and planned on the thread pool while the rows of this one are
    // made.
    let mut plans = plan_all(take(first)?, ctx);
    let mut chunk = first;
    for &next in rest {
        let mut ahead = None;
        rayon::in_place_scope(|s| {
            s.spawn(|_| ahead = Some(take(next).map(|mods| plan_all(mods, ctx))));
            mk.create(chunk, plans, ctx)
        })?;
        src.release(&ids(chunk));
        plans = ahead.ok_or_else(unreadable)??;
        chunk = next;
    }
    mk.create(chunk, plans, ctx)?;
    src.release(&ids(chunk));
    Ok((mk.made, mk.sum))
}

/// The rows of all modules that are checked at a time, and their bound.
type Counted<'r> = (&'r AtomicU64, u64);

/// The budget of one of the modules that `rows` counts. The sum does not depend on the order of
/// the modules, so whether the modules counted together pass the bound does not either.
fn shared((all, max): Counted<'_>) -> Budget<'_> {
    Budget {
        used: 0,
        max,
        all: Some(all),
    }
}

/// The errors of the check of the modules `selected` one after another, which stops at its
/// first row past `max`: the errors of the declarations of every module, then those of the
/// bodies, and the error that stopped it.
fn check_serial<'s>(src: &impl Modules<'s>, selected: &[usize], ctx: &Ctx<'_>, max: u64) -> Diags {
    let mut bud = Budget {
        used: 0,
        max,
        all: None,
    };
    let mut errs = Diags::new();
    let mut stop: Option<Diagnostic> = None;
    let chunks = batches(&|i| src.weight(i), selected);
    for chunk in &chunks {
        let Some(held) = src.take(chunk) else {
            return unreadable();
        };
        for m in &held {
            if let Err(d) = ModPlan::declare(m.clone(), &mut bud, &mut errs) {
                stop = Some(d);
                break;
            }
        }
        drop(held);
        src.release(chunk);
        if stop.is_some() {
            break;
        }
    }
    if stop.is_none() {
        for chunk in &chunks {
            let Some(held) = src.take(chunk) else {
                return unreadable();
            };
            let mut pins = LibPins::new();
            for m in &held {
                let r = ModPlan::declare(m.clone(), &mut unbounded(), &mut Diags::new())
                    .and_then(|mut p| p.plan_body(ctx, &mut pins, &mut bud, &mut errs));
                if let Err(d) = r {
                    stop = Some(d);
                    break;
                }
            }
            drop(held);
            src.release(chunk);
            if stop.is_some() {
                break;
            }
        }
    }
    match stop {
        Some(d) => errs.push(d),
        None => errs.extend(internal("the checks of the modules disagree")),
    }
    errs
}

/// Finds cycles, the top module and the order of creation: post-order from the top, then from
/// the modules left over, in file order.
fn order(
    names: &[Box<str>],
    ctx: &Ctx<'_>,
    edges: &[Vec<(usize, Diagnostic)>],
    top: Option<&str>,
) -> Result<(usize, Vec<usize>), Diags> {
    let n = names.len();
    let mut errs = Diags::new();
    // Colors: 0 new, 1 on the stack, 2 done.
    let mut color = vec![0u8; n];
    for root in 0..n {
        if color[root] != 0 {
            continue;
        }
        color[root] = 1;
        let mut stack = vec![(root, 0usize)];
        while let Some(&mut (v, ref mut k)) = stack.last_mut() {
            if let Some((w, cycle)) = edges[v].get(*k) {
                *k += 1;
                match color[*w] {
                    0 => {
                        color[*w] = 1;
                        stack.push((*w, 0));
                    }
                    1 => errs.push(cycle.clone()),
                    _ => {}
                }
            } else {
                color[v] = 2;
                stack.pop();
            }
        }
    }
    if !errs.is_empty() {
        return Err(errs);
    }
    let mut instantiated = vec![false; n];
    for e in edges.iter().flatten() {
        instantiated[e.0] = true;
    }
    let top = pick_top(names, ctx, top, &instantiated)?;
    let mut order = Vec::with_capacity(n);
    let mut seen = vec![false; n];
    for root in std::iter::once(top).chain(0..n) {
        if seen[root] {
            continue;
        }
        seen[root] = true;
        let mut stack = vec![(root, 0usize)];
        while let Some(&mut (v, ref mut k)) = stack.last_mut() {
            if let Some(&(w, _)) = edges[v].get(*k) {
                *k += 1;
                if !seen[w] {
                    seen[w] = true;
                    stack.push((w, 0));
                }
            } else {
                order.push(v);
                stack.pop();
            }
        }
    }
    Ok((top, order))
}

fn pick_top(
    names: &[Box<str>],
    ctx: &Ctx<'_>,
    top: Option<&str>,
    instantiated: &[bool],
) -> Result<usize, Diags> {
    let fail = |msg: String| vec![Diagnostic::new(VLG0106, msg)];
    if let Some(name) = top {
        return ctx
            .mod_index
            .get(name)
            .copied()
            .ok_or_else(|| fail(format!("the top module `{name}` is not in the netlist")));
    }
    let cands: Vec<usize> = (0..names.len()).filter(|&i| !instantiated[i]).collect();
    if let [one] = cands[..] {
        return Ok(one);
    }
    let names: Vec<String> = cands.iter().map(|&i| format!("`{}`", names[i])).collect();
    Err(fail(if names.is_empty() {
        "the netlist has no module that no other module instantiates; name the top module"
            .to_owned()
    } else {
        format!(
            "the netlist has {} modules that no other module instantiates: {}; name the top module",
            names.len(),
            names.join(", ")
        )
    }))
}

/// The nets of a module that exist already, and the constant nets made so far.
struct Rows {
    module: ModuleId,
    net_of: Vec<Option<NetId>>,
    consts: [Option<NetId>; 2],
}

/// The names of the pins of the library cells used so far, by cell, in pin order.
pub(super) type CellPorts = HashMap<u32, Vec<NameId>>;

impl ModPlan<'_> {
    /// Connects `pin` to the net of `atom`. A constant that is `x` or `z` leaves it open.
    fn connect_atom(
        &mut self,
        txn: &mut Txn,
        rows: &mut Rows,
        sum: &mut LoadSummary,
        pin: craft_core::id::PinId,
        atom: Atom,
    ) -> Result<(), Internal> {
        if let Some(net) = self.net_of_atom(txn, rows, sum, atom)? {
            txn.connect(pin, Some(net))?;
        }
        Ok(())
    }

    /// The net of `atom`, the constant net made at its first use; `None` for `x` and `z`.
    fn net_of_atom(
        &mut self,
        txn: &mut Txn,
        rows: &mut Rows,
        sum: &mut LoadSummary,
        atom: Atom,
    ) -> Result<Option<NetId>, Internal> {
        let net = match atom {
            Atom::Const(None) => return Ok(None),
            Atom::Bit(b) => {
                let r = self.parent.find(b) as usize;
                rows.net_of[r]
            }
            Atom::Const(Some(v)) => {
                let slot = rows.consts[usize::from(v)];
                if slot.is_some() {
                    slot
                } else {
                    let before = txn.design().nets.len();
                    let id = txn.add_const_net(rows.module, v)?;
                    sum.nets += u32::from(txn.design().nets.len() > before);
                    rows.consts[usize::from(v)] = Some(id);
                    Some(id)
                }
            }
        };
        Ok(net)
    }

    /// One net row per class, at the bit that gives the class its name, in one call.
    fn make_nets(
        &mut self,
        txn: &mut Txn,
        rows: &mut Rows,
        sum: &mut LoadSummary,
    ) -> Result<(), Internal> {
        let n = self.bit_name.len();
        let mut leads = Vec::new();
        let mut made = Vec::new();
        for i in 0..n {
            let r = self.parent.find(u32::try_from(i).unwrap_or(0)) as usize;
            if self.lead[r] as usize == i {
                leads.push(r);
                made.push((self.bit_name[i], self.bit_idx[i]));
            }
        }
        let mut net_ids = Vec::with_capacity(made.len());
        txn.add_net_bits(craft_db::ROOT_SCOPE, rows.module, &made, &mut net_ids)
            .map_err(|(_, e)| e)?;
        sum.nets += u32::try_from(net_ids.len()).unwrap_or(u32::MAX);
        for (r, id) in leads.into_iter().zip(net_ids) {
            rows.net_of[r] = Some(id);
            if let Some(v) = self.constant[r] {
                txn.set_net_constant(id, Some(v))?;
            }
        }
        Ok(())
    }

    /// Makes the instances `insts` of `m` in the module `mid`.
    fn make_insts(
        m: &Module<'_>,
        insts: &[InstPlan],
        txn: &mut Txn,
        ids: &[Option<ModuleId>],
        mid: ModuleId,
        sum: &mut LoadSummary,
    ) -> Result<Vec<craft_core::id::InstId>, Internal> {
        let mut made = Vec::with_capacity(insts.len());
        for ip in insts {
            let master =
                match ip.master {
                    Master::Module(j) => MasterRef::Module(ids[j].ok_or_else(|| {
                        Internal("a module was made before its children".to_owned())
                    })?),
                    Master::Lib(c) => MasterRef::LibCell(c),
                };
            made.push((m.text(m.insts[ip.inst as usize].name), master));
        }
        let mut inst_ids = Vec::with_capacity(made.len());
        txn.add_insts(craft_db::ROOT_SCOPE, mid, &made, &mut inst_ids)
            .map_err(|(_, e)| e)?;
        sum.insts += u32::try_from(inst_ids.len()).unwrap_or(u32::MAX);
        Ok(inst_ids)
    }

    /// Makes the module and its rows.
    fn create(
        &mut self,
        txn: &mut Txn,
        ids: &[Option<ModuleId>],
        ctx: &Ctx<'_>,
        cells: &mut CellPorts,
        sum: &mut LoadSummary,
    ) -> Result<ModuleId, Internal> {
        let mr = self.m.clone();
        let m = &*mr;
        let mid = txn.add_module(m.text(m.name));
        sum.modules += 1;
        let sig = Arc::clone(&self.sig);
        let mut port_rows: Vec<(PortId, u32)> = Vec::new();
        for p in &sig.ports {
            for k in 0..p.width {
                let bit = p.range.map(|r| bit_at(r, k));
                port_rows.push((txn.add_port(mid, &p.name, bit, p.dir)?, p.first + k));
            }
        }
        for p in &sig.ports {
            if let Some((msb, lsb)) = p.range {
                txn.add_bus(mid, &p.name, msb, lsb, BusKind::Port)?;
            }
        }
        // One net row per class, at the bit that gives the class its name.
        let n = self.bit_name.len();
        let mut rows = Rows {
            module: mid,
            net_of: vec![None; n],
            consts: [None, None],
        };
        self.make_nets(txn, &mut rows, sum)?;
        // A bus row only when every bit of the wire is still a net of its own.
        for (name, msb, lsb, first) in std::mem::take(&mut self.wire_buses) {
            let width = range_width(Some((msb, lsb)));
            let whole = (first..first + width).all(|b| {
                let r = self.parent.find(b) as usize;
                self.lead[r] == b
            });
            if whole {
                txn.add_bus(mid, name, msb, lsb, BusKind::Net)?;
            }
        }
        for (port, bit) in port_rows {
            let r = self.parent.find(bit) as usize;
            txn.connect_port(port, rows.net_of[r])?;
        }
        let mut atoms = Vec::new();
        let (mut ports, mut nets) = (Vec::new(), Vec::new());
        let insts = std::mem::take(&mut self.insts);
        // The instances in one call, then their pins.
        let inst_ids = Self::make_insts(m, &insts, txn, ids, mid, sum)?;
        for (ip, &inst) in insts.iter().zip(&inst_ids) {
            let at = &m.insts[ip.inst as usize];
            let mut conns = ip.conns.iter().peekable();
            match ip.master {
                Master::Module(j) => {
                    for (pi, port) in ctx.sigs[j].ports.iter().enumerate() {
                        atoms.clear();
                        if let Some(&(_, k, _)) = conns.next_if(|c| c.0 == pi)
                            && let Some(e) = conn_expr(at, k)
                        {
                            self.atoms(e, &mut atoms)?;
                        }
                        for k in 0..port.width {
                            let bit = port.range.map(|r| bit_at(r, k));
                            let pin = txn.add_pin_bit(inst, &port.name, bit)?;
                            if let Some(&a) = atoms.get(k as usize) {
                                self.connect_atom(txn, &mut rows, sum, pin, a)?;
                            }
                        }
                    }
                }
                Master::Lib(c) => {
                    // The pins in one call, with the pin names of each cell numbered once.
                    let known = cells.get(&c.raw());
                    ports.clear();
                    nets.clear();
                    for (pi, mp) in ctx.libs.master(c).pins.iter().enumerate() {
                        ports.push(match known {
                            Some(v) => v[pi],
                            None => txn.name_id(&mp.name),
                        });
                        let mut net = None;
                        if let Some(&(_, k, bit)) = conns.next_if(|c| c.0 == pi)
                            && let Some(e) = conn_expr(at, k)
                        {
                            atoms.clear();
                            self.atoms(e, &mut atoms)?;
                            if let Some(&a) = atoms.get(bit) {
                                net = self.net_of_atom(txn, &mut rows, sum, a)?;
                            }
                        }
                        nets.push(net);
                    }
                    if known.is_none() {
                        cells.insert(c.raw(), ports.clone());
                    }
                    txn.add_pins(inst, &ports, &nets)?;
                }
            }
        }
        self.insts = insts;
        Ok(mid)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    include!("load_tests.rs");
}
