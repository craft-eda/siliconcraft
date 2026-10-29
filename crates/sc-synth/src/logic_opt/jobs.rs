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

use std::collections::{BTreeMap, BTreeSet};

use sc_bit::aiger::JobSpec;
use sc_bit::{BModuleId, BitIr, Lit, NodeId, NodeKind};
use sc_check::comb_cut;
use sc_core::id::DpRegionId;

/// The group of a gate: its region tag, or `None`.
type Group = Option<u32>;

/// The jobs of module `m`, in splice order. See the module documentation.
///
/// With `region_cuts` the gates of each region tag are a job and the gates without a tag are
/// one more; without it all gates of the module are one job and the nodes a splice builds
/// carry no tag. A job with no output has no effect and is not listed. The input and output
/// literals of a job are the uncomplemented literals of their nodes, in node-ID order.
#[must_use]
pub fn jobs(ir: &BitIr, m: BModuleId, region_cuts: bool) -> Vec<JobSpec> {
    let gates: Vec<NodeId> = ir
        .nodes_of(m)
        .into_iter()
        .filter(|&n| matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor))
        .collect();
    let group = |n: NodeId| -> Group {
        if region_cuts {
            ir.node_dp_region(n).map(DpRegionId::raw)
        } else {
            None
        }
    };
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
    let mut out = Vec::new();
    for (j, groups) in order.iter().enumerate() {
        if outputs[j].is_empty() {
            continue;
        }
        let outs: Vec<NodeId> = outputs[j].iter().map(|&n| NodeId::new(n)).collect();
        let inputs = cone_inputs(ir, &outs, &job_of, j);
        let region = match groups.as_slice() {
            [Some(r)] => Some(DpRegionId::new(*r)),
            _ => None,
        };
        out.push(JobSpec {
            module: m,
            region,
            inputs: inputs.into_iter().map(|n| Lit::new(n, false)).collect(),
            outputs: outs.into_iter().map(|n| Lit::new(n, false)).collect(),
        });
    }
    out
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
