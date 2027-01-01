//! Who drives which bits of a module.
//!
//! The lowering of a module runs in two passes over the same units (the input ports, the
//! continuous assignments and the output connections of instances):
//!
//! 1. [`Drivers::plan`] collects the bits that each unit writes. A constant select writes its
//!    range, a computed start or a whole variable writes the whole variable. Two units that
//!    write the same bits are `RTL0202`, unless they are continuous drivers of a variable that
//!    write the same range with the same defined constant (`RTL0265`). Each variable is cut at
//!    every range boundary, so a piece of it has at most one driver.
//! 2. Every unit is lowered in exchange order. A read of a variable is the `concat` of one
//!    `word.undef` placeholder per piece it covers, made when the piece is first read.
//!    [`Drivers::drive`] gives the pieces of a write their values.
//!
//! [`Drivers::resolve`] then gives each placeholder the value of its driver, follows the chains
//! of placeholders (`assign a = b;` drives `a` with the placeholder of `b`) to the first real
//! value, and replaces and kills all placeholders with one `replace_uses_map` and one
//! `kill_ops`, so its cost is linear in the module. A chain that comes back to itself without
//! an op is `RTL0217`. A piece that nothing drives takes the default of IEEE 1800-2023 Table
//! 6-7: the initial value of its variable if it has one, else 0 for a two-state type and
//! `word.undef` for a four-state type, with one `RTL0203` warning per variable. Bits that a
//! combinational procedure owns and assigns on no path take the same default
//! ([`Drivers::unassigned`]). A real combinational cycle stays in the IR for the verifier (`WRD0104`).

use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::{Code, Diagnostic};
use sc_word::{Bits, OpId, OpSpec, SrcSpan, ValueId};

use super::expr::{expr, parse_hex};
use super::lvalue::{Written, written};
use super::name::Layouts;
use super::proc::ProcUnit;
use super::tristate;
use super::{Cx, Reads, file_path, location};
use crate::codes::{
    RTL0202, RTL0203, RTL0217, RTL0230, RTL0245, RTL0246, RTL0247, RTL0248, RTL0249, RTL0252,
    RTL0261, RTL0265, RTL0277, WIDTH_RULE,
};
use crate::exchange::model::{ConvKind, Exchange, Expr, Module, PortDir, Span, Type, Var, VarKind};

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
    /// For an instance output: the output of the callee that is its enable, if the callee
    /// exports one.
    en: Option<u32>,
    /// For an instance output: the input ports (name and connection, an expression) that the
    /// data of the output reads through continuous assignments of the callee.
    data: Vec<(String, u32)>,
    /// For an instance output: whether the callee output can be z by itself.
    z: bool,
    /// For an instance output without an enable: why the callee gives none.
    why: Option<String>,
    /// The right side of a continuous assignment or a net declaration assignment.
    rhs: Option<u32>,
    /// For a continuous assignment to one fixed range of a variable: the variable, the range
    /// `[lo, hi)` and the right side. Only the drivers that overlap another need its constant.
    konst_src: Option<(u32, u32, u32, u32)>,
    /// The bits of the right side, least significant first, found when a conflict needs them:
    /// `Some(None)` when it is not a defined constant.
    #[allow(
        clippy::option_option,
        reason = "not evaluated yet, not a constant, or the bits"
    )]
    konst: Option<Option<Vec<bool>>>,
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
    /// The merge of several tri-state drivers that drives it, an index of `Drivers::merges`.
    merge: Option<u32>,
    /// The enable and the data of each driver of its merge, by position in `Merge::units`;
    /// `None` until that driver has driven the piece.
    parts: Vec<Option<(ValueId, ValueId)>>,
}

/// Several tri-state drivers of the same bits of a net, merged into one value.
struct Merge {
    var: u32,
    lo: u32,
    hi: u32,
    /// The drivers, in lowering order.
    units: Vec<u32>,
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
    /// The output of the callee that is the enable of that driver, if it has one
    /// (`lower::tristate`).
    pub en: Option<u32>,
    /// The input ports that the data of the output reads through continuous assignments of
    /// the callee: the name of each and its connection, an expression of the module. For a
    /// tri-state output the enable is not data.
    pub data: Vec<(String, u32)>,
    /// Whether the output can be z inside the callee (`Drivers::can_be_z`).
    pub z: bool,
    /// Why the callee gives no enable, when the output is tri-state and has none.
    pub why: Option<String>,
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
    /// The groups of tri-state drivers that are merged.
    merges: Vec<Merge>,
    /// The unit of each net declaration assignment and of each continuous assignment of the
    /// module, in the order of `declaration_assigns` and of `Module::assigns`.
    decl_units: Vec<u32>,
    assign_units: Vec<u32>,
    /// The unit of each output connection of an instance, in the order of `outs` of `plan`.
    out_units: Vec<u32>,
    /// The variables whose tri-state driver has data that reads a net that can be z.
    tainted: BTreeSet<u32>,
    /// The nets that can be z (`z_nets`).
    z: BTreeSet<u32>,
    /// The nets that continuous assignments and instance outputs drive, with the variables
    /// that their data reads: target -> sources (`edges`).
    sources: BTreeMap<u32, Vec<u32>>,
    /// The unit whose value is being driven in pass 2.
    current: u32,
    /// The `tristate` ops of the drivers that were merged: nothing reads them any more.
    merged_ops: Vec<OpId>,
    /// The bits of each placeholder that `proc::fold_bits` has followed to constants.
    pub(super) folded: BTreeMap<ValueId, Bits>,
    /// Uniform constant bits for `input` ops whose port receives one constant across every
    /// reachable instantiation of the module.
    const_inputs: BTreeMap<ValueId, Bits>,
    /// The groups of continuous drivers of one constant that are merged (`RTL0265`, `RTL0277`).
    const_merges: Vec<ConstMerge>,
    /// The latches of combinational procedures, decided in `resolve` (`Drivers::latch`).
    latches: Vec<Latch>,
    /// The bits that a combinational procedure owns and assigns on no path
    /// (`Drivers::unassigned`): variable, low, high, each range inside one piece.
    unassigned: BitRanges,
    /// The reads of pieces that a combinational procedure drives, for the warning about the
    /// bits of `unassigned`: one entry for each `extract` or whole piece that a read takes.
    reads: Vec<BitRead>,
}

/// Ranges of bits of variables: variable, low, high.
type BitRanges = Vec<(u32, u32, u32)>;

/// One read of bits `[lo, hi)` of a variable.
struct BitRead {
    var: u32,
    lo: u32,
    hi: u32,
    span: Span,
}

/// The latches that one combinational procedure infers for one variable, with their warning.
struct Latch {
    var: u32,
    /// The latched bits, `lo..hi`.
    ranges: Vec<(u32, u32)>,
    /// Each latch: its value and the value that it takes where it is enabled.
    ops: Vec<(ValueId, ValueId)>,
    /// The warning `RTL0204`.
    warning: Diagnostic,
}

/// Continuous drivers of one variable that write the same range with the same constant.
struct ConstMerge {
    var: u32,
    lo: u32,
    hi: u32,
    /// The drivers, ascending.
    units: Vec<u32>,
}

/// Work counters of the constant merge, read by the scaling test.
pub(crate) mod counters {
    #[cfg(test)]
    use std::cell::Cell;

    #[cfg(test)]
    thread_local! {
        /// Constants evaluated and group members recorded on this thread.
        pub(crate) static WORK: Cell<(u64, u64)> = const { Cell::new((0, 0)) };
    }

    /// One constant evaluated.
    pub(super) fn bump_const() {
        #[cfg(test)]
        WORK.with(|w| w.set((w.get().0 + 1, w.get().1)));
    }

    /// `n` group members recorded.
    pub(super) fn bump_group(n: u64) {
        #[cfg(test)]
        WORK.with(|w| w.set((w.get().0, w.get().1 + n)));
        #[cfg(not(test))]
        let _ = n;
    }
}

/// The width and the sign of a packed type of the exchange.
fn packed_type_ex(ex: &Exchange, ty: u32) -> Option<(usize, bool)> {
    match ex.types.get(ty as usize)? {
        Type::Bits { width, signed, .. } => Some((*width as usize, *signed)),
        _ => None,
    }
}

/// The lowest bit and the width of the constant select `[msb:lsb]` of a dimension with the
/// bounds `[left:right]` and elements of `elem` bits. `None` for a select against the direction
/// of the dimension or outside it.
fn range_window(
    msb: i64,
    lsb: i64,
    (left, right): (i32, i32),
    elem: u32,
) -> Option<(usize, usize)> {
    let (left, right) = (i64::from(left), i64::from(right));
    let (lo_elem, count) = if left >= right {
        if msb < lsb || lsb < right || msb > left {
            return None;
        }
        (
            usize::try_from(lsb - right).ok()?,
            usize::try_from(msb - lsb + 1).ok()?,
        )
    } else {
        if msb > lsb || msb < left || lsb > right {
            return None;
        }
        (
            usize::try_from(right - lsb).ok()?,
            usize::try_from(lsb - msb + 1).ok()?,
        )
    };
    let elem = usize::try_from(elem).ok()?;
    Some((lo_elem.checked_mul(elem)?, count.checked_mul(elem)?))
}

/// The bits, least significant first, of the expression `e` when it is a constant without x or
/// z bits, optionally resolving variable reads through `known_vars` (uniform constant input ports)
/// and `assigns` (single whole-variable continuous assignments). `None` for every other
/// expression, and for a constant with an x or z bit. Uses an explicit stack, not recursion.
pub(super) fn eval_const_bits(
    ex: &Exchange,
    md: &Module,
    e: u32,
    known_vars: &BTreeMap<u32, Vec<bool>>,
    assigns: &BTreeMap<u32, u32>,
) -> Option<Vec<bool>> {
    enum Step {
        Enter(u32),
        Exit(u32),
    }
    let mut stack = vec![Step::Enter(e)];
    let mut active: BTreeSet<u32> = BTreeSet::new();
    let mut done: BTreeMap<u32, (Vec<bool>, bool)> = BTreeMap::new();
    while let Some(step) = stack.pop() {
        match step {
            Step::Enter(i) => {
                if done.contains_key(&i) {
                    continue;
                }
                if !active.insert(i) {
                    return None;
                }
                let x = md.exprs.get(i as usize)?;
                stack.push(Step::Exit(i));
                match x {
                    Expr::Const { .. } => {}
                    Expr::Ref { var, .. } => {
                        if !known_vars.contains_key(var) {
                            let &rhs = assigns.get(var)?;
                            stack.push(Step::Enter(rhs));
                        }
                    }
                    Expr::Concat { items, .. } => {
                        for &it in items {
                            stack.push(Step::Enter(it));
                        }
                    }
                    Expr::Repl { a, .. } | Expr::Conv { a, .. } => stack.push(Step::Enter(*a)),
                    Expr::Member { base, .. } | Expr::Range { base, .. } => {
                        stack.push(Step::Enter(*base));
                    }
                    _ => return None,
                }
            }
            Step::Exit(i) => {
                active.remove(&i);
                if done.contains_key(&i) {
                    continue;
                }
                let x = md.exprs.get(i as usize)?;
                let (bits, signed) = fold_node(ex, x, &done, known_vars, assigns)?;
                done.insert(i, (bits, signed));
            }
        }
    }
    done.remove(&e).map(|v| v.0)
}

/// The bits and the sign of the constant node `x`, from the bits of its operands in `done`.
/// `None` for a node that is not a constant without x or z bits.
fn fold_node(
    ex: &Exchange,
    x: &Expr,
    done: &BTreeMap<u32, (Vec<bool>, bool)>,
    known_vars: &BTreeMap<u32, Vec<bool>>,
    assigns: &BTreeMap<u32, u32>,
) -> Option<(Vec<bool>, bool)> {
    Some(match x {
        Expr::Const {
            value, x, z, ty, ..
        } => {
            let (width, signed) = packed_type_ex(ex, *ty)?;
            if x != "0" || z != "0" {
                return None;
            }
            let words = parse_hex(value, u32::try_from(width).ok()?)?;
            let bits = (0..width)
                .map(|k| words.get(k / 32).is_some_and(|w| w >> (k % 32) & 1 == 1))
                .collect();
            (bits, signed)
        }
        Expr::Ref { var, ty, .. } => {
            let (width, signed) = packed_type_ex(ex, *ty)?;
            let bits = if let Some(b) = known_vars.get(var) {
                b.clone()
            } else {
                let &rhs = assigns.get(var)?;
                done.get(&rhs)?.0.clone()
            };
            if bits.len() != width {
                return None;
            }
            (bits, signed)
        }
        Expr::Concat { items, ty, .. } => {
            let (width, signed) = packed_type_ex(ex, *ty)?;
            let mut bits = Vec::new();
            for it in items.iter().rev() {
                bits.extend(&done.get(it)?.0);
            }
            if bits.len() != width {
                return None;
            }
            (bits, signed)
        }
        Expr::Repl { count, a, ty, .. } => {
            let one = &done.get(a)?.0;
            let (width, signed) = packed_type_ex(ex, *ty)?;
            if one.len().checked_mul(*count as usize)? != width {
                return None;
            }
            (one.iter().copied().cycle().take(width).collect(), signed)
        }
        Expr::Conv { kind, a, ty, .. } => {
            let (from, from_signed) = done.get(a)?;
            let (width, signed) = packed_type_ex(ex, *ty)?;
            let bits = match kind {
                ConvKind::Keep => from.clone(),
                ConvKind::Resize => {
                    let fill = *from_signed && from.last().copied().unwrap_or(false);
                    let mut bits = from.clone();
                    bits.resize(width, fill);
                    bits
                }
            };
            (bits, signed)
        }
        Expr::Member {
            base,
            lo,
            width,
            ty,
            ..
        } => {
            let (base_bits, _) = done.get(base)?;
            let (ty_w, signed) = packed_type_ex(ex, *ty)?;
            let lo = *lo as usize;
            let w = *width as usize;
            if w != ty_w || lo.checked_add(w)? > base_bits.len() {
                return None;
            }
            (base_bits[lo..lo + w].to_vec(), signed)
        }
        Expr::Range {
            base,
            msb,
            lsb,
            left,
            right,
            elem,
            ty,
            ..
        } => {
            let (base_bits, _) = done.get(base)?;
            let (ty_w, signed) = packed_type_ex(ex, *ty)?;
            let (lo, w) = range_window(*msb, *lsb, (*left, *right), *elem)?;
            if w != ty_w || lo.checked_add(w)? > base_bits.len() {
                return None;
            }
            (base_bits[lo..lo + w].to_vec(), signed)
        }
        _ => return None,
    })
}

/// The bits, least significant first, of the expression `e` when it is a constant without x or
/// z bits: a constant, a concatenation or replication of such, or a conversion of one. `None`
/// for every other expression, and for a constant with an x or z bit, whose meaning differs.
fn const_bits(cx: &Cx<'_>, e: u32) -> Option<Vec<bool>> {
    let empty_vars = BTreeMap::new();
    let empty_assigns = BTreeMap::new();
    eval_const_bits(cx.ex, cx.md, e, &empty_vars, &empty_assigns)
}

/// The text of a span for a message: `file:start..end`.
pub(crate) fn at(cx: &Cx<'_>, span: &Span) -> String {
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
    /// the same bits, `RTL0222` for a variable with too much storage, and the errors of the
    /// left sides. The drivers are usable when there are errors,
    /// so that the second pass reports its own. `exports` says that instances of the module
    /// need what its outputs read (`data_inputs`, `can_be_z`).
    #[allow(clippy::too_many_lines, reason = "one sequence over the kinds of unit")]
    pub(crate) fn plan(
        cx: &mut Cx<'_>,
        layouts: &'a Layouts,
        procs: &[ProcUnit],
        outs: &[OutConn],
        exports: bool,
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
            merges: Vec::new(),
            decl_units: Vec::new(),
            assign_units: Vec::new(),
            out_units: Vec::new(),
            tainted: BTreeSet::new(),
            z: BTreeSet::new(),
            sources: BTreeMap::new(),
            current: 0,
            merged_ops: Vec::new(),
            folded: BTreeMap::new(),
            const_inputs: BTreeMap::new(),
            const_merges: Vec::new(),
            latches: Vec::new(),
            unassigned: Vec::new(),
            reads: Vec::new(),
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
                en: None,
                data: Vec::new(),
                z: false,
                why: None,
                rhs: None,
                konst_src: None,
                konst: None,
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
                // An `inout` is a wire of the attach list, not a net of the graph (`wires`).
                PortDir::Out | PortDir::InOut => {}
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
            d.set_rhs(cx, u, init);
            d.decl_units.push(u);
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
            d.set_rhs(cx, u, a.rhs);
            d.assign_units.push(u);
            let one = d.add_writes(cx, a.lhs, u, &mut writes, &mut errors);
            d.set_konst(cx, u, one, a.rhs);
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
            d.set_out(u, o);
            d.add_writes(cx, o.lhs, u, &mut writes, &mut errors);
        }
        d.settle(cx, writes, exports, &mut errors);
        (d, errors)
    }

    /// Unit `u` is the output connection `o` of an instance.
    fn set_out(&mut self, u: u32, o: &OutConn) {
        let unit = &mut self.units[u as usize];
        unit.tri = o.tri;
        unit.en = o.en;
        unit.data.clone_from(&o.data);
        unit.z = o.z;
        unit.why.clone_from(&o.why);
        self.out_units.push(u);
    }

    /// Unit `u` is driven by expression `rhs`; it is a tri-state driver if that is one.
    fn set_rhs(&mut self, cx: &Cx<'_>, u: u32, rhs: u32) {
        let unit = &mut self.units[u as usize];
        unit.tri = tristate::pattern(cx, rhs).ok().flatten().is_some();
        unit.rhs = Some(rhs);
    }

    /// The end of the plan: groups the tri-state drivers, finds the overlaps and cuts the
    /// variables at the ends of `writes`. The nets that can be z and the sources of the nets
    /// are found only when a merge or a tri-state driver needs them or when the module
    /// `exports` what its outputs read.
    fn settle(
        &mut self,
        cx: &Cx<'_>,
        mut writes: Vec<(u32, u32, u32, u32)>,
        exports: bool,
        errors: &mut Vec<Diagnostic>,
    ) {
        writes.sort_unstable();
        let all = writes.clone();
        self.group_tristate(cx, &mut writes, errors);
        if exports || !self.merges.is_empty() || self.units.iter().any(|u| u.tri) {
            self.z_data(cx, &all, errors);
        }
        let same = self.overlaps(cx, &writes, errors);
        self.group_constants(&same);
        self.cut(&writes);
        // A plan with errors drives every piece as a single driver would, so that pass 2 reports
        // its own errors and not those of a merge that will not happen.
        if errors.is_empty() {
            self.mark_merges();
        }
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
    ) -> Option<Written> {
        let list = match written(cx, lhs) {
            Ok(l) => l,
            Err(e) => {
                errors.push(e);
                return None;
            }
        };
        let count = list.len();
        let mut single = None;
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
            single = Some(w);
        }
        single.filter(|w| count == 1 && w.exact)
    }

    /// Notes that continuous driver `u` writes one fixed range `one` from the right side `rhs`.
    /// Variables merge with `RTL0265`; `wire` and `tri` nets resolve equal defined constants
    /// under IEEE 1800-2023 Table 28-8 (`RTL0277`). A `uwire` allows one driver (`RTL0202`).
    fn set_konst(&mut self, cx: &Cx<'_>, u: u32, one: Option<Written>, rhs: u32) {
        let Some(Written {
            var,
            range: Some((lo, hi)),
            ..
        }) = one
        else {
            return;
        };
        if cx
            .md
            .vars
            .get(var as usize)
            .is_some_and(|v| matches!(v.kind, VarKind::Variable | VarKind::Wire | VarKind::Tri))
        {
            self.units[u as usize].konst_src = Some((var, lo, hi, rhs));
        }
    }

    /// The bits of the constant that driver `u` gives to its range, found once.
    fn konst_bits(&mut self, cx: &Cx<'_>, u: u32) -> Option<&[bool]> {
        let unit = &mut self.units[u as usize];
        if unit.konst.is_none() {
            let (_, lo, hi, rhs) = unit.konst_src?;
            counters::bump_const();
            unit.konst = Some(
                const_bits(cx, rhs).filter(|b| u32::try_from(b.len()).is_ok_and(|n| n == hi - lo)),
            );
        }
        unit.konst.as_ref()?.as_deref()
    }

    /// Whether continuous drivers `a` and `b` write the same range with the same defined constant.
    fn same_constant(&mut self, cx: &Cx<'_>, a: u32, b: u32) -> bool {
        let range = |u: &Unit| u.konst_src.map(|s| (s.0, s.1, s.2));
        if a == b || range(&self.units[a as usize]) != range(&self.units[b as usize]) {
            return false;
        }
        let Some(x) = self.konst_bits(cx, a).map(<[bool]>::to_vec) else {
            return false;
        };
        self.konst_bits(cx, b).is_some_and(|y| x == y)
    }

    /// Groups the accepted pairs by variable and range, one merge each.
    fn group_constants(&mut self, same: &[(u32, u32)]) {
        let mut groups: BTreeMap<(u32, u32, u32), BTreeSet<u32>> = BTreeMap::new();
        for &(a, b) in same {
            let Some((var, lo, hi, _)) = self.units[a as usize].konst_src else {
                continue;
            };
            let g = groups.entry((var, lo, hi)).or_default();
            counters::bump_group(2);
            g.insert(a);
            g.insert(b);
        }
        self.const_merges = groups
            .into_iter()
            .map(|((var, lo, hi), units)| ConstMerge {
                var,
                lo,
                hi,
                units: units.into_iter().collect(),
            })
            .collect();
    }

    /// Whether continuous drivers of one constant were merged.
    pub(crate) fn merged_constants(&self) -> bool {
        !self.const_merges.is_empty()
    }

    /// Records the uniform constant value of an `input` op, for `proc::fold_bits`.
    pub(crate) fn set_const_input(&mut self, v: ValueId, bits: Bits) {
        self.const_inputs.insert(v, bits);
    }

    /// The uniform constant value of an `input` op, when every reachable instantiation of the
    /// module drives that input port with the same defined constant.
    pub(crate) fn const_input(&self, v: ValueId) -> Option<&Bits> {
        self.const_inputs.get(&v)
    }

    /// One warning (`RTL0265` for a variable) or note (`RTL0277` for a `wire` or `tri` net) for
    /// each group of drivers of one constant.
    fn constant_warnings(&self, cx: &mut Cx<'_>) {
        for m in &self.const_merges {
            let var = cx.md.vars.get(m.var as usize);
            let name = var.map_or("?", |v| v.name.as_str());
            let net = var.is_some_and(|v| is_net(v.kind));
            let drivers: Vec<String> = m
                .units
                .iter()
                .map(|u| {
                    let un = &self.units[*u as usize];
                    format!("{} at {}", un.what, at(cx, &un.span))
                })
                .collect();
            let mut d = if net {
                Diagnostic::new(
                    RTL0277,
                    format!(
                        "bits [{}:{}] of net `{name}` are driven by {} continuous drivers of the same defined constant, resolved into one driver under IEEE 1800-2023 Table 28-8: {}",
                        m.hi - 1,
                        m.lo,
                        m.units.len(),
                        drivers.join(", ")
                    ),
                )
            } else {
                Diagnostic::new(
                    RTL0265,
                    format!(
                        "bits [{}:{}] of `{name}` are driven by {} continuous drivers of the same constant, merged into one driver; IEEE 1800-2023 6.5 forbids multiple continuous assignments to a variable: {}",
                        m.hi - 1,
                        m.lo,
                        m.units.len(),
                        drivers.join(", ")
                    ),
                )
            };
            for u in &m.units {
                d = d.at(location(cx.ex, &self.units[*u as usize].span));
            }
            cx.diags.push(d.with_payload(serde_json::json!({
                "variable": name,
                "low": m.lo,
                "high": m.hi,
                "drivers": m.units.len(),
            })));
        }
    }

    /// Finds the tri-state drivers that write exactly the same bits of a `wire` or `tri` net
    /// (IEEE 1800-2023 6.6.1) and keeps one write of each such group in `writes`, so that the
    /// group is one writer of its bits. A group with a tri-state output of an instance is
    /// `RTL0246` when the instance does not give the enable (`lower::tristate`).
    fn group_tristate(
        &mut self,
        cx: &Cx<'_>,
        writes: &mut Vec<(u32, u32, u32, u32)>,
        errors: &mut Vec<Diagnostic>,
    ) {
        let mut by_range: BTreeMap<(u32, u32, u32), Vec<u32>> = BTreeMap::new();
        // The ranges that one unit writes twice, with that unit: an ordinary conflict, no group.
        let mut twice: BTreeMap<(u32, u32, u32), u32> = BTreeMap::new();
        for &(var, lo, hi, unit) in writes.iter() {
            let kind = cx.md.vars.get(var as usize).map(|v| v.kind);
            if self.units[unit as usize].tri && matches!(kind, Some(VarKind::Wire | VarKind::Tri)) {
                let members = by_range.entry((var, lo, hi)).or_default();
                if members.contains(&unit) {
                    twice.insert((var, lo, hi), unit);
                } else {
                    members.push(unit);
                }
            }
        }
        let mut drop: BTreeSet<(u32, u32, u32, u32)> = BTreeSet::new();
        for ((var, lo, hi), members) in by_range {
            if let Some(u) = twice.get(&(var, lo, hi)) {
                errors.push(self.overlap(cx, var, (lo, hi), *u, *u));
                drop.extend(members.iter().map(|m| (var, lo, hi, *m)));
                continue;
            }
            if members.len() < 2 {
                continue;
            }
            drop.extend(members[1..].iter().map(|u| (var, lo, hi, *u)));
            // An instance output merges when its callee exports the enable.
            let inst = members.iter().copied().find(|u| {
                let un = &self.units[*u as usize];
                un.kind == DriverKind::Inst && un.en.is_none()
            });
            if let Some(i) = inst {
                let other = members.iter().copied().find(|u| *u != i).unwrap_or(i);
                let mut e =
                    self.pair_error(cx, RTL0246, var, (lo, hi), (other.min(i), other.max(i)));
                let un = &self.units[i as usize];
                if let Some(why) = &un.why {
                    use std::fmt::Write as _;
                    let _ = write!(e.message, "; {} gives no enable because {why}", un.what);
                }
                errors.push(e);
            } else {
                self.merges.push(Merge {
                    var,
                    lo,
                    hi,
                    units: members,
                });
            }
        }
        writes.retain(|w| !drop.contains(w));
    }

    /// Tells the pieces of every merge which merge drives them.
    fn mark_merges(&mut self) {
        for (k, m) in self.merges.iter().enumerate() {
            if let Some(Some(st)) = self.vars.get_mut(m.var as usize) {
                for p in st
                    .pieces
                    .iter_mut()
                    .filter(|p| p.lo >= m.lo && p.hi <= m.hi)
                {
                    p.merge = Some(u32::try_from(k).unwrap_or(u32::MAX));
                    p.parts = vec![None; m.units.len()];
                }
            }
        }
    }

    /// The ops that merged drivers replaced (the `tristate` ops and the extracts of them): they are
    /// dead once the merge has taken their operands. The list is handed over once.
    pub(crate) fn take_merged_ops(&mut self) -> Vec<OpId> {
        std::mem::take(&mut self.merged_ops)
    }

    /// Tells `drive` which continuous assignment it drives for: net declaration assignment `k`.
    pub(crate) fn at_declaration(&mut self, k: usize) {
        if let Some(u) = self.decl_units.get(k) {
            self.current = *u;
        }
    }

    /// Tells `drive` which continuous assignment it drives for: assignment `k` of the module.
    pub(crate) fn at_assign(&mut self, k: usize) {
        if let Some(u) = self.assign_units.get(k) {
            self.current = *u;
        }
    }

    /// Tells `drive` which output connection of an instance it drives for: connection `k`, in
    /// the order of the instances and of their output ports.
    pub(crate) fn at_output(&mut self, k: usize) {
        if let Some(u) = self.out_units.get(k) {
            self.current = *u;
        }
    }

    /// The variables that the data of each unit reads, by unit: for an assignment the reads of
    /// its right side (of the data alone for a tri-state driver), for an instance output the
    /// reads of the connections of the input ports that its data reads in the callee, with the
    /// position of the port in `Unit::data`. The enable of a tri-state driver is not data.
    fn data_reads(
        &self,
        cx: &Cx<'_>,
        errors: &mut Vec<Diagnostic>,
    ) -> Vec<Vec<(Option<usize>, u32)>> {
        let mut out = Vec::with_capacity(self.units.len());
        for un in &self.units {
            let mut found: Vec<(Option<usize>, u32)> = Vec::new();
            let mut add = |port: Option<usize>, e: u32| match tristate::reads(cx, e) {
                Ok(r) => found.extend(r.into_iter().map(|v| (port, v))),
                Err(d) => errors.push(d),
            };
            if let Some(rhs) = un.rhs {
                // A pattern that fails to read is reported when the assignment is lowered; all
                // of its reads are taken then.
                match tristate::pattern(cx, rhs) {
                    Ok(Some(driver)) if driver.idle.is_some() => {}
                    Ok(Some(driver)) => add(None, driver.data),
                    _ => add(None, rhs),
                }
            }
            for (k, (_, e)) in un.data.iter().enumerate() {
                add(Some(k), *e);
            }
            out.push(found);
        }
        out
    }

    /// `RTL0249` for each assignment of a merge, and `RTL0261` for each instance output of a
    /// merge, whose data reads a net that can be z. The driver would count as x where it is
    /// enabled, and the priority mux would use its data instead of leaving the net to the other
    /// drivers. Also records the variables that such a tri-state driver drives (`z_fed`), and the
    /// sources of each net for `data_inputs`. `all` is every write of the module, sorted.
    fn z_data(&mut self, cx: &Cx<'_>, all: &[(u32, u32, u32, u32)], errors: &mut Vec<Diagnostic>) {
        let reads = self.data_reads(cx, errors);
        self.z_nets(cx, all, &reads);
        // The tri-state drivers whose data can be z, as unit -> the port and the variable read.
        let mut bad: BTreeMap<u32, (Option<usize>, u32)> = BTreeMap::new();
        for ((u, un), r) in (0u32..).zip(&self.units).zip(&reads) {
            let checked = if un.kind == DriverKind::Inst {
                un.tri && un.en.is_some()
            } else {
                un.tri
            };
            if !checked {
                continue;
            }
            if let Some(&found) = r.iter().find(|(_, v)| self.z.contains(v)) {
                bad.insert(u, found);
            }
        }
        for &(var, _, _, unit) in all {
            if bad.contains_key(&unit) {
                self.tainted.insert(var);
            }
        }
        let name = |v: u32| cx.md.vars.get(v as usize).map_or("?", |v| v.name.as_str());
        for m in &self.merges {
            for &u in &m.units {
                let Some(&(port, read)) = bad.get(&u) else {
                    continue;
                };
                let un = &self.units[u as usize];
                let (net, read) = (name(m.var), name(read));
                let d = match port.and_then(|k| un.data.get(k)) {
                    Some((port, _)) => Diagnostic::new(
                        RTL0261,
                        format!(
                            "the data of {} at {}, one of the tri-state drivers of `{net}`, reads its input port `{port}`, whose connection reads `{read}`, which can be z",
                            un.what,
                            at(cx, &un.span)
                        ),
                    )
                    .with_payload(
                        serde_json::json!({ "variable": net, "port": port, "reads": read }),
                    ),
                    None => Diagnostic::new(
                        RTL0249,
                        format!(
                            "the data of {} at {}, one of the tri-state drivers of `{net}`, reads `{read}`, which can be z",
                            un.what,
                            at(cx, &un.span)
                        ),
                    )
                    .with_payload(serde_json::json!({ "variable": net, "reads": read })),
                };
                errors.push(d.at(location(cx.ex, &un.span)));
            }
        }
    }

    /// The variables whose tri-state driver has data that reads a net that can be z. A module
    /// exports no enable for an output among them (see `lower::tristate`).
    pub(crate) fn z_fed(&self) -> &BTreeSet<u32> {
        &self.tainted
    }

    /// Whether `var` is a net that can be z (`z_nets`).
    pub(crate) fn can_be_z(&self, var: u32) -> bool {
        self.z.contains(&var)
    }

    /// The input ports that the data of each of `outs` reads through continuous assignments and
    /// instance outputs of the module: the values of `ports` (input port variable -> port) that
    /// a walk back over the sources of nets reaches, sorted. The walk starts at the sources of
    /// the output, a net or a variable that a tri-state driver drives (a plain variable is never
    /// z, so its output reads nothing), and stops at a variable and at a procedure, like
    /// `z_nets`; it leaves out the enable of a tri-state driver. The set of each net is found
    /// once, by strongly connected component in reverse topological order (Tarjan, with an
    /// explicit stack), so a cone that several outputs share is walked once and a loop of nets
    /// gets the union of its members.
    pub(crate) fn data_inputs(
        &self,
        cx: &Cx<'_>,
        outs: &[u32],
        ports: &BTreeMap<u32, usize>,
    ) -> Vec<Vec<usize>> {
        let succ = |v: u32| -> &[u32] {
            if cx.md.vars.get(v as usize).is_some_and(|x| is_net(x.kind)) {
                self.sources.get(&v).map_or(&[], Vec::as_slice)
            } else {
                &[]
            }
        };
        let mut sccs = Sccs::default();
        let mut out = Vec::with_capacity(outs.len());
        for &o in outs {
            let mut found: BTreeSet<usize> = BTreeSet::new();
            for &s in self.sources.get(&o).into_iter().flatten() {
                let c = sccs.visit(s, &succ, ports);
                found.extend(sccs.sets[c].iter().copied());
            }
            out.push(found.into_iter().collect());
        }
        out
    }

    /// Finds the nets that can be z: some of their bits are undriven or driven by a tri-state
    /// driver or by an instance output that can be z in its module, or the data of an assignment
    /// or of an instance output that drives them reads such a net (`reads`, by unit). Keeps them
    /// in `z`, and the sources of each net and of each variable that a tri-state driver drives
    /// in `sources`. `all` is every write of the module, sorted.
    fn z_nets(
        &mut self,
        cx: &Cx<'_>,
        all: &[(u32, u32, u32, u32)],
        reads: &[Vec<(Option<usize>, u32)>],
    ) {
        let mut z: BTreeSet<u32> = BTreeSet::new();
        // The nets that assignments drive from other nets: reader -> the nets written.
        let mut feeds: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        let mut covered: BTreeMap<u32, (u32, u32)> = BTreeMap::new();
        for &(var, lo, hi, unit) in all {
            let net = cx.md.vars.get(var as usize).is_some_and(|v| is_net(v.kind));
            let u = &self.units[unit as usize];
            // A variable is never z, but the data of a tri-state driver of a variable is data
            // of the output port that the variable is: its sources seed `data_inputs`.
            if net || u.tri {
                for &(_, r) in &reads[unit as usize] {
                    self.sources.entry(var).or_default().push(r);
                }
            }
            if !net {
                continue;
            }
            if u.tri || u.z {
                z.insert(var);
            }
            // The sorted writes of a variable: the bits below `end` are covered.
            let c = covered.entry(var).or_insert((0, 0));
            if lo <= c.1 {
                c.1 = c.1.max(hi);
            } else {
                // A gap before this write.
                z.insert(var);
                c.1 = hi;
            }
            for &(_, r) in &reads[unit as usize] {
                feeds.entry(r).or_default().push(var);
            }
        }
        // Bits above the last write are undriven (those below the first are a gap above).
        for (&var, &(_, end)) in &covered {
            let total = self.state(cx, var).map_or(0, |st| st.total);
            if end < total {
                z.insert(var);
            }
        }
        // Nets that nothing writes at all.
        for (i, v) in (0u32..).zip(&cx.md.vars) {
            if is_net(v.kind) && !covered.contains_key(&i) {
                z.insert(i);
            }
        }
        let mut work: Vec<u32> = z.iter().copied().collect();
        while let Some(v) = work.pop() {
            for t in feeds.get(&v).into_iter().flatten() {
                if z.insert(*t) {
                    work.push(*t);
                }
            }
        }
        self.z = z;
    }

    /// `RTL0202` for each write that starts inside an earlier write of the same variable.
    /// Two continuous drivers of a variable that write the same range with the same defined
    /// constant are no conflict; they are returned as pairs of units.
    fn overlaps(
        &mut self,
        cx: &Cx<'_>,
        writes: &[(u32, u32, u32, u32)],
        errors: &mut Vec<Diagnostic>,
    ) -> Vec<(u32, u32)> {
        let mut same = Vec::new();
        // The write with the highest end so far, per variable: sorted writes of one variable
        // overlap exactly when one starts below that end.
        let mut best: Option<(u32, u32, u32)> = None;
        for &(var, lo, hi, unit) in writes {
            if let Some((bvar, bhi, bunit)) = best
                && bvar == var
                && lo < bhi
            {
                let top = hi.min(bhi);
                if self.same_constant(cx, bunit, unit) {
                    same.push((bunit, unit));
                } else {
                    errors.push(self.overlap(cx, var, (lo, top), bunit, unit));
                }
            }
            match best {
                Some((bvar, bhi, _)) if bvar == var && bhi >= hi => {}
                _ => best = Some((var, hi, unit)),
            }
        }
        same
    }

    fn overlap(&self, cx: &Cx<'_>, var: u32, bits: (u32, u32), a: u32, b: u32) -> Diagnostic {
        let name = cx
            .md
            .vars
            .get(var as usize)
            .map_or("?", |v| v.name.as_str());
        let (ua, ub) = (&self.units[a as usize], &self.units[b as usize]);
        if ua.tri && ub.tri && a != b {
            let mergeable = matches!(
                cx.md.vars.get(var as usize).map(|v| v.kind),
                Some(VarKind::Wire | VarKind::Tri)
            );
            let code = if mergeable { RTL0245 } else { RTL0248 };
            return self.pair_error(cx, code, var, bits, (a, b));
        }
        Diagnostic::new(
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

    /// The error `code` for two tri-state drivers `(a, b)` of bits `[bits.0, bits.1)` of `var`.
    fn pair_error(
        &self,
        cx: &Cx<'_>,
        code: Code,
        var: u32,
        bits: (u32, u32),
        (a, b): (u32, u32),
    ) -> Diagnostic {
        let name = cx
            .md
            .vars
            .get(var as usize)
            .map_or("?", |v| v.name.as_str());
        let (ua, ub) = (&self.units[a as usize], &self.units[b as usize]);
        Diagnostic::new(
            code,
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
                        merge: None,
                        parts: Vec::new(),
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
            Diagnostic::new(RTL0252, format!("variable {var} is not in the module"))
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
                    merge: None,
                    parts: Vec::new(),
                });
                lo += l.width;
            }
            *slot = Some(VarState { total: lo, pieces });
        }
        slot.as_mut()
            .ok_or_else(|| Diagnostic::new(RTL0252, "variable state is missing"))
    }

    /// The Word IR name of the sequential element that holds bits `a..b` of a variable.
    pub(crate) fn seq_name(
        &self,
        cx: &Cx<'_>,
        base: &str,
        ty: u32,
        a: u32,
        b: u32,
    ) -> Option<String> {
        self.layouts.seq_name(cx.ex, base, ty, a, b)
    }

    /// The number of bits of the storage of `var`.
    ///
    /// # Errors
    /// `RTL0222` for a variable with too much storage.
    pub(crate) fn width(&mut self, cx: &Cx<'_>, var: u32) -> Result<u32, Diagnostic> {
        Ok(self.state(cx, var)?.total)
    }

    /// The value of bits `[lo, lo + width)` of `var`: the placeholders of the pieces they
    /// cover, joined by `concat`, and cut by `extract` at the ends.
    ///
    /// # Errors
    /// `RTL0252` for bits outside the variable, and the errors of the ops.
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
            return Err(Diagnostic::new(
                RTL0252,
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
            let (plo, phi, undriven_four, owner) = {
                let p = &self.vars[var as usize]
                    .as_ref()
                    .map_or(&[][..], |s| &s.pieces[..])[k];
                let undriven = p.owner.is_none() && p.four && !has_init;
                (p.lo, p.hi, undriven, p.owner)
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
            if owner.is_some_and(|u| {
                matches!(
                    self.units[u as usize].kind,
                    DriverKind::Comb | DriverKind::Latch
                )
            }) {
                self.reads.push(BitRead {
                    var,
                    lo: a,
                    hi: b,
                    span: *span,
                });
            }
            if a == plo && b == phi {
                parts.push(ph);
            } else {
                let sp = src(cx.ex, span);
                let op = cx.ir.add_op(
                    cx.m,
                    OpSpec::Extract {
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

    /// The value that a continuous assignment gives the placeholder `v`, when `v` is the
    /// placeholder of a piece that exactly one continuous assignment drives (a net declaration
    /// assignment counts as one). A piece of a procedure, a port or an instance output has no
    /// such value, and neither has a piece that nothing drives or that is not yet driven. The
    /// value may hold placeholders itself. A tri-state driver is an assignment too, but its
    /// value is a `tristate` op, which the fold of constants refuses.
    pub(crate) fn assigned_value(&self, v: ValueId) -> Option<ValueId> {
        let i = self
            .phs
            .binary_search_by_key(&v.raw(), |p| p.0.raw())
            .ok()?;
        let (_, var, k) = self.phs[i];
        let piece = &self.vars[var as usize].as_ref()?.pieces[k as usize];
        let unit = &self.units[piece.owner? as usize];
        if !matches!(unit.kind, DriverKind::Assign | DriverKind::Port) {
            return None;
        }
        piece.value
    }

    /// The placeholder of piece `k` of `var`, an `undef` made on the first use.
    fn piece_placeholder(
        &mut self,
        cx: &mut Cx<'_>,
        var: u32,
        k: usize,
        span: &Span,
    ) -> Result<ValueId, Diagnostic> {
        let piece = &mut self.vars[var as usize]
            .as_mut()
            .ok_or_else(|| Diagnostic::new(RTL0252, "variable state is missing"))?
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
            OpSpec::Undef {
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
    /// `RTL0106` when `value` does not have `width` bits, and `RTL0252` for bits outside the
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
            return Err(Diagnostic::new(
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
            return Err(Diagnostic::new(
                RTL0252,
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
            if let Some(g) = self.vars[var as usize]
                .as_ref()
                .and_then(|s| s.pieces[k].merge)
            {
                self.contribute(cx, (var, k), g, value, (plo - lo, phi - plo), span)?;
                continue;
            }
            let v = if plo == lo && phi == hi {
                value
            } else {
                let sp = src(cx.ex, span);
                let op = cx.ir.add_op(
                    cx.m,
                    OpSpec::Extract {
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
        Err(Diagnostic::new(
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
    /// Bits `[low, low + width)` of the tri-state value `value` drive piece `k` of `var`, which
    /// several drivers merge, for the unit `current`. The piece takes its value from the merge
    /// when its last driver has come; the drivers are in the order of `Merge::units`.
    fn contribute(
        &mut self,
        cx: &mut Cx<'_>,
        (var, k): (u32, usize),
        merge: u32,
        value: ValueId,
        (low, width): (u32, u32),
        span: &Span,
    ) -> Result<(), Diagnostic> {
        let (part, ops) = tristate::split(
            cx,
            value,
            (low, width),
            self.units[self.current as usize].en,
            span,
        )?;
        self.merged_ops.extend(ops);
        let slot = self.merges[merge as usize]
            .units
            .iter()
            .position(|u| *u == self.current);
        let piece = &mut self.vars[var as usize]
            .as_mut()
            .ok_or_else(|| Diagnostic::new(RTL0252, "variable state is missing"))?
            .pieces[k];
        match slot.and_then(|i| piece.parts.get_mut(i)) {
            Some(s @ None) => *s = Some(part),
            _ => {
                return Err(Diagnostic::new(
                    RTL0252,
                    format!(
                        "a driver drives bits of `{}` that its merge does not expect from it",
                        cx.md.vars[var as usize].name
                    ),
                )
                .at(location(cx.ex, span)));
            }
        }
        if piece.parts.iter().all(Option::is_some) {
            let parts: Vec<(ValueId, ValueId)> = piece.parts.iter().flatten().copied().collect();
            let v = tristate::merge(cx, &parts, span)?;
            if let Some(Some(st)) = self.vars.get_mut(var as usize) {
                st.pieces[k].value = Some(v);
            }
        }
        Ok(())
    }

    /// One note for each merge of tri-state drivers.
    fn merge_notes(&self, cx: &mut Cx<'_>) {
        for m in &self.merges {
            let name = cx
                .md
                .vars
                .get(m.var as usize)
                .map_or("?", |v| v.name.as_str());
            let drivers: Vec<String> = m
                .units
                .iter()
                .map(|u| {
                    let un = &self.units[*u as usize];
                    format!("{} at {}", un.what, at(cx, &un.span))
                })
                .collect();
            let mut d = Diagnostic::new(
                RTL0247,
                format!(
                    "bits [{}:{}] of `{name}` have {} tri-state drivers; the enabled drivers give their data, and they are a free value when no driver is enabled or two enabled drivers differ: {}",
                    m.hi - 1,
                    m.lo,
                    m.units.len(),
                    drivers.join(", ")
                ),
            );
            for u in &m.units {
                d = d.at(location(cx.ex, &self.units[*u as usize].span));
            }
            let d = d.with_payload(serde_json::json!({
                "variable": name,
                "low": m.lo,
                "high": m.hi,
                "drivers": m.units.len(),
            }));
            cx.diags.push(d);
        }
    }

    /// The value of piece `k` of `var`, which nothing drives: the initial value of the variable
    /// if it has one, else 0 for a two-state type and `undef` for a four-state type. It is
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
                .ok_or_else(|| Diagnostic::new(RTL0252, "variable state is missing"))?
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
                return Err(Diagnostic::new(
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
                OpSpec::Extract {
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
                .add_op(cx.m, OpSpec::Undef { width }, None, Some(sp))?
        } else {
            let zero = Bits::from_u64(width, 0)?;
            cx.ir.add_op(cx.m, OpSpec::Const(&zero), None, Some(sp))?
        };
        Ok(ValueId::new(cx.ir.op_results(op).start))
    }

    /// The value of bits `[lo, hi)` of `var`, which the combinational procedure that owns them
    /// assigns on no path: what bits that nothing drives read as (`default_value`), for each
    /// piece. The procedure is their only writer (a second one is `RTL0202`), so nothing else
    /// drives them. `resolve` warns about the ones that something reads.
    ///
    /// # Errors
    /// The errors of the initial value and of the ops.
    pub(crate) fn unassigned(
        &mut self,
        cx: &mut Cx<'_>,
        var: u32,
        (lo, hi): (u32, u32),
        span: &Span,
    ) -> Result<ValueId, Diagnostic> {
        let st = self.state(cx, var)?;
        let first = st.pieces.partition_point(|p| p.hi <= lo);
        let covered: Vec<(u32, u32, bool)> = st.pieces[first..]
            .iter()
            .take_while(|p| p.lo < hi)
            .map(|p| (p.lo.max(lo), p.hi.min(hi), p.four))
            .collect();
        let mut parts: Vec<ValueId> = Vec::with_capacity(covered.len());
        for (a, b, four) in covered {
            parts.push(self.default_value(cx, var, a, b, four, span)?);
            self.unassigned.push((var, a, b));
        }
        parts.reverse();
        if let [one] = parts.as_slice() {
            return Ok(*one);
        }
        let op = cx.ir.add_op(
            cx.m,
            OpSpec::Nary {
                kind: sc_word::OpKind::Concat,
                args: &parts,
            },
            None,
            Some(src(cx.ex, span)),
        )?;
        Ok(ValueId::new(cx.ir.op_results(op).start))
    }

    /// The bits of `unassigned` that something reads, as ascending ranges, and the place of the
    /// first read of each of their variables. The cost is that of two sorts, one walk over both
    /// lists and one search for each read.
    fn read_unassigned(&mut self) -> (BitRanges, BTreeMap<u32, Span>) {
        let mut first: BTreeMap<u32, Span> = BTreeMap::new();
        if self.unassigned.is_empty() {
            return (Vec::new(), first);
        }
        // The bits that are read, as disjoint ranges.
        let mut all: BitRanges = self.reads.iter().map(|r| (r.var, r.lo, r.hi)).collect();
        all.sort_unstable();
        let mut read: BitRanges = Vec::new();
        for (var, lo, hi) in all {
            match read.last_mut() {
                Some((v, _, h)) if *v == var && lo <= *h => *h = (*h).max(hi),
                _ => read.push((var, lo, hi)),
            }
        }
        self.unassigned.sort_unstable();
        let mut out: BitRanges = Vec::new();
        let mut at = 0;
        for &(var, lo, hi) in &self.unassigned {
            while read.get(at).is_some_and(|r| (r.0, r.2) <= (var, lo)) {
                at += 1;
            }
            let overlap = read[at..].iter().take_while(|r| (r.0, r.1) < (var, hi));
            out.extend(overlap.map(|r| (var, r.1.max(lo), r.2.min(hi))));
        }
        for r in &self.reads {
            let k = out.partition_point(|&(var, _, hi)| (var, hi) <= (r.var, r.lo));
            if out.get(k).is_some_and(|o| (o.0, o.1) < (r.var, r.hi)) {
                first.entry(r.var).or_insert(r.span);
            }
        }
        (out, first)
    }

    /// Records the latches `ops` (value, enabled value) that a combinational procedure infers
    /// for bits `ranges` of `var`, and their warning `RTL0204`; `resolve` decides them.
    pub(crate) fn latch(
        &mut self,
        var: u32,
        ranges: Vec<(u32, u32)>,
        ops: Vec<(ValueId, ValueId)>,
        warning: Diagnostic,
    ) {
        self.latches.push(Latch {
            var,
            ranges,
            ops,
            warning,
        });
    }

    /// Keeps the latches whose bits something reads, with their warning. A latch that nothing
    /// reads holds a value that no one sees (every read of the variable, in the procedure
    /// before it writes it, in another procedure, a continuous assignment, an instance
    /// connection or an output port, takes a placeholder of its piece), so it takes the value
    /// where it is enabled, as on the paths that assign the bits, and no warning.
    fn decide_latches(&mut self, cx: &mut Cx<'_>) -> Result<(), Diagnostic> {
        let mut map: BTreeMap<ValueId, ValueId> = BTreeMap::new();
        let mut dead: Vec<OpId> = Vec::new();
        for l in std::mem::take(&mut self.latches) {
            // The pieces are sorted and disjoint: the ones that overlap `lo..hi` start at the
            // first that ends above `lo`, so each range costs a search and its own pieces.
            let read = self.vars[l.var as usize].as_ref().is_some_and(|st| {
                l.ranges.iter().any(|&(lo, hi)| {
                    let first = st.pieces.partition_point(|p| p.hi <= lo);
                    st.pieces[first..]
                        .iter()
                        .take_while(|p| p.lo < hi)
                        .any(|p| p.ph.is_some())
                })
            });
            if read {
                cx.diags.push(l.warning);
                continue;
            }
            for (q, d) in l.ops {
                map.insert(q, d);
                dead.push(cx.ir.value_op(q));
            }
        }
        if dead.is_empty() {
            return Ok(());
        }
        cx.ir.replace_uses_map(&map)?;
        cx.ir.kill_ops(&dead)
    }

    /// Gives every placeholder the value of its driver and removes the placeholders.
    ///
    /// # Errors
    /// `RTL0217` for a chain of placeholders that comes back to itself, and the errors of the
    /// ops.
    pub(crate) fn resolve(mut self, cx: &mut Cx<'_>) -> Result<bool, Vec<Diagnostic>> {
        self.decide_latches(cx).map_err(|e| vec![e])?;
        let n = self.phs.len();
        self.merge_notes(cx);
        self.constant_warnings(cx);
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
        let (ranges, first) = self.read_unassigned();
        for (var, lo, hi) in ranges {
            let u = undriven.entry(var).or_insert_with(|| {
                order.push(var);
                Undriven {
                    ranges: Vec::new(),
                    first: first.get(&var).copied().unwrap_or(cx.md.span),
                }
            });
            u.ranges.push((lo, hi));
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
        // A placeholder that became a constant decides the ops that read it.
        let seeds: Vec<ValueId> = map.values().copied().collect();
        super::expr::refold(cx, &seeds).map_err(|e| vec![e])
    }

    fn undriven_warning(&self, cx: &Cx<'_>, var: u32, u: &Undriven) -> Diagnostic {
        let v = &cx.md.vars[var as usize];
        let range = |(lo, hi): (u32, u32)| format!("[{}:{lo}]", hi - 1);
        // What each range reads as, and the ranges that read alike, in order of appearance.
        let mut groups: Vec<(&str, Vec<String>)> = Vec::new();
        for r in &u.ranges {
            let four = self.vars[var as usize].as_ref().is_some_and(|st| {
                // The piece that holds the range.
                let k = st.pieces.partition_point(|p| p.hi <= r.0);
                st.pieces.get(k).is_some_and(|p| p.four)
            });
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
        Diagnostic::new(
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
        let mut d = Diagnostic::new(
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

/// The strongly connected components of the graph of net sources that `Drivers::data_inputs`
/// walks, each with the input ports that it reaches.
#[derive(Default)]
struct Sccs {
    /// The Tarjan index and low link of each visited variable.
    index: BTreeMap<u32, (u32, u32)>,
    /// The component of each variable whose component is done.
    comp: BTreeMap<u32, usize>,
    /// The input ports that each component reaches.
    sets: Vec<BTreeSet<usize>>,
    stack: Vec<u32>,
    next: u32,
}

impl Sccs {
    /// The component of `root`, after finding the components that it reaches; `succ` gives the
    /// sources of a variable. Iterative, so a long chain of nets does not recurse.
    fn visit<'g>(
        &mut self,
        root: u32,
        succ: &impl Fn(u32) -> &'g [u32],
        ports: &BTreeMap<u32, usize>,
    ) -> usize {
        if let Some(c) = self.comp.get(&root) {
            return *c;
        }
        // (variable, position of its next source)
        let mut calls: Vec<(u32, usize)> = Vec::new();
        self.open(root);
        calls.push((root, 0));
        while let Some(&(v, k)) = calls.last() {
            if let Some(&w) = succ(v).get(k) {
                if let Some(top) = calls.last_mut() {
                    top.1 += 1;
                }
                if self.comp.contains_key(&w) {
                    continue;
                }
                // Open and not done: on the stack, a loop.
                if let Some(&(wi, _)) = self.index.get(&w) {
                    self.lower(v, wi);
                } else {
                    self.open(w);
                    calls.push((w, 0));
                }
                continue;
            }
            calls.pop();
            let (vi, vl) = self.index.get(&v).copied().unwrap_or((0, 0));
            if let Some(&(p, _)) = calls.last() {
                self.lower(p, vl);
            }
            if vi == vl {
                self.close(v, succ, ports);
            }
        }
        self.comp.get(&root).copied().unwrap_or(0)
    }

    fn open(&mut self, v: u32) {
        self.index.insert(v, (self.next, self.next));
        self.next += 1;
        self.stack.push(v);
    }

    fn lower(&mut self, v: u32, to: u32) {
        if let Some(e) = self.index.get_mut(&v) {
            e.1 = e.1.min(to);
        }
    }

    /// Pops the component whose root is `v` and gives it the ports of its members and of the
    /// components that they reach, which are done.
    fn close<'g>(
        &mut self,
        v: u32,
        succ: &impl Fn(u32) -> &'g [u32],
        ports: &BTreeMap<u32, usize>,
    ) {
        let c = self.sets.len();
        let mut members = Vec::new();
        while let Some(w) = self.stack.pop() {
            self.comp.insert(w, c);
            members.push(w);
            if w == v {
                break;
            }
        }
        let mut set = BTreeSet::new();
        for &w in &members {
            if let Some(p) = ports.get(&w) {
                set.insert(*p);
            }
            for s in succ(w) {
                if let Some(&d) = self.comp.get(s)
                    && d != c
                {
                    set.extend(self.sets[d].iter().copied());
                }
            }
        }
        self.sets.push(set);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::Sccs;

    #[test]
    fn components_give_each_net_the_ports_it_reaches() {
        // Sources: 10 <- 11 <- 12 <- 11 (a loop of 11 and 12), 12 <- 1 (port 0); 13 <- 12 and
        // 2 (port 1), a cone shared with 10; 14 <- 15 <- 14, a loop that reaches no port.
        let g: BTreeMap<u32, Vec<u32>> = BTreeMap::from([
            (10, vec![11]),
            (11, vec![12]),
            (12, vec![11, 1]),
            (13, vec![12, 2]),
            (14, vec![15]),
            (15, vec![14]),
        ]);
        let succ = |v: u32| -> &[u32] { g.get(&v).map_or(&[], Vec::as_slice) };
        let ports = BTreeMap::from([(1, 0), (2, 1)]);
        let mut s = Sccs::default();
        let set = |s: &mut Sccs, v| {
            let c = s.visit(v, &succ, &ports);
            s.sets[c].iter().copied().collect::<Vec<usize>>()
        };
        assert_eq!(set(&mut s, 10), [0]);
        assert_eq!(set(&mut s, 13), [0, 1]);
        assert_eq!(set(&mut s, 12), [0]);
        assert_eq!(s.comp[&11], s.comp[&12], "a loop is one component");
        assert_eq!(set(&mut s, 14), [] as [usize; 0]);
        // Each variable is visited once: 10, 11, 12, 1, 13, 2, 14, 15.
        assert_eq!(s.next, 8);
    }
}
