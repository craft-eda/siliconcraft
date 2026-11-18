//! `timing.set_io_latency`: the latency of the clocks at the ports after clock tree synthesis.
//!
//! The rule and its notes are `sc_timing::io_latency`. The command reads the latency of the
//! register clock pins with the clock network timer, decides with `plan` and appends the result
//! to the constraints as one constraint file of its own, so it changes only the constraints and
//! the step can be undone.

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Registry as _, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_kernel::Ctx;
use sc_timing::io_latency::plan;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{KNOBS_NO_MODEL, clock_network_timer};
use crate::builtin::fail;
use crate::registry::Registry;

pub(super) fn add(reg: &mut Registry) {
    reg.add(Box::new(SetIoLatencyCmd));
}

/// The parameters of `timing.set_io_latency`: none.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetIoLatencyParams {}

/// One clock whose latency at ports was set.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct IoLatencyRow {
    /// The clock whose latency at ports was set.
    pub clock: String,
    /// `virtual` (a clock with no source objects that I/O delays refer to: its network latency
    /// was overwritten) or `real` (its latency at ports was set).
    pub clock_kind: String,
    /// The real clock whose register pins gave the median.
    pub from_clock: String,
    /// The number of register clock pins of `from_clock` where it is propagated.
    pub sinks: u32,
    /// The median latency of those pins in ps: the late network latency at the rising edge at the pin.
    pub median_ps: f64,
    /// The latency at ports of `clock` before, in ps; `null` when the constraints gave none.
    pub old_ps: Option<f64>,
}

/// The output of `timing.set_io_latency`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct SetIoLatencyOut {
    /// The clocks that got a latency: the real clocks in clock order, then the virtual ones.
    /// Empty when no clock is propagated at a register pin.
    pub clocks: Vec<IoLatencyRow>,
}

struct SetIoLatencyCmd;

impl Command<Ctx> for SetIoLatencyCmd {
    type Params = SetIoLatencyParams;
    type Output = SetIoLatencyOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "timing.set_io_latency",
            "Set the latency of the clocks at the ports to the median of their register pins",
            CommandKind::Mutation,
            Stability::Experimental,
            KNOBS_NO_MODEL,
            &[],
        )
        .with_description(
            "After clock tree synthesis a propagated clock has the latency of its tree at its register pins and none at the ports of the design, so an input delay counts from the clock edge. This command gives each real clock the median of the latency of its register clock pins as the latency of its I/O paths.\n\n\
            For each real clock that is propagated at register clock pins the command takes the late latency (source plus network) at the rising edge of each such pin, sorts the values and takes the one at index `(n - 1) / 2`: an even count takes the lower middle. The cost is linear in the number of pins and the value does not depend on the thread count. The median is a decision of ours, not a published default.\n\n\
            If an I/O delay refers to a virtual clock (a clock with no source objects), the network latency of that clock is overwritten with the median of the real clock with the same period that has the most register pins, or, if there is none, of the real clock with the most register pins (`TIM0722`, with the old and the new value). A real clock gets the latency at its ports through the constraints (the network latency at ports of a propagated clock is otherwise 0); a `set_clock_latency` on the clock itself is replaced (`TIM0723`).\n\n\
            Before clock tree synthesis, with no propagated clock at a register pin (set `timing.clocks = propagated` or use `set_propagated_clock`), the command changes nothing and gives the note `TIM0724`. The command changes only the constraints, as one added constraint file, and can be undone. The output lists, for each clock set, the number of pins, the median in ps and the old value.",
        )
        .with_examples(const { &[
            Example::flow(
                "Set the latency at the ports to the median of the register pins",
                r#"[knobs]
"timing.clocks" = "propagated"

[knobs.diag.policy]
TIM0303 = "allow"
TIM0304 = "allow"

[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "netlist"
command = "io.read_verilog"
params = { files = ["crates/sc-app/help/data/clock_tree.v"] }

[[step]]
path = "constraints"
command = "io.read_sdc"
params = { files = ["crates/sc-app/help/data/clock_tree.sdc"] }

[[step]]
path = "io_latency"
command = "timing.set_io_latency"
"#,
            ),
        ]})
        .with_see_also(&["timing.clock_latency", "timing.clock_skew", "io.read_sdc", "cts.build"])
        .with_diagnostics(&["TIM0722", "TIM0723", "TIM0724", "TIM0286", "TIM0287", "TIM0288"])
        .with_undoable(true)
        .with_phases(&["build", "update"])
        .with_facts(
            &[Fact::Library, Fact::Netlist, Fact::Constraints],
            &[Fact::Constraints],
            &[],
        )
    }

    fn run(&self, ctx: &mut Ctx, _: SetIoLatencyParams) -> Result<SetIoLatencyOut, Diagnostic> {
        let mut t = clock_network_timer(ctx)?;
        let update = ctx.env.live.phase("update");
        let sinks = t.latency(sc_timing::Scenario(0), &ctx.env.job);
        drop(update);
        let sinks = sinks?;
        for n in t.notes(sc_timing::Scenario(0))? {
            ctx.env.emit(n);
        }
        let res = t.resolved();
        let p = plan(res, &sinks);
        let cmds = p
            .commands(res)
            .into_iter()
            .map(|cmd| sc_db::constraints::Constraint {
                file: 0,
                at: sc_db::constraints::SrcSpan { start: 0, end: 0 },
                cmd,
            })
            .collect::<Vec<_>>();
        let name = |c: sc_timing::ClockId| res.clocks[c.0 as usize].name.clone();
        let clocks: Vec<IoLatencyRow> = p
            .rows
            .iter()
            .map(|r| IoLatencyRow {
                clock: name(r.clock),
                clock_kind: if r.is_virtual { "virtual" } else { "real" }.to_owned(),
                from_clock: name(r.from),
                sinks: r.sinks,
                median_ps: r.median + 0.0,
                old_ps: r.old.map(|o| o + 0.0),
            })
            .collect();
        if !cmds.is_empty() {
            let mut txn = ctx.db.begin();
            if let Err(e) = txn.add_constraints(
                "timing.set_io_latency",
                sc_db::constraints::DEFAULT_MODE,
                cmds,
            ) {
                drop(txn);
                return Err(fail(
                    ctx,
                    vec![Diagnostic::from(e)],
                    "setting the I/O latency",
                ));
            }
            let _ = txn.commit("timing.set_io_latency");
        }
        for n in p.notes {
            ctx.env.emit(n);
        }
        Ok(SetIoLatencyOut { clocks })
    }
}
