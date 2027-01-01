//! A module of Word IR that runs: its registers, latches and inputs hold values, and a step lets
//! every edge and every open latch act until nothing changes.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use sc_word::{
    Bits, Evaluator, OpId, OpKind, ResetKind, StrId, Val, ValueId, WordIr, latch_next, reg_next,
};
use std::collections::BTreeMap;

pub(crate) struct Machine<'a> {
    ir: &'a WordIr,
    evaluator: Evaluator<'a>,
    inputs: BTreeMap<String, ValueId>,
    outputs: BTreeMap<String, ValueId>,
    /// The registers and latches.
    stores: Vec<OpId>,
    /// The values of the inputs and stores.
    free: BTreeMap<ValueId, Bits>,
    /// The clock of each register in the last step.
    clocks: BTreeMap<OpId, bool>,
    values: Vec<(ValueId, Val)>,
}

impl<'a> Machine<'a> {
    /// The last module of `ir` with zeros in all inputs and stores.
    pub(crate) fn new(ir: &'a WordIr) -> Self {
        let m = *ir.modules().last().unwrap();
        let result = |op| ValueId::new(ir.op_results(op).start);
        let name = |op| ir.str(StrId::new(ir.op_attr(op)[0])).to_owned();
        let of = |kinds: &[OpKind]| -> Vec<OpId> {
            let ops = ir.ops_of(m).into_iter();
            ops.filter(|op| kinds.contains(&ir.op_kind(*op))).collect()
        };
        let inputs = of(&[OpKind::Input]);
        let stores = of(&[OpKind::Reg, OpKind::Latch]);
        let free = inputs.iter().chain(&stores).map(|op| {
            let v = result(*op);
            (v, Bits::zero(ir.value_width(v)))
        });
        let outputs = of(&[OpKind::Output]);
        let mut machine = Self {
            ir,
            evaluator: Evaluator::new(ir, m).unwrap(),
            free: free.collect(),
            inputs: inputs.iter().map(|op| (name(*op), result(*op))).collect(),
            outputs: outputs
                .iter()
                .map(|op| (name(*op), ir.op_args(*op)[0]))
                .collect(),
            clocks: BTreeMap::new(),
            values: Vec::new(),
            stores,
        };
        machine.step();
        machine
    }

    pub(crate) fn set(&mut self, name: &str, value: u64) {
        let v = self.inputs[name];
        let bits = Bits::from_u64(self.ir.value_width(v), value).unwrap();
        self.free.insert(v, bits);
    }

    /// Sets an input to `bits`, the lowest first.
    pub(crate) fn set_bits(&mut self, name: &str, bits: &[bool]) {
        let v = self.inputs[name];
        assert_eq!(bits.len(), self.ir.value_width(v) as usize);
        let mut words = vec![0u32; bits.len().div_ceil(32)];
        for (i, _) in bits.iter().enumerate().filter(|(_, bit)| **bit) {
            words[i / 32] |= 1 << (i % 32);
        }
        let bits = Bits::from_words(self.ir.value_width(v), &words).unwrap();
        self.free.insert(v, bits);
    }

    fn value(&self, v: ValueId) -> &Val {
        let at = self.values.binary_search_by_key(&v, |(v, _)| *v);
        &self.values[at.unwrap()].1
    }

    fn bit(&self, v: ValueId) -> bool {
        let value = self.value(v);
        assert!(value.care.bit(0), "{v} is undefined");
        value.bits.bit(0)
    }

    /// Lets the stores follow the inputs. A store takes what its data was when its clock rose.
    pub(crate) fn step(&mut self) {
        for _ in 0..64 {
            let free: Vec<_> = self.free.iter().map(|(v, b)| (*v, b.clone())).collect();
            self.values = self.evaluator.eval(&free).unwrap();
            let mut next = Vec::new();
            for &op in &self.stores {
                let args = self.ir.op_args(op);
                let value = if self.ir.op_kind(op) == OpKind::Latch {
                    latch_next(self.ir, op, &self.values).unwrap()
                } else {
                    let clock = self.bit(args[0]);
                    let rises = self.clocks.insert(op, clock) == Some(false) && clock;
                    let kind = self.ir.reg_shape(op).unwrap().reset;
                    let is_reset = kind == Some(ResetKind::Async) && self.bit(args[args.len() - 2]);
                    if !rises && !is_reset {
                        continue;
                    }
                    reg_next(self.ir, op, &self.values).unwrap()
                };
                assert!(value.is_known(), "{op} gets an undefined value");
                next.push((ValueId::new(self.ir.op_results(op).start), value.bits));
            }
            let mut is_stable = true;
            for (v, bits) in next {
                is_stable &= self.free.insert(v, bits.clone()) == Some(bits);
            }
            if is_stable {
                return;
            }
        }
        panic!("the stores do not settle");
    }

    /// The bits of an output, bit 0 first; `None` for an undefined one.
    pub(crate) fn bits(&self, name: &str) -> Vec<Option<bool>> {
        let val = self.value(self.outputs[name]);
        let bits = 0..val.bits.width();
        bits.map(|i| val.care.bit(i).then(|| val.bits.bit(i)))
            .collect()
    }

    /// The number in an output.
    pub(crate) fn get(&self, name: &str) -> u64 {
        let bits = self.bits(name).into_iter().enumerate();
        bits.fold(0, |n, (i, bit)| {
            n | u64::from(bit.unwrap_or_else(|| panic!("bit {i} of `{name}` is undefined"))) << i
        })
    }
}
