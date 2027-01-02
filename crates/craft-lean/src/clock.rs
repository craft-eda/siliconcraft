//! The clock rules of the export: every `reg` and `write_port` below the top steps on one clock,
//! and that clock is an input port of the top or its inverse.
//!
//! A clock is followed from the register through `freeze`, `bitcast`, `not` and the ports of
//! instances to an input port of the module that holds the register. Its root is the port and
//! the parity of the `not`s on the way: the inverse of a port is the other edge of it, so it is
//! another clock. A clock that does not come from an input port (a constant, an `undef`, a
//! value computed in the module) is refused (`WLN0008`). Each module is checked once, callees
//! first, and gives the set of the roots of the registers and write ports below it as ports of
//! its own, so the work is one walk of the ops of each module.
//!
//! One step is one clock period. A reset that is asynchronous is sampled once per step, so a
//! reset pulse between two clock edges is not modelled.

use std::collections::{BTreeMap, BTreeSet};

use craft_api::diag::Diagnostic;
use craft_word::{OpKind, StrId, ValueId, WModuleId, WordIr};

use crate::codes::{WLN0006, WLN0008};

/// The clock of a module as one of its input ports: the number of the port and whether the clock
/// is the inverse of the port.
type Root = (usize, bool);

/// What the check knows of a module that it has done.
struct Done {
    /// The root of the clock of each output, `None` when it does not pass a port.
    outs: Vec<Option<Root>>,
    /// The roots of the registers and write ports of the module and of its instances.
    roots: BTreeSet<Root>,
}

/// The input port number of each input op of a module, by the first value of the op.
fn input_ports(ir: &WordIr, ops: &[craft_word::OpId]) -> BTreeMap<u32, usize> {
    ops.iter()
        .filter(|o| ir.op_kind(**o) == OpKind::Input)
        .enumerate()
        .map(|(k, o)| (ir.op_results(*o).start, k))
        .collect()
}

/// The root of the clock value `v`, or the value where the walk stopped.
fn root(
    ir: &WordIr,
    ports: &BTreeMap<u32, usize>,
    done: &BTreeMap<WModuleId, Done>,
    v: ValueId,
) -> Result<Root, ValueId> {
    let (mut v, mut inv) = (v, false);
    loop {
        let op = ir.value_op(v);
        match ir.op_kind(op) {
            OpKind::Input => {
                return ports
                    .get(&ir.op_results(op).start)
                    .map(|k| (*k, inv))
                    .ok_or(v);
            }
            OpKind::Freeze | OpKind::Bitcast => v = ir.op_args(op)[0],
            OpKind::Not => {
                inv = !inv;
                v = ir.op_args(op)[0];
            }
            OpKind::Inst => {
                let callee = WModuleId::new(ir.op_attr(op)[0]);
                let k = (v.raw() - ir.op_results(op).start) as usize;
                let Some(Some((j, p))) = done.get(&callee).and_then(|d| d.outs.get(k)) else {
                    return Err(v);
                };
                inv ^= *p;
                v = ir.op_args(op)[*j];
            }
            _ => return Err(v),
        }
    }
}

/// How a value is named in a message: the op that makes it.
fn describe(ir: &WordIr, v: ValueId) -> String {
    format!("{v} (a {})", ir.op_kind(ir.value_op(v)).name())
}

/// The errors `WLN0008` for a clock that does not come from an input port, and `WLN0006` when the
/// registers and write ports of `top` and of the instances below it do not all take the same
/// clock. `order` lists the modules callees first.
pub(crate) fn check(ir: &WordIr, top: WModuleId, order: &[WModuleId]) -> Vec<Diagnostic> {
    let mut done: BTreeMap<WModuleId, Done> = BTreeMap::new();
    let mut errs = Vec::new();
    for m in order {
        let ops = ir.ops_of(*m);
        let ports = input_ports(ir, &ops);
        let mname = ir.module_name(*m);
        let mut roots = BTreeSet::new();
        let mut refused = |what: String, v: ValueId| {
            errs.push(Diagnostic::new(
                WLN0008,
                format!(
                    "module {mname:?}: {what} is clocked by {}, which is not an input port or the \
                     inverse of one",
                    describe(ir, v)
                ),
            ));
        };
        for op in &ops {
            match ir.op_kind(*op) {
                OpKind::Reg => {
                    let name = ir.str(StrId::new(ir.op_attr(*op)[1]));
                    match root(ir, &ports, &done, ir.op_args(*op)[0]) {
                        Ok(r) => {
                            roots.insert(r);
                        }
                        Err(v) => refused(format!("the register {name:?}"), v),
                    }
                }
                OpKind::WritePort => match root(ir, &ports, &done, ir.op_args(*op)[1]) {
                    Ok(r) => {
                        roots.insert(r);
                    }
                    Err(v) => refused("a write port".to_owned(), v),
                },
                OpKind::Inst => {
                    let callee = WModuleId::new(ir.op_attr(*op)[0]);
                    let name = ir.str(StrId::new(ir.op_attr(*op)[1]));
                    let args = ir.op_args(*op);
                    for (j, p) in done.get(&callee).iter().flat_map(|d| &d.roots) {
                        match root(ir, &ports, &done, args[*j]) {
                            Ok((k, inv)) => {
                                roots.insert((k, inv ^ *p));
                            }
                            Err(v) => refused(
                                format!(
                                    "the instance {name:?} (a clock port of {:?})",
                                    ir.module_name(callee)
                                ),
                                v,
                            ),
                        }
                    }
                }
                _ => {}
            }
        }
        let outs = ops
            .iter()
            .filter(|o| ir.op_kind(**o) == OpKind::Output)
            .map(|o| root(ir, &ports, &done, ir.op_args(*o)[0]).ok())
            .collect();
        done.insert(*m, Done { outs, roots });
    }
    if !errs.is_empty() {
        return errs;
    }
    let Some(set) = done.get(&top).map(|d| &d.roots) else {
        return Vec::new();
    };
    if set.len() <= 1 {
        return Vec::new();
    }
    let input_names: Vec<&str> = ir
        .ops_of(top)
        .into_iter()
        .filter(|o| ir.op_kind(*o) == OpKind::Input)
        .map(|o| ir.str(StrId::new(ir.op_attr(o)[0])))
        .collect();
    let what: Vec<String> = set
        .iter()
        .map(|(k, inv)| {
            let n = input_names.get(*k).copied().unwrap_or("?");
            if *inv {
                format!("the inverse of input {n:?}")
            } else {
                format!("input {n:?}")
            }
        })
        .collect();
    vec![Diagnostic::new(
        WLN0006,
        format!(
            "module {:?}: its registers and write ports, with those of its instances, use {} clocks: {}",
            ir.module_name(top),
            set.len(),
            what.join(", ")
        ),
    )]
}
