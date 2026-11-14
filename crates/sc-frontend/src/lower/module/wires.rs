//! Inout ports and pins: the attach list of a module.
//!
//! An `inout` is a pad wire. It passes from a port of a module to the `inout` pins of
//! instances (black boxes of pad cells and the modules that lead to them) and is read and
//! driven by no logic of the design. The frontend lowers it beside the graph: the `inout`
//! ports of a module are `inout` ports of the Word module, and the nets that they and the
//! `inout` pins of its instances are connected to become entries of the attach list. An
//! output pin of an instance on such a net is the driver of the wire.
//!
//! [`scan`] runs before anything is lowered: it finds the nets, checks the connections and
//! reports the logic that reads or drives one (`RTL0272`, `RTL0273`). [`build`] runs after the
//! instances are lowered and writes the entries.
//!
//! The scan costs time in proportion to the module only when the module has an `inout` port
//! or an instance with an `inout` pin; any other module returns after its instances.

use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::Diagnostic;
use sc_word::{Member, MemberOf, OpId};

use super::super::expr::support::{expr_kids, expr_span};
use super::super::lvalue::written;
use super::super::name::Leaf;
use super::super::{Cx, location};
use super::Call;
use crate::codes::{RTL0272, RTL0273, RTL0274};
use crate::exchange::model::{Expr, PortDir, Span};

/// One range of a net that a port or pin covers.
struct Piece {
    /// The net, a variable of the module.
    var: u32,
    /// The bits `lo..hi` of the net.
    lo: u32,
    hi: u32,
    /// What covers them: the bits of the port or pin from `off` on, in the order of the net.
    of: Cover,
    /// The bit of the port or pin that is on bit `lo` of the net: 0 unless a pin is connected
    /// to a concatenation.
    off: u32,
}

enum Cover {
    /// The `inout` port of the module with this index among its `inout` ports.
    Port { port: u32, name: String },
    /// The pin `pin` (index among the `inout` ports of the callee) of instance `inst`.
    Pin { inst: usize, pin: u32 },
    /// Output `result` of instance `inst`.
    Drive { inst: usize, result: u32 },
    /// The input pin that is operand `pin` of instance `inst`, a load.
    Load { inst: usize, pin: u32 },
}

impl Plan {
    /// Whether input port `port` of the callee of instance `inst` is a load.
    pub(super) fn is_load(&self, inst: usize, port: usize) -> bool {
        self.loads.contains(&(inst, port))
    }
}

impl Cover {
    /// The order of the members of an entry: ports, pins, drivers.
    fn rank(&self) -> u8 {
        match self {
            Cover::Port { .. } => 0,
            Cover::Pin { .. } => 1,
            Cover::Drive { .. } => 2,
            Cover::Load { .. } => 3,
        }
    }
}

/// The nets and ranges of a module that are on wires.
#[derive(Default)]
pub(super) struct Plan {
    /// The nets: the variables of the `inout` ports and the variables that an `inout` pin is
    /// connected to.
    vars: BTreeSet<u32>,
    /// The input pins that are loads, as (instance, port of the callee): the lowering gives
    /// each a placeholder operand.
    loads: BTreeSet<(usize, usize)>,
    /// The ports, then the pins, then the drivers, in the order of the module.
    pieces: Vec<Piece>,
}

fn error(code: sc_api::diag::Code, message: String, cx: &Cx<'_>, span: &Span) -> Diagnostic {
    Diagnostic::new(code, message).at(location(cx.ex, span))
}

/// The expressions of the tree of `root`, added to `into`.
fn subtree(cx: &Cx<'_>, root: u32, into: &mut BTreeSet<u32>) {
    let mut stack = vec![root];
    while let Some(i) = stack.pop() {
        let Some(e) = usize::try_from(i).ok().and_then(|i| cx.md.exprs.get(i)) else {
            continue;
        };
        if into.insert(i) {
            stack.extend(expr_kids(cx, e));
        }
    }
}

/// The ranges of nets that `e` is, first item of a concatenation first, each as net, bits `lo`
/// and `hi`; `None` when it is not a net, a constant select or a concatenation of them.
fn selects(cx: &Cx<'_>, e: u32) -> Option<Vec<(u32, u32, u32)>> {
    let list = written(cx, e).ok()?;
    list.iter()
        .map(|w| {
            w.exact
                .then_some(w.range)
                .flatten()
                .map(|(lo, hi)| (w.var, lo, hi))
        })
        .collect()
}

/// The index among the results of the instance of the first result of output port `k`.
fn result_of(call: &Call, k: usize) -> u32 {
    let before: usize = call
        .callee
        .ports
        .iter()
        .take(k)
        .filter(|p| !p.input && !p.inout)
        .map(|p| p.widths.len())
        .sum();
    u32::try_from(before).unwrap_or(u32::MAX)
}

/// Finds the nets on wires and their members, and reports the connections that are not one
/// select of a net and the logic that reads or drives such a net.
#[allow(
    clippy::too_many_lines,
    reason = "the members, the drivers, the writes and the reads of one module in order"
)]
pub(super) fn scan(cx: &Cx<'_>, calls: &[Call], leaves: &[Vec<Leaf>]) -> (Plan, Vec<Diagnostic>) {
    let md = cx.md;
    let mut plan = Plan::default();
    let mut errs = Vec::new();
    let mut port = 0u32;
    for (p, l) in md.ports.iter().zip(leaves) {
        if let (PortDir::InOut, [leaf]) = (p.dir, l.as_slice()) {
            plan.vars.insert(p.var);
            plan.pieces.push(Piece {
                var: p.var,
                lo: 0,
                hi: leaf.width,
                of: Cover::Port {
                    port,
                    name: p.name.clone(),
                },
                off: 0,
            });
            port += 1;
        }
    }
    // The pins; the connections of the output pins wait until the nets are known.
    let mut legit: BTreeSet<u32> = BTreeSet::new();
    let mut outs: Vec<(usize, usize, u32)> = Vec::new();
    let mut ins: Vec<(usize, usize, u32)> = Vec::new();
    for (i, (inst, call)) in md.insts.iter().zip(calls).enumerate() {
        let mut pin = 0u32;
        for (k, p) in call.callee.ports.iter().enumerate() {
            let conn = call.conns.get(k).copied().flatten();
            if p.inout {
                let this = pin;
                pin += 1;
                let Some(e) = conn else { continue };
                subtree(cx, e, &mut legit);
                let width: u32 = p.widths.iter().sum();
                let total: u32 =
                    selects(cx, e).map_or(0, |l| l.iter().map(|(_, lo, hi)| hi - lo).sum());
                match selects(cx, e) {
                    Some(list) if total == width => {
                        // The first item is the most significant: the pin is cut from the top.
                        let mut top = width;
                        for (var, lo, hi) in list {
                            top -= hi - lo;
                            plan.vars.insert(var);
                            plan.pieces.push(Piece {
                                var,
                                lo,
                                hi,
                                of: Cover::Pin {
                                    inst: i,
                                    pin: this,
                                },
                                off: top,
                            });
                        }
                    }
                    Some(_) => errs.push(error(
                        RTL0274,
                        format!(
                            "inout pin `{}` of instance `{}` has {width} bits and its connection has {total}",
                            p.name, inst.name
                        ),
                        cx,
                        &inst.span,
                    )),
                    None => errs.push(error(
                        RTL0274,
                        format!(
                            "inout pin `{}` of instance `{}` is connected to something that is not a net, a constant select or a concatenation of them",
                            p.name, inst.name
                        ),
                        cx,
                        &inst.span,
                    )),
                }
            } else if !p.input
                && let Some(e) = conn
            {
                outs.push((i, k, e));
            } else if p.input
                && let Some(e) = conn
            {
                ins.push((i, k, e));
            }
        }
    }
    if plan.vars.is_empty() {
        return (plan, errs);
    }
    let name_of = |var: u32| md.vars.get(var as usize).map_or("", |v| v.name.as_str());
    // An output pin on a net is the driver of the wire.
    let mut consumed: BTreeSet<u32> = BTreeSet::new();
    for (i, k, e) in outs {
        subtree(cx, e, &mut consumed);
        let Ok(list) = written(cx, e) else { continue };
        let Some(hit) = list.iter().find(|w| plan.vars.contains(&w.var)) else {
            continue;
        };
        let (inst, call) = (&md.insts[i], &calls[i]);
        let p = &call.callee.ports[k];
        match (list.as_slice(), p.widths.as_slice()) {
            ([w], [width]) if w.exact && w.range.is_some_and(|(lo, hi)| hi - lo == *width) => {
                let (lo, hi) = w.range.unwrap_or((0, 0));
                plan.pieces.push(Piece {
                    var: w.var,
                    lo,
                    hi,
                    of: Cover::Drive {
                        inst: i,
                        result: result_of(call, k),
                    },
                    off: 0,
                });
            }
            _ => errs.push(error(
                RTL0274,
                format!(
                    "output pin `{}` of instance `{}` drives the inout net `{}` in a way that is not one select of it with the width of the pin",
                    p.name,
                    inst.name,
                    name_of(hit.var)
                ),
                cx,
                &inst.span,
            )),
        }
    }
    // An input pin of a cell that is connected to nets that are all on wires is a load.
    for (i, k, e) in ins {
        let (inst, call) = (&md.insts[i], &calls[i]);
        let p = &call.callee.ports[k];
        let [width] = p.widths.as_slice() else {
            continue;
        };
        let Some(list) = selects(cx, e) else { continue };
        let total: u32 = list.iter().map(|(_, lo, hi)| hi - lo).sum();
        if !cx.ir.is_library(call.callee.word)
            || total != *width
            || !list.iter().all(|(v, _, _)| plan.vars.contains(v))
        {
            continue;
        }
        let _ = inst;
        subtree(cx, e, &mut legit);
        plan.loads.insert((i, k));
        let before: usize = call
            .callee
            .ports
            .iter()
            .take(k)
            .filter(|q| q.input)
            .map(|q| q.widths.len())
            .sum();
        let mut top = *width;
        for (var, lo, hi) in list {
            top -= hi - lo;
            plan.pieces.push(Piece {
                var,
                lo,
                hi,
                of: Cover::Load {
                    inst: i,
                    pin: u32::try_from(before).unwrap_or(u32::MAX),
                },
                off: top,
            });
        }
    }
    // Writes: the left side of an assignment, an output argument of a call.
    let mut roots: Vec<u32> = md.assigns.iter().map(|a| a.lhs).collect();
    for e in &md.exprs {
        match e {
            Expr::Assign { lhs, .. } => roots.push(*lhs),
            Expr::Call { sub, args, .. } => {
                if let Some(sd) = md.subs.get(*sub as usize) {
                    roots.extend(
                        sd.args
                            .iter()
                            .zip(args)
                            .filter(|(a, _)| a.dir != PortDir::In)
                            .map(|(_, x)| *x),
                    );
                }
            }
            _ => {}
        }
    }
    for r in roots {
        subtree(cx, r, &mut consumed);
        let Ok(list) = written(cx, r) else { continue };
        if let (Some(w), Some(e)) = (
            list.iter().find(|w| plan.vars.contains(&w.var)),
            usize::try_from(r).ok().and_then(|r| md.exprs.get(r)),
        ) {
            errs.push(error(
                RTL0273,
                format!(
                    "logic drives the inout `{}`; tri-state logic on an inout is not supported",
                    name_of(w.var)
                ),
                cx,
                &expr_span(e),
            ));
        }
    }
    for v in &plan.vars {
        let var = &md.vars[*v as usize];
        if var.init.is_some() {
            errs.push(error(
                RTL0273,
                format!(
                    "logic drives the inout `{}` in its declaration; tri-state logic on an inout is not supported",
                    var.name
                ),
                cx,
                &var.span,
            ));
        }
    }
    // Reads: any other use of the net.
    for (i, e) in md.exprs.iter().enumerate() {
        let Expr::Ref { var, span, .. } = e else {
            continue;
        };
        let i = u32::try_from(i).unwrap_or(u32::MAX);
        if plan.vars.contains(var) && !legit.contains(&i) && !consumed.contains(&i) {
            errs.push(error(
                RTL0272,
                format!(
                    "logic reads the inout `{}`; tri-state logic on an inout is not supported",
                    name_of(*var)
                ),
                cx,
                span,
            ));
        }
    }
    (plan, errs)
}

/// Writes the attach list of the module: one entry for each range of a net that a port or pin
/// covers, named after the port when it has one and after the net otherwise. Bits of a net
/// that different pins cover are different entries.
///
/// # Errors
/// The errors of the Word IR (`add_attach`).
pub(super) fn build(
    cx: &mut Cx<'_>,
    inst_ops: &[Option<OpId>],
    plan: &Plan,
) -> Result<(), Diagnostic> {
    let md = cx.md;
    let mut by_var: BTreeMap<u32, Vec<&Piece>> = BTreeMap::new();
    for p in &plan.pieces {
        by_var.entry(p.var).or_default().push(p);
    }
    for (var, pieces) in by_var {
        let mut cuts: Vec<u32> = pieces.iter().flat_map(|p| [p.lo, p.hi]).collect();
        cuts.sort_unstable();
        cuts.dedup();
        let segments: Vec<(u32, u32)> = cuts
            .windows(2)
            .map(|w| (w[0], w[1]))
            .filter(|(s, e)| pieces.iter().any(|p| p.lo <= *s && *e <= p.hi))
            .collect();
        for (s, e) in &segments {
            let covering: Vec<&&Piece> =
                pieces.iter().filter(|p| p.lo <= *s && *e <= p.hi).collect();
            // An entry that only output pins and loads are on is no wire: nothing connects.
            if covering.iter().all(|p| p.of.rank() >= 2) {
                continue;
            }
            let mut members = Vec::with_capacity(covering.len());
            for rank in 0..4 {
                for p in covering.iter().filter(|p| p.of.rank() == rank) {
                    let (lo, hi) = (p.off + s - p.lo, p.off + e - p.lo);
                    let of = match &p.of {
                        Cover::Port { port, .. } => MemberOf::Port { port: *port },
                        Cover::Pin { inst, pin } => {
                            let Some(Some(op)) = inst_ops.get(*inst) else {
                                continue;
                            };
                            MemberOf::Pin {
                                inst: *op,
                                pin: *pin,
                            }
                        }
                        Cover::Load { inst, pin } => {
                            let Some(Some(op)) = inst_ops.get(*inst) else {
                                continue;
                            };
                            MemberOf::Load {
                                inst: *op,
                                pin: *pin,
                            }
                        }
                        Cover::Drive { inst, result } => {
                            let Some(Some(op)) = inst_ops.get(*inst) else {
                                continue;
                            };
                            MemberOf::Drive {
                                inst: *op,
                                result: *result,
                            }
                        }
                    };
                    // A port or pin is covered in full, so its bits start at `s - lo of the
                    // piece`; the member is the same range of the port or pin.
                    members.push(Member { of, lo, hi });
                }
            }
            let ports: Vec<&str> = covering
                .iter()
                .filter_map(|p| match &p.of {
                    Cover::Port { name, .. } => Some(name.as_str()),
                    _ => None,
                })
                .collect();
            let base = match ports.as_slice() {
                [one] => (*one).to_owned(),
                _ => md.vars[var as usize].name.clone(),
            };
            let name = if segments.len() == 1 {
                base
            } else if e - s == 1 {
                format!("{base}[{s}]")
            } else {
                format!("{base}[{}:{s}]", e - 1)
            };
            cx.ir.add_attach(cx.m, &name, &members)?;
        }
    }
    Ok(())
}
