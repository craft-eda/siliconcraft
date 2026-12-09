//! The dense model of one module for the register correspondence: local numbers, the gates in
//! topological order and the registers with the literals of their next-state function.
//!
//! Every table is sized by the live nodes of the module, never by the design. A flop is a
//! register; a latch, a clock gate, a cell output, an instance output and a module input are
//! free sources (their value is any value in every step), so a relation proved over them holds
//! whatever they do.

use sc_bit::{BModuleId, BitIr, Lit, NodeId, NodeKind, SetReset};
use sc_check::LocalIndex;
use sc_core::sorted::SortedMap;
use sc_sat::{BatSolver, Lit as SLit, SatSolver, gates};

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
        let walked = sc_bit::post_order(n, |k| self.is_item(k), |g, i| Some(self.item_reads(g)[i]));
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
    pub(super) fn merge_key(&self, r: usize) -> (u32, u32, bool) {
        let g = &self.regs[r];
        (g.clk, g.async_key.0, false)
    }

    /// Returns the register table index of `id` when `id` is a flop in this model.
    pub(super) fn reg_index(&self, id: NodeId) -> Option<u32> {
        self.ids
            .binary_search(&id)
            .ok()
            .map(|k| self.reg_of[k])
            .filter(|&r| r != u32::MAX)
    }
}

/// Reusable bitset over local node indices, cleared in `O(|touched|)` between cone walks.
pub(super) struct Visited {
    words: Vec<u64>,
    touched: Vec<usize>,
}

impl Visited {
    /// Allocates a bitset covering `0..nodes`.
    pub(super) fn new(nodes: usize) -> Self {
        Self {
            words: vec![0u64; nodes.div_ceil(64)],
            touched: Vec::new(),
        }
    }

    /// Marks `k` visited, returning `false` if it was already marked since the last `clear`.
    pub(super) fn insert(&mut self, k: usize) -> bool {
        let w = k >> 6;
        let bit = 1u64 << (k & 63);
        let slot = &mut self.words[w];
        if *slot & bit != 0 {
            return false;
        }
        if *slot == 0 {
            self.touched.push(w);
        }
        *slot |= bit;
        true
    }

    /// Resets every touched word back to zero in `O(|touched|)`.
    pub(super) fn clear(&mut self) {
        for w in self.touched.drain(..) {
            self.words[w] = 0;
        }
    }
}

/// Shared SAT encoder with constant/identity simplification and structural hashing of AND/XOR.
pub(super) struct SatCkt {
    pub s: BatSolver,
    pub tru: SLit,
    and_map: SortedMap<(SLit, SLit), SLit>,
    xor_map: SortedMap<(SLit, SLit), SLit>,
}

impl SatCkt {
    /// Creates a solver with a unit-propagated constant `tru` literal.
    pub(super) fn new() -> Self {
        let mut s = BatSolver::new();
        let v = s.new_var();
        let tru = SLit::pos(v);
        s.add_clause(&[tru]);
        Self {
            s,
            tru,
            and_map: SortedMap::new(),
            xor_map: SortedMap::new(),
        }
    }

    /// Allocates a fresh positive solver literal.
    pub(super) fn fresh(&mut self) -> SLit {
        SLit::pos(self.s.new_var())
    }

    /// Encodes `a & b`, folding constants/complements and hashing structurally equal pairs.
    pub(super) fn and(&mut self, a: SLit, b: SLit) -> SLit {
        if a == !self.tru || b == !self.tru || a == !b {
            return !self.tru;
        }
        if a == self.tru || a == b {
            return b;
        }
        if b == self.tru {
            return a;
        }
        let key = if a <= b { (a, b) } else { (b, a) };
        if let Some(&v) = self.and_map.get(&key) {
            return v;
        }
        let v = self.fresh();
        gates::add_and(&mut self.s, v, key.0, key.1);
        self.and_map.insert(key, v);
        v
    }

    /// Encodes `a ^ b`, folding constants/identities and hashing structurally equal variable pairs.
    pub(super) fn xor(&mut self, a: SLit, b: SLit) -> SLit {
        if a == !self.tru {
            return b;
        }
        if b == !self.tru {
            return a;
        }
        if a == self.tru {
            return !b;
        }
        if b == self.tru {
            return !a;
        }
        if a == b {
            return !self.tru;
        }
        if a == !b {
            return self.tru;
        }
        let inv = a.is_neg() ^ b.is_neg();
        let (pa, pb) = (SLit::pos(a.var()), SLit::pos(b.var()));
        let key = if pa <= pb { (pa, pb) } else { (pb, pa) };
        let v = if let Some(&v) = self.xor_map.get(&key) {
            v
        } else {
            let v = self.fresh();
            gates::add_xor(&mut self.s, v, key.0, key.1);
            self.xor_map.insert(key, v);
            v
        };
        if inv { !v } else { v }
    }

    /// Encodes `c ? a : b`, delegating constant/symmetric arms to `and` and `xor`.
    pub(super) fn mux(&mut self, c: SLit, a: SLit, b: SLit) -> SLit {
        if c == self.tru || a == b {
            return a;
        }
        if c == !self.tru {
            return b;
        }
        if a == !b {
            return self.xor(c, b);
        }
        if a == self.tru {
            return !self.and(!c, !b);
        }
        if a == !self.tru {
            return self.and(!c, b);
        }
        if b == self.tru {
            return !self.and(c, !a);
        }
        if b == !self.tru {
            return self.and(c, a);
        }
        let v = self.fresh();
        self.s.add_clause(&[!c, !a, v]);
        self.s.add_clause(&[!c, a, !v]);
        self.s.add_clause(&[c, !b, v]);
        self.s.add_clause(&[c, b, !v]);
        v
    }
}

/// Frame storage interface shared by [`base`](super::base) unrolling and
/// [`induct`](super::induct) SAT encoding.
pub(super) trait FrameEnc {
    fn model(&self) -> &Model;
    fn ckt(&mut self) -> &mut SatCkt;
    fn seen_mut(&mut self) -> &mut Visited;
    fn mapped(&self, k: u32) -> Option<SLit>;
    fn set_mapped(&mut self, k: u32, v: SLit);
    fn resolve_lit(&mut self, l: Ll) -> SLit;
    fn reg_stored(&mut self, r: u32, node: usize) -> SLit;
}

/// Encodes the gate and async-item cones below `root` into `enc` in topological order.
pub(super) fn encode_cone<E: FrameEnc>(enc: &mut E, root: Ll) {
    enc.seen_mut().clear();
    let mut stack = vec![root.node()];
    let mut gates = Vec::new();
    while let Some(k) = stack.pop() {
        if enc.mapped(k as u32).is_some() || !enc.seen_mut().insert(k) {
            continue;
        }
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
            let tru = enc.ckt().tru;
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
pub(super) fn encode_next<E: FrameEnc>(enc: &mut E, r: usize) -> SLit {
    let g = enc.model().regs[r].clone();
    let tru = enc.ckt().tru;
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
