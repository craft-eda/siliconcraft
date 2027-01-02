//! The Bit IR as a network: [`BitNet`] is a module session ([`craft_bit::BitBody`]) with the per-node
//! state of the algorithms ([`Aux`]), and implements [`Storage`], so every algorithm written over
//! the storage runs on the rows of a module.
//!
//! The trait is implemented here (and not in `craft-bit`) because the trait is `craft-logic`'s: `craft-bit`
//! is below this crate and does not know it. The two literal types are translated only here: the
//! session works on raw local literals, the algorithms on [`LocalLit`], with the same encoding.
//!
//! What the algorithms see of a module: the constant is id 0, the ids follow the rows of the
//! module, the cut points (inputs, registers, cell and instance outputs) are the inputs
//! ([`Storage::input_node`]) and an AND row is an [`Obj::And`]. An XOR row is a leaf of the AND
//! algorithms ([`Obj::Input`]) that still reads its operands (it is a [`Reader::Gate`] of both and
//! has a gate in [`Network::gate_of`]); the cascade of `replace` leaves it as it is, so the
//! XOR rows are the business of the pass that works on them. The outputs are the slots of the
//! module: port drivers, register controls and data, cell and instance pins and tri-state pins.
//!
//! [`BitNet::open`] opens the session and merges the gates that have the same operands as an
//! earlier gate (lowest id wins) through `replace`; each merge is an edit. The merge is serial
//! and costs by the duplicates, the rest of the open is parallel (see `craft_bit::BitBody`).

use std::borrow::BorrowMut;

use craft_api::diag::Diagnostic;
use craft_bit::fan::pack_gate;
use craft_bit::flat::Par;
use craft_bit::{
    BIT0103, BModuleId, BitBody, BitIr, Committed, NodeId, NodeKind, Opened, State, View,
};

use crate::algo::Edit;
use crate::net::{Gate, Kind};
use crate::network::{Fanouts, Hashed, LocalLit, Network, OutSlot, Reader, Readers};
use crate::storage::{Aux, FaninView, Faults, Obj, Prov, Special, Storage};
use crate::strash::{Fold, StrashKey, fold_xor};

mod fold;
mod freeze;

/// What [`BitNet::open`] did to the duplicates it found.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct OpenReport {
    /// The gates with the key of an earlier gate.
    pub duplicates: u32,
    /// Of those, the gates that were merged into the earlier gate and are dead now.
    pub merged: u32,
    /// The gates with equal operands (`x & x`, `x ^ x`) that were replaced by their value.
    pub ties: u32,
    /// The gates that stay, because an XOR reads them (the cascade does not rewrite an XOR
    /// reader) or because a role holds them (a pinned unread duplicate counts here). Their other
    /// readers moved to the earlier gate.
    pub kept: u32,
}

/// A read-only view of a Bit IR for the walks over [`FaninView`] (the reconvergence-driven cut
/// [`crate::cut::reconv_cut`]). It takes no session: no fanout lists, no merge and no module
/// levels.
///
/// - Node ids are the node ids of the Bit IR (`NodeId::raw`), and a literal has the encoding of
///   [`LocalLit`].
/// - An AND and an XOR node are gates. A node of a datapath region (it keeps its mark), a
///   register output, a port, a cell output and the constant have no fanins: they are leaves.
/// - The level is the one the caller gives, task-local: `level(node)`. The cost of a walk
///   follows its cone, so the caller sizes its table by the cone, not by the design.
/// - There is no fanout count (the view reports 0), so the fanout stop of the walk never applies.
pub struct BitView<'a, L> {
    ir: &'a BitIr,
    level: L,
    regions: bool,
}

impl<'a, L: Fn(u32) -> u32> BitView<'a, L> {
    /// The view of `ir` with the levels `level` (by node id).
    #[must_use]
    pub fn new(ir: &'a BitIr, level: L) -> BitView<'a, L> {
        BitView {
            ir,
            level,
            regions: false,
        }
    }

    /// The view that also takes the nodes of datapath regions for gates (a table over a cut
    /// that was found without regard to them, or a test of the rule that stops at them).
    #[must_use]
    pub fn through_regions(mut self) -> BitView<'a, L> {
        self.regions = true;
        self
    }
}

impl<L: Fn(u32) -> u32> FaninView for BitView<'_, L> {
    fn view_fanins(&self, node: u32) -> Option<[LocalLit; 2]> {
        if node == 0 || node >= self.ir.node_count() {
            return None;
        }
        let n = NodeId::new(node);
        if !self.ir.is_alive(n)
            || !matches!(self.ir.node_kind(n), NodeKind::And | NodeKind::Xor)
            || (!self.regions && self.ir.node_dp_region(n).is_some())
        {
            return None;
        }
        Some(self.ir.fanins(n).map(|l| lit(l.raw())))
    }

    fn view_tag(&self, _node: u32) -> u32 {
        // a region node is a leaf, so every expanded node is in tag 0
        0
    }

    fn view_barrier(&self, _node: u32) -> bool {
        false
    }

    fn view_level(&self, node: u32) -> u32 {
        (self.level)(node)
    }

    fn view_fanouts(&self, _node: u32) -> usize {
        0
    }

    fn view_is_xor(&self, node: u32) -> bool {
        self.ir.node_kind(NodeId::new(node)) == NodeKind::Xor
    }
}

/// The ids checked by one task of the open for [`Aux::topo`].
const TOPO_BLOCK: u32 = 65_536;

/// A module of the Bit IR as a mutable network.
#[derive(Clone, Debug)]
pub struct BitNet<B> {
    body: BitBody<B>,
    aux: Aux,
}

#[inline]
fn raw(l: LocalLit) -> u32 {
    l.raw()
}

#[inline]
fn lit_of(r: u32) -> LocalLit {
    LocalLit::from_raw(r)
}

#[inline]
fn lit(r: u32) -> LocalLit {
    LocalLit::from_raw(r)
}

impl BitNet<Box<BitIr>> {
    /// Frees the Bit IR the scratch session owns when it holds no XOR row and no origin
    /// ([`craft_bit::BitBody::release_rows`]); whether it did.
    pub fn release_rows(&mut self) -> bool {
        self.body.release_rows()
    }
}

impl<B: BorrowMut<BitIr> + Sync> BitNet<B> {
    /// Opens a session on module `m`, makes the levels and merges the duplicate gates.
    ///
    /// # Errors
    /// As [`BitBody::open`], and `BIT0103` for a loop through the gates of the module.
    pub fn open<P: Par>(ir: B, m: BModuleId, par: &P) -> Result<(BitNet<B>, OpenReport), Diagnostic>
    where
        B: Sync,
    {
        BitNet::open_with(ir, m, par, Faults::default())
    }

    /// [`BitNet::open`] with the faults of the tests on from the start of the session (the
    /// merges of the open are edits too).
    ///
    /// # Errors
    /// As [`BitNet::open`].
    pub fn open_with<P: Par>(
        ir: B,
        m: BModuleId,
        par: &P,
        faults: Faults,
    ) -> Result<(BitNet<B>, OpenReport), Diagnostic>
    where
        B: Sync,
    {
        BitNet::open_mode(ir, m, par, faults, false)
    }

    /// [`BitNet::open`] as a scratch session ([`BitBody::set_scratch`]): the result is read from
    /// the network, never committed, so the session keeps no log of its edits. Same network,
    /// same edits and same ids as a normal session; `commit` is `BIT0008`.
    ///
    /// # Errors
    /// As [`BitNet::open`].
    pub fn open_scratch<P: Par>(
        ir: B,
        m: BModuleId,
        par: &P,
    ) -> Result<(BitNet<B>, OpenReport), Diagnostic>
    where
        B: Sync,
    {
        BitNet::open_scratch_with(ir, m, par, Faults::default())
    }

    /// [`BitNet::open_scratch`] with the faults of the tests on from the start.
    ///
    /// # Errors
    /// As [`BitNet::open`].
    pub fn open_scratch_with<P: Par>(
        ir: B,
        m: BModuleId,
        par: &P,
        faults: Faults,
    ) -> Result<(BitNet<B>, OpenReport), Diagnostic>
    where
        B: Sync,
    {
        BitNet::open_mode(ir, m, par, faults, true)
    }

    fn open_mode<P: Par>(
        ir: B,
        m: BModuleId,
        par: &P,
        faults: Faults,
        scratch: bool,
    ) -> Result<(BitNet<B>, OpenReport), Diagnostic>
    where
        B: Sync,
    {
        let (mut body, opened) = BitBody::open(ir, m, par)?;
        if scratch {
            body.set_scratch();
        }
        let mut net = BitNet {
            body,
            aux: Aux::new(),
        };
        net.aux.faults = faults;
        let bound = net.body.id_bound();
        net.aux.grow_to(bound as usize);
        // the ids are topological when every block of them is (blocks are checked in parallel)
        let blocks = bound.div_ceil(TOPO_BLOCK) as usize;
        let ok = par.map(blocks, |b| {
            let lo = u32::try_from(b).unwrap_or(u32::MAX) * TOPO_BLOCK;
            net.topological_in(lo, lo.saturating_add(TOPO_BLOCK))
        });
        let topo = ok.iter().all(|&b| b);
        net.settle(topo)?;
        net.aux.set_topo(topo);
        let mut report = OpenReport {
            duplicates: u32::try_from(opened.duplicates.len()).unwrap_or(u32::MAX),
            ..OpenReport::default()
        };
        if opened.ties.is_empty() && opened.duplicates.is_empty() {
            // a hashed body has nothing to merge
        } else if net.aux.faults.open_by_cascade {
            net.merge_by_cascade(opened, &mut report);
        } else {
            net.fold_open(&opened, &mut report)?;
        }
        net.aux.unhashed.clear();
        Ok((net, report))
    }

    /// Merges the ties and the duplicates one at a time through the cascade of `replace` (lowest
    /// id wins, each merge an edit). The open does not use it: the folding pass (`fold_open`)
    /// merges any body in one pass. It stays as the reference of the tests
    /// ([`Faults::open_by_cascade`]).
    fn merge_by_cascade(&mut self, opened: Opened, report: &mut OpenReport) {
        let net = self;
        // a gate over one node twice is the operand (an XOR the constant): replace it first
        for (t, lit) in opened.ties {
            if !net.is_live(t) {
                continue;
            }
            if net.num_fanouts(t) > 0 {
                net.replace(t, lit_of(lit), true);
            }
            if net.num_fanouts(t) == 0 {
                net.remove_unread(t);
            }
            report.ties += 1;
        }
        for (d, k) in opened.duplicates {
            if !net.is_live(d) {
                continue;
            }
            // the holder of the key may be gone: the removal of an unread tie or duplicate
            // frees the operands that lose their last reader, and a holder is one of them
            // when only the removed gate read it. A duplicate with readers then takes the
            // key of the next live gate that has it, or keeps it when there is none; an
            // unread one is removed as usual.
            let target = if net.num_fanouts(d) == 0 {
                None
            } else if net.is_live(k) {
                Some(k)
            } else {
                net.holder_or_claim(d)
            };
            if let Some(t) = target {
                net.replace(d, LocalLit::new(t, false), true);
            }
            if net.num_fanouts(d) == 0 {
                net.remove_unread(d);
            }
            if net.is_live(d) {
                report.kept += 1;
            } else {
                report.merged += 1;
            }
        }
    }

    /// The gate that holds the key of the live gate `d` in the table, when it is another gate. When
    /// the table has no entry for the key (the earlier holder was removed), `d` becomes the
    /// holder and `None` is returned.
    fn holder_or_claim(&mut self, d: u32) -> Option<u32> {
        let key = match self.body.view(d) {
            View::And(f) => StrashKey::and(lit(f[0]), lit(f[1]), self.body.tag(d)),
            View::Xor(f) => StrashKey::xor(lit(f[0]), lit(f[1]), self.body.tag(d)).0,
            _ => return None,
        };
        let k = key.raw();
        match self.body.table_get(&k) {
            Some(h) if h != d => {
                debug_assert!(self.is_live(h), "the table holds a dead row");
                Some(h)
            }
            Some(_) => None,
            None => {
                self.body.table_insert(k, d);
                None
            }
        }
    }

    /// Removes a gate that nothing reads, an XOR too, with the operands that lose their last
    /// reader.
    fn remove_unread(&mut self, id: u32) {
        // a role holds the node: it stays, with its operands
        if crate::algo::is_pinned(self, id) {
            return;
        }
        match self.body.view(id) {
            View::And(_) => self.delete_node(id),
            View::Xor(f) => {
                // the key goes with the row when the row holds it: a dead row must not be a hit
                let key = StrashKey::xor(lit(f[0]), lit(f[1]), self.body.tag(id))
                    .0
                    .raw();
                if self.body.table_get(&key) == Some(id) {
                    self.body.table_remove(&key);
                }
                for x in f {
                    self.body
                        .reader_remove(x >> 1, craft_bit::fan::pack_gate(id));
                }
                self.body.set_state(id, State::Dead);
                for x in f {
                    let n = x >> 1;
                    if self.is_and(n) && self.num_fanouts(n) == 0 {
                        self.delete_node(n);
                    }
                }
            }
            _ => {}
        }
    }

    /// The levels and the phase of every node. Serial, and inherently ordered: the level of a
    /// node is one above its higher operand, so the nodes go in dependency order (a chain as
    /// long as the depth). When the ids are topological that order is the id order, one pass
    /// with no stack; else an iterative walk, so a body that is not numbered in topological
    /// order costs the same.
    fn settle(&mut self, topo: bool) -> Result<(), Diagnostic> {
        let n = self.body.id_bound();
        if topo {
            // the check of `topo` reads AND rows only: an XOR row with a later operand sends the
            // body to the walk below
            let mut ordered = true;
            for id in 1..n {
                if let View::And(f) | View::Xor(f) = self.body.view(id) {
                    if f[0] >> 1 >= id || f[1] >> 1 >= id {
                        ordered = false;
                        break;
                    }
                    let xor = matches!(self.body.view(id), View::Xor(_));
                    let p0 = self.phase_real(lit(f[0]));
                    let p1 = self.phase_real(lit(f[1]));
                    self.aux.level[id as usize] =
                        1 + self.level(f[0] >> 1).max(self.level(f[1] >> 1));
                    self.aux.phase[id as usize] = if xor { p0 ^ p1 } else { p0 & p1 };
                }
            }
            if ordered {
                return Ok(());
            }
        }
        // 0 not seen, 1 on the stack, 2 done
        let mut st = vec![0u8; n as usize];
        let mut stack: Vec<u32> = Vec::new();
        for root in 1..n {
            if st[root as usize] == 2 {
                continue;
            }
            stack.push(root);
            while let Some(&id) = stack.last() {
                let ops = match self.body.view(id) {
                    View::And(f) | View::Xor(f) => Some(f),
                    _ => None,
                };
                let Some(f) = ops else {
                    st[id as usize] = 2;
                    stack.pop();
                    continue;
                };
                st[id as usize] = 1;
                let mut waiting = false;
                for x in f {
                    let c = (x >> 1) as usize;
                    match st[c] {
                        0 => {
                            stack.push(x >> 1);
                            waiting = true;
                        }
                        1 => {
                            return Err(Diagnostic::new(
                                BIT0103,
                                "the gates of the module make a loop".to_owned(),
                            ));
                        }
                        _ => {}
                    }
                }
                if waiting {
                    continue;
                }
                let l = 1 + self.level(f[0] >> 1).max(self.level(f[1] >> 1));
                let p0 = self.phase_real(lit(f[0]));
                let p1 = self.phase_real(lit(f[1]));
                let xor = matches!(self.body.view(id), View::Xor(_));
                self.aux.level[id as usize] = l;
                self.aux.phase[id as usize] = if xor { p0 ^ p1 } else { p0 & p1 };
                st[id as usize] = 2;
                stack.pop();
            }
        }
        Ok(())
    }

    /// The session.
    #[must_use]
    pub fn body(&self) -> &BitBody<B> {
        &self.body
    }

    /// The session, to change.
    pub fn body_mut(&mut self) -> &mut BitBody<B> {
        &mut self.body
    }

    /// The bytes of the structures of the session and of the per-node state, by name, for the
    /// measurements of peak memory. The IR is not counted (see [`craft_bit::BitIr::column_bytes`]).
    #[must_use]
    pub fn footprint(&self) -> Vec<(&'static str, craft_bit::Bytes)> {
        let mut v: Vec<_> = self.body.footprint().parts().to_vec();
        v.push(("aux", self.aux.footprint()));
        v
    }

    /// The replacements and merges done so far.
    #[must_use]
    pub fn edits(&self) -> u64 {
        self.body.edits()
    }

    /// Writes the session back to the IR ([`BitBody::commit`]).
    ///
    /// # Errors
    /// `BIT0101` when a buffer or a floating node is left.
    pub fn commit(self) -> Result<(B, Committed), Diagnostic>
    where
        B: Sync,
    {
        // the per-node state is not read by the write: free it before the commit allocates
        let BitNet { body, aux } = self;
        drop(aux);
        body.commit()
    }

    /// [`BitNet::commit_with`] and one compaction of the module ([`BitBody::commit_compact_with`]).
    ///
    /// # Errors
    /// As [`BitBody::commit_compact_with`].
    pub fn commit_compact_with<P: Par>(
        self,
        par: &P,
    ) -> Result<(B, Committed, craft_bit::NodeMap), Diagnostic>
    where
        B: Sync,
    {
        // the per-node state is not read by the write: free it before the commit allocates
        let BitNet { body, aux } = self;
        drop(aux);
        body.commit_compact_with(par)
    }

    /// [`BitNet::commit_compact_with`] with a hook on the cloned value between the write and the
    /// compaction ([`BitBody::commit_compact_hooked`]): the caller prunes the roles there.
    ///
    /// # Errors
    /// As [`BitBody::commit_compact_hooked`].
    pub fn commit_compact_hooked<P: Par, T>(
        self,
        par: &P,
        hook: impl FnOnce(&mut BitIr, craft_bit::BModuleId) -> Result<T, Diagnostic>,
    ) -> Result<(B, Committed, (craft_bit::NodeMap, T)), Diagnostic>
    where
        B: Sync,
    {
        // the per-node state is not read by the write: free it before the commit allocates
        let BitNet { body, aux } = self;
        drop(aux);
        body.commit_compact_hooked(par, hook)
    }

    /// [`BitNet::commit`] with the validation and the writes on `par` ([`BitBody::commit_with`]).
    ///
    /// # Errors
    /// As [`BitNet::commit`].
    pub fn commit_with<P: Par>(self, par: &P) -> Result<(B, Committed), Diagnostic>
    where
        B: Sync,
    {
        // the per-node state is not read by the write: free it before the commit allocates
        let BitNet { body, aux } = self;
        drop(aux);
        body.commit_with(par)
    }
}

impl<B: BorrowMut<BitIr>> Network for BitNet<B> {
    #[inline]
    fn num_inputs(&self) -> u32 {
        u32::try_from(self.body.leaves().len()).unwrap_or(u32::MAX)
    }

    #[inline]
    fn num_ids(&self) -> u32 {
        self.body.id_bound()
    }

    #[inline]
    fn gate_of(&self, node: u32) -> Option<Gate> {
        match self.body.view(node) {
            View::And(f) => Some(Gate {
                kind: Kind::And,
                fanins: f.map(lit),
                tag: self.body.tag(node),
            }),
            View::Xor(f) => Some(Gate {
                kind: Kind::Xor,
                fanins: f.map(lit),
                tag: self.body.tag(node),
            }),
            _ => None,
        }
    }

    #[inline]
    fn fanins(&self, node: u32) -> Option<[LocalLit; 2]> {
        self.body.fanin_lits(node).map(|f| f.map(lit))
    }

    /// The AND view: an XOR row is a leaf of the cuts of its readers.
    #[inline]
    fn cut_gate(&self, node: u32) -> Option<(Kind, [LocalLit; 2])> {
        match self.body.view(node) {
            View::And(f) => Some((Kind::And, f.map(lit))),
            View::Xor(f) if self.aux.faults.cuts_through_xor => Some((Kind::Xor, f.map(lit))),
            _ => None,
        }
    }

    #[inline]
    fn cut_tag(&self, node: u32) -> u32 {
        if self.aux.faults.cut_across_tags {
            0
        } else {
            self.body.tag(node)
        }
    }

    #[inline]
    fn cut_barrier(&self, node: u32) -> bool {
        // a frozen node is a leaf of every cut
        self.aux.frozen.is(node) && !self.aux.faults.frozen_cut_through
    }

    #[inline]
    fn num_outputs(&self) -> u32 {
        self.body.num_slots()
    }

    #[inline]
    fn output(&self, k: u32) -> LocalLit {
        lit(self.body.driver(k))
    }
}

impl<B: BorrowMut<BitIr>> Fanouts for BitNet<B> {
    #[inline]
    fn fanouts(&self, node: u32) -> Readers<'_> {
        Readers::of(self.body.readers(node))
    }

    #[inline]
    fn level(&self, node: u32) -> u32 {
        self.aux.level[node as usize]
    }
}

impl<B: BorrowMut<BitIr>> Hashed for BitNet<B> {
    #[inline]
    fn hash_lookup(&self, key: &StrashKey) -> Option<LocalLit> {
        self.body
            .table_get(&key.raw())
            .map(|id| LocalLit::new(id, false))
    }
}

impl<B: BorrowMut<BitIr> + Sync> Storage for BitNet<B> {
    #[inline]
    fn aux(&self) -> &Aux {
        &self.aux
    }

    #[inline]
    fn aux_mut(&mut self) -> &mut Aux {
        &mut self.aux
    }

    #[inline]
    fn input_node(&self, i: u32) -> u32 {
        self.body.leaves()[i as usize]
    }

    #[inline]
    fn obj(&self, id: u32) -> Obj {
        match self.body.view(id) {
            View::Const => Obj::Const,
            View::Leaf | View::Xor(_) => Obj::Input,
            View::And(f) => Obj::And(f.map(lit)),
            View::State(State::Buf(l)) => Obj::Buf(lit(l)),
            View::State(State::Float { buf }) => Obj::Float { buf },
            View::State(State::Dead) => Obj::Dead,
        }
    }

    #[inline]
    fn abc_id(&self, id: u32) -> u32 {
        id + self.body.slots_before(id) + self.aux.ghosts_before(id)
    }

    #[inline]
    fn pinned(&self, id: u32) -> bool {
        self.body.pinned(id)
    }

    fn pinned_nodes(&self) -> Vec<u32> {
        self.body
            .role_holders()
            .into_iter()
            .map(|(l, _)| l)
            .collect()
    }

    #[inline]
    fn tag(&self, id: u32) -> u32 {
        self.body.tag(id)
    }

    #[inline]
    fn prov(&self, id: u32) -> Prov {
        Prov {
            tag: self.body.tag(id),
            origin: self.body.origin(id),
            frozen: self.aux.frozen.class(id),
        }
    }

    #[inline]
    fn push_gate(&mut self, kind: Kind, fanins: [LocalLit; 2], prov: Prov) -> u32 {
        self.aux.push();
        self.body
            .push_gate(kind == Kind::Xor, fanins.map(raw), prov.tag, prov.origin)
    }

    #[inline]
    fn set_gate(&mut self, id: u32, fanins: [LocalLit; 2]) {
        self.body.set_fanins(id, fanins.map(raw));
    }

    #[inline]
    fn set_state(&mut self, id: u32, state: Special) {
        self.body.set_state(
            id,
            match state {
                Special::Buf(l) => State::Buf(raw(l)),
                Special::Float { buf } => State::Float { buf },
                Special::Dead => State::Dead,
            },
        );
    }

    #[inline]
    fn fanout_push(&mut self, of: u32, reader: Reader) {
        self.aux.reader_noted(of, reader, true);
        self.body.reader_push(of, reader.pack());
    }

    #[inline]
    fn fanout_remove(&mut self, of: u32, reader: Reader) {
        // the removal scans the list: the probe of the cost tests counts the entries it may read
        self.aux.open_work += self.body.readers(of).len() as u64;
        self.aux.reader_noted(of, reader, false);
        self.body.reader_remove(of, reader.pack());
    }

    #[inline]
    fn hash_insert(&mut self, key: &StrashKey, id: u32) {
        self.body.table_insert(key.raw(), id);
    }

    #[inline]
    fn hash_remove(&mut self, key: &StrashKey) {
        self.body.table_remove(&key.raw());
    }

    #[inline]
    fn push_slot(&mut self, driver: LocalLit) -> OutSlot {
        OutSlot(self.body.push_slot(raw(driver)))
    }

    #[inline]
    fn set_driver(&mut self, slot: OutSlot, driver: LocalLit) {
        self.body.set_driver(slot.0, raw(driver));
    }

    #[inline]
    fn set_slot_at(&mut self, slot: OutSlot, at: u32) {
        self.body.set_slot_at(slot.0, at);
    }

    #[inline]
    fn note_replace(&mut self, old: u32, new: LocalLit) {
        let move_pins = !self.aux.faults.pins_not_moved;
        self.body.note_replace_pins(old, raw(new), move_pins);
    }

    fn replace_in_other(&mut self, fo: u32, old: u32, new: LocalLit) -> Option<(u32, LocalLit)> {
        let View::Xor(f) = self.body.view(fo) else {
            return None;
        };
        let tag = self.body.tag(fo);
        // the operands of an XOR row are uncomplemented: the new operand takes the place of `old`
        // an XOR over `old` twice has both operands replaced (the fold gives the constant)
        let (a, b) = if f[0] >> 1 == old && f[1] >> 1 == old {
            (new.not_if(f[0] & 1 == 1), new.not_if(f[1] & 1 == 1))
        } else {
            let i = usize::from(f[1] >> 1 == old);
            (new.not_if(f[i] & 1 == 1), lit(f[i ^ 1]))
        };
        let (key, flip) = match fold_xor(a, b, tag) {
            Fold::Lit(l) => return Some((fo, l)),
            Fold::Gate { key, flip } => (key, flip),
        };
        let k = key.raw();
        let faults = self.aux.faults;
        // `old` is not a hit: it is being replaced, so the function of its key is not the one of
        // the new gate
        // a frozen reader is not merged into another gate (no gate is merged into a frozen one: it
        // holds no entry): it stays, or its fresh row stays, outside the table
        let class = self.aux.frozen.class(fo);
        let frozen_fo = !faults.frozen_cascade_merge && self.aux.frozen.is(fo);
        let held = self.body.table_get(&k).filter(|&h| h != old && !frozen_fo);
        if let Some(h) = held {
            debug_assert!(self.is_live(h), "the table holds a dead row");
            let c = flip && !faults.xor_hit_flip_lost;
            return Some((fo, LocalLit::new(h, c)));
        }
        let ops = key.fanins();
        if flip {
            // `fo` keeps its function until it is replaced: the gate with the complement is a
            // fresh row that the readers of `fo` take (no entry waits for a row that changed)
            let prov = Prov {
                tag,
                origin: self.body.origin(fo),
                frozen: if frozen_fo { class } else { 0 },
            };
            let row = self.push_gate(Kind::Xor, ops, prov);
            if row == 0 {
                // the session is full: the commit refuses it (`BIT0002`)
                return None;
            }
            for l in ops {
                self.aux.reader_noted(l.node(), Reader::Gate(row), true);
                self.body.reader_push(l.node(), pack_gate(row));
            }
            if prov.frozen == 0 {
                self.body.table_insert(k, row);
            } else {
                self.aux.frozen.set(row, prov.frozen);
            }
            let [p0, p1] = ops;
            let level = 1 + self.level(p0.node()).max(self.level(p1.node()));
            let phase = self.phase_real(p0) ^ self.phase_real(p1);
            self.aux.level[row as usize] = level;
            self.aux.phase[row as usize] = phase;
            let c = !faults.xor_fresh_flip_lost;
            return Some((fo, LocalLit::new(row, c)));
        }
        // no complement: `fo` is the new gate, changed in place
        let cur = StrashKey::xor(lit(f[0]), lit(f[1]), tag).0.raw();
        if self.body.table_get(&cur) == Some(fo) {
            self.body.table_remove(&cur);
        }
        for x in f {
            self.aux.reader_noted(x >> 1, Reader::Gate(fo), false);
            self.body.reader_remove(x >> 1, pack_gate(fo));
        }
        self.body.set_fanins(fo, ops.map(raw));
        for l in ops {
            self.aux.reader_noted(l.node(), Reader::Gate(fo), true);
            self.body.reader_push(l.node(), pack_gate(fo));
        }
        if !frozen_fo {
            self.body.table_insert(k, fo);
        }
        None
    }

    fn permute(&mut self, new_of: &[u32], bound: u32) {
        self.body.permute(new_of, bound);
        self.aux.permute(new_of, bound);
        // the renumbering builds the table from every gate: a frozen gate holds no entry
        self.unhash_frozen();
        self.aux.topo = self.topological_in(0, bound);
    }

    fn hash_clear(&mut self) {
        self.body.table_clear();
    }
}
