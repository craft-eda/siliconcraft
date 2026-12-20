//! The `uniquify` stage of `synthesize`: gives every module exactly one instance.
//!
//! The pass is [`sc_synth::Uniquify`]; the stage body is the subject, the pass and the output.
//! A design where every module has one instance returns before the pass runs: no clone, no
//! transaction, the epoch stays.
//! The stage keeps the power intent, as its meta says (`with_keeps_power_intent`).

use sc_api::command::{Command, CommandKind, CommandMeta, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_kernel::Ctx;
use sc_pass::run_pass;
use sc_synth::{Uniquify, UniquifyRefinement, needs_copies, with_subject};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The parameters of the `uniquify` stage of `synthesize`: none.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DesignUniquifyParams {}

/// The output of the `uniquify` stage of `synthesize`.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct DesignUniquified {
    /// The number of module copies made.
    pub copies: u32,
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
            &["synth.self_check_patterns", "run.self_check"],
            &[],
        )
        .with_keeps_power_intent()
        .with_description(
            "Copies each module that is instantiated more than once, so that every module reached from the top has exactly one instance. The instance with the lowest ID keeps the original module. The other instances get a copy named `<name>_<k>`. A copy is a module of its own: a block that was instantiated several times is several blocks after the stage, and the later stages (`remap`, `ties`, `scan`, `buffer`) may change each copy for its own context, so copies may differ.\n\n\
            The stage runs after `map` in every `synthesize`. A design in which every module already has one instance is not touched, and the stage reports zero copies.\n\n\
            The command can be undone. It invalidates `placed`, `legal` and `parasitics`, because the copies are new objects. The statistics in the output count every module instance, and `logic_depth` is the largest depth of one module: paths that cross a module boundary are not followed.",
        )
        .with_see_also(&["io.read_verilog", "db.stats"])
        .with_diagnostics(&["DB0013", "PWI0004", "PWI0005", "PWI0006", "PWI0007", "PWI0008", "PWI0009", "PWI0013", "SYN1601", "SYN1602", "SYN1603", "SYN1604", "SYN1607"])
        .with_undoable(true)
        .with_facts(
            &[Fact::Netlist],
            &[],
            &[Fact::Placed, Fact::Legal, Fact::Parasitics, Fact::GlobalRouted],
        )
    }

    fn run(&self, ctx: &mut Ctx, _: DesignUniquifyParams) -> Result<DesignUniquified, Diagnostic> {
        // Copies are made under the top, so a design without one is refused before anything else,
        // as the copy itself would refuse it.
        if ctx.db.snapshot().design.top.is_none() {
            return Err(sc_db::DbError::NoTop.into());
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
                netlist: sc_synth::stats::netlist_stats(&ctx.db),
            });
        }
        let mut pass = Uniquify::default();
        // The database is lent to the subject for the run and is back in place whatever
        // happens, a panic included.
        let env = &mut ctx.env;
        with_subject(&mut ctx.db, |subject| {
            run_pass(env, &mut pass, subject, &UniquifyRefinement)
        })?;
        Ok(DesignUniquified {
            copies: pass.copies,
            netlist: sc_synth::stats::netlist_stats(&ctx.db),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::DesignUniquified;
    use sc_db::Db;

    /// Without a library there are no statistics, and the output of a step leaves the object out.
    #[test]
    fn uniquify_output_leaves_out_missing_statistics() {
        let out = DesignUniquified {
            copies: 0,
            netlist: sc_synth::stats::netlist_stats(&Db::new()),
        };
        assert_eq!(
            serde_json::to_value(&out).unwrap(),
            serde_json::json!({"copies": 0})
        );
    }
}
