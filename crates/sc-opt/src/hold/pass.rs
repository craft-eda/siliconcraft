//! The pass `repair_hold` on a netlist, on the contract of `craft-pass`: the body of `rounds.rs`
//! on the database and the environment of the runner, so `pass.run` on a netlist text, the
//! phase `hold` of `optimize` and the tests call the same code.

use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_kernel::{Cx, Env};
use craft_pass::{CheckKind, IrKind, Pass, PassMeta};
use sc_synth::NetlistSubject;

use crate::buffering::undo_commits;

use super::report::RepairTimingOut;
use super::rounds::{HoldParams, body};

/// The pass that repairs the hold slack of a placed netlist by delay buffers on the sink pins of
/// the violating endpoints, then register sizing, and takes out surplus buffers it inserted.
#[derive(Debug, Default)]
pub struct RepairHold {
    /// What the run is asked for: the placement of the changed cells and the round limit.
    pub params: HoldParams,
    /// Whether the caller has noted the scenario the timer uses already (a command notes it
    /// before its facts are checked).
    pub scenario_noted: bool,
    /// What the last run did.
    pub out: RepairTimingOut,
}

impl RepairHold {
    /// The description of the pass. Its check is exempt: a delay buffer is the identity, a
    /// resize keeps the function of the cell, and `run.self_check` runs the independent check of
    /// every edit (`OPT0004`) and of the removal of surplus buffers.
    pub const META: PassMeta = PassMeta::new(
        "repair_hold",
        "Repair the hold slack of a placed netlist by minimum padding: delay buffers on the sink pins of the violating endpoints, register sizing, and the removal of surplus buffers",
        IrKind::Netlist,
    )
    .with_parts(&[Fact::Netlist, Fact::Placed], &[Fact::Netlist])
    .with_knobs(&[
        "opt",
        "opt.buffer",
        "opt.repair_timing",
        "synth",
        "run.self_check",
        "map",
        "timing",
        "wire",
        "kernel.backend.sta",
    ])
    .with_codes(&[
        "OPT0002", "DB0225", "OPT0004", "OPT0044", "OPT0052", "OPT0061", "OPT0062",
        "OPT0063", "OPT0064", "OPT0065", "OPT0066", "OPT0306", "OPT0067", "OPT0068", "OPT0070", "OPT0090",
        "OPT0091", "APP1426", "TIM0108", "PLC0601", "PLC0602", "PLC0603", "PLC0604", "PLC0610", "PLC0611", "KRN0002", "KRN0003",
    ])
    .with_phases(&["repair"])
    .with_facts(
        &[Fact::Library, Fact::Netlist, Fact::Constraints, Fact::Placed],
        &[],
        &[Fact::Legal, Fact::Parasitics, Fact::GlobalRouted],
    )
    .with_check(CheckKind::Exempt {
        reason: "a delay buffer is the identity and a resize keeps the function of the cell, and run.self_check checks each edit independently",
    });
}

impl Pass<NetlistSubject> for RepairHold {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(&mut self, subject: &mut NetlistSubject, env: &mut Env) -> Result<(), Diagnostic> {
        self.out = RepairTimingOut::default();
        let mut an = craft_kernel::take(env);
        let mut cx = Cx {
            db: subject.db_mut(),
            env,
        };
        if !self.scenario_noted {
            sc_timing::ctx::note_first_scenario_in(&mut cx, "repair_hold");
        }
        let mut commits = 0_u32;
        let r = match body(&mut cx, &mut an, &self.params, &mut commits) {
            Ok(o) => Ok(o),
            Err(e) => Err(undo_commits(&mut cx, commits, e)),
        };
        self.out = craft_kernel::put_back(cx.env, an, r)?;
        Ok(())
    }
}
