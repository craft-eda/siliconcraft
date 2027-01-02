//! The state a loop of rounds carries: the gates of each module, the net view and the next names.

use std::collections::{BTreeMap, BTreeSet};

use craft_api::diag::Diagnostic;
use craft_bit::BitIr;
use craft_core::id::{Epoch, InstId, ModuleId, NetId};
use craft_kernel::{Analysis, Refresh, Rollback};

use super::report::ScopeReport;
use crate::net_region::{FixedCells, GateInst, NetView, design_gates, gate_inst};
use crate::next_names;

/// The cells the RTL instantiates, in any module of `bit`: such a cell stays whatever its name.
/// A module with a scope tree (an inlined body) names its cells by their flat path and keeps
/// each by that full name; any other module keeps the local name in every scope, and
/// over-excluding is safe: a gate is left out of a region.
#[must_use]
pub fn fixed_names(bit: &BitIr) -> FixedCells {
    let mut out = FixedCells::default();
    for m in bit.modules() {
        let exact = bit.scope_tree(m).is_some();
        for c in bit.cells_of(m) {
            let name = bit.str(bit.cell_name(c));
            if exact {
                out.insert_exact(name);
            } else {
                out.insert_leaf(name);
            }
        }
    }
    out
}

/// The gates of each module, ascending by module and instance.
pub(super) type Gates = Vec<(ModuleId, Vec<GateInst>)>;

/// What a round changed in the state, to take it back: the gates it deleted (with their
/// module), the instances it created and the counters of the names it moved.
struct Undo {
    removed: Vec<(ModuleId, GateInst)>,
    created: Vec<(ModuleId, InstId)>,
    /// The counter of each module whose names the round used, before the round (`None`: none).
    names: Vec<(u32, Option<u32>)>,
}

/// The name counters of a round: the ones of `EngineState` and the ones the round moved. Only
/// the modules the round splices into are copied.
pub(super) struct Names<'a> {
    base: &'a BTreeMap<u32, u32>,
    pub(super) moved: BTreeMap<u32, u32>,
}

impl<'a> Names<'a> {
    pub(super) fn new(base: &'a BTreeMap<u32, u32>) -> Names<'a> {
        Names {
            base,
            moved: BTreeMap::new(),
        }
    }

    /// The counter of module `m`.
    pub(super) fn next(&mut self, m: ModuleId) -> &mut u32 {
        let base = self.base.get(&m.raw()).copied().unwrap_or(0);
        self.moved.entry(m.raw()).or_insert(base)
    }
}

/// Takes the gates of `ids` (ascending) out of `list` (ascending by instance) and returns them:
/// the list is cut at the first of them and the rest is put back in one pass. Work: the part of
/// the list from the first gate on, and `ids`; no scan of the part before it.
fn take_out(list: &mut Vec<GateInst>, ids: &[u32]) -> Vec<GateInst> {
    let Some(&first) = ids.first() else {
        return Vec::new();
    };
    let start = list.partition_point(|g| g.inst.raw() < first);
    let tail = list.split_off(start);
    let mut gone = Vec::new();
    let mut at = 0;
    for g in tail {
        while at < ids.len() && ids[at] < g.inst.raw() {
            at += 1;
        }
        if at < ids.len() && ids[at] == g.inst.raw() {
            gone.push(g);
        } else {
            list.push(g);
        }
    }
    gone
}

/// Merges `items` into `list` (ascending by instance) in one pass over the tail of the list from
/// the first of them. Work: that tail and `items`.
fn put_in(list: &mut Vec<GateInst>, mut items: Vec<GateInst>) {
    items.sort_by_key(|g| g.inst.raw());
    let Some(first) = items.first().map(|g| g.inst.raw()) else {
        return;
    };
    let start = list.partition_point(|g| g.inst.raw() < first);
    let tail = list.split_off(start);
    let mut a = tail.into_iter().peekable();
    let mut b = items.into_iter().peekable();
    loop {
        let take_a = match (a.peek(), b.peek()) {
            (Some(x), Some(y)) => x.inst.raw() <= y.inst.raw(),
            (Some(_), None) => true,
            (None, Some(_)) => false,
            (None, None) => break,
        };
        if let Some(g) = if take_a { a.next() } else { b.next() } {
            list.push(g);
        }
    }
}

/// What carries across rounds of a loop: the gates of each module, the net view and the next
/// names. A commit patches each from the instances it created and deleted
/// ([`EngineState::push_commit`]); the patch is a layer over the state before it, with an undo
/// record on a stack (a mark of the analysis manager, [`Rollback`], takes the commits since it
/// off in reverse order; the records exist only while a mark is open), so a loop never reads the
/// design again. It is an analysis ([`Analysis`]): the writer patches it, and it is never synced
/// from the change log, so a state that is not at the epoch of the database is built again.
///
/// Work and memory: a round patches the sorted gate lists in place: the first changed gate of
/// each touched module is found by binary search, and the deleted gates are taken out and the
/// created ones merged in with one pass over the tail of that list from there (`take_out`,
/// `put_in`), so a round costs its edit and the tail of the lists it touches, never the other
/// modules. Each undo record holds the deleted gates, the created IDs and the counters of the
/// modules the commit named cells in: the edit of the commit, never the design, and it is dropped
/// when the commit is kept; taking a commit off is the same two passes. The net view takes one
/// layer of the touched nets; the names are one counter per module.
pub struct EngineState {
    pub(super) gates: Gates,
    pub(super) view: NetView,
    pub(super) names: BTreeMap<u32, u32>,
    fixed: FixedCells,
    /// The undo records of the commits since the oldest open mark, oldest first.
    commits: Vec<Undo>,
    /// The open marks: their number and how many undo records there were when they opened.
    marks: Vec<(u64, usize)>,
    /// The gates `exclude` took out of the lists, with their module, to put back at the end of
    /// the loop: the state of the next user holds every gate.
    excluded: Vec<(ModuleId, GateInst)>,
    /// The epoch of the database the state mirrors.
    epoch: Epoch,
}

impl EngineState {
    /// The rule the gates of this state are read by, with no names (`FixedCells::rule`).
    #[must_use]
    pub fn rule(&self) -> FixedCells {
        self.fixed.rule()
    }

    /// The state of `d`: one pass over the instances and the pins.
    ///
    /// # Errors
    /// The errors of `design_gates`.
    pub fn new(d: &craft_db::Design, fixed: FixedCells) -> Result<EngineState, Diagnostic> {
        Ok(EngineState {
            gates: design_gates(d, &fixed)?,
            view: NetView::new(d),
            names: next_names(d),
            fixed,
            commits: Vec::new(),
            marks: Vec::new(),
            excluded: Vec::new(),
            epoch: Epoch(0),
        })
    }

    /// Takes the gates `ids` (any order, a repeat counts once) out of the gate lists, and returns
    /// how many were in them: an id that is no gate of the state is left out of the count.
    pub fn exclude(&mut self, d: &craft_db::Design, ids: &[InstId]) -> u32 {
        let mut by_module: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        for i in ids.iter().copied().collect::<BTreeSet<InstId>>() {
            by_module
                .entry(d.insts.parent.get(i.raw()).raw())
                .or_default()
                .push(i.raw());
        }
        let mut count = 0usize;
        for (m, ids) in by_module {
            if let Some(list) = self.list(ModuleId::new(m)) {
                let gone = take_out(list, &ids);
                count += gone.len();
                self.excluded
                    .extend(gone.into_iter().map(|g| (ModuleId::new(m), g)));
            }
        }
        self.gates.retain(|(_, g)| !g.is_empty());
        u32::try_from(count).unwrap_or(u32::MAX)
    }

    /// Takes the gates that touch a net `is_constant` out of the gate lists, and returns how many.
    /// A constant of the timer (a tie, a case analysis, a value propagated from them) is no
    /// logic to restructure: the region that reads it keeps it as a net, but an edit on the
    /// net makes the timer build again, so the gates around it stay as they are and the
    /// regions grow from the rest. The net is never folded.
    pub fn exclude_constants(
        &mut self,
        d: &craft_db::Design,
        is_constant: impl Fn(NetId) -> bool,
    ) -> u32 {
        let mut hit: Vec<InstId> = Vec::new();
        for p in 0..d.pins.len() {
            if let Some(n) = *d.pins.net.get(p)
                && is_constant(n)
            {
                hit.push(*d.pins.inst.get(p));
            }
        }
        self.exclude(d, &hit)
    }

    /// The gates of each module, ascending by module and instance.
    #[must_use]
    pub fn gates(&self) -> &[(ModuleId, Vec<GateInst>)] {
        &self.gates
    }

    /// The next instance name counter of each module.
    #[must_use]
    pub fn names(&self) -> &BTreeMap<u32, u32> {
        &self.names
    }

    /// The net view after the rounds so far.
    #[must_use]
    pub fn view(&self) -> &NetView {
        &self.view
    }

    /// Whether `i` is a gate of the state (in the list of its module).
    #[must_use]
    pub fn is_gate(&self, i: InstId) -> bool {
        self.gates
            .iter()
            .any(|(_, g)| g.binary_search_by_key(&i.raw(), |x| x.inst.raw()).is_ok())
    }

    /// Takes the undo records down to `depth` off, newest first: gates, view and names are as
    /// they were before the commit that made the record at `depth`.
    fn pop_to(&mut self, depth: usize) {
        while self.commits.len() > depth {
            self.pop_commit();
        }
    }

    /// Takes the newest commit that is not kept off.
    fn pop_commit(&mut self) {
        let Some(u) = self.commits.pop() else {
            return;
        };
        // The gates the round made go out and the ones it deleted come back, one pass over the
        // tail of each touched list from its first changed gate.
        let mut made: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        for &(m, i) in &u.created {
            made.entry(m.raw()).or_default().push(i.raw());
        }
        for (m, mut ids) in made {
            ids.sort_unstable();
            if let Some(list) = self.list(ModuleId::new(m)) {
                take_out(list, &ids);
            }
        }
        let mut back: BTreeMap<u32, Vec<GateInst>> = BTreeMap::new();
        for (m, g) in u.removed {
            back.entry(m.raw()).or_default().push(g);
        }
        for (m, gates) in back {
            put_in(self.list_or_new(ModuleId::new(m)), gates);
        }
        self.gates.retain(|(_, g)| !g.is_empty());
        for (m, n) in u.names {
            match n {
                Some(n) => {
                    self.names.insert(m, n);
                }
                None => {
                    self.names.remove(&m);
                }
            }
        }
        self.view.pop_layer();
    }

    /// The writer says the state mirrors the database at `epoch`: it patched the commits that
    /// changed gates, pins or names ([`EngineState::push_commit`]), and the commits since that
    /// changed none of them (a resize keeps the pins and the nets).
    pub fn at(&mut self, epoch: Epoch) {
        self.epoch = epoch;
    }

    /// Puts the gates `exclude` took out back into the lists.
    fn restore_excluded(&mut self) {
        let mut back: BTreeMap<u32, Vec<GateInst>> = BTreeMap::new();
        for (m, g) in std::mem::take(&mut self.excluded) {
            back.entry(m.raw()).or_default().push(g);
        }
        for (m, gates) in back {
            put_in(self.list_or_new(ModuleId::new(m)), gates);
        }
    }

    /// The gate list of module `m`, when it has one.
    fn list(&mut self, m: ModuleId) -> Option<&mut Vec<GateInst>> {
        let k = self
            .gates
            .binary_search_by_key(&m.raw(), |x| x.0.raw())
            .ok()?;
        Some(&mut self.gates[k].1)
    }

    /// The gate list of module `m`, made when the module has none.
    fn list_or_new(&mut self, m: ModuleId) -> &mut Vec<GateInst> {
        let k = match self.gates.binary_search_by_key(&m.raw(), |x| x.0.raw()) {
            Ok(k) => k,
            Err(k) => {
                self.gates.insert(k, (m, Vec::new()));
                k
            }
        };
        &mut self.gates[k].1
    }

    /// Patches the state by a commit that spliced `report` into `after` (the design of the open
    /// transaction), from `before` (the design the commit read); `names` are the counters it
    /// moved. The undo record goes on the stack.
    ///
    /// # Errors
    /// The errors of `gate_inst` on a new gate; the state is then as it was.
    pub fn push_commit(
        &mut self,
        before: &craft_db::Design,
        after: &craft_db::Design,
        names: BTreeMap<u32, u32>,
        report: &ScopeReport,
    ) -> Result<(), Diagnostic> {
        // The new gates are read first: an error leaves the state as it was.
        let mut made: Vec<(ModuleId, GateInst)> = Vec::new();
        for &(m, i) in &report.created_ids {
            if let Some(g) = gate_inst(after, i, &self.fixed)? {
                made.push((m, g));
            }
        }
        let mut removed: Vec<(ModuleId, GateInst)> = Vec::new();
        let mut doomed: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        for &(m, i) in &report.deleted_ids {
            doomed.entry(m.raw()).or_default().push(i.raw());
        }
        for (m, mut ids) in doomed {
            ids.sort_unstable();
            let Some(list) = self.list(ModuleId::new(m)) else {
                continue;
            };
            removed.extend(
                take_out(list, &ids)
                    .into_iter()
                    .map(|g| (ModuleId::new(m), g)),
            );
        }
        let mut by_module: BTreeMap<u32, Vec<GateInst>> = BTreeMap::new();
        for (m, g) in made {
            by_module.entry(m.raw()).or_default().push(g);
        }
        for (m, gates) in by_module {
            put_in(self.list_or_new(ModuleId::new(m)), gates);
        }
        self.gates.retain(|(_, g)| !g.is_empty());
        let mut touched: BTreeSet<NetId> = BTreeSet::new();
        for &(_, i) in &report.deleted_ids {
            touched.extend(
                before
                    .pins_of(i)
                    .iter()
                    .filter_map(|p| *before.pins.net.get(p.raw())),
            );
        }
        let created: Vec<InstId> = report.created_ids.iter().map(|x| x.1).collect();
        for &i in &created {
            touched.extend(
                after
                    .pins_of(i)
                    .iter()
                    .filter_map(|p| *after.pins.net.get(p.raw())),
            );
        }
        let touched: Vec<NetId> = touched.into_iter().collect();
        self.view.push_layer(after, &created, &touched);
        let before_names: Vec<(u32, Option<u32>)> = names
            .keys()
            .map(|m| (*m, self.names.get(m).copied()))
            .collect();
        self.names.extend(names);
        // The record is for a take-back by a mark; with none open nothing can use it.
        if !self.marks.is_empty() {
            self.commits.push(Undo {
                removed,
                created: report.created_ids.clone(),
                names: before_names,
            });
        }
        Ok(())
    }
}

impl Rollback for EngineState {
    fn on_mark(&mut self, id: u64) {
        self.marks.push((id, self.commits.len()));
    }

    fn on_back_to(&mut self, id: u64, db: &craft_db::Db) {
        if let Some(at) = self.marks.iter().position(|m| m.0 == id) {
            let depth = self.marks[at].1;
            self.marks.truncate(at);
            self.pop_to(depth);
        }
        self.epoch = db.snapshot().epoch;
    }

    fn on_release(&mut self, id: u64) {
        self.marks.retain(|m| m.0 != id);
        // The records of the commits since an outer mark stay for it.
        if self.marks.is_empty() {
            self.commits.clear();
        }
    }
}

impl Analysis for EngineState {
    const NAME: &'static str = "engine_state";
    const CROSSES_STEPS: bool = false;
    /// The cells the RTL instantiates: the gates read them.
    type Scope = FixedCells;
    type Knobs = ();

    fn build(
        db: &craft_db::Db,
        _: &mut craft_kernel::Env,
        fixed: &FixedCells,
        (): &(),
    ) -> Result<EngineState, Diagnostic> {
        let snap = db.snapshot();
        let mut st = EngineState::new(&snap.design, fixed.clone())?;
        st.epoch = snap.epoch;
        Ok(st)
    }

    fn epoch(&self) -> Epoch {
        self.epoch
    }

    /// Not counted: a value of this type never crosses a step, so no figure is reported.
    fn bytes(&self) -> u64 {
        0
    }

    fn current(&self, snap: &craft_db::Snapshot) -> bool {
        // The name counters carry the history of the loop: a state is the one a fresh build
        // would give only when they are the ones of the design.
        self.epoch == snap.epoch && self.names == next_names(&snap.design)
    }

    fn sync(&mut self, _: &craft_db::Db, _: &mut craft_kernel::Env) -> Result<Refresh, Diagnostic> {
        // The writer patches the state; a commit it did not patch is one it cannot take.
        Ok(Refresh::Rebuild)
    }

    fn settle(&mut self, _: Epoch) {
        // The epoch is the writer's to declare ([`EngineState::at`]): a commit it did not
        // account for leaves the state behind the database, and the next lease builds it again.
        self.restore_excluded();
        self.marks.clear();
        self.commits.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::{fixed_names, put_in, take_out};
    use crate::net_region::GateInst;
    use craft_bit::BitIr;
    use craft_core::id::{InstId, LibCellId};

    fn gate(i: u32) -> GateInst {
        GateInst {
            inst: InstId::new(i),
            outputs: Vec::new(),
        }
    }

    fn ids(list: &[GateInst]) -> Vec<u32> {
        list.iter().map(|g| g.inst.raw()).collect()
    }

    #[test]
    fn gates_are_taken_out_and_merged_in_with_the_list_in_order() {
        let mut list: Vec<_> = [2, 3, 5, 8, 9, 13, 21].into_iter().map(gate).collect();
        // The ones before the first id are not touched; the ones that are not in the list are
        // not returned.
        let gone = take_out(&mut list, &[3, 4, 9, 21, 30]);
        assert_eq!(ids(&gone), [3, 9, 21]);
        assert_eq!(ids(&list), [2, 5, 8, 13]);
        assert_eq!(take_out(&mut list, &[]).len(), 0);
        // They come back in place, in any order, among the new ones past the end.
        put_in(&mut list, [21, 3, 40, 9, 1].into_iter().map(gate).collect());
        assert_eq!(ids(&list), [1, 2, 3, 5, 8, 9, 13, 21, 40]);
        put_in(&mut list, Vec::new());
        assert_eq!(ids(&list), [1, 2, 3, 5, 8, 9, 13, 21, 40]);
    }

    #[test]
    fn an_rtl_cell_of_a_module_without_scopes_is_a_fixed_name_by_its_leaf() {
        let mut ir = BitIr::new();
        let m = ir.add_module("top");
        ir.fixed_cell(m, LibCellId::new(0), "g7", &[], &[], None)
            .unwrap();
        ir.fixed_cell(m, LibCellId::new(0), "u/sub/g12", &[], &[], None)
            .unwrap();
        ir.fixed_cell(m, LibCellId::new(0), "keep", &[], &[], None)
            .unwrap();
        let fixed = fixed_names(&ir);
        assert_eq!(
            fixed.names(),
            (Vec::<&str>::new(), vec!["g12", "g7", "keep"])
        );
    }
}
