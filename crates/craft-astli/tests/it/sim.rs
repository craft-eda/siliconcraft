//! Two Word modules compared by random patterns, with the registers, the latches and the
//! instances cut: the next value, the clock and the asynchronous reset of each state bit and the
//! inputs of each instance are outputs, and the state bits and the outputs of each instance are
//! inputs. Bits are paired by name.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use craft_word::{
    Bits, Evaluator, OpId, OpKind, ResetKind, StrId, Ty, Val, ValueId, WModuleId, WordIr,
    bit_names, latch_next, reg_next,
};
use std::collections::{BTreeMap, BTreeSet};

/// The patterns of a module.
const ROUNDS: u64 = 64;

/// The bits of a module by name; `None` for one that is undefined.
type Named = BTreeMap<String, Option<bool>>;

/// What differs between two modules and what is below them.
#[derive(Default, Debug, PartialEq, Eq)]
pub(crate) struct Difference {
    /// Ports, state bits and instances that only one side has.
    pub(crate) shape: BTreeSet<String>,
    /// Bits that both sides define, with two values.
    pub(crate) differs: BTreeSet<String>,
    /// Bits that only the reference defines.
    pub(crate) looser: BTreeSet<String>,
    /// The bits compared.
    pub(crate) compared: usize,
}

struct Side<'a> {
    ir: &'a WordIr,
    module: WModuleId,
    evaluator: Evaluator<'a>,
    /// The free values with the names of their bits, the lowest first.
    sources: Vec<(ValueId, Vec<String>)>,
}

fn attr(ir: &WordIr, op: OpId, at: usize) -> String {
    ir.str(StrId::new(ir.op_attr(op)[at])).to_owned()
}

fn result(ir: &WordIr, op: OpId) -> ValueId {
    ValueId::new(ir.op_results(op).start)
}

/// The names of the ports of one direction, in order.
fn ports(ir: &WordIr, m: WModuleId, kind: OpKind) -> Vec<String> {
    let ops = ir.ops_of(m).into_iter();
    ops.filter(|op| ir.op_kind(*op) == kind)
        .map(|op| attr(ir, op, 0))
        .collect()
}

fn vector(name: &str, width: u32) -> Vec<String> {
    (0..width).map(|bit| format!("{name} [{bit}]")).collect()
}

/// The names of the state bits, the lowest first. A register of an array names its elements from
/// element 0, which is in the lowest bits.
fn state(ir: &WordIr, op: OpId) -> Vec<String> {
    let value = result(ir, op);
    let names = bit_names(&attr(ir, op, 1), ir.value_width(value)).unwrap();
    match ir.value_ty(value) {
        Ty::Array { elem, .. } => {
            let rows = names.chunks(elem as usize).rev();
            rows.flatten().cloned().collect()
        }
        Ty::Int(_) => names,
    }
}

impl<'a> Side<'a> {
    fn new(ir: &'a WordIr, module: WModuleId) -> Side<'a> {
        let mut sources = Vec::new();
        for op in ir.ops_of(module) {
            match ir.op_kind(op) {
                OpKind::Input => {
                    let name = format!("port {}", attr(ir, op, 0));
                    let value = result(ir, op);
                    sources.push((value, vector(&name, ir.value_width(value))));
                }
                OpKind::Reg | OpKind::Latch => sources.push((result(ir, op), state(ir, op))),
                OpKind::Inst => {
                    let name = attr(ir, op, 1);
                    let callee = WModuleId::new(ir.op_attr(op)[0]);
                    let outputs = ports(ir, callee, OpKind::Output);
                    for (value, port) in ir.op_results(op).map(ValueId::new).zip(outputs) {
                        let name = format!("{name} gives {port}");
                        sources.push((value, vector(&name, ir.value_width(value))));
                    }
                }
                _ => {}
            }
        }
        Side {
            ir,
            module,
            evaluator: Evaluator::new(ir, module).unwrap(),
            sources,
        }
    }

    fn instances(&self) -> BTreeMap<String, WModuleId> {
        let ops = self.ir.ops_of(self.module).into_iter();
        ops.filter(|op| self.ir.op_kind(*op) == OpKind::Inst)
            .map(|op| {
                let callee = WModuleId::new(self.ir.op_attr(op)[0]);
                (attr(self.ir, op, 1), callee)
            })
            .collect()
    }

    /// The bits of the outputs, with each input bit as `bit` gives it by name.
    fn run(&self, bit: &dyn Fn(&str) -> bool) -> Named {
        let free: Vec<(ValueId, Bits)> = self
            .sources
            .iter()
            .map(|(value, names)| {
                let mut words = vec![0u32; names.len().div_ceil(32)];
                for (at, _) in names.iter().enumerate().filter(|(_, n)| bit(n)) {
                    words[at / 32] |= 1 << (at % 32);
                }
                let width = u32::try_from(names.len()).unwrap();
                (*value, Bits::from_words(width, &words).unwrap())
            })
            .collect();
        let values = self.evaluator.eval(&free).unwrap();
        let get = |value: ValueId| {
            let at = values.binary_search_by_key(&value, |(v, _)| *v).unwrap();
            &values[at].1
        };
        let mut out = Named::new();
        let mut give = |names: Vec<String>, value: &Val| {
            for (at, name) in (0..).zip(names) {
                let bit = value.care.bit(at).then(|| value.bits.bit(at));
                assert_eq!(out.insert(name.clone(), bit), None, "`{name}` twice");
            }
        };
        let one = |prefix: &str, names: &[String], value: &Val, give: &mut dyn FnMut(_, &_)| {
            for name in names {
                give(vec![format!("{prefix} {name}")], value);
            }
        };
        for op in self.ir.ops_of(self.module) {
            let args = self.ir.op_args(op);
            match self.ir.op_kind(op) {
                OpKind::Output => {
                    let value = get(args[0]);
                    let name = format!("port {}", attr(self.ir, op, 0));
                    give(vector(&name, value.bits.width()), value);
                }
                OpKind::Inst => {
                    let name = attr(self.ir, op, 1);
                    let callee = WModuleId::new(self.ir.op_attr(op)[0]);
                    let inputs = ports(self.ir, callee, OpKind::Input);
                    for (arg, port) in args.iter().zip(inputs) {
                        let value = get(*arg);
                        let name = format!("{name} takes {port}");
                        give(vector(&name, value.bits.width()), value);
                    }
                }
                OpKind::Latch => {
                    let names = state(self.ir, op);
                    let next = latch_next(self.ir, op, &values).unwrap();
                    give(prefixed("next latch", &names), &next);
                }
                OpKind::Reg => {
                    let names = state(self.ir, op);
                    let next = reg_next(self.ir, op, &values).unwrap();
                    give(prefixed("next", &names), &next);
                    one("clock", &names, get(args[0]), &mut give);
                    // The reset is before the reset value, the last operand.
                    let shape = self.ir.reg_shape(op).unwrap();
                    let reset = match shape.reset {
                        Some(ResetKind::Async) => get(args[args.len() - 2]).clone(),
                        _ => Val::known(Bits::zero(1)),
                    };
                    one("asynchronous reset", &names, &reset, &mut give);
                }
                _ => {}
            }
        }
        out
    }
}

fn prefixed(prefix: &str, names: &[String]) -> Vec<String> {
    names
        .iter()
        .map(|name| format!("{prefix} {name}"))
        .collect()
}

/// A bit of the pattern `round` by its name, so both sides see one pattern (FNV-1a, then the
/// finaliser of `MurmurHash3`). The first two are all zeros and all ones, and every third has
/// few ones.
fn pattern(round: u64, name: &str) -> bool {
    let mut x = 0xcbf2_9ce4_8422_2325 ^ round.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    for byte in name.bytes() {
        x = (x ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
    }
    x = (x ^ (x >> 33)).wrapping_mul(0xff51_afd7_ed55_8ccd);
    x = (x ^ (x >> 33)).wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    x ^= x >> 33;
    match round {
        0 => false,
        1 => true,
        _ if round.is_multiple_of(3) => x.trailing_zeros() >= 3,
        _ => x & 1 == 0,
    }
}

/// Compares the module `a` of the reference `ir_a` with `b` of `ir_b`, and every pair of modules
/// that their instances reach.
pub(crate) fn compare(ir_a: &WordIr, a: WModuleId, ir_b: &WordIr, b: WModuleId) -> Difference {
    let mut out = Difference::default();
    let mut todo = vec![(a, b)];
    let mut seen = BTreeSet::new();
    while let Some((a, b)) = todo.pop() {
        if !seen.insert((a, b)) {
            continue;
        }
        let (left, right) = (Side::new(ir_a, a), Side::new(ir_b, b));
        let of = ir_a.module_name(a);
        let (below, other) = (left.instances(), right.instances());
        for (name, callee) in &below {
            todo.extend(other.get(name).map(|o| (*callee, *o)));
        }
        let names = |side: &Side<'_>| -> BTreeSet<String> {
            let names = side.sources.iter().flat_map(|(_, names)| names);
            names.map(|name| format!("{of}: {name}")).collect()
        };
        out.shape
            .extend(names(&left).symmetric_difference(&names(&right)).cloned());
        for round in 0..ROUNDS {
            let bit = |name: &str| pattern(round, name);
            let (x, mut y) = (left.run(&bit), right.run(&bit));
            if round == 0 {
                out.compared += x.len();
            }
            for (name, x) in x {
                let at = format!("{of}: {name}");
                match (x, y.remove(&name)) {
                    (_, None) => drop(out.shape.insert(at)),
                    (Some(x), Some(Some(y))) if x != y => drop(out.differs.insert(at)),
                    (Some(_), Some(None)) => drop(out.looser.insert(at)),
                    _ => {}
                }
            }
            out.shape
                .extend(y.into_keys().map(|n| format!("{of}: {n}")));
        }
    }
    out
}
