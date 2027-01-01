//! The values of a hierarchy of Word modules without registers, each instance by the values of
//! its module.

#![allow(clippy::unwrap_used, reason = "test code")]

use sc_word::{Bits, Evaluator, OpId, OpKind, StrId, ValueId, WModuleId, WordIr};
use std::collections::BTreeMap;

/// The modules under a top.
pub(crate) struct Flat<'a> {
    ir: &'a WordIr,
    evaluators: BTreeMap<WModuleId, Evaluator<'a>>,
}

impl<'a> Flat<'a> {
    pub(crate) fn new(ir: &'a WordIr) -> Self {
        let modules = ir.modules().into_iter();
        let evaluators = modules
            .map(|m| (m, Evaluator::new(ir, m).unwrap()))
            .collect();
        Self { ir, evaluators }
    }

    fn of(&self, m: WModuleId, kind: OpKind) -> Vec<OpId> {
        let ops = self.ir.ops_of(m).into_iter();
        ops.filter(|op| self.ir.op_kind(*op) == kind).collect()
    }

    /// The names of the ports of one direction, in order.
    pub(crate) fn names(&self, m: WModuleId, kind: OpKind) -> Vec<String> {
        let name = |op: &OpId| self.ir.str(StrId::new(self.ir.op_attr(*op)[0])).to_owned();
        self.of(m, kind).iter().map(name).collect()
    }

    /// The width of each input, in order.
    pub(crate) fn inputs(&self, m: WModuleId) -> Vec<u32> {
        let of = |op: &OpId| ValueId::new(self.ir.op_results(*op).start);
        let all = self.of(m, OpKind::Input);
        all.iter().map(|op| self.ir.value_width(of(op))).collect()
    }

    /// The outputs of `m` in order for these inputs. An undefined bit is 0.
    pub(crate) fn run(&self, m: WModuleId, inputs: &[Bits]) -> Vec<Bits> {
        let result = |op: &OpId| ValueId::new(self.ir.op_results(*op).start);
        let ports = self.of(m, OpKind::Input);
        assert_eq!(ports.len(), inputs.len());
        let given: Vec<_> = ports
            .iter()
            .map(result)
            .zip(inputs.iter().cloned())
            .collect();
        let instances = self.of(m, OpKind::Inst);
        // The instances give 0 first. Then each round settles at least the next one in the order
        // of the logic.
        let mut of_instances: Vec<(ValueId, Bits)> = instances
            .iter()
            .flat_map(|op| self.ir.op_results(*op))
            .map(|v| {
                (
                    ValueId::new(v),
                    Bits::zero(self.ir.value_width(ValueId::new(v))),
                )
            })
            .collect();
        for _ in 0..instances.len() + 2 {
            let free: Vec<_> = given.iter().chain(&of_instances).cloned().collect();
            let values: BTreeMap<_, _> = self.evaluators[&m]
                .eval(&free)
                .unwrap()
                .into_iter()
                .collect();
            let get = |v: &ValueId| values[v].bits.clone();
            let mut next = Vec::with_capacity(of_instances.len());
            for op in &instances {
                let args: Vec<Bits> = self.ir.op_args(*op).iter().map(get).collect();
                let callee = WModuleId::new(self.ir.op_attr(*op)[0]);
                let results = self.ir.op_results(*op).map(ValueId::new);
                next.extend(results.zip(self.run(callee, &args)));
            }
            if next == of_instances {
                let outputs = self.of(m, OpKind::Output);
                return outputs
                    .iter()
                    .map(|op| get(&self.ir.op_args(*op)[0]))
                    .collect();
            }
            of_instances = next;
        }
        panic!("the values of {} do not settle", self.ir.module_name(m));
    }
}

/// The bits as `0` and `1`, the most significant first.
pub(crate) fn to_text(bits: &Bits) -> String {
    let bit = |i| if bits.bit(i) { '1' } else { '0' };
    (0..bits.width()).rev().map(bit).collect()
}
