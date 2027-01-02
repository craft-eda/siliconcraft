//! The `uniquify` stage of `synthesize`: gives every module exactly one instance.
//!
//! The pass is [`sc_synth::Uniquify`]; the stage body is the subject, the pass and the output.
//! A design where every module has one instance returns before the pass runs: no clone, no
//! transaction, the epoch stays.
//!
//! A design with shared modules is decided once (`decide`): the stage makes copies only when
//! the shared modules are not all blocks, a later stage needs copies (`scan`, the logical
//! buffering, more than one scenario, no library set, the setup repair of the stage `buffer`,
//! the trial placement file `def_out`, the buffered timing model, `copy_blocks`) or the block
//! constraints and the port-time exchange refuse the design (`sc_opt::units::falls_back`). Otherwise the blocks stay shared and the later
//! stages run on them as units: the stage makes no copy, no transaction, and the epoch stays.
//! The stage keeps the power intent, as its meta says (`with_keeps_power_intent`).

use craft_api::command::{Command, CommandKind, CommandMeta, Stability};
use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_api::knob::Knobs as _;
use craft_core::names::NameLookup as _;
use craft_kernel::Ctx;
use craft_pass::run_pass;
use sc_synth::{Uniquify, UniquifyRefinement, needs_copies, with_subject};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The parameters of the `uniquify` stage of `synthesize`: none.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DesignUniquifyParams {}

/// What the stage learns from `synthesize` besides its own parameters: the choices that force
/// copies.
#[derive(Clone, Copy, Debug, Default)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "one flag for each choice of the step that forces copies"
)]
pub(crate) struct UniquifyContext {
    /// `scan` is on: the stage `scan` stitches a chain through each instance.
    pub scan: bool,
    /// `buffering` is `logical`: the logical trees have no unit mode.
    pub logical: bool,
    /// `def_out` is given: the trial placement is written for the flat design, whose cells
    /// are named by instance, so each instance needs its own module.
    pub def_out: bool,
    /// `copy_blocks` is given: a caller that runs the stage `buffer` later asks for copies.
    pub copy_blocks: bool,
}

/// A block that stays shared: the module and the number of its instances.
#[derive(Debug, Serialize, JsonSchema, PartialEq, Eq)]
pub(crate) struct KeptUnit {
    /// The name of the module.
    pub module: String,
    /// The number of its instances.
    pub instances: u64,
}

/// The output of the `uniquify` stage of `synthesize`.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct DesignUniquified {
    /// The number of module copies made.
    pub copies: u32,
    /// The number of blocks in `units`. Absent when no block stays shared.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocks_units: Option<u32>,
    /// The blocks that stay shared and are read as units by the later stages, ascending by module. Empty when the stage made copies or the design shares no module.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub units: Vec<KeptUnit>,
    /// Why the stage made copies of a design with shared modules: the code and message of the refusal, or the choice that needs copies. Absent when it made none or no module is shared.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The statistics of the netlist after the command: `netlist.*` counts every module instance, a module instantiated `n` times counts `n` times; `netlist.ports` are the ports of the top module and `netlist.instance_pins` leave out power and ground pins. Absent when no library is loaded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub netlist: Option<sc_synth::stats::NetlistStats>,
}

pub(crate) struct UniquifyCmd;

impl Command<Ctx> for UniquifyCmd {
    type Params = DesignUniquifyParams;
    type Output = DesignUniquified;

    /// Keeps the power intent: the hook of the record follows the copies, and `check_change` refuses a change that would lose names.
    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "uniquify",
            "Give every module exactly one instance",
            CommandKind::Mutation,
            Stability::Experimental,
            &[
                "synth.self_check_patterns",
                "run.self_check",
                "opt.buffer",
                "timing",
                "wire",
            ],
            &[],
        )
        .with_keeps_power_intent()
        .with_description(
            "Copies each module that is instantiated more than once, so that every module reached from the top has exactly one instance. The instance with the lowest ID keeps the original module. The other instances get a copy named `<name>_<k>`. A copy is a module of its own: a block that was instantiated several times is several blocks after the stage, and the later stages (`remap`, `ties`, `scan`, `buffer`) may change each copy for its own context, so copies may differ.\n\n\
            The stage runs after `map` in every `synthesize`. A design in which every module already has one instance is not touched, and the stage reports zero copies.\n\n\
            A module that several instances share stays shared when each such module is a block (`design.block`), no block lies in another block, and the block constraints and the exchange of the port times carry the design: the stage then makes no copy, reports the blocks in `units` gives the note `APP1474` (and `TIM0845` with the number of port bits that are constant in some instance and are timed as free inputs), and the later stages edit and time each block once. In every other case the stage makes the copies and gives the note `APP1473` with the reason, which is also the output `reason`: a refusal (`OPT0235`, `OPT0237`, or the code of the constraints or the exchange), `scan` on, `buffering` or `opt.buffer.topology` `logical`, more than one scenario, no library set, `opt.buffer.setup` on, `def_out` given, `timing.buffered` `on`, or `copy_blocks` given.\n\n\
            The command can be undone. It invalidates `placed`, `legal` and `parasitics`, because the copies are new objects. The statistics in the output count every module instance, and `logic_depth` is the largest depth of one module: paths that cross a module boundary are not followed.",
        )
        .with_see_also(&["io.read_verilog", "db.stats"])
        .with_optional_phases(&["unit_check", "unit_boundary"])
        .with_diagnostics(&["APP1473", "APP1474", "DB0013", "PWI0004", "PWI0005", "PWI0006", "PWI0007", "PWI0008", "PWI0009", "PWI0013", "SYN1601", "SYN1602", "SYN1603", "SYN1604", "SYN1607", "TIM0845"])
        .with_undoable(true)
        .with_facts(
            &[Fact::Netlist],
            &[],
            &[Fact::Placed, Fact::Legal, Fact::Parasitics, Fact::GlobalRouted],
        )
    }

    fn run(&self, ctx: &mut Ctx, _: DesignUniquifyParams) -> Result<DesignUniquified, Diagnostic> {
        run_with(ctx, UniquifyContext::default())
    }
}

/// The decision of the stage for a design with shared modules.
enum Decision {
    /// The blocks stay shared: the definitions of the units and the port bits that are timed
    /// as free inputs.
    Units(Vec<craft_core::id::ModuleId>, usize),
    /// The stage makes the copies, for this reason.
    Copies(String),
}

/// Decides between units and copies: the refusals of the block definitions, the choices that
/// need copies, then one build of the units in the gain regime (dropped at once).
fn decide(ctx: &Ctx, cx: UniquifyContext) -> Result<Decision, Diagnostic> {
    let snap = ctx.db.snapshot();
    let defs = match sc_synth::block_units(&snap.design) {
        Ok(defs) => defs,
        Err(r) => {
            let n = sc_opt::units::refusal_note(&r);
            return Ok(Decision::Copies(format!(
                "{}: {}",
                n.code().as_str(),
                n.message
            )));
        }
    };
    let topology = sc_opt::OptBufferKnobs::from_values(&ctx.env.knobs)?.topology;
    let timing = sc_timing::TimingKnobs::from_values(&ctx.env.knobs)?;
    let setup = sc_opt::OptBufferKnobs::from_values(&ctx.env.knobs)?.setup;
    let forced = forced_reason(cx, &topology, setup, timing.buffered == "on");
    let scenarios = craft_db::scenarios::effective(
        &snap.design.scenarios,
        &snap.design.corners,
        &snap.design.constraints,
    )
    .len();
    let forced = forced.or_else(|| design_forced(scenarios, snap.design.libs.is_some()));
    if let Some(r) = forced {
        return Ok(Decision::Copies(r.to_owned()));
    }
    let _phase = ctx.env.live.phase("unit_check");
    match sc_opt::units::Units::build(&ctx.env, &ctx.db, &defs, false) {
        Ok(u) => Ok(Decision::Units(defs, u.free_constants)),
        Err(e) if sc_opt::units::falls_back(&e) => Ok(Decision::Copies(format!(
            "{}: {}",
            e.code().as_str(),
            e.message
        ))),
        Err(e) => Err(e),
    }
}

/// The choice of the step that needs a module for each instance, if any.
fn forced_reason(
    cx: UniquifyContext,
    topology: &str,
    setup: bool,
    buffered: bool,
) -> Option<&'static str> {
    if cx.scan {
        Some(
            "`scan` is on, and each instance of a block gets its own scan chain, so each needs a module of its own",
        )
    } else if cx.logical {
        Some(
            "`buffering` is `logical`, which builds the trees of each instance on its own and has no unit mode",
        )
    } else if topology == "logical" {
        Some(
            "`opt.buffer.topology` is `logical`, which builds the trees of each instance on its own and has no unit mode",
        )
    } else if setup {
        Some(
            "`opt.buffer.setup` is on, and the setup repair of the stage `buffer` sizes each instance for its own wires, so each needs a module of its own",
        )
    } else if cx.def_out {
        Some(
            "`def_out` is given, and the trial placement file names the cells of each instance, so each needs a module of its own",
        )
    } else if buffered {
        Some("`timing.buffered` is `on`, and the buffered-net model has no unit mode")
    } else if cx.copy_blocks {
        Some("`copy_blocks` is given, so each instance of a block gets a module of its own")
    } else {
        None
    }
}

/// The reason in the design itself: more than one scenario, or no library set.
fn design_forced(scenarios: usize, has_libs: bool) -> Option<&'static str> {
    if scenarios > 1 {
        Some("the design has more than one scenario, and the units time the first scenario only")
    } else if !has_libs {
        Some("the design has no library set to time the blocks with")
    } else {
        None
    }
}

/// The body of the stage with the choices of `synthesize` that force copies.
pub(crate) fn run_with(ctx: &mut Ctx, cx: UniquifyContext) -> Result<DesignUniquified, Diagnostic> {
    // Copies are made under the top, so a design without one is refused before anything else,
    // as the copy itself would refuse it.
    if ctx.db.snapshot().design.top.is_none() {
        return Err(craft_db::DbError::NoTop.into());
    }
    // The pipeline of the step may leave the pass out, and a design where every module has one
    // instance has nothing to copy: no clone, no transaction.
    if !ctx
        .env
        .pipeline_plan(&[Uniquify::META.name])
        .has(Uniquify::META.name)
        || !needs_copies(&ctx.db.snapshot().design)
    {
        return Ok(DesignUniquified {
            copies: 0,
            blocks_units: None,
            units: Vec::new(),
            reason: None,
            netlist: sc_synth::stats::netlist_stats(&ctx.db),
        });
    }
    let reason = match decide(ctx, cx)? {
        Decision::Units(defs, free) => {
            let snap = ctx.db.snapshot();
            let d = &snap.design;
            let counts = sc_opt::units::definition_instance_counts(d);
            let units: Vec<KeptUnit> = defs
                .iter()
                .filter(|m| counts.get(m).copied().unwrap_or(0) > 1)
                .map(|m| KeptUnit {
                    module: d.name(*d.modules.name.get(m.raw())).to_owned(),
                    instances: u64::from(counts[m]),
                })
                .collect();
            ctx.env.emit(Diagnostic::new(
                crate::codes::UNIQUIFY_UNITS_KEPT,
                format!(
                    "{} blocks kept as units: {}",
                    units.len(),
                    units
                        .iter()
                        .map(|u| format!("`{}` ({} instances)", u.module, u.instances))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            ));
            if free > 0 {
                ctx.env.emit(Diagnostic::new(
                    sc_timing::codes::BLOCK_CONSTANT_FREE,
                    format!(
                        "{free} port bits of the blocks are constant in some instance and are timed as free inputs"
                    ),
                ));
            }
            return Ok(DesignUniquified {
                copies: 0,
                blocks_units: Some(u32::try_from(units.len()).unwrap_or(u32::MAX)),
                units,
                reason: None,
                netlist: sc_synth::stats::netlist_stats(&ctx.db),
            });
        }
        Decision::Copies(r) => r,
    };
    ctx.env.emit(Diagnostic::new(
        crate::codes::UNIQUIFY_COPIES_MADE,
        format!("copies made because {reason}"),
    ));
    let mut pass = Uniquify::default();
    // The database is lent to the subject for the run and is back in place whatever
    // happens, a panic included.
    let env = &mut ctx.env;
    with_subject(&mut ctx.db, |subject| {
        run_pass(env, &mut pass, subject, &UniquifyRefinement)
    })?;
    Ok(DesignUniquified {
        copies: pass.copies,
        blocks_units: None,
        units: Vec::new(),
        reason: Some(reason),
        netlist: sc_synth::stats::netlist_stats(&ctx.db),
    })
}

#[cfg(test)]
mod tests {
    use super::{DesignUniquified, KeptUnit, UniquifyContext, design_forced, forced_reason};
    use craft_db::Db;

    /// Without a library there are no statistics, and the output of a step leaves the object out.
    #[test]
    fn uniquify_output_leaves_out_missing_statistics() {
        let out = DesignUniquified {
            copies: 0,
            blocks_units: None,
            units: Vec::new(),
            reason: None,
            netlist: sc_synth::stats::netlist_stats(&Db::new()),
        };
        assert_eq!(
            serde_json::to_value(&out).unwrap(),
            serde_json::json!({"copies": 0})
        );
    }

    /// The units and the reason are in the output when set, with the names the metrics read.
    #[test]
    fn uniquify_output_has_the_units_and_the_reason() {
        let kept = DesignUniquified {
            copies: 0,
            blocks_units: Some(1),
            units: vec![KeptUnit {
                module: "adder".into(),
                instances: 3,
            }],
            reason: None,
            netlist: None,
        };
        assert_eq!(
            serde_json::to_value(&kept).unwrap(),
            serde_json::json!({"copies": 0, "blocks_units": 1, "units": [{"module": "adder", "instances": 3}]})
        );
        let copied = DesignUniquified {
            copies: 2,
            blocks_units: None,
            units: Vec::new(),
            reason: Some("TIM0838: x".into()),
            netlist: None,
        };
        assert_eq!(
            serde_json::to_value(&copied).unwrap(),
            serde_json::json!({"copies": 2, "reason": "TIM0838: x"})
        );
    }

    fn why(cx: UniquifyContext, topology: &str, setup: bool, buffered: bool) -> String {
        forced_reason(cx, topology, setup, buffered)
            .unwrap_or("none")
            .to_owned()
    }

    /// Each choice that needs a module for each instance has its own named reason, and a run
    /// with none of them has no reason.
    #[test]
    fn each_forcing_choice_has_its_own_reason() {
        let none = UniquifyContext::default();
        assert_eq!(why(none, "placed", false, false), "none");
        let scan = UniquifyContext { scan: true, ..none };
        assert!(why(scan, "placed", false, false).contains("`scan` is on"));
        let logical = UniquifyContext {
            logical: true,
            ..none
        };
        assert!(why(logical, "placed", false, false).contains("`buffering` is `logical`"));
        assert!(why(none, "logical", false, false).contains("`opt.buffer.topology` is `logical`"));
        assert!(why(none, "placed", true, false).contains("`opt.buffer.setup` is on"));
        let def = UniquifyContext {
            def_out: true,
            ..none
        };
        assert!(why(def, "placed", false, false).contains("`def_out` is given"));
        assert!(why(none, "placed", false, true).contains("`timing.buffered` is `on`"));
        let copy = UniquifyContext {
            copy_blocks: true,
            ..none
        };
        assert!(why(copy, "placed", false, false).contains("`copy_blocks` is given"));
    }

    /// Several scenarios and no library set force copies; one scenario with a library does not.
    #[test]
    fn several_scenarios_and_no_library_set_force_copies() {
        assert_eq!(design_forced(1, true), None);
        assert!(
            design_forced(2, true)
                .unwrap()
                .contains("more than one scenario")
        );
        assert!(design_forced(1, false).unwrap().contains("no library set"));
        assert!(
            design_forced(3, false)
                .unwrap()
                .contains("more than one scenario")
        );
    }
}
