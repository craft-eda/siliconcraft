//! A hierarchy of Word modules that runs: its registers, latches and inputs hold values, and a
//! step lets every edge and every open latch act until nothing changes.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use craft_word::{
    Bits, Evaluator, OpId, OpKind, ResetKind, StrId, Val, ValueId, WModuleId, WordIr, latch_next,
    reg_next,
};
use std::collections::BTreeMap;

pub(crate) struct Machine<'a> {
    ir: &'a WordIr,
    evaluators: BTreeMap<WModuleId, Evaluator<'a>>,
    /// The top module, and each other one for each of its instances, after the one around it.
    nodes: Vec<Node>,
    inputs: Vec<(String, ValueId)>,
    outputs: Vec<(String, ValueId)>,
    /// What an undefined bit of a port is on its other side.
    fill: bool,
}

/// A module in its place in the hierarchy.
struct Node {
    module: WModuleId,
    /// The registers and latches.
    stores: Vec<OpId>,
    /// Each instance with its node.
    instances: Vec<(OpId, usize)>,
    /// The node around it, with the results of its instance.
    user: Option<(usize, Vec<ValueId>)>,
    inputs: Vec<ValueId>,
    outputs: Vec<ValueId>,
    /// The values of the inputs, the stores and the results of instances.
    free: BTreeMap<ValueId, Bits>,
    /// The clock of each register in the last step.
    clocks: BTreeMap<OpId, bool>,
    values: Vec<(ValueId, Val)>,
    is_old: bool,
}

fn of_kind(ir: &WordIr, m: WModuleId, kinds: &[OpKind]) -> Vec<OpId> {
    let ops = ir.ops_of(m).into_iter();
    ops.filter(|op| kinds.contains(&ir.op_kind(*op))).collect()
}

fn result(ir: &WordIr, op: OpId) -> ValueId {
    ValueId::new(ir.op_results(op).start)
}

impl Node {
    fn new(ir: &WordIr, module: WModuleId, user: Option<(usize, Vec<ValueId>)>) -> Self {
        let inputs = of_kind(ir, module, &[OpKind::Input]);
        let inputs: Vec<_> = inputs.iter().map(|op| result(ir, *op)).collect();
        let outputs = of_kind(ir, module, &[OpKind::Output]);
        let stores = of_kind(ir, module, &[OpKind::Reg, OpKind::Latch]);
        let instances = of_kind(ir, module, &[OpKind::Inst]);
        let results = instances.iter().flat_map(|op| ir.op_results(*op));
        let free = inputs.iter().copied();
        let free = free.chain(stores.iter().map(|op| result(ir, *op)));
        let free = free.chain(results.map(ValueId::new));
        Self {
            module,
            user,
            free: free.map(|v| (v, Bits::zero(ir.value_width(v)))).collect(),
            inputs,
            outputs: outputs.iter().map(|op| ir.op_args(*op)[0]).collect(),
            stores,
            instances: instances.into_iter().map(|op| (op, 0)).collect(),
            clocks: BTreeMap::new(),
            values: Vec::new(),
            is_old: true,
        }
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

    fn set(&mut self, v: ValueId, bits: Bits) -> bool {
        let is_new = self.free[&v] != bits;
        if is_new {
            self.free.insert(v, bits);
            self.is_old = true;
        }
        is_new
    }

    /// What the stores take now: the data of a register when its clock rose.
    fn next(&mut self, ir: &WordIr) -> Vec<(ValueId, Bits)> {
        let mut next = Vec::new();
        for op in self.stores.clone() {
            let args = ir.op_args(op);
            let value = if ir.op_kind(op) == OpKind::Latch {
                latch_next(ir, op, &self.values).unwrap()
            } else {
                let clock = self.bit(args[0]);
                let rises = self.clocks.insert(op, clock) == Some(false) && clock;
                let kind = ir.reg_shape(op).unwrap().reset;
                let is_reset = kind == Some(ResetKind::Async) && self.bit(args[args.len() - 2]);
                if !rises && !is_reset {
                    continue;
                }
                reg_next(ir, op, &self.values).unwrap()
            };
            assert!(value.is_known(), "{op} gets an undefined value");
            next.push((result(ir, op), value.bits));
        }
        next
    }
}

impl<'a> Machine<'a> {
    /// The last module of `ir` with zeros in all inputs and stores. An undefined bit of a port
    /// is 0 on its other side.
    pub(crate) fn new(ir: &'a WordIr) -> Self {
        Self::with_fill(ir, false)
    }

    /// As [`Machine::new`], with `fill` for an undefined bit of a port.
    pub(crate) fn with_fill(ir: &'a WordIr, fill: bool) -> Self {
        let all = ir.modules().into_iter();
        let evaluators = all.map(|m| (m, Evaluator::new(ir, m).unwrap())).collect();
        let top = *ir.modules().last().unwrap();
        let mut nodes = vec![Node::new(ir, top, None)];
        let mut at = 0;
        while at < nodes.len() {
            for i in 0..nodes[at].instances.len() {
                let op = nodes[at].instances[i].0;
                let callee = WModuleId::new(ir.op_attr(op)[0]);
                let results = ir.op_results(op).map(ValueId::new).collect();
                nodes[at].instances[i].1 = nodes.len();
                nodes.push(Node::new(ir, callee, Some((at, results))));
            }
            at += 1;
        }
        let name = |op| ir.str(StrId::new(ir.op_attr(op)[0])).to_owned();
        let names = |kind, values: &[ValueId]| {
            let ops = of_kind(ir, top, &[kind]).into_iter().map(name);
            ops.zip(values.iter().copied()).collect()
        };
        let mut machine = Self {
            ir,
            evaluators,
            inputs: names(OpKind::Input, &nodes[0].inputs),
            outputs: names(OpKind::Output, &nodes[0].outputs),
            nodes,
            fill,
        };
        machine.step();
        machine
    }

    /// The names of the inputs with their widths, in order.
    pub(crate) fn inputs(&self) -> Vec<(&str, u32)> {
        let all = self.inputs.iter();
        all.map(|(name, v)| (&**name, self.ir.value_width(*v)))
            .collect()
    }

    /// The names of the outputs, in order.
    pub(crate) fn outputs(&self) -> Vec<&str> {
        self.outputs.iter().map(|(name, _)| &**name).collect()
    }

    fn input(&self, name: &str) -> ValueId {
        let of = |(n, v): &(String, ValueId)| (n == name).then_some(*v);
        self.inputs.iter().find_map(of).expect("an input")
    }

    pub(crate) fn set(&mut self, name: &str, value: u64) {
        let v = self.input(name);
        let bits = Bits::from_u64(self.ir.value_width(v), value).unwrap();
        self.nodes[0].set(v, bits);
    }

    /// Sets an input to `bits`, the lowest first.
    pub(crate) fn set_bits(&mut self, name: &str, bits: &[bool]) {
        let v = self.input(name);
        assert_eq!(bits.len(), self.ir.value_width(v) as usize);
        let mut words = vec![0u32; bits.len().div_ceil(32)];
        for (i, _) in bits.iter().enumerate().filter(|(_, bit)| **bit) {
            words[i / 32] |= 1 << (i % 32);
        }
        let bits = Bits::from_words(self.ir.value_width(v), &words).unwrap();
        self.nodes[0].set(v, bits);
    }

    /// The outputs in order after a step with these inputs. An undefined bit is 0.
    pub(crate) fn run(&mut self, inputs: &[Bits]) -> Vec<Bits> {
        assert_eq!(inputs.len(), self.inputs.len());
        for ((_, v), bits) in self.inputs.iter().zip(inputs) {
            self.nodes[0].set(*v, bits.clone());
        }
        self.step();
        let of = |(_, v): &(String, ValueId)| self.nodes[0].value(*v).bits.clone();
        self.outputs.iter().map(of).collect()
    }

    /// Lets the logic follow the inputs and stores, through the ports of the instances.
    fn settle(&mut self) {
        let mut todo: Vec<usize> = (0..self.nodes.len()).rev().collect();
        let mut left = 1000 * self.nodes.len();
        while let Some(at) = todo.pop() {
            if !self.nodes[at].is_old {
                continue;
            }
            left = left.checked_sub(1).expect("the logic settles");
            let node = &mut self.nodes[at];
            node.is_old = false;
            let free: Vec<_> = node.free.iter().map(|(v, b)| (*v, b.clone())).collect();
            node.values = self.evaluators[&node.module].eval(&free).unwrap();
            let node = &self.nodes[at];
            let fill = if self.fill { u32::MAX } else { 0 };
            let get = |v: ValueId| {
                let Val { bits, care } = node.value(v);
                let words = bits.words().iter().zip(care.words()).enumerate();
                let word = |(i, (b, c)): (usize, (&u32, &u32))| {
                    let used = (i + 1 == bits.words().len()).then(|| bits.width() % 32);
                    let mask = used.filter(|n| *n > 0).map_or(u32::MAX, |n| (1 << n) - 1);
                    (b & c) | (!c & fill & mask)
                };
                let words: Vec<u32> = words.map(word).collect();
                Bits::from_words(bits.width(), &words).unwrap()
            };
            let mut given: Vec<(usize, ValueId, Bits)> = Vec::new();
            if let Some((user, results)) = &node.user {
                let all = results.iter().zip(&node.outputs);
                given.extend(all.map(|(to, from)| (*user, *to, get(*from))));
            }
            for (op, inner) in &node.instances {
                let all = self.nodes[*inner].inputs.iter().zip(self.ir.op_args(*op));
                given.extend(all.map(|(to, from)| (*inner, *to, get(from))));
            }
            for (node, v, bits) in given {
                if self.nodes[node].set(v, bits) {
                    todo.push(node);
                }
            }
        }
    }

    /// Lets the stores follow the inputs.
    pub(crate) fn step(&mut self) {
        for _ in 0..64 {
            self.settle();
            let nodes = self.nodes.iter_mut();
            let next: Vec<_> = nodes.map(|node| node.next(self.ir)).collect();
            let mut is_stable = true;
            for (node, next) in self.nodes.iter_mut().zip(next) {
                for (v, bits) in next {
                    is_stable &= !node.set(v, bits);
                }
            }
            if is_stable {
                return;
            }
        }
        panic!("the stores do not settle");
    }

    /// The bits of an output, bit 0 first; `None` for an undefined one.
    pub(crate) fn bits(&self, name: &str) -> Vec<Option<bool>> {
        let of = |(n, v): &(String, ValueId)| (n == name).then_some(*v);
        let v = self.outputs.iter().find_map(of).expect("an output");
        let val = self.nodes[0].value(v);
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

/// The bits as `0` and `1`, the most significant first.
pub(crate) fn to_text(bits: &Bits) -> String {
    let bit = |i| if bits.bit(i) { '1' } else { '0' };
    (0..bits.width()).rev().map(bit).collect()
}
