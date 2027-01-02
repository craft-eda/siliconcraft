//! The counter trees of the `Sum` regions of the Bit IR rebuilt from the arrival times of their
//! bits: the Bit IR half of the pass `tree_arrival` (the stage `datapath`, before the choice of
//! the adder architecture; the pass itself, with its trial map, is in `sc-opt`).
//!
//! [`sum_sites`] reads every region of kind `Sum` whose boundary is intact (the rule of
//! [`crate::datapath`]: every gate of the region and of the final adder inside it reads gates of
//! those two regions, operand role nodes or constants, and the logic outside reads only the sum
//! role nodes), whose record holds its addends and whose operand roles are whole, into a
//! [`SumSite`]; every other region is left as lowered with its reason ([`TreeSkip`]).
//!
//! The matrix of a site is placed again by the one function the lowering places the rows with
//! (`lower::place_rows`), from the record of the region (sign, kind, widths, shift, extension,
//! product form) and the role literals it holds now, so the literals are those that logic
//! optimisation left. [`plan_trees`] plans the counter tree of every site from the arrival times
//! of its matrix bits ([`crate::tdm`]: the three-greedy form of the Three Dimensional Method):
//! an operand bit arrives when the trial map says, a partial product at the later of its two
//! factor bits plus the arc of an AND, a constant at 0. [`rebuild_trees`] builds the planned
//! trees and closes each with the adder of the table as the lowering does (the old final adder
//! region keeps its tag and gets the roles of the new one), checks each rebuilt region against
//! the one it replaces as [`crate::datapath::rebuild`] checks an adder, and replaces all of them
//! with one use index, one batched replacement and one removal.
//!
//! Cost: the sites are one pass over the rows of the modules that have `Sum` regions and one
//! `BitIr::reads_of` over their gates (as `adder_sites_with`); the boundary checks and the plans
//! run in parallel by region, each sized by its region (the matrix, the heap of a column). The
//! serial parts are the builds into the shared Bit IR (edit-sized: the new gates of the rebuilt
//! regions, one region after the other in region order) and the three batched edits. The check
//! is parallel by region with memory bounded by the threads times the largest cone copy.

use std::collections::BTreeMap;

use craft_api::diag::Diagnostic;
use craft_bit::{BModuleId, BitIr, Lit, NodeId, NodeKind};
use craft_core::id::DpRegionId;
use craft_db::{Addend, ArithKind, DpRegionTable, Ext, Role};
use craft_kernel::Job;
use sc_check::{CheckOpts, ConeSim, keyed};

use crate::Fs;
use crate::adders::BitSink;
use crate::codes::{SYN1415, SYN1416};
use crate::datapath::{
    Cut, NodeSet, Settled, Skip, boundary, check_with_operands, replace_indexed, scratch_of,
};
use crate::lower::{Matrix, RowFaults, Rows, place_rows, table_adder};
use crate::prefix::GateSink;
use crate::tdm::{self, CounterModel, CounterOut, Plan, TdmFault};
use crate::tree_record::TreePlan;

/// One `Sum` region with an intact boundary and a record that rebuilds its rows.
#[derive(Clone, Debug)]
pub struct SumSite {
    /// The module of the region.
    pub module: BModuleId,
    /// The `Sum` region.
    pub region: DpRegionId,
    /// The final adder, the `Add` region inside it.
    pub adder: DpRegionId,
    /// The number of columns (the width of the record).
    pub width: usize,
    /// The addends of the record, in the order of the sum.
    pub addends: Vec<Addend>,
    /// The literals of the operand, or of the factor `a`, of each addend (role `FuseA`).
    pub a: Vec<Vec<Lit>>,
    /// The literals of the factor `b` of each product (role `FuseB`); empty for a plain addend.
    pub b: Vec<Vec<Lit>>,
    /// The sum bit of each output role of the region, in the order of `outs`.
    pub want: Vec<u32>,
    /// The output role literals.
    pub outs: Vec<Lit>,
    /// The gates of the region and of its final adder, ascending.
    pub gates: Vec<NodeId>,
}

impl SumSite {
    /// The operand role literals that are signals, each node once, in role order: the leaves
    /// whose arrival times the plan reads.
    #[must_use]
    pub fn operands(&self) -> Vec<Lit> {
        let mut seen: NodeSet = NodeSet::default();
        self.a
            .iter()
            .chain(&self.b)
            .flatten()
            .copied()
            .filter(|l| l.node().raw() != 0 && seen.insert(l.node().raw()))
            .collect()
    }

    /// The rows of addend `k`, as the lowering placed them.
    fn rows<'a>(&'a self, k: usize, consts: &'a [Vec<bool>]) -> Rows<'a> {
        let d = &self.addends[k];
        if !d.product {
            return Rows::Plain {
                lits: &self.a[k],
                sign: d.ext == Ext::Sign,
            };
        }
        if d.constant {
            return Rows::Constant {
                x: &self.a[k],
                c: &consts[k],
            };
        }
        let signed = (d.signed_a && d.signed_b).then_some((self.a[k].len(), self.b[k].len()));
        Rows::Product {
            a: &self.a[k],
            b: &self.b[k],
            signed,
        }
    }

    /// The bits of the constant factor of each addend (empty for the others).
    fn constants(&self) -> Vec<Vec<bool>> {
        self.addends
            .iter()
            .zip(&self.b)
            .map(|(d, b)| {
                if d.product && d.constant {
                    b.iter().map(|l| *l == Lit::TRUE).collect()
                } else {
                    Vec::new()
                }
            })
            .collect()
    }

    /// The matrix of the site, with `and` making each partial product: with `structural` the
    /// placement of a plan ([`Matrix::structural`], whose heights are those of the record and
    /// never of the values of the role literals), else the placement of the lowering, which folds
    /// the constants.
    fn matrix<E>(
        &self,
        structural: bool,
        and: &mut dyn FnMut(Lit, Lit) -> Result<Lit, E>,
    ) -> Result<Matrix, E> {
        let consts = self.constants();
        let mut mat = if structural {
            Matrix::structural(self.width)
        } else {
            Matrix::new(self.width)
        };
        for (k, d) in self.addends.iter().enumerate() {
            let rows = self.rows(k, &consts);
            place_rows(
                &mut mat,
                &rows,
                (d.neg, d.shift as usize),
                RowFaults::default(),
                and,
            )?;
        }
        Ok(mat)
    }
}

/// Why a `Sum` region is left as lowered.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum TreeSkip {
    /// The region has no record of its addends.
    NoRecord,
    /// The region has no one final adder (`Add` region) inside it.
    NoAdder,
    /// The operand roles do not hold every bit the record names, or a constant factor has a
    /// bit that is no constant.
    Roles,
    /// The boundary is not intact (the reasons of [`crate::datapath`]).
    Boundary(Skip),
    /// A sum bit that is no gate of the region (an operand or a constant) would be another
    /// signal after the rebuild.
    OutputMoved,
}

impl TreeSkip {
    /// The name of the reason, as the metrics spell it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            TreeSkip::NoRecord => "no_record",
            TreeSkip::NoAdder => "no_adder",
            TreeSkip::Roles => "roles",
            TreeSkip::Boundary(s) => s.name(),
            TreeSkip::OutputMoved => "output_moved",
        }
    }
}

/// A `Sum` region left as lowered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TreeSkipped {
    /// The region.
    pub region: DpRegionId,
    /// The reason.
    pub why: TreeSkip,
    /// What the reader found.
    pub detail: String,
}

/// The roles of a `Sum` region read by addend.
struct SumRoles {
    a: Vec<Vec<Lit>>,
    b: Vec<Vec<Lit>>,
    outs: Vec<(u32, Lit)>,
}

/// The operand roles of `ports` read by the addends of `addends`: every bit the record names.
fn read_sum_roles(ports: &[(Role, Lit)], addends: &[Addend]) -> Result<SumRoles, String> {
    let mut a: BTreeMap<(u32, u32), Lit> = BTreeMap::new();
    let mut b: BTreeMap<(u32, u32), Lit> = BTreeMap::new();
    let mut outs: Vec<(u32, Lit)> = Vec::new();
    for &(role, l) in ports {
        match role {
            Role::FuseA(k, i) => {
                a.insert((k, i), l);
            }
            Role::FuseB(k, i) => {
                b.insert((k, i), l);
            }
            Role::Sum(i) => outs.push((i, l)),
            other => return Err(format!("the role {other:?} is no role of a sum")),
        }
    }
    let take = |m: &BTreeMap<(u32, u32), Lit>, k: u32, n: u32, what: &str| {
        (0..n)
            .map(|i| {
                m.get(&(k, i))
                    .copied()
                    .ok_or_else(|| format!("addend {k} has no role for bit {i} of {what}"))
            })
            .collect::<Result<Vec<Lit>, String>>()
    };
    let mut ra = Vec::with_capacity(addends.len());
    let mut rb = Vec::with_capacity(addends.len());
    for (k, d) in (0u32..).zip(addends) {
        ra.push(take(&a, k, d.width_a, "a")?);
        if d.product {
            let bits = take(&b, k, d.width_b, "b")?;
            if d.constant && bits.iter().any(|l| l.node().raw() != 0) {
                return Err(format!(
                    "the constant factor of addend {k} has a signal bit"
                ));
            }
            rb.push(bits);
        } else {
            rb.push(Vec::new());
        }
    }
    if outs.is_empty() {
        return Err("no sum role".to_owned());
    }
    Ok(SumRoles { a: ra, b: rb, outs })
}

/// The `Sum` regions of `ir` that the pass rebuilds, in (module, region) order, and the regions
/// left out with their reason, in region order. `regions` holds the records.
///
/// # Errors
/// A task of the parallel boundary check that fails (none does: it only reads).
pub fn sum_sites(
    ir: &BitIr,
    regions: &DpRegionTable,
) -> Result<(Vec<SumSite>, Vec<TreeSkipped>), Diagnostic> {
    let mut skipped: Vec<TreeSkipped> = Vec::new();
    let cand = candidates(ir, regions, &mut skipped);
    let mut gates = gates_of(ir, &cand);
    let all: Vec<NodeId> = gates.iter().flatten().copied().collect();
    let reads = ir.reads_of(&all);
    let mut starts = Vec::with_capacity(gates.len());
    let mut at = 0usize;
    for g in &gates {
        starts.push(at);
        at += g.len();
    }
    let items: Vec<usize> = (0..cand.len()).collect();
    let checked = craft_kernel::try_map(&items, |_, &k| {
        let (_, r, adder, roles) = &cand[k];
        let g = &gates[k];
        let rows = &reads[starts[k]..starts[k] + g.len()];
        Ok(site_check(ir, (*r, *adder), roles, g, rows))
    })?;
    let mut sites = Vec::new();
    for ((k, res), (m, r, adder, roles)) in checked.into_iter().enumerate().zip(cand) {
        match res {
            Ok((want, outs)) => {
                let rec = regions.record(r).map_or(0, |x| x.width) as usize;
                sites.push(SumSite {
                    module: m,
                    region: r,
                    adder,
                    width: rec,
                    addends: regions.addends(r).to_vec(),
                    a: roles.a,
                    b: roles.b,
                    want,
                    outs,
                    gates: std::mem::take(&mut gates[k]),
                });
            }
            Err((why, detail)) => skipped.push(TreeSkipped {
                region: r,
                why,
                detail,
            }),
        }
    }
    skipped.sort_by_key(|s| s.region);
    Ok((sites, skipped))
}

/// A sum region with its final adder and its roles: the module, the region, the adder region.
type Candidate = (BModuleId, DpRegionId, DpRegionId, SumRoles);

/// The sum regions with a record of their addends, one adder region inside and every operand
/// role, in region order; the others go to `skipped` with their reason.
fn candidates(
    ir: &BitIr,
    regions: &DpRegionTable,
    skipped: &mut Vec<TreeSkipped>,
) -> Vec<Candidate> {
    // The final adders by their parent region: one scan of the region table.
    let mut adders: BTreeMap<u32, Vec<DpRegionId>> = BTreeMap::new();
    for r in 0..regions.len() {
        let id = DpRegionId::new(r);
        if let Some(rec) = regions.record(id)
            && rec.kind == ArithKind::Add
            && let Some(p) = rec.parent
        {
            adders.entry(p.raw()).or_default().push(id);
        }
    }
    let mut cand: Vec<Candidate> = Vec::new();
    for (m, r, ports) in ir.arith_regions() {
        let Some(rec) = regions.record(r).filter(|x| x.kind == ArithKind::Sum) else {
            continue;
        };
        let skip = |why: TreeSkip, detail: String| TreeSkipped {
            region: r,
            why,
            detail,
        };
        let addends = regions.addends(r);
        if addends.is_empty() || rec.width == 0 {
            skipped.push(skip(TreeSkip::NoRecord, "no addends".to_owned()));
            continue;
        }
        let kids = adders.get(&r.raw()).map_or(&[][..], Vec::as_slice);
        let [adder] = kids else {
            skipped.push(skip(
                TreeSkip::NoAdder,
                format!("{} adder regions inside", kids.len()),
            ));
            continue;
        };
        match read_sum_roles(ports, addends) {
            Ok(roles) => cand.push((m, r, *adder, roles)),
            Err(detail) => skipped.push(skip(TreeSkip::Roles, detail)),
        }
    }
    cand
}

/// The gates of each candidate and of its adder, ascending: one pass over the rows of the modules.
fn gates_of(ir: &BitIr, cand: &[Candidate]) -> Vec<Vec<NodeId>> {
    let mut tag_of: BTreeMap<u32, usize> = BTreeMap::new();
    for (k, c) in cand.iter().enumerate() {
        tag_of.insert(c.1.raw(), k);
        tag_of.insert(c.2.raw(), k);
    }
    let mut gates: Vec<Vec<NodeId>> = vec![Vec::new(); cand.len()];
    let mut modules: Vec<BModuleId> = cand.iter().map(|c| c.0).collect();
    modules.dedup();
    for m in modules {
        for n in ir.nodes_of(m) {
            if !matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor) {
                continue;
            }
            if let Some(t) = ir.node_dp_region(n)
                && let Some(&k) = tag_of.get(&t.raw())
            {
                gates[k].push(n);
            }
        }
    }
    for g in &mut gates {
        g.sort_unstable();
    }
    gates
}

/// The output roles of one region and its boundary check, or why it is left as lowered.
fn site_check(
    ir: &BitIr,
    (r, adder): (DpRegionId, DpRegionId),
    roles: &SumRoles,
    gates: &[NodeId],
    rows: &[(Vec<NodeId>, u32)],
) -> Result<(Vec<u32>, Vec<Lit>), (TreeSkip, String)> {
    if gates.is_empty() {
        return Err((
            TreeSkip::Boundary(Skip::NoGates),
            "no live gate carries the tag".to_owned(),
        ));
    }
    let inside: NodeSet = gates.iter().map(|g| g.raw()).collect();
    let mut seen: NodeSet = NodeSet::default();
    for (_, l) in &roles.outs {
        if inside.contains(&l.node().raw()) && !seen.insert(l.node().raw()) {
            return Err((
                TreeSkip::Boundary(Skip::Outputs),
                "two output roles on one gate".to_owned(),
            ));
        }
    }
    let operands: NodeSet = roles
        .a
        .iter()
        .chain(&roles.b)
        .flatten()
        .map(|l| l.node().raw())
        .filter(|n| *n != 0)
        .collect();
    let outputs: NodeSet = roles.outs.iter().map(|(_, l)| l.node().raw()).collect();
    let tags = [r, adder];
    let cut = Cut {
        tags: &tags,
        inside: &inside,
        operands: &operands,
        outputs: &outputs,
    };
    boundary(ir, &cut, gates, rows, None).map_err(|(s, d)| (TreeSkip::Boundary(s), d))?;
    Ok(roles.outs.iter().copied().unzip())
}

/// The faults of the pass `tree_arrival`, for the tests (the names of `MUTATE:` lines).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "one flag for each fault of the tests"
)]
pub struct TreeFaults {
    /// The counters take their inputs by index, not by arrival (`TdmFault::ByIndex`).
    pub by_index: bool,
    /// The plan reads every arrival as 0.
    pub ignore_arrivals: bool,
    /// The sum and the carry of every counter are swapped.
    pub swap_sum_carry: bool,
    /// The first counter of each tree is left out: its sum is its first input, its carry 0.
    pub drop_counter: bool,
    /// The check of the rebuilt regions is not made.
    pub skip_check: bool,
    /// Every plan is taken, whether or not it is earlier than the Dadda tree.
    pub no_judgement: bool,
    /// The roles of the final adder are not set again.
    pub stale_roles: bool,
    /// The plan is made and built on the placement of the lowering, which folds the constant
    /// role literals, not on the structural one: a reader whose literals are not constant
    /// there does not fit the plan (the regression of the record, for the tests of the golden
    /// side; no hook of the pass).
    pub folded_matrix: bool,
}

/// The delays the plan reads, in fs: the counters and the AND of a partial product.
#[derive(Copy, Clone, Debug)]
pub struct TreeModel {
    /// The counters.
    pub counters: CounterModel,
    /// The AND of a partial product, from either input.
    pub and: u64,
}

/// The plan of the counter tree of every site, from the arrival of its operand nodes
/// (`arrive[site]`, by node; a node with no time is at 0), in parallel by site, in site order.
///
/// # Errors
/// A task that fails (none does: the placement of a plan makes no gate).
pub fn plan_trees(
    ir: &BitIr,
    sites: &[SumSite],
    arrive: &[BTreeMap<u32, Fs>],
    model: &TreeModel,
    faults: TreeFaults,
) -> Result<Vec<Judged>, Diagnostic> {
    // The partial products of a plan are numbered above every node of the IR: they are keys of
    // the times only.
    let base = ir.node_count();
    craft_kernel::try_map(sites, |k, site| {
        let t0 = &arrive[k];
        let mut times: BTreeMap<u32, u64> = BTreeMap::new();
        let time = |times: &BTreeMap<u32, u64>, l: Lit| -> u64 {
            let n = l.node().raw();
            if n == 0 {
                return 0;
            }
            times
                .get(&n)
                .copied()
                .or_else(|| t0.get(&n).map(|t| u64::try_from(*t).unwrap_or(0)))
                .unwrap_or(0)
        };
        let mut next = base;
        // The times of the columns of the matrix of `structural` (a partial product at the later
        // of its factors plus the AND; a constant at 0).
        let mut columns = |structural: bool| -> Result<Vec<Vec<u64>>, Diagnostic> {
            let mat = site.matrix::<Diagnostic>(structural, &mut |x, y| {
                if let Some(l) = Lit::fold_and(x, y) {
                    return Ok(l);
                }
                let at = time(&times, x)
                    .max(time(&times, y))
                    .saturating_add(model.and);
                let l = Lit::new(NodeId::new(next), false);
                times.insert(next, at);
                next += 1;
                Ok(l)
            })?;
            Ok(mat
                .into_columns()
                .iter()
                .map(|c| c.iter().map(|l| time(&times, *l)).collect())
                .collect())
        };
        // The plan numbers the structural matrix (a constant role literal is a signal at 0, whose
        // counters the sink folds); the Dadda tree the region has is timed on the placement of
        // the lowering, the constants folded, as it was built. The constants cost the plan their
        // counters in the model and cost the Dadda tree nothing, so a plan that is taken is
        // earlier than the tree it replaces.
        let arrivals = columns(!faults.folded_matrix)?;
        let folded = columns(false)?;
        let heights: Vec<usize> = arrivals.iter().map(Vec::len).collect();
        let fault = if faults.by_index {
            TdmFault::ByIndex
        } else {
            TdmFault::None
        };
        let plan = if faults.ignore_arrivals {
            let zeros: Vec<Vec<u64>> = heights.iter().map(|h| vec![0; *h]).collect();
            tdm::plan(&zeros, &model.counters, fault)
        } else {
            tdm::plan(&arrivals, &model.counters, fault)
        };
        // The judgement: both trees timed in the same model on the same arrivals.
        let flat: Vec<u64> = arrivals.iter().flatten().copied().collect();
        let planned = tdm::rows_key(&tdm::row_times(&plan, &flat, &model.counters));
        let (dadda_rows, _) = crate::tree_row::dadda_rows(&folded, &model.counters)?;
        let dadda = tdm::rows_key(&dadda_rows);
        Ok(Judged {
            take: planned < dadda || faults.no_judgement,
            plan,
            heights,
            planned,
            dadda,
        })
    })
}

/// The plan of one site and its judgement.
#[derive(Clone, Debug)]
pub struct Judged {
    /// The plan of the tree from the arrival times.
    pub plan: Plan,
    /// The height of each column of the matrix it was made on.
    pub heights: Vec<usize>,
    /// When the rows of the planned tree are ready, in the counter model on the arrivals of the
    /// site: the latest row (fs), then the sum of the later row of each column
    /// ([`tdm::rows_key`]).
    pub planned: (u64, u64),
    /// The same for the Dadda tree the region has ([`crate::tree_row::dadda_rows`]).
    pub dadda: (u64, u64),
    /// Whether the plan is taken: its rows are ready strictly earlier than Dadda's by that
    /// order. A region whose plan is not taken keeps its tree (`kept_no_gain`).
    pub take: bool,
}

/// What [`rebuild_trees`] did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TreeRebuilt {
    /// The sites rebuilt, by index.
    pub rebuilt: Vec<usize>,
    /// The sites left as they were because a sum bit that is no gate of the region would move,
    /// by index.
    pub moved: Vec<usize>,
    /// The sites left as they were because their plan is not ready earlier than their Dadda
    /// tree ([`Judged::take`]), by index.
    pub kept_no_gain: Vec<usize>,
    /// The plans of the rebuilt sites, in the order of `rebuilt`, for the record of the design
    /// ([`crate::tree_record`]).
    pub plans: Vec<TreePlan>,
    /// The full adders and half adders of the rebuilt trees.
    pub full: u64,
    /// The half adders.
    pub half: u64,
    /// The gates the rebuilt regions hold.
    pub made: u64,
    /// The gates of the old regions that were removed.
    pub killed: u64,
    /// The regions the check compared.
    pub checked: u64,
    /// The outputs the check left open, as (index of the site, index of the output).
    pub open: Vec<(usize, usize)>,
}

impl TreeRebuilt {
    /// The warning of the outputs left open; `None` when there is none.
    #[must_use]
    pub fn open_warning(&self, sites: &[SumSite]) -> Option<Diagnostic> {
        let &(site, out) = self.open.first()?;
        Some(Diagnostic::new(
            SYN1416,
            format!(
                "{} outputs of rebuilt counter trees were not proved equal to those of the regions they replace (the solver did not decide within `sat.inproc_conflicts`), the first is output {out} of region {}",
                self.open.len(),
                sites[site].region.raw()
            ),
        ))
    }
}

/// One site built: the new output literals, the gates kept and the gates to remove.
struct Built {
    new: Vec<Lit>,
    keep: NodeSet,
    drop: Vec<NodeId>,
    roles: Vec<(Role, Lit)>,
}

/// Builds the tree of `plan` for `site` into `ir`, then the adder of the table.
fn build_site(
    ir: &mut BitIr,
    site: &SumSite,
    plan: &Plan,
    faults: TreeFaults,
) -> Result<Built, Diagnostic> {
    let (rows, tree_made) = {
        let mut s = BitSink::new(ir, site.module, Some(site.region));
        let mat = site.matrix(!faults.folded_matrix, &mut |x, y| s.and(x, y))?;
        let flat: Vec<Lit> = mat.into_columns().into_iter().flatten().collect();
        let mut calls = 0usize;
        let lits = tdm::apply(plan, &flat, |half, ins, out| {
            let first = calls < 2;
            calls += 1;
            if faults.drop_counter && first {
                return Ok(match out {
                    CounterOut::Sum => ins[0],
                    CounterOut::Carry => Lit::FALSE,
                });
            }
            let out = match (faults.swap_sum_carry, out) {
                (true, CounterOut::Sum) => CounterOut::Carry,
                (true, CounterOut::Carry) => CounterOut::Sum,
                (false, o) => o,
            };
            tdm::gate_counter(&mut s, half, ins, out)
        })
        .map_err(|e| match e {
            tdm::ApplyError::Make(d) => d,
            other => Diagnostic::new(
                SYN1415,
                format!(
                    "the counter tree of region {} cannot be built from its plan: {other:?}",
                    site.region.raw()
                ),
            ),
        })?;
        let row = |k: usize| -> Vec<Lit> {
            plan.cols
                .iter()
                .map(|c| c.get(k).map_or(Lit::FALSE, |s| lits[*s as usize]))
                .collect()
        };
        ((row(0), row(1)), s.made)
    };
    let (sums, adder_made) = {
        let mut s = BitSink::new(ir, site.module, Some(site.adder));
        let sums = table_adder(&mut s, &rows.0, &rows.1, Lit::FALSE)?;
        (sums, s.made)
    };
    let mut new = Vec::with_capacity(site.want.len());
    for &bit in &site.want {
        new.push(sums.get(bit as usize).copied().unwrap_or(Lit::FALSE));
    }
    // The gates of the rows and of the sum bits that are read; the others go again.
    let made: NodeSet = tree_made
        .iter()
        .chain(&adder_made)
        .map(|n| n.raw())
        .collect();
    let mut keep: NodeSet = NodeSet::default();
    let mut stack: Vec<NodeId> = new
        .iter()
        .chain(&rows.0)
        .chain(&rows.1)
        .map(|l| l.node())
        .collect();
    while let Some(n) = stack.pop() {
        if !made.contains(&n.raw()) || !keep.insert(n.raw()) {
            continue;
        }
        stack.extend(ir.fanins(n).iter().map(|f| f.node()));
    }
    let drop: Vec<NodeId> = tree_made
        .iter()
        .chain(&adder_made)
        .copied()
        .filter(|n| !keep.contains(&n.raw()))
        .collect();
    let mut roles: Vec<(Role, Lit)> = Vec::new();
    for (i, (x, y)) in rows.0.iter().zip(&rows.1).enumerate() {
        let i = u32::try_from(i).unwrap_or(u32::MAX);
        roles.push((Role::A(i), *x));
        roles.push((Role::B(i), *y));
    }
    roles.push((Role::Cin, Lit::FALSE));
    for (&bit, l) in site.want.iter().zip(&new) {
        roles.push((Role::Sum(bit), *l));
    }
    Ok(Built {
        new,
        keep,
        drop,
        roles,
    })
}

/// The simulation check of one rebuilt site on its operand role nodes as shared free inputs:
/// the outputs that differ, ascending. The patterns are all zeros, all ones and random rows
/// keyed by the original node.
fn check_site(
    ir: &BitIr,
    site: &SumSite,
    built: &Built,
    seed: u64,
) -> Result<Vec<usize>, Diagnostic> {
    let sc = scratch_of(
        ir,
        (&site.operands(), &site.gates),
        (&site.outs, &built.new),
        &built.keep,
    )?;
    let lits: Vec<Lit> = sc.old.iter().chain(&sc.new).copied().collect();
    let sim = ConeSim::new(&sc.ir, sc.m, &lits)?;
    let orig_of: BTreeMap<u32, u32> = sc
        .inputs
        .iter()
        .map(|(o, l)| (l.node().raw(), *o))
        .collect();
    let leaves = sim.leaves();
    let mut p = keyed(
        seed,
        leaves
            .iter()
            .map(|n| u64::from(orig_of.get(&n.raw()).copied().unwrap_or(n.raw()))),
        9,
    );
    // Lane 0 all zeros, lane 1 all ones.
    for row in 0..u32::try_from(leaves.len()).unwrap_or(0) {
        let r = p.row_mut(row);
        r[0] &= !3;
        r[0] |= 2;
    }
    let vals = sim.run(&p)?;
    Ok((0..sc.old.len())
        .filter(|&k| (0..p.words()).any(|w| vals.word(sc.old[k], w) != vals.word(sc.new[k], w)))
        .collect())
}

/// Rebuilds the trees of `sites` with their `plans` in one batch. With `check` (the session
/// knob `run.self_check`, read by the caller) each rebuilt region is compared with the one it
/// replaces, as [`crate::datapath::rebuild`] compares an adder.
///
/// # Errors
/// `SYN1415` when a plan cannot be built or a rebuilt region differs from the one it replaces
/// for some value of the logic of its operands (the Bit IR is then left with new gates that
/// nothing reads: the caller drops its copy), and the errors of the Bit IR edits.
pub fn rebuild_trees(
    ir: &mut BitIr,
    sites: &[SumSite],
    plans: &[Judged],
    seed: u64,
    check: Option<(&CheckOpts, &Job)>,
    faults: TreeFaults,
) -> Result<TreeRebuilt, Diagnostic> {
    let mut out = TreeRebuilt::default();
    // The builds into the shared Bit IR, serial and edit-sized, in site order.
    let mut builds: Vec<(usize, Built)> = Vec::with_capacity(sites.len());
    let mut extra: Vec<NodeId> = Vec::new();
    for (k, (site, judged)) in sites.iter().zip(plans).enumerate() {
        if !judged.take {
            out.kept_no_gain.push(k);
            continue;
        }
        let plan = &judged.plan;
        let b = build_site(ir, site, plan, faults)?;
        // A sum bit that is no gate of the region (an operand, a constant) stays that signal.
        let inside: NodeSet = site.gates.iter().map(|g| g.raw()).collect();
        let moved = site
            .outs
            .iter()
            .zip(&b.new)
            .any(|(o, n)| !inside.contains(&o.node().raw()) && o != n);
        extra.extend(b.drop.iter().copied());
        if moved {
            let mut kept: Vec<NodeId> = b.keep.iter().map(|n| NodeId::new(*n)).collect();
            kept.sort_unstable();
            extra.extend(kept);
            out.moved.push(k);
            continue;
        }
        let (full, half) = plan.counts();
        out.full += full as u64;
        out.half += half as u64;
        out.made += b.keep.len() as u64;
        builds.push((k, b));
    }
    if let Some((effort, job)) = check.filter(|_| !faults.skip_check) {
        let one = |_: usize, (k, b): &(usize, Built)| -> Result<Settled, Diagnostic> {
            let site = &sites[*k];
            let outs = check_site(ir, site, b, seed)?;
            if outs.is_empty() {
                return Ok(Settled::Open(Vec::new()));
            }
            check_with_operands(ir, &site.outs, &b.new, &outs, effort, job)
        };
        let checks = if job.remaining().is_some() {
            builds
                .iter()
                .enumerate()
                .map(|(i, b)| one(i, b))
                .collect::<Result<Vec<_>, Diagnostic>>()?
        } else {
            craft_kernel::try_map(&builds, one)?
        };
        out.checked = builds.len() as u64;
        for ((k, _), c) in builds.iter().zip(checks) {
            match c {
                Settled::Open(o) => out.open.extend(o.into_iter().map(|x| (*k, x))),
                Settled::Differs(o) => {
                    return Err(Diagnostic::new(
                        SYN1415,
                        format!(
                            "the counter tree rebuilt from arrival times of region {} differs from the region it replaces at output {o}",
                            sites[*k].region.raw()
                        ),
                    ));
                }
            }
        }
    }
    // The batched splice: one index, one replacement, one removal.
    let mut pairs: Vec<(Lit, Lit)> = Vec::new();
    let mut old: Vec<NodeId> = Vec::new();
    for (k, b) in &builds {
        let site = &sites[*k];
        let inside: NodeSet = site.gates.iter().map(|g| g.raw()).collect();
        for (o, n) in site.outs.iter().zip(&b.new) {
            if inside.contains(&o.node().raw()) {
                pairs.push((
                    Lit::new(o.node(), false),
                    if o.is_compl() { n.not() } else { *n },
                ));
            }
        }
        old.extend(site.gates.iter().copied());
    }
    replace_indexed(ir, &pairs)?;
    // The final adder of each rebuilt region gets the roles of the new one before the old
    // gates go.
    for (k, b) in builds {
        let site = &sites[k];
        if !faults.stale_roles {
            ir.set_arith_ports(site.module, site.adder, b.roles);
        }
        out.plans
            .push(TreePlan::of(site.region, &plans[k].heights, &plans[k].plan));
        out.rebuilt.push(k);
    }
    out.killed = old.len() as u64;
    old.extend(extra);
    old.sort_unstable();
    old.dedup();
    ir.kill_nodes(&old)?;
    Ok(out)
}
