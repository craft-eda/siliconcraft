//! The dense model of one module for the register correspondence: local numbers, the gates in
//! topological order and the registers with the literals of their next-state function.
//!
//! Every table is sized by the live nodes of the module, never by the design. A flop is a
//! register; a latch, a clock gate, a cell output, an instance output and a module input are
//! free sources (their value is any value in every step), so a relation proved over them holds
//! whatever they do.

use sc_bit::{BModuleId, BitIr, Lit, NodeId, NodeKind, SetReset};
use sc_check::LocalIndex;

/// A literal by local number: `node << 1 | complemented`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) struct Ll(pub u32);

impl Ll {
    pub(super) fn new(node: usize, neg: bool) -> Ll {
        Ll((u32::try_from(node).unwrap_or(u32::MAX >> 1) << 1) | u32::from(neg))
    }
    pub(super) fn node(self) -> usize {
        (self.0 >> 1) as usize
    }
    pub(super) fn neg(self) -> bool {
        self.0 & 1 == 1
    }
}

/// What a local node is.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    /// The constant 0.
    Const,
    /// A source whose value is free in every step.
    Free,
    /// A flop; the index into [`Model::regs`] is in `reg_of`.
    Reg,
    /// A two-input AND.
    And,
    /// A two-input XOR.
    Xor,
}

/// A control of a flop: its literal (active when it is 1) and whether it sets.
pub(super) type Ctrl = Option<(Ll, bool)>;

/// A flop.
#[derive(Clone, Debug)]
pub(super) struct Reg {
    /// The local number of the output node.
    pub node: usize,
    /// The node.
    pub id: NodeId,
    /// The data input.
    pub d: Ll,
    /// The enable.
    pub en: Option<Ll>,
    /// The synchronous control.
    pub sync: Ctrl,
    /// The asynchronous control.
    pub asynch: Ctrl,
    /// The raw clock literal.
    pub clk: u32,
    /// The raw asynchronous control literal and its sense, or `u32::MAX`.
    pub async_key: (u32, bool),
    /// The output `q` is cut from its asynchronous control: the control reaches the flop
    /// through logic that reads the flop's own `q` (a self-clearing flop, or a ring of such
    /// flops). The readers then see a free value in every step instead of
    /// `mux(control, value, stored)`, which keeps every relation sound and loses only the
    /// relations that need that exact value. Set by `Model::new`, never for a flop whose
    /// control is not on a loop.
    pub cut: bool,
}

impl Reg {
    /// The value the flop is started at: its set or reset value, else 0.
    pub(super) fn start(&self) -> bool {
        self.asynch.or(self.sync).is_some_and(|c| c.1)
    }
}

/// One module.
#[derive(Debug)]
pub(super) struct Model {
    /// The node IDs by local number.
    pub ids: Vec<NodeId>,
    /// The kind of each local node.
    pub kind: Vec<Kind>,
    /// The fanins of a gate (unused for the others).
    pub fan: Vec<[Ll; 2]>,
    /// The register index of a flop node, else `u32::MAX`.
    pub reg_of: Vec<u32>,
    /// The flops.
    pub regs: Vec<Reg>,
    /// The gates and the flops with an asynchronous control that is not cut, what each reads
    /// first.
    pub order: Vec<u32>,
    /// The position of each item in `order`, `u32::MAX` for the others.
    pub pos: Vec<u32>,
}

#[allow(
    clippy::option_option,
    reason = "None is a node outside the module, Some(None) no control"
)]
fn control(ix: &LocalIndex, c: Option<(Lit, SetReset)>) -> Option<Option<(Ll, bool)>> {
    match c {
        None => Some(None),
        Some((l, sr)) => Some(Some((lit(ix, l)?, sr == SetReset::Set))),
    }
}

fn lit(ix: &LocalIndex, l: Lit) -> Option<Ll> {
    Some(Ll::new(ix.get(l.node())?, l.is_compl()))
}

impl Model {
    /// The model of module `m`, or `None` when the module has a loop through gates only or a
    /// literal outside it (the verifier refuses both before a pass runs, so this is a guard). A
    /// loop through the asynchronous control of a flop is not refused (the verifier does not):
    /// the flop is cut (`Reg::cut`) and the module is modelled.
    pub(super) fn new(ir: &BitIr, m: BModuleId) -> Option<Model> {
        let ix = LocalIndex::new(ir, m);
        let n = ix.len();
        let mut ids = Vec::with_capacity(n);
        let mut kind = Vec::with_capacity(n);
        let mut fan = vec![[Ll(0); 2]; n];
        let mut reg_of = vec![u32::MAX; n];
        let mut regs = Vec::new();
        for k in 0..n {
            let id = ix.node(k);
            ids.push(id);
            if k == 0 {
                kind.push(Kind::Const);
                continue;
            }
            match ir.node_kind(id) {
                NodeKind::Const0 => kind.push(Kind::Const),
                NodeKind::And | NodeKind::Xor => {
                    let [a, b] = ir.fanins(id);
                    fan[k] = [lit(&ix, a)?, lit(&ix, b)?];
                    kind.push(if ir.node_kind(id) == NodeKind::And {
                        Kind::And
                    } else {
                        Kind::Xor
                    });
                }
                NodeKind::Dff => {
                    let info = ir.seq_info(ir.seq_of(id)?);
                    let clk = info.clk?;
                    let asynch = control(&ix, info.async_ctrl)?;
                    reg_of[k] = u32::try_from(regs.len()).ok()?;
                    regs.push(Reg {
                        node: k,
                        id,
                        d: lit(&ix, info.data)?,
                        en: match info.en {
                            None => None,
                            Some(e) => Some(lit(&ix, e)?),
                        },
                        sync: control(&ix, info.sync_ctrl)?,
                        asynch,
                        clk: clk.raw(),
                        async_key: info
                            .async_ctrl
                            .map_or((u32::MAX, false), |(l, sr)| (l.raw(), sr == SetReset::Set)),
                        cut: false,
                    });
                    kind.push(Kind::Reg);
                }
                _ => kind.push(Kind::Free),
            }
        }
        let mut model = Model {
            ids,
            kind,
            fan,
            reg_of,
            regs,
            order: Vec::new(),
            pos: vec![u32::MAX; n],
        };
        model.topo()?;
        Some(model)
    }

    /// Whether node `k` is an item of the evaluation order: a gate, or a flop with an
    /// asynchronous control (its visible output `q` depends on that control in the same step,
    /// as in the sign-off model, `sc_equiv_model::seq::lower_async`).
    pub(super) fn is_item(&self, k: usize) -> bool {
        match self.kind[k] {
            Kind::And | Kind::Xor => true,
            Kind::Reg => {
                let g = &self.regs[self.reg_of[k] as usize];
                g.asynch.is_some() && !g.cut
            }
            _ => false,
        }
    }

    /// The nodes that item `k` reads in the same step: the fanins of a gate, or the control of
    /// the asynchronous reset or set of a flop (twice).
    pub(super) fn item_reads(&self, k: usize) -> [usize; 2] {
        if self.kind[k] == Kind::Reg {
            let c = self.regs[self.reg_of[k] as usize]
                .asynch
                .map_or(0, |c| c.0.node());
            [c, c]
        } else {
            [self.fan[k][0].node(), self.fan[k][1].node()]
        }
    }

    /// Orders the items, what they read first. A loop through gates only is no model (`None`;
    /// the verifier refuses it before any pass). A loop through the asynchronous control of a
    /// flop (the control reads the flop's own `q`) is cut at one flop of the loop, the first
    /// on the stack from the node where the loop closes: that flop gets `Reg::cut`, and the
    /// order is made again. Each cut removes one item, so the loop ends.
    fn topo(&mut self) -> Option<()> {
        loop {
            match self.topo_once()? {
                None => return Some(()),
                Some(r) => self.regs[r].cut = true,
            }
        }
    }

    /// One ordering; `Some(Some(r))` is a flop of a loop that was found, `Some(None)` the
    /// order is made.
    #[allow(
        clippy::option_option,
        reason = "the outer None is a loop of gates, the inner one an order that was made"
    )]
    fn topo_once(&mut self) -> Option<Option<usize>> {
        let n = self.kind.len();
        let mut state = vec![0u8; n];
        let mut order = Vec::new();
        self.pos.fill(u32::MAX);
        let mut stack: Vec<(usize, u8)> = Vec::new();
        for root in 0..n {
            if !self.is_item(root) || state[root] != 0 {
                continue;
            }
            state[root] = 1;
            stack.push((root, 0));
            while let Some(&mut (g, ref mut i)) = stack.last_mut() {
                if *i < 2 {
                    let c = self.item_reads(g)[usize::from(*i)];
                    *i += 1;
                    if self.is_item(c) {
                        match state[c] {
                            0 => {
                                state[c] = 1;
                                stack.push((c, 0));
                            }
                            1 => {
                                // The loop is the stack from `c` up.
                                let at = stack.iter().position(|&(k, _)| k == c)?;
                                let flop = stack[at..]
                                    .iter()
                                    .find(|&&(k, _)| self.kind[k] == Kind::Reg)
                                    .map(|&(k, _)| self.reg_of[k] as usize)?;
                                return Some(Some(flop));
                            }
                            _ => {}
                        }
                    }
                } else {
                    state[g] = 2;
                    self.pos[g] = u32::try_from(order.len()).ok()?;
                    order.push(u32::try_from(g).ok()?);
                    stack.pop();
                }
            }
        }
        self.order = order;
        Some(None)
    }

    /// The registers that may be merged with each other: the same clock and the same
    /// asynchronous control literal (one event for both; the set or reset values are checked by
    /// the induction, which also lets a set and a reset flop be opposite). The key is part of
    /// the first class of the simulation.
    pub(super) fn merge_key(&self, r: usize) -> (u32, u32, bool) {
        let g = &self.regs[r];
        (g.clk, g.async_key.0, false)
    }
}
