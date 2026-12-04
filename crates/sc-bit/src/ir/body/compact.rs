//! Compaction: after a pass the stored body of a module drops its dead rows and numbers its
//! live rows in session order.
//!
//! **What moves.** Every row of the module, gates and leaves (inputs, the outputs of registers,
//! cells and instances). The ids of the module are `owned` (the list `ModRows.nodes`, ascending).
//! The live rows, in the order of the local ids of the session (`permute` included; the rows
//! made are numbered in the order they were made; a module with no session takes the order of
//! its rows), take the places `owned[0]`, `owned[1]`, ... in that order, so a module whose ids
//! are one run (a flat body, or any body built in one go) is numbered `first, first + 1, ...`.
//! The places that are left are removed from the table when they are its last rows (the columns
//! are truncated and the row list of the module shortened) and stay as canonical dead rows
//! (`And` over the constant, no tag, origin 0) otherwise. No row of another module changes its
//! id and no id outside the module is read or written. This is the choice for a table that
//! holds several modules: the table shrinks by the dead rows of the module when its rows end the
//! table, which they do in a flat body (the single module of the design); a table renumbered in
//! module order would shorten it always, but every module would pay for the compaction of one.
//!
//! **Groups.** The output nodes of a cell or an instance move as one block, consecutive and in
//! pin order (rule `BIT0109`), at the place of the first member. When the ids of the module are
//! split by the rows of other modules, the blocks are placed first, the largest first, each in
//! the run of ids with the least room that holds it, and the other rows fill the ids that are
//! left in order; when a block fits no run the module is left as it is ([`NodeMap::left_as_is`],
//! the identity map).
//!
//! **Holders.** Every id of a row of the module held outside the node table is remapped: the
//! list is in the documentation of [`NodeMap`]. A literal of a dead holder whose row is gone
//! reads the constant 0, and a dead register is made canonical: its element names no node
//! (`bit.seq.node` is [`NONE`]) and its slots hold no id, because nothing can find it again. A
//! live holder that reads a row that is gone is `BIT0101`, a role that cannot be taken out
//! ([`Role::is_prunable`]) is `BIT0126` and a wire driven by such a row `BIT0127`; nothing is
//! written. The operands of a moved gate are sorted again. The caller that runs the commit
//! (`BitBody::commit_compact_with`) prunes and dissolves the regions first (see there).
//!
//! **Cost.** Linear in the rows of the module and the slots that read them, plus the parallel
//! merge sorts (`sort_par`, `O(n log n)`) of the pairs that give the new ids and of the edits of
//! a module whose ids are split. Memory: the list `owned`, the map (4 bytes), the sorted pairs
//! (8), the rows kept (4) and the edits (about 28 for each row that changes and 8 for each slot
//! that changes), all by the rows of the module; a row, slot or role that does not change makes
//! no edit, so no chunk of a column shared with a snapshot is copied for it. Everything runs in
//! blocks through a [`Par`] and the result is the same at any thread count: the live rows, the
//! groups of outputs, the pairs, the map, the rows that change (one pass makes the five columns),
//! the slots and the wires. Serial, each one small against the rest or inherently ordered: the
//! lists of tasks (one entry for each block), the roles of the module (edit-sized, a few for
//! each region), the truncation (a loop over the rows that leave, comparing the last id), and
//! two steps that run only when needed: the rebuild of the order when a renumbering split the
//! outputs of a cell (one pass over the rows kept) and the placement of the blocks when the ids
//! of the module are split by other modules (the blocks, then one pass over the ids).

use super::commit::write_slots;
use super::*;
use crate::codes::{BIT0126, BIT0127};
use crate::wires::MEMBER_DRIVE;

/// The map from the ids of the rows of a module before a compaction to their ids after it.
///
/// A holder of an id outside the body asks [`NodeMap::node`]. An id that the module did not own
/// (a row of another module, node 0) is unchanged. The map is the identity (no row moved or
/// left, [`NodeMap::is_identity`]) when the module needed nothing.
///
/// The holders of a row id, and what the compaction does to each:
/// - inside the IR, remapped: the operands of the gates (sorted again), the controls, data,
///   asynchronous and synchronous inputs of the registers, `bit.seq.node` (the new id of a live
///   register, [`NONE`] for a dead one), the cell and instance pins, the port drivers (inputs
///   and outputs), the tri-state `en` and `data`, the `Drive` members of the wires, the roles
///   of the arithmetic regions (an output role on a row that goes is taken out and listed by
///   [`NodeMap::roles_pruned`]; any other role on a row that goes is `BIT0126`) and the row
///   list of the module (`ModRows.nodes`, shortened);
/// - inside the IR, made canonical because nothing can find them after the compaction: the
///   slots of a dead register (data and first control 0, the others none, the flags clear), whose
///   row names no node;
/// - inside the IR, unchanged because they name an owner row of another table and not a node:
///   the first operand of a leaf (`[port, 0]`, `[seq, 0]`, `[cell, pin]`, `[inst, port]`), the
///   pins and wire members that name cells, instances and ports;
/// - outside the IR, made again by the next pass: the reader lists, the table of the gates and
///   the cuts of the session that wrote it;
/// - outside the IR, remapped through [`NodeMap`] by a caller that compacts, or checked before
///   the compaction: `sc_synth::rewrite::BitTarget::finish` (`touched_row_ids` is taken before
///   the commit and [`BitIr::verify_rows`] reads those ids after it); the `GateRecord` of the
///   clock gating pass (`GateOp` holds the literals and the `NodeId` of a register's node that
///   its replay reads) and the claims of a `ProofSet` of `seq_constprop` (node and value by
///   module), which both name rows of the value they were made for;
/// - outside the IR, invalid after it: a [`UseIndex`], a [`BitMark`] (it holds the number of
///   compactions, so `resolve_placeholders_since` refuses it with `BIT0125`), the `Prepared`
///   splice of a job (`cone`, the old logic with its operands, read by `splice_prepared`, which
///   falls back to `splice_job_lits` when the cone no longer matches) and the `JobSpec` of a job
///   (input and output literals);
/// - outside the IR, invalidated by the change of the `BIT` extension: the cuts of the
///   analysis `CutStore` (`Analysis::sync` answers `Rebuild` for a database whose changes
///   hold the extension);
/// - outside the IR, a guess by its own rule: the literal table of the mapping (`lit_nets`,
///   written after the Bit IR is final, never remapped), and the records of the passes, which
///   name registers and cells by name (`EquivRecord`) or netlist ids (`MapRecord`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NodeMap {
    /// The ids the module owned before, ascending; empty for the identity.
    old: Vec<u32>,
    /// The new id of each of them, [`NONE`] for a row that was dropped.
    new: Vec<u32>,
    /// The roles of outputs that were on a row that went and were taken out with it, by region.
    roles_pruned: Vec<(DpRegionId, Role)>,
    /// The dead rows that stay in the table as canonical dead rows (the places the rows kept
    /// did not need, when other rows follow them in the table).
    dead_left: u32,
    /// The module was left as it was because the ids of the module are split and no run of ids
    /// has room for a block of outputs.
    left_as_is: bool,
}

impl NodeMap {
    /// Whether no id changed and no row went.
    #[must_use]
    pub fn is_identity(&self) -> bool {
        self.old.is_empty()
    }

    /// The new id of row `old`: `None` when the row went; an id the module did not own is its
    /// own new id.
    #[must_use]
    pub fn node(&self, old: NodeId) -> Option<NodeId> {
        match self.old.binary_search(&old.raw()) {
            Ok(p) => (self.new[p] != NONE).then(|| NodeId::new(self.new[p])),
            Err(_) => Some(old),
        }
    }

    /// The literal on the new id of its node, `None` when the node went.
    #[must_use]
    pub fn lit(&self, l: Lit) -> Option<Lit> {
        self.node(l.node()).map(|n| Lit::new(n, l.is_compl()))
    }

    /// The number of rows that went.
    #[must_use]
    pub fn dropped(&self) -> u32 {
        u32::try_from(self.new.iter().filter(|&&n| n == NONE).count()).unwrap_or(u32::MAX)
    }

    /// The number of rows that got another id.
    #[must_use]
    pub fn moved(&self) -> u32 {
        let n = self
            .old
            .iter()
            .zip(&self.new)
            .filter(|&(&o, &n)| n != NONE && n != o)
            .count();
        u32::try_from(n).unwrap_or(u32::MAX)
    }

    /// The roles of outputs (a sum bit, the carry-out, a data bit of an array read, a row select
    /// of an array read) that were on a row that went, taken out with it, by region and role, in
    /// region order.
    #[must_use]
    pub fn roles_pruned(&self) -> &[(DpRegionId, Role)] {
        &self.roles_pruned
    }

    /// The number of dead rows that stay in the table, as canonical dead rows, after the
    /// compaction: 0 when the rows of the module end the table (a flat body).
    #[must_use]
    pub fn dead_left(&self) -> u32 {
        self.dead_left
    }

    /// Whether the module was left as it was ([`NodeMap::is_identity`] holds too): the ids of
    /// the module are split by the rows of other modules and no run of them has room for a block
    /// of outputs of a cell or an instance.
    #[must_use]
    pub fn left_as_is(&self) -> bool {
        self.left_as_is
    }
}

/// A row as it is written: id, alive, operands, kind code, region tag (or [`NONE`]), origin.
type RowEdit = (u32, bool, [u32; 2], u8, u32, u32);

/// The ids of the module on which a pass of the compaction works.
struct Plan {
    owned: Vec<u32>,
    kept: Vec<u32>,
    /// The new id of `kept[j]`, `None` when it is `owned[j]` (one run of ids).
    places: Option<Vec<u32>>,
    /// For split ids: whether `owned[p]` is the place of a row kept.
    taken: Option<Vec<bool>>,
    to_new: Vec<u32>,
    keep_n: usize,
    len: u32,
}

impl Plan {
    fn place(&self, j: usize) -> u32 {
        self.places.as_ref().map_or(self.owned[j], |p| p[j])
    }

    fn node(&self, n: u32) -> Option<u32> {
        match self.owned.binary_search(&n) {
            Ok(p) => (self.to_new[p] != NONE).then_some(self.to_new[p]),
            Err(_) => Some(n),
        }
    }

    /// A raw literal (or [`NONE`]) on the new ids, `None` when its row went.
    fn lit(&self, raw: u32) -> Option<u32> {
        if raw == NONE {
            return Some(NONE);
        }
        self.node(raw >> 1).map(|n| n << 1 | (raw & 1))
    }
}

/// Whether two entries of the sorted pairs name one row.
fn has_repeat<P: Par>(par: &P, sorted: &[(u32, u32)]) -> bool {
    par.map(sorted.len().div_ceil(BLOCK), |b| {
        let hi = ((b + 1) * BLOCK + 1).min(sorted.len());
        sorted[b * BLOCK..hi].windows(2).any(|w| w[0].0 == w[1].0)
    })
    .into_iter()
    .any(|d| d)
}

/// The value of a slot of a dead register: a literal that names the constant for the ones a
/// register must have, none for the optional ones; `None` for a slot of another kind.
fn canonical_slot(s: Slot) -> Option<u32> {
    match s {
        Slot::SeqCtrl(_, 0) | Slot::SeqData(_) => Some(0),
        Slot::SeqCtrl(_, _) | Slot::SeqAsync(_) | Slot::SeqSync(_) => Some(NONE),
        _ => None,
    }
}

/// For each owned id, whether it is the place of a row kept.
fn taken_positions(owned: &[u32], places: &[u32]) -> Vec<bool> {
    let mut t = vec![false; owned.len()];
    for id in places {
        if let Ok(i) = owned.binary_search(id) {
            t[i] = true;
        }
    }
    t
}

/// The length of the row list of the module and of the table after the rows that leave at the
/// end of the table are cut: `k` rows are kept, `taken` says which places are used when the ids
/// are split.
fn cut_of(owned: &[u32], k: usize, taken: Option<&[bool]>, n_nodes: u32) -> (usize, u32) {
    let (mut keep_n, mut len) = (owned.len(), n_nodes);
    while keep_n > 0 && owned[keep_n - 1] == len - 1 {
        let leaves = taken.map_or(keep_n > k, |t| !t[keep_n - 1]);
        if !leaves {
            break;
        }
        keep_n -= 1;
        len -= 1;
    }
    (keep_n, len)
}

/// What a compaction writes.
struct Write {
    pruned: Vec<(DpRegionId, Role)>,
    rows: Vec<RowEdit>,
    slots: Vec<(Slot, u32)>,
    seq_nodes: Vec<(u32, u32)>,
    seq_flags: Vec<(u32, u8)>,
    drives: Vec<(u32, u32)>,
    arith: Option<ArithMap>,
    keep_n: usize,
    len: u32,
}

/// The registers to write: `bit.seq.node` and the flags, by register row.
type SeqEdits = (Vec<(u32, u32)>, Vec<(u32, u8)>);

/// The roles of the module on the new ids, and the roles taken out (region and role).
type RoleEdits = (ArithMap, Vec<(DpRegionId, Role)>);

/// What the planning of a compaction found.
enum Outcome {
    /// The rows move and leave.
    Plan(Plan),
    /// Nothing moves and nothing leaves.
    Nothing,
    /// The ids of the module are split and no run has room for a block of outputs.
    Split,
}

/// The columns of the rows that change, in one pass over the edits.
type Columns = (
    Vec<(u32, bool)>,
    Vec<(u32, [u32; 2])>,
    Vec<(u32, NodeKind)>,
    Vec<(u32, Option<DpRegionId>)>,
    Vec<(u32, u32)>,
);

impl BitIr {
    /// Compacts module `m` with no session: the dead rows go and the live ones keep their
    /// order. Returns the map from old to new ids.
    ///
    /// # Errors
    /// `DB0001` or `DB0002` for a dead or missing module; `BIT0101` when the IR is not valid
    /// for it (a live row that reads a dead one, a role that cannot go), with nothing written.
    pub fn compact_module<P: Par>(&mut self, m: BModuleId, par: &P) -> Result<NodeMap, Diagnostic> {
        self.check_module(m)?;
        let order = self.rows_of(m).nodes.clone();
        self.compact_rows(par, m, order)
    }

    /// The live rows of the module in the order given (`order` lists rows of `m`; a dead row is
    /// skipped). See the module doc.
    pub(crate) fn compact_rows<P: Par>(
        &mut self,
        par: &P,
        m: BModuleId,
        order: Vec<u32>,
    ) -> Result<NodeMap, Diagnostic> {
        let plan = match self.plan_compaction(par, m, order) {
            Outcome::Plan(plan) => plan,
            Outcome::Nothing => return Ok(NodeMap::default()),
            Outcome::Split => {
                return Ok(NodeMap {
                    left_as_is: true,
                    ..NodeMap::default()
                });
            }
        };
        let write = self.plan_write(par, m, &plan)?;
        let roles_pruned = write.pruned.clone();
        let dead_left = u32::try_from(plan.keep_n - plan.kept.len()).unwrap_or(u32::MAX);
        self.write_compaction(par, m, write);
        Ok(NodeMap {
            old: plan.owned,
            new: plan.to_new,
            roles_pruned,
            dead_left,
            left_as_is: false,
        })
    }

    /// The rows kept, their places and the map.
    fn plan_compaction<P: Par>(&self, par: &P, m: BModuleId, order: Vec<u32>) -> Outcome {
        let owned: Vec<u32> = self.rows_of(m).nodes.clone();
        let n_nodes = self.nodes.alive.len();
        // the live rows, in the order given
        let parts = par.map(order.len().div_ceil(BLOCK), |b| {
            order[b * BLOCK..((b + 1) * BLOCK).min(order.len())]
                .iter()
                .copied()
                .filter(|&r| r < n_nodes && *self.nodes.alive.get(r))
                .collect::<Vec<_>>()
        });
        drop(order);
        let kept = join_with(par, &parts, 0);
        drop(parts);
        let live: usize = par
            .map(owned.len().div_ceil(BLOCK), |b| {
                owned[b * BLOCK..((b + 1) * BLOCK).min(owned.len())]
                    .iter()
                    .filter(|&&r| *self.nodes.alive.get(r))
                    .count()
            })
            .into_iter()
            .sum();
        // an internal bug of the caller (the commit lists every row of the module once)
        assert_eq!(live, kept.len(), "the order lists every live row once");
        let kept = self.group_outputs(par, kept);
        let k = kept.len();
        let one_run = owned
            .last()
            .is_none_or(|&l| u64::from(l - owned[0]) + 1 == owned.len() as u64);
        let places = if one_run {
            None
        } else {
            match self.fragmented_places(&owned, &kept) {
                Some(p) => Some(p),
                None => return Outcome::Split,
            }
        };
        // the table loses the places that are left when they are its last rows
        let taken = places.as_deref().map(|p| taken_positions(&owned, p));
        let (keep_n, len) = cut_of(&owned, k, taken.as_deref(), n_nodes);
        // the new id of every owned row
        let place = |j: usize| places.as_ref().map_or(owned[j], |p| p[j]);
        let sorted = sort_par(
            par,
            join_with(
                par,
                &par.map(k.div_ceil(BLOCK), |b| {
                    (b * BLOCK..((b + 1) * BLOCK).min(k))
                        .map(|j| (kept[j], j as u32))
                        .collect::<Vec<_>>()
                }),
                (0, 0),
            ),
        );
        let repeat = has_repeat(par, &sorted);
        assert!(!repeat, "the order lists a row twice");
        let to_new = join_with(
            par,
            &par.map(owned.len().div_ceil(BLOCK), |b| {
                owned[b * BLOCK..((b + 1) * BLOCK).min(owned.len())]
                    .iter()
                    .map(|&r| match sorted.binary_search_by_key(&r, |e| e.0) {
                        Ok(i) => place(sorted[i].1 as usize),
                        Err(_) => NONE,
                    })
                    .collect::<Vec<_>>()
            }),
            0,
        );
        // nothing moves, nothing leaves and the dead rows that stay are already canonical
        let unchanged = par
            .map(owned.len().div_ceil(BLOCK), |b| {
                (b * BLOCK..((b + 1) * BLOCK).min(owned.len())).all(|p| {
                    to_new[p] == owned[p] || (to_new[p] == NONE && self.is_canonical_dead(owned[p]))
                })
            })
            .into_iter()
            .all(|x| x);
        if unchanged && keep_n == owned.len() {
            return Outcome::Nothing;
        }
        Outcome::Plan(Plan {
            owned,
            kept,
            places,
            taken,
            to_new,
            keep_n,
            len,
        })
    }

    fn is_canonical_dead(&self, r: u32) -> bool {
        !*self.nodes.alive.get(r)
            && *self.nodes.kind.get(r) == NodeKind::And
            && *self.nodes.fanin.get(r) == [0, 0]
            && self.nodes.dp_region.get(r).is_none()
            && *self.nodes.origin.get(r) == 0
    }

    /// The edits of the compaction, all checked: nothing is written here.
    fn plan_write<P: Par>(&self, par: &P, m: BModuleId, plan: &Plan) -> Result<Write, Diagnostic> {
        let rows = self.row_edits(par, plan)?;
        let holders = self.holders(par, plan, m);
        let slots = self.remap_slots(par, &holders, plan)?;
        drop(holders);
        let (seq_nodes, seq_flags) = self.remap_seq_nodes(par, plan);
        let drives = self.remap_drives(par, m, plan)?;
        let arith = self.remap_arith(m, plan)?;
        let pruned = arith.as_ref().map_or_else(Vec::new, |a| a.1.clone());
        Ok(Write {
            pruned,
            rows,
            slots,
            seq_nodes,
            seq_flags,
            drives,
            arith: arith.map(|(map, _)| map),
            keep_n: plan.keep_n,
            len: plan.len,
        })
    }

    /// The rows that change: the kept rows on their places (operands on the new ids and sorted)
    /// and the canonical dead rows of the places that stay and are left. A row that is the same
    /// makes no edit.
    fn row_edits<P: Par>(&self, par: &P, plan: &Plan) -> Result<Vec<RowEdit>, Diagnostic> {
        let k = plan.kept.len();
        let kept_edits = (par.map(k.div_ceil(BLOCK), |b| {
            let mut v = Vec::new();
            for j in b * BLOCK..((b + 1) * BLOCK).min(k) {
                let r = plan.kept[j];
                let id = plan.place(j);
                let kind = *self.nodes.kind.get(r);
                let mut f = *self.nodes.fanin.get(r);
                if matches!(kind, NodeKind::And | NodeKind::Xor) {
                    for x in &mut f {
                        *x = plan.lit(*x).ok_or_else(|| {
                            bit0101(format!("compaction: row {r} reads a row that is dead"))
                        })?;
                    }
                    if f[0] > f[1] {
                        f.swap(0, 1);
                    }
                }
                let tag = self.nodes.dp_region.get(r).map_or(NONE, DpRegionId::raw);
                let new = (id, true, f, kind.code(), tag, *self.nodes.origin.get(r));
                if self.row_at(id) != new {
                    v.push(new);
                }
            }
            Ok(v)
        }))
        .into_iter()
        .collect::<Result<Vec<_>, Diagnostic>>()?;
        // the places that are left and stay in the table
        let from = if plan.taken.is_some() { 0 } else { k };
        let left = plan.keep_n.saturating_sub(from);
        let left_edits = par.map(left.div_ceil(BLOCK), |b| {
            let mut v = Vec::new();
            for p in from + b * BLOCK..(from + (b + 1) * BLOCK).min(plan.keep_n) {
                if plan.taken.as_ref().is_some_and(|t| t[p]) {
                    continue;
                }
                let id = plan.owned[p];
                let dead = (id, false, [0, 0], NodeKind::And.code(), NONE, 0);
                if self.row_at(id) != dead {
                    v.push(dead);
                }
            }
            v
        });
        let mut all = kept_edits;
        all.extend(left_edits);
        let fill = (0, false, [0, 0], 0, 0, 0);
        let mut rows = join_with(par, &all, fill);
        if plan.places.is_some() {
            rows = sort_par(par, rows);
        }
        Ok(rows)
    }

    /// The row `id` as a [`RowEdit`].
    fn row_at(&self, id: u32) -> RowEdit {
        (
            id,
            *self.nodes.alive.get(id),
            *self.nodes.fanin.get(id),
            self.nodes.kind.get(id).code(),
            self.nodes.dp_region.get(id).map_or(NONE, DpRegionId::raw),
            *self.nodes.origin.get(id),
        )
    }

    /// The output nodes of a cell or an instance consecutive and in pin order, each group at
    /// the place of its first member. The order is returned as it is when every group is in
    /// place.
    fn group_outputs<P: Par>(&self, par: &P, order: Vec<u32>) -> Vec<u32> {
        // (instance output, owner, pin, place in the order)
        let parts = par.map(order.len().div_ceil(BLOCK), |b| {
            let lo = b * BLOCK;
            order[lo..((b + 1) * BLOCK).min(order.len())]
                .iter()
                .enumerate()
                .filter_map(|(i, &r)| {
                    let [owner, pin] = *self.nodes.fanin.get(r);
                    let at = (lo + i) as u32;
                    match *self.nodes.kind.get(r) {
                        NodeKind::CellOut => Some((0u8, owner, pin, at)),
                        NodeKind::InstOut => Some((1u8, owner, pin, at)),
                        _ => None,
                    }
                })
                .collect::<Vec<_>>()
        });
        let outs = join_with(par, &parts, (0u8, 0, 0, 0));
        if outs.is_empty() {
            return order;
        }
        let outs = sort_par(par, outs);
        let same = |a: &(u8, u32, u32, u32), b: &(u8, u32, u32, u32)| a.0 == b.0 && a.1 == b.1;
        let in_place = par
            .map(outs.len().div_ceil(BLOCK), |b| {
                let hi = ((b + 1) * BLOCK + 1).min(outs.len());
                outs[b * BLOCK..hi]
                    .windows(2)
                    .all(|w| !same(&w[0], &w[1]) || w[1].3 == w[0].3 + 1)
            })
            .into_iter()
            .all(|x| x);
        if in_place {
            return order;
        }
        // the group of each first place, and the places of the other members
        let mut groups: Vec<(u32, usize, usize)> = Vec::new();
        let mut s = 0;
        while s < outs.len() {
            let mut e = s + 1;
            while e < outs.len() && same(&outs[s], &outs[e]) {
                e += 1;
            }
            let first = outs[s..e].iter().map(|o| o.3).min().unwrap_or(0);
            groups.push((first, s, e));
            s = e;
        }
        groups.sort_unstable();
        let mut member = vec![false; order.len()];
        for o in &outs {
            member[o.3 as usize] = true;
        }
        let mut out = Vec::with_capacity(order.len());
        let mut g = 0;
        for (i, &r) in order.iter().enumerate() {
            if g < groups.len() && groups[g].0 as usize == i {
                for o in &outs[groups[g].1..groups[g].2] {
                    out.push(order[o.3 as usize]);
                }
                g += 1;
            } else if !member[i] {
                out.push(r);
            }
        }
        out
    }

    /// The places of the rows kept when the ids of the module are split into runs: the blocks of
    /// outputs first, the largest first, each in the run with the least room that holds it,
    /// then the other rows in order in the ids that are left. `None` when a block fits no run.
    fn fragmented_places(&self, owned: &[u32], kept: &[u32]) -> Option<Vec<u32>> {
        // the free ids as runs: (position in `owned`, length)
        let mut free: Vec<(usize, usize)> = Vec::new();
        let mut s = 0;
        for i in 1..=owned.len() {
            if i == owned.len() || owned[i] != owned[i - 1] + 1 {
                free.push((s, i - s));
                s = i;
            }
        }
        let block = |j: usize| -> usize {
            let kind = *self.nodes.kind.get(kept[j]);
            if !matches!(kind, NodeKind::CellOut | NodeKind::InstOut) {
                return 1;
            }
            let [group, pin] = *self.nodes.fanin.get(kept[j]);
            let mut n = 1;
            while j + n < kept.len() {
                let r = kept[j + n];
                if *self.nodes.kind.get(r) != kind
                    || *self.nodes.fanin.get(r) != [group, pin + n as u32]
                {
                    break;
                }
                n += 1;
            }
            n
        };
        let mut blocks: Vec<(usize, usize)> = Vec::new();
        let mut j = 0;
        while j < kept.len() {
            let n = block(j);
            if n > 1 {
                blocks.push((j, n));
            }
            j += n;
        }
        blocks.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        let mut out = vec![NONE; kept.len()];
        for &(j, n) in &blocks {
            let (i, _) = free
                .iter()
                .enumerate()
                .filter(|(_, r)| r.1 >= n)
                .min_by_key(|(i, r)| (r.1, *i))?;
            let (st, len) = free[i];
            out[j..j + n].copy_from_slice(&owned[st..st + n]);
            free[i] = (st + n, len - n);
        }
        let mut ids = free
            .iter()
            .flat_map(|&(st, len)| owned[st..st + len].iter().copied());
        for slot in &mut out {
            if *slot == NONE {
                *slot = ids.next()?;
            }
        }
        Some(out)
    }

    /// Every slot of the module that holds a literal, with whether its holder is live: the
    /// ports, cells, instances and tri-states of the module and the registers of its rows.
    fn holders<P: Par>(&self, par: &P, plan: &Plan, m: BModuleId) -> Vec<(Slot, bool)> {
        let rows = self.rows_of(m);
        let fill = (Slot::PortDriver(0), false);
        let ports = par.map(rows.ports.len().div_ceil(BLOCK), |b| {
            rows.ports[b * BLOCK..((b + 1) * BLOCK).min(rows.ports.len())]
                .iter()
                .map(|&p| (Slot::PortDriver(p), true))
                .collect::<Vec<_>>()
        });
        let cells = par.map(rows.cells.len().div_ceil(BLOCK), |b| {
            let mut v = Vec::new();
            for &c in &rows.cells[b * BLOCK..((b + 1) * BLOCK).min(rows.cells.len())] {
                let [start, count] = *self.cells.pins.get(c);
                let end = start.saturating_add(count).min(self.cells.pin_lit.len());
                let live = *self.cells.alive.get(c);
                v.extend((start..end).map(|i| (Slot::CellPin(i), live)));
            }
            v
        });
        let insts = par.map(rows.insts.len().div_ceil(BLOCK), |b| {
            let mut v = Vec::new();
            for &c in &rows.insts[b * BLOCK..((b + 1) * BLOCK).min(rows.insts.len())] {
                let [start, count] = *self.insts.pins.get(c);
                let end = start.saturating_add(count).min(self.insts.pin_lit.len());
                let live = *self.insts.alive.get(c);
                v.extend((start..end).map(|i| (Slot::InstPin(i), live)));
            }
            v
        });
        let tris = par.map(rows.tris.len().div_ceil(BLOCK), |b| {
            let mut v = Vec::new();
            for &t in &rows.tris[b * BLOCK..((b + 1) * BLOCK).min(rows.tris.len())] {
                let live = *self.tris.alive.get(t);
                v.push((Slot::TriEn(t), live));
                v.push((Slot::TriData(t), live));
            }
            v
        });
        let owned = &plan.owned;
        let seqs = par.map(owned.len().div_ceil(BLOCK), |b| {
            let mut v = Vec::new();
            for &r in &owned[b * BLOCK..((b + 1) * BLOCK).min(owned.len())] {
                if self.nodes.kind.get(r).is_seq() {
                    let s = self.nodes.fanin.get(r)[0];
                    let live = *self.nodes.alive.get(r);
                    v.push((Slot::SeqCtrl(s, 0), live));
                    v.push((Slot::SeqCtrl(s, 1), live));
                    v.push((Slot::SeqData(s), live));
                    v.push((Slot::SeqAsync(s), live));
                    v.push((Slot::SeqSync(s), live));
                }
            }
            v
        });
        let mut all: Vec<Vec<(Slot, bool)>> = Vec::new();
        for part in [ports, cells, insts, tris, seqs] {
            all.extend(part);
        }
        join_with(par, &all, fill)
    }

    /// The slots whose value changes, sorted: a literal of a live holder must name a kept row;
    /// one of a dead holder reads the constant 0 when its row went, and the slots of a dead
    /// register (the node of which goes, so no later compaction finds it) are made canonical.
    fn remap_slots<P: Par>(
        &self,
        par: &P,
        holders: &[(Slot, bool)],
        plan: &Plan,
    ) -> Result<Vec<(Slot, u32)>, Diagnostic> {
        let parts = par
            .map(holders.len().div_ceil(BLOCK), |b| {
                let mut v = Vec::new();
                for &(s, live) in &holders[b * BLOCK..((b + 1) * BLOCK).min(holders.len())] {
                    let old = self.read(s);
                    let new = match (plan.lit(old), canonical_slot(s)) {
                        (_, Some(c)) if !live => c,
                        (Some(n), _) => n,
                        (None, _) if live => {
                            return Err(bit0101(format!(
                                "compaction: {s:?} of a live row reads a row that is dead"
                            )));
                        }
                        (None, _) => 0,
                    };
                    if new != old {
                        v.push((s, new));
                    }
                }
                Ok(v)
            })
            .into_iter()
            .collect::<Result<Vec<_>, Diagnostic>>()?;
        Ok(sort_par(
            par,
            join_with(par, &parts, (Slot::PortDriver(0), 0)),
        ))
    }

    /// `bit.seq.node` of the registers of the module: the new id of the node of a live one,
    /// [`NONE`] for a dead one, by register row; and the flags of a dead one cleared (a dead
    /// register has no control, so no flag says which way one sets).
    fn remap_seq_nodes<P: Par>(&self, par: &P, plan: &Plan) -> SeqEdits {
        let owned = &plan.owned;
        let parts = par.map(owned.len().div_ceil(BLOCK), |b| {
            let mut nodes = Vec::new();
            let mut flags = Vec::new();
            for p in b * BLOCK..((b + 1) * BLOCK).min(owned.len()) {
                let r = owned[p];
                if self.nodes.kind.get(r).is_seq() {
                    let s = self.nodes.fanin.get(r)[0];
                    if *self.seqs.node.get(s) != plan.to_new[p] {
                        nodes.push((s, plan.to_new[p]));
                    }
                    if plan.to_new[p] == NONE && *self.seqs.flags.get(s) != 0 {
                        flags.push((s, 0u8));
                    }
                }
            }
            (nodes, flags)
        });
        let (nodes, flags): (Vec<_>, Vec<_>) = parts.into_iter().unzip();
        (
            sort_par(par, join_with(par, &nodes, (0, 0))),
            sort_par(par, join_with(par, &flags, (0, 0))),
        )
    }

    /// The `Drive` members of the wires of the module on the new ids, by member row.
    fn remap_drives<P: Par>(
        &self,
        par: &P,
        m: BModuleId,
        plan: &Plan,
    ) -> Result<Vec<(u32, u32)>, Diagnostic> {
        let wires = &self.rows_of(m).wires;
        let parts = (par.map(wires.len().div_ceil(BLOCK), |b| {
            let mut v = Vec::new();
            for &w in &wires[b * BLOCK..((b + 1) * BLOCK).min(wires.len())] {
                let [start, count] = *self.wires.members.get(w);
                let end = start.saturating_add(count).min(self.wires.kind.len());
                for i in start..end {
                    if *self.wires.kind.get(i) != MEMBER_DRIVE {
                        continue;
                    }
                    let old = *self.wires.a.get(i);
                    let new = plan.node(old).ok_or_else(|| {
                        Diagnostic::new(
                            BIT0127,
                            format!("compaction: a wire is driven by the dead row {old}"),
                        )
                    })?;
                    if new != old {
                        v.push((i, new));
                    }
                }
            }
            Ok(v)
        }))
        .into_iter()
        .collect::<Result<Vec<_>, Diagnostic>>()?;
        Ok(sort_par(par, join_with(par, &parts, (0, 0))))
    }

    /// The arithmetic roles on the new ids: the whole map and the roles taken out (region and
    /// role, in region order), when a role of the module changes. A role that cannot go (see
    /// [`Role::is_prunable`]) on a row that goes is `BIT0126`.
    fn remap_arith(&self, m: BModuleId, plan: &Plan) -> Result<Option<RoleEdits>, Diagnostic> {
        let mut out: Option<ArithMap> = None;
        let mut pruned: Vec<(DpRegionId, Role)> = Vec::new();
        for (&(mm, r), roles) in self.arith.range((m.raw(), 0)..=(m.raw(), u32::MAX)) {
            let array = roles.iter().any(|(role, _)| matches!(role, Role::RData(_)));
            let mut new: Vec<(Role, Lit)> = Vec::with_capacity(roles.len());
            for &(role, l) in roles {
                match plan.lit(l.raw()) {
                    Some(x) => new.push((role, Lit::from_raw(x))),
                    None if role.is_prunable(array) => pruned.push((DpRegionId::new(r), role)),
                    None => {
                        return Err(Diagnostic::new(
                            BIT0126,
                            format!(
                                "compaction: the role {role:?} of region {r} is on a row that is dead and cannot go"
                            ),
                        ));
                    }
                }
            }
            if new != *roles {
                let map = out.get_or_insert_with(|| (*self.arith).clone());
                if new.is_empty() {
                    map.remove(&(mm, r));
                } else {
                    map.insert((mm, r), new);
                }
            }
        }
        Ok(out.map(|map| (map, pruned)))
    }

    /// Writes the compaction: the rows, slots, registers, wires and roles, then the end of the
    /// table and of the row list is cut at `(keep_n, len)`.
    fn write_compaction<P: Par>(&mut self, par: &P, m: BModuleId, w: Write) {
        // one pass over the edits makes the five columns, a block at a time
        let blocks: Vec<Columns> = par.map(w.rows.len().div_ceil(BLOCK), |b| {
            let part = &w.rows[b * BLOCK..((b + 1) * BLOCK).min(w.rows.len())];
            (
                part.iter().map(|e| (e.0, e.1)).collect(),
                part.iter().map(|e| (e.0, e.2)).collect(),
                part.iter()
                    .map(|e| (e.0, NodeKind::from_code(e.3).unwrap_or(NodeKind::And)))
                    .collect(),
                part.iter()
                    .map(|e| (e.0, (e.4 != NONE).then(|| DpRegionId::new(e.4))))
                    .collect(),
                part.iter().map(|e| (e.0, e.5)).collect(),
            )
        });
        let (mut a, mut f, mut k, mut t, mut o) = (vec![], vec![], vec![], vec![], vec![]);
        for (x, y, z, u, v) in blocks {
            a.push(x);
            f.push(y);
            k.push(z);
            t.push(u);
            o.push(v);
        }
        set_par(par, &mut self.nodes.alive, &join_with(par, &a, (0, false)));
        set_par(par, &mut self.nodes.fanin, &join_with(par, &f, (0, [0, 0])));
        set_par(
            par,
            &mut self.nodes.kind,
            &join_with(par, &k, (0, NodeKind::And)),
        );
        set_par(
            par,
            &mut self.nodes.dp_region,
            &join_with(par, &t, (0, None)),
        );
        set_par(par, &mut self.nodes.origin, &join_with(par, &o, (0, 0)));
        write_slots(par, self, &w.slots);
        set_par(par, &mut self.seqs.node, &w.seq_nodes);
        set_par(par, &mut self.seqs.flags, &w.seq_flags);
        set_par(par, &mut self.wires.a, &w.drives);
        if let Some(e) = w.arith {
            self.arith = Arc::new(e);
        }
        self.compactions += 1;
        self.nodes.alive.truncate(w.len);
        self.nodes.fanin.truncate(w.len);
        self.nodes.kind.truncate(w.len);
        self.nodes.module.truncate(w.len);
        self.nodes.dp_region.truncate(w.len);
        self.nodes.origin.truncate(w.len);
        if let Some(r) = self.rows_mut(m.index()) {
            r.nodes.truncate(w.keep_n);
        }
    }
}
