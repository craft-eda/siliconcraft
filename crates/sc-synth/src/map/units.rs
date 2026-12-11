//! Check units: the outputs of one module comparison grouped by the cost of their cones.
//!
//! [`plan`] splits the paired outputs
//! of a module into units that are checked one after the other on their own solver, in
//! parallel, and whose reports are put back in output order ([`merge`]).
//!
//! - Two outputs whose cones share a gate (on either side) are one group; a group is never
//!   split while it fits the target, so shared logic is proved once.
//! - Groups are packed in order of their first output until the target `unit_cost` (gates of
//!   the cones of both sides) is reached. A group above the target is split by output, in
//!   output order, only when the estimated cost of the units is below that of the group as
//!   one unit (`split_group`); the shared part is then repeated in the units that read
//!   it, and that repeated share is a metric ([`Plan::duplicated`]). A group whose outputs
//!   share most of their logic stays one unit.
//! - A module whose cones fit the target is one unit holding every output, so its check is
//!   exactly the check of the whole module.
//!
//! The split is sound: every output is decided by its own exact proof, whichever unit holds
//! it, and a unit only loses the merges that another unit found. An output is in exactly one
//! unit ([`merge`] refuses anything else).

use sc_api::diag::Diagnostic;
use sc_bit::{BModuleId, BitIr, Lit, NodeKind, name_key};
use sc_check::{
    CheckOpts, CheckReport, LocalIndex, OutStatus, Pair, PairIndex, Pairs, check_comb,
    check_comb_outputs, comb_cut, pair,
};
use sc_kernel::{Job, try_map_costed};
use sc_sat::BatSolver;

/// The default target of a unit, in gates of the cones of both sides.
pub const UNIT_COST: u64 = 50_000;

/// The units of one module comparison.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    /// The output indices (into the paired outputs) of each unit, ascending, units in the
    /// order of their first output.
    pub units: Vec<Vec<usize>>,
    /// The gates of the cones of both sides, each counted once.
    pub gates: u64,
    /// The gates the units cone-count in total less `gates`: what a split duplicates.
    pub duplicated: u64,
    /// The cone size (both sides) of the largest unit.
    pub largest: u64,
    /// The cone size (both sides) of each unit; the weights of [`Plan::share`].
    pub sizes: Vec<u64>,
}

impl Plan {
    /// The part of the escalation allowance `allowance` of the module that unit `u` may
    /// spend: its cone size over the sum of all units, rounded down, so the units together
    /// never spend more than the module's allowance, whatever the order they run in. A plan
    /// of one unit gives it the whole allowance.
    #[must_use]
    pub fn share(&self, u: usize, allowance: u64) -> u64 {
        if self.units.len() <= 1 {
            return allowance;
        }
        let w = |s: u64| u128::from(s.max(1));
        let sum: u128 = self.sizes.iter().map(|&s| w(s)).sum();
        let mine = self.sizes.get(u).map_or(0, |&s| w(s));
        u64::try_from(u128::from(allowance) * mine / sum).unwrap_or(0)
    }
}

fn find(parent: &mut [u32], mut x: u32) -> u32 {
    while parent[x as usize] != x {
        let p = parent[parent[x as usize] as usize];
        parent[x as usize] = p;
        x = p;
    }
    x
}

fn is_gate(ir: &BitIr, n: sc_bit::NodeId) -> bool {
    matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor)
}

/// Marks the gates of the cone of `root` that no earlier output owns with `o`; a gate that
/// another output owns joins the two outputs. Returns the gates newly owned.
fn claim(
    ir: &BitIr,
    ix: &LocalIndex,
    owner: &mut [u32],
    parent: &mut [u32],
    o: u32,
    root: Lit,
) -> u64 {
    let mut cost = 0;
    let mut stack = vec![root.node()];
    while let Some(n) = stack.pop() {
        if !is_gate(ir, n) {
            continue;
        }
        let Some(k) = ix.get(n) else { continue };
        if owner[k] == u32::MAX {
            owner[k] = o;
            cost += 1;
            let [a, b] = ir.fanins(n);
            stack.push(a.node());
            stack.push(b.node());
        } else if owner[k] != o {
            let (x, y) = (find(parent, o), find(parent, owner[k]));
            if x != y {
                // The smaller output index stays the root, so groups are found in order.
                parent[x.max(y) as usize] = x.min(y);
            }
        }
    }
    cost
}

/// Marks by local number that are cleared by taking the next epoch, so a cone count costs its
/// cone and not the module.
struct Marks {
    stamp: Vec<u32>,
    epoch: u32,
}

impl Marks {
    fn new(len: usize) -> Marks {
        Marks {
            stamp: vec![0; len],
            epoch: 0,
        }
    }
}

/// The gates of the cone of `roots` on one side (each counted once), using a new epoch of
/// `marks`.
fn cone(ir: &BitIr, ix: &LocalIndex, marks: &mut Marks, roots: impl Iterator<Item = Lit>) -> u64 {
    marks.epoch += 1;
    extend(ir, ix, marks, roots)
}

/// The gates of the cone of `roots` that the current epoch of `marks` has not reached yet,
/// now marked: the cone of a set of outputs is the sum of what each adds.
fn extend(ir: &BitIr, ix: &LocalIndex, marks: &mut Marks, roots: impl Iterator<Item = Lit>) -> u64 {
    let epoch = marks.epoch;
    let mut cost = 0;
    let mut stack: Vec<_> = roots.map(Lit::node).collect();
    while let Some(n) = stack.pop() {
        if !is_gate(ir, n) {
            continue;
        }
        let Some(k) = ix.get(n) else { continue };
        if marks.stamp[k] != epoch {
            marks.stamp[k] = epoch;
            cost += 1;
            let [a, b] = ir.fanins(n);
            stack.push(a.node());
            stack.push(b.node());
        }
    }
    cost
}

/// The cone size of the outputs `outs`, both sides.
fn unit_gates(
    (gold, gx, mg): (&BitIr, &LocalIndex, &mut Marks),
    (imp, ix, mi): (&BitIr, &LocalIndex, &mut Marks),
    pairs: &[Pair],
    outs: &[usize],
) -> u64 {
    cone(gold, gx, mg, outs.iter().map(|&o| pairs[o].a.1))
        + cone(imp, ix, mi, outs.iter().map(|&o| pairs[o].b.1))
}

/// The estimated cost of checking a unit of `s` gates of cones, in units of `u^2` gates, with
/// `u` the target: linear up to the target and growing with the square of the size above it.
///
/// Measured on `cvfpu.full` and `snitch_cluster.minimal` (the design page): the time per gate of
/// a unit above the target is about 2.2 times that of a unit of 30000 to 50000 gates in both
/// designs, and the time per gate rises with the size of the unit. A unit of `s` gates above
/// the target costs `s` gates at `(s / u)^2` times the base cost per gate here, which gives
/// 1.96 for the 70000 gates of the measured groups against the target of 50000.
fn estimate(s: u64, u: u64) -> u128 {
    let m = u128::from(s.max(u));
    u128::from(s) * m * m
}

/// The units of a group whose cones are above the target `unit_cost`, or `None` when the
/// group stays one unit. The outputs are packed in output order into chunks of the claimed
/// gates (`cost`) up to the target. The cones of the outputs of a group share logic, so the
/// cones of a chunk can add up to much more than the group: a chunk is a unit with its own
/// cones, and the shared logic is proved again in each. The group is split only when the
/// estimated cost of the chunks (`estimate`, by the cone size of each) is below that of
/// the group as one unit: the split must save more through smaller units than it adds by
/// repeating shared logic. Outputs that share most of their logic stay together.
fn split_group(
    group: &[usize],
    cost: &[u64],
    (outputs, unit_cost): (&[Pair], u64),
    (gold, gx, mg): (&BitIr, &LocalIndex, &mut Marks),
    (imp, ix, mi): (&BitIr, &LocalIndex, &mut Marks),
) -> Option<Vec<Vec<usize>>> {
    let mut chunks: Vec<Vec<usize>> = Vec::new();
    let mut chunk: Vec<usize> = Vec::new();
    let mut chunk_cost = 0u64;
    for &o in group {
        if !chunk.is_empty() && chunk_cost + cost[o] > unit_cost {
            chunks.push(std::mem::take(&mut chunk));
            chunk_cost = 0;
        }
        chunk_cost += cost[o];
        chunk.push(o);
    }
    if !chunk.is_empty() {
        chunks.push(chunk);
    }
    if chunks.len() < 2 {
        return None;
    }
    let whole: u64 = group.iter().map(|&o| cost[o]).sum();
    let split: u128 = chunks
        .iter()
        .map(|c| {
            estimate(
                unit_gates((gold, gx, &mut *mg), (imp, ix, &mut *mi), outputs, c),
                unit_cost,
            )
        })
        .sum();
    (split < estimate(whole, unit_cost)).then_some(chunks)
}

/// Plans the units of the output pairs `outputs` of module `gm` of `gold` against `im` of
/// `imp`, with the target `unit_cost`; a target of 1 puts every output with gates into a unit of its
/// own unless its group fits (tests use it).
#[must_use]
#[allow(
    clippy::too_many_lines,
    reason = "one pass: claim the cones, group, pack, size the units"
)]
pub fn plan(
    (gold, gm): (&BitIr, BModuleId),
    (imp, im): (&BitIr, BModuleId),
    outputs: &[Pair],
    unit_cost: u64,
) -> Plan {
    let n = outputs.len();
    if n == 0 {
        // One empty unit: the check of a module with no output pair still validates its cut
        // and structure.
        return Plan {
            units: vec![Vec::new()],
            gates: 0,
            duplicated: 0,
            largest: 0,
            sizes: vec![0],
        };
    }
    let (gx, ix) = (LocalIndex::new(gold, gm), LocalIndex::new(imp, im));
    let (mut mg, mut mi) = (Marks::new(gx.len()), Marks::new(ix.len()));
    let mut owner_g = vec![u32::MAX; gx.len()];
    let mut owner_i = vec![u32::MAX; ix.len()];
    let mut parent: Vec<u32> = (0..u32::try_from(n).unwrap_or(u32::MAX)).collect();
    let mut cost = vec![0u64; n];
    for (o, p) in outputs.iter().enumerate() {
        let o32 = u32::try_from(o).unwrap_or(u32::MAX);
        cost[o] = claim(gold, &gx, &mut owner_g, &mut parent, o32, p.a.1)
            + claim(imp, &ix, &mut owner_i, &mut parent, o32, p.b.1);
    }
    let total: u64 = cost.iter().sum();
    if total <= unit_cost {
        return Plan {
            units: vec![(0..n).collect()],
            gates: total,
            duplicated: 0,
            largest: total,
            sizes: vec![total],
        };
    }
    // The groups, in the order of their first output.
    let mut groups: Vec<Vec<usize>> = Vec::new();
    let mut slot = vec![usize::MAX; n];
    for o in 0..n {
        let r = find(&mut parent, u32::try_from(o).unwrap_or(0)) as usize;
        if slot[r] == usize::MAX {
            slot[r] = groups.len();
            groups.push(Vec::new());
        }
        groups[slot[r]].push(o);
    }
    let group_cost = |g: &[usize]| g.iter().map(|&o| cost[o]).sum::<u64>();
    let mut units: Vec<Vec<usize>> = Vec::new();
    let mut open: Vec<usize> = Vec::new();
    let mut open_cost = 0u64;
    for g in groups {
        let c = group_cost(&g);
        if c > unit_cost {
            // Too big for one unit: split by output, in output order.
            if !open.is_empty() {
                units.push(std::mem::take(&mut open));
                open_cost = 0;
            }
            match split_group(
                &g,
                &cost,
                (outputs, unit_cost),
                (gold, &gx, &mut mg),
                (imp, &ix, &mut mi),
            ) {
                Some(chunks) => units.extend(chunks),
                None => units.push(g),
            }
        } else {
            if !open.is_empty() && open_cost + c > unit_cost {
                units.push(std::mem::take(&mut open));
                open_cost = 0;
            }
            open_cost += c;
            open.extend(g);
        }
    }
    if !open.is_empty() {
        units.push(open);
    }
    for u in &mut units {
        u.sort_unstable();
    }
    units.sort_by_key(|u| u[0]);
    let sizes: Vec<u64> = units
        .iter()
        .map(|u| unit_gates((gold, &gx, &mut mg), (imp, &ix, &mut mi), outputs, u))
        .collect();
    let sum: u64 = sizes.iter().sum();
    Plan {
        largest: sizes.iter().copied().max().unwrap_or(0),
        duplicated: sum.saturating_sub(total),
        gates: total,
        sizes,
        units,
    }
}

/// The report of no check: no outputs, nothing merged.
fn zero_report() -> CheckReport {
    CheckReport {
        outputs: Vec::new(),
        exhausted: false,
        merged: 0,
        asked: 0,
        stopped: false,
        hashed: 0,
        rounds: 0,
    }
}

/// Puts the reports of the units of `plan` back in the order of the paired outputs `pairs`.
/// The flags of the reports are combined; the counts are summed.
///
/// # Errors
/// A text when `plan` is not a partition of the outputs, or a report does not hold the outputs
/// of its unit, each with the cut point of its pair; the caller turns it into a failure, never
/// a pass.
pub fn merge(
    plan: &Plan,
    pairs: &[Pair],
    reports: Vec<CheckReport>,
) -> Result<CheckReport, String> {
    if plan.units.len() != reports.len() {
        return Err("units and reports differ in number".to_owned());
    }
    let mut slots: Vec<Option<(sc_check::CutPoint, OutStatus)>> = vec![None; pairs.len()];
    let mut sum = zero_report();
    for (unit, rep) in plan.units.iter().zip(reports) {
        if unit.len() != rep.outputs.len() {
            return Err("a report does not hold the outputs of its unit".to_owned());
        }
        sum.exhausted |= rep.exhausted;
        sum.stopped |= rep.stopped;
        sum.merged = sum.merged.saturating_add(rep.merged);
        sum.asked = sum.asked.saturating_add(rep.asked);
        sum.hashed = sum.hashed.saturating_add(rep.hashed);
        sum.rounds = sum.rounds.max(rep.rounds);
        for (&o, r) in unit.iter().zip(rep.outputs) {
            if pairs.get(o).is_some_and(|p| p.a.0 != r.0) {
                return Err("a report row is for another cut point than its output".to_owned());
            }
            match slots.get_mut(o) {
                Some(s @ None) => *s = Some(r),
                _ => return Err("an output is in two units or in none".to_owned()),
            }
        }
    }
    for s in slots {
        sum.outputs
            .push(s.ok_or_else(|| "an output is in no unit".to_owned())?);
    }
    Ok(sum)
}

/// One module comparison prepared for parallel unit execution.
pub struct PlannedCheck<'a> {
    /// The first (reference/gold) circuit and module.
    pub gold: (&'a BitIr, BModuleId),
    /// The second (implementation) circuit and module.
    pub imp: (&'a BitIr, BModuleId),
    /// The paired cut points.
    pub pairs: Pairs,
    /// The partition of `pairs.outputs` into cone-bounded check units.
    pub plan: Plan,
    /// Input-pair index built only when split into multiple units.
    pub index: Option<PairIndex>,
}

/// Pairs the combinational cuts of `gold` and `imp` by `sc_bit::name_key` and partitions
/// their outputs into check units targeting `unit_cost` gates (one unit when there is at most one
/// output or `job` carries a work budget).
///
/// # Errors
/// `CHK0101` when a cut point lacks a partner, or cut/pair diagnostics.
pub fn prepare_check<'a>(
    gold: (&'a BitIr, BModuleId),
    imp: (&'a BitIr, BModuleId),
    unit_cost: u64,
    job: &Job,
) -> Result<PlannedCheck<'a>, Diagnostic> {
    let pairs = pair(
        &comb_cut(gold.0, gold.1),
        &comb_cut(imp.0, imp.1),
        &name_key(gold.0, gold.1),
        &name_key(imp.0, imp.1),
    )?;
    let n = pairs.outputs.len();
    let (plan, index) = if n <= 1 || job.remaining().is_some() {
        let one = (0..n).collect();
        (
            Plan {
                units: vec![one],
                gates: 1,
                duplicated: 0,
                largest: 1,
                sizes: vec![1],
            },
            None,
        )
    } else {
        let pl = plan(gold, imp, &pairs.outputs, unit_cost);
        let ix = (pl.units.len() > 1).then(|| PairIndex::new(&pairs));
        (pl, ix)
    };
    Ok(PlannedCheck {
        gold,
        imp,
        pairs,
        plan,
        index,
    })
}

/// Runs all units of `checks` in a single cost-ordered parallel pass (or sequentially per module
/// when `job` has a remaining work budget) and merges each module's unit reports in output order.
///
/// # Errors
/// Check diagnostics (`CHK0102`..`CHK0106`, `KRN0002`, `KRN0003`) or `SYN0535` on an invalid
/// unit partition.
pub fn run_planned_checks(
    checks: &[PlannedCheck<'_>],
    opts: &CheckOpts,
    job: &Job,
) -> Result<Vec<CheckReport>, Diagnostic> {
    if job.remaining().is_some() {
        return checks
            .iter()
            .map(|c| check_comb(c.gold, c.imp, &c.pairs, opts, &mut BatSolver::new(), job))
            .collect();
    }
    let flat: Vec<(usize, usize)> = checks
        .iter()
        .enumerate()
        .flat_map(|(m, c)| (0..c.plan.units.len()).map(move |u| (m, u)))
        .collect();
    let done = try_map_costed(
        &flat,
        |&(m, u)| checks[m].plan.sizes[u].max(1),
        |_, &(m, u)| {
            let c = &checks[m];
            let child = job.child(None);
            let rep = if let Some(index) = &c.index {
                let unit_opts = CheckOpts {
                    escalation: c.plan.share(u, opts.escalation),
                    ..*opts
                };
                check_comb_outputs(
                    c.gold,
                    c.imp,
                    (&c.pairs, index, &c.plan.units[u]),
                    (&unit_opts, &[]),
                    &mut BatSolver::new(),
                    &child,
                )?
            } else {
                check_comb(c.gold, c.imp, &c.pairs, opts, &mut BatSolver::new(), &child)?
            };
            Ok((rep, child.progress().done))
        },
    )?;
    let mut by_check: Vec<Vec<CheckReport>> = checks.iter().map(|_| Vec::new()).collect();
    for (&(m, _), (rep, work)) in flat.iter().zip(done) {
        job.charge(work)?;
        by_check[m].push(rep);
    }
    checks
        .iter()
        .zip(by_check)
        .map(|(c, reps)| {
            if c.index.is_some() {
                merge(&c.plan, &c.pairs.outputs, reps)
                    .map_err(|e| Diagnostic::new(crate::codes::SYN0535, e))
            } else {
                Ok(reps.into_iter().next().unwrap_or_else(zero_report))
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests")]

    use sc_bit::{BModuleId, BitIr, CutPoint, SeqId};
    use sc_check::SeqPin;

    use super::*;

    fn point(i: u32) -> CutPoint {
        CutPoint::Seq {
            seq: SeqId::new(i),
            pin: SeqPin::D,
        }
    }

    /// `n` output pairs, output `i` at the point `first + i`.
    fn pairs(n: usize, first: u32) -> Vec<Pair> {
        (0..n)
            .map(|i| {
                let p = (point(first + u32::try_from(i).unwrap()), Lit::from_raw(0));
                Pair {
                    key: format!("k{i}"),
                    a: p,
                    b: p,
                }
            })
            .collect()
    }

    fn report(n: usize, first: u32, status: &OutStatus) -> CheckReport {
        CheckReport {
            outputs: (0..n)
                .map(|i| (point(first + u32::try_from(i).unwrap()), status.clone()))
                .collect(),
            exhausted: false,
            merged: 1,
            asked: 1,
            stopped: false,
            hashed: 0,
            rounds: 1,
        }
    }

    fn plan_of(units: Vec<Vec<usize>>) -> Plan {
        Plan {
            units,
            gates: 0,
            duplicated: 0,
            largest: 0,
            sizes: Vec::new(),
        }
    }

    #[test]
    fn reports_go_back_in_output_order() {
        // Output 0, 1, 2 are at points 0, 1, 2; unit 0 holds 0 and 2, unit 1 holds 1.
        let plan = plan_of(vec![vec![0, 2], vec![1]]);
        let mut a = report(2, 0, &OutStatus::Equal);
        a.outputs[1].0 = point(2);
        let b = report(1, 1, &OutStatus::Undecided);
        let m = merge(&plan, &pairs(3, 0), vec![a, b]).unwrap();
        let kinds: Vec<_> = m.outputs.iter().map(|o| o.1.clone()).collect();
        assert_eq!(
            kinds,
            [OutStatus::Equal, OutStatus::Undecided, OutStatus::Equal]
        );
        assert_eq!(m.merged, 2);
    }

    #[test]
    fn a_report_row_for_another_cut_point_is_refused() {
        let plan = plan_of(vec![vec![0], vec![1]]);
        // The rows are swapped: the first unit's row names output 1.
        let r = vec![
            report(1, 1, &OutStatus::Equal),
            report(1, 0, &OutStatus::Equal),
        ];
        let e = merge(&plan, &pairs(2, 0), r).unwrap_err();
        assert!(e.contains("another cut point"), "{e}");
    }

    #[test]
    fn the_shares_of_the_units_never_exceed_the_allowance_of_the_module() {
        let mut plan = plan_of(vec![vec![0], vec![1], vec![2]]);
        plan.sizes = vec![300, 100, 0];
        for allowance in [0u64, 1, 7, 1000, 4_194_304, u64::MAX] {
            let shares: Vec<u64> = (0..3).map(|u| plan.share(u, allowance)).collect();
            let total: u128 = shares.iter().map(|&s| u128::from(s)).sum();
            assert!(total <= u128::from(allowance), "{allowance} {shares:?}");
        }
        // Proportional to the cone size (an empty cone weighs 1).
        assert_eq!(plan.share(0, 401), 300);
        assert_eq!(plan.share(1, 401), 100);
        assert_eq!(plan.share(2, 401), 1);
        // One unit has the whole allowance.
        let one = plan_of(vec![vec![0, 1]]);
        assert_eq!(one.share(0, 4_194_304), 4_194_304);
    }

    #[test]
    fn an_output_in_two_units_or_in_none_is_refused() {
        let twice = plan_of(vec![vec![0], vec![0]]);
        let r = || {
            vec![
                report(1, 0, &OutStatus::Equal),
                report(1, 0, &OutStatus::Equal),
            ]
        };
        assert!(
            merge(&twice, &pairs(2, 0), r())
                .unwrap_err()
                .contains("two units")
        );
        let none = plan_of(vec![vec![0], vec![2]]);
        let r3 = vec![
            report(1, 0, &OutStatus::Equal),
            report(1, 2, &OutStatus::Equal),
        ];
        assert!(
            merge(&none, &pairs(3, 0), r3)
                .unwrap_err()
                .contains("no unit")
        );
        // A report that lacks an output of its unit.
        let short = plan_of(vec![vec![0, 1]]);
        let e = merge(&short, &pairs(2, 0), vec![report(1, 0, &OutStatus::Equal)]).unwrap_err();
        assert!(e.contains("does not hold the outputs"), "{e}");
    }

    /// `blocks` outputs, output `j` reading a chain of `len` gates over inputs of its own, and
    /// every output also reads `shared`: a chain of `shared_len` gates over inputs of its own.
    /// The gold and the implementation are the same module.
    fn blocks(blocks: usize, len: usize, shared_len: usize) -> (BitIr, BModuleId, Vec<Pair>) {
        let mut ir = BitIr::new();
        let m = ir.add_module("m");
        let chain = |ir: &mut BitIr, name: &str, n: usize| {
            let mut g = ir.add_input(m, name, 0).unwrap();
            for k in 1..=n {
                let x = ir.add_input(m, name, u32::try_from(k).unwrap()).unwrap();
                g = ir.and(m, g, x, None).unwrap();
            }
            g
        };
        let shared = chain(&mut ir, "s", shared_len);
        let mut outs = Vec::new();
        for j in 0..blocks {
            let b = chain(&mut ir, &format!("b{j}"), len);
            let o = ir.and(m, b, shared, None).unwrap();
            let p = (point(u32::try_from(j).unwrap()), o);
            outs.push(Pair {
                key: format!("o{j}"),
                a: p,
                b: p,
            });
        }
        (ir, m, outs)
    }

    #[test]
    fn a_group_with_little_shared_logic_is_split() {
        // Four blocks of 40 gates joined by one gate: each unit is its block plus a few.
        let (ir, m, outs) = blocks(4, 40, 1);
        let p = plan((&ir, m), (&ir, m), &outs, 100);
        assert_eq!(p.units, vec![vec![0], vec![1], vec![2], vec![3]], "{p:?}");
        assert!(p.duplicated < p.gates / 4, "{p:?}");
    }

    #[test]
    fn a_group_that_shares_most_of_its_logic_stays_one_unit() {
        // The same four outputs over a shared chain of 1000 gates: each unit would repeat it.
        let (ir, m, outs) = blocks(4, 40, 1000);
        let p = plan((&ir, m), (&ir, m), &outs, 100);
        assert_eq!(p.units, vec![vec![0, 1, 2, 3]], "{p:?}");
        assert_eq!(p.duplicated, 0);
    }

    #[test]
    fn the_estimate_is_linear_to_the_target_and_grows_above_it() {
        assert_eq!(estimate(10, 50), 10 * 50 * 50);
        assert_eq!(estimate(50, 50), 50 * 50 * 50);
        // Two units of the target cost less than the group of twice the target.
        assert!(2 * estimate(50, 50) < estimate(100, 50));
    }

    #[test]
    fn no_output_is_one_empty_unit_with_the_zero_report() {
        let ir = BitIr::new();
        let p = plan((&ir, BModuleId::new(0)), (&ir, BModuleId::new(0)), &[], 10);
        assert_eq!(p.units, vec![Vec::<usize>::new()]);
        let m = merge(&p, &[], vec![zero_report()]).unwrap();
        assert_eq!(m, zero_report());
    }
}
