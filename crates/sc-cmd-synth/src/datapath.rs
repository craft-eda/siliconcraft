//! The stage `datapath`: the architecture of every adder region, chosen from the times of a trial
//! map, before the map.
//!
//! The step runs on the flat Bit IR after the stage `logic_opt` and `io.read_sdc` and before
//! The stage `map`. The estimate (E3 of the design page) is a trial map of the Bit IR with the
//! area-flow pass only (no exact pass, no self-check), written into a fork of the database and
//! timed by the step model M1 of the flow with the SDC of the design and no wire: from it each adder region
//! reads the arrival at its operand role nets and the required time and load at its result role
//! nets. The ranking is the ground truth of `adder_truth.rs`: each candidate of
//! `AdderArch::datapath_candidates` (the pruned catalogue without the ripple adder, with the Sklansky and Kogge-Stone graphs under `datapath.corners`) is built alone, mapped as the flow maps and timed at those times. The
//! rule is the least area that meets the required times, else the best worst slack. The regions
//! are chosen against times that assume the other regions stay as they are; the architecture a
//! region has competes with its candidates, timed the same way. A region that moved to a prefix
//! graph with more levels goes back when its slack in the estimate less the cost of the move
//! (the difference of the two ranks) is negative: no second trial map. The regions that stay
//! changed are rebuilt in one batch
//! (`sc_synth::datapath::rebuild`): one index, one replacement, one removal.
//!
//! Parallel: the candidates of all regions are one list of tasks by cost (`try_map_costed`);
//! the trial map and the timer build are parallel as they are in the stage `map`; the reads of the
//! times of the regions are serial (the timer view takes `&mut self`), one call for each region
//! sized by its own gates. Memory: threads
//! times the largest candidate module, plus one netlist in a fork of the database while a trial
//! is timed. The trial map of the flat module is one unit (its cuts and candidates, about 1.3 KB
//! a node, and the netlist and timer that follow it, are alive for the whole module), and the
//! builds of the flops are not alive all at once (`map_design_live`).

use craft_api::command::{Command, CommandKind, CommandMeta, Stability};
use craft_api::diag::Diagnostic;
use craft_kernel::Ctx;
pub(crate) use sc_opt::datapath::DatapathOut as Datapath;
use sc_opt::datapath::tree::{TreeArrival, rebuild_trees_of};
use sc_opt::datapath::{Datapath as DatapathPass, choose_architectures};
use schemars::JsonSchema;
use serde::Deserialize;

use super::rtl::contract;

/// The parameters of the stage `datapath`: none. The knobs `datapath`, `map`, `synth`, `timing`,
/// `wire` and `opt` steer it.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DatapathParams {}

pub(crate) struct DatapathCmd;

#[allow(clippy::cast_precision_loss, reason = "counts far below 2^53")]
fn metrics(ctx: &mut Ctx, out: &Datapath) {
    let mut rows: Vec<(String, f64)> = vec![
        ("enabled".to_owned(), f64::from(u8::from(out.enabled))),
        ("regions".to_owned(), out.regions as f64),
        ("sites".to_owned(), out.sites as f64),
        ("chosen".to_owned(), out.chosen as f64),
        ("kept".to_owned(), out.kept as f64),
        ("undone".to_owned(), out.undone as f64),
        ("timed".to_owned(), out.timed as f64),
        ("distinct".to_owned(), out.distinct as f64),
        ("gates_made".to_owned(), out.gates_made as f64),
        ("gates_killed".to_owned(), out.gates_killed as f64),
        ("check_open".to_owned(), out.check_open as f64),
        ("trials".to_owned(), out.trials as f64),
        ("pruned_sites".to_owned(), out.pruned_sites as f64),
        ("shared_sites".to_owned(), out.shared_sites as f64),
    ];
    for (k, v) in &out.skipped {
        rows.push((format!("skipped_{k}"), *v as f64));
    }
    for (k, v) in &out.by_family {
        rows.push((format!("family_{k}"), *v as f64));
    }
    let t = &out.tree;
    for (k, v) in [
        ("enabled", u64::from(t.enabled)),
        ("regions", t.regions),
        ("sites", t.sites),
        ("rebuilt", t.rebuilt),
        ("checked", t.checked),
        ("check_open", t.check_open),
        ("full_adders", t.full_adders),
        ("half_adders", t.half_adders),
        ("gates_made", t.gates_made),
        ("gates_killed", t.gates_killed),
        ("trials", t.trials),
        ("gate_model", u64::from(!t.gate_model.is_empty())),
        ("no_gates", u64::from(t.no_gates)),
        ("kept_no_gain", t.kept_no_gain),
    ] {
        rows.push((format!("tree.{k}"), v as f64));
    }
    for (k, v) in &t.skipped {
        rows.push((format!("tree.skipped_{k}"), *v as f64));
    }
    for (name, v) in rows {
        ctx.env
            .events
            .metric(None, &format!("synth.datapath.{name}"), v);
    }
}

impl Command<Ctx> for DatapathCmd {
    type Params = DatapathParams;
    type Output = Datapath;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "synth.datapath",
            "Choose the architecture of every adder region from the times of a trial map",
            CommandKind::Mutation,
            Stability::Experimental,
            &[
                "datapath", "map", "synth", "run.self_check", "check", "sat", "opt", "timing", "wire",
            ],
            &[],
        )
        .with_description(
            "Chooses the prefix architecture of every adder region of the Bit IR from the arrival times at its operands and the required times at its results, and rebuilds the region as that architecture. The step runs on the flat Bit IR after the stage `logic_opt` and `io.read_sdc` and before the stage `map`, and does nothing when `datapath.select` is off.\n\n\
            The estimate is a trial map of the whole Bit IR with the area-flow pass only (no exact pass, no check), followed by the timing remap of the flow (the stage `remap` of `synthesize`, its rounds), timed with the step model of the flow (`step_model`, the one the stage `remap` of `synthesize` uses: the delay of each arc at its gain, an ideal buffer tree on a net above the gain target) with the constraints of the design and no wire; the tables at the real loads of a netlist with no buffer trees and no sizing read several ns too slow on the late paths. Each adder region reads from it the arrival at its operand role nets and the required time and load at its result role nets. Each candidate of the region, at most `datapath.max_candidates` of the catalogue of prefix graphs (the Pareto set by levels, fanout, tracks and cells, with Brent-Kung always in, and the minimum-size graphs of fanout 4, 8 and 16), and with `datapath.corners` the Sklansky and the Kogge-Stone graph besides them, is built alone, mapped as the stage `map` maps and timed by the netlist timer with those times at its operands and results. The region takes the candidate of least area that meets every required time, else the one with the best worst slack, ties by area and then by the order of the catalogue. A region without a constraint takes the smallest candidate. With `datapath.profile` a region that misses a required time with every one of them also gets prefix graphs built for the arrival times of its operand bits, up to `datapath.profile_max_width` positions: the best of them by the same map and timer joins its candidates as `profile`. Both knobs are off by default.\n\n\
            The regions are chosen against times that assume the others stay as they are, so the architecture a region has competes with its candidates, timed the same way, and a judgement follows with no second trial map: a region that moved to an architecture with more levels than the one it had goes back when its slack at the results in the estimate, less what the move costs in the ranking (the difference of the two ranks, timed alone at the same boundary times), is negative. The regions that change are rebuilt in one batch: the new adders are built in the Bit IR with the region tag, with `run.self_check` on, each is compared with the region it replaces by simulation on the operand role nodes (all zeros, all ones, full propagate, a carry generated or killed at each bit, and random patterns; a difference is `SYN1401` and the design is as it was), the readers of the old results move to the new ones and the old gates are removed. A region whose boundary is not intact is left as lowered and counted by reason (`SYN1402`): the boundary check requires that every gate of the region reads only gates of the region, operand role nodes or constants, and that the logic outside reads only its sum and carry-out role nodes. An operand bit whose signal nothing reads has no role any more (`SYN0923`); with `datapath.pruned_operands` (off by default) the region is read with a constant 0 at that bit, since no result depends on it, and without it the region is left as lowered. Two adders with equal operand bits share gates, so the gates of one read gates of the other; with `datapath.shared_gates` (on by default) both are regions the step chooses for when the shared gates depend only on the operands of the region that reads them and only gates of adder regions read them: a rebuilt region leaves the gates of the other region and keeps its own gates that the other still reads.\n\n\
            With `datapath.tree` (off by default) the pass `tree_arrival` runs first: every sum region (the partial products and counters of a multiplier or of a sum of three or more terms) whose record names its addends and whose boundary is intact gets its counter tree built again from the arrival times of its bits in a trial map of its own (the three greedy choices of the Three Dimensional Method: the earliest bits meet the first counters, the latest signal of a full adder its fastest pin, with the delays of the full adder, half adder and AND cells of the library in ps), closed by the adder of the table as the lowering does. A region is rebuilt only when the rows of its planned tree are ready strictly earlier than those of the Dadda tree it has, both timed in that model on the same arrivals (the latest row first, then the sum over the columns of the later row); the output `tree` gives both times of each region. Each rebuilt region is compared with the one it replaces as a rebuilt adder is (`SYN1415`, `SYN1416`), the regions left as lowered are counted by reason (`SYN1417`), a counter the library has no cell for is timed as the gates it is built of (`SYN1418`), and a library with no timed XOR, AND or OR cell plans no tree (`SYN1419`). The plan of each rebuilt region is kept in the design (the extension `tree_arrival`). The adder choice then times the rows the new trees give.\n\n\
            The command fails on any error and leaves the design as it was. It does not map the design: the stage `map` does, from the Bit IR this step leaves.",
        )
        .with_see_also(&["synthesize", "io.read_sdc"])
        .with_diagnostics(&[
            "SYN0001", "SYN0006", "SYN1401", "SYN1402", "SYN1403", "SYN1404", "SYN1405", "SYN1406", "SYN1407", "SYN1408", "SYN1409", "SYN1410", "SYN1411", "SYN1412", "SYN1413", "SYN1414", "SYN1415", "SYN1416", "SYN1417", "SYN1418", "SYN1419", "APP1450", "OPT0154", "OPT0155", "OPT0289", "OPT0290", "OPT0235", "OPT0236", "OPT0237", "TIM0828", "APP1439", "TIM0824",
        ])
        .with_undoable(true)
        .with_cancellable(true)
        .with_phases(&["estimate", "rank", "profile", "judge", "rebuild"])
        .with_optional_phases(&[
            "plan", "verify", "trial_map", "trial_remap", "trial_time", "region_gates", "bounds", "grow",
            "import", "cover", "splice", "flops", "flop_price", "demands", "cuts", "pairs",
            "candidates", "flow", "references", "emit", "write", "check", "size", "sync",
            "recover", "unit_boundary", "unit_remap", "unit_time",
        ])
        .with_summary(&["synth.datapath.sites", "synth.datapath.chosen"])
        .with_facts(
            contract("synth.datapath").requires,
            contract("synth.datapath").provides,
            contract("synth.datapath").invalidates,
        )
    }

    fn run(&self, ctx: &mut Ctx, _: DatapathParams) -> Result<Datapath, Diagnostic> {
        ctx.env.job.check()?;
        // The pipeline of the step may leave the pass out; then nothing is chosen and every
        // count is 0.
        let plan = ctx
            .env
            .pipeline_plan(&[TreeArrival::META.name, DatapathPass::META.name]);
        // The counter trees first, so that the choice of the adders times the rows they give.
        let tree = if plan.has(TreeArrival::META.name) {
            rebuild_trees_of(&mut ctx.env, &mut ctx.db)?
        } else {
            sc_opt::datapath::tree::TreeOut::default()
        };
        let mut out = if plan.has(DatapathPass::META.name) {
            choose_architectures(&mut ctx.env, &mut ctx.db)?
        } else {
            Datapath::default()
        };
        out.tree = tree;
        metrics(ctx, &out);
        Ok(out)
    }
}
