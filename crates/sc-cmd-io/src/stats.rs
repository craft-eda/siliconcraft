//! `db.stats`: the row counts of the design.

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use sc_api::diag::Diagnostic;
use sc_kernel::Ctx;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub(super) fn add(reg: &mut dyn sc_api::command::Registry<Ctx>) {
    reg.add(Box::new(StatsCmd));
}

/// The parameters of `db.stats`: none.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DbStatsParams {}

/// The output of `db.stats`.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct DbStats {
    /// The step epoch of the latest snapshot, or `None` when it is older than the step start.
    pub epoch: Option<u64>,
    /// Live modules.
    pub modules: u32,
    /// Live instances.
    pub insts: u32,
    /// Live nets.
    pub nets: u32,
    /// Live pins.
    pub pins: u32,
}

/// Counts the rows of a table that are alive.
fn live<'a>(alive: impl Iterator<Item = &'a bool>) -> u32 {
    // A table has at most `u32::MAX` rows, so the count cannot overflow.
    alive.fold(0, |n, a| n + u32::from(*a))
}

struct StatsCmd;

impl Command<Ctx> for StatsCmd {
    type Params = DbStatsParams;
    type Output = DbStats;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "db.stats",
            "Count the live objects of the design",
            CommandKind::Query,
            Stability::Stable,
            &[],
            &[],
        )
        .with_description(
            "Counts the live modules, instances, nets and pins of the design and gives the step epoch of the latest snapshot. Deleted rows are not counted.\n\n\
            Use it to check what a read or a transformation did. It reads the design and changes nothing.\n\n\
            A single `siliconcraft db stats` starts with an empty design and prints zeros. Run it as a step of a flow to count a design that earlier steps built.",
        )
        .with_examples(const { &[
            Example::flow(
                "Count a netlist after reading it",
                r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "netlist"
command = "io.read_verilog"
params = { files = ["crates/sc-io/testdata/verilog/sky130_flat.v"] }

[[step]]
path = "stats"
command = "db.stats"
"#,
            ),
        ]})
        .with_see_also(&["synthesize", "io.read_verilog"])
    }

    fn run(&self, ctx: &mut Ctx, _: DbStatsParams) -> Result<DbStats, Diagnostic> {
        let snap = ctx.db.snapshot();
        let d = &snap.design;
        Ok(DbStats {
            epoch: ctx.db.step_epoch(snap.epoch).map(|e| e.0),
            modules: live(d.modules.alive.iter()),
            insts: live(d.insts.alive.iter()),
            nets: live(d.nets.alive.iter()),
            pins: live(d.pins.alive.iter()),
        })
    }
}
