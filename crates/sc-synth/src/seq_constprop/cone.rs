//! The use index of one module and the step-0 cone rule (rule (c) of the plan).
//!
//! [`ModIndex`] is a dense local index of the live nodes of one module (`nodes_of`, in ID order)
//! with, for each node, the places that read it: gate inputs, the pins of flops, the ports and
//! every other reader. Memory: 4 bytes per node (offsets) and 4 bytes per read (entries); it is
//! built for one module, used, and dropped, so a task holds the module it works on and nothing
//! of the rest of the design.
//!
//! The step-0 rule: the value of a register with a synchronous reset is free at step 0, because
//! the reset acts only at the first edge. A claim that replaces that value by the reset value is
//! sound only when the free value reaches nothing that lasts: only flops that a listed reset
//! overrides in step 0 (on their data, enable or synchronous control) and output ports. Anything
//! else (a cell or black-box input, a latch, a clock gate, an asynchronous control, a clock, a
//! flop no listed reset overrides, an input pin of a kept module) is not safe. An instance pin is
//! safe when the callee input bit it feeds is, and an output port when the instance output nodes
//! of the parents that read it are (`rounds.rs` finds both as a fixpoint over the port bits, and
//! gives them as the closures of [`ModIndex::unsafe_nodes_with`]); a top output is masked by the
//! reset phase. [`ModIndex::unsafe_nodes_with`] decides it for every node of the module in one
//! reverse sweep, linear in the reads: gates read only lower nodes, so a gate is done before its
//! fanins. Instance input pins are not reads of the index (no value flows from them), they are
//! seeds of that sweep.

use craft_bit::{BModuleId, BitIr, BitPortDir, Lit, NodeId, NodeKind};

use super::facts::Facts;

/// Where a node is read.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Pin {
    /// An input of an `and` or `xor` node.
    Gate = 0,
    /// The data pin of a flop.
    Data = 1,
    /// The enable pin of a flop.
    En = 2,
    /// The synchronous control of a flop.
    Sync = 3,
    /// The asynchronous control of a flop.
    Async = 4,
    /// The clock of a flop.
    Clk = 5,
    /// A latch, a clock gate, a cell, an instance or a tri-state port node.
    Other = 6,
    /// An output port of the module.
    Port = 7,
}

impl Pin {
    fn from_bits(b: u32) -> Pin {
        match b {
            0 => Pin::Gate,
            1 => Pin::Data,
            2 => Pin::En,
            3 => Pin::Sync,
            4 => Pin::Async,
            5 => Pin::Clk,
            6 => Pin::Other,
            _ => Pin::Port,
        }
    }
}

/// The dense index of the live nodes of one module and their reads.
#[derive(Clone, Debug)]
pub struct ModIndex {
    /// The live nodes in ID order; the position is the local index.
    nodes: Vec<NodeId>,
    /// The reads of node `i` are `uses[off[i]..off[i + 1]]`.
    off: Vec<u32>,
    /// `consumer_local << 3 | pin`; the consumer of `Other` and `Port` reads is 0.
    uses: Vec<u32>,
}

impl ModIndex {
    /// The index of module `m`.
    #[must_use]
    pub fn build(ir: &BitIr, m: BModuleId) -> ModIndex {
        let nodes = ir.nodes_of(m);
        let mut idx = ModIndex {
            nodes,
            off: Vec::new(),
            uses: Vec::new(),
        };
        let mut count = vec![0u32; idx.nodes.len() + 1];
        idx.for_each_read(ir, m, |src, _, _| count[src] += 1);
        let mut off = Vec::with_capacity(count.len());
        let mut sum = 0u32;
        for c in &count {
            off.push(sum);
            sum += c;
        }
        let mut fill = off.clone();
        let mut uses = vec![0u32; sum as usize];
        idx.for_each_read(ir, m, |src, consumer, pin| {
            uses[fill[src] as usize] = (consumer << 3) | pin as u32;
            fill[src] += 1;
        });
        idx.off = off;
        idx.uses = uses;
        idx
    }

    /// The live nodes in ID order.
    #[must_use]
    pub fn nodes(&self) -> &[NodeId] {
        &self.nodes
    }

    /// The local index of `n`, or `None` for node 0 and for a node of another module.
    #[must_use]
    pub fn local(&self, n: NodeId) -> Option<usize> {
        self.nodes.binary_search_by_key(&n.raw(), |k| k.raw()).ok()
    }

    /// The reads of node `i`: the local consumer and the pin.
    pub fn reads(&self, i: usize) -> impl Iterator<Item = (usize, Pin)> + '_ {
        self.uses[self.off[i] as usize..self.off[i + 1] as usize]
            .iter()
            .map(|&e| ((e >> 3) as usize, Pin::from_bits(e & 7)))
    }

    /// Calls `f(source local, consumer local, pin)` for every read of a node of the module.
    fn for_each_read(&self, ir: &BitIr, m: BModuleId, mut f: impl FnMut(usize, u32, Pin)) {
        let mut at = |l: Lit, consumer: usize, pin: Pin| {
            if let Some(src) = self.local(l.node()) {
                f(src, u32::try_from(consumer).unwrap_or(0), pin);
            }
        };
        for (i, &n) in self.nodes.iter().enumerate() {
            match ir.node_kind(n) {
                NodeKind::And | NodeKind::Xor => {
                    for l in ir.fanins(n) {
                        at(l, i, Pin::Gate);
                    }
                }
                NodeKind::Dff => {
                    let Some(seq) = ir.seq_of(n) else { continue };
                    let info = ir.seq_info(seq);
                    at(info.data, i, Pin::Data);
                    if let Some(l) = info.en {
                        at(l, i, Pin::En);
                    }
                    if let Some((l, _)) = info.sync_ctrl {
                        at(l, i, Pin::Sync);
                    }
                    if let Some((l, _)) = info.async_ctrl {
                        at(l, i, Pin::Async);
                    }
                    if let Some(l) = info.clk {
                        at(l, i, Pin::Clk);
                    }
                }
                NodeKind::Latch | NodeKind::ClockGate => {
                    let Some(seq) = ir.seq_of(n) else { continue };
                    let info = ir.seq_info(seq);
                    for l in [info.clk, info.en, Some(info.data)].into_iter().flatten() {
                        at(l, 0, Pin::Other);
                    }
                }
                _ => {}
            }
        }
        for c in ir.cells_of(m) {
            for l in ir.cell_inputs(c) {
                at(l, 0, Pin::Other);
            }
        }
        for t in ir.tris_of(m) {
            at(ir.tri_en(t), 0, Pin::Other);
            at(ir.tri_data(t), 0, Pin::Other);
        }
        for p in ir.ports_of(m) {
            let info = ir.port_info(p);
            match info.dir {
                // An input is no read, and an inout port has no value in the graph.
                BitPortDir::In | BitPortDir::Inout => {}
                BitPortDir::Out => at(Lit::from_raw(info.driver), 0, Pin::Port),
                BitPortDir::TriOut => at(Lit::from_raw(info.driver), 0, Pin::Other),
            }
        }
    }

    /// For every node (by local index): whether its value at step 0, if it were free, reaches
    /// something that step 0 does not override. Linear in the reads. Every instance input pin is
    /// unsafe and every output port is safe: the module on its own.
    #[must_use]
    pub fn unsafe_nodes(&self, ir: &BitIr, facts: &Facts, m: BModuleId) -> Vec<bool> {
        self.unsafe_nodes_with(ir, facts, m, &|_, _| true, &|_| false)
    }

    /// As [`ModIndex::unsafe_nodes`], where `inst_in(callee, k)` says whether input bit `k` of
    /// the callee is unsafe and `out_bad(k)` whether output port bit `k` of `m` is read by an
    /// unsafe sink in some parent.
    #[must_use]
    pub fn unsafe_nodes_with(
        &self,
        ir: &BitIr,
        facts: &Facts,
        m: BModuleId,
        inst_in: &dyn Fn(BModuleId, usize) -> bool,
        out_bad: &dyn Fn(usize) -> bool,
    ) -> Vec<bool> {
        let mut seed = vec![false; self.nodes.len()];
        for i in ir.insts_of(m) {
            let callee = ir.inst_callee(i);
            for (k, l) in ir.inst_inputs(i).into_iter().enumerate() {
                if let Some(j) = self.local(l.node())
                    && inst_in(callee, k)
                {
                    seed[j] = true;
                }
            }
        }
        let outs = ir
            .ports_of(m)
            .into_iter()
            .map(|p| ir.port_info(p))
            .filter(|info| info.dir == BitPortDir::Out);
        for (k, info) in outs.enumerate() {
            if let Some(j) = self.local(Lit::from_raw(info.driver).node())
                && out_bad(k)
            {
                seed[j] = true;
            }
        }
        let mut bad = seed;
        for i in (0..self.nodes.len()).rev() {
            let reads = self.reads(i).any(|(c, pin)| match pin {
                Pin::Gate => bad[c],
                Pin::Data | Pin::En | Pin::Sync => !overridden(ir, facts, m, self.nodes[c]),
                Pin::Port => false,
                Pin::Async | Pin::Clk | Pin::Other => true,
            });
            bad[i] |= reads;
        }
        bad
    }
}

/// Whether a listed reset puts flop `n` at its reset value in step 0: its asynchronous control
/// is a listed reset at its active level, or its synchronous control is one and its clock is the
/// top clock port.
#[must_use]
pub fn overridden(ir: &BitIr, facts: &Facts, m: BModuleId, n: NodeId) -> bool {
    let Some(seq) = ir.seq_of(n) else {
        return false;
    };
    let info = ir.seq_info(seq);
    info.async_ctrl
        .is_some_and(|(c, _)| is_listed(ir, facts, m, c))
        || (info
            .sync_ctrl
            .is_some_and(|(c, _)| is_listed(ir, facts, m, c))
            && info
                .clk
                .is_some_and(|c| facts.of_lit(ir, m, c).clock.is_some()))
}

/// Whether `l` is a listed reset port at its active level.
#[must_use]
pub fn is_listed(ir: &BitIr, facts: &Facts, m: BModuleId, l: Lit) -> bool {
    l.node().raw() != 0 && facts.of_lit(ir, m, l).reset.is_some_and(|r| !r.inverted)
}
