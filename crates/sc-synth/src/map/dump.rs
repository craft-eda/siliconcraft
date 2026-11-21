//! The cut a map covers, as AIGs: the hook that lets another mapper run on the same input.
//!
//! [`cut_dump`] runs the prefix of [`super::map_design`] (`seq_stage`: the clock gates and the
//! sequential mapping of every module, the same function the map itself calls) and, for each
//! module, writes the literals that [`super::netlist::demands`] lists as the outputs of one AIG,
//! and the sources that logic does not compute (input bits, register, cell and instance outputs)
//! as its inputs, in node order. An output is one per distinct literal, in order of first demand:
//! a literal that several pins or ports read is one output (a mapper given it twice would build
//! its driver twice), and `CutDump::demand_po` says which output each demand reads. An `xor`
//! node is three ANDs, as in every export of the Bit IR.
//!
//! Nothing here reads a knob or writes a file: the caller decides where the bytes go. The result
//! is the same at any thread count (one task per module, merged in module order).
//!
//! Memory: the working copy of the Bit IR (as in the map) plus one AIG per module, sized by the
//! module; a task holds one module's export, so the peak is the threads times the largest
//! module on top of the copy.

use std::collections::BTreeMap;

use sc_api::diag::Diagnostic;
use sc_api::live::Live;
use sc_bit::aiger::{Aig, JobSpec, export_job};
use sc_bit::{BModuleId, BitIr, Lit, NodeKind};
use sc_db::LibSet;
use sc_kernel::try_map;

use super::seq::{DemandSink, SeqMap};
use super::{MapOpts, SeqStage, netlist, seq_stage};
use crate::matchlib::MatchLib;

/// The cut of one module.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CutDump {
    /// The module.
    pub module: BModuleId,
    /// Its name in the Bit IR.
    pub name: String,
    /// One output per distinct literal of [`netlist::demands`], in order of first demand; one
    /// input per source.
    pub aig: Aig,
    /// What reads each demand, in the order of the demands.
    pub sinks: Vec<String>,
    /// The output of `aig` that each demand reads: the same length as `sinks`.
    pub demand_po: Vec<u32>,
}

/// The cuts of every module of `ir`, in module order, as the map of `opts` sees them.
///
/// # Errors
/// The errors of the sequential mapping and of the demands, and `BIT0406` when a literal cannot
/// be exported.
pub fn cut_dump(
    ir: &BitIr,
    lib: &MatchLib,
    libs: &LibSet,
    opts: &MapOpts,
) -> Result<Vec<CutDump>, Vec<Diagnostic>> {
    let modules = ir.modules();
    let SeqStage {
        work, maps, early, ..
    } = seq_stage(ir, &modules, lib, *opts, &|_, _| {}, 1, &Live::none())?;
    if let Some(e) = early {
        return Err(e);
    }
    let work_ref = &work;
    let items: Vec<(BModuleId, &SeqMap)> = modules.iter().copied().zip(&maps).collect();
    try_map(&items, |_, &(m, map)| {
        let demands = netlist::demands(work_ref, m, map, libs)?;
        let base = map.demand_sinks(work_ref, m);
        let taken: std::collections::BTreeSet<u32> =
            base.iter().map(|(_, l)| l.node().raw()).collect();
        let sinks = base
            .into_iter()
            .map(|(s, _)| match s {
                DemandSink::Point(p) => format!("{p:?}"),
                DemandSink::Pin { cell, pin } => {
                    let master = libs.master(cell);
                    let pin_name = master
                        .pins
                        .get(usize::from(pin))
                        .map_or("?", |p| p.name.as_str());
                    format!("Pin({}.{pin_name})", master.name)
                }
            })
            // The role demands of an arithmetic mark have no sink of their own.
            .chain(
                netlist::role_demands(work_ref, m, &taken)
                    .into_iter()
                    .map(|_| "Role".to_owned()),
            )
            .collect();
        let (outputs, demand_po) = distinct(&demands);
        Ok(CutDump {
            module: m,
            name: work_ref.module_name(m).to_owned(),
            aig: cut_aig(work_ref, m, &outputs)?,
            sinks,
            demand_po,
        })
    })
    .map_err(|d| vec![d])
}

/// The distinct literals of `demands` in order of first appearance, and the position of each
/// demand's literal among them.
#[must_use]
pub fn distinct(demands: &[Lit]) -> (Vec<Lit>, Vec<u32>) {
    let mut seen: BTreeMap<u32, u32> = BTreeMap::new();
    let mut outputs = Vec::new();
    let mut index = Vec::with_capacity(demands.len());
    for &l in demands {
        let next = u32::try_from(outputs.len()).unwrap_or(u32::MAX);
        let at = *seen.entry(l.raw()).or_insert_with(|| {
            outputs.push(l);
            next
        });
        index.push(at);
    }
    (outputs, index)
}

/// The AIG of module `m` of `ir` with `outputs` as its outputs, in order, and every source of
/// the module that is not logic as an input.
///
/// # Errors
/// `BIT0406` when a literal reads a source that is not a node of the module.
pub fn cut_aig(ir: &BitIr, m: BModuleId, outputs: &[Lit]) -> Result<Aig, Diagnostic> {
    let inputs = ir
        .nodes_of(m)
        .into_iter()
        .filter(|&n| {
            !matches!(
                ir.node_kind(n),
                NodeKind::Const0 | NodeKind::And | NodeKind::Xor
            )
        })
        .map(|n| Lit::new(n, false))
        .collect();
    let job = JobSpec {
        module: m,
        region: None,
        inputs,
        outputs: outputs.to_vec(),
    };
    Ok(export_job(ir, &job)?.0)
}
