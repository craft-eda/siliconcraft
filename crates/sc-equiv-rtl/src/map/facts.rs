//! The facts the mapping reads off the source for the search (`sc_equiv_model::facts`): an
//! untrusted proposer. A fact is recorded on signals of the module while a body is mapped
//! (the variables of `proc_ff`, the `case` statements of `proc_comb`) and placed on register
//! bits once the body is done ([`resolve`]). Nothing in the model reads a fact; the search
//! keeps it only as far as the induction proves it.
//!
//! - Enum (IEEE 1800-2023 6.19): a variable of an enum type that a clocked block stores holds
//!   one of the values of the type; so does each member of enum type of a packed struct
//!   variable. A cast can put any value in it (6.19.4), so this is a candidate only. An array
//!   of registers gives none.
//! - Case (12.5.3): a `unique`, `unique0` or `priority` case without `default` whose labels are
//!   all constants, at the top level of its block (no open branch, not in a subroutine): its
//!   selector matches a label. Without a match the mapping makes the assigned variables x (rule
//!   of the semantics page, which takes `unique0` like the others). The wildcard bits of a
//!   label are don't care bits of its cube.
//! - One-hot (12.5.3): a `unique`, `unique0` or `priority` case on the constant selector `1'b1`,
//!   at the top level of its block, whose labels are all one-bit expressions that are not
//!   constants. `unique` and `unique0`: at most one label is 1 (two matches are x); without
//!   `default` at least one (no match is x), so exactly one. `priority` without `default`: at
//!   least one.
//!
//! Costs: an enum fact costs the members of its type (at most [`MAX_FACT_CUBES`]), a case its
//! labels; [`resolve`] is one pass over the nodes and registers of the module plus at most
//! [`MAX_STEPS`] steps per fact bit and `O(bits * cubes)` per fact.

use std::collections::{BTreeSet, HashMap};

use sc_equiv_model::facts::{Fact, FactKind, RegLit};
use sc_equiv_model::ir::{Bit4, Bits4, Module, Op, SigId};

use crate::ast::{Node, NodeId, Value};
use crate::map::constant::{Target, parse_int};
use crate::map::expr::ExprCtx;

/// The most bits of a fact the mapping records.
pub const MAX_FACT_BITS: usize = 32;
/// The most cubes of a fact the mapping records.
pub const MAX_FACT_CUBES: usize = 256;
/// The most nodes [`resolve`] follows from a fact bit to a register.
pub const MAX_STEPS: u32 = 16;
/// The most register bits one position of a fact reads through selections.
const MAX_ALTERNATIVES: usize = 4;
/// The most nodes [`resolve`] visits for one position, all arms together.
const MAX_VISITS: u32 = 64;
/// The deepest nesting of packed structs read for enum members.
const MAX_DEPTH: u32 = 16;
/// The most enum fields read from one type (the elements of a packed array count one each).
const MAX_FIELDS: usize = 64;
/// The most type nodes one walk visits.
const MAX_WALK_VISITS: u64 = 1024;

/// A fact on signal bits of the module under construction.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct RawFact {
    /// The kind.
    pub kind: FactKind,
    /// The construct, for people.
    pub source: String,
    /// The signal bits, one per position.
    pub bits: Vec<(SigId, u32)>,
    /// The cubes, each as wide as `bits`; an x bit is a don't care.
    pub allowed: Vec<Bits4>,
}

/// An enum member of the type of a variable: its lowest bit, width, values and type name.
pub(crate) struct EnumField {
    pub lo: u32,
    pub width: u32,
    pub values: Vec<Bits4>,
    pub name: String,
}

/// A register bit that a signal bit reads, with the arm choices (selection node, arm) on the way.
type Reach = (Vec<(usize, bool)>, RegLit);

/// The counts of [`resolve`].
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Resolved {
    /// Facts with no position on a register bit, or wider than the caps, by kind
    /// ([`FactKind::ALL`] order).
    pub unresolved: [u64; 4],
    /// Positions left out of a fact that kept others: a bit that reaches no register bit, or a
    /// register bit an earlier position names.
    pub positions_dropped: u64,
}

fn kind_index(k: FactKind) -> usize {
    match k {
        FactKind::Enum => 0,
        FactKind::EnumPort => 1,
        FactKind::Case => 2,
        FactKind::OneHot => 3,
    }
}

/// The node a type field of `holder` names (a node or a link), without resolving aliases.
fn type_id(ctx: &ExprCtx<'_>, holder: &Node, key: &str) -> Option<NodeId> {
    match holder.get(key) {
        Some(Value::Node(id)) => Some(*id),
        Some(Value::Link(l)) => ctx.ast.target(l).ok(),
        _ => None,
    }
}

/// The node a member entry of a type names: the node itself, or the target of a link (the
/// members of a type declared in a package are links to the symbols of the package).
fn member(ctx: &ExprCtx<'_>, v: &Value) -> Option<NodeId> {
    match v {
        Value::Node(id) => Some(*id),
        Value::Link(l) => ctx.ast.target(l).ok(),
        _ => None,
    }
}

/// The values of the enum type `id`, or `None` when one is not a two-valued constant of the
/// width. Past [`MAX_FACT_CUBES`] values it stops with one more, so [`resolve`] counts the
/// fact as too wide.
fn enum_values(ctx: &ExprCtx<'_>, id: NodeId, width: u32, signed: bool) -> Option<Vec<Bits4>> {
    let ast = ctx.ast;
    let t = ast.node(id).ok()?;
    let Some(Value::List(items)) = t.get("members") else {
        return None;
    };
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for it in items {
        let Some(vid) = member(ctx, it) else { continue };
        let v = ast.node(vid).ok()?;
        if v.kind != "EnumValue" {
            continue;
        }
        let Some(Value::Const(text)) = v.get("value") else {
            return None;
        };
        let bits = parse_int(text, Target { width, signed }).ok()?;
        if !bits.is_two_valued() || bits.width() != width {
            return None;
        }
        let key: Vec<bool> = bits.bits().iter().map(|b| *b == Bit4::One).collect();
        if seen.insert(key) {
            out.push(bits);
        }
        if out.len() > MAX_FACT_CUBES {
            break;
        }
    }
    (!out.is_empty()).then_some(out)
}

/// The enum members of the type of `holder` (a variable or a struct field), lowest bit
/// relative to the type, packed struct members from the most significant bit down. A type the
/// rule cannot read gives none; it never refuses the design.
pub(crate) fn enum_fields(ctx: &mut ExprCtx<'_>, holder: &Node) -> Vec<EnumField> {
    let mut w = Walk::default();
    walk(ctx, holder, 0, 0, &mut w);
    ctx.fact_walk_visits += w.visits;
    w.out
}

/// The state of the walk over one type: the fields found, the type nodes visited (bounded by
/// [`MAX_WALK_VISITS`]) and the values of each enum type, read once.
#[derive(Default)]
struct Walk {
    out: Vec<EnumField>,
    visits: u64,
    values: std::collections::HashMap<NodeId, Option<Vec<Bits4>>>,
}

fn walk(ctx: &mut ExprCtx<'_>, holder: &Node, lo: u32, depth: u32, w: &mut Walk) {
    let Some(first) = type_id(ctx, holder, "type") else {
        return;
    };
    let Ok(id) = ctx.resolved_type(holder, "type") else {
        return;
    };
    walk_type(ctx, first, id, lo, depth, w);
}

/// The enum members of the type `id` (`first` is the node the declaration names, for the name
/// of an enum type), from bit `lo`.
fn walk_type(ctx: &mut ExprCtx<'_>, first: NodeId, id: NodeId, lo: u32, depth: u32, w: &mut Walk) {
    w.visits += 1;
    if depth > MAX_DEPTH || w.out.len() >= MAX_FIELDS || w.visits > MAX_WALK_VISITS {
        return;
    }
    let ast = ctx.ast;
    let Ok(t) = ast.node(id) else { return };
    match t.kind.as_str() {
        "EnumType" => {
            let Ok(info) = ctx.type_node(id, 0) else {
                return;
            };
            let name = ast
                .node(first)
                .ok()
                .map(|n| n.name.clone())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| "enum".to_owned());
            let values = w
                .values
                .entry(id)
                .or_insert_with(|| enum_values(ctx, id, info.width, info.signed))
                .clone();
            if let Some(values) = values {
                w.out.push(EnumField {
                    lo,
                    width: info.width,
                    values,
                    name,
                });
            }
        }
        "PackedArrayType" => {
            // Each element is a field of its own, at most MAX_FIELDS of them.
            let Some(efirst) = type_id(ctx, t, "elementType") else {
                return;
            };
            let Ok(eid) = ctx.resolved_type(t, "elementType") else {
                return;
            };
            let Ok(einfo) = ctx.type_node(eid, 0) else {
                return;
            };
            let Some(Value::Str(range)) = t.get("range") else {
                return;
            };
            let Some((l, r)) = crate::map::expr::parse_range(range) else {
                return;
            };
            let count = (i128::from(l) - i128::from(r)).unsigned_abs() + 1;
            if einfo.width == 0 || count > MAX_FIELDS as u128 {
                return;
            }
            let mut at = lo;
            for k in 0..count {
                let before = w.out.len();
                walk_type(ctx, efirst, eid, at, depth + 1, w);
                // The elements have one type: an element that gave no field gives none for
                // the others, so a nest of arrays without enums costs one path, not a product.
                if k == 0 && w.out.len() == before {
                    break;
                }
                at = at.saturating_add(einfo.width);
            }
        }
        "PackedStructType" => {
            let Some(Value::List(items)) = t.get("members") else {
                return;
            };
            let mut fields: Vec<&Node> = Vec::new();
            for it in items {
                let Some(fid) = member(ctx, it) else { continue };
                let Ok(f) = ast.node(fid) else { return };
                if f.kind == "Field" {
                    fields.push(f);
                }
            }
            // The first member holds the most significant bits.
            let mut at = lo;
            for f in fields.iter().rev() {
                let Ok(info) = ctx.type_of(f) else { return };
                walk(ctx, f, at, depth + 1, w);
                at = at.saturating_add(info.width);
            }
        }
        _ => {}
    }
}

/// The enum facts of the variable `holder` stored in its signal `sig`: one for each enum
/// member of its type (the whole variable, or a member of a packed struct).
pub(crate) fn enum_facts(ctx: &mut ExprCtx<'_>, holder: &Node, sig: SigId) -> Vec<RawFact> {
    let module = ctx.module.name.clone();
    let at = crate::ast::place(&ctx.ast.files, holder);
    enum_fields(ctx, holder)
        .into_iter()
        .map(|f| RawFact {
            kind: FactKind::Enum,
            source: format!(
                "enum `{}` of `{}` bits {}..{} in `{module}` at {at}",
                f.name,
                holder.name,
                f.lo,
                f.lo + f.width
            ),
            bits: (0..f.width).map(|k| (sig, f.lo + k)).collect(),
            allowed: f.values,
        })
        .collect()
}

/// The enum facts of an input port `port` of the instance `inst` whose connection is `sig`: one
/// for each enum member of the port type. The registers that feed `sig` hold the values of the
/// type when the source keeps to it; the registers may be plain vectors, so this is a guess that
/// only the induction can prove.
pub(crate) fn enum_port_facts(
    ctx: &mut ExprCtx<'_>,
    port: &Node,
    inst: &str,
    sig: SigId,
) -> Vec<RawFact> {
    let module = ctx.module.name.clone();
    let at = crate::ast::place(&ctx.ast.files, port);
    let width = ctx.module.sigs.get(sig.index()).map_or(0, |g| g.width);
    enum_fields(ctx, port)
        .into_iter()
        .filter(|f| f.lo + f.width <= width)
        .map(|f| RawFact {
            kind: FactKind::EnumPort,
            source: format!(
                "enum `{}` of port `{}` bits {}..{} of instance `{inst}` in `{module}` at {at}",
                f.name,
                port.name,
                f.lo,
                f.lo + f.width
            ),
            bits: (0..f.width).map(|k| (sig, f.lo + k)).collect(),
            allowed: f.values,
        })
        .collect()
}

/// A label of a case for [`case_facts`]: its signal, and for a constant its bits with the
/// wildcards as x.
pub(crate) struct CaseLabel {
    pub sig: SigId,
    pub cube: Option<Bits4>,
}

/// The keyword of a checked case.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Check {
    Unique,
    Unique0,
    Priority,
}

/// The facts of a checked case (see the module description): its module and position, its
/// keyword, whether it has a `default`, its selector (and its constant value) and labels. A
/// constant label with an x or z bit that no wildcard covers never matches a two-valued
/// selector and is left out by the caller.
pub(crate) fn case_facts(
    module: &str,
    at: &str,
    check: Check,
    default: bool,
    sel: (SigId, u32),
    sel_const: Option<&Bits4>,
    labels: &[CaseLabel],
) -> Vec<RawFact> {
    let mut out = Vec::new();
    if labels.is_empty() {
        return out;
    }
    let word = match check {
        Check::Unique => "unique",
        Check::Unique0 => "unique0",
        Check::Priority => "priority",
    };
    let all_const = labels.iter().all(|l| l.cube.is_some());
    if !default && all_const && sel_const.is_none() {
        let mut allowed: Vec<Bits4> = Vec::new();
        for l in labels {
            if let Some(c) = &l.cube
                && !allowed.contains(c)
            {
                allowed.push(c.clone());
            }
        }
        out.push(RawFact {
            kind: FactKind::Case,
            source: format!("{word} case without default in `{module}` at {at}"),
            bits: (0..sel.1).map(|k| (sel.0, k)).collect(),
            allowed,
        });
    }
    let one = sel_const.is_some_and(|c| c.bits() == [Bit4::One]);
    if !one || labels.iter().any(|l| l.cube.is_some()) {
        return out;
    }
    let n = labels.len();
    let width = u32::try_from(n).unwrap_or(u32::MAX);
    let at_most_one = check != Check::Priority;
    let at_least_one = !default;
    let hot = |i: usize, rest: Bit4| -> Bits4 {
        Bits4::new(
            (0..n)
                .map(|k| if k == i { Bit4::One } else { rest })
                .collect(),
        )
    };
    let (allowed, what): (Vec<Bits4>, &str) = match (at_most_one, at_least_one) {
        (true, true) => ((0..n).map(|i| hot(i, Bit4::Zero)).collect(), "one-hot"),
        (true, false) => {
            let mut v: Vec<Bits4> = (0..n).map(|i| hot(i, Bit4::Zero)).collect();
            v.push(Bits4::repeat(Bit4::Zero, width));
            (v, "at most one")
        }
        (false, true) => ((0..n).map(|i| hot(i, Bit4::X)).collect(), "at least one"),
        (false, false) => return out,
    };
    out.push(RawFact {
        kind: FactKind::OneHot,
        source: format!("{word} case (1'b1) in `{module}` at {at}: {n} labels {what}"),
        bits: labels.iter().map(|l| (l.sig, 0)).collect(),
        allowed,
    });
    out
}

/// The cubes `allowed` on the positions `keep` only, without repeats, in order.
fn project(allowed: &[Bits4], keep: &[usize]) -> Vec<Bits4> {
    let mut out: Vec<Bits4> = Vec::new();
    let mut seen = BTreeSet::new();
    for c in allowed {
        let cube = Bits4::new(
            keep.iter()
                .map(|&p| c.bits().get(p).copied().unwrap_or(Bit4::X))
                .collect(),
        );
        if seen.insert(cube.bits().iter().map(|b| b.to_char()).collect::<String>()) {
            out.push(cube);
        }
    }
    out
}

/// Places the facts recorded for `module` on its register bits: each bit is followed from its
/// signal through `Slice`, `Concat` and `Not` (which inverts) to the output of a register, at
/// most [`MAX_STEPS`] nodes. A bit that reaches no register bit, or a register bit an earlier
/// position names, is left out of the fact (its cubes drop that position, so every clause over
/// the other positions still follows from the fact). A fact with no position left, or with
/// more than [`MAX_FACT_BITS`] bits or [`MAX_FACT_CUBES`] cubes, is counted as unresolved.
/// Equal facts are kept once, in recording order. One pass over the nodes and registers, then
/// the steps of the bits.
#[must_use]
#[allow(
    clippy::too_many_lines,
    reason = "one pass: the walk of a bit to registers, then the facts"
)]
pub fn resolve(module: &Module, raw: Vec<RawFact>, counts: &mut Resolved) -> Vec<Fact> {
    let mut driver: HashMap<SigId, usize> = HashMap::new();
    for (i, n) in module.nodes.iter().enumerate() {
        driver.insert(n.out, i);
    }
    let mut q_of: HashMap<SigId, u32> = HashMap::new();
    for (i, r) in module.regs.iter().enumerate() {
        q_of.insert(r.q, u32::try_from(i).unwrap_or(u32::MAX));
    }
    let width = |s: SigId| module.sigs.get(s.index()).map_or(0, |g| g.width);
    // The register bits a signal bit reads, each with the arms it went through (the node of
    // the selection and the arm). Only when `mux` does the walk enter a selection, by both data
    // arms; at most MAX_ALTERNATIVES register bits and MAX_VISITS nodes for one position.
    let bits_of = |s0: SigId, b0: u32, mux: bool| -> Vec<Reach> {
        let mut found: Vec<Reach> = Vec::new();
        let mut work = vec![(s0, b0, false, 0u32, Vec::new())];
        let mut visits = 0u32;
        while let Some((mut s, mut b, mut inverted, mut steps, mut path)) = work.pop() {
            while steps <= MAX_STEPS && found.len() < MAX_ALTERNATIVES {
                visits += 1;
                if visits > MAX_VISITS {
                    return found;
                }
                steps += 1;
                if let Some(&reg) = q_of.get(&s) {
                    let l = RegLit {
                        reg,
                        bit: b,
                        inverted,
                    };
                    if !found.iter().any(|(_, x)| *x == l) {
                        found.push((path, l));
                    }
                    break;
                }
                let Some(&ni) = driver.get(&s) else { break };
                let Some(n) = module.nodes.get(ni) else { break };
                match &n.op {
                    Op::Slice { lo, .. } => {
                        let (Some(&a), Some(nb)) = (n.args.first(), b.checked_add(*lo)) else {
                            break;
                        };
                        s = a;
                        b = nb;
                    }
                    Op::Not => {
                        let Some(&a) = n.args.first() else { break };
                        s = a;
                        inverted = !inverted;
                    }
                    Op::Concat => {
                        // The first operand holds the most significant bits.
                        let mut at = 0u32;
                        let mut hit = None;
                        for a in n.args.iter().rev() {
                            let w = width(*a);
                            if b < at + w {
                                hit = Some((*a, b - at));
                                break;
                            }
                            at += w;
                        }
                        let Some(h) = hit else { break };
                        (s, b) = h;
                    }
                    Op::Mux { .. } if mux && n.args.len() == 3 => {
                        // The else arm later on the stack, so the then arm is first.
                        let mut other = path.clone();
                        other.push((ni, false));
                        work.push((n.args[2], b, inverted, steps, other));
                        path.push((ni, true));
                        s = n.args[1];
                    }
                    _ => break,
                }
            }
        }
        found
    };
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for f in raw {
        let k = kind_index(f.kind);
        if f.bits.len() > MAX_FACT_BITS || f.allowed.len() > MAX_FACT_CUBES {
            counts.unresolved[k] += 1;
            continue;
        }
        // The register bits of each position; one fact per alternative.
        let alts: Vec<Vec<Reach>> = f
            .bits
            .iter()
            .map(|(sg, b)| bits_of(*sg, *b, f.kind == FactKind::EnumPort))
            .collect();
        // The alternatives: each distinct arm path of any position. An alternative takes, at
        // every position, a register bit whose path agrees with it on the selections they
        // share, so the bits of one fact come from the same arm choices; a position with none
        // is left out.
        let mut paths: Vec<&Vec<(usize, bool)>> = Vec::new();
        for (pa, _) in alts.iter().flatten() {
            if !paths.contains(&pa) && paths.len() < MAX_ALTERNATIVES {
                paths.push(pa);
            }
        }
        if paths.is_empty() {
            counts.unresolved[k] += 1;
            continue;
        }
        let agree = |x: &[(usize, bool)], y: &[(usize, bool)]| {
            x.iter()
                .all(|(n, arm)| y.iter().all(|(m, other)| n != m || arm == other))
        };
        let mut most_left_out = 0usize;
        for want in paths {
            // The positions kept, and their register bits.
            let mut keep: Vec<usize> = Vec::new();
            let mut bits: Vec<RegLit> = Vec::new();
            let mut used = BTreeSet::new();
            for (p, a) in alts.iter().enumerate() {
                if let Some((_, l)) = a.iter().find(|(pa, _)| agree(pa, want))
                    && used.insert((l.reg, l.bit))
                {
                    keep.push(p);
                    bits.push(*l);
                }
            }
            if keep.is_empty() {
                continue;
            }
            most_left_out = most_left_out.max(f.bits.len() - keep.len());
            let allowed = project(&f.allowed, &keep);
            let key = (
                bits.clone(),
                allowed
                    .iter()
                    .map(|c| c.bits().iter().map(|b| b.to_char()).collect::<String>())
                    .collect::<Vec<_>>(),
            );
            if !seen.insert(key) {
                continue;
            }
            out.push(Fact {
                kind: f.kind,
                source: f.source.clone(),
                bits,
                allowed,
            });
        }
        // Counted once per fact: the most positions any alternative left out.
        counts.positions_dropped += most_left_out as u64;
    }
    out
}
