//! `synth.map`: the Bit IR mapped to library cells and written as the netlist.
//!
//! The command maps the sequential elements, covers the logic and writes the netlist in one
//! pass on the snapshot, and opens its transaction only for the write, so a failure of any
//! step leaves the design as it was.

use std::collections::BTreeMap;
use std::sync::Arc;

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Registry as _, Stability};
use sc_api::diag::Diagnostic;
use sc_api::knob::Knobs;
use sc_bit::BModuleId;
use sc_bit::{BIT, BitIr, MAX_NODES};
use sc_check::{CheckKnobs, CheckOpts, MEMBER_TRIES};
use sc_core::id::ModuleId;
use sc_db::{Snapshot, Txn};
use sc_kernel::{Ctx, TaskKey};
use sc_sat::{Budget, SatKnobs};
use sc_synth::codes::{SYN0005, SYN0412, SYN0506, SYN0507};
use sc_synth::timing::wire_model;
use sc_synth::{
    CellLine, CutRank, DelayMode, DelayRun, DontUse, HierKnobs, LIT_NETS, MapKnobs, MapOpts,
    MatchLib, ModuleTimes, ProviderKnobs, Relax, StoredLitNets, SynthKnobs, TimingProvider,
    WireModel, check_netlist_with, map_design_timed,
};
use sc_timing::{TimingKnobs, WireKnobs};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::provider::{NetlistTiming, ProviderOpts};
use super::rtl::contract;
use crate::builtin::fail;
use crate::registry::Registry;

pub(super) fn add(reg: &mut Registry) {
    sc_api::command::Registry::add_knobs(reg, HierKnobs::defs());
    sc_api::command::Registry::add_knobs(reg, ProviderKnobs::defs());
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
    /// With `map.objective = delay`: the module outputs whose delay-optimal arrival misses
    /// their required time, held to that arrival (`SYN0410`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relaxed: Option<u32>,
    /// With `map.objective = delay`: the latest arrival of a module output in the final cover
    /// under the mapper's delay model, in ps.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worst_arrival_ps: Option<f64>,
}

struct MapCmd;

/// What a delay map reads: the model, the wire model, the times of each module and the notes
/// of the provider.
struct DelayInputs {
    model: CellLine,
    wire: Box<dyn WireModel>,
    times: Vec<(BModuleId, ModuleTimes)>,
    notes: Vec<Diagnostic>,
}

/// Times the netlist of `snap` with the provider (`synth.provider.*`, the timer knobs) and
/// reads the boundary times of every module of `bit` that the stored literal table names.
fn delay_inputs(
    ctx: &Ctx,
    snap: &Snapshot,
    bit: &BitIr,
    libs: &sc_db::LibSet,
    lib: &MatchLib,
    map: &MapKnobs,
) -> Result<DelayInputs, Diagnostic> {
    let Some(stored) = snap.design.ext::<StoredLitNets>(&LIT_NETS) else {
        return Err(Diagnostic::new(
            SYN0412,
            "map.objective = delay needs the netlist and literal table of an area map: run synth.map with map.objective = area first",
        ));
    };
    let pk = ProviderKnobs::from_values(&ctx.env.knobs)?;
    let tk = TimingKnobs::from_values(&ctx.env.knobs)?;
    let wk = WireKnobs::from_values(&ctx.env.knobs)?;
    #[allow(
        clippy::expect_used,
        reason = "the knob registry keeps synth.provider.delay and .wire to their values"
    )]
    let (delay, wire, wire_map) = (
        DelayMode::from_knob(&pk.delay).expect("a delay mode of the knob"),
        wire_model(&pk.wire).expect("a wire model of the knob"),
        wire_model(&pk.wire).expect("a wire model of the knob"),
    );
    let nets = stored.lit_nets();
    let modules: Vec<BModuleId> = bit
        .modules()
        .into_iter()
        .filter(|m| nets.module(*m).is_some())
        .collect();
    let mut prov = NetlistTiming::new(
        snap,
        &tk,
        &wk,
        ProviderOpts { delay },
        wire,
        nets,
        &ctx.env.job,
    )?;
    let mut times = Vec::with_capacity(modules.len());
    for m in modules {
        let b = prov.bounds(m, &ctx.env.job)?;
        times.push((m, ModuleTimes::from_bounds(&b)));
    }
    Ok(DelayInputs {
        model: CellLine::new(libs, lib, map.gain, map.fanout_term),
        wire: wire_map,
        times,
        notes: prov.notes().to_vec(),
    })
}

/// Removes the netlist of an earlier map from `t`: no top, no modules.
fn clear_netlist(t: &mut Txn<'_>) -> Result<(), Diagnostic> {
    let d = t.design();
    let live: Vec<ModuleId> = (0..d.modules.len())
        .filter(|&i| *d.modules.alive.get(i))
        .map(ModuleId::new)
        .collect();
    t.set_top(None).map_err(Diagnostic::from)?;
    t.delete_modules(&live).map_err(Diagnostic::from)?;
    Ok(())
}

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
            &["map", "synth", "hier", "check", "sat", "timing", "wire"],
            &[],
        )
        .with_description(
            "Maps the Bit IR of the design to the cells of the loaded libraries for minimum area and writes the netlist. Each module of the Bit IR becomes a module of the design with the same name, and the module hierarchy is kept (`hier.mode = keep`).\n\n\
            Flops, latches and clock gates go to library cells first; the logic a cell lacks (an enable multiplexer, a synchronous set or reset) is added as logic. Then the logic is covered by priority cuts (`map.cut_size`, `map.priority_cuts`): an area-flow pass and two exact-area passes choose a cell, a wire or an inverter for each demanded signal. A constant stays a constant net; `synth.insert_ties` places the tie cells. A cell is usable when its Liberty `dont_use` flag is off, no pattern of `synth.dont_use` matches its name and it has no special purpose. Mapping never chooses another cell.\n\n\
            Names in the netlist: a gate is `g<k>` in cover order; a flop, latch or clock gate is the element name with `_reg` put after it with its trailing selectors cut off, so `q` is `q_reg`, `q[5]` is `q_reg[5]` and `g[1].c[3]` is `g[1].c_reg[3]`; a library cell that the RTL instantiates keeps its name and its pins, which are connected by their index in the master; a tri-state port bit is driven by `<port>_tri`. A net is named after its port, or after its element, or `<instance>_<pin>`, or `n<k>` for gate `k`; port names are never taken by another net. A port with one bit that is bit 0 is a scalar port. The module that no other module instantiates is the top; with several such modules the top stays unset and the warning `SYN0513` names them. The self-check below needs a top, so with several such modules the command fails with `SYN0518` while `synth.self_check` is on, and succeeds with `SYN0513` and no top when it is off.\n\n\
            With `synth.self_check` on, which is the default, the netlist is read back as a Bit IR, from the Liberty function and sequential data of each cell and from the instance names, and compared with the Bit IR it was written from on `check.sim_words` words of 64 random patterns and then by SAT within `sat.inproc_conflicts` conflicts a call, paired by name (`sc_bit::name_key`). An output that this budget leaves undecided is asked again in rounds, with the budget doubled in each round, within `check.escalation_conflicts` conflicts per module. Before SAT, a node of the netlist is matched to a node of the other side by its truth table over points already proved equal (`check.local_match`). A register is compared by its next-state value. A difference is `CHK0001` naming `synth.map`; the netlist is not committed. A netlist that cannot be read back is `SYN0514` to `SYN0525`; a cell kept as it is, an instance or the ports of a module that differ from the Bit IR are `SYN0526` to `SYN0528`. An output the solver does not decide within these budgets is `SYN0529`: the netlist is not committed. This is a check of our own work; sign-off is the external checker.\n\n\
            With `map.objective = delay` the command maps again over the netlist of an earlier area map (`SYN0412` without one). It times that netlist with the timing provider (`synth.provider.delay`, `synth.provider.wire` and the timer knobs) and reads the arrival at the inputs and the required time at the outputs of each module. Each cover then chooses per node the cell of least arrival, with the delay of each pin of a cell as its fitted line at the target gain `map.gain` and, with `map.fanout_term`, the delay of an ideal buffer tree on a node whose structural load exceeds that gain; outputs that miss their required time are held to their delay-optimal arrival (note `SYN0410`), or with `map.relax = worst` every output of the module is held to at least the latest delay-optimal arrival of the module when one output misses. The area-flow pass and the two exact-area passes then choose only cells that keep every node within its required time, checked after each pass (`SYN0411`). The new netlist replaces the old one in one transaction, with the same names for the same signals. The output adds the relaxed outputs and the latest arrival under the mapper's model.\n\n\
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
            "SYN0406", "SYN0407", "SYN0408", "SYN0409", "SYN0410", "SYN0411", "SYN0412", "SYN0501", "SYN0502", "SYN0503", "SYN0504", "SYN0505",
            "SYN0005", "SYN0506", "SYN0507", "SYN0508", "SYN0509", "SYN0510", "SYN0511", "SYN0512",
            "SYN0513", "SYN0514", "SYN0515", "SYN0516", "SYN0517", "SYN0518", "SYN0519",
            "SYN0520", "SYN0521", "SYN0522", "SYN0523", "SYN0524", "SYN0525", "SYN0526",
            "SYN0527", "SYN0528", "SYN0529", "CHK0001", "CHK0101", "CHK0102", "CHK0103", "CHK0104", "BIT0002",
        ])
        .with_undoable(true)
        .with_cancellable(true)
        .with_phases(&["map", "check"])
        .with_optional_phases(&["bounds"])
        .with_progress(&[("map", "modules"), ("check", "modules")])
        .with_summary(&["synth.map.area_um2", "synth.map.instances"])
        .with_facts(
            contract("synth.map").requires,
            contract("synth.map").provides,
            contract("synth.map").invalidates,
        )
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one command: knobs, map, check, commit"
    )]
    fn run(&self, ctx: &mut Ctx, _: MapParams) -> Result<Mapping, Diagnostic> {
        let map = MapKnobs::from_values(&ctx.env.knobs)?;
        let synth = SynthKnobs::from_values(&ctx.env.knobs)?;
        let check = CheckKnobs::from_values(&ctx.env.knobs)?;
        let sat = SatKnobs::from_values(&ctx.env.knobs)?;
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
        #[allow(
            clippy::expect_used,
            reason = "the knob registry keeps map.cut_size in 2..=6 and map.priority_cuts in 1..=64"
        )]
        let opts = MapOpts {
            cut_size: u8::try_from(map.cut_size).expect("map.cut_size is in 2..=6"),
            priority_cuts: u16::try_from(map.priority_cuts)
                .expect("map.priority_cuts is in 1..=64"),
            node_limit: MAX_NODES,
        };
        let inputs = if map.objective == "delay" {
            let _bounds = ctx.env.live.phase("bounds");
            Some(delay_inputs(ctx, &snap, bit, libs, &lib, &map)?)
        } else {
            None
        };
        let run = inputs.as_ref().map(|i| DelayRun {
            model: &i.model,
            wire: &*i.wire,
            times: &i.times,
            rank: CutRank::Arrival { area_slot: true },
            relax: if map.relax == "worst" {
                Relax::Worst
            } else {
                Relax::PerOutput
            },
        });
        let mut t = ctx.db.begin();
        if run.is_some()
            && let Err(e) = clear_netlist(&mut t)
        {
            drop(t);
            return Err(e);
        }
        let mapping = ctx.env.live.phase("map");
        let mapped =
            match map_design_timed(bit, &lib, libs, &opts, &mut t, run.as_ref(), &|d, n| {
                ctx.env.live.progress(d, n);
            }) {
                Ok(m) => m,
                Err(diags) => {
                    drop(t);
                    return Err(fail(ctx, diags, "mapping"));
                }
            };
        drop(mapping);
        let _check = ctx.env.live.phase("check");
        if synth.self_check {
            let words = u32::try_from(check.sim_words).unwrap_or(u32::MAX);
            let opts = CheckOpts {
                sim_words: words,
                budget: Budget::conflicts(u64::try_from(sat.inproc_conflicts).unwrap_or(1)),
                escalation: u64::try_from(check.escalation_conflicts).unwrap_or(0),
                members: MEMBER_TRIES,
                local: check.local_match,
                seed: ctx.env.rng(TaskKey(0)).next_u64(),
            };
            let charged = ctx.env.job.charge(
                u64::from(bit.node_count())
                    .max(1)
                    .saturating_mul(u64::from(words)),
            );
            if let Err(e) = charged {
                drop(t);
                return Err(e);
            }
            if let Err(diags) = check_netlist_with(
                bit,
                t.design(),
                Some(&mapped.stats.lit_nets),
                &opts,
                &ctx.env.job,
                &|d, n| {
                    ctx.env.live.progress(d, n);
                },
            ) {
                drop(t);
                // The notes of the mapping (`SYN0513`) are not lost with the netlist.
                for note in mapped.notes {
                    ctx.env.emit(note);
                }
                return Err(fail(ctx, diags, "checking the netlist"));
            }
        } else {
            ctx.env.emit(Diagnostic::new(
                SYN0005,
                "pass synth.map was not compared with its input",
            ));
        }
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
            relaxed: inputs
                .as_ref()
                .map(|_| mapped.timing.iter().map(|(_, t)| t.relaxed).sum()),
            #[allow(
                clippy::cast_precision_loss,
                reason = "an arrival in fs is far below 2^53"
            )]
            worst_arrival_ps: inputs.as_ref().map(|_| {
                mapped
                    .timing
                    .iter()
                    .filter_map(|(_, t)| t.worst.last().copied())
                    .max()
                    .unwrap_or(0) as f64
                    / 1000.0
            }),
        };
        // The literal table, for the hints of `synth.check` and later readers.
        if let Err(e) = t.set_extension(Arc::new(StoredLitNets::new(&s.lit_nets))) {
            drop(t);
            return Err(Diagnostic::from(e));
        }
        let _ = t.commit("synth.map");
        record(ctx, &out);
        if let Some(i) = inputs {
            if let (Some(r), Some(w)) = (out.relaxed, out.worst_arrival_ps) {
                ctx.env
                    .events
                    .metric(None, "synth.map.relaxed", f64::from(r));
                ctx.env.events.metric(None, "synth.map.worst_arrival_ps", w);
            }
            for note in i.notes {
                ctx.env.emit(note);
            }
        }
        for note in mapped.notes {
            ctx.env.emit(note);
        }
        Ok(out)
    }
}
