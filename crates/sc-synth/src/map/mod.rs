//! Technology mapping: priority cuts of the Bit IR, their matches to library cells, the
//! cover of a module for minimum area, the mapping of flops, latches and clock gates and the
//! mapped netlist.

use sc_api::diag::Diagnostic;
use sc_bit::{BModuleId, BitIr, MAX_NODES};
use sc_db::{LibSet, Txn};

pub mod cover;
pub mod cuts;
pub mod import;
pub mod netlist;
pub mod seq;

pub use cover::{Cover, Gate, cover, cover_demands, cover_passes};
pub use cuts::{Cut, CutMatcher, Cuts, cut_matches, enumerate, enumerate_priced};
pub use import::{check_netlist, check_netlist_with, import};
pub use netlist::{NetlistStats, reg_name, write};
pub use seq::{
    BuildCounts, DFF_NODES, GATE_NODES, PinBind, SeqBinding, SeqMap, carriers, map_seq, map_seq_cuts,
    map_seq_within,
};

use crate::matchlib::MatchLib;

/// The options of [`map_design`].
#[derive(Clone, Copy, Debug)]
pub struct MapOpts {
    /// The most inputs of a cut (2 to 6).
    pub cut_size: u8,
    /// The most cuts kept per node.
    pub priority_cuts: u16,
    /// The most nodes a Bit IR holds while mapping, at most `MAX_NODES`. The sequential mapping
    /// checks its worst case against it before it edits a module.
    pub node_limit: u32,
}

impl Default for MapOpts {
    fn default() -> Self {
        MapOpts {
            cut_size: 6,
            priority_cuts: 8,
            node_limit: MAX_NODES,
        }
    }
}

/// What [`map_design`] made.
#[derive(Clone, Debug, Default)]
pub struct Mapped {
    /// The counts and areas of the netlist.
    pub stats: NetlistStats,
    /// The notes of the sequential mapping and the warning of the netlist (`SYN0513`).
    pub notes: Vec<Diagnostic>,
    /// How the flops with an enable or a synchronous control were built, over all modules.
    pub builds: BuildCounts,
}

/// Maps every module of `ir` and writes the netlist into `txn`, in one pass.
///
/// For each module in ID order: [`map_seq_cuts`] on a working copy (the logic a cell lacks
/// becomes new nodes of the copy) with the priority cuts it prices the registers by, and the
/// cover of the literals that
/// [`netlist::demands`] lists. Then [`write()`] writes all modules. The node budget that
/// `map_seq_within` reserves is the budget of the whole pass: the cover and the writer add no
/// node. `ir` is not changed; the transaction is left as it is on error and the caller drops
/// it.
///
/// # Errors
/// The errors of [`map_seq_within`], [`cover_demands`], [`netlist::demands`] and [`write()`].
pub fn map_design(
    ir: &BitIr,
    lib: &MatchLib,
    libs: &LibSet,
    opts: &MapOpts,
    txn: &mut Txn<'_>,
) -> Result<Mapped, Vec<Diagnostic>> {
    map_design_with(ir, lib, libs, opts, txn, &|_, _| {})
}

/// [`map_design`] that calls `progress(modules mapped, modules)` before the first module and
/// after each one (serial, in ID order). The result does not depend on `progress`.
///
/// # Errors
/// The errors of [`map_design`].
pub fn map_design_with(
    ir: &BitIr,
    lib: &MatchLib,
    libs: &LibSet,
    opts: &MapOpts,
    txn: &mut Txn<'_>,
    progress: &dyn Fn(u64, u64),
) -> Result<Mapped, Vec<Diagnostic>> {
    let mut work = ir.clone();
    let mut covers: Vec<(BModuleId, Cover)> = Vec::new();
    let mut merged = SeqMap::default();
    let modules = ir.modules();
    let total = u64::try_from(modules.len()).unwrap_or(u64::MAX);
    for (done, m) in modules.into_iter().enumerate() {
        progress(u64::try_from(done).unwrap_or(u64::MAX), total);
        let (map, cuts) = map_seq_cuts(
            &mut work,
            m,
            lib,
            opts.node_limit,
            opts.cut_size,
            opts.priority_cuts,
        )?;
        let demands = netlist::demands(&work, m, &map, libs).map_err(|d| vec![d])?;
        let cover = cover_demands(&work, m, &cuts, lib, 2, &demands).map_err(|d| vec![d])?;
        covers.push((m, cover));
        merged.notes.extend(map.notes);
        merged.builds.add(&map.builds);
        merged.bindings.extend(map.bindings);
    }
    progress(total, total);
    merged.bindings.sort_by_key(|b| b.seq.raw());
    let mut stats = write(&work, &covers, &merged, libs, txn).map_err(|d| vec![d])?;
    let mut notes = merged.notes;
    notes.append(&mut stats.notes);
    Ok(Mapped {
        stats,
        notes,
        builds: merged.builds,
    })
}
