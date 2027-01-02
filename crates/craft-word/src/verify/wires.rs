//! The rules of the wires: the `inout` ports and the attach lists (`crate::attach`).
//!
//! `WRD0123` a bit is in the graph or on a wire, never both: an output pin that drives a wire
//! is read by no op. `WRD0124` a wire has at most one driver pin. `WRD0125` the members of a
//! wire have one width. `WRD0126` every bit of an `inout` port is on a wire. `WRD0127` a bit is
//! on one wire. References that do not resolve are `WRD0103`, ranges outside a port `WRD0101`,
//! a port name that is taken `WRD0105`.

use std::collections::{BTreeMap, BTreeSet};

use craft_api::diag::Diagnostic;

use super::{Ctx, Obj, Sink};
use crate::attach::{Member, MemberOf};
use crate::codes::{
    WRD0101, WRD0103, WRD0105, WRD0123, WRD0124, WRD0125, WRD0126, WRD0127, WRD0128, WRD0129,
    WRD0130,
};
use crate::ids::{OpId, StrId, ValueId, WModuleId};
use crate::op::OpKind;

pub(super) fn check(ctx: &Ctx<'_>, sink: &mut Sink) {
    for m in 0..ctx.mods {
        if ctx.module_alive(m) {
            check_module(ctx, sink, WModuleId::new(m));
        }
    }
    check_flat_drivers(ctx, sink);
}

/// `WRD0130`: a flat wire of a top with several drivers. The tops are the live ordinary modules
/// that no live module instantiates; a design with no wire is not flattened.
fn check_flat_drivers(ctx: &Ctx<'_>, sink: &mut Sink) {
    let ir = ctx.ir;
    if (0..ctx.mods)
        .all(|m| !ctx.module_alive(m) || ir.attach_entries(WModuleId::new(m)).is_empty())
    {
        return;
    }
    let mut called = BTreeSet::new();
    for m in 0..ctx.mods {
        if !ctx.module_alive(m) {
            continue;
        }
        for o in &ctx.ops_by_module[m as usize] {
            let op = OpId::new(*o);
            if ir.op_kind(op) == OpKind::Inst {
                called.insert(ir.op_attr(op)[0]);
            }
        }
    }
    for m in 0..ctx.mods {
        let id = WModuleId::new(m);
        if !ctx.module_alive(m) || ir.is_library(id) || called.contains(&m) {
            continue;
        }
        for drivers in ir.flat_wire_drivers(id) {
            let mname = ctx
                .valid_module_name(m)
                .map_or_else(|| format!("wmod#{m}"), str::to_owned);
            sink.push(
                Obj::Module,
                m,
                Diagnostic::new(
                    WRD0130,
                    format!(
                        "a wire of module {mname:?} has {} drivers: {}",
                        drivers.len(),
                        drivers.join(", ")
                    ),
                )
                .with_payload(serde_json::json!({"module": mname})),
            );
        }
    }
}

/// The key of a port or pin in the coverage map: kind, port or instance, pin or result.
type Key = (u8, u32, u32);

fn key(of: MemberOf) -> Key {
    match of {
        MemberOf::Port { port } => (0, port, 0),
        MemberOf::Pin { inst, pin } => (1, inst.raw(), pin),
        MemberOf::Drive { inst, result } => (2, inst.raw(), result),
        MemberOf::Load { inst, pin } => (3, inst.raw(), pin),
    }
}

/// The readers of each value: the op and the bits it reads (`None`: all).
type Readers = BTreeMap<u32, Vec<(u32, Option<(u32, u32)>)>>;

/// The users of the values of module `m`: value to the first op that reads it, and what it
/// reads of it (an `extract` reads a range, any other op the whole value).
fn readers(ctx: &Ctx<'_>, m: u32) -> Readers {
    let ir = ctx.ir;
    let mut out: Readers = BTreeMap::new();
    for o in &ctx.ops_by_module[m as usize] {
        let op = OpId::new(*o);
        let range = (ir.op_kind(op) == OpKind::Extract).then(|| {
            let low = ir.op_attr(op)[0];
            let w = ir
                .op_results(op)
                .next()
                .map_or(0, |r| ir.value_width(ValueId::new(r)));
            (low, low + w)
        });
        for v in ir.op_args(op) {
            out.entry(v.raw()).or_default().push((*o, range));
        }
    }
    out
}

#[allow(clippy::too_many_lines, reason = "the five rules, one after the other")]
fn check_module(ctx: &Ctx<'_>, sink: &mut Sink, m: WModuleId) {
    let ir = ctx.ir;
    let mname = ctx
        .valid_module_name(m.raw())
        .map_or_else(|| format!("wmod#{}", m.raw()), str::to_owned);
    let fault = |sink: &mut Sink, d: Diagnostic| {
        sink.push(
            Obj::Module,
            m.raw(),
            d.with_payload(serde_json::json!({"module": mname})),
        );
    };
    let ports = ir.inout_ports(m);
    // The names of the inout ports are port names like the others.
    let mut taken: BTreeSet<&str> = BTreeSet::new();
    for o in ctx.inputs[m.index()].iter().chain(&ctx.outputs[m.index()]) {
        let s = ir.ops_attr.get(*o)[0];
        if s < ir.strings.len() {
            taken.insert(ir.str(StrId::new(s)));
        }
    }
    for p in &ports {
        if !taken.insert(p.name) {
            fault(
                sink,
                Diagnostic::new(
                    WRD0105,
                    format!(
                        "inout port {:?} of module {mname:?} repeats a port name",
                        p.name
                    ),
                ),
            );
        }
    }
    let entries = ir.attach_entries(m);
    let mut name_count: BTreeMap<&str, u32> = BTreeMap::new();
    if !entries.is_empty() {
        for o in &ctx.ops_by_module[m.index()] {
            let op = OpId::new(*o);
            if ir.op_kind(op) == OpKind::Inst {
                let s = ir.op_attr(op)[1];
                if s < ir.strings.len() {
                    *name_count.entry(ir.str(StrId::new(s))).or_default() += 1;
                }
            }
        }
    }
    let mut ambiguous: BTreeSet<String> = BTreeSet::new();
    let mut cover: BTreeMap<Key, (u32, Vec<Option<usize>>)> = BTreeMap::new();
    let mut users: Option<Readers> = None;
    let inst_name = |inst: OpId| ir.str(StrId::new(ir.op_attr(inst)[1])).to_owned();
    let describe = |mem: &Member| -> String {
        match mem.of {
            MemberOf::Port { port } => ports
                .get(port as usize)
                .map_or_else(|| format!("inout port #{port}"), |p| p.name.to_owned()),
            MemberOf::Pin { inst, pin } => {
                let callee = ir.inst_callee(m, inst);
                let p = callee
                    .and_then(|c| {
                        ir.inout_ports(c)
                            .get(pin as usize)
                            .map(|p| p.name.to_owned())
                    })
                    .unwrap_or_else(|| format!("pin #{pin}"));
                format!("{}.{p}", inst_name(inst))
            }
            MemberOf::Load { inst, pin } => {
                let p = ir
                    .inst_callee(m, inst)
                    .and_then(|c| ir.input_name(c, pin).map(str::to_owned))
                    .unwrap_or_else(|| format!("input #{pin}"));
                format!("{}.{p}", inst_name(inst))
            }
            MemberOf::Drive { inst, result } => {
                let o = ir
                    .inst_callee(m, inst)
                    .and_then(|c| ir.output_name(c, result).map(str::to_owned))
                    .unwrap_or_else(|| format!("output #{result}"));
                format!("{}.{o}", inst_name(inst))
            }
        }
    };
    for (ei, e) in entries.iter().enumerate() {
        let mut widths: Vec<(String, u32)> = Vec::new();
        let mut drivers: Vec<String> = Vec::new();
        for mem in &e.members {
            let what = describe(mem);
            let Some(total) = ir.member_target_width(m, mem.of) else {
                fault(
                    sink,
                    Diagnostic::new(
                        WRD0103,
                        format!(
                            "wire {:?} of module {mname:?} names {what}, which is not there",
                            e.name
                        ),
                    ),
                );
                continue;
            };
            if mem.lo >= mem.hi || mem.hi > total {
                fault(
                    sink,
                    Diagnostic::new(
                        WRD0101,
                        format!(
                            "wire {:?} of module {mname:?}: bits {}..{} are not inside the {total} bits of {what}",
                            e.name, mem.lo, mem.hi
                        ),
                    ),
                );
                continue;
            }
            if let MemberOf::Pin { inst, .. }
            | MemberOf::Drive { inst, .. }
            | MemberOf::Load { inst, .. } = mem.of
            {
                let n = inst_name(inst);
                if name_count.get(n.as_str()).copied().unwrap_or(0) > 1
                    && ambiguous.insert(n.clone())
                {
                    fault(
                        sink,
                        Diagnostic::new(
                            WRD0128,
                            format!(
                                "the instance {n:?} on the wire {:?} of module {mname:?} shares its name with another instance",
                                e.name
                            ),
                        ),
                    );
                }
            }
            widths.push((what.clone(), mem.width()));
            let slot = cover
                .entry(key(mem.of))
                .or_insert_with(|| (total, vec![None; total as usize]));
            for b in mem.lo..mem.hi {
                if let Some(prev) = slot.1[b as usize] {
                    fault(
                        sink,
                        Diagnostic::new(
                            WRD0127,
                            format!(
                                "bit {b} of {what} is on the wires {:?} and {:?} of module {mname:?}",
                                entries[prev].name, e.name
                            ),
                        ),
                    );
                    break;
                }
                slot.1[b as usize] = Some(ei);
            }
            if let MemberOf::Load { inst, pin } = mem.of {
                // A load takes its bits from the wire: the operand is a placeholder.
                let callee = ir.inst_callee(m, inst);
                let arg = ir.op_args(inst).get(pin as usize).copied();
                // `refine_undef` made the `undef` the constant 0; any other constant is a tie.
                let placeholder = arg.is_some_and(|v| {
                    let op = ir.value_op(v);
                    match ir.op_kind(op) {
                        OpKind::Undef => true,
                        OpKind::Const => ir.const_bits(op).words().iter().all(|w| *w == 0),
                        _ => false,
                    }
                });
                if !callee.is_some_and(|c| ir.is_library(c)) || !placeholder {
                    fault(
                        sink,
                        Diagnostic::new(
                            WRD0129,
                            format!(
                                "{what} is a load on the wire {:?} of module {mname:?}: it must be an input of a cell, with an `undef` or the constant 0 as operand",
                                e.name
                            ),
                        ),
                    );
                }
            }
            if let MemberOf::Drive { inst, result } = mem.of {
                drivers.push(what.clone());
                let r = ir.op_results(inst);
                let v = r.start + result;
                let all = users.get_or_insert_with(|| readers(ctx, m.raw()));
                let read = all.get(&v).and_then(|list| {
                    list.iter()
                        .find(|(_, range)| range.is_none_or(|(lo, hi)| lo < mem.hi && mem.lo < hi))
                        .map(|(o, _)| *o)
                });
                if let Some(o) = read {
                    fault(
                        sink,
                        Diagnostic::new(
                            WRD0123,
                            format!(
                                "{what} is on the wire {:?} of module {mname:?} and wop#{o} reads it: a bit is in the graph or on a wire, not both",
                                e.name
                            ),
                        ),
                    );
                }
            }
        }
        if widths.windows(2).any(|w| w[0].1 != w[1].1) {
            let list: Vec<String> = widths.iter().map(|(n, w)| format!("{n} has {w}")).collect();
            fault(
                sink,
                Diagnostic::new(
                    WRD0125,
                    format!(
                        "the members of the wire {:?} of module {mname:?} have different widths: {}",
                        e.name,
                        list.join(", ")
                    ),
                ),
            );
        }
        if drivers.len() > 1 {
            fault(
                sink,
                Diagnostic::new(
                    WRD0124,
                    format!(
                        "the wire {:?} of module {mname:?} has {} driver pins: {}",
                        e.name,
                        drivers.len(),
                        drivers.join(", ")
                    ),
                ),
            );
        }
    }
    // The inout pins of a cell (a library module) are the pins of the cell: no wire in the cell.
    for (pi, p) in ports.iter().enumerate().filter(|_| !ir.is_library(m)) {
        let missing = cover
            .get(&(0, u32::try_from(pi).unwrap_or(0), 0))
            .map_or(Some(0), |(_, bits)| bits.iter().position(Option::is_none));
        if let Some(bit) = missing {
            fault(
                sink,
                Diagnostic::new(
                    WRD0126,
                    format!(
                        "bit {bit} of the inout port {:?} of module {mname:?} is on no wire",
                        p.name
                    ),
                ),
            );
        }
    }
}
