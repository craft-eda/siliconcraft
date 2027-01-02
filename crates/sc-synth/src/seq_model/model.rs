//! The dense model of one module for the register correspondence: local numbers, the gates in
//! topological order and the registers with the literals of their next-state function.
//!
//! Every table is sized by the live nodes of the module, never by the design. A flop is a
//! register; a latch, a clock gate, a cell output, an instance output and a module input are
//! free sources (their value is any value in every step), so a relation proved over them holds
//! whatever they do.

use craft_bit::{BModuleId, BitIr, Lit, NodeId, NodeKind, SetReset};
use craft_kernel::map_range;
use craft_logic::window::Marks;
use craft_sat::{Circuit, Lit as SLit};
use sc_check::LocalIndex;

/// A literal by local number: `node << 1 | complemented`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) struct Ll(pub u32);

impl Ll {
    pub(crate) fn new(node: usize, neg: bool) -> Ll {
        Ll((u32::try_from(node).unwrap_or(u32::MAX >> 1) << 1) | u32::from(neg))
    }
    pub(crate) fn node(self) -> usize {
        (self.0 >> 1) as usize
    }
    pub(crate) fn neg(self) -> bool {
        self.0 & 1 == 1
    }
}

/// What a local node is.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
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
pub(crate) type Ctrl = Option<(Ll, bool)>;

/// A flop.
#[derive(Clone, Debug)]
pub(crate) struct Reg {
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
    pub(crate) fn start(&self) -> bool {
        self.asynch.or(self.sync).is_some_and(|c| c.1)
    }
}

/// What one node of the IR is, before the numbering of the flops.
enum Item {
    Plain(Kind),
    Gate(Kind, [Ll; 2]),
    Dff(Box<Reg>),
}

/// One module.
#[derive(Debug)]
pub(crate) struct Model {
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
    ///
    /// Serial parts: `LocalIndex::new` (the numbering of the live nodes), the pass that numbers
    /// the flops and moves the items into the tables (a few moves per node), and the ordering of
    /// the items (`topo`, a depth-first walk, inherently ordered). Each is one pass over the
    /// module with a few operations per node; the reads of the IR for kinds, fanins and flop
    /// fields are parallel. They grow with the module, so for a flat design
    /// they are the cost of one pass over the design, once per module that is modelled.
    pub(crate) fn new(ir: &BitIr, m: BModuleId) -> Option<Model> {
        let ix = LocalIndex::new(ir, m);
        let n = ix.len();
        // What each node is, read in parallel (the reads of the IR are independent); the
        // flops are numbered in node order by the pass below.
        let items = map_range(n, |k| Model::item(ir, &ix, k));
        let mut ids = Vec::with_capacity(n);
        let mut kind = Vec::with_capacity(n);
        let mut fan = vec![[Ll(0); 2]; n];
        let mut reg_of = vec![u32::MAX; n];
        let mut regs = Vec::new();
        for (k, item) in items.into_iter().enumerate() {
            ids.push(ix.node(k));
            match item? {
                Item::Plain(kd) => kind.push(kd),
                Item::Gate(kd, f) => {
                    fan[k] = f;
                    kind.push(kd);
                }
                Item::Dff(reg) => {
                    reg_of[k] = u32::try_from(regs.len()).ok()?;
                    regs.push(*reg);
                    kind.push(Kind::Reg);
                }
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

    /// What local node `k` is, read from the IR; `None` for a literal outside the module.
    fn item(ir: &BitIr, ix: &LocalIndex, k: usize) -> Option<Item> {
        let id = ix.node(k);
        if k == 0 {
            return Some(Item::Plain(Kind::Const));
        }
        Some(match ir.node_kind(id) {
            NodeKind::Const0 => Item::Plain(Kind::Const),
            NodeKind::And | NodeKind::Xor => {
                let [a, b] = ir.fanins(id);
                let kd = if ir.node_kind(id) == NodeKind::And {
                    Kind::And
                } else {
                    Kind::Xor
                };
                Item::Gate(kd, [lit(ix, a)?, lit(ix, b)?])
            }
            NodeKind::Dff => {
                let info = ir.seq_info(ir.seq_of(id)?);
                let clk = info.clk?;
                Item::Dff(Box::new(Reg {
                    node: k,
                    id,
                    d: lit(ix, info.data)?,
                    en: match info.en {
                        None => None,
                        Some(e) => Some(lit(ix, e)?),
                    },
                    sync: control(ix, info.sync_ctrl)?,
                    asynch: control(ix, info.async_ctrl)?,
                    clk: clk.raw(),
                    async_key: info
                        .async_ctrl
                        .map_or((u32::MAX, false), |(l, sr)| (l.raw(), sr == SetReset::Set)),
                    cut: false,
                }))
            }
            _ => Item::Plain(Kind::Free),
        })
    }

    /// Whether node `k` is an item of the evaluation order: a gate, or a flop with an
    /// asynchronous control (its visible output `q` depends on that control in the same step,
    /// as in the sign-off model, `craft_model::seq::lower_async`).
    pub(crate) fn is_item(&self, k: usize) -> bool {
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
    pub(crate) fn item_reads(&self, k: usize) -> [usize; 2] {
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
        let walked =
            craft_bit::post_order(n, |k| self.is_item(k), |g, i| Some(self.item_reads(g)[i]));
        let order = match walked {
            Ok(order) => order,
            Err(l) => {
                // The loop is the path from the node where it closes.
                let flop = l
                    .path
                    .iter()
                    .find(|&&k| self.kind[k] == Kind::Reg)
                    .map(|&k| self.reg_of[k] as usize)?;
                return Some(Some(flop));
            }
        };
        self.pos.fill(u32::MAX);
        for (at, &g) in order.iter().enumerate() {
            self.pos[g] = u32::try_from(at).ok()?;
        }
        self.order = order
            .into_iter()
            .map(u32::try_from)
            .collect::<Result<_, _>>()
            .ok()?;
        Some(None)
    }

    /// The registers that may be merged with each other: the same clock and the same
    /// asynchronous control literal (one event for both; the set or reset values are checked by
    /// the induction, which also lets a set and a reset flop be opposite). The key is part of
    /// the first class of the simulation.
    pub(crate) fn merge_key(&self, r: usize) -> (u32, u32, bool) {
        let g = &self.regs[r];
        (g.clk, g.async_key.0, false)
    }

    /// Returns the register table index of `id` when `id` is a flop in this model.
    pub(crate) fn reg_index(&self, id: NodeId) -> Option<u32> {
        self.ids
            .binary_search(&id)
            .ok()
            .map(|k| self.reg_of[k])
            .filter(|&r| r != u32::MAX)
    }
}

/// The roots of the next-state function of register `r`.
pub(crate) fn roots_of(m: &Model, r: usize) -> impl Iterator<Item = usize> + '_ {
    let g = &m.regs[r];
    std::iter::once(g.d)
        .chain(g.en)
        .chain(g.sync.map(|x| x.0))
        .chain(g.asynch.map(|x| x.0))
        .map(Ll::node)
}

/// Frame storage interface shared by [`base`](crate::scorr::base) unrolling and
/// `scorr::induct` SAT encoding.
pub(crate) trait FrameEnc {
    fn model(&self) -> &Model;
    fn ckt(&mut self) -> &mut Circuit;
    fn seen_mut(&mut self) -> &mut Marks;
    fn mapped(&self, k: u32) -> Option<SLit>;
    fn set_mapped(&mut self, k: u32, v: SLit);
    fn resolve_lit(&mut self, l: Ll) -> SLit;
    fn reg_stored(&mut self, r: u32, node: usize) -> SLit;
}

/// Encodes the gate and async-item cones below `root` into `enc` in topological order.
pub(crate) fn encode_cone<E: FrameEnc>(enc: &mut E, root: Ll) {
    enc.seen_mut().next();
    let mut stack = vec![root.node()];
    let mut gates = Vec::new();
    while let Some(k) = stack.pop() {
        let k32 = u32::try_from(k).unwrap_or(u32::MAX);
        if enc.mapped(k32).is_some() || enc.seen_mut().is_set(k32) {
            continue;
        }
        enc.seen_mut().set(k32);
        let m = enc.model();
        if m.is_item(k) {
            gates.push(k);
            let [a, b] = m.item_reads(k);
            stack.push(a);
            stack.push(b);
        }
    }
    gates.sort_by_key(|&g| enc.model().pos[g]);
    for g in gates {
        let kind = enc.model().kind[g];
        if kind == Kind::Reg {
            let r = enc.model().reg_of[g];
            let c = enc.model().regs[r as usize]
                .asynch
                .unwrap_or((Ll(0), false));
            let a = enc.resolve_lit(c.0);
            let tru = enc.ckt().tru();
            let val = if c.1 { tru } else { !tru };
            let v = if a == tru {
                val
            } else {
                let s = enc.reg_stored(r, g);
                enc.ckt().mux(a, val, s)
            };
            enc.set_mapped(g as u32, v);
            continue;
        }
        let [a, b] = enc.model().fan[g];
        let (x, y) = (enc.resolve_lit(a), enc.resolve_lit(b));
        let v = if kind == Kind::And {
            enc.ckt().and(x, y)
        } else {
            enc.ckt().xor(x, y)
        };
        enc.set_mapped(g as u32, v);
    }
}

/// Encodes the next-state literal of register `r` with control-priority short-circuiting so
/// overridden enable or data cones are skipped when an active control forces a constant.
pub(crate) fn encode_next<E: FrameEnc>(enc: &mut E, r: usize) -> SLit {
    let g = enc.model().regs[r].clone();
    let tru = enc.ckt().tru();
    let asynch = if let Some((c, sets)) = g.asynch {
        encode_cone(enc, c);
        let a = enc.resolve_lit(c);
        let val = if sets { tru } else { !tru };
        if a == tru {
            return val;
        }
        Some((a, val))
    } else {
        None
    };
    let sync = if let Some((c, sets)) = g.sync {
        encode_cone(enc, c);
        let s = enc.resolve_lit(c);
        let val = if sets { tru } else { !tru };
        if s == tru {
            return match asynch {
                Some((a, aval)) => enc.ckt().mux(a, aval, val),
                None => val,
            };
        }
        Some((s, val))
    } else {
        None
    };
    let mut n = if let Some(e) = g.en {
        encode_cone(enc, e);
        let ev = enc.resolve_lit(e);
        let q = enc.reg_stored(r as u32, g.node);
        if ev == !tru {
            q
        } else {
            encode_cone(enc, g.d);
            let d = enc.resolve_lit(g.d);
            enc.ckt().mux(ev, d, q)
        }
    } else {
        encode_cone(enc, g.d);
        enc.resolve_lit(g.d)
    };
    for (c, val) in [sync, asynch].into_iter().flatten() {
        n = enc.ckt().mux(c, val, n);
    }
    n
}
