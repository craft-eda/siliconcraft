//! The command `place.trial`: the report of a trial placement (`sc_opt::trial`).

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_api::knob::Knobs as _;
use sc_kernel::Ctx;
use sc_opt::trial::trial_placement;
use sc_synth::WireTrialKnobs;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub(super) fn add(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>) {
    sc_api::command::Registry::add_knobs(reg, WireTrialKnobs::defs());
    reg.add(Box::new(PlaceTrialCmd));
}

/// The parameters of `place.trial`: none. The knobs `synth.wire`, `place.global` and
/// `place.mlg` steer it.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlaceTrialParams {}

/// The output of `place.trial`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct PlaceTrialed {
    /// The number of instances placed.
    pub cells: u64,
    /// The number of iterations.
    pub iters: u64,
    /// The solver work units charged (the unit of `synth.wire.work_per_cell`).
    pub work: u64,
    /// The density overflow of the result.
    pub overflow: f64,
    /// The half-perimeter wirelength of the trial positions, in database units.
    pub hpwl_dbu: f64,
    /// The width of the core in database units.
    pub core_width_dbu: i32,
    /// The height of the core in database units.
    pub core_height_dbu: i32,
    /// The number of rows of the trial floorplan.
    pub rows: u64,
    /// The tap cells and end caps of the trial floorplan (`synth.wire.tap_master`), kept free
    /// as blockages.
    pub taps: u64,
}

struct PlaceTrialCmd;

impl Command<Ctx> for PlaceTrialCmd {
    type Params = PlaceTrialParams;
    type Output = PlaceTrialed;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "place.trial",
            "Trial placement of the whole hierarchy, committed to nothing",
            CommandKind::Query,
            Stability::Experimental,
            &[
                "synth.wire",
                "place.global",
                "place.mlg",
                "kernel.backend.place",
            ],
            &[],
        )
        .with_description(
            "Plans a floorplan from the cell area of every module below the top (`synth.wire.utilisation`, `synth.wire.aspect_ratio`, `synth.wire.margin_um`, `synth.wire.site`, `synth.wire.io_layers_horizontal`, `synth.wire.io_layers_vertical`), places the tap cells and end caps of `synth.wire.tap_master` (with `synth.wire.tap_distance_um` and `synth.wire.tap_endcap_master`; none without a tap master) on the trial rows where `floorplan.tapcells` would (with movable macros, after they are legalised and clear of them) and keeps their area free as blockages, and places the cells coarsely with the global placement solver (`place.global.*`, with the stop `synth.wire.overflow_stop` under the work budget `synth.wire.work_per_cell` per cell, which ends the run with the note `PLC0408` that names the overflow reached). Die, rows, I/O pins and positions are held in an overlay that the timing provider of synthesis reads for the wire model `trial`; the design keeps its epoch, gets no die, no row, no I/O pin and no `placed` fact. The positions are not legalised.\n\n\
            The design needs a library set and, when it has module instances, one instance per module (the `uniquify` stage of `synthesize`, `FLP0044`). Blocks are placed as movable macros. The I/O pins follow the pin rules of `floorplan.init` with every default (die edge, two tracks, corner keep-out), each default with the note `PIN0001`. An empty layer list is `PIN0005`; an empty `synth.wire.site` takes the only CORE site (`FLP0002` with several).\n\n\
            The output has the instances placed, the tap cells and end caps, the iterations, the work units charged, the overflow, the half-perimeter wirelength and the size of the core. The metrics are those of `place.global`.",
        )
        .with_examples(const { &[Example::flow(
            "Place a small design coarsely without committing it",
            r#"[knobs]
"synth.wire.site" = ["unithd"]
"synth.wire.io_layers_horizontal" = ["met3"]
"synth.wire.io_layers_vertical" = ["met2"]

[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "netlist"
command = "io.read_verilog"
params = { files = ["crates/sc-io/testdata/verilog/sky130_flat.v"] }

[[step]]
path = "trial"
command = "place.trial"
params = {}
"#,
        )] })
        .with_see_also(&["place.global", "floorplan.init"])
        .with_diagnostics(&["FLP0002", "FLP0032", "FLP0034", "FLP0044", "FLP0154", "SYN0708", "SYN0709", "PIN0001", "PIN0002", "PIN0004", "PIN0005", "PIN0006", "PIN0007", "PLC0003", "PLC0401", "PLC0408", "KRN0002", "KRN0003"])
        .with_phases(&["trial"])
        .with_optional_phases(&["density", "global", "mlg", "filler", "cgp"])
        .with_progress(&[
            ("global", "iterations"),
            ("filler", "iterations"),
            ("cgp", "iterations"),
        ])
        .with_cancellable(true)
        .with_facts(&[Fact::Library, Fact::Netlist], &[], &[])
    }

    fn run(&self, ctx: &mut Ctx, _: PlaceTrialParams) -> Result<PlaceTrialed, Diagnostic> {
        let k = WireTrialKnobs::from_values(&ctx.env.knobs)?;
        let snap = ctx.db.snapshot();
        let t = trial_placement(&snap, &k, &mut ctx.env)?;
        ctx.env
            .events
            .metric(None, "place.trial.hpwl.dbu", t.hpwl_dbu);
        Ok(PlaceTrialed {
            cells: t.cells,
            iters: u64::try_from(t.iters).unwrap_or(u64::MAX),
            work: t.work,
            overflow: t.overflow,
            hpwl_dbu: t.hpwl_dbu,
            core_width_dbu: t.overlay.core_width(),
            core_height_dbu: t.overlay.core().hi.y - t.overlay.core().lo.y,
            rows: t.overlay.rows().len() as u64,
            taps: t.taps,
        })
    }
}
