//! `timing.scenarios`: declares the scenarios of the design, each a corner, a mode and the
//! checks it covers.
//!
//! The command only stores them (`Txn::set_scenarios`); the checks of the names are the ones
//! of `sc_db::scenarios::check`, so an unknown corner or mode is an error here.

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Registry as _, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_db::ScenarioDef;
use sc_kernel::Ctx;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::registry::Registry;

pub(super) fn add(reg: &mut Registry) {
    reg.add(Box::new(ScenariosCmd));
}

/// A check a scenario covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Check {
    /// The setup check, on the late side.
    Setup,
    /// The hold check, on the early side.
    Hold,
}

/// One scenario of `timing.scenarios`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ScenarioSpec {
    /// The name of the scenario. Unique and not empty.
    pub name: String,
    /// The name of a corner of the design (`lib.load`).
    pub corner: String,
    /// The name of a mode of the constraints (the `mode` of `io.read_sdc`), or `default` when
    /// no constraint file is read.
    pub mode: String,
    /// The checks the scenario covers: `setup`, `hold` or both. Not empty.
    pub checks: Vec<Check>,
}

/// The parameters of `timing.scenarios`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ScenariosParams {
    /// The scenarios, in the order they are analysed. They replace the ones declared before;
    /// an empty list returns the design to its one implicit scenario.
    pub scenarios: Vec<ScenarioSpec>,
}

/// One scenario as declared.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ScenarioOut {
    /// The name of the scenario.
    pub name: String,
    /// The corner.
    pub corner: String,
    /// The mode.
    pub mode: String,
    /// The checks the scenario covers: `setup` before `hold`.
    pub checks: Vec<Check>,
}

/// The output of `timing.scenarios`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ScenariosOut {
    /// The scenarios now declared, in declaration order.
    pub scenarios: Vec<ScenarioOut>,
}

struct ScenariosCmd;

impl Command<Ctx> for ScenariosCmd {
    type Params = ScenariosParams;
    type Output = ScenariosOut;

    /// Keeps the power intent: it declares scenarios only; no cell or net changes.
    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "timing.scenarios",
            "Declare the scenarios: a corner, a mode and the checks each covers",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_keeps_power_intent()
        .with_description(
            "Declares the scenarios of the design. A scenario is a corner (a library set of `lib.load`), a mode (the constraint files of one `mode` of `io.read_sdc`) and the checks it covers: `setup` (the late side), `hold` (the early side) or both. The list replaces the one declared before, and an empty list removes it.\n\n\
            Without a declaration the design has one implicit scenario: the first corner, the mode `default` (or the only mode, when the constraints have one other mode), setup and hold.\n\n\
            A scenario that names a corner or a mode the design does not have is an error (`DB0215`, `DB0216`), as are a repeated or empty name (`DB0217`, `DB0218`) and a scenario with no check (`DB0219`). The command stores the declaration and changes nothing else. It can be undone.",
        )
        .with_examples(const { &[
            Example::flow(
                "Declare one scenario for the loaded corner",
                r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "scenarios"
command = "timing.scenarios"
params = { scenarios = [{ name = "tt_default", corner = "tt", mode = "default", checks = ["setup", "hold"] }] }
"#,
            ),
        ]})
        .with_see_also(&["lib.load", "io.read_sdc"])
        .with_diagnostics(&["DB0215", "DB0216", "DB0217", "DB0218", "DB0219"])
        .with_undoable(true)
        .with_facts(&[Fact::Library], &[], &[])
        .with_plain_strings(&["scenarios[].name", "scenarios[].corner", "scenarios[].mode"])
    }

    fn run(&self, ctx: &mut Ctx, p: ScenariosParams) -> Result<ScenariosOut, Diagnostic> {
        let defs: Vec<ScenarioDef> = p
            .scenarios
            .iter()
            .map(|s| ScenarioDef {
                name: s.name.clone(),
                corner: s.corner.clone(),
                mode: s.mode.clone(),
                setup: s.checks.contains(&Check::Setup),
                hold: s.checks.contains(&Check::Hold),
            })
            .collect();
        let out = ScenariosOut {
            scenarios: defs
                .iter()
                .map(|s| ScenarioOut {
                    name: s.name.clone(),
                    corner: s.corner.clone(),
                    mode: s.mode.clone(),
                    checks: [(s.setup, Check::Setup), (s.hold, Check::Hold)]
                        .into_iter()
                        .filter_map(|(on, c)| on.then_some(c))
                        .collect(),
                })
                .collect(),
        };
        let mut t = ctx.db.begin();
        t.set_scenarios(defs)?;
        let _ = t.commit("timing.scenarios");
        Ok(out)
    }
}
