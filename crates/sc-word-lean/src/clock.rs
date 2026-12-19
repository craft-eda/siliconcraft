//! The single clock check: every `reg` and `write_port` below the top steps on one clock.

use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::Diagnostic;
use sc_word::{OpKind, ValueId, WModuleId, WordIr};

use crate::codes::WLN0006;

/// Where a clock comes from, seen from inside one module.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Root {
    /// The `n`-th input port of the module.
    Port(usize),
    /// A value of the module or of an instance below it that no port carries, by its path.
    Other(String),
}

/// The input port number of each input op of a module, by the first value of the op.
pub(crate) fn input_ports(ir: &WordIr, m: WModuleId) -> BTreeMap<u32, usize> {
    ir.ops_of(m)
        .into_iter()
        .filter(|o| ir.op_kind(*o) == OpKind::Input)
        .enumerate()
        .map(|(k, o)| (ir.op_results(o).start, k))
        .collect()
}

/// The root of the clock value `v` of module `m`: the input port that it passes from, through
/// `freeze`, `bitcast` and the ports of instances, or the value itself.
fn root(
    ir: &WordIr,
    m: WModuleId,
    v: ValueId,
    ports: &BTreeMap<WModuleId, BTreeMap<u32, usize>>,
) -> Root {
    let mut v = v;
    loop {
        let op = ir.value_op(v);
        match ir.op_kind(op) {
            OpKind::Input => {
                return ports
                    .get(&m)
                    .and_then(|p| p.get(&ir.op_results(op).start))
                    .map_or_else(|| Root::Other(v.to_string()), |k| Root::Port(*k));
            }
            OpKind::Freeze | OpKind::Bitcast => v = ir.op_args(op)[0],
            OpKind::Inst => {
                let callee = WModuleId::new(ir.op_attr(op)[0]);
                let k = (v.raw() - ir.op_results(op).start) as usize;
                let out = ir
                    .ops_of(callee)
                    .into_iter()
                    .filter(|o| ir.op_kind(*o) == OpKind::Output)
                    .nth(k)
                    .map(|o| ir.op_args(o)[0]);
                let Some(out) = out else {
                    return Root::Other(v.to_string());
                };
                match root(ir, callee, out, ports) {
                    Root::Port(j) => v = ir.op_args(op)[j],
                    Root::Other(s) => {
                        let name = ir.str(sc_word::StrId::new(ir.op_attr(op)[1]));
                        return Root::Other(format!("{name}/{s}"));
                    }
                }
            }
            _ => return Root::Other(v.to_string()),
        }
    }
}

/// The error `WLN0006` when the registers and write ports of `top` and of the instances below it
/// do not all take the same clock. `order` lists the modules callees first.
pub(crate) fn check(ir: &WordIr, top: WModuleId, order: &[WModuleId]) -> Vec<Diagnostic> {
    let ports: BTreeMap<WModuleId, BTreeMap<u32, usize>> =
        order.iter().map(|m| (*m, input_ports(ir, *m))).collect();
    let mut sums: BTreeMap<WModuleId, BTreeSet<Root>> = BTreeMap::new();
    for m in order {
        let mut set = BTreeSet::new();
        for op in ir.ops_of(*m) {
            match ir.op_kind(op) {
                OpKind::Reg => {
                    set.insert(root(ir, *m, ir.op_args(op)[0], &ports));
                }
                OpKind::WritePort => {
                    set.insert(root(ir, *m, ir.op_args(op)[1], &ports));
                }
                OpKind::Inst => {
                    let callee = WModuleId::new(ir.op_attr(op)[0]);
                    let name = ir.str(sc_word::StrId::new(ir.op_attr(op)[1]));
                    for r in sums.get(&callee).into_iter().flatten() {
                        set.insert(match r {
                            Root::Port(j) => root(ir, *m, ir.op_args(op)[*j], &ports),
                            Root::Other(s) => Root::Other(format!("{name}/{s}")),
                        });
                    }
                }
                _ => {}
            }
        }
        sums.insert(*m, set);
    }
    let set = sums.get(&top).cloned().unwrap_or_default();
    if set.len() <= 1 {
        return Vec::new();
    }
    let input_names: Vec<&str> = ir
        .ops_of(top)
        .into_iter()
        .filter(|o| ir.op_kind(*o) == OpKind::Input)
        .map(|o| ir.str(sc_word::StrId::new(ir.op_attr(o)[0])))
        .collect();
    let what: Vec<String> = set
        .iter()
        .map(|r| match r {
            Root::Port(k) => format!("input {:?}", input_names.get(*k).copied().unwrap_or("?")),
            Root::Other(s) => format!("the value {s}"),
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
