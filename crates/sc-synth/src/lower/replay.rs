//! The plans of the record `tree_arrival` on the golden side of `synth.check`.
//!
//! The pass `tree_arrival` of the stage `datapath` builds the counter tree of a `Sum` region
//! again from arrival times and records its plan (`tree_record`). The golden side lowers every
//! sum as the Dadda tree, so it would share no internal point with such a tree and the comparison
//! would have to prove every output behind it from scratch. This module lets the golden side
//! build the tree of the plan instead, over its own matrix, and prove it as it proves every tree
//! (`prove::prove_tree`). The record is a claim, never trusted: a plan that does not fit the
//! matrix of the golden side (`TreePlan::fit`) is not used, and a tree built from a plan that its
//! proof does not prove is chained like any tree that is not proved.
//!
//! The region numbers of the design are not those of the golden side, which opens no region. A
//! plan is matched to a `macc` of the golden side by what both sides can name: the module of the
//! sum, its width and the addends of its record (`craft_db::Addend`, in the order of the sum), read
//! from the region table of the design for the plan and from the terms of the `macc` for the
//! golden side. The name of a `Sum` region is `<module>.sum<k>`, or `<path>/<module>.sum<k>` for
//! the copy of a module that the stage `lower` put into its parent; the plans of one module are
//! taken in region order by the sums of the module in lowering order, each by the first plan left
//! with its width and addends. A module whose plans come from more than one occurrence is left
//! with the Dadda tree, because the golden side lowers one body for all of them. A wrong match
//! costs shared points and never a verdict: the proof of the tree decides whether it is used.
//!
//! Cost: the table holds the plans of the record (the counters and rows of the rebuilt trees),
//! and the lowering takes each plan once.

use std::collections::BTreeMap;

use craft_bit::{BModuleId, Lit};
use craft_core::id::DpRegionId;
use craft_core::names::NameLookup as _;
use craft_db::{Addend, ArithKind, Design};
use craft_word::{OpId, ValueId};

use super::prove::{CellLog, TreeLog};
use super::{Lowerer, R};
use crate::tdm::CounterOut;
use crate::tree_record::{NONE, TREE_ARRIVAL, TreePlan, TreeRecord, TreeRecordFault};

/// One plan of the record with what matches it to a sum of the golden side.
#[derive(Clone, Debug)]
pub struct Candidate {
    /// The `Sum` region of the plan.
    pub region: DpRegionId,
    /// The name of the region.
    pub name: String,
    /// The width of the sum.
    pub width: usize,
    /// The addends of the record of the region.
    pub addends: Vec<Addend>,
    /// The plan.
    pub plan: TreePlan,
}

/// The plans of the record by module, and the plans that no sum can take.
#[derive(Clone, Debug, Default)]
pub struct PlanTable {
    /// The plans of each module, in region order.
    modules: BTreeMap<String, Vec<Candidate>>,
    /// The plans refused before the lowering: the region and the reason, in region order.
    pub refused: Vec<(DpRegionId, String)>,
    /// Every plan of the record: its region and name, in region order.
    pub regions: Vec<(DpRegionId, String)>,
    /// The plans are built without their shape check (the fault
    /// [`TreeRecordFault::SwapColumnsUnchecked`] of the tests).
    pub unchecked: bool,
}

/// What became of the plans of a [`PlanTable`] in one lowering.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReplayOut {
    /// The regions whose plans were built, in lowering order.
    pub replayed: Vec<DpRegionId>,
    /// The plans a sum took and that do not fit its matrix: the region and the reason, in
    /// lowering order.
    pub refused: Vec<(DpRegionId, String)>,
    /// The plans that no sum took: the region and its name, in region order.
    pub unmatched: Vec<(DpRegionId, String)>,
}

impl PlanTable {
    /// The plans of the record `tree_arrival` of `design`, with `fault` applied to each (a test
    /// hook); empty without a record.
    #[must_use]
    pub fn of(design: &Design, fault: Option<TreeRecordFault>) -> PlanTable {
        let Some(record) = design.ext::<TreeRecord>(&TREE_ARRIVAL) else {
            return PlanTable::default();
        };
        let regions = &design.dp_regions;
        let name = |r: DpRegionId| {
            (r.raw() < regions.len()).then(|| design.name(*regions.name.get(r.raw())).to_owned())
        };
        let mut table = PlanTable {
            unchecked: fault.is_some_and(TreeRecordFault::unchecked),
            ..PlanTable::default()
        };
        // The plans of each module with the occurrence path of their region.
        let mut by: BTreeMap<String, Vec<(String, Candidate)>> = BTreeMap::new();
        for p in record.plans() {
            let plan = fault.map_or_else(|| p.clone(), |f| p.faulted(f));
            let Some(n) = name(p.region) else {
                table.regions.push((p.region, String::new()));
                table
                    .refused
                    .push((p.region, "the design has no such region".to_owned()));
                continue;
            };
            table.regions.push((p.region, n.clone()));
            let rec = regions.record(p.region);
            let why = match rec {
                None => Some("the region is dissolved".to_owned()),
                Some(r) if r.kind != ArithKind::Sum => Some("the region is no sum".to_owned()),
                Some(_) if regions.addends(p.region).is_empty() => {
                    Some("the region has no record of its addends".to_owned())
                }
                Some(_) => None,
            };
            let place = n.rsplit_once('.').map(|(scope, _)| {
                match scope.rsplit_once(craft_core::hier_name::SEP) {
                    Some((path, module)) => (path.to_owned(), module.to_owned()),
                    None => (String::new(), scope.to_owned()),
                }
            });
            let (Some(rec), None, Some((path, module))) = (rec, why.clone(), place) else {
                let why = why.unwrap_or_else(|| "the name of the region names no module".into());
                table.refused.push((p.region, format!("{n}: {why}")));
                continue;
            };
            by.entry(module).or_default().push((
                path,
                Candidate {
                    region: p.region,
                    name: n,
                    width: rec.width as usize,
                    addends: regions.addends(p.region).to_vec(),
                    plan,
                },
            ));
        }
        for (module, list) in by {
            let mut paths: Vec<String> = list.iter().map(|(p, _)| p.clone()).collect();
            paths.sort_unstable();
            paths.dedup();
            if paths.len() > 1 {
                for (_, c) in list {
                    table.refused.push((
                        c.region,
                        format!(
                            "{}: the module {module} has plans in {} occurrences and the golden side lowers one body for all of them",
                            c.name,
                            paths.len()
                        ),
                    ));
                }
                continue;
            }
            table
                .modules
                .insert(module, list.into_iter().map(|(_, c)| c).collect());
        }
        table.refused.sort();
        table
    }

    /// Whether the record holds no plan.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.regions.is_empty()
    }

    /// The plans of each module for one lowering, none taken yet.
    pub(crate) fn by_module(&self) -> BTreeMap<String, Vec<(Candidate, bool)>> {
        self.modules
            .iter()
            .map(|(m, list)| (m.clone(), list.iter().map(|c| (c.clone(), false)).collect()))
            .collect()
    }
}

impl Lowerer<'_> {
    /// The plan for the sum of `width` bits with the addends `addends` in `module`, whose matrix
    /// has the columns `cols`: the first plan of the module left with that width and those
    /// addends, taken. A plan that does not fit the columns is refused (`ReplayOut::refused`) and
    /// gives `None`, as does no plan.
    pub(super) fn take_plan(
        &mut self,
        module: &str,
        width: usize,
        addends: &[Addend],
        cols: &[Vec<Lit>],
    ) -> Option<Candidate> {
        let list = self.plans.get_mut(module)?;
        let (c, used) = list
            .iter_mut()
            .find(|(c, used)| !*used && c.width == width && c.addends == addends)?;
        *used = true;
        let c = c.clone();
        let heights: Vec<usize> = cols.iter().map(Vec::len).collect();
        let fit = if self.plans_unchecked {
            // The fault of the tests: only what keeps the build from reading past its signals.
            c.plan.buildable(heights.iter().sum()).and_then(|()| {
                if c.plan.rows.len() == width {
                    Ok(())
                } else {
                    Err("the plan has rows for another width".to_owned())
                }
            })
        } else {
            c.plan.fit(&heights)
        };
        match fit {
            Ok(()) => Some(c),
            Err(why) => {
                self.replay
                    .refused
                    .push((c.region, format!("{}: {why}", c.name)));
                None
            }
        }
    }

    /// The sum of the columns `cols` by the counters of the plan of `c` in creation order (each
    /// output by `tdm::gate_counter`, as the pass built it), then the two rows by the adder of
    /// the table. The tree is logged for its proof with its cells, as the golden side logs a
    /// Dadda tree, and with the plan; a tree with a product keeps its columns, the spec of its
    /// proof. The plan fits the columns (`take_plan`), so every signal it reads exists.
    pub(super) fn sum_replayed(
        &mut self,
        m: BModuleId,
        cols: Vec<Vec<Lit>>,
        dp: Option<DpRegionId>,
        (root, width): (OpId, usize),
        (leaves, product): (BTreeMap<ValueId, Vec<Lit>>, bool),
        c: &Candidate,
    ) -> R<Vec<Lit>> {
        let columns = if product { cols.clone() } else { Vec::new() };
        let mut sig: Vec<Lit> = cols.into_iter().flatten().collect();
        sig.reserve(2 * c.plan.counters.len());
        let mut cells: Vec<CellLog> = Vec::with_capacity(c.plan.counters.len());
        for k in &c.plan.counters {
            let half = k[2] == NONE;
            let ins = [
                sig[k[0] as usize],
                sig[k[1] as usize],
                if half { Lit::FALSE } else { sig[k[2] as usize] },
            ];
            let sum = self.counter_out(m, dp, (half, ins), CounterOut::Sum)?;
            let carry = self.counter_out(m, dp, (half, ins), CounterOut::Carry)?;
            cells.push(CellLog {
                a: ins[0],
                b: ins[1],
                c: ins[2],
                sum,
                carry,
            });
            sig.push(sum);
            sig.push(carry);
        }
        let row = |k: usize| -> Vec<Lit> {
            c.plan
                .rows
                .iter()
                .map(|r| {
                    if r[k] == NONE {
                        Lit::FALSE
                    } else {
                        sig[r[k] as usize]
                    }
                })
                .collect()
        };
        let (a, b) = (row(0), row(1));
        let sum = self.adder(m, &a, &b, Lit::FALSE, dp)?;
        self.tree_log.push(TreeLog {
            root,
            width,
            product,
            leaves: if product { BTreeMap::new() } else { leaves },
            cells,
            a,
            b,
            sum: sum.clone(),
            plan: Some(c.region),
            columns,
        });
        self.replay.replayed.push(c.region);
        Ok(sum)
    }
}
