//! `design.uniquify`: gives every module exactly one instance. It is also the `uniquify` stage of
//! `synthesize`.

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_kernel::Ctx;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub(super) fn add(reg: &mut dyn sc_api::command::Registry<Ctx>) {
    reg.add(Box::new(UniquifyCmd));
}

/// The parameters of `design.uniquify`: none.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DesignUniquifyParams {}

/// The output of `design.uniquify`.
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
            "design.uniquify",
            "Give every module exactly one instance",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_keeps_power_intent()
        .with_description(
            "Copies each module that is instantiated more than once, so that every module reached from the top has exactly one instance. The instance with the lowest ID keeps the original module. The other instances get a copy named `<name>_<k>`.\n\n\
            Use it before a step that needs a flat, unique netlist, such as timing. A design in which every module already has one instance is not changed, and the command reports zero copies.\n\n\
            The command can be undone. It invalidates `placed`, `legal` and `parasitics`, because the copies are new objects. The statistics in the output count every module instance, and `logic_depth` is the largest depth of one module: paths that cross a module boundary are not followed.",
        )
        .with_examples(const { &[
            Example::flow(
                "Copy a module that is used twice",
                r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "netlist"
command = "io.read_verilog"
params = { files = ["crates/sc-app/help/data/hier.v"] }

[[step]]
path = "uniquify"
command = "design.uniquify"
"#,
            ),
        ]})
        .with_see_also(&["io.read_verilog", "db.stats"])
        .with_diagnostics(&["DB0013", "PWI0004", "PWI0005", "PWI0006", "PWI0007", "PWI0008", "PWI0009", "PWI0013"])
        .with_undoable(true)
        .with_facts(
            &[Fact::Netlist],
            &[],
            &[Fact::Placed, Fact::Legal, Fact::Parasitics, Fact::GlobalRouted],
        )
    }

    fn run(&self, ctx: &mut Ctx, _: DesignUniquifyParams) -> Result<DesignUniquified, Diagnostic> {
        let before = ctx.db.snapshot();
        let mut t = ctx.db.begin();
        let copies = sc_db::uniquify(&mut t).map_err(Diagnostic::from)?;
        if copies > 0 {
            sc_power_intent::check_change(&before.design, t.design())?;
            for n in t.commit("design.uniquify").notes {
                ctx.env.emit(n);
            }
        }
        Ok(DesignUniquified {
            copies,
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
