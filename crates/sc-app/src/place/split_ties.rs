//! `place.split_ties`: one tie cell for each load of a shared tie cell.
//!
//! the tie stage of `synthesize` (`ties`) makes one tie cell per constant value, so on a flat design one tie
//! output can drive pins and ports all over the die. This command gives each instance, and each
//! port, that a tie output drives a tie cell of its own (the same library cell, with only the
//! output of that net used). A new cell starts at the lower left corner of its instance, or at
//! the I/O pin of its port, when the old tie cell is placed and that load is placed; otherwise
//! it is left unplaced for global placement. Placed new cells are put on free sites with the
//! placement of changed cells. A tie output with one load is left as it is, and so are the
//! nets that another driver also drives (`APP0907`).
//!
//! Cost is proportional to the tie edit. The tie instances come from a parallel scan of the
//! instance rows (the tie function of each library cell is computed once); the pins of the tie
//! nets come from a parallel scan of the pin rows that keeps only those nets (no index of the
//! whole design is built); the names in use are found by a parallel scan for the prefix
//! `tie_split_` (a clash is rare). Planning and applying the edit are serial, as large as the
//! edit. Names are `tie_split_<k>` in creation order (ascending tie instance, output pin, sink
//! instance, then ports), so the result does not depend on the thread count.

use std::collections::{BTreeMap, BTreeSet};

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_core::geom::{Orient, Point};
use sc_core::hier_name::HierPath;
use sc_core::id::{InstId, IoPinId, LibCellId, ModuleId, NetId, PinId, PortId};
use sc_core::names::NameLookup;
use sc_db::dont_touch::DontTouch;
use sc_db::library::PinDirection;
use sc_db::{Design, HIER, HierRecord, LibSet, MasterRef, PlaceStatus, PortDir};
use sc_kernel::{Ctx, try_map};
use sc_synth::tie_output;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::codes::TIE_SPLIT_SKIPPED;
use sc_cmd_timing::{ChangedPlaced, place_cells, stats, undo_commits};
use sc_opt::guard::{Blocked, Fix, Guard};
use sc_opt::pass_placer::Moved;

/// Rows of a table per unit of the parallel scans.
const BLOCK: u32 = 1 << 16;

/// The prefix of the names of the new cells and nets.
const PREFIX: &str = "tie_split_";

pub(super) fn add(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>) {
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
    /// The tie cells added, one for each instance or port that was moved.
    pub ties_added: u64,
    /// The tie cells deleted because nothing was left on their outputs.
    pub ties_removed: u64,
    /// The instance pins and ports moved to a new tie cell.
    pub pins_moved: u64,
    /// The tie nets left as they are (`APP0907`).
    pub nets_skipped: u64,
    /// The placement of the new cells (absent when none was placed).
    pub placed: Option<ChangedPlaced>,
}

/// One new tie cell: a copy of `cell` with output pin `pin` that drives `sinks` of one instance
/// or one port.
struct NewTie {
    module: ModuleId,
    cell: LibCellId,
    /// The index of the output pin in the master.
    pin: usize,
    sinks: Vec<PinId>,
    ports: Vec<PortId>,
    /// Where the cell starts, or none to leave it unplaced.
    at: Option<Point>,
    orient: Orient,
}

/// The edit: the new cells, the old cells and nets that end up with no load and the output pins
/// of old cells that are left with an empty net.
#[derive(Default)]
struct Plan {
    ties: Vec<NewTie>,
    dead_insts: Vec<InstId>,
    dead_nets: Vec<NetId>,
    disconnect: Vec<PinId>,
    nets_split: u64,
    skipped: Vec<Diagnostic>,
    /// The tie cells and nets that a mark (`(* keep *)`, `set_dont_touch`) left as they are.
    blocked: Blocked,
    /// The tie nets that a mark left as they are (one for each tie output that was left out).
    nets_blocked: u64,
}

/// One output of a tie cell that drives a net.
struct Out {
    inst: InstId,
    pin: PinId,
    /// The index of the output pin in the master.
    idx: usize,
    net: NetId,
}

/// The output pins that make each library cell a tie cell (empty for any other cell). Computed
/// once for the library, not per instance.
fn tie_outputs(libs: &LibSet) -> Vec<Vec<usize>> {
    (0..libs.cell_count())
        .map(|c| {
            let m = libs.master(LibCellId::new(c));
            let mut v: Vec<usize> = [false, true]
                .into_iter()
                .filter_map(|value| tie_output(m, value))
                .collect();
            v.sort_unstable();
            v.dedup();
            v
        })
        .collect()
}

/// The live instances that are tie cells, ascending, by a parallel scan of the instance rows.
fn tie_insts(d: &Design, ties: &[Vec<usize>]) -> Result<Vec<InstId>, Diagnostic> {
    let blocks: Vec<u32> = (0..d.insts.len().div_ceil(BLOCK)).collect();
    let parts = try_map(&blocks, |_, &b| {
        let lo = b * BLOCK;
        let hi = lo.saturating_add(BLOCK).min(d.insts.len());
        Ok((lo..hi)
            .filter(|&i| {
                *d.insts.alive.get(i)
                    && matches!(*d.insts.master.get(i), MasterRef::LibCell(c)
                        if !ties[c.raw() as usize].is_empty())
            })
            .map(InstId::new)
            .collect::<Vec<_>>())
    })?;
    Ok(parts.into_iter().flatten().collect())
}

/// The live pins on the nets of `nets` (sorted), by net, in pin order, by a parallel scan of the
/// pin rows that keeps only those nets.
fn pins_of_nets(d: &Design, nets: &[u32]) -> Result<BTreeMap<u32, Vec<PinId>>, Diagnostic> {
    let blocks: Vec<u32> = (0..d.pins.len().div_ceil(BLOCK)).collect();
    let parts = try_map(&blocks, |_, &b| {
        let lo = b * BLOCK;
        let hi = lo.saturating_add(BLOCK).min(d.pins.len());
        Ok((lo..hi)
            .filter(|&p| *d.pins.alive.get(p))
            .filter_map(|p| {
                let n = d.pins.net.get(p).as_ref()?.raw();
                nets.binary_search(&n).ok().map(|_| (n, PinId::new(p)))
            })
            .collect::<Vec<_>>())
    })?;
    let mut out: BTreeMap<u32, Vec<PinId>> = BTreeMap::new();
    for (n, p) in parts.into_iter().flatten() {
        out.entry(n).or_default().push(p);
    }
    Ok(out)
}

/// The names of the instances and nets that start with [`PREFIX`], as `(module, name)`, by a
/// parallel scan of both tables.
fn used_names(d: &Design) -> Result<BTreeSet<(u32, String)>, Diagnostic> {
    let scan = |len: u32,
                alive: &(dyn Fn(u32) -> bool + Sync),
                row: &(dyn Fn(u32) -> (u32, sc_core::id::NameId) + Sync)|
     -> Result<Vec<(u32, String)>, Diagnostic> {
        let blocks: Vec<u32> = (0..len.div_ceil(BLOCK)).collect();
        let parts = try_map(&blocks, |_, &b| {
            let lo = b * BLOCK;
            let hi = lo.saturating_add(BLOCK).min(len);
            Ok((lo..hi)
                .filter(|&i| alive(i))
                .filter_map(|i| {
                    let (m, n) = row(i);
                    let text = d.name(n);
                    sc_core::hier_name::split_leaf(text)
                        .1
                        .starts_with(PREFIX)
                        .then(|| (m, text.to_owned()))
                })
                .collect::<Vec<_>>())
        })?;
        Ok(parts.into_iter().flatten().collect())
    };
    let mut out: BTreeSet<(u32, String)> = scan(d.insts.len(), &|i| *d.insts.alive.get(i), &|i| {
        (d.insts.parent.get(i).raw(), *d.insts.name.get(i))
    })?
    .into_iter()
    .collect();
    out.extend(scan(d.nets.len(), &|i| *d.nets.alive.get(i), &|i| {
        (d.nets.parent.get(i).raw(), *d.nets.name.get(i))
    })?);
    Ok(out)
}

/// The direction of `pin` of a library cell instance, or none for an instance of a module.
fn pin_direction(d: &Design, libs: &LibSet, pin: PinId) -> Option<PinDirection> {
    let inst = d.pins.inst.get(pin.raw()).raw();
    let MasterRef::LibCell(c) = *d.insts.master.get(inst) else {
        return None;
    };
    let name = d.name(*d.pins.port.get(pin.raw()));
    libs.master(c)
        .pins
        .iter()
        .find(|p| p.name == name)
        .map(|p| p.direction)
}

/// The loads of one tie output, or the reason it is left alone.
struct Loads {
    /// The sink pins by instance, ascending.
    by_inst: BTreeMap<u32, Vec<PinId>>,
    /// The ports with a placed I/O pin, then the ports without one.
    ports: Vec<PortId>,
    unplaced_ports: Vec<PortId>,
}

/// Sorts the other pins and ports of the net of `out` into loads. Returns the reason when the
/// net has another driver or a pin whose direction is not known.
fn loads_of(
    d: &Design,
    libs: &LibSet,
    out: &Out,
    pins: &[PinId],
    ports: &[PortId],
    port_at: &BTreeMap<u32, Point>,
) -> Result<Loads, String> {
    let mut by_inst: BTreeMap<u32, Vec<PinId>> = BTreeMap::new();
    for &s in pins {
        if s == out.pin {
            continue;
        }
        let inst = d.pins.inst.get(s.raw()).raw();
        let who = || {
            format!(
                "`{}` of `{}`",
                d.name(*d.pins.port.get(s.raw())),
                d.name(*d.insts.name.get(inst))
            )
        };
        match pin_direction(d, libs, s) {
            Some(PinDirection::Input) => by_inst.entry(inst).or_default().push(s),
            Some(_) => return Err(format!("pin {} drives it too", who())),
            None => return Err(format!("pin {} is of an instance of a module", who())),
        }
    }
    let (mut placed, mut unplaced) = (Vec::new(), Vec::new());
    for &p in ports {
        if *d.ports.dir.get(p.raw()) != PortDir::Output {
            return Err(format!(
                "port `{}` is an input or bidirectional port",
                d.name(*d.ports.name.get(p.raw()))
            ));
        }
        if port_at.contains_key(&p.raw()) {
            placed.push(p);
        } else {
            unplaced.push(p);
        }
    }
    Ok(Loads {
        by_inst,
        ports: placed,
        unplaced_ports: unplaced,
    })
}

/// The place of the I/O pin of each port in `ports` that has a placed one.
fn port_places(d: &Design, ports: &BTreeSet<u32>) -> BTreeMap<u32, Point> {
    let mut out = BTreeMap::new();
    for i in 0..d.io_pins.len() {
        let port = d.io_pins.port.get(i).raw();
        if ports.contains(&port)
            && d.io_pins.is_alive(IoPinId::new(i))
            && *d.io_pins.status.get(i) != PlaceStatus::Unplaced
        {
            out.entry(port).or_insert(*d.io_pins.at.get(i));
        }
    }
    out
}

/// The outputs of the tie cells of `d` that drive a net, in instance then pin order.
fn tie_outs(d: &Design, libs: &LibSet) -> Result<Vec<Out>, Diagnostic> {
    let tie_pins = tie_outputs(libs);
    let mut outs: Vec<Out> = Vec::new();
    for inst in tie_insts(d, &tie_pins)? {
        let MasterRef::LibCell(c) = *d.insts.master.get(inst.raw()) else {
            continue;
        };
        for pin in d.pins_of(inst) {
            let name = d.name(*d.pins.port.get(pin.raw()));
            let Some(&idx) = tie_pins[c.raw() as usize]
                .iter()
                .find(|&&p| libs.master(c).pins[p].name == name)
            else {
                continue;
            };
            if let Some(net) = *d.pins.net.get(pin.raw()) {
                outs.push(Out {
                    inst,
                    pin,
                    idx,
                    net,
                });
            }
        }
    }
    Ok(outs)
}

/// The ports on the nets `nets` (sorted), by net, and the place of the placed I/O pin of each.
fn tie_ports(d: &Design, nets: &[u32]) -> (BTreeMap<u32, Vec<PortId>>, BTreeMap<u32, Point>) {
    let mut ports: BTreeMap<u32, Vec<PortId>> = BTreeMap::new();
    for i in 0..d.ports.len() {
        if *d.ports.alive.get(i)
            && let Some(n) = d.ports.net_of(PortId::new(i))
            && nets.binary_search(&n.raw()).is_ok()
        {
            ports.entry(n.raw()).or_default().push(PortId::new(i));
        }
    }
    let wanted: BTreeSet<u32> = ports.values().flatten().map(|p| p.raw()).collect();
    let port_at = port_places(d, &wanted);
    (ports, port_at)
}

/// Plans the split of the tie outputs of `d`. Nothing changes the design.
fn plan(d: &Design, marks: &DontTouch) -> Result<Plan, Diagnostic> {
    let mut plan = Plan::default();
    let mut guard = Guard::new(d, marks);
    let Some(libs) = d.libs.as_deref() else {
        return Ok(plan);
    };
    let outs = tie_outs(d, libs)?;
    if outs.is_empty() {
        return Ok(plan);
    }
    let mut nets: Vec<u32> = outs.iter().map(|o| o.net.raw()).collect();
    nets.sort_unstable();
    nets.dedup();
    let pins = pins_of_nets(d, &nets)?;
    let (ports, port_at) = tie_ports(d, &nets);
    // Per tie instance: whether a load stays on it, and the nets it ends up with no load on.
    let mut stay: BTreeMap<u32, bool> = BTreeMap::new();
    let mut emptied: BTreeMap<u32, Vec<(PinId, NetId)>> = BTreeMap::new();
    let mut touched: BTreeSet<u32> = BTreeSet::new();
    for out in &outs {
        let i = out.inst.raw();
        let row =
            |m: &BTreeMap<u32, Vec<PinId>>| m.get(&out.net.raw()).cloned().unwrap_or_default();
        let net_name = d.name(*d.nets.name.get(out.net.raw()));
        // The one check of the edit API: a marked tie cell or net is left as it is.
        let free = guard.inst_free(out.inst, Fix::Split) & guard.net_free(out.net, Fix::Split);
        if !free {
            *stay.entry(i).or_default() = true;
            plan.nets_blocked += 1;
            continue;
        }
        let skip = (*d.insts.status.get(i) == PlaceStatus::Fixed)
            .then(|| "the tie cell is fixed".to_owned());
        let loads = match skip {
            Some(why) => Err(why),
            None => loads_of(
                d,
                libs,
                out,
                &row(&pins),
                ports.get(&out.net.raw()).map_or(&[][..], Vec::as_slice),
                &port_at,
            ),
        };
        let mut loads = match loads {
            Ok(l) => l,
            Err(why) => {
                *stay.entry(i).or_default() = true;
                plan.skipped.push(Diagnostic::new(
                    TIE_SPLIT_SKIPPED,
                    format!("tie net `{net_name}` is left as it is: {why}"),
                ));
                continue;
            }
        };
        let old_unplaced = *d.insts.status.get(i) == PlaceStatus::Unplaced;
        // An unplaced tie cell gives its ports unplaced cells too; a placed one keeps the ports
        // that have no placed I/O pin.
        if old_unplaced {
            loads.ports.append(&mut loads.unplaced_ports);
        }
        let kept = loads.unplaced_ports.len();
        if loads.by_inst.len() + loads.ports.len() <= 1 {
            let any = !loads.by_inst.is_empty() || !loads.ports.is_empty() || kept > 0;
            *stay.entry(i).or_default() |= any;
            continue;
        }
        plan.nets_split += 1;
        touched.insert(i);
        *stay.entry(i).or_default() |= kept > 0;
        if kept == 0 {
            emptied.entry(i).or_default().push((out.pin, out.net));
        }
        let (module, orient) = (*d.insts.parent.get(i), *d.insts.orient.get(i));
        let make = |sinks: Vec<PinId>, ports: Vec<PortId>, at: Option<Point>| NewTie {
            module,
            cell: match *d.insts.master.get(i) {
                MasterRef::LibCell(c) => c,
                MasterRef::Module(_) => unreachable!("a tie cell is a library cell"),
            },
            pin: out.idx,
            sinks,
            ports,
            at: at.filter(|_| !old_unplaced),
            orient,
        };
        for (sink_inst, sinks) in loads.by_inst {
            let at = (*d.insts.status.get(sink_inst) != PlaceStatus::Unplaced).then(|| Point {
                x: *d.insts.x.get(sink_inst),
                y: *d.insts.y.get(sink_inst),
            });
            plan.ties.push(make(sinks, Vec::new(), at));
        }
        for port in loads.ports {
            plan.ties.push(make(
                Vec::new(),
                vec![port],
                port_at.get(&port.raw()).copied(),
            ));
        }
    }
    retire(&mut plan, &touched, &stay, &mut emptied);
    plan.blocked = guard.finish();
    Ok(plan)
}

/// What becomes of each tie cell that was split: it is deleted when nothing stays on it, else
/// the pins of its emptied nets are disconnected. The emptied nets are deleted.
fn retire(
    plan: &mut Plan,
    touched: &BTreeSet<u32>,
    stay: &BTreeMap<u32, bool>,
    emptied: &mut BTreeMap<u32, Vec<(PinId, NetId)>>,
) {
    for &i in touched {
        let empty = emptied.remove(&i).unwrap_or_default();
        if stay.get(&i).copied().unwrap_or(false) {
            plan.disconnect.extend(empty.iter().map(|e| e.0));
        } else {
            plan.dead_insts.push(InstId::new(i));
        }
        plan.dead_nets.extend(empty.iter().map(|e| e.1));
    }
}

/// Adds the cells of `plan` to the transaction `t`. Returns the placed new cells and the count
/// of all new cells.
fn apply(
    t: &mut sc_db::Txn<'_>,
    d: &Design,
    libs: &LibSet,
    plan: &Plan,
) -> Result<(BTreeSet<InstId>, u64), sc_db::DbError> {
    let used = used_names(d).unwrap_or_default();
    let mut counters: BTreeMap<u32, u32> = BTreeMap::new();
    let mut made: BTreeSet<InstId> = BTreeSet::new();
    let mut added = 0u64;
    let lookup = d
        .ext::<HierRecord>(&HIER)
        .filter(|r| r.is_flat())
        .map(HierRecord::scope_lookup);
    for tie in &plan.ties {
        // In a flat design with a record the cell and its net sit in the common parent scope of
        // its sinks (a port is at the top). A tie with no sink stays in the top scope.
        let scope = match &lookup {
            Some(lookup) => {
                let sinks = tie
                    .sinks
                    .iter()
                    .map(|p| d.name(*d.insts.name.get(d.pins.inst.get(p.raw()).raw())))
                    .chain(tie.ports.iter().map(|_| ""));
                lookup.common_scope(sinks)
            }
            _ => HierPath::root(),
        };
        let k = counters.entry(tie.module.raw()).or_insert(0);
        let (name, net_name) = loop {
            let name = scope.object(&format!("{PREFIX}{k}"));
            let net_name = format!("{name}_net");
            *k += 1;
            let m = tie.module.raw();
            if !used.contains(&(m, name.clone())) && !used.contains(&(m, net_name.clone())) {
                break (name, net_name);
            }
        };
        let inst = t.add_inst(&name, tie.module, MasterRef::LibCell(tie.cell))?;
        let pin = t.add_pin(inst, &libs.master(tie.cell).pins[tie.pin].name)?;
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
    for &p in &plan.disconnect {
        t.connect(p, None)?;
    }
    for &i in &plan.dead_insts {
        t.delete_inst(i)?;
    }
    t.delete_nets(&plan.dead_nets)?;
    Ok((made, added))
}

struct SplitTiesCmd;

impl Command<Ctx> for SplitTiesCmd {
    type Params = SplitTiesParams;
    type Output = SplitTiesOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "place.split_ties",
            "Give each load of a shared tie cell a tie cell of its own",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_description(
            "Splits the tie cells that drive more than one load. The tie stage of `synthesize` (`ties`) makes one tie cell per constant value, so one tie output can drive pins far apart, and the wire between them is long. This command gives every instance, and every port, that a tie output drives a tie cell of its own: the same library cell with only that output used. Pins of one instance that share a tie output stay together. A tie output with one load is left as it is.\n\n\
            The design may be unplaced or placed. When the old tie cell is placed, a new cell starts at the lower left corner of its instance (at the I/O pin for a port) if that load is placed, and is moved to the nearest free sites with the placement of changed cells (the cells around may move to make room; the repeaters and gates of a live clock tree are held; on a placement that is not legal the note `OPT0056` says they take free sites only). When the old tie cell is unplaced, or the load is not placed, the new cell is left unplaced and global placement places it; a new unplaced cell in a placed design means the placement is no longer complete. A port without a placed I/O pin stays on a placed old tie cell.\n\n\
            A tie net is left as it is, with a note (`APP0907`), when another output or a bidirectional pin drives it, an input or bidirectional port is on it, a pin on it is of an instance of a module, or the tie cell is fixed. A tie cell or net that is kept (`(* keep *)`) or `set_dont_touch` is left as it is with a note (`OPT0090`), as every step that edits the netlist does. A tie cell with nothing left on its outputs is deleted with its nets; when only one output of a cell is split, its pin is disconnected and its empty net is deleted. The new cells are named `tie_split_<k>` in creation order, with the nets `tie_split_<k>_net`; a name in use is skipped. Constants do not change, so the netlist stays equivalent. The result is the same at any thread count. A design with no shared tie cell is left as it is, and a failed placement undoes the edit.",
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
command = "synthesize"
params = { from = "ties", to = "ties" }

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
        .with_see_also(&["synthesize", "place.legalize"])
        .with_diagnostics(&["APP0907", "OPT0056", "OPT0090", "KRN0002", "KRN0003"])
        .with_undoable(true)
        .with_cancellable(true)
        .with_facts(
            &[Fact::Library, Fact::Netlist],
            &[],
            &[
                Fact::Placed,
                Fact::Legal,
                Fact::Parasitics,
                Fact::GlobalRouted,
            ],
        )
    }

    fn run(&self, ctx: &mut Ctx, _: SplitTiesParams) -> Result<SplitTiesOut, Diagnostic> {
        let snap = ctx.db.snapshot();
        let d = &snap.design;
        let marks = sc_timing::ctx::dont_touch_marks(ctx)?;
        let mut plan = plan(d, &marks)?;
        let nets_skipped = plan.skipped.len() as u64 + plan.nets_blocked;
        for n in plan.skipped.drain(..) {
            ctx.env.emit(n);
        }
        for n in plan.blocked.diagnostics("place.split_ties", d, d) {
            ctx.env.emit(n);
        }
        let mut out = SplitTiesOut {
            nets_split: plan.nets_split,
            nets_skipped,
            ..SplitTiesOut::default()
        };
        let Some(libs) = d.libs.as_deref().filter(|_| !plan.ties.is_empty()) else {
            return Ok(finish(ctx, out));
        };
        let mut t = ctx.db.begin();
        let (made, added) = match apply(&mut t, d, libs, &plan) {
            Ok(r) => r,
            Err(e) => {
                drop(t);
                return Err(Diagnostic::from(e));
            }
        };
        let change = t.commit("place.split_ties");
        for note in change.notes {
            ctx.env.emit(note);
        }
        out.ties_added = added;
        out.ties_removed = plan.dead_insts.len() as u64;
        out.pins_moved = plan
            .ties
            .iter()
            .map(|t| (t.sinks.len() + t.ports.len()) as u64)
            .sum();
        if !made.is_empty() {
            match place_cells(&mut ctx.cx(), &made, false, "place split ties") {
                Ok(pl) => {
                    let dists: Vec<i64> = pl.cells.iter().map(Moved::dist).collect();
                    out.placed = Some(stats(&dists, pl.neighbours.len() as u64, pl.hpwl_dbu));
                }
                Err(e) => return Err(undo_commits(&mut ctx.cx(), 1, e)),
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
        ("nets_skipped", out.nets_skipped),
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
