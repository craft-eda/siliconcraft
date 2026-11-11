//! `place.split_ties`: one tie cell for each instance that a shared tie cell drives.
//!
//! `synth.insert_ties` makes one tie cell per constant value, so on the flat placed design one
//! tie output can drive pins and ports all over the die. This command gives each instance and
//! each port with a placed I/O pin that a tie output drives a tie cell of its own (the same
//! library cell, with only the output of that net used), puts the new cell at the lower left
//! corner of the instance, or at the I/O pin, it serves and places the new cells on free sites
//! with the placement of changed cells. A tie output with one such load is left as it is, and
//! so are ports without a placed I/O pin. A tie cell with nothing left on its outputs, and its
//! nets, are deleted.
//!
//! The plan is one serial pass over the tie outputs and the pins of their nets: it is as large
//! as the edit (the pins that move), so it is not parallel. Names are `tie_split_<k>` in
//! creation order (ascending tie instance, output pin, sink instance). The placement is the
//! one of `opt.repair_design` with `legalize_changed`.

use std::collections::{BTreeMap, BTreeSet};

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Registry as _, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_core::geom::{Orient, Point};
use sc_core::id::{InstId, LibCellId, ModuleId, NetId, PinId, PortId};
use sc_core::names::NameLookup;
use sc_db::{Design, MasterRef, PlaceStatus};
use sc_kernel::Ctx;
use sc_synth::tie_output;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::opt::{ChangedPlaced, Moved, place_cells, stats};
use crate::registry::Registry;
use crate::synth::tie::used_names;

pub(super) fn add(reg: &mut Registry) {
    reg.add(Box::new(SplitTiesCmd));
}

/// The parameters of `place.split_ties`: none.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitTiesParams {}

/// The output of `place.split_ties`.
#[derive(Debug, Default, Serialize, JsonSchema)]
pub struct SplitTiesOut {
    /// The tie outputs that drove more than one load and were split.
    pub nets_split: u64,
    /// The tie cells added, one for each instance that was moved.
    pub ties_added: u64,
    /// The tie cells deleted because nothing was left on their outputs.
    pub ties_removed: u64,
    /// The instance pins and ports moved to a new tie cell.
    pub pins_moved: u64,
    /// The placement of the new cells (absent when nothing was split).
    pub placed: Option<ChangedPlaced>,
}

/// One new tie cell: a copy of `cell` with output `pin` that drives `sinks` of one instance.
struct NewTie {
    module: ModuleId,
    cell: LibCellId,
    pin: String,
    sinks: Vec<PinId>,
    ports: Vec<PortId>,
    /// Where the cell starts, or none to leave it unplaced.
    at: Option<Point>,
    orient: Orient,
}

/// The edit: the new cells, and the old cells and nets that end up with no load.
#[derive(Default)]
struct Plan {
    ties: Vec<NewTie>,
    dead_insts: Vec<InstId>,
    dead_nets: Vec<NetId>,
    nets_split: u64,
}

/// The ports of a net with a placed I/O pin, and those without, by net.
type PortLoads = BTreeMap<u32, (Vec<PortId>, Vec<PortId>)>;

/// The place of the I/O pin of each port that has one, and the ports of each net: those with a
/// place (each gets a tie cell) and the count of those without.
fn port_loads(d: &Design) -> (BTreeMap<u32, Point>, PortLoads) {
    let mut port_at: BTreeMap<u32, Point> = BTreeMap::new();
    for i in 0..d.io_pins.len() {
        if d.io_pins.is_alive(sc_core::id::IoPinId::new(i))
            && *d.io_pins.status.get(i) != PlaceStatus::Unplaced
        {
            port_at
                .entry(d.io_pins.port.get(i).raw())
                .or_insert(*d.io_pins.at.get(i));
        }
    }
    let mut port_loads: PortLoads = BTreeMap::new();
    for i in 0..d.ports.len() {
        if *d.ports.alive.get(i)
            && let Some(n) = d.ports.net_of(PortId::new(i))
        {
            let e = port_loads.entry(n.raw()).or_default();
            if port_at.contains_key(&i) {
                e.0.push(PortId::new(i));
            } else {
                e.1.push(PortId::new(i));
            }
        }
    }
    (port_at, port_loads)
}

/// Plans the split of the tie outputs of `d`. Nothing changes the design.
fn plan(d: &Design) -> Plan {
    let mut out = Plan::default();
    let Some(libs) = d.libs.as_deref() else {
        return out;
    };
    let net_pins = d.net_pins();
    let (port_at, port_loads) = port_loads(d);
    for i in 0..d.insts.len() {
        let inst = InstId::new(i);
        if !*d.insts.alive.get(i) {
            continue;
        }
        let MasterRef::LibCell(cell) = *d.insts.master.get(i) else {
            continue;
        };
        let master = libs.master(cell);
        let tie_pins: BTreeSet<usize> = [false, true]
            .into_iter()
            .filter_map(|v| tie_output(master, v))
            .collect();
        if tie_pins.is_empty() {
            continue;
        }
        let mut leftover = false;
        let mut touched = false;
        let mut nets: Vec<NetId> = Vec::new();
        for pin in d.pins_of(inst) {
            let name = d.name(*d.pins.port.get(pin.raw()));
            let Some(&p) = tie_pins.iter().find(|&&p| master.pins[p].name == name) else {
                continue;
            };
            let Some(net) = *d.pins.net.get(pin.raw()) else {
                continue;
            };
            let mut by_inst: BTreeMap<u32, Vec<PinId>> = BTreeMap::new();
            for &s in net_pins.row(net.raw() as usize) {
                if s != pin {
                    by_inst
                        .entry(d.pins.inst.get(s.raw()).raw())
                        .or_default()
                        .push(s);
                }
            }
            let (mut ports, mut rest) = port_loads.get(&net.raw()).cloned().unwrap_or_default();
            // An unplaced tie cell gives its ports unplaced cells too; a placed one keeps the
            // ports that have no placed I/O pin.
            if *d.insts.status.get(i) == PlaceStatus::Unplaced {
                ports.append(&mut rest);
            }
            let kept = rest.len();
            if by_inst.len() + ports.len() <= 1 {
                leftover |= !by_inst.is_empty() || !ports.is_empty() || kept > 0;
                continue;
            }
            out.nets_split += 1;
            touched = true;
            leftover |= kept > 0;
            nets.push(net);
            for (sink_inst, sinks) in by_inst {
                out.ties.push(NewTie {
                    module: *d.insts.parent.get(i),
                    cell,
                    pin: master.pins[p].name.clone(),
                    sinks,
                    ports: Vec::new(),
                    at: (*d.insts.status.get(sink_inst) != PlaceStatus::Unplaced).then(|| Point {
                        x: *d.insts.x.get(sink_inst),
                        y: *d.insts.y.get(sink_inst),
                    }),
                    orient: *d.insts.orient.get(i),
                });
            }
            for port in ports {
                out.ties.push(NewTie {
                    module: *d.insts.parent.get(i),
                    cell,
                    pin: master.pins[p].name.clone(),
                    sinks: Vec::new(),
                    ports: vec![port],
                    at: port_at.get(&port.raw()).copied(),
                    orient: *d.insts.orient.get(i),
                });
            }
        }
        if touched && !leftover {
            out.dead_insts.push(inst);
            out.dead_nets.extend(nets);
        }
    }
    out
}

struct SplitTiesCmd;

impl Command<Ctx> for SplitTiesCmd {
    type Params = SplitTiesParams;
    type Output = SplitTiesOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "place.split_ties",
            "Give each instance that a shared tie cell drives a tie cell of its own",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_description(
            "Splits the tie cells that drive more than one load. `synth.insert_ties` makes one tie cell per constant value, so after placement one tie output can drive pins far apart, and the wire between them is long. This command gives every instance, and every port with a placed I/O pin, that a tie output drives a tie cell of its own: the same library cell with only that output used, put at the lower left corner of the instance (at the I/O pin for a port) and moved to the nearest free sites with the placement of changed cells (the cells around may move to make room; the repeaters and gates of a live clock tree are held). Pins of one instance that share a tie output stay together.

            The design may be unplaced or placed. A new cell takes the place of its load, and is placed only when the load is (a load of an unplaced tie cell, a port included, gets an unplaced cell, and global placement places it). Placed new cells go to the nearest free sites; on a placement that is not legal the note `OPT0056` says they take free sites only.\n\n\
            A tie output with one such load is left as it is. Ports without a placed I/O pin stay on a placed tie cell. A tie cell with nothing left on its outputs is deleted with its nets. The new cells are named `tie_split_<k>` in creation order, with the nets `tie_split_<k>_net`. Constants do not change, so the netlist stays equivalent. A legal placement stays legal. The result is the same at any thread count. A design with no shared tie cell is left as it is.",
        )
        .with_examples(const { &[Example::flow(
            "Split the tie cell of a legalised placement",
            r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "netlist"
command = "io.read_verilog"
params = { files = ["crates/sc-app/help/data/consts.v"] }

[[step]]
path = "ties"
command = "synth.insert_ties"

[[step]]
path = "floorplan"
command = "floorplan.init"
params = { utilisation = 0.5, aspect_ratio = 1.0, core_margin_um = 2.0, site = "unithd", io_layers_horizontal = ["met3"], io_layers_vertical = ["met2"] }

[[step]]
path = "global"
command = "place.global"
params = { init = "center" }

[[step]]
path = "legalize"
command = "place.legalize"
params = { scope = "all" }

[[step]]
path = "split"
command = "place.split_ties"
"#,
        )] })
        .with_see_also(&["synth.insert_ties", "place.legalize"])
        .with_diagnostics(&["KRN0002", "KRN0003"])
        .with_undoable(true)
        .with_cancellable(true)
        .with_facts(
            &[Fact::Library, Fact::Netlist],
            &[],
            &[Fact::Parasitics, Fact::GlobalRouted],
        )
    }

    fn run(&self, ctx: &mut Ctx, _: SplitTiesParams) -> Result<SplitTiesOut, Diagnostic> {
        let snap = ctx.db.snapshot();
        let d = &snap.design;
        let plan = plan(d);
        let mut out = SplitTiesOut {
            nets_split: plan.nets_split,
            ..SplitTiesOut::default()
        };
        if plan.ties.is_empty() {
            return Ok(out);
        }
        let modules: BTreeSet<u32> = plan.ties.iter().map(|t| t.module.raw()).collect();
        let mut used = used_names(d, &modules);
        let mut counters: BTreeMap<u32, u32> = BTreeMap::new();
        let mut t = ctx.db.begin();
        let mut made: BTreeSet<InstId> = BTreeSet::new();
        let mut added = 0u64;
        let applied = (|| {
            for tie in &plan.ties {
                let names = used.entry(tie.module.raw()).or_default();
                let k = counters.entry(tie.module.raw()).or_insert(0);
                let (name, net_name) = loop {
                    let name = format!("tie_split_{k}");
                    let net_name = format!("{name}_net");
                    *k += 1;
                    if !names.contains(&name) && !names.contains(&net_name) {
                        break (name, net_name);
                    }
                };
                names.insert(name.clone());
                names.insert(net_name.clone());
                let inst = t.add_inst(&name, tie.module, MasterRef::LibCell(tie.cell))?;
                let pin = t.add_pin(inst, &tie.pin)?;
                let net = t.add_net(&net_name, tie.module)?;
                t.connect(pin, Some(net))?;
                for &s in &tie.sinks {
                    t.connect(s, Some(net))?;
                }
                for &port in &tie.ports {
                    t.connect_port(port, Some(net))?;
                }
                if let Some(at) = tie.at {
                    t.place(inst, at, tie.orient, PlaceStatus::Placed)?;
                    made.insert(inst);
                }
                added += 1;
            }
            for &i in &plan.dead_insts {
                t.delete_inst(i)?;
            }
            t.delete_nets(&plan.dead_nets)
        })();
        if let Err(e) = applied {
            drop(t);
            return Err(Diagnostic::from(e));
        }
        let _ = t.commit("place.split_ties");
        out.ties_added = added;
        out.ties_removed = plan.dead_insts.len() as u64;
        out.pins_moved = plan
            .ties
            .iter()
            .map(|t| (t.sinks.len() + t.ports.len()) as u64)
            .sum();
        if made.is_empty() {
            return Ok(finish(ctx, out));
        }
        match place_cells(ctx, &made, false, "place split ties") {
            Ok(pl) => {
                let dists: Vec<i64> = pl.cells.iter().map(Moved::dist).collect();
                out.placed = Some(stats(&dists, pl.neighbours.len() as u64, pl.hpwl_dbu));
            }
            Err(e) => {
                let _ = ctx.db.undo();
                return Err(e);
            }
        }
        Ok(finish(ctx, out))
    }
}

/// Records the counts as metrics.
fn finish(ctx: &mut Ctx, out: SplitTiesOut) -> SplitTiesOut {
    #[allow(clippy::cast_precision_loss, reason = "counts for metrics")]
    for (name, v) in [
        ("nets_split", out.nets_split),
        ("ties_added", out.ties_added),
        ("ties_removed", out.ties_removed),
        ("pins_moved", out.pins_moved),
    ] {
        ctx.env
            .events
            .metric(None, &format!("place.split_ties.{name}"), v as f64);
    }
    out
}
