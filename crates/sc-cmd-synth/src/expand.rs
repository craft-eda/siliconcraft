//! The `expand` stage of `synthesize`: shared content becomes one flat netlist after the map.
//!
//! The body is `design.flatten` (`sc_synth::flatten_design`): every instance of a module that
//! is no block is expanded into the top module, so the stages after the map see one netlist
//! and one hierarchy record. A design the map left flat (`hier.mode = flat`, the default) has
//! nothing to expand and is not changed. An instance of a block stays one cell; a block that
//! more than one instance uses gets one copy for each instance by the pass `uniquify`
//! (`UniquifyCmd`), because the timing and the scan chains need one instance for each module.
//! The stage keeps the power intent, as its meta says (`with_keeps_power_intent`).
//! A design that the stage `lower` copied with `hier.mode = shared` is recorded in `Tops` as expanded
//! in the same commit (`sc_synth::flatten_design`), so `synth.check` copies the golden side the
//! way the netlist is now: the modules that are left are the blocks.

use sc_api::command::{Command, CommandKind, CommandMeta, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_kernel::Ctx;
use schemars::JsonSchema;
use serde::Serialize;

use crate::uniquify::{DesignUniquified, DesignUniquifyParams, UniquifyCmd};

/// The parameters of the `expand` stage of `synthesize`: none.
#[derive(Debug, serde::Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ExpandParams {}

/// The output of the `expand` stage of `synthesize`.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct Expanded {
    /// Instances of modules that were expanded.
    pub scopes: u32,
    /// Cells added to the top module.
    pub cells: u32,
    /// Nets added to the top module.
    pub nets: u32,
    /// Instances of blocks that stay as one unit.
    pub kept: u32,
    /// Modules deleted.
    pub modules: u32,
    /// Copies made of blocks that more than one instance used.
    pub copies: u32,
    /// The statistics of the netlist after the stage. Absent when no library is loaded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub netlist: Option<sc_synth::stats::NetlistStats>,
}

pub(crate) struct ExpandCmd;

/// The number of live modules of the design.
fn live_modules(db: &sc_db::Db) -> usize {
    let snap = db.snapshot();
    let d = &snap.design;
    (0..d.modules.len())
        .filter(|&m| *d.modules.alive.get(m))
        .count()
}

impl Command<Ctx> for ExpandCmd {
    type Params = ExpandParams;
    type Output = Expanded;

    /// Keeps the power intent: the hook of the record follows the instance paths and the copies, and `check_change` refuses a change that would lose names.
    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "expand",
            "Expand the shared content into one flat netlist",
            CommandKind::Mutation,
            Stability::Experimental,
            &["run.self_check"],
            &[],
        )
        .with_keeps_power_intent()
        .with_description(
            "Moves every cell of every instance of a module that is no block into the top module, as `design.flatten` does, so that every stage after the technology map sees one netlist. A design that the map left flat is not changed. An instance of a block stays one cell. A block that more than one instance uses is copied, so that every block has one instance. The command can be undone.",
        )
        .with_see_also(&["design.flatten", "design.block"])
        .with_diagnostics(&["DB0013", "DB0023", "DB0029", "DB0030", "DB0032", "DB0033", "DB0043", "DB0047", "PWI0004", "PWI0005", "PWI0006", "PWI0007", "PWI0008", "PWI0009", "PWI0013", "SYN1601", "SYN1602", "SYN1603", "SYN1604", "SYN1607"])
        .with_undoable(true)
        .with_facts(
            &[Fact::Netlist],
            &[],
            &[Fact::Placed, Fact::Legal, Fact::Parasitics, Fact::GlobalRouted],
        )
    }

    fn run(&self, ctx: &mut Ctx, _: ExpandParams) -> Result<Expanded, Diagnostic> {
        // A design of one module (the default, `hier.mode = flat`) has nothing to expand or to
        // copy: neither step clones the design or builds its index.
        if live_modules(&ctx.db) <= 1 {
            return Ok(Expanded {
                scopes: 0,
                cells: 0,
                nets: 0,
                kept: 0,
                modules: 0,
                copies: 0,
                netlist: sc_synth::stats::netlist_stats(&ctx.db),
            });
        }
        let f = sc_synth::flatten_design(&mut ctx.db, &mut ctx.env)?;
        let u: DesignUniquified = UniquifyCmd.run(ctx, DesignUniquifyParams {})?;
        Ok(Expanded {
            scopes: f.scopes,
            cells: f.cells,
            nets: f.nets,
            kept: f.kept,
            modules: f.modules,
            copies: u.copies,
            netlist: u.netlist,
        })
    }
}
