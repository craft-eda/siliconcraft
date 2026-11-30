//! `dft.reorder`: rebalances and reorders the scan chains by the placement and rewires them.
//!
//! The command reads the scan record and the positions of the scan pins, plans in parallel
//! (`sc_dft::reorder::plan`) and applies the plan in one transaction (`sc_dft::reorder::apply`):
//! the scan in pins and scan out ports are reconnected, buffers that drove only rewired links
//! are removed and the record is written. With `dft.reorder` off it changes nothing and reports
//! the scan wirelength of the chains as they are.

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_api::knob::Knobs;
use sc_dft::ScanRecord;
use sc_dft::codes::{NO_LIBRARY, NO_RECORD, REORDER_OFF};
use sc_dft::reorder::{ReorderOpts, apply, measure, plan};
use sc_kernel::Ctx;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::DftKnobs;

pub(super) fn add(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>) {
    reg.add(Box::new(ReorderCmd));
}

/// The parameters of `dft.reorder`: none. The knobs `dft.reorder` and `dft.reorder_rebalance`
/// steer it.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReorderParams {}

/// One chain of the result.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct ReorderedChain {
    /// The chain name.
    pub name: String,
    /// The cells.
    pub length: u64,
    /// The scan wirelength before, in micrometres.
    pub scan_wl_before_um: f64,
    /// The scan wirelength after, in micrometres.
    pub scan_wl_after_um: f64,
    /// The cells are in another order or chain than before.
    pub changed: bool,
    /// The cells that came from another chain.
    pub moved_in: u64,
}

/// The output of `dft.reorder`.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct Reordered {
    /// The reorder ran (`dft.reorder` on); off, nothing was changed.
    pub ran: bool,
    /// The chains.
    pub chains: u64,
    /// The cells of all chains.
    pub chain_cells: u64,
    /// The cells of the longest chain.
    pub chain_len_max: u64,
    /// The scan wirelength before, in micrometres.
    pub scan_wl_before_um: f64,
    /// The scan wirelength after, in micrometres.
    pub scan_wl_after_um: f64,
    /// The groups of chains that share a partition and an edge.
    pub groups: u64,
    /// The groups whose cells were rebalanced.
    pub groups_rebalanced: u64,
    /// The cells that moved to another chain.
    pub cells_moved: u64,
    /// The chains that keep their order.
    pub chains_kept: u64,
    /// The scan in pins and scan out ports reconnected.
    pub links_rewired: u64,
    /// The buffers removed from rewired links.
    pub buffers_removed: u64,
    /// Each chain.
    pub chain_list: Vec<ReorderedChain>,
}

struct ReorderCmd;

#[allow(
    clippy::cast_precision_loss,
    reason = "a wirelength in nanometres is far below 2^53"
)]
fn um(nm: u64) -> f64 {
    nm as f64 / 1000.0
}

impl Command<Ctx> for ReorderCmd {
    type Params = ReorderParams;
    type Output = Reordered;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "dft.reorder",
            "Reorder the scan chains by the placement",
            CommandKind::Mutation,
            Stability::Experimental,
            &["dft"],
            &[],
        )
        .with_description(
            "Shortens the scan wires of the chains of the scan record by the positions of the placed cells. The design must be flat (`design.flatten`) and placed.\n\n\
            The distance of a link is the Manhattan distance from the scan out pin of a cell to the scan in pin of the next one, and the scan wirelength of a chain adds its links, with the scan in port at the start and the scan out port at the end (an end port with no placed pin is left out, `DFT0056`; a cell of a library without pin shapes counts from its instance origin, `DFT0057`). With `dft.reorder_rebalance` on, the cells of the chains that share a partition and an edge are first cut into clusters by position, as many cells as each chain has, and each cluster goes to the chain whose ports it is nearest to; a group keeps its chains when this is not shorter in total, and no cell leaves its group, so the chain lengths and the domains do not change. Then each chain is ordered: a nearest neighbour path from its scan in end, improved by 2-opt and Or-opt moves on the 8 nearest cells. A chain keeps its order unless the new order is shorter (`DFT0054`). A cell that the record marks fixed stays where it is: the falling-edge cells in front of the rising-edge cells (`dft.mix = edges`), and the cell in front of a shared scan out.\n\n\
            The scan in pin of every cell whose predecessor changed takes the net of the scan out pin of its new predecessor (the first cell takes the net of the scan in port), a scan out port moves to the net of the new last cell, buffers that no longer drive anything are removed with their nets (`DFT0055`), and the record is written, all in one transaction. The inversions of the cells do not change. Run `dft.check` after the reorder: it proves every link again.\n\n\
            With `dft.reorder` off the command changes nothing and reports the wirelength of the chains as they are (`DFT0053`), so a flow can compare runs with and without the reorder. A cell that is below the top module is `DFT0051`, a cell that is not placed `DFT0052`, a design without a scan record `DFT0050`. The result is the same at any thread count; the parallel parts are the rebalance of each group and the order of each chain, and the longest chain is one task.",
        )
        .with_examples(const { &[
            Example::flow(
                "Stitch a chain, place the design and reorder the chain",
                r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "rtl"
command = "read"
params = { sources = ["crates/sc-app/help/data/sel_reg.sv"], compilation_unit = "single" }

[[step]]
path = "elaborate"
command = "elaborate"
params = { top = ["sel_reg"] }

[[step]]
path = "lower"
command = "synthesize"
params = { from = "lower", to = "lower" }

[[step]]
path = "opt"
command = "synthesize"
params = { from = "logic_opt", to = "logic_opt" }

[[step]]
path = "constraints"
command = "io.read_sdc"
params = { files = ["crates/sc-app/help/data/sel_reg.sdc"] }

[[step]]
path = "map"
command = "synthesize"
params = { from = "map", to = "map", scan = true }

[[step]]
path = "insert"
command = "synthesize"
params = { from = "scan", to = "scan", scan = true }

[[step]]
path = "floorplan"
command = "floorplan.init"
params = { utilisation = 0.5, aspect_ratio = 1.0, core_margin_um = 2.0, site = "unithd", io_layers_horizontal = ["met3"], io_layers_vertical = ["met2"] }

[[step]]
path = "global"
command = "place.global"
params = { init = "center" }

[[step]]
path = "reorder"
command = "dft.reorder"
"#,
            ).with_worker(),
        ]})
        .with_see_also(&["synthesize", "dft.check", "dft.report", "io.write_def"])
        .with_diagnostics(&[
            "DFT0001", "DFT0002", "DFT0020", "DFT0023", "DFT0050", "DFT0051", "DFT0052",
            "DFT0053", "DFT0054", "DFT0055", "DFT0056", "DFT0057",
        ])
        .with_undoable(true)
        .with_facts(
            &[Fact::Library, Fact::Netlist, Fact::Placed],
            &[],
            &[Fact::Parasitics, Fact::GlobalRouted],
        )
        .with_phases(&["plan", "apply"])
    }

    #[allow(clippy::too_many_lines, reason = "the steps of the command in order")]
    fn run(&self, ctx: &mut Ctx, _: ReorderParams) -> Result<Reordered, Diagnostic> {
        let k = DftKnobs::from_values(&ctx.env.knobs)?;
        ctx.env.job.check()?;
        let snap = ctx.db.snapshot();
        let design = &snap.design;
        let Some(libs) = design.libs.as_deref() else {
            return Err(Diagnostic::new(
                NO_LIBRARY,
                "the design holds no library set: run `lib.load` first",
            ));
        };
        let Some(rec) = ScanRecord::of(design) else {
            return Err(Diagnostic::new(
                NO_RECORD,
                "the design has no scan record: run `synthesize` with `scan` first",
            ));
        };
        let dpm = libs.dbu_per_micron();
        let nm = |dbu: u64| {
            if dpm == 0 {
                0
            } else {
                u64::try_from(u128::from(dbu) * 1000 / u128::from(dpm)).unwrap_or(u64::MAX)
            }
        };
        let lens: Vec<u64> = rec.chains.iter().map(|c| c.cells.len() as u64).collect();
        let base = Reordered {
            ran: k.reorder,
            chains: rec.chains.len() as u64,
            chain_cells: lens.iter().sum(),
            chain_len_max: lens.iter().copied().max().unwrap_or(0),
            scan_wl_before_um: 0.0,
            scan_wl_after_um: 0.0,
            groups: 0,
            groups_rebalanced: 0,
            cells_moved: 0,
            chains_kept: 0,
            links_rewired: 0,
            buffers_removed: 0,
            chain_list: Vec::new(),
        };
        if !k.reorder {
            ctx.env.emit(Diagnostic::new(
                REORDER_OFF,
                "`dft.reorder` is off: the chains stay as they are",
            ));
            let _phase = ctx.env.live.phase("plan");
            let wl = measure(design, rec, 0)?;
            let total: u64 = wl.iter().sum();
            return Ok(Reordered {
                scan_wl_before_um: um(nm(total)),
                scan_wl_after_um: um(nm(total)),
                chains_kept: rec.chains.len() as u64,
                chain_list: rec
                    .chains
                    .iter()
                    .zip(&wl)
                    .map(|(c, &w)| ReorderedChain {
                        name: c.name.clone(),
                        length: c.cells.len() as u64,
                        scan_wl_before_um: um(nm(w)),
                        scan_wl_after_um: um(nm(w)),
                        changed: false,
                        moved_in: 0,
                    })
                    .collect(),
                ..base
            });
        }
        let opts = ReorderOpts {
            rebalance: k.reorder_rebalance,
            ..ReorderOpts::default()
        };
        let p = {
            let _phase = ctx.env.live.phase("plan");
            plan(design, rec, &opts, 0)?
        };
        for n in p.notes.iter().cloned() {
            ctx.env.emit(n);
        }
        {
            let _phase = ctx.env.live.phase("apply");
            let mut txn = ctx.db.begin();
            if let Err(e) = apply(&mut txn, rec, &p) {
                drop(txn);
                return Err(e);
            }
            let _ = txn.commit("dft.reorder");
        }
        Ok(Reordered {
            scan_wl_before_um: um(p.wirelength_before_nm),
            scan_wl_after_um: um(p.wirelength_after_nm),
            groups: p.groups as u64,
            groups_rebalanced: p.rebalanced as u64,
            cells_moved: p.cells_moved as u64,
            chains_kept: p.kept as u64,
            links_rewired: (p.rewires.len() + p.port_moves.len()) as u64,
            buffers_removed: p.removed_buffers.len() as u64,
            chain_list: p
                .stats
                .iter()
                .zip(&lens)
                .map(|(s, &n)| ReorderedChain {
                    name: s.name.clone(),
                    length: n,
                    scan_wl_before_um: um(nm(s.before_dbu)),
                    scan_wl_after_um: um(nm(s.after_dbu)),
                    changed: s.changed,
                    moved_in: s.moved_in as u64,
                })
                .collect(),
            ..base
        })
    }
}
