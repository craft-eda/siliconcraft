//! The folding pass of [`BitNet::open`]: ties and duplicates merged in one pass.
//!
//! A body that is not hashed can hold many ties (`x & x`, `x & !x`, `x ^ x`), duplicates and
//! gates over a constant. The cascade of `replace` merges them one at a time and repeats work
//! (a node whose readers collapse is replaced again for each collapsed operand, so the pops grow
//! with the paths of the cone), which is quadratic or worse. This pass is linear instead:
//!
//! 1. The gates go in dependency order: id order when every gate reads gates of lower ids (a
//!    leaf operand may have any id), else the order of an iterative walk (as `settle`). A gate
//!    reads its operands through `rep`, the literal that each merged gate stands for, and is
//!    folded with the trivial rules (`fold_and`, `fold_xor`: a constant, `x & x`, `x & !x`,
//!    `x ^ x`). A gate whose key is held by a gate that is decided already (a gate that was
//!    passed, or a fresh row) is that gate; otherwise it stays and holds the key, with the
//!    operands that `rep` gives (its old operand edges are not removed one by one: the reader
//!    lists of merged gates are dropped as a whole). An XOR that reads a complement of a merged
//!    gate and has no equal gate becomes a fresh row, as in [`Storage::replace_in_other`]; the
//!    gate is that row complemented. Every gate that stays gets its level and phase again.
//! 2. The output slots (and other non-gate readers) of a merged gate move to its literal, the
//!    role references it holds move too (`note_replace`), the merged gates die, and the nodes
//!    that nothing reads now (an operand of a merged gate, a fresh row) are deleted with their
//!    cones, highest id first, as the cascade deletes them.
//!
//! Cost: O(n) time for the pass and, for every operand node, one pass over its reader list; the
//! memory is arrays of the module's own nodes (`rep`, a decided mark and a seen mark). The pass is
//! serial: every gate reads the result of the gates below it, like the levels in `settle`.
//! `Aux::open_work` counts the entries and rows it touches; the tests bound it for each gate.
//!
//! The cascade is not used by the open (`Faults::open_by_cascade` is the reference of the
//! tests).

use std::borrow::BorrowMut;

use sc_api::diag::Diagnostic;
use sc_bit::fan::pack_gate;
use sc_bit::{BIT0002, BitIr, Opened, State, View};

use super::{BitNet, OpenReport, lit, lit_of, raw};
use crate::algo::is_pinned;
use crate::net::Kind;
use crate::network::{Fanouts, LocalLit, Network, Reader};
use crate::storage::{Prov, Storage};
use crate::strash::{Fold, StrashKey, fold_and, fold_xor};

/// What the pass decided: `rep[g]` is the literal the gate `g` stands for (`g << 1` while it
/// stays), `merged` the gates that stand for another literal, `fresh` the rows the pass made,
/// `decided` the gates that were passed.
struct Folded {
    rep: Vec<u32>,
    merged: Vec<u32>,
    fresh: Vec<u32>,
    decided: Vec<bool>,
}

impl Folded {
    fn is_merged(&self, node: u32) -> bool {
        self.rep.get(node as usize).is_some_and(|&r| r != node << 1)
    }

    /// Whether the gate `h` is final: a row made by the pass, or a gate that was passed.
    fn is_decided(&self, h: u32) -> bool {
        self.decided.get(h as usize).copied().unwrap_or(true)
    }
}

/// The literal `l` after the merges so far.
fn resolved(rep: &[u32], l: u32) -> LocalLit {
    match rep.get((l >> 1) as usize) {
        Some(&r) => lit_of(r).not_if(l & 1 == 1),
        None => lit(l),
    }
}

impl<B: BorrowMut<BitIr> + Sync> BitNet<B> {
    /// The folding pass (see the module doc), with the counts of the report.
    ///
    /// # Errors
    /// `BIT0002` when the module is full.
    pub(super) fn fold_open(
        &mut self,
        opened: &Opened,
        report: &mut OpenReport,
    ) -> Result<(), Diagnostic> {
        let order = self.gate_order();
        let folded = self.fold_gates(&order)?;
        // a fresh row has the highest id: a gate that reads it has a lower one
        if !folded.fresh.is_empty() {
            self.aux.set_topo(false);
        }
        self.retire_folded(&folded);
        report.ties = u32::try_from(opened.ties.len()).unwrap_or(u32::MAX);
        for &(d, _) in &opened.duplicates {
            if self.is_live(d) {
                report.kept += 1;
            } else {
                report.merged += 1;
            }
        }
        Ok(())
    }

    fn is_gate_row(&self, node: u32) -> bool {
        matches!(self.body.view(node), View::And(_) | View::Xor(_))
    }

    /// The gates in an order in which every gate comes after the gates it reads: the id order
    /// when it is one (a leaf operand may have a higher id), else a post-order walk.
    fn gate_order(&self) -> Vec<u32> {
        let n = self.body.id_bound();
        let mut order = Vec::new();
        let mut ordered = true;
        for id in 1..n {
            if let View::And(f) | View::Xor(f) = self.body.view(id) {
                order.push(id);
                if f.iter().any(|&x| x >> 1 > id && self.is_gate_row(x >> 1)) {
                    ordered = false;
                }
            }
        }
        if ordered {
            return order;
        }
        order.clear();
        // 0 not seen, 1 on the stack, 2 done
        let mut st = vec![0_u8; n as usize];
        let mut stack: Vec<u32> = Vec::new();
        for root in 1..n {
            if st[root as usize] != 0 || !self.is_gate_row(root) {
                continue;
            }
            stack.push(root);
            while let Some(&id) = stack.last() {
                if st[id as usize] == 2 {
                    stack.pop();
                    continue;
                }
                let (View::And(f) | View::Xor(f)) = self.body.view(id) else {
                    st[id as usize] = 2;
                    stack.pop();
                    continue;
                };
                st[id as usize] = 1;
                let mut waiting = false;
                for x in f {
                    let c = x >> 1;
                    if !self.is_gate_row(c) {
                        continue;
                    }
                    // a gate on the stack is no loop: `settle` refused the body with a loop already
                    if st[c as usize] == 0 {
                        stack.push(c);
                        waiting = true;
                    }
                }
                if !waiting {
                    st[id as usize] = 2;
                    order.push(id);
                    stack.pop();
                }
            }
        }
        order
    }

    fn fold_gates(&mut self, order: &[u32]) -> Result<Folded, Diagnostic> {
        let n = self.body.id_bound();
        let mut folded = Folded {
            rep: (0..n).map(|i| i << 1).collect(),
            merged: Vec::new(),
            fresh: Vec::new(),
            decided: vec![false; n as usize],
        };
        for &id in order {
            self.aux.open_work += 1;
            let (xor, f) = match self.body.view(id) {
                View::And(f) => (false, f),
                View::Xor(f) => (true, f),
                _ => continue,
            };
            let tag = self.body.tag(id);
            let (a, b) = (resolved(&folded.rep, f[0]), resolved(&folded.rep, f[1]));
            let target = match self.fold_of(xor, a, b, tag) {
                Fold::Lit(l) => Some(l),
                Fold::Gate { key, flip } => self.place(&mut folded, id, xor, f, key, flip)?,
            };
            if let Some(t) = target {
                self.drop_key(id, xor, f, tag);
                folded.rep[id as usize] = t.raw();
                folded.merged.push(id);
            }
            folded.decided[id as usize] = true;
        }
        Ok(folded)
    }

    fn fold_of(&self, xor: bool, a: LocalLit, b: LocalLit, tag: u32) -> Fold {
        if xor {
            fold_xor(a, b, tag)
        } else if self.aux.faults.open_complement_not_folded && a == b.not() {
            Fold::Gate {
                key: StrashKey::and(a, b, tag),
                flip: false,
            }
        } else {
            fold_and(a, b, tag)
        }
    }

    /// A gate that did not fold to a literal: the gate it is equal to (`Some`), or it stays
    /// (`None`) holding its key.
    fn place(
        &mut self,
        folded: &mut Folded,
        id: u32,
        xor: bool,
        f: [u32; 2],
        key: StrashKey,
        flip: bool,
    ) -> Result<Option<LocalLit>, Diagnostic> {
        let holder = self.body.table_get(&key.raw()).filter(|&h| h != id);
        // a holder that is final is the gate; one that was not passed yet is not decided
        if let Some(h) = holder.filter(|&h| folded.is_decided(h)) {
            return Ok(Some(LocalLit::new(h, flip)));
        }
        if flip {
            let row = self.fresh_xor(id, key)?;
            folded.fresh.push(row.node());
            return Ok(Some(row));
        }
        self.settle_gate(id, xor, f, key);
        Ok(None)
    }

    /// The XOR row over the operands of `key` for a gate that is its complement.
    fn fresh_xor(&mut self, id: u32, key: StrashKey) -> Result<LocalLit, Diagnostic> {
        let ops = key.fanins();
        let prov = Prov {
            tag: key.tag(),
            origin: self.body.origin(id),
            ..Prov::default()
        };
        let row = Storage::push_gate(self, Kind::Xor, ops, prov);
        if row == 0 {
            return Err(Diagnostic::new(
                BIT0002,
                "the module has too many nodes".to_owned(),
            ));
        }
        for l in ops {
            self.body.reader_push(l.node(), pack_gate(row));
        }
        self.body.table_insert(key.raw(), row);
        self.set_level_phase(row, true, ops);
        Ok(LocalLit::new(row, true))
    }

    /// The gate stays with the operands of `key` (the operands it read, after the merges), holds
    /// the key and gets its level and phase again (an operand may have a lower level now).
    fn settle_gate(&mut self, id: u32, xor: bool, f: [u32; 2], key: StrashKey) {
        let ops = key.fanins();
        let same = (ops[0].raw() == f[0] && ops[1].raw() == f[1])
            || (ops[0].raw() == f[1] && ops[1].raw() == f[0]);
        if !same {
            self.drop_key(id, xor, f, key.tag());
            self.body.set_fanins(id, ops.map(raw));
            for l in ops {
                if l.node() != f[0] >> 1 && l.node() != f[1] >> 1 {
                    self.body.reader_push(l.node(), pack_gate(id));
                }
            }
        }
        self.set_level_phase(id, xor, ops);
        self.body.table_insert(key.raw(), id);
    }

    /// Forgets the key the gate had when the body was opened, when it holds it. A gate over one
    /// literal twice has no key.
    fn drop_key(&mut self, id: u32, xor: bool, f: [u32; 2], tag: u32) {
        if f[0] == f[1] {
            return;
        }
        let (a, b) = (lit(f[0]), lit(f[1]));
        let key = if xor {
            StrashKey::xor(a, b, tag).0
        } else {
            StrashKey::and(a, b, tag)
        };
        if self.body.table_get(&key.raw()) == Some(id) {
            self.body.table_remove(&key.raw());
        }
    }

    fn set_level_phase(&mut self, id: u32, xor: bool, ops: [LocalLit; 2]) {
        let level = 1 + self.level(ops[0].node()).max(self.level(ops[1].node()));
        let (p0, p1) = (self.phase_real(ops[0]), self.phase_real(ops[1]));
        self.aux.level[id as usize] = level;
        self.aux.phase[id as usize] = if xor { p0 ^ p1 } else { p0 & p1 };
    }

    /// Step 2 of the pass: the non-gate readers and the roles of the merged gates move to their
    /// literal, the merged gates die, and what nothing reads now is deleted.
    fn retire_folded(&mut self, folded: &Folded) {
        let mut seen = vec![false; folded.rep.len()];
        let mut candidates = Vec::new();
        for &g in &folded.merged {
            self.move_outputs(g, lit_of(folded.rep[g as usize]));
            if let View::And(f) | View::Xor(f) = self.body.view(g) {
                for x in f {
                    let node = x >> 1;
                    if !folded.is_merged(node) && !seen[node as usize] {
                        seen[node as usize] = true;
                        candidates.push(node);
                    }
                }
            }
        }
        for &g in &folded.merged {
            self.aux.open_work += self.body.readers(g).len() as u64;
            self.body.reader_retain(g, |_| false);
            self.body.set_state(g, State::Dead);
        }
        // a merged gate stays in the reader lists of its operands until here: one pass for each
        for &x in &candidates {
            self.aux.open_work += self.body.readers(x).len() as u64;
            self.body
                .reader_retain(x, |p| p & 1 == 1 || !folded.is_merged(p >> 1));
        }
        candidates.extend(&folded.fresh);
        self.free_unread(&candidates);
    }

    /// Deletes the gates among `candidates` that nothing reads, and the gates that only they
    /// read, as the cascade of `delete_node` does (a node that a role holds stays). The dying set
    /// is found first from the counts of readers left, with no edit of a list; then each dying
    /// gate is killed and each operand that stays drops its dying readers in one pass over its
    /// list, so a node that many dying gates read costs one pass, not one scan for each.
    fn free_unread(&mut self, candidates: &[u32]) {
        let n = self.body.id_bound() as usize;
        let mut left = vec![u32::MAX; n];
        let mut dying = vec![false; n];
        let mut order: Vec<u32> = Vec::new();
        let mut stack: Vec<u32> = Vec::new();
        for &x in candidates {
            if !dying[x as usize] && self.body.readers(x).is_empty() && self.is_freeable(x) {
                dying[x as usize] = true;
                stack.push(x);
            }
        }
        while let Some(x) = stack.pop() {
            self.aux.open_work += 1;
            order.push(x);
            let (View::And(f) | View::Xor(f)) = self.body.view(x) else {
                continue;
            };
            for o in f {
                let node = o >> 1;
                let at = node as usize;
                if left[at] == u32::MAX {
                    left[at] = u32::try_from(self.body.readers(node).len()).unwrap_or(u32::MAX);
                    self.aux.open_work += 1;
                }
                left[at] = left[at].saturating_sub(1);
                if left[at] == 0 && !dying[at] && self.is_freeable(node) {
                    dying[at] = true;
                    stack.push(node);
                }
            }
        }
        let mut touched = Vec::new();
        for &x in &order {
            if let View::And(f) | View::Xor(f) = self.body.view(x) {
                let xor = matches!(self.body.view(x), View::Xor(_));
                let tag = self.body.tag(x);
                self.drop_key(x, xor, f, tag);
                for o in f {
                    if !dying[(o >> 1) as usize] {
                        touched.push(o >> 1);
                    }
                }
            }
            self.aux.open_work += self.body.readers(x).len() as u64;
            self.body.reader_retain(x, |_| false);
            self.body.set_state(x, State::Dead);
        }
        touched.sort_unstable();
        touched.dedup();
        for &t in &touched {
            self.aux.open_work += self.body.readers(t).len() as u64;
            self.body
                .reader_retain(t, |p| p & 1 == 1 || !dying[(p >> 1) as usize]);
        }
    }

    /// Whether the node is a live gate that no role holds.
    fn is_freeable(&self, x: u32) -> bool {
        self.is_gate_row(x) && !is_pinned(self, x)
    }

    /// The output slots that read the merged gate `g` read `target` (the complement of the slot
    /// kept), and the roles it holds move to the node of `target`. The merge is an edit when
    /// anything read the gate or held it.
    fn move_outputs(&mut self, g: u32, target: LocalLit) {
        let readers = self.body.readers(g).len();
        self.aux.open_work += readers as u64;
        if readers == 0 && !Storage::pinned(self, g) {
            return;
        }
        Storage::note_replace(self, g, target);
        let slots: Vec<u32> = self
            .body
            .readers(g)
            .iter()
            .copied()
            .filter(|p| p & 1 == 1)
            .collect();
        for p in slots {
            let Reader::Out(slot) = Reader::unpack(p) else {
                continue;
            };
            let d = self.output(slot.0);
            Storage::set_driver(self, slot, target.not_if(d.is_compl()));
            self.body.reader_push(target.node(), p);
        }
    }
}
