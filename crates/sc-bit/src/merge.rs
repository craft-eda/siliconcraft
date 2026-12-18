//! The merge of Bit IR modules with equal content.
//!
//! [`merge_equal`] works bottom up by depth. Modules of one depth with the same class and an
//! equal content digest form a group; inside a group the exact compare decides (the stream of
//! words that [`crate::digest`] hashes, with the class and the callees), so a digest collision
//! costs time and never merges two different modules. The survivor of a class is its lowest
//! ID; every instance of a merged module is pointed at the survivor, and the merged module and
//! its rows are dead. The instances of the parents then name the same module, which is what the
//! next depth compares. The content digest of a parent does not change by a merge (the
//! children had equal content digests), so the digests are computed once.
//!
//! The class is how the caller keeps modules apart (a block boundary, a top): two modules merge
//! only when their class is equal.
//!
//! Parallelism: the digests run through `Par`. The classes of the groups of equal digests of a
//! depth are built against representatives (see `classify`), in rounds. A group of at most
//! `SMALL_GROUP` members is one task: the small groups of a depth run in one parallel map, each
//! with serial rounds inside, holding at most `SMALL_GROUP` streams. A larger group runs alone,
//! its members in a parallel map, each building one stream and keeping only the index of the
//! class it matched. Peak memory of the compare is therefore the larger of: the threads times
//! `SMALL_GROUP` streams, and the representatives of one large group plus the threads times one
//! stream; a stream is the size of one module. The edits then
//! run serially, in order of the lowest ID of each group: one retarget for each instance of a
//! merged module and one retire for each merged module, so edit-sized work, proportional to the
//! modules merged and their instances. Serial passes that cost the design once: the index of
//! the instances by callee, and, with regions merged, one scan of the region tags of the node
//! and cell columns. The wires of the parents of the instances that moved are fixed at the end
//! of each depth (their pin ports follow the callee). The result does not depend on the thread
//! count.

use std::collections::{BTreeMap, BTreeSet};

use sc_core::id::DpRegionId;
use sc_db::occurrence::by_depth;
use sc_db::tables::DpRegionTable;

use crate::digest::{ModuleDigests, Stream, groups, scope_index};
use crate::flat::{Par, Serial};
use crate::ids::BModuleId;
use crate::ir::BitIr;
use crate::wires::MEMBER_INST_PIN;

/// What [`merge_equal`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MergeReport {
    /// The distinct contents: the live modules after the merge.
    pub contents: u32,
    /// The occurrences of all modules below the tops (what a flat copy would hold).
    pub occurrences: u64,
    /// The modules merged into another and made dead.
    pub merged: u32,
    /// The live modules after the merge with their occurrences, sorted by name. The name of a
    /// module says nothing of its definition: see [`MergeReport::by_definition`].
    pub by_module: Vec<(String, u64)>,
    /// The datapath regions that only merged modules used, ascending. No live node, cell or
    /// arithmetic record names them any more; the caller retires their rows in the region
    /// table.
    pub retired_regions: Vec<DpRegionId>,
    /// Each merged module with the survivor it was merged into, sorted by the merged module.
    pub members: Vec<(BModuleId, BModuleId)>,
}

impl MergeReport {
    /// For each definition name, sorted by name: its distinct contents and their occurrences.
    /// `definition` gives the definition of a module name from the copy links (a module that is
    /// no copy is its own definition).
    #[must_use]
    pub fn by_definition<'a>(
        &'a self,
        definition: impl Fn(&'a str) -> &'a str,
    ) -> Vec<(String, u32, u64)> {
        let mut by: BTreeMap<&str, (u32, u64)> = BTreeMap::new();
        for (name, n) in &self.by_module {
            let e = by.entry(definition(name)).or_default();
            e.0 += 1;
            e.1 = e.1.saturating_add(*n);
        }
        by.into_iter()
            .map(|(k, (c, o))| (k.to_owned(), c, o))
            .collect()
    }
}

/// Merges the modules of `ir` with equal content (see the module documentation). `dp` is the
/// region table of the design; `class` is indexed by module ID (a missing entry is class 0),
/// and two modules merge only when their class is equal.
pub fn merge_equal(
    ir: &mut BitIr,
    par: &impl Par,
    dp: &DpRegionTable,
    class: &[u32],
) -> MergeReport {
    let d = ir.module_digests(par, dp);
    merge_with(ir, par, dp, (class, &[]), &d, true)
}

/// [`merge_equal`] that keeps the modules marked in `apart` (indexed by module ID) as they are:
/// they are compared and grouped like the others, but not merged. A parent that holds a module
/// of a group that stays apart is compared as if it held the first module of the group, so two
/// parents of equal content merge although each holds its own copy of the child. A module that
/// stays apart and is left with no instance by the merge of its parents is retired. `d` are
/// the digests of `ir` (`BitIr::module_digests`), which the caller needed for `apart`.
pub fn merge_equal_apart(
    ir: &mut BitIr,
    par: &impl Par,
    dp: &DpRegionTable,
    (class, apart): (&[u32], &[bool]),
    d: &ModuleDigests,
) -> MergeReport {
    merge_with(ir, par, dp, (class, apart), d, true)
}

/// [`merge_equal`] with every digest equal: the test hook that shows the full compare decides.
#[cfg(any(test, feature = "testing"))]
pub fn merge_equal_with_equal_digests(
    ir: &mut BitIr,
    par: &impl Par,
    dp: &DpRegionTable,
    class: &[u32],
) -> MergeReport {
    let mut d = ir.module_digests(par, dp);
    d.body.fill([0; 32]);
    d.content.fill([0; 32]);
    merge_with(ir, par, dp, (class, &[]), &d, true)
}

/// [`merge_equal`] with every digest equal and a compare that calls any two modules of one
/// class and depth equal: the test hook of a wrong compare (`same_body` that says yes for two
/// different modules), for the tests that show a check does not rest on the merge.
#[cfg(any(test, feature = "testing"))]
#[doc(hidden)]
pub fn merge_equal_with_wrong_compare(
    ir: &mut BitIr,
    par: &impl Par,
    dp: &DpRegionTable,
    class: &[u32],
) -> MergeReport {
    let mut d = ir.module_digests(par, dp);
    d.body.fill([0; 32]);
    d.content.fill([0; 32]);
    merge_with(ir, par, dp, (class, &[]), &d, false)
}

/// A group of at most this many members is classified inside one task, with the other small
/// groups of its depth in parallel; it holds at most this many streams. A larger group is
/// classified alone, its members in parallel.
const SMALL_GROUP: usize = 8;

/// The classes of one group of modules with equal digests, in ID order: the modules with an
/// equal stream, the first of each is its survivor. The first member is the first
/// representative; the others build their stream in a parallel map, compare it with the
/// representatives and keep only the class they matched. The unmatched ones go to the next
/// round, led by the lowest of them. One round in the common case. Memory: the streams of the
/// representatives and one stream for each thread. With `exact` false (the test hook of a wrong
/// compare) the group is one class.
fn classify(
    ir: &BitIr,
    par: &impl Par,
    scopes: &[Vec<u32>],
    dp: &DpRegionTable,
    (class, exact, seen): (&[u32], bool, &[u32]),
    group: &[BModuleId],
) -> Vec<Vec<BModuleId>> {
    if !exact {
        return vec![group.to_vec()];
    }
    let stream = |m: BModuleId| {
        let c = class.get(m.index()).copied().unwrap_or(0);
        ir.stream_seen(scopes, dp, c, m, seen)
    };
    let mut classes: Vec<Vec<BModuleId>> = Vec::new();
    let mut reps: Vec<Stream> = Vec::new();
    let mut rest: Vec<BModuleId> = group.to_vec();
    while !rest.is_empty() {
        classes.push(vec![rest[0]]);
        reps.push(stream(rest[0]));
        let others = &rest[1..];
        let hits: Vec<Option<usize>> = par.map(others.len(), |i| {
            let s = stream(others[i]);
            reps.iter().position(|r| *r == s)
        });
        assert_eq!(
            hits.len(),
            others.len(),
            "the parallel map of the class compare returned a wrong number of results"
        );
        let mut next = Vec::new();
        for (&m, hit) in others.iter().zip(hits) {
            match hit {
                Some(k) => classes[k].push(m),
                None => next.push(m),
            }
        }
        rest = next;
    }
    classes
}

/// The regions that module `m` names (live nodes and cells, arithmetic records) and their
/// parents.
fn regions_of(ir: &BitIr, dp: &DpRegionTable, m: BModuleId, out: &mut BTreeSet<u32>) {
    let rows = ir.rows_of(m);
    for &i in &rows.nodes {
        if *ir.nodes.alive.get(i)
            && let Some(r) = *ir.nodes.dp_region.get(i)
        {
            out.insert(r.raw());
        }
    }
    for &i in &rows.cells {
        if *ir.cells.alive.get(i)
            && let Some(r) = *ir.cells.dp_region.get(i)
        {
            out.insert(r.raw());
        }
    }
    for (r, _) in ir.arith_regions_of(m) {
        out.insert(r.raw());
    }
    let mut todo: Vec<u32> = out.iter().copied().collect();
    while let Some(r) = todo.pop() {
        if let Some(p) = dp.record(DpRegionId::new(r)).and_then(|rec| rec.parent)
            && out.insert(p.raw())
        {
            todo.push(p.raw());
        }
    }
}

fn merge_with(
    ir: &mut BitIr,
    par: &impl Par,
    dp: &DpRegionTable,
    (class, apart): (&[u32], &[bool]),
    d: &ModuleDigests,
    exact: bool,
) -> MergeReport {
    let scopes = scope_index(ir);
    // For a module that stays apart from an equal one: the first module of its exact class.
    let mut seen: Vec<u32> = vec![u32::MAX; ir.modules.alive.len() as usize];
    let mut aliased: Vec<BModuleId> = Vec::new();
    let mut by_callee: Vec<Vec<u32>> = vec![Vec::new(); ir.modules.alive.len() as usize];
    for i in 0..ir.insts.alive.len() {
        if *ir.insts.alive.get(i)
            && let Some(v) = by_callee.get_mut(*ir.insts.callee.get(i) as usize)
        {
            v.push(i);
        }
    }
    let levels = by_depth(&crate::digest::all_modules(ir));
    let mut merged = 0u32;
    let mut members: Vec<(BModuleId, BModuleId)> = Vec::new();
    let mut port_map: BTreeMap<u32, u32> = BTreeMap::new();
    let mut candidates: BTreeSet<u32> = BTreeSet::new();
    for level in levels {
        let gs = groups(&level, &d.content, class);
        // Small groups in parallel, each classified in serial rounds inside its task; large
        // groups one at a time, their members in parallel. Combined in group order.
        let classes: Vec<Vec<Vec<BModuleId>>> = {
            let view: &BitIr = ir;
            let small: Vec<usize> = (0..gs.len())
                .filter(|&g| gs[g].len() <= SMALL_GROUP)
                .collect();
            let mut done = par.map(small.len(), |i| {
                classify(
                    view,
                    &Serial,
                    &scopes,
                    dp,
                    (class, exact, &seen),
                    &gs[small[i]],
                )
            });
            assert_eq!(
                done.len(),
                small.len(),
                "the parallel map of the class compare returned a wrong number of results"
            );
            let mut small_done = done.drain(..);
            let mut next_small = small.iter().peekable();
            (0..gs.len())
                .map(|g| {
                    if next_small.peek() == Some(&&g) {
                        next_small.next();
                        small_done.next().unwrap_or_default()
                    } else {
                        classify(view, par, &scopes, dp, (class, exact, &seen), &gs[g])
                    }
                })
                .collect()
        };
        let mut parents: BTreeSet<u32> = BTreeSet::new();
        for cs in classes {
            for c in cs {
                let s = c[0];
                // A module that stays apart can lose its last instance whichever of its
                // class it was: the survivor of the parents may hold another member.
                if apart.get(s.index()).copied().unwrap_or(false) {
                    aliased.push(s);
                }
                for &m in &c[1..] {
                    if apart.get(m.index()).copied().unwrap_or(false) {
                        seen[m.index()] = s.raw();
                        aliased.push(m);
                        continue;
                    }
                    regions_of(ir, dp, m, &mut candidates);
                    for (a, b) in ir.rows_of(m).ports.iter().zip(&ir.rows_of(s).ports) {
                        port_map.insert(*a, *b);
                    }
                    for &i in &by_callee[m.index()] {
                        if *ir.insts.alive.get(i) {
                            parents.insert(*ir.insts.module.get(i));
                            ir.retarget_inst(i, s);
                        }
                    }
                    ir.retire_module(m);
                    members.push((m, s));
                    merged += 1;
                }
            }
        }
        // The pins of the instances that moved name ports of the survivor from here on, so the
        // next depth compares against live ports.
        if !port_map.is_empty() {
            for p in parents {
                for w in ir.rows_of(BModuleId::new(p)).wires.clone() {
                    let [start, count] = *ir.wires.members.get(w);
                    for k in start..start.saturating_add(count).min(ir.wires.kind.len()) {
                        if *ir.wires.kind.get(k) == MEMBER_INST_PIN
                            && let Some(&np) = port_map.get(ir.wires.b.get(k))
                        {
                            ir.wires.b.set(k, np);
                        }
                    }
                }
            }
        }
    }
    retire_orphans(ir, dp, (&aliased, &by_callee), &mut candidates);
    let retired_regions = retired(ir, dp, candidates);
    members.sort();
    report(ir, merged, retired_regions, members)
}

/// Retires each module of `aliased` (modules that stayed apart, children before parents) that
/// lost its last instance with the merge of its parents, and adds its regions to `candidates`.
/// Going back over the list retires the parent before the child it holds.
fn retire_orphans(
    ir: &mut BitIr,
    dp: &DpRegionTable,
    (aliased, by_callee): (&[BModuleId], &[Vec<u32>]),
    candidates: &mut BTreeSet<u32>,
) {
    for &m in aliased.iter().rev() {
        if !by_callee[m.index()].iter().any(|&i| *ir.insts.alive.get(i)) {
            regions_of(ir, dp, m, candidates);
            ir.retire_module(m);
        }
    }
}

/// The candidate regions that no live row names any more, nor a region that one still names
/// as its parent: one scan of the tag columns.
fn retired(ir: &BitIr, dp: &DpRegionTable, candidates: BTreeSet<u32>) -> Vec<DpRegionId> {
    if candidates.is_empty() {
        return Vec::new();
    }
    let mut used: BTreeSet<u32> = BTreeSet::new();
    for i in 0..ir.nodes.dp_region.len() {
        if *ir.nodes.alive.get(i)
            && let Some(r) = *ir.nodes.dp_region.get(i)
            && candidates.contains(&r.raw())
        {
            used.insert(r.raw());
        }
    }
    for i in 0..ir.cells.dp_region.len() {
        if *ir.cells.alive.get(i)
            && let Some(r) = *ir.cells.dp_region.get(i)
            && candidates.contains(&r.raw())
        {
            used.insert(r.raw());
        }
    }
    for (_, r, _) in ir.arith_regions() {
        if candidates.contains(&r.raw()) {
            used.insert(r.raw());
        }
    }
    let mut todo: Vec<u32> = used.iter().copied().collect();
    while let Some(r) = todo.pop() {
        if let Some(p) = dp.record(DpRegionId::new(r)).and_then(|rec| rec.parent)
            && candidates.contains(&p.raw())
            && used.insert(p.raw())
        {
            todo.push(p.raw());
        }
    }
    candidates
        .into_iter()
        .filter(|r| !used.contains(r))
        .map(DpRegionId::new)
        .collect()
}

fn report(
    ir: &BitIr,
    merged: u32,
    retired_regions: Vec<DpRegionId>,
    members: Vec<(BModuleId, BModuleId)>,
) -> MergeReport {
    let counts = ir.occurrence_counts();
    let mut by_module: Vec<(String, u64)> = Vec::new();
    let (mut contents, mut occurrences) = (0u32, 0u64);
    for m in ir.modules() {
        let n = counts.get(&m).copied().unwrap_or(0);
        contents += 1;
        occurrences = occurrences.saturating_add(n);
        by_module.push((ir.module_name(m).to_owned(), n));
    }
    by_module.sort();
    MergeReport {
        contents,
        occurrences,
        merged,
        by_module,
        retired_regions,
        members,
    }
}
