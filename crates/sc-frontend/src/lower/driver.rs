//! Who drives which bits of a module.
//!
//! The lowering of a module runs in two passes over the same units (the input ports, the
//! continuous assignments and the output connections of instances):
//!
//! 1. [`Drivers::plan`] collects the bits that each unit writes. A constant select writes its
//!    range, a computed start or a whole variable writes the whole variable. Two units that
//!    write the same bits are `RTL0202`. Each variable is cut at every range boundary, so a
//!    piece of it has at most one driver.
//! 2. Every unit is lowered in exchange order. A read of a variable is the `concat` of one
//!    `word.dontcare` placeholder per piece it covers, made when the piece is first read.
//!    [`Drivers::drive`] gives the pieces of a write their values.
//!
//! [`Drivers::resolve`] then gives each placeholder the value of its driver, follows the chains
//! of placeholders (`assign a = b;` drives `a` with the placeholder of `b`) to the first real
//! value, and replaces and kills all placeholders with one `replace_uses_map` and one
//! `kill_ops`, so its cost is linear in the module. A chain that comes back to itself without
//! an op is `RTL0217`. A piece that nothing drives takes the default of IEEE 1800-2023 Table
//! 6-7: the initial value of its variable if it has one, else 0 for a two-state type and
//! `word.dontcare` for a four-state type, with one `RTL0203` warning per variable. A real
//! combinational cycle stays in the IR for the verifier (`WRD0104`).

use std::collections::BTreeMap;

use sc_api::diag::Diagnostic;
use sc_word::{Bits, OpId, OpSpec, SrcSpan, ValueId};

use super::expr::expr;
use super::lvalue::{Written, written};
use super::name::Layouts;
use super::proc::ProcUnit;
use super::tristate;
use super::{Cx, Reads, file_path, location, needed_error};
use crate::codes::{RANGE_SELECT, RTL0202, RTL0203, RTL0214, RTL0217, RTL0230, WIDTH_RULE};
use crate::exchange::model::{Exchange, Module, PortDir, Span, Var, VarKind};

/// What drives some bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DriverKind {
    /// An input port.
    Port,
    /// A continuous assignment.
    Assign,
    /// An `always_comb` procedure.
    Comb,
    /// An `always_latch` procedure.
    Latch,
    /// A register.
    Ff,
    /// An output connection of an instance.
    Inst,
}

impl DriverKind {
    /// The name in a payload.
    fn name(self) -> &'static str {
        match self {
            DriverKind::Port => "port",
            DriverKind::Assign => "assign",
            DriverKind::Comb => "comb",
            DriverKind::Latch => "latch",
            DriverKind::Ff => "ff",
            DriverKind::Inst => "inst",
        }
    }
}

/// One writer of bits.
struct Unit {
    kind: DriverKind,
    span: Span,
    /// The words that name it in a message, such as "the instance `u0`".
    what: String,
    /// Whether it is a tri-state driver.
    tri: bool,
}

/// A range of one variable that has at most one driver.
struct Piece {
    lo: u32,
    hi: u32,
    four: bool,
    /// The unit that writes it, from the plan.
    owner: Option<u32>,
    /// The value that drives it.
    value: Option<ValueId>,
    /// The placeholder, made when it is first read.
    ph: Option<ValueId>,
    /// Where it was first read, for the warning about bits that nothing drives.
    first_read: Option<Span>,
}

struct VarState {
    total: u32,
    /// Sorted, disjoint, covering `[0, total)`.
    pieces: Vec<Piece>,
}

/// The output connection of an instance: its left side is written by the instance.
pub(crate) struct OutConn {
    /// Whether the output is driven by a tri-state driver inside the instance.
    pub tri: bool,
    /// The left side, an expression of the module.
    pub lhs: u32,
    /// Where the instance is.
    pub span: Span,
    /// The name of the instance.
    pub inst: String,
}

/// Whether a variable of this kind is a net.
pub(crate) fn is_net(kind: VarKind) -> bool {
    matches!(kind, VarKind::Wire | VarKind::Tri | VarKind::Uwire)
}

/// The initial value of a variable that bits fall back to when nothing drives them: the `init`
/// of a variable that is not a net. The `init` of a net is a driver, not a default.
fn default_init(v: &Var) -> Option<u32> {
    v.init.filter(|_| !is_net(v.kind))
}

/// The net declaration assignments of a module (IEEE 1800-2023 10.3.1): the nets that have an
/// `init`, with the expression. Each is a continuous driver of the whole net. The `init` of the
/// variable of an input port is not one: it is the value of an open port.
pub(crate) fn declaration_assigns(md: &Module) -> Vec<(u32, u32)> {
    let inputs: std::collections::BTreeSet<u32> = md
        .ports
        .iter()
        .filter(|p| p.dir == PortDir::In)
        .map(|p| p.var)
        .collect();
    (0u32..)
        .zip(&md.vars)
        .filter(|(i, v)| is_net(v.kind) && !inputs.contains(i))
        .filter_map(|(i, v)| v.init.map(|e| (i, e)))
        .collect()
}

/// The drivers of one module.
pub(crate) struct Drivers<'a> {
    layouts: &'a Layouts,
    units: Vec<Unit>,
    vars: Vec<Option<VarState>>,
    /// The placeholders in creation order: value, variable, piece. Values increase.
    phs: Vec<(ValueId, u32, u32)>,
    /// The pieces that nothing drives and that are read, in the order of their first read:
    /// variable, piece.
    undriven: Vec<(u32, u32)>,
    /// The initial value of each variable that has one and is read undriven, once lowered.
    init: BTreeMap<u32, ValueId>,
    unknown: bool,
}

/// The text of a span for a message: `file:start..end`.
fn at(cx: &Cx<'_>, span: &Span) -> String {
    format!("{}:{}..{}", file_path(cx.ex, span), span.start, span.end)
}

fn src<'s>(ex: &'s Exchange, span: &Span) -> SrcSpan<'s> {
    SrcSpan {
        file: file_path(ex, span),
        start: span.start,
        end: span.end,
    }
}

impl<'a> Drivers<'a> {
    /// Pass 1: the writes of every unit of the module of `cx`. The units are the input
    /// ports, the continuous assignments, the procedures `procs` and `outs`, the output
    /// connections of instances. A procedure writes the union of the bits that its statements
    /// write, so two assignments of one procedure to the same bits are no conflict.
    ///
    /// Returns the drivers and the errors of the plan: `RTL0202` for each pair of writers of
    /// the same bits, `RTL0222` for a variable with too much storage, `RTL0302` for an `inout`
    /// port, and the errors of the left sides. The drivers are usable when there are errors,
    /// so that the second pass reports its own.
    pub(crate) fn plan(
        cx: &mut Cx<'_>,
        layouts: &'a Layouts,
        procs: &[ProcUnit],
        outs: &[OutConn],
    ) -> (Drivers<'a>, Vec<Diagnostic>) {
        let md = cx.md;
        let mut d = Drivers {
            layouts,
            units: Vec::new(),
            vars: (0..md.vars.len()).map(|_| None).collect(),
            phs: Vec::new(),
            undriven: Vec::new(),
            init: BTreeMap::new(),
            unknown: false,
        };
        let mut errors: Vec<Diagnostic> = Vec::new();
        // (variable, low, high, unit)
        let mut writes: Vec<(u32, u32, u32, u32)> = Vec::new();
        let unit = |d: &mut Drivers<'_>, kind, span: &Span, what: String| {
            d.units.push(Unit {
                kind,
                span: *span,
                what,
                tri: false,
            });
            u32::try_from(d.units.len() - 1).unwrap_or(u32::MAX)
        };
        for p in &md.ports {
            let Some(v) = md.vars.get(p.var as usize) else {
                continue;
            };
            match p.dir {
                PortDir::In => {
                    let u = unit(
                        &mut d,
                        DriverKind::Port,
                        &v.span,
                        format!("the input port `{}`", p.name),
                    );
                    match d.state(cx, p.var) {
                        Ok(st) => writes.push((p.var, 0, st.total, u)),
                        Err(e) => errors.push(e),
                    }
                }
                PortDir::Out => {}
                PortDir::InOut => {
                    errors.push(needed_error("hierarchy", "inout", location(cx.ex, &v.span)));
                }
            }
        }
        for (var, init) in declaration_assigns(md) {
            let v = &md.vars[var as usize];
            let u = unit(
                &mut d,
                DriverKind::Assign,
                &v.span,
                format!("the net declaration assignment of `{}`", v.name),
            );
            d.units[u as usize].tri = tristate::pattern(cx, init).ok().flatten().is_some();
            match d.state(cx, var) {
                Ok(st) => writes.push((var, 0, st.total, u)),
                Err(e) => errors.push(e),
            }
        }
        for a in &md.assigns {
            let u = unit(
                &mut d,
                DriverKind::Assign,
                &a.span,
                "the continuous assignment".to_owned(),
            );
            d.units[u as usize].tri = tristate::pattern(cx, a.rhs).ok().flatten().is_some();
            d.add_writes(cx, a.lhs, u, &mut writes, &mut errors);
        }
        for pu in procs {
            let u = unit(&mut d, pu.kind, &pu.span, pu.what.clone());
            match pu
                .written
                .as_ref()
                .map_err(Clone::clone)
                .and_then(|w| d.merge_writes(cx, w))
            {
                Ok(ivs) => writes.extend(ivs.into_iter().map(|(var, lo, hi)| (var, lo, hi, u))),
                Err(e) => errors.push(e),
            }
        }
        for o in outs {
            let u = unit(
                &mut d,
                DriverKind::Inst,
                &o.span,
                format!("the instance `{}`", o.inst),
            );
            d.units[u as usize].tri = o.tri;
            d.add_writes(cx, o.lhs, u, &mut writes, &mut errors);
        }
        writes.sort_unstable();
        d.overlaps(cx, &writes, &mut errors);
        d.cut(&writes);
        (d, errors)
    }

    /// The bits that a procedure writes as disjoint ranges, ascending by variable and bit:
    /// the ranges of `written`, a whole variable where the start is computed, merged where they
    /// overlap or touch.
    ///
    /// # Errors
    /// `RTL0222` for a variable with too much storage.
    pub(crate) fn merge_writes(
        &mut self,
        cx: &Cx<'_>,
        written: &[Written],
    ) -> Result<Vec<(u32, u32, u32)>, Diagnostic> {
        let mut all: Vec<(u32, u32, u32)> = Vec::with_capacity(written.len());
        for w in written {
            let total = self.state(cx, w.var)?.total;
            let (lo, hi) = w.range.unwrap_or((0, total));
            all.push((w.var, lo, hi));
        }
        all.sort_unstable();
        let mut out: Vec<(u32, u32, u32)> = Vec::with_capacity(all.len());
        for (var, lo, hi) in all {
            match out.last_mut() {
                Some((v, _, h)) if *v == var && lo <= *h => *h = (*h).max(hi),
                _ => out.push((var, lo, hi)),
            }
        }
        Ok(out)
    }

    /// The writes of the left side `lhs`, or the error that says why it is not a target.
    fn add_writes(
        &mut self,
        cx: &Cx<'_>,
        lhs: u32,
        unit: u32,
        writes: &mut Vec<(u32, u32, u32, u32)>,
        errors: &mut Vec<Diagnostic>,
    ) {
        let list = match written(cx, lhs) {
            Ok(l) => l,
            Err(e) => {
                errors.push(e);
                return;
            }
        };
        for w in list {
            let total = match self.state(cx, w.var) {
                Ok(st) => st.total,
                Err(e) => {
                    errors.push(e);
                    continue;
                }
            };
            let (lo, hi) = w.range.unwrap_or((0, total));
            writes.push((w.var, lo, hi, unit));
        }
    }

    /// `RTL0202` for each write that starts inside an earlier write of the same variable.
    fn overlaps(&self, cx: &Cx<'_>, writes: &[(u32, u32, u32, u32)], errors: &mut Vec<Diagnostic>) {
        // The write with the highest end so far, per variable: sorted writes of one variable
        // overlap exactly when one starts below that end.
        let mut best: Option<(u32, u32, u32)> = None;
        for &(var, lo, hi, unit) in writes {
            if let Some((bvar, bhi, bunit)) = best
                && bvar == var
                && lo < bhi
            {
                errors.push(self.overlap(cx, var, (lo, hi.min(bhi)), bunit, unit));
            }
            match best {
                Some((bvar, bhi, _)) if bvar == var && bhi >= hi => {}
                _ => best = Some((var, hi, unit)),
            }
        }
    }

    fn overlap(&self, cx: &Cx<'_>, var: u32, bits: (u32, u32), a: u32, b: u32) -> Diagnostic {
        let name = cx
            .md
            .vars
            .get(var as usize)
            .map_or("?", |v| v.name.as_str());
        let (ua, ub) = (&self.units[a as usize], &self.units[b as usize]);
        if ua.tri && ub.tri {
            return Diagnostic::error(
                RTL0214,
                format!(
                    "bits [{}:{}] of `{name}` have more than one tri-state driver: {} at {} and {} at {}",
                    bits.1 - 1,
                    bits.0,
                    ua.what,
                    at(cx, &ua.span),
                    ub.what,
                    at(cx, &ub.span)
                ),
            )
            .at(location(cx.ex, &ua.span))
            .at(location(cx.ex, &ub.span))
            .with_payload(serde_json::json!({
                "variable": name,
                "low": bits.0,
                "high": bits.1,
            }));
        }
        Diagnostic::error(
            RTL0202,
            format!(
                "bits [{}:{}] of `{name}` have more than one driver: {} at {} and {} at {}",
                bits.1 - 1,
                bits.0,
                ua.what,
                at(cx, &ua.span),
                ub.what,
                at(cx, &ub.span)
            ),
        )
        .at(location(cx.ex, &ua.span))
        .at(location(cx.ex, &ub.span))
        .with_payload(serde_json::json!({
            "variable": name,
            "low": bits.0,
            "high": bits.1,
            "drivers": [ua.kind.name(), ub.kind.name()],
        }))
    }

    /// Cuts every variable that is written at the ends of its writes and gives the pieces
    /// their owners. The writes are sorted and do not overlap.
    fn cut(&mut self, writes: &[(u32, u32, u32, u32)]) {
        let mut i = 0;
        while i < writes.len() {
            let var = writes[i].0;
            let mut j = i;
            while j < writes.len() && writes[j].0 == var {
                j += 1;
            }
            if let Some(Some(st)) = self.vars.get_mut(var as usize) {
                let mut bounds: Vec<u32> = st
                    .pieces
                    .iter()
                    .map(|p| p.lo)
                    .chain(writes[i..j].iter().flat_map(|w| [w.1, w.2]))
                    .collect();
                bounds.push(st.total);
                bounds.sort_unstable();
                bounds.dedup();
                // The `four` flag of a new piece is the one of the old piece that holds it.
                let old = std::mem::take(&mut st.pieces);
                let mut at_old = 0;
                for pair in bounds.windows(2) {
                    while old[at_old].hi <= pair[0] {
                        at_old += 1;
                    }
                    st.pieces.push(Piece {
                        lo: pair[0],
                        hi: pair[1],
                        four: old[at_old].four,
                        owner: None,
                        value: None,
                        ph: None,
                        first_read: None,
                    });
                }
                for w in &writes[i..j] {
                    let first = st.pieces.partition_point(|p| p.hi <= w.1);
                    for p in st.pieces[first..].iter_mut().take_while(|p| p.lo < w.2) {
                        p.owner = Some(w.3);
                    }
                }
            }
            i = j;
        }
    }

    /// The state of a variable, made from its leaves when it is first needed.
    fn state(&mut self, cx: &Cx<'_>, var: u32) -> Result<&mut VarState, Diagnostic> {
        let slot = self.vars.get_mut(var as usize).ok_or_else(|| {
            Diagnostic::error(RANGE_SELECT, format!("variable {var} is not in the module"))
        })?;
        if slot.is_none() {
            let v = &cx.md.vars[var as usize];
            let leaves = self.layouts.leaves(cx.ex, v.ty, &v.name, &v.span)?;
            // A net is read as z when nothing drives it, so its bits are never two-state.
            let net = is_net(v.kind);
            let mut pieces = Vec::with_capacity(leaves.len());
            let mut lo = 0u32;
            for l in &leaves {
                pieces.push(Piece {
                    lo,
                    hi: lo + l.width,
                    four: l.four || net,
                    owner: None,
                    value: None,
                    ph: None,
                    first_read: None,
                });
                lo += l.width;
            }
            *slot = Some(VarState { total: lo, pieces });
        }
        slot.as_mut()
            .ok_or_else(|| Diagnostic::error(RANGE_SELECT, "variable state is missing"))
    }

    /// The number of bits of the storage of `var`.
    ///
    /// # Errors
    /// `RTL0222` for a variable with too much storage.
    pub(crate) fn width(&mut self, cx: &Cx<'_>, var: u32) -> Result<u32, Diagnostic> {
        Ok(self.state(cx, var)?.total)
    }

    /// The value of bits `[lo, lo + width)` of `var`: the placeholders of the pieces they
    /// cover, joined by `concat`, and cut by `slice` at the ends.
    ///
    /// # Errors
    /// `RTL0116` for bits outside the variable, and the errors of the ops.
    pub(crate) fn placeholder(
        &mut self,
        cx: &mut Cx<'_>,
        var: u32,
        lo: u32,
        width: u32,
        span: &Span,
    ) -> Result<ValueId, Diagnostic> {
        let hi = u64::from(lo) + u64::from(width);
        let st = self.state(cx, var)?;
        if hi > u64::from(st.total) || width == 0 {
            return Err(Diagnostic::error(
                RANGE_SELECT,
                format!(
                    "bits {lo}+{width} are outside the {} bits of `{}`",
                    st.total, cx.md.vars[var as usize].name
                ),
            )
            .at(location(cx.ex, span)));
        }
        let hi = u32::try_from(hi).unwrap_or(u32::MAX);
        let first = st.pieces.partition_point(|p| p.hi <= lo);
        let covered: Vec<usize> = (first..st.pieces.len())
            .take_while(|k| st.pieces[*k].lo < hi)
            .collect();
        let has_init = default_init(&cx.md.vars[var as usize]).is_some();
        let mut parts: Vec<ValueId> = Vec::with_capacity(covered.len());
        for k in covered {
            let (plo, phi, undriven_four) = {
                let p = &self.vars[var as usize]
                    .as_ref()
                    .map_or(&[][..], |s| &s.pieces[..])[k];
                (p.lo, p.hi, p.owner.is_none() && p.four && !has_init)
            };
            self.unknown |= undriven_four;
            // Bits that nothing drives need no placeholder: their value is the default.
            let ph = if self.vars[var as usize]
                .as_ref()
                .is_some_and(|s| s.pieces[k].owner.is_none())
            {
                self.default_piece(cx, var, k, span)?
            } else {
                self.piece_placeholder(cx, var, k, span)?
            };
            let (a, b) = (plo.max(lo), phi.min(hi));
            if a == plo && b == phi {
                parts.push(ph);
            } else {
                let sp = src(cx.ex, span);
                let op = cx.ir.add_op(
                    cx.m,
                    OpSpec::Slice {
                        a: ph,
                        low: a - plo,
                        width: b - a,
                    },
                    None,
                    Some(sp),
                )?;
                parts.push(ValueId::new(cx.ir.op_results(op).start));
            }
        }
        // The first part has the lowest bits; `concat` takes the most significant first.
        parts.reverse();
        if let [one] = parts.as_slice() {
            return Ok(*one);
        }
        let sp = src(cx.ex, span);
        let op = cx.ir.add_op(
            cx.m,
            OpSpec::Nary {
                kind: sc_word::OpKind::Concat,
                args: &parts,
            },
            None,
            Some(sp),
        )?;
        Ok(ValueId::new(cx.ir.op_results(op).start))
    }

    /// The placeholder of piece `k` of `var`, a `dontcare` made on the first use.
    fn piece_placeholder(
        &mut self,
        cx: &mut Cx<'_>,
        var: u32,
        k: usize,
        span: &Span,
    ) -> Result<ValueId, Diagnostic> {
        let piece = &mut self.vars[var as usize]
            .as_mut()
            .ok_or_else(|| Diagnostic::error(RANGE_SELECT, "variable state is missing"))?
            .pieces[k];
        if let Some(ph) = piece.ph {
            return Ok(ph);
        }
        let sp = SrcSpan {
            file: file_path(cx.ex, span),
            start: span.start,
            end: span.end,
        };
        let op = cx.ir.add_op(
            cx.m,
            OpSpec::DontCare {
                width: piece.hi - piece.lo,
            },
            None,
            Some(sp),
        )?;
        let ph = ValueId::new(cx.ir.op_results(op).start);
        piece.ph = Some(ph);
        piece.first_read = Some(*span);
        self.phs
            .push((ph, var, u32::try_from(k).unwrap_or(u32::MAX)));
        Ok(ph)
    }

    /// Pass 2: `value` drives bits `[lo, lo + width)` of `var`, and each piece of the range gets
    /// the part of `value` that it covers.
    ///
    /// # Errors
    /// `RTL0106` when `value` does not have `width` bits, and `RTL0116` for bits outside the
    /// variable.
    pub(crate) fn drive(
        &mut self,
        cx: &mut Cx<'_>,
        var: u32,
        lo: u32,
        width: u32,
        value: ValueId,
        span: &Span,
    ) -> Result<(), Diagnostic> {
        let have = cx.ir.value_width(value);
        if have != width {
            return Err(Diagnostic::error(
                WIDTH_RULE,
                format!(
                    "a value of {have} bits drives {width} bits of `{}`",
                    cx.md.vars[var as usize].name
                ),
            )
            .at(location(cx.ex, span)));
        }
        let hi = u64::from(lo) + u64::from(width);
        let st = self.state(cx, var)?;
        if hi > u64::from(st.total) {
            return Err(Diagnostic::error(
                RANGE_SELECT,
                format!(
                    "bits {lo}+{width} are outside the {} bits of `{}`",
                    st.total, cx.md.vars[var as usize].name
                ),
            )
            .at(location(cx.ex, span)));
        }
        let hi = u32::try_from(hi).unwrap_or(u32::MAX);
        let first = st.pieces.partition_point(|p| p.hi <= lo);
        let covered: Vec<usize> = (first..st.pieces.len())
            .take_while(|k| st.pieces[*k].lo < hi)
            .collect();
        for k in covered {
            let (plo, phi) = {
                let p = &self.vars[var as usize]
                    .as_ref()
                    .map_or(&[][..], |s| &s.pieces[..])[k];
                (p.lo, p.hi)
            };
            let v = if plo == lo && phi == hi {
                value
            } else {
                let sp = src(cx.ex, span);
                let op = cx.ir.add_op(
                    cx.m,
                    OpSpec::Slice {
                        a: value,
                        low: plo - lo,
                        width: phi - plo,
                    },
                    None,
                    Some(sp),
                )?;
                ValueId::new(cx.ir.op_results(op).start)
            };
            if let Some(Some(st)) = self.vars.get_mut(var as usize) {
                st.pieces[k].value = Some(v);
            }
        }
        Ok(())
    }
}

impl Reads for Drivers<'_> {
    fn read(
        &mut self,
        cx: &mut Cx<'_>,
        var: u32,
        lo: u32,
        width: u32,
        span: &Span,
    ) -> Result<ValueId, Diagnostic> {
        self.placeholder(cx, var, lo, width, span)
    }

    fn unknown(&mut self) -> bool {
        std::mem::take(&mut self.unknown)
    }
}

/// The reader of an initial value: it may not read a variable.
struct NoReads<'a> {
    var: &'a str,
}

impl Reads for NoReads<'_> {
    fn read(
        &mut self,
        cx: &mut Cx<'_>,
        var: u32,
        _lo: u32,
        _width: u32,
        span: &Span,
    ) -> Result<ValueId, Diagnostic> {
        let name = cx
            .md
            .vars
            .get(var as usize)
            .map_or("?", |v| v.name.as_str());
        Err(Diagnostic::error(
            RTL0230,
            format!(
                "the initial value of `{}` reads `{name}`; an initial value must be constant",
                self.var
            ),
        )
        .at(location(cx.ex, span)))
    }
}

/// How far the walk along the placeholders of `resolve` has come at one of them.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mark {
    New,
    Open,
    Done,
}

/// The ranges of a variable that nothing drives and that are read, for one warning.
struct Undriven {
    ranges: Vec<(u32, u32)>,
    first: Span,
}

impl Drivers<'_> {
    /// The value of piece `k` of `var`, which nothing drives: the initial value of the variable
    /// if it has one, else 0 for a two-state type and `dontcare` for a four-state type. It is
    /// made on the first read and kept.
    fn default_piece(
        &mut self,
        cx: &mut Cx<'_>,
        var: u32,
        k: usize,
        span: &Span,
    ) -> Result<ValueId, Diagnostic> {
        let (lo, hi, four) = {
            let p = &self.vars[var as usize]
                .as_ref()
                .ok_or_else(|| Diagnostic::error(RANGE_SELECT, "variable state is missing"))?
                .pieces[k];
            if let Some(v) = p.value {
                return Ok(v);
            }
            (p.lo, p.hi, p.four)
        };
        let v = self.default_value(cx, var, lo, hi, four, span)?;
        if let Some(Some(st)) = self.vars.get_mut(var as usize) {
            st.pieces[k].value = Some(v);
            st.pieces[k].first_read = Some(*span);
        }
        self.undriven
            .push((var, u32::try_from(k).unwrap_or(u32::MAX)));
        Ok(v)
    }

    /// The default of bits `[lo, hi)` of `var`.
    fn default_value(
        &mut self,
        cx: &mut Cx<'_>,
        var: u32,
        lo: u32,
        hi: u32,
        four: bool,
        span: &Span,
    ) -> Result<ValueId, Diagnostic> {
        let v = &cx.md.vars[var as usize];
        let width = hi - lo;
        let sp = src(cx.ex, span);
        if let Some(e) = default_init(v) {
            let whole = if let Some(w) = self.init.get(&var) {
                *w
            } else {
                let name = v.name.clone();
                let w = expr(cx, &mut NoReads { var: &name }, e)?;
                self.init.insert(var, w);
                w
            };
            let have = cx.ir.value_width(whole);
            let total = self.vars[var as usize].as_ref().map(|s| s.total);
            if total != Some(have) {
                return Err(Diagnostic::error(
                    WIDTH_RULE,
                    format!(
                        "the initial value of `{}` has {have} bits, the variable has {}",
                        cx.md.vars[var as usize].name,
                        total.unwrap_or(0)
                    ),
                )
                .at(location(cx.ex, span)));
            }
            if width == have {
                return Ok(whole);
            }
            let sp = src(cx.ex, span);
            let op = cx.ir.add_op(
                cx.m,
                OpSpec::Slice {
                    a: whole,
                    low: lo,
                    width,
                },
                None,
                Some(sp),
            )?;
            return Ok(ValueId::new(cx.ir.op_results(op).start));
        }
        let op = if four {
            cx.ir
                .add_op(cx.m, OpSpec::DontCare { width }, None, Some(sp))?
        } else {
            let zero = Bits::from_u64(width, 0)?;
            cx.ir.add_op(cx.m, OpSpec::Const(&zero), None, Some(sp))?
        };
        Ok(ValueId::new(cx.ir.op_results(op).start))
    }

    /// Gives every placeholder the value of its driver and removes the placeholders.
    ///
    /// # Errors
    /// `RTL0217` for a chain of placeholders that comes back to itself, and the errors of the
    /// ops.
    pub(crate) fn resolve(self, cx: &mut Cx<'_>) -> Result<(), Vec<Diagnostic>> {
        let n = self.phs.len();
        // One warning per variable with bits that were read and are not driven.
        let mut undriven: BTreeMap<u32, Undriven> = BTreeMap::new();
        let mut order: Vec<u32> = Vec::new();
        for &(var, k) in &self.undriven {
            let Some(st) = self.vars[var as usize].as_ref() else {
                continue;
            };
            let p = &st.pieces[k as usize];
            let u = undriven.entry(var).or_insert_with(|| {
                order.push(var);
                Undriven {
                    ranges: Vec::new(),
                    first: p.first_read.unwrap_or(cx.md.span),
                }
            });
            u.ranges.push((p.lo, p.hi));
        }
        for var in &order {
            cx.diags
                .push(self.undriven_warning(cx, *var, &undriven[var]));
        }
        // The value that drives each placeholder.
        let mut next: Vec<ValueId> = Vec::with_capacity(n);
        for &(ph, var, k) in &self.phs {
            let value = self.vars[var as usize]
                .as_ref()
                .and_then(|s| s.pieces[k as usize].value);
            // Every unit drives its pieces; the placeholder itself stands in for one that was
            // never driven, which the loop check then reports.
            next.push(value.unwrap_or(ph));
        }
        // The final value of each placeholder: follow `next` to a value that is not one.
        let index = |v: ValueId| self.phs.binary_search_by_key(&v.raw(), |p| p.0.raw()).ok();
        let mut mark = vec![Mark::New; n];
        let mut fin: Vec<Option<ValueId>> = vec![None; n];
        let mut errors: Vec<Diagnostic> = Vec::new();
        let mut path: Vec<usize> = Vec::new();
        for start in 0..n {
            if mark[start] != Mark::New {
                continue;
            }
            path.clear();
            let mut cur = start;
            let result = loop {
                mark[cur] = Mark::Open;
                path.push(cur);
                let nv = next[cur];
                match index(nv) {
                    None => break Some(nv),
                    Some(j) => match mark[j] {
                        Mark::Done => break fin[j],
                        Mark::Open => {
                            let at_j = path.iter().position(|p| *p == j).unwrap_or(0);
                            errors.push(self.loop_error(cx, &path[at_j..]));
                            break None;
                        }
                        Mark::New => cur = j,
                    },
                }
            };
            for p in &path {
                mark[*p] = Mark::Done;
                fin[*p] = result;
            }
        }
        if !errors.is_empty() {
            return Err(errors);
        }
        let map: BTreeMap<ValueId, ValueId> = self
            .phs
            .iter()
            .zip(&fin)
            .filter_map(|(p, f)| f.map(|f| (p.0, f)))
            .collect();
        cx.ir.replace_uses_map(&map).map_err(|e| vec![e])?;
        let ops: Vec<OpId> = self.phs.iter().map(|p| cx.ir.value_op(p.0)).collect();
        cx.ir.kill_ops(&ops).map_err(|e| vec![e])?;
        Ok(())
    }

    fn undriven_warning(&self, cx: &Cx<'_>, var: u32, u: &Undriven) -> Diagnostic {
        let v = &cx.md.vars[var as usize];
        let range = |(lo, hi): (u32, u32)| format!("[{}:{lo}]", hi - 1);
        // What each range reads as, and the ranges that read alike, in order of appearance.
        let mut groups: Vec<(&str, Vec<String>)> = Vec::new();
        for r in &u.ranges {
            let four = self.vars[var as usize]
                .as_ref()
                .is_some_and(|st| st.pieces.iter().any(|p| (p.lo, p.hi) == *r && p.four));
            let label = if default_init(v).is_some() {
                "the initial value of the variable (IEEE 1800-2023 6.8)"
            } else if is_net(v.kind) {
                "z, which is a don't care here (IEEE 1800-2023 6.6)"
            } else if four {
                "don't care, as x is (IEEE 1800-2023 6.8, Table 6-7)"
            } else {
                "0 (IEEE 1800-2023 6.8, Table 6-7)"
            };
            match groups.iter_mut().find(|g| g.0 == label) {
                Some(g) => g.1.push(range(*r)),
                None => groups.push((label, vec![range(*r)])),
            }
        }
        let all: Vec<String> = u.ranges.iter().map(|r| range(*r)).collect();
        let reads = if let [(label, _)] = groups.as_slice() {
            format!("they read as {label}")
        } else {
            let parts: Vec<String> = groups
                .iter()
                .map(|(label, rs)| format!("{} read as {label}", rs.join(", ")))
                .collect();
            parts.join("; ")
        };
        Diagnostic::warning(
            RTL0203,
            format!(
                "bits {} of `{}` are read and never driven; {reads}",
                all.join(", "),
                v.name
            ),
        )
        .at(location(cx.ex, &u.first))
        .with_payload(serde_json::json!({
            "variable": v.name,
            "ranges": u.ranges.iter().map(|r| [r.0, r.1]).collect::<Vec<_>>(),
        }))
    }

    fn loop_error(&self, cx: &Cx<'_>, cycle: &[usize]) -> Diagnostic {
        let mut names: Vec<String> = Vec::new();
        let mut d_locs = Vec::new();
        for &c in cycle {
            let (_, var, k) = self.phs[c];
            let v = &cx.md.vars[var as usize];
            names.push(format!("`{}`", v.name));
            if let Some(st) = self.vars[var as usize].as_ref()
                && let Some(owner) = st.pieces[k as usize].owner
            {
                d_locs.push(location(cx.ex, &self.units[owner as usize].span));
            }
        }
        let mut d = Diagnostic::error(
            RTL0217,
            format!(
                "assignments drive {} from each other and no logic is between them",
                names.join(", ")
            ),
        );
        for l in d_locs {
            d = d.at(l);
        }
        d.with_payload(serde_json::json!({
            "variables": cycle
                .iter()
                .map(|c| cx.md.vars[self.phs[*c].1 as usize].name.clone())
                .collect::<Vec<_>>(),
        }))
    }
}
