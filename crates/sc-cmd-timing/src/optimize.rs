//! `optimize`: the one optimisation command. It picks, for a flow stage, which passes run
//! and in which order: unbuffer, trees, design rules, rebuffer, setup, hold, recovery. Every optimisation
//! stays its own pass (`sc_opt::buffering::RemoveBuffers`, `sc_opt::buffering::BufferTrees`,
//! `sc_opt::RepairDesign`, `sc_opt::buffering::Rebuffer`, the setup search `sc_opt::engine::RepairSetup`); this file is the
//! order and the report. A phase with no pass yet is a warning (`OPT0131`), never a silent
//! skip.

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_kernel::Ctx;
use sc_opt::RepairDesign;
use sc_opt::buffering::rebuffer::RebufferOut;
use sc_opt::buffering::{
    BufferOut, BufferTrees, Rebuffer, RemovalOut, RemoveBuffers, ScopeParam, Select,
};
use sc_opt::codes::{PHASE_NO_PASS, PHASE_PARAM_UNUSED, PHASES_EMPTY};
use sc_opt::engine::drv::{Counts, DrvOutcome};
use sc_opt::hooks::{PhaseFault, armed};
use sc_pass::{NoCheck, run_pass};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::timing_repair::{RepairTimingOut, RepairTimingParams};
use sc_opt::buffering::undo_commits;

pub(super) fn add(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>) {
    reg.add(Box::new(OptimizeCmd));
}

/// The flow stage whose preset of phases runs when `phases` is not given. Every stage runs
/// `design_rules` and `setup`; no preset names `unbuffer`, `trees`, `rebuffer`, `hold` or `recovery`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Stage {
    /// On the placement, before the clock tree: design rules, then setup.
    #[default]
    Placed,
    /// After the clock tree is built.
    PostCts,
    /// The last step before routing.
    Final,
}

/// One phase of the optimisation, in the order they run.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Phase {
    /// Take inserted buffers out: the pass `remove_buffers`.
    Unbuffer,
    /// Build the buffer trees of the nets `trees_select` chooses, on the committed placement:
    /// the pass `buffer_trees`.
    Trees,
    /// Slew, capacitance, fanout and length violations: the pass `repair_design`.
    DesignRules,
    /// Take the buffers out of every net and rebuild timing-driven trees on the committed
    /// placement: the pass `rebuffer`.
    Rebuffer,
    /// Setup violations: the legacy setup search of the engine.
    Setup,
    /// Hold violations. No pass yet.
    Hold,
    /// Area and power recovery. No pass yet.
    Recovery,
}

impl Phase {
    fn name(self) -> &'static str {
        match self {
            Phase::Unbuffer => "unbuffer",
            Phase::Trees => "trees",
            Phase::DesignRules => "design_rules",
            Phase::Rebuffer => "rebuffer",
            Phase::Setup => "setup",
            Phase::Hold => "hold",
            Phase::Recovery => "recovery",
        }
    }
}

impl Stage {
    /// The phases of the preset: only phases that have a pass.
    fn preset(self) -> &'static [Phase] {
        match self {
            Stage::Placed | Stage::PostCts | Stage::Final => &[Phase::DesignRules, Phase::Setup],
        }
    }
}

/// The parameters of `optimize`.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct OptimizeParams {
    /// The flow stage: its preset names the phases that run when `phases` is not given. Every
    /// stage runs `design_rules` and `setup`; no preset names `hold` or `recovery`, which have
    /// no pass.
    #[serde(default)]
    pub stage: Stage,
    /// The phases to run, instead of the preset of `stage`. They always run in the order
    /// `unbuffer`, `trees`, `design_rules`, `rebuffer`, `setup`, `hold`, `recovery`, whatever the order given; a phase given
    /// twice runs once. An empty list is `OPT0132`. `hold` and `recovery` have no pass yet and
    /// give `OPT0131`.
    #[serde(default)]
    pub phases: Option<Vec<Phase>>,
    /// For the phase `unbuffer`: which buffers it takes out, `marked` (the default) or `all`.
    #[serde(default)]
    pub unbuffer_scope: Option<ScopeParam>,
    /// For the phase `trees`: which nets get a tree, `threshold` (the default) or `stage`.
    #[serde(default)]
    pub trees_select: Option<Select>,
    /// Place the cells each pass inserted or resized, as `legalize_changed` of
    /// `opt.repair_design` does. In the phase `setup` the cells go to the nearest free sites
    /// with the window scope (the cells around them may move to make room, the repeaters and
    /// gates of a live clock tree are held; `OPT0119` once when the design is not legal at the
    /// start, and then no other cell moves), in a second commit of each pass, and the timer
    /// judges the pass on that placement, so a pass is kept or undone with its placement.
    /// After the last pass the whole placement is checked once (`OPT0117`). Not given or false:
    /// they stay where they are, for a later `place.legalize`.
    #[serde(default)]
    pub legalize_changed: bool,
}

/// The violations of the three classes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub(crate) struct DrvCounts {
    /// Pins over their slew limit.
    pub slew: u64,
    /// Drivers over their capacitance limit.
    pub cap: u64,
    /// Drivers over their fanout limit.
    pub fanout: u64,
}

/// What the design-rule phase did.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub(crate) struct DesignRulesOut {
    /// The violations at the start.
    pub start: DrvCounts,
    /// The violations at the end.
    pub end: DrvCounts,
    /// The nets that got an edit.
    pub nets: u64,
    /// The buffers inserted.
    pub buffers: u64,
    /// The drivers resized.
    pub resizes: u64,
    /// The levels of the timing graph walked.
    pub levels: u64,
    /// The waves that made an edit (each one syncs the timer once).
    pub syncs: u64,
    /// The segments the walk gave up.
    pub stalls: u64,
    /// The limits below what the strongest buffer meets.
    pub below: u64,
    /// The nets left for a load in another module of the net.
    pub left_module: u64,
    /// The nets left for a marked object.
    pub left_guard: u64,
}

/// What one phase did.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct PhaseOut {
    /// The phase.
    pub phase: Phase,
    /// Whether a pass ran. `false` for a phase with no pass yet (`OPT0131`).
    pub ran: bool,
    /// The phase `unbuffer`: what the removal took out and kept.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unbuffer: Option<RemovalOut>,
    /// The phase `trees`: what the tree step built.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trees: Option<BufferOut>,
    /// The design-rule phase.
    pub design_rules: Option<DesignRulesOut>,
    /// The phase `rebuffer`: the roots rebuffered, kept and skipped, and the levels.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rebuffer: Option<RebufferOut>,
    /// The setup phase: the figures of the setup search, its rounds and the placement of the
    /// cells it changed.
    pub setup: Option<RepairTimingOut>,
}

/// The output of `optimize`.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct OptimizeOut {
    /// The stage.
    pub stage: Stage,
    /// The phases in the order they ran.
    pub phases: Vec<PhaseOut>,
}

fn counts(c: Counts) -> DrvCounts {
    DrvCounts {
        slew: c.slew,
        cap: c.cap,
        fanout: c.fanout,
    }
}

fn design_rules_out(o: &DrvOutcome) -> DesignRulesOut {
    DesignRulesOut {
        start: counts(o.start),
        end: counts(o.end),
        nets: o.nets,
        buffers: o.buffers,
        resizes: o.resizes,
        levels: o.levels,
        syncs: o.syncs,
        stalls: o.stalls,
        below: o.below,
        left_module: o.left_module,
        left_guard: o.left_guard,
    }
}

/// Whether `optimize` itself raises the note of the first scenario. The passes of the phases
/// `trees` and `rebuffer` raise it themselves, the removal of `unbuffer` raises none, so the
/// command raises it only when no phase raises it and a phase needs it: the note comes once.
fn raises_scenario_note(phases: &[Phase]) -> bool {
    let self_noting = phases
        .iter()
        .any(|ph| matches!(ph, Phase::Trees | Phase::Rebuffer));
    !self_noting && phases.iter().any(|ph| !matches!(ph, Phase::Unbuffer))
}

/// The phases to run, in order, once each.
fn plan(p: &OptimizeParams) -> Result<Vec<Phase>, Diagnostic> {
    let mut v: Vec<Phase> = p
        .phases
        .clone()
        .unwrap_or_else(|| p.stage.preset().to_vec());
    if v.is_empty() {
        return Err(Diagnostic::new(
            PHASES_EMPTY,
            "`phases` is empty: name at least one of unbuffer, trees, design_rules, rebuffer, setup, hold and recovery, or leave it out for the preset of `stage`",
        ));
    }
    v.sort();
    v.dedup();
    for (given, phase, param) in [
        (
            p.unbuffer_scope.is_some(),
            Phase::Unbuffer,
            "unbuffer_scope",
        ),
        (p.trees_select.is_some(), Phase::Trees, "trees_select"),
    ] {
        if given && !v.contains(&phase) {
            return Err(Diagnostic::new(
                PHASE_PARAM_UNUSED,
                format!(
                    "`{param}` is given but the phase `{}` does not run; name it in `phases` or leave `{param}` out",
                    phase.name()
                ),
            ));
        }
    }
    if armed(PhaseFault::ReversePhases) {
        v.reverse();
    }
    Ok(v)
}

struct OptimizeCmd;

impl Command<Ctx> for OptimizeCmd {
    type Params = OptimizeParams;
    type Output = OptimizeOut;

    #[allow(
        clippy::too_many_lines,
        reason = "the metadata and the help text of the command, in one table"
    )]
    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "optimize",
            "Optimise the placed design for its flow stage: design rules, then setup, then hold and recovery, each its own pass",
            CommandKind::Mutation,
            Stability::Experimental,
            &[
                "opt",
                "opt.buffer",
                "opt.rebuffer",
                "opt.repair_design",
                "opt.repair_timing",
                "synth",
                "map",
                "run.self_check",
                "timing",
                "wire",
                "kernel.backend.sta",
            ],
            &[],
        )
        .with_description(
            "The one optimisation command of the placed flow. It only picks, for a flow stage, which passes run and in which order; each phase is its own pass and its own result. The phases run in a fixed order: `unbuffer`, `trees`, `design_rules`, `rebuffer`, `setup`, `hold`, `recovery`. `stage` gives a preset of the phases that have a pass: every stage runs design rules and setup, and no preset names unbuffer, trees, rebuffer, hold or recovery; a flow names `unbuffer`, `trees` and `rebuffer` in `phases`. `phases` names the phases instead; an empty list is `OPT0132`.\n\n\
            `unbuffer` runs the pass `remove_buffers` (`unbuffer_scope`: `marked`, the buffers a design-rule step inserted, or `all`, every plain buffer the guard leaves to the removal; its own independent check runs in every run). `trees` runs the pass `buffer_trees` on the committed placement (`trees_select`: `threshold`, the nets at `timing.hfn.threshold` load terminals, or `stage`, the nets one stage of the largest allowed buffer cannot carry): the trees and nothing else, no repair round and no resize; it needs a place for every cell (`OPT0071`) and for every connected port (`OPT0073`). `design_rules` runs the pass `repair_design`: the slew, capacitance, fanout and (with `opt.repair_design.max_wire_length_um`) length violations are repaired from the outputs to the inputs by fanout repeaters, driver resizes and buffers on the Steiner tree of each net, as the published resizer does. `rebuffer` runs the pass `rebuffer` on the committed placement, from the last level of the timing graph to the first: the buffers of each tree (the root net and the nets of the plain buffers that `remove_buffers` with scope `all` takes out below it) are taken out and the tree for the largest required time at the driver is built (the dynamic program of `opt.buffer.builder = vg` in mode `full`, over the Steiner tree of the driver and the leaves, with the delay-pruned buffer list), then a second tree that gives back part of that required time for less buffer width; the old, the best and the recovered tree are judged by the same model of a tree of stages and the one with the least width within the floor wins, so a tree that is already good stays as it is. The required time of a leaf is its late required time minus the late arrival at the root, per clock, edge and exception state. A tree with more than `opt.buffer.dp_sinks` leaves has its root planned with the sinks of least required time as terminals of their own and the other sinks in clusters (`opt.rebuffer.isolate`; off, the root keeps its tree). Clock nets, ideal nets, constant nets, nets with several drivers, a fixed or three-state driver and nets in a guarded module are left out and counted (`OPT0098`, `OPT0099`), and a tree with a buffer or net that `set_dont_touch` marks is left as it is (`OPT0090`). Each level is one barrier: its trees are planned in parallel, the old buffers are taken out in one transaction and the new trees built in a second, each checked with `run.self_check` on (`OPT0094`, `OPT0004`); new buffers are marked as inserted by a repair step and placed where the program puts them, not on a site. The result is the same at any thread count. `setup` runs the legacy setup search of the engine on the committed placement: the endpoints below the margin (`opt.repair_timing.setup_margin`) worst first, one edit per pass from the sequence unbuffer, Vt swap, size up, pin swap, buffer, clone and split, each pass kept when the worst slack, then the endpoint slack, rises, and a last gasp at the end. Both need a placed, uniquified design and constraints; the timer reads the knobs `timing.*` and `wire.*` as they are set.\n\n\
            `hold` and `recovery` have no pass yet, so no preset names them; when `phases` names one, the command says so with `OPT0131` and goes on with the other phases. The output has one entry per phase, with the figures of the pass that ran. Each phase opens its own phase of the live view (`unbuffer`, `trees`, `design_rules`, `rebuffer`, `setup`), with the `repair` phase of its pass inside the phases that have one. A failed or cancelled run takes back the commits of every phase, so the design is as it was before the command.",
        )
        .with_examples(const { &[Example::flow(
            "Repair the design rules and the setup slack of a small placed design",
            r#"[knobs]
"timing.wire" = "steiner"
"timing.hfn.threshold" = 2

[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "netlist"
command = "io.read_verilog"
params = { files = ["crates/sc-io/testdata/verilog/sky130_flat.v"] }

[[step]]
path = "constraints"
command = "io.read_sdc"
params = { files = ["crates/sc-app/help/data/flat.sdc"] }

[[step]]
path = "floorplan"
command = "floorplan.init"
params = { utilisation = 0.5, aspect_ratio = 1.0, core_margin_um = 2.0, site = "unithd", io_layers_horizontal = ["met3"], io_layers_vertical = ["met2"] }

[[step]]
path = "global"
command = "place.global"
params = { init = "center" }

[[step]]
path = "optimize"
command = "optimize"
params = {}
"#,
        ),
            Example::flow(
            "Rebuffer every net of a small placed design for timing",
            r#"[knobs]
"timing.wire" = "steiner"
"timing.hfn.threshold" = 2

[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "netlist"
command = "io.read_verilog"
params = { files = ["crates/sc-io/testdata/verilog/sky130_flat.v"] }

[[step]]
path = "constraints"
command = "io.read_sdc"
params = { files = ["crates/sc-app/help/data/flat.sdc"] }

[[step]]
path = "floorplan"
command = "floorplan.init"
params = { utilisation = 0.5, aspect_ratio = 1.0, core_margin_um = 2.0, site = "unithd", io_layers_horizontal = ["met3"], io_layers_vertical = ["met2"] }

[[step]]
path = "global"
command = "place.global"
params = { init = "center" }

[[step]]
path = "rebuffer"
command = "optimize"
params = { phases = ["rebuffer"] }
"#,
        )
        ] })
        .with_see_also(&["opt.repair_design", "opt.repair_timing", "place.legalize", "timing.report"])
        .with_analyses(&["timing"])
        .with_diagnostics(&[
            "OPT0003", "OPT0004", "OPT0025", "OPT0026", "OPT0027", "OPT0044", "OPT0090",
            "OPT0091", "APP1426", "OPT0117", "OPT0119", "OPT0123", "OPT0125", "OPT0126",
            "OPT0127", "OPT0128", "OPT0129", "OPT0130", "OPT0131", "OPT0132", "OPT0133", "KRN0002",
            "KRN0003",
            "OPT0039", "OPT0040", "OPT0041", "OPT0071", "OPT0072", "OPT0073", "OPT0088", "OPT0094",
            "OPT0095", "OPT0102", "OPT0103", "OPT0108", "OPT0109", "OPT0116", "OPT0001", "OPT0002",
            "OPT0010", "OPT0011", "OPT0012", "OPT0013", "OPT0021", "OPT0022", "OPT0023", "OPT0028",
            "OPT0029", "OPT0030", "OPT0096", "OPT0097", "OPT0098", "OPT0099", "OPT0100", "OPT0104",
            "OPT0105", "OPT0106", "OPT0107", "TIM0108", "TIM0401",
        ])
        .with_phases(&[])
        .with_optional_phases(&[
            "unbuffer", "trees", "rebuffer", "read", "plan", "strip", "remove", "verify", "commit", "classify", "design_rules", "setup", "repair", "build", "timing", "update", "paths", "stages",
            "rewrite", "resolve", "edit", "sync", "undo", "legalize",
        ])
        .with_progress(&[("repair", "rounds"), ("trees", "nets")])
        .with_cancellable(true)
        .with_undoable(true)
        .with_facts(
            &[Fact::Library, Fact::Netlist, Fact::Constraints, Fact::Placed],
            &[],
            &[Fact::Legal, Fact::Parasitics, Fact::GlobalRouted],
        )
    }

    fn run(&self, ctx: &mut Ctx, p: OptimizeParams) -> Result<OptimizeOut, Diagnostic> {
        let phases = plan(&p)?;
        if raises_scenario_note(&phases) {
            sc_timing::ctx::note_first_scenario(ctx, "optimize");
        }
        let start = ctx.db.history().len();
        match run_phases(ctx, &p, &phases) {
            Ok(o) => Ok(o),
            Err(e) => {
                // The phases that finished stay committed in the journal: take them all back.
                let n = ctx.db.history().len().saturating_sub(start);
                Err(undo_commits(
                    &mut ctx.cx(),
                    u32::try_from(n).unwrap_or(u32::MAX),
                    e,
                ))
            }
        }
    }
}

/// The phases in order. A phase that fails leaves its own edits undone (the pass restores the
/// netlist); the caller takes back the commits of the phases before it.
fn run_phases(
    ctx: &mut Ctx,
    p: &OptimizeParams,
    phases: &[Phase],
) -> Result<OptimizeOut, Diagnostic> {
    let mut out = OptimizeOut {
        stage: p.stage,
        phases: Vec::new(),
    };
    for &phase in phases {
        let mut o = PhaseOut {
            phase,
            ran: true,
            unbuffer: None,
            trees: None,
            design_rules: None,
            rebuffer: None,
            setup: None,
        };
        match phase {
            Phase::Unbuffer => {
                let _p = ctx.env.live.phase("unbuffer");
                let mut pass = RemoveBuffers {
                    scope: p.unbuffer_scope.unwrap_or_default(),
                    out: None,
                };
                let env = &mut ctx.env;
                sc_synth::with_subject(&mut ctx.db, |s| run_pass(env, &mut pass, s, &NoCheck))?;
                o.unbuffer = pass.out;
            }
            Phase::Trees => {
                let _p = ctx.env.live.phase("trees");
                let mut pass = BufferTrees {
                    select: p.trees_select.unwrap_or_default(),
                    out: None,
                };
                let env = &mut ctx.env;
                sc_synth::with_subject(&mut ctx.db, |s| run_pass(env, &mut pass, s, &NoCheck))?;
                o.trees = pass.out;
            }
            Phase::DesignRules => {
                let _p = ctx.env.live.phase("design_rules");
                let mut pass =
                    RepairDesign::from_knobs(&ctx.db, &ctx.env.knobs, p.legalize_changed)?;
                pass.label = "optimize";
                let env = &mut ctx.env;
                sc_synth::with_subject(&mut ctx.db, |s| run_pass(env, &mut pass, s, &NoCheck))?;
                o.design_rules = Some(design_rules_out(&pass.out));
            }
            Phase::Rebuffer => {
                let _p = ctx.env.live.phase("rebuffer");
                let mut pass = Rebuffer {
                    label: "optimize",
                    ..Rebuffer::default()
                };
                let env = &mut ctx.env;
                sc_synth::with_subject(&mut ctx.db, |s| run_pass(env, &mut pass, s, &NoCheck))?;
                o.rebuffer = Some(pass.out.unwrap_or_default());
            }
            Phase::Setup => {
                let _p = ctx.env.live.phase("setup");
                let sp = RepairTimingParams {
                    legalize_changed: p.legalize_changed,
                    ..RepairTimingParams::default()
                };
                o.setup = Some(crate::timing_repair::setup(ctx, &sp, "optimize")?);
            }
            Phase::Hold | Phase::Recovery => {
                o.ran = false;
                ctx.env.emit(Diagnostic::new(
                    PHASE_NO_PASS,
                    format!(
                        "the phase `{}` has no pass yet; it changed nothing",
                        phase.name()
                    ),
                ));
            }
        }
        out.phases.push(o);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(p: &OptimizeParams) -> Vec<&'static str> {
        plan(p).unwrap().into_iter().map(Phase::name).collect()
    }

    #[test]
    fn every_preset_names_only_phases_that_have_a_pass() {
        for stage in [Stage::Placed, Stage::PostCts, Stage::Final] {
            let p = OptimizeParams {
                stage,
                ..OptimizeParams::default()
            };
            assert_eq!(names(&p), ["design_rules", "setup"], "{stage:?}");
        }
    }

    #[test]
    fn given_phases_run_once_in_the_fixed_order() {
        let p = OptimizeParams {
            phases: Some(vec![Phase::Setup, Phase::DesignRules, Phase::Setup]),
            ..OptimizeParams::default()
        };
        assert_eq!(names(&p), ["design_rules", "setup"]);
    }

    #[test]
    fn no_phase_is_refused() {
        let p = OptimizeParams {
            phases: Some(Vec::new()),
            ..OptimizeParams::default()
        };
        let e = plan(&p).unwrap_err();
        assert_eq!(e.code().as_str(), "OPT0132");
        assert!(e.message.contains("`phases` is empty"), "{}", e.message);
    }

    #[test]
    fn the_scenario_note_comes_once() {
        use Phase::{DesignRules, Rebuffer, Setup, Trees, Unbuffer};
        assert!(raises_scenario_note(&[DesignRules, Setup]));
        assert!(!raises_scenario_note(&[Rebuffer]));
        assert!(!raises_scenario_note(&[Rebuffer, Setup]));
        assert!(!raises_scenario_note(&[DesignRules, Rebuffer, Setup]));
        assert!(!raises_scenario_note(&[Trees, Setup]));
        assert!(!raises_scenario_note(&[Unbuffer]));
        assert!(raises_scenario_note(&[Unbuffer, Setup]));
    }

    #[test]
    fn the_parameter_of_a_phase_that_does_not_run_is_refused() {
        let p = OptimizeParams {
            phases: Some(vec![Phase::Setup]),
            trees_select: Some(Select::Stage),
            ..OptimizeParams::default()
        };
        let e = plan(&p).unwrap_err();
        assert_eq!(e.code().as_str(), "OPT0133");
        assert!(e.message.contains("`trees_select`"), "{}", e.message);
        let p = OptimizeParams {
            phases: Some(vec![Phase::Unbuffer]),
            unbuffer_scope: Some(ScopeParam::All),
            ..OptimizeParams::default()
        };
        assert!(plan(&p).is_ok());
    }

    #[test]
    fn unknown_phase_is_refused_with_the_allowed_values() {
        let e = serde_json::from_value::<OptimizeParams>(serde_json::json!({"phases": ["power"]}))
            .unwrap_err()
            .to_string();
        assert!(e.contains("unknown variant `power`"), "{e}");
        for v in ["design_rules", "setup", "hold", "recovery"] {
            assert!(e.contains(&format!("`{v}`")), "{e}");
        }
    }
}
