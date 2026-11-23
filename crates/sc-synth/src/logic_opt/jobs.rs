//! The jobs of a module: the logic between its cut points, cut at the borders of the datapath
//! regions.
//!
//! The gates (`and` and `xor` nodes) of a module fall in groups, one for each region tag and
//! one for the nodes without a tag. With `region_cuts` off every gate is in one group. A group
//! is one job. Its inputs are the sources its gates read that are not gates of the job: cut
//! points and gates of other jobs. Its outputs are the gates of the job that something
//! outside the job reads: a gate of another job, or any non-gate user (see
//! [`sc_check::comb_cut`]).
//!
//! The jobs are ordered so that a job comes before every job that it reads from. Splicing in
//! this order keeps the input nodes of a job alive: a job that reads the output of another job
//! is spliced first, and the later splice of the other job redirects the new logic with the
//! rest of the uses. Groups that read each other in a loop (a region that is entered and left
//! twice) cannot be ordered, so they, and the groups that feed them, are one job without a tag.
//!
//! A job is then cut into its connected components: outputs whose cones (the gates between the
//! outputs and the job inputs) share no gate are in different components, so cutting them
//! apart loses no sharing. The components are packed back, largest first, into parts of at
//! most [`JOB_TARGET`] gates (a component above the target is a part of its own), so that a
//! job of many independent cones is many calls of the worker of a size it handles in linear
//! time, and not a few huge ones, without thousands of tiny calls. The parts of a job are
//! independent of each other and take the place of the job in the splice order.

use std::collections::{BTreeMap, BTreeSet};

use sc_bit::aiger::JobSpec;
use sc_bit::{BModuleId, BitIr, Lit, NodeId, NodeKind};
use sc_check::comb_cut;
use sc_core::id::DpRegionId;

use super::window::{Body, PlanStats, WindowSettings, plan_job};

/// The inputs, outputs, seams and gate count of one piece of a job.
type Piece4 = (Vec<NodeId>, Vec<NodeId>, Vec<NodeId>, usize);

/// The most gates that parts are packed to. A component above it is a part of its own.
pub const JOB_TARGET: usize = 25_000;

/// One job as made by [`job_parts`]: the job, the number of its part when its group was cut
/// into several, and the gates it holds (including gates that no output reads).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part {
    /// The job.
    pub spec: JobSpec,
    /// The number of the part among the parts of its group, in the order of their first
    /// output, or `None` when the group is one part.
    pub part: Option<u32>,
    /// The epoch of its group: 0 unless a frozen shape lies between gates of its region.
    pub epoch: u32,
    /// The number of gates the part holds.
    pub gates: usize,
    /// The outputs that another window of the same job reads (a subset of the outputs of
    /// `spec`); empty unless the job was planned in windows.
    pub seams: Vec<NodeId>,
}

/// How the parts of a job are cut.
#[derive(Clone, Copy)]
pub enum Cutter<'a> {
    /// Connected components packed to at most this many gates.
    Packed(usize),
    /// Windows of a fixed cost, with the seams of the round before (node IDs, ascending).
    Windows(&'a WindowSettings, &'a [u32]),
}

/// The group of a gate: its region tag, or `None`, and its epoch (0 without frozen gates).
type Group = (Option<u32>, u32);

/// The epoch of each gate that is not frozen: the most frozen shapes on a path from a source to
/// it. A frozen gate has the epoch of its latest source, and a gate that reads a frozen gate
/// is one more than that. Only the nonzero epochs are kept. A gate that is not in `gates` and
/// not frozen (a cut point) is a source of epoch 0.
fn epochs(ir: &BitIr, gates: &[NodeId], frozen: &BTreeSet<u32>) -> BTreeMap<u32, u32> {
    // The epoch of every gate and frozen gate, by an explicit stack (no recursion, any order of
    // node IDs).
    let mut all: Vec<u32> = gates
        .iter()
        .map(|g| g.raw())
        .chain(frozen.iter().copied())
        .collect();
    all.sort_unstable();
    all.dedup();
    // (epoch, whether a job gate lies upstream). A frozen shape that only cut points feed
    // cannot be left and entered again by a job, so it does not raise the epoch.
    let mut value: Vec<Option<(u32, bool)>> = vec![None; all.len()];
    let pos = |n: u32| all.binary_search(&n).ok();
    for start in 0..all.len() {
        let mut stack = vec![start];
        while let Some(&i) = stack.last() {
            if value[i].is_some() {
                stack.pop();
                continue;
            }
            let n = NodeId::new(all[i]);
            let me_frozen = frozen.contains(&all[i]);
            let mut best = 0u32;
            let mut upstream = !me_frozen;
            let mut ready = true;
            for f in ir.fanins(n) {
                let Some(j) = pos(f.node().raw()) else {
                    continue;
                };
                if let Some((v, job)) = value[j] {
                    let j_frozen = frozen.contains(&all[j]);
                    let up = u32::from(j_frozen && job && !me_frozen);
                    best = best.max(v + up);
                    upstream |= job || !j_frozen;
                } else {
                    ready = false;
                    stack.push(j);
                }
            }
            if ready {
                value[i] = Some((best, upstream));
                stack.pop();
            }
        }
    }
    gates
        .iter()
        .filter_map(|g| {
            let (v, _) = value[pos(g.raw())?]?;
            (v > 0).then_some((g.raw(), v))
        })
        .collect()
}

/// The epochs that let the gates of the arithmetic regions of module `m` be jobs of their own
/// where the untagged gates would make them one job with everything around them.
///
/// The gates of one marked region are one super node and every other gate a node of its own; an
/// edge goes from the node of a gate to the node of each gate that reads it. The epoch of a
/// region is one more than the largest epoch of the nodes that feed it, the epoch of any other
/// gate the largest epoch of the nodes that feed it (`level`). A gate that reads a region has
/// at least the epoch of the region and a gate that feeds it has less, so the groups
/// (region, epoch) have no loop. Only the untagged gates that a loop would pass through are
/// cut, though: a gate that no region feeds or reads, or that only reads regions and feeds no
/// region (a "follower"), needs no epoch of its own. The gates that no region feeds stay at
/// epoch 0 (with the gates a region only feeds), and the followers that feed no region share
/// the last epoch, the largest of the regions, because nothing that feeds a region reads them.
/// Only the nonzero epochs are kept; no marked region (or a loop among the super nodes, which no
/// acyclic circuit makes) gives none.
///
/// Serial, one pass with a queue and one reverse pass, linear in the gates and their reads, on
/// dense arrays: 4 bytes for each of the gate's super node, level, reach flag and queue slot and
/// 8 bytes for each read (the edges, in two arrays), about 40 bytes per gate for an average
/// fanin of two. It runs once for each module and round, on the thread that cuts the jobs; its
/// cost is the gates of the module, so it grows with the design as the cut itself does.
#[allow(clippy::many_single_char_names, clippy::cast_possible_truncation)] // dense u32 indices of one module; the counts stay below 2^32
fn mark_epochs(ir: &BitIr, m: BModuleId, gates: &[NodeId]) -> BTreeMap<u32, u32> {
    let marked: Vec<u32> = ir
        .arith_regions_of(m)
        .filter(|(_, p)| !p.is_empty())
        .map(|(r, _)| r.raw())
        .collect();
    if marked.is_empty() || gates.is_empty() {
        return BTreeMap::new();
    }
    let n = gates.len();
    let pos = |node: u32| gates.binary_search_by_key(&node, |g| g.raw()).ok();
    // The super node of each gate: the first gate of its marked region, else the gate itself.
    let mut rep: Vec<u32> = (0..n as u32).collect();
    let mut first: Vec<Option<u32>> = vec![None; marked.len()];
    let mut is_region = vec![false; n];
    for (i, g) in gates.iter().enumerate() {
        let Some(r) = ir.node_dp_region(*g) else {
            continue;
        };
        if let Ok(k) = marked.binary_search(&r.raw()) {
            let f = *first[k].get_or_insert(i as u32);
            rep[i] = f;
            is_region[f as usize] = true;
        }
    }
    // The edges between super nodes, as two sorted-by-source arrays (CSR).
    let mut count = vec![0u32; n + 1];
    let mut edges: Vec<(u32, u32)> = Vec::new();
    for (i, g) in gates.iter().enumerate() {
        for f in ir.fanins(*g) {
            if let Some(j) = pos(f.node().raw()) {
                let (from, to) = (rep[j], rep[i]);
                if from != to {
                    edges.push((from, to));
                    count[from as usize + 1] += 1;
                }
            }
        }
    }
    for k in 0..n {
        count[k + 1] += count[k];
    }
    let mut succ = vec![0u32; edges.len()];
    let mut at = count.clone();
    let mut indeg = vec![0u32; n];
    for &(from, to) in &edges {
        succ[at[from as usize] as usize] = to;
        at[from as usize] += 1;
        indeg[to as usize] += 1;
    }
    drop(edges);
    let nodes = (0..n).filter(|&i| rep[i] as usize == i).count();
    let mut level = vec![0u32; n];
    let mut order: Vec<u32> = (0..n as u32)
        .filter(|&i| rep[i as usize] == i && indeg[i as usize] == 0)
        .collect();
    let mut head = 0;
    while head < order.len() {
        let k = order[head] as usize;
        head += 1;
        let v = level[k] + u32::from(is_region[k]);
        level[k] = v;
        for &s in &succ[count[k] as usize..count[k + 1] as usize] {
            let s = s as usize;
            level[s] = level[s].max(v);
            indeg[s] -= 1;
            if indeg[s] == 0 {
                order.push(s as u32);
            }
        }
    }
    if order.len() != nodes {
        return BTreeMap::new();
    }
    // Which nodes feed a region: a reverse pass over the order.
    let mut feeds = vec![false; n];
    for &k in order.iter().rev() {
        let k = k as usize;
        feeds[k] = succ[count[k] as usize..count[k + 1] as usize]
            .iter()
            .any(|&s| is_region[s as usize] || feeds[s as usize]);
    }
    let last = (0..n)
        .filter(|&i| is_region[i])
        .map(|i| level[i])
        .max()
        .unwrap_or(0);
    gates
        .iter()
        .enumerate()
        .filter_map(|(i, g)| {
            let k = rep[i] as usize;
            let v = level[k];
            let epoch = if is_region[k] || v == 0 || feeds[k] {
                v
            } else {
                last
            };
            (epoch > 0).then_some((g.raw(), epoch))
        })
        .collect()
}

/// The jobs of module `m`, in splice order. See the module documentation.
///
/// With `region_cuts` the gates of each region tag are a job and the gates without a tag are
/// one more; without it all gates of the module are one job and the nodes a splice builds
/// carry no tag. A job with no output has no effect and is not listed. The input and output
/// literals of a job are the uncomplemented literals of their nodes, in node-ID order.
#[must_use]
pub fn jobs(ir: &BitIr, m: BModuleId, region_cuts: bool) -> Vec<JobSpec> {
    job_parts(ir, m, region_cuts, JOB_TARGET)
        .into_iter()
        .map(|p| p.spec)
        .collect()
}

/// [`jobs()`] with the parts of each job, packed to at most `target` gates. See the module
/// documentation.
#[must_use]
pub fn job_parts(ir: &BitIr, m: BModuleId, region_cuts: bool, target: usize) -> Vec<Part> {
    match job_parts_with(ir, m, region_cuts, Cutter::Packed(target)) {
        Ok((parts, _)) => parts,
        Err(_) => Vec::new(),
    }
}

/// [`job_parts`] with a choice of how a job is cut, and what the planner did.
///
/// # Errors
/// The error of a parallel step of the window planner (none in practice).
pub fn job_parts_with(
    ir: &BitIr,
    m: BModuleId,
    region_cuts: bool,
    cutter: Cutter<'_>,
) -> Result<(Vec<Part>, PlanStats), sc_api::diag::Diagnostic> {
    job_parts_frozen(ir, m, region_cuts, cutter, &BTreeSet::new())
}

/// [`job_parts_with`] with the gates `frozen` (node IDs) left out of every job: a frozen gate is
/// a source for the jobs that read it, and the job gates it reads are outputs of their job.
///
/// # Errors
/// The errors of [`job_parts_with`].
#[allow(
    clippy::too_many_lines,
    reason = "one pass over the groups, the order and the outputs"
)]
pub fn job_parts_frozen(
    ir: &BitIr,
    m: BModuleId,
    region_cuts: bool,
    cutter: Cutter<'_>,
    frozen: &BTreeSet<u32>,
) -> Result<(Vec<Part>, PlanStats), sc_api::diag::Diagnostic> {
    let gates: Vec<NodeId> = ir
        .nodes_of(m)
        .into_iter()
        .filter(|&n| {
            matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor) && !frozen.contains(&n.raw())
        })
        .collect();
    // A path through a frozen gate must not start and end in one job (the job would read its own
    // output): gates are also grouped by the number of frozen shapes on the longest path to them.
    let epochs = if frozen.is_empty() {
        // With region cuts, the gates of an arithmetic region are a job of their own whatever
        // the untagged logic around them reads and feeds.
        if region_cuts {
            mark_epochs(ir, m, &gates)
        } else {
            BTreeMap::new()
        }
    } else {
        epochs(ir, &gates, frozen)
    };
    let group = |n: NodeId| -> Group {
        let region = if region_cuts {
            ir.node_dp_region(n).map(DpRegionId::raw)
        } else {
            None
        };
        (region, epochs.get(&n.raw()).copied().unwrap_or(0))
    };
    // The window planner only compares groups for equality.
    let ids: BTreeSet<Group> = gates.iter().map(|&g| group(g)).collect();
    let ids: BTreeMap<Group, u32> = ids
        .into_iter()
        .enumerate()
        .map(|(i, g)| (g, u32::try_from(i).unwrap_or(u32::MAX)))
        .collect();
    let plain = |n: NodeId| -> Option<u32> { ids.get(&group(n)).copied() };
    let body = match cutter {
        Cutter::Windows(..) => Some(Body::new(ir, gates.clone(), &plain)?),
        Cutter::Packed(_) => None,
    };
    let mut stats = PlanStats::default();
    let mut members: BTreeMap<Group, Vec<NodeId>> = BTreeMap::new();
    let mut group_of: BTreeMap<u32, Group> = BTreeMap::new();
    for &g in &gates {
        members.entry(group(g)).or_default().push(g);
        group_of.insert(g.raw(), group(g));
    }
    // The edges `producer group -> consumer group`.
    let mut consumers: BTreeMap<Group, BTreeSet<Group>> = BTreeMap::new();
    for &g in &gates {
        for f in ir.fanins(g) {
            if let Some(&theirs) = group_of.get(&f.node().raw())
                && theirs != group(g)
            {
                consumers.entry(theirs).or_default().insert(group(g));
            }
        }
    }
    let order = consumers_first(&members, &consumers);
    if !frozen.is_empty()
        && order
            .iter()
            .any(|g| g.len() > 1 && g.iter().any(|k| k.1 != g[0].1))
    {
        // Groups of several epochs that read each other make one job, which a frozen path could
        // leave and enter again: the module keeps all its gates in the jobs.
        return job_parts_frozen(ir, m, region_cuts, cutter, &BTreeSet::new());
    }
    // The job of each gate.
    let mut job_of: BTreeMap<u32, usize> = BTreeMap::new();
    for (j, groups) in order.iter().enumerate() {
        for k in groups {
            for n in &members[k] {
                job_of.insert(n.raw(), j);
            }
        }
    }
    // The outputs of each job: gates read by another job, or by a non-gate user.
    let mut outputs: Vec<BTreeSet<u32>> = vec![BTreeSet::new(); order.len()];
    for (_, l) in comb_cut(ir, m).outputs {
        if let Some(&j) = job_of.get(&l.node().raw()) {
            outputs[j].insert(l.node().raw());
        }
    }
    for &g in &gates {
        for f in ir.fanins(g) {
            if let (Some(&jf), Some(&jg)) = (job_of.get(&f.node().raw()), job_of.get(&g.raw()))
                && jf != jg
            {
                outputs[jf].insert(f.node().raw());
            }
        }
    }
    // The role literals of the arithmetic regions are boundaries of their job even when the
    // regions do not cut the jobs: the job keeps the signal, so the mark survives the answer.
    for (_, ports) in ir.arith_regions_of(m) {
        for (_, l) in ports {
            if let Some(&j) = job_of.get(&l.node().raw()) {
                outputs[j].insert(l.node().raw());
            }
        }
    }
    // The job gates that a frozen gate reads.
    for &g in frozen {
        for f in ir.fanins(NodeId::new(g)) {
            if let Some(&j) = job_of.get(&f.node().raw()) {
                outputs[j].insert(f.node().raw());
            }
        }
    }
    let mut out = Vec::new();
    for (j, groups) in order.iter().enumerate() {
        if outputs[j].is_empty() {
            continue;
        }
        let outs: Vec<NodeId> = outputs[j].iter().map(|&n| NodeId::new(n)).collect();
        let region = match groups.as_slice() {
            [(Some(r), _)] => Some(DpRegionId::new(*r)),
            _ => None,
        };
        let mut job_gates: Vec<u32> = groups
            .iter()
            .flat_map(|k| members[k].iter().map(|n| n.raw()))
            .collect();
        job_gates.sort_unstable();
        let pieces: Vec<Piece4> = match (cutter, &body) {
            (Cutter::Windows(set, seams), Some(body)) => {
                plan_job(ir, body, &job_gates, &outs, set, seams, &mut stats)?
                    .into_iter()
                    .map(|p| (p.outs, p.inputs, p.seams, p.gates))
                    .collect()
            }
            (Cutter::Packed(target), _) => split(ir, &job_gates, &outs, target)
                .into_iter()
                .map(|(o, g)| {
                    let inputs = cone_inputs(ir, &o, &job_of, j);
                    (o, inputs, Vec::new(), g)
                })
                .collect(),
            (Cutter::Windows(..), None) => Vec::new(),
        };
        let several = pieces.len() > 1;
        for (p, (outs, inputs, seams, gates)) in pieces.into_iter().enumerate() {
            out.push(Part {
                spec: JobSpec {
                    module: m,
                    region,
                    inputs: inputs.into_iter().map(|n| Lit::new(n, false)).collect(),
                    outputs: outs.into_iter().map(|n| Lit::new(n, false)).collect(),
                },
                part: several.then(|| u32::try_from(p).unwrap_or(u32::MAX)),
                epoch: groups.first().map_or(0, |g| g.1),
                gates,
                seams,
            });
        }
    }
    Ok((out, stats))
}

/// The root of `i` in the union-find `parent`, with path halving.
fn find(parent: &mut [usize], mut i: usize) -> usize {
    while parent[i] != i {
        let up = parent[parent[i]];
        parent[i] = up;
        i = up;
    }
    i
}

/// Cuts the outputs `outs` of a job with the sorted `gates` into parts: the connected
/// components (outputs whose cones share a gate are one), packed best-fit, largest first, into
/// parts of at most `target` gates. Returns the outputs (in node-ID order) and the gate count
/// of each part, ordered by the first output. A job of at most `target` gates, or of one
/// component, is one part.
///
/// The components come from a union-find over the gates of the job, so it costs the gates of
/// the job and nothing of the design. A gate that no output reads can join two cones into one
/// component; that only keeps them together.
fn split(ir: &BitIr, gates: &[u32], outs: &[NodeId], target: usize) -> Vec<(Vec<NodeId>, usize)> {
    let whole = || vec![(outs.to_vec(), gates.len())];
    if gates.len() <= target || outs.len() < 2 {
        return whole();
    }
    let mut parent: Vec<usize> = (0..gates.len()).collect();
    for (i, &g) in gates.iter().enumerate() {
        for f in ir.fanins(NodeId::new(g)) {
            if let Ok(k) = gates.binary_search(&f.node().raw()) {
                let a = find(&mut parent, i);
                let b = find(&mut parent, k);
                if a != b {
                    // The smaller index is the root, so the roots do not depend on the order.
                    parent[a.max(b)] = a.min(b);
                }
            }
        }
    }
    let mut size: BTreeMap<usize, usize> = BTreeMap::new();
    for i in 0..gates.len() {
        *size.entry(find(&mut parent, i)).or_default() += 1;
    }
    let mut comps: BTreeMap<usize, Vec<NodeId>> = BTreeMap::new();
    for &o in outs {
        if let Ok(i) = gates.binary_search(&o.raw()) {
            comps.entry(find(&mut parent, i)).or_default().push(o);
        }
    }
    if comps.len() < 2 {
        return whole();
    }
    // Largest first, ties by the first output: a total order.
    let mut items: Vec<(usize, Vec<NodeId>)> =
        comps.into_iter().map(|(r, o)| (size[&r], o)).collect();
    items.sort_by(|a, b| b.0.cmp(&a.0).then(a.1[0].raw().cmp(&b.1[0].raw())));
    // Best fit: the part with the least room that still holds the component.
    let mut bins: Vec<(Vec<NodeId>, usize)> = Vec::new();
    let mut room: BTreeSet<(usize, usize)> = BTreeSet::new();
    for (n, o) in items {
        let fit = room.range((n, 0)..).next().copied();
        if let Some((left, b)) = fit {
            room.remove(&(left, b));
            room.insert((left - n, b));
            bins[b].0.extend(o);
            bins[b].1 += n;
        } else {
            room.insert((target.saturating_sub(n), bins.len()));
            bins.push((o, n));
        }
    }
    for b in &mut bins {
        b.0.sort_unstable_by_key(|n| n.raw());
    }
    bins.sort_by_key(|b| b.0[0].raw());
    bins
}

/// The sources that the cone of `outputs` reads and that are not gates of job `j`, in node-ID
/// order. The constant is not an input.
fn cone_inputs(
    ir: &BitIr,
    outputs: &[NodeId],
    job_of: &BTreeMap<u32, usize>,
    j: usize,
) -> Vec<NodeId> {
    let mut seen: BTreeSet<u32> = BTreeSet::new();
    let mut inputs: BTreeSet<u32> = BTreeSet::new();
    let mut stack: Vec<NodeId> = outputs.to_vec();
    while let Some(n) = stack.pop() {
        if !seen.insert(n.raw()) {
            continue;
        }
        for f in ir.fanins(n) {
            let c = f.node();
            if c.raw() == 0 {
                continue;
            }
            if job_of.get(&c.raw()) == Some(&j) {
                stack.push(c);
            } else {
                inputs.insert(c.raw());
            }
        }
    }
    inputs.into_iter().map(NodeId::new).collect()
}

/// The groups of each job in splice order. A consumer group comes before its producers; of
/// the groups that are ready the one with the smallest first gate goes first. The groups that
/// cannot be ordered (loops, and everything that feeds a loop) are one last job.
fn consumers_first(
    members: &BTreeMap<Group, Vec<NodeId>>,
    consumers: &BTreeMap<Group, BTreeSet<Group>>,
) -> Vec<Vec<Group>> {
    // A group is ready when all its consumers are placed.
    let mut left: BTreeMap<Group, usize> = members
        .keys()
        .map(|k| (*k, consumers.get(k).map_or(0, BTreeSet::len)))
        .collect();
    let mut producers: BTreeMap<Group, Vec<Group>> = BTreeMap::new();
    for (p, cs) in consumers {
        for c in cs {
            producers.entry(*c).or_default().push(*p);
        }
    }
    let first = |k: &Group| members[k].first().map_or(u32::MAX, |n| n.raw());
    let mut ready: BTreeSet<(u32, Group)> = left
        .iter()
        .filter(|(_, n)| **n == 0)
        .map(|(k, _)| (first(k), *k))
        .collect();
    let mut placed: BTreeSet<Group> = BTreeSet::new();
    let mut out: Vec<Vec<Group>> = Vec::new();
    while let Some(top) = ready.pop_first() {
        let k = top.1;
        placed.insert(k);
        out.push(vec![k]);
        for p in producers.get(&k).into_iter().flatten() {
            if let Some(n) = left.get_mut(p) {
                *n -= 1;
                if *n == 0 {
                    ready.insert((first(p), *p));
                }
            }
        }
    }
    let rest: Vec<Group> = members
        .keys()
        .copied()
        .filter(|k| !placed.contains(k))
        .collect();
    if !rest.is_empty() {
        out.push(rest);
    }
    out
}

/// The roles of the arithmetic regions of one module by node: the first role of each node, in
/// region and role order.
pub struct RoleIndex {
    by_node: BTreeMap<u32, (sc_core::id::DpRegionId, sc_db::Role)>,
}

impl RoleIndex {
    /// The index of module `m`: one pass over its roles.
    #[must_use]
    pub fn new(ir: &BitIr, m: BModuleId) -> RoleIndex {
        let mut by_node = BTreeMap::new();
        for (r, ports) in ir.arith_regions_of(m) {
            for (role, l) in ports {
                by_node.entry(l.node().raw()).or_insert((r, *role));
            }
        }
        RoleIndex { by_node }
    }
}

/// The warning `SYN0917` for a part that holds the node of a role literal of an arithmetic mark
/// as an inner gate: an answer is free to drop an inner gate, which would end the mark. The
/// cut makes every role literal an output of its job, so this finds a fault of the cut only.
/// The cone walk costs the job, and only a module with marks is walked.
#[must_use]
pub fn dropped_role(ir: &BitIr, part: &Part) -> Option<sc_api::diag::Diagnostic> {
    dropped_role_in(ir, part, &RoleIndex::new(ir, part.spec.module))
}

/// [`dropped_role`] with the roles of the module indexed once: a part costs its inner gates, one
/// probe each, not the roles of the module.
#[must_use]
pub fn dropped_role_in(
    ir: &BitIr,
    part: &Part,
    roles: &RoleIndex,
) -> Option<sc_api::diag::Diagnostic> {
    if roles.by_node.is_empty() {
        return None;
    }
    let m = part.spec.module;
    let outs: BTreeSet<u32> = part.spec.outputs.iter().map(|l| l.node().raw()).collect();
    let ins: BTreeSet<u32> = part.spec.inputs.iter().map(|l| l.node().raw()).collect();
    // The gates strictly inside the job: reached from the outputs without crossing an input.
    let mut stack: Vec<NodeId> = part.spec.outputs.iter().map(|l| l.node()).collect();
    let mut seen: BTreeSet<u32> = BTreeSet::new();
    let mut found: Option<(u32, (sc_core::id::DpRegionId, sc_db::Role))> = None;
    while let Some(n) = stack.pop() {
        if !seen.insert(n.raw()) {
            continue;
        }
        if !matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor) {
            continue;
        }
        for f in ir.fanins(n) {
            let k = f.node();
            // Only a gate can be dropped by an answer: an input, a register output and the
            // like are cut points whatever the job lists as its inputs.
            if ins.contains(&k.raw()) || !matches!(ir.node_kind(k), NodeKind::And | NodeKind::Xor) {
                continue;
            }
            if let Some(&(r, role)) = roles.by_node.get(&k.raw())
                && !outs.contains(&k.raw())
                && found.is_none_or(|(n0, _)| k.raw() < n0)
            {
                found = Some((k.raw(), (r, role)));
            }
            stack.push(k);
        }
    }
    found.map(|(_, (r, role))| {
        sc_api::diag::Diagnostic::new(
            crate::codes::SYN0917,
            format!(
                "a job of module {} holds the {role:?} signal of the arithmetic region {r} as an inner gate; the job keeps its logic",
                ir.module_name(m)
            ),
        )
    })
}

/// Whether the job is the job of an arithmetic region: its region has boundary literals in the
/// module.
#[must_use]
pub fn is_marked(ir: &BitIr, spec: &JobSpec) -> bool {
    spec.region
        .is_some_and(|r| !ir.arith_ports(spec.module, r).is_empty())
}

/// Whether the job is the job of the read of a memory: its region has a data bit of an array
/// read among its boundary literals.
#[must_use]
pub fn is_array(ir: &BitIr, spec: &JobSpec) -> bool {
    spec.region.is_some_and(|r| {
        ir.arith_ports(spec.module, r)
            .iter()
            .any(|p| matches!(p.0, sc_db::Role::RData(_)))
    })
}
