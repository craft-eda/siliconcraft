//! `synth.map`: the Bit IR mapped to library cells and written as the netlist.
//!
//! The command maps the sequential elements, covers the logic and writes the netlist in one
//! pass on the snapshot, and opens its transaction only for the write, so a failure of any
//! step leaves the design as it was.

use std::collections::BTreeMap;

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Registry as _, Stability};
use sc_api::diag::{API0004, Diagnostic};
use sc_api::knob::Knobs;
use sc_bit::{BIT, BitIr, MAX_NODES};
use sc_kernel::Ctx;
use sc_synth::codes::{SYN0506, SYN0507};
use sc_synth::{DontUse, HierKnobs, MapKnobs, MapOpts, MatchLib, map_design};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::rtl::contract;
use crate::builtin::fail;
use crate::registry::Registry;

pub(super) fn add(reg: &mut Registry) {
    sc_api::command::Registry::add_knobs(reg, HierKnobs::defs());
    reg.add(Box::new(MapCmd));
}

/// The parameters of `synth.map`: none. The knobs `map`, `synth` and `hier` steer it.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MapParams {}

/// The output of `synth.map`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct Mapping {
    /// The number of modules written.
    pub modules: u32,
    /// The number of library cells written.
    pub cells: u32,
    /// The total area of the library cells, in square microns.
    pub area_um2: f64,
    /// The area of the flops, latches and clock gates, in square microns.
    pub seq_area_um2: f64,
    /// The number of combinational cells, inverters included.
    pub gates: u32,
    /// The number of flops.
    pub flops: u32,
    /// The number of latches.
    pub latches: u32,
    /// The number of clock gates.
    pub clock_gates: u32,
    /// The number of library cells that the RTL instantiates.
    pub fixed_cells: u32,
    /// The number of tri-state cells.
    pub tri_cells: u32,
    /// The number of instances of modules.
    pub instances: u32,
    /// The number of instances of each library cell, by cell name.
    pub by_cell: BTreeMap<String, u32>,
}

struct MapCmd;

/// Records the counts as metrics.
fn record(ctx: &mut Ctx, out: &Mapping) {
    for (name, v) in [
        ("modules", out.modules),
        ("cells", out.cells),
        ("gates", out.gates),
        ("flops", out.flops),
        ("latches", out.latches),
        ("clock_gates", out.clock_gates),
        ("fixed_cells", out.fixed_cells),
        ("tri_cells", out.tri_cells),
        ("instances", out.instances),
    ] {
        ctx.env
            .events
            .metric(None, &format!("synth.map.{name}"), f64::from(v));
    }
    for (name, v) in [
        ("area_um2", out.area_um2),
        ("seq_area_um2", out.seq_area_um2),
    ] {
        ctx.env.events.metric(None, &format!("synth.map.{name}"), v);
    }
}

impl Command<Ctx> for MapCmd {
    type Params = MapParams;
    type Output = Mapping;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "synth.map",
            "Map the Bit IR to library cells and write the netlist",
            CommandKind::Mutation,
            Stability::Experimental,
            &["map", "synth", "hier"],
            &[],
        )
        .with_description(
            "Maps the Bit IR of the design to the cells of the loaded libraries for minimum area and writes the netlist. Each module of the Bit IR becomes a module of the design with the same name, and the module hierarchy is kept (`hier.mode = keep`).\n\n\
            Flops, latches and clock gates go to library cells first; the logic a cell lacks (an enable multiplexer, a synchronous set or reset) is added as logic. Then the logic is covered by priority cuts (`map.cut_size`, `map.priority_cuts`): an area-flow pass and two exact-area passes choose a cell, a wire or an inverter for each demanded signal. A constant stays a constant net; `synth.insert_ties` places the tie cells. A cell is usable when its Liberty `dont_use` flag is off, no pattern of `synth.dont_use` matches its name and it has no special purpose. Mapping never chooses another cell.\n\n\
            Names in the netlist: a gate is `g<k>` in cover order; a flop, latch or clock gate is the element name with `_reg` put after it with its trailing selectors cut off, so `q` is `q_reg`, `q[5]` is `q_reg[5]` and `g[1].c[3]` is `g[1].c_reg[3]`; a library cell that the RTL instantiates keeps its name and its pins, which are connected by their index in the master; a tri-state port bit is driven by `<port>_tri`. A net is named after its port, or after its element, or `<instance>_<pin>`, or `n<k>` for gate `k`; port names are never taken by another net. A port with one bit that is bit 0 is a scalar port. The module that no other module instantiates is the top; with several such modules the top stays unset (`SYN0513`).\n\n\
            The command fails on any error and leaves the design as it was. It does not change the Bit IR.",
        )
        .with_examples(const { &[
            Example::flow(
                "Lower, optimise and map a register behind a select",
                r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "rtl"
command = "rtl.read"
params = { sources = ["crates/sc-app/help/data/sel_reg.sv"], compilation_unit = "single" }

[[step]]
path = "elaborate"
command = "synth.elaborate"
params = { top = ["sel_reg"] }

[[step]]
path = "lower"
command = "synth.lower"

[[step]]
path = "opt"
command = "synth.logic_opt"

[[step]]
path = "constraints"
command = "io.read_sdc"
params = { files = ["crates/sc-app/help/data/sel_reg.sdc"] }

[[step]]
path = "map"
command = "synth.map"
"#,
            ).with_worker(),
        ]})
        .with_see_also(&["synth.logic_opt", "synth.insert_ties", "io.read_sdc"])
        .with_diagnostics(&[
            "SYN0301", "SYN0304", "SYN0401", "SYN0402", "SYN0403", "SYN0404", "SYN0405",
            "SYN0406", "SYN0407", "SYN0501", "SYN0502", "SYN0503", "SYN0504", "SYN0505",
            "SYN0506", "SYN0507", "SYN0508", "SYN0509", "SYN0510", "SYN0511", "SYN0512", "SYN0513",
            "API0004", "BIT0002",
        ])
        .with_undoable(true)
        .with_cancellable(true)
        .with_facts(
            contract("synth.map").requires,
            contract("synth.map").provides,
            contract("synth.map").invalidates,
        )
    }

    fn run(&self, ctx: &mut Ctx, _: MapParams) -> Result<Mapping, Diagnostic> {
        let map = MapKnobs::from_values(&ctx.env.knobs)?;
        HierKnobs::from_values(&ctx.env.knobs)?;
        let dont_use = match DontUse::from_knobs(&ctx.env.knobs) {
            Ok(d) => d,
            Err(diags) => return Err(fail(ctx, diags, "reading synth.dont_use")),
        };
        ctx.env.job.check()?;
        let snap = ctx.db.snapshot();
        let design = &snap.design;
        let Some(bit) = design.ext::<BitIr>(&BIT) else {
            return Err(Diagnostic::new(
                SYN0506,
                "the design holds no Bit IR: run `synth.lower` first",
            ));
        };
        let Some(libs) = design.libs.as_deref() else {
            return Err(Diagnostic::new(
                SYN0507,
                "the design holds no library set: run `lib.load` first",
            ));
        };
        let lib = match MatchLib::new(libs, &dont_use) {
            Ok(l) => l,
            Err(diags) => return Err(fail(ctx, diags, "reading the usable library")),
        };
        ctx.env.job.charge(u64::from(bit.node_count()).max(1))?;
        let knob = |name: &str, v: i64| {
            Diagnostic::new(
                API0004,
                format!("the knob {name} has the value {v}, which is out of range"),
            )
        };
        let opts = MapOpts {
            cut_size: u8::try_from(map.cut_size).map_err(|_| knob("map.cut_size", map.cut_size))?,
            priority_cuts: u16::try_from(map.priority_cuts)
                .map_err(|_| knob("map.priority_cuts", map.priority_cuts))?,
            node_limit: MAX_NODES,
        };
        let mut t = ctx.db.begin();
        let mapped = match map_design(bit, &lib, libs, &opts, &mut t) {
            Ok(m) => m,
            Err(diags) => {
                drop(t);
                return Err(fail(ctx, diags, "mapping"));
            }
        };
        let s = &mapped.stats;
        let out = Mapping {
            modules: s.modules,
            cells: s.cells(),
            area_um2: s.area_um2,
            seq_area_um2: s.seq_area_um2,
            gates: s.gates,
            flops: s.flops,
            latches: s.latches,
            clock_gates: s.clock_gates,
            fixed_cells: s.fixed_cells,
            tri_cells: s.tri_cells,
            instances: s.instances,
            by_cell: s.by_cell.clone(),
        };
        let _ = t.commit("synth.map");
        record(ctx, &out);
        for note in mapped.notes {
            ctx.env.emit(note);
        }
        Ok(out)
    }
}
