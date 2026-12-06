//! `opt.rebuffer`: the command shell of the pass `rebuffer` (`sc_opt::buffering::Rebuffer`). The
//! body is `sc_opt::buffering::rebuffer`; this file holds the parameters and the metadata.

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_kernel::Ctx;
use sc_opt::buffering::Rebuffer;
use sc_opt::buffering::rebuffer::RebufferOut;
use sc_pass::{NoCheck, run_pass};
use schemars::JsonSchema;
use serde::Deserialize;

pub(super) fn add(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>) {
    reg.add(Box::new(RebufferCmd));
}

/// The parameters of `opt.rebuffer`: none. The knobs `opt.buffer.dp_sinks`, `dp_step_um`,
/// `dp_segments` and `limit_share`, `opt`, `timing` and `wire` steer it.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RebufferParams {}

struct RebufferCmd;

impl Command<Ctx> for RebufferCmd {
    type Params = RebufferParams;
    type Output = RebufferOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "opt.rebuffer",
            "Take out the buffers of every net on the placement and rebuild timing-driven buffer trees",
            CommandKind::Mutation,
            Stability::Experimental,
            &[
                "opt",
                "opt.buffer",
                "opt.rebuffer",
                "synth",
                "run.self_check",
                "map",
                "timing",
                "wire",
                "kernel.backend.sta",
            ],
            &[],
        )
        .with_description(
            "Rebuffers every net for timing on the committed placement, from the last level of the timing graph to the first. The root of a net is its driver: a cell output that is no removable buffer, or a top-level input port with a driving cell. A tree is the root net and the nets of the plain buffers that `remove_buffers` with `scope = \"all\"` takes out below it. The command takes those buffers out of each tree and builds the tree for the largest required time at the driver (the dynamic program of `opt.buffer.builder = vg` in mode `full`, over the Steiner tree of the driver and the leaves, with the delay-pruned buffer list), then a second tree that gives back part of that required time for less buffer width. The old tree, the best tree and the recovered tree are all judged by the same model of a tree of stages, and the one with the least width within the floor wins, so a tree that is already good stays as it is.\n\n\
            The required time of a leaf is its late required time minus the late arrival at the root, per clock, edge and exception state. A tree with more than `opt.buffer.dp_sinks` leaves has its root planned with the sinks of least required time as terminals of their own and the other sinks in clusters, each behind one buffer, as terminals (`opt.rebuffer.isolate`; off, the root keeps its tree); the buffers nearest the root whose subtree is small enough are rebuffered as roots of their own first. Clock nets, ideal nets, constant nets, nets with several drivers, a fixed or three-state driver, and nets in a guarded module are left out and counted, and so are nets that drive an output port (`OPT0099`) and input ports without a driving cell (`OPT0098`). The buffers the removal keeps stay: a buffer on a net with a port, on the clock network, named by a constraint or fixed is a leaf of the tree above it and the root of its own. A tree with a buffer or a net that `set_dont_touch` marks is left as it is, as in every other move (`OPT0090`).\n\n\
            Each level is one barrier. The trees of a level are planned in parallel, and the old buffers are taken out in one transaction and the new trees built in a second, each checked, with `run.self_check` on, by an independent check (`OPT0094`, `OPT0004`); new buffers are marked as inserted by a repair step and placed where the program puts them, not on a site (`opt.repair_design` or the legaliser put them on sites). A failed run takes back all its commits. The result is the same at any thread count.",
        )
        .with_examples(const { &[Example::flow(
            "Rebuffer every net of a small placed design",
            r#"[[step]]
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
command = "opt.rebuffer"
params = {}
"#,
        )] })
        .with_see_also(&["opt.repair_design"])
        .with_analyses(&["timing"])
        .with_diagnostics(&[
            "OPT0001", "OPT0002", "OPT0003", "OPT0004", "OPT0010", "OPT0011", "OPT0012", "OPT0013",
            "OPT0021", "OPT0022", "OPT0023", "OPT0028", "OPT0029", "OPT0030", "OPT0116", "OPT0094",
            "OPT0096", "OPT0097", "OPT0098", "OPT0090", "OPT0099", "OPT0100", "OPT0104", "OPT0105",
            "OPT0106", "OPT0107", "TIM0108", "TIM0401", "APP1426", "KRN0002", "KRN0003",
        ])
        .with_phases(&["read", "plan", "strip", "build", "sync"])
        .with_optional_phases(&["timing", "classify"])
        .with_cancellable(true)
        .with_undoable(true)
        .with_facts(
            &[Fact::Library, Fact::Netlist, Fact::Constraints, Fact::Placed],
            &[],
            &[Fact::Legal, Fact::Parasitics, Fact::GlobalRouted],
        )
    }

    fn run(&self, ctx: &mut Ctx, _p: RebufferParams) -> Result<RebufferOut, Diagnostic> {
        let mut pass = Rebuffer {
            label: "opt.rebuffer",
            out: None,
        };
        let env = &mut ctx.env;
        sc_synth::with_subject(&mut ctx.db, |s| run_pass(env, &mut pass, s, &NoCheck))?;
        Ok(pass.out.unwrap_or_default())
    }
}
