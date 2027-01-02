//! The stage `remap` of `synthesize`: step 2 of the synthesis flow, the round loop of the
//! critical remap (Singh et al. 1988: remap the epsilon-critical region and judge the whole
//! round).
//!
//! The stage body: the rounds, the area remap and the recovery are the pass
//! `sc_opt::remap::RemapTiming`, run through the runner. The
//! timer is `sc_timing::Timing` in the gain regime (no wire, no buffered-net model).

use craft_api::command::{Command, CommandKind, CommandMeta, Stability};
use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_kernel::Ctx;
use craft_pass::{NoCheck, run_pass};
use sc_opt::remap::{RemapTiming, RemapTimingOut};
use schemars::JsonSchema;
use serde::Deserialize;

/// The parameters of the stage `remap`: none. The knobs `opt.remap_timing`, `map`, `synth`,
/// `timing`, `check` and `sat` steer it.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RemapTimingParams {}

pub struct RemapTimingCmd;

/// Runs the pass `remap_timing` on the netlist of `ctx` through the runner: the body of the
/// stage `remap` of `synthesize`.
///
/// # Errors
/// The errors of the rounds; the design is as it was.
pub fn run_pass_on(ctx: &mut Ctx) -> Result<RemapTimingOut, Diagnostic> {
    let mut pass = RemapTiming::default();
    let env = &mut ctx.env;
    sc_synth::with_subject(&mut ctx.db, |s| run_pass(env, &mut pass, s, &NoCheck))?;
    pass.out.ok_or_else(|| {
        Diagnostic::new(
            craft_kernel::codes::SILENT_FAILURE,
            "the pass remap_timing ended without a result",
        )
    })
}

impl Command<Ctx> for RemapTimingCmd {
    type Params = RemapTimingParams;
    type Output = RemapTimingOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "remap",
            "Remap the critical region under the gain model and size the cells it touched, round by round, before placement",
            CommandKind::Mutation,
            Stability::Experimental,
            &[
                "opt.remap_timing",
                "map",
                "synth", "run.self_check",
                "timing",
                "wire",
                "check",
                "sat",
                "kernel.backend.sta",
            ],
            &[],
        )
        .with_description(
            "Step 2 of the synthesis flow. It needs a mapped netlist that has no design-rule buffers yet, a library and constraints. The timer is the step model `m1` of the synthesis step: the fitted delay of each arc at its actual gain, a net above `timing.gain_target` times the input capacitance of the largest cell of its driver's family priced as an ideal buffer tree (a net below that is unbuffered at its real gain), no wire. Without `opt.remap_timing.enabled` the command changes nothing.\n\n\
            A round takes the gates within the epsilon of `map.critical = wns_range` of the worst slack, grows the region by `map.scope_halo` levels of fan-in gates and covers each region (at most `map.region_cost` each, in parallel) for delay and then for area under the required times. The cover chooses per node between a half or full adder and the single-output cells, whichever is faster for the critical output (`map.multi_output`). A region whose cover misses a required time is also covered in its arrival-driven forms (`opt.remap_timing.decompose`: `balance`, its AND trees built again by the arrivals of their inputs; `sop`, also the nodes on its late paths as balanced sums of products of their cuts; `none`, neither), and the cover with the highest worst output slack is taken; `OPT0232` says the step model has no gate delay for them. A round that takes such a form in any region is run a second time from the same state with no form, and the round with the higher worst slack on the timer of the step after its sizing stays, the one with the smaller area when the two are within `opt.repair_timing.wns_band_pct` percent of the shortest clock period of each other (`OPT0233`): a form is chosen by the times of its cover, which that timer does not always confirm. A region whose cover is its own cells, and a region whose cover drives an output from a constant or reads one, is left as it is. A gate that touches a constant net of the timer (a tie, a case analysis, a value propagated from them) is out of every round (`constant_gates` of the output): the net is never folded, and an edit on it would build the timer again; the regions grow from the other gates. Each region is read again after the splice and compared with the one before it by simulation (`SYN0429` fails the command). Then the cells the round made are sized: each takes the smallest member of its family whose gain on its net is at most `timing.gain_target`, deepest cells first with the loads updated, and the drivers of the nets the regions read may only grow.\n\n\
            A round is two commits: the remap, then the sizing of the cells it touched. The timer syncs after each, so the round reports the figures after the remap alone (`after_remap`) and after the sizing (`after`), and the round is kept only when the worst setup slack after the sizing is strictly better (fixed point). Otherwise the round is taken back (`OPT0080`). A round that is taken back, and a round whose regions all keep their cells with nothing to size, leaves the design as it was, so the same round would be made again: the next round then takes the gates within twice the epsilon (`OPT0241`), at most `opt.remap_timing.widen` rounds in a row with the band doubled once more each, and a kept round puts the band back; with no doubling left the rounds end. A kept round is followed by the area recovery (phase `recover`, `recovered` and `recovered_area_um2` of the round): each cell the round made or sized, in topological order, takes the next smaller drive of its family when the cone of that move keeps every endpoint it reaches met, or no worse than it is, its net is not in the tree regime of the step model (a load above `timing.gain_target` times the input capacitance of the largest cell of its family, priced as an ideal tree with no area), and a cell that only grew does not go below the master it had before the round. The moves of a pass are one transaction and one sync, and the pass is kept only when the worst slack (at or above the smaller of its value and zero), the total negative slack and the number of violating endpoints are all no worse; else it is taken back (`OPT0087` when that fails) and the recovery ends. The figures of the round are those after the recovery. A met worst slack at the start changes nothing (`OPT0081`). The rounds stop at `opt.remap_timing.rounds` (`OPT0082` when they still gained), when a round makes no edit and no round on a wider band follows it (`OPT0085`: no doubling is left or the cap is reached; no gate in its scope, no region that could be read and kept (the note counts the regions found, unreadable, without a buffer and with a constant cover), or every region unchanged and nothing to size) or when the design has no worst slack (`OPT0086`). With `opt.remap_timing.area_remap` one area remap of the cells the kept rounds made follows, for the cells outside the epsilon of `map.critical` of the worst slack after the rounds, covered under the required times of the timer after the last kept round, with the cells that have two outputs as candidates beside single-output cells (`map.multi_output`); a region whose cover is not smaller than its cells is left as it is, and the remap is kept only when the figures are no worse by the rule of the recovery and the area is smaller (`OPT0083`; `OPT0084` and `OPT0087` when an undo fails). Hold is not read. The output has the figures at the start and the end, the rounds, the area remap and the work of the timer. A failed run leaves the design as it was. The result is the same at any thread count.",
        )
        .with_see_also(&["synthesize", "optimize"])
        .with_diagnostics(&[
            "OPT0090",
            "APP1439", "OPT0080", "OPT0081", "OPT0082", "OPT0083", "OPT0084",
            "OPT0085", "OPT0086", "OPT0087", "OPT0232", "OPT0233", "OPT0241", "SYN0436", "SYN0418", "SYN0429", "SYN0432", "SYN0433", "SYN0461", "SYN0465",
            "DB0225", "KRN0002", "KRN0003",
        ])
        .with_phases(&["remap"])
        .with_optional_phases(&[
            "region_gates", "bounds", "grow", "import", "cover", "splice", "check", "size",
            "sync", "recover",
        ])
        .with_progress(&[("remap", "rounds")])
        .with_cancellable(true)
        .with_undoable(true)
        .with_facts(
            &[Fact::Library, Fact::Netlist, Fact::Constraints],
            &[],
            &[],
        )
    }

    fn run(&self, ctx: &mut Ctx, _: RemapTimingParams) -> Result<RemapTimingOut, Diagnostic> {
        run_pass_on(ctx)
    }
}
