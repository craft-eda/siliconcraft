//! `floorplan.place_pins`: automatic I/O pin placement by slot assignment on the current cell
//! placement.
//!
//! The slots, rules and assignment are in `sc_pins` (`assign`); this command reads the design,
//! makes the anchor of each port from the placed cells, calls it and replaces the pins that are
//! not fixed in one transaction.
//!
//! The anchors (`anchor`):
//! - `net`: the box of the other pins of the port's net, so the cost is the net's HPWL with the
//!   pin in the slot (the reference pin placer, Bandeira et al. 2020);
//! - `centroid`: the mean point of those pins;
//! - `crossing`: the point where the line from the centre of the pin boundary through that mean
//!   point meets the boundary, where a straight route from the core to the net would cross it;
//! - `registers`: the box of the register pins that the port's net reaches through
//!   combinational cells (the registers it loads for an input, those that drive it for an
//!   output). Our own variant, with no published source; it is measured on the design page.
//!
//! A port without another placed pin on its net has the centre of the pin boundary as anchor
//! (the reference's rule for pins of unplaced cells), note `PIN0040`. The anchors are made in
//! parallel, one port per task; the register walk of a port costs the combinational cone it
//! crosses.

use std::collections::HashSet;
use std::fmt::Write as _;

use rayon::prelude::*;
use sc_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_core::geom::{Orient, Point, Rect};
use sc_core::id::{IoPinId, PinId, PortId};
use sc_db::library::model::PinDirection;
use sc_db::{Design, MasterRef, PlaceStatus};
use sc_kernel::Ctx;
use sc_pins::{Anchor, Limit, Method, PinAt, Settings, Want, codes};
use sc_place::model::{PinOrigin, PlaceModel};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::pins::{boundary_of, context, resolved, stored_geometry, top_ports};

pub(crate) fn add(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>) {
    reg.add(Box::new(PlacePinsCmd));
}

/// The section size of the reference pin placer.
const SECTION_SLOTS: u32 = 200;

/// How the ports that are in no group or mirrored pair get their slots.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum MethodParam {
    /// Sections of the free slots and an exact assignment per section.
    Assign,
    /// Each port in port order takes the free slot with the lowest cost.
    Nearest,
}

/// What pulls the pin of a port.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum AnchorParam {
    /// The box of the other pins of the port's net: the cost is the net's HPWL.
    Net,
    /// The mean point of the other pins of the port's net.
    Centroid,
    /// Where the line from the boundary centre through the net's mean point meets the boundary.
    Crossing,
    /// The box of the registers the port's net reaches through combinational cells.
    Registers,
}

/// The parameters of `floorplan.place_pins`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlacePinsParams {
    /// `assign` (sections and an exact assignment per section) or `nearest` (each port in port
    /// order takes its cheapest free slot).
    pub method: MethodParam,
    /// What pulls a pin: `net`, `centroid`, `crossing` or `registers`. Not given: `net` (note
    /// `PIN0037`).
    #[serde(default)]
    pub anchor: Option<AnchorParam>,
    /// The largest number of slots of a section of `assign`, above 0. Not given: 200 (note
    /// `PIN0037`).
    #[serde(default)]
    pub section_slots: Option<u32>,
    /// The largest move of a pin in microns (Manhattan), 0 or more; a port without a pin may go
    /// anywhere. Not given: no limit (note `PIN0037`).
    #[serde(default)]
    pub max_move_um: Option<f64>,
}

/// The output of `floorplan.place_pins`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct PlacePinsOut {
    /// The pins placed.
    pub placed: u32,
    /// The fixed pins kept.
    pub fixed: u32,
    /// The pins removed (placed pins that were not fixed).
    pub removed: u32,
    /// The sections of `assign`; 0 for `nearest`.
    pub sections: u32,
    /// The summed cost of the placed pins in DBU: the half-perimeter of each anchor with its
    /// pin (with `anchor = "net"` the HPWL of the port nets, each counted once per port).
    pub cost_dbu: f64,
}

struct PlacePinsCmd;

impl Command<Ctx> for PlacePinsCmd {
    type Params = PlacePinsParams;
    type Output = PlacePinsOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "floorplan.place_pins",
            "Place the I/O pins by the current cell placement",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_description(
            "Places one pin on a free slot for every port of the top module without a fixed pin, by the current placement of the cells, and removes the pins that are not fixed. The slots are those of the stored pin geometry (`floorplan.init`): tracks of the pin layers on the edges of the pin boundary, at the minimum spacing and outside the corner keep-out, without the excluded intervals, the slots near fixed pins and the slots behind macros. A slot is behind a macro when a placed macro, grown by its halo, spans its position along the edge with less than one site between it and the core edge, and has obstruction or pin shapes on the slot's layer (note `PIN0074` with the count per edge); too few slots left in front of the macros is `PIN0075`. The cost of a slot for a port is the half-perimeter of the box of its anchor and the slot: with `anchor = \"net\"` the HPWL of the port's net with the pin in that slot.\n\n\
            Groups are placed first (a run of consecutive free slots on one edge, ordered groups in list order), then mirrored pairs (two slots across the boundary from each other), then the other ports by `method`: `assign` cuts the free slots of each edge into sections of at most `section_slots`, sends each port in port order to the section with the lowest cost at its middle that has room, and solves each section exactly by the Hungarian method, the sections in parallel; `nearest` gives each port in port order its cheapest free slot. Edge intervals and layer rules hold, and `max_move_um` keeps a pin near the pin it replaces. The order of a flow is place, place the pins, place again; a second run with `max_move_um` refines.\n\n\
            `anchor` is `net`, `centroid` (the mean point of the other pins of the net), `crossing` (where the line from the boundary centre through that point meets the boundary) or `registers` (the box of the registers the net reaches through combinational cells; a port that reaches none takes the box of its net, note `PIN0041`). A port whose net has no other placed pin takes the boundary centre (note `PIN0040`). A setting not given takes its default (note `PIN0037`); a value out of range is `PIN0039`. Too few free slots is `PIN0004`, a group, pair or port without a slot it may use `PIN0038`. A design without pin geometry is `PIN0015`. A port whose net reaches the outer pin of a signal pad (a pad port; its terminal is on its pad) gets no pin and keeps the pins it has; the step finds them from the netlist alone, so a pad cell with no outer pin that can be named is `FLP0082` and a pad with two ports or a port with two pads `FLP0083`. A failed run changes nothing.",
        )
        .with_examples(const { &[Example::flow(
            "Place the pins after a first global placement",
            concat!(
                r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "netlist"
command = "io.read_verilog"
params = { files = ["crates/sc-io/testdata/verilog/sky130_flat.v"] }

[[step]]
path = "floorplan"
command = "floorplan.init"
params = { utilisation = 0.5, aspect_ratio = 1.0, core_margin_um = 2.0, site = "unithd", io_layers_horizontal = ["met3"], io_layers_vertical = ["met2"], pins = "none" }

[[step]]
path = "global"
command = "place.global"
params = { init = "center" }
"#,
                r#"
[[step]]
path = "pins"
command = "floorplan.place_pins"
params = { method = "assign", anchor = "net", section_slots = 200 }
"#
            ),
        )]})
        .with_see_also(&["floorplan.init", "floorplan.pin_rules", "floorplan.pin_check", "place.global"])
        .with_diagnostics(&["FLP0009", "FLP0010", "PIN0004", "PIN0007", "PIN0009", "PIN0013", "PIN0015", "PIN0021", "PIN0037", "PIN0038", "PIN0074", "PIN0075", "PIN0039", "PIN0040", "PIN0041", "FLP0082", "FLP0083", "PLC0001", "PLC0003"])
        .with_undoable(true)
        .with_facts(
            &[Fact::Library, Fact::Netlist, Fact::Floorplan, Fact::Placed],
            &[],
            &[Fact::Parasitics],
        )
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one pass: read, anchors, assign, commit"
    )]
    fn run(&self, ctx: &mut Ctx, p: PlacePinsParams) -> Result<PlacePinsOut, Diagnostic> {
        let mut notes = Vec::new();
        let anchor = p.anchor.unwrap_or_else(|| {
            notes.push(default_note("anchor is not given: net (the HPWL of the port's net, as the reference pin placer)"));
            AnchorParam::Net
        });
        let section_slots = match p.section_slots {
            Some(0) => {
                return Err(Diagnostic::new(
                    codes::BAD_ASSIGN_VALUE,
                    "section_slots is 0; it must be above 0",
                ));
            }
            Some(n) => n,
            None => {
                notes.push(default_note(&format!(
                    "section_slots is not given: {SECTION_SLOTS} (the section size of the reference pin placer)"
                )));
                SECTION_SLOTS
            }
        };
        let snap = ctx.db.snapshot();
        let d = &snap.design;
        let (libs, top) = context(d)?;
        let max_move = match p.max_move_um {
            None => {
                notes.push(default_note(
                    "max_move_um is not given: a pin may move any distance",
                ));
                None
            }
            Some(v) => {
                let units = sc_core::units::DbuPerMicron::new(libs.dbu_per_micron()).ok();
                let dbu = units
                    .filter(|_| v.is_finite() && v >= 0.0)
                    .and_then(|u| u.to_dbu(v).ok());
                let Some(dbu) = dbu else {
                    return Err(Diagnostic::new(
                        codes::BAD_ASSIGN_VALUE,
                        format!(
                            "max_move_um is {v}; it must be a finite number of microns, 0 or more, that is a whole number of DBU within the coordinate range"
                        ),
                    ));
                };
                Some(i64::from(dbu))
            }
        };
        let req = stored_geometry(d)?;
        let geo = resolved(d, libs, &req)?;
        let boundary = boundary_of(d, libs, geo.boundary)?;
        let (ids, names) = top_ports(d, top);
        let rules = sc_pins::record_of(d)
            .map(|r| r.rules.clone())
            .unwrap_or_default();
        let bound = sc_pins::bind(&rules, &geo, boundary, &names)?;
        let (model, _) = PlaceModel::build(&snap, &ctx.env.job)?;

        // The pins of the top ports: fixed ones stay, the others are replaced.
        let index: std::collections::HashMap<PortId, usize> =
            ids.iter().enumerate().map(|(i, &q)| (q, i)).collect();
        // A pad port has its terminal on its pad: the pins are left alone.
        let mut pad = vec![false; ids.len()];
        for p in sc_floorplan::pads::pad_ports(d, libs, top)? {
            if let Some(&i) = index.get(&p.port) {
                pad[i] = true;
            }
        }
        let t = &d.io_pins;
        let mut fixed: Vec<PinAt> = Vec::new();
        let mut current: Vec<Option<Point>> = vec![None; ids.len()];
        let mut removed: Vec<IoPinId> = Vec::new();
        for i in 0..t.len() {
            if !*t.alive.get(i) {
                continue;
            }
            let Some(&port) = index.get(t.port.get(i)) else {
                continue;
            };
            if pad[port] {
                continue;
            }
            let status = *t.status.get(i);
            if status == PlaceStatus::Fixed {
                fixed.push(PinAt {
                    port,
                    at: *t.at.get(i),
                    layer: t.layer_of(IoPinId::new(i)),
                    shape: Some(*t.shape.get(i)),
                });
            } else {
                if status != PlaceStatus::Unplaced && current[port].is_none() {
                    current[port] = Some(*t.at.get(i));
                }
                removed.push(IoPinId::new(i));
            }
        }
        let mut held = vec![false; ids.len()];
        for f in &fixed {
            held[f.port] = true;
        }
        let to_place: Vec<usize> = (0..ids.len()).filter(|&i| !held[i] && !pad[i]).collect();

        // The anchors.
        let nets = PortNets::new(d, &model, &held)?;
        let centre = [
            i64::from(boundary.lo.x) + i64::from(boundary.hi.x),
            i64::from(boundary.lo.y) + i64::from(boundary.hi.y),
        ];
        let made: Vec<(Anchor, bool, bool)> = to_place
            .par_iter()
            .map(|&i| nets.anchor(d, ids[i], anchor, centre, boundary))
            .collect();
        let lonely: Vec<&str> = to_place
            .iter()
            .zip(&made)
            .filter(|(_, m)| m.1)
            .map(|(&i, _)| names[i].as_str())
            .collect();
        if !lonely.is_empty() {
            notes.push(Diagnostic::new(
                codes::NO_NET_PINS,
                format!(
                    "{} ports have no other placed pin on their net and take the centre of the {} as anchor: {}",
                    lonely.len(),
                    geo.boundary.name(),
                    first_names(&lonely)
                ),
            ));
        }
        let no_regs: Vec<&str> = to_place
            .iter()
            .zip(&made)
            .filter(|(_, m)| m.2)
            .map(|(&i, _)| names[i].as_str())
            .collect();
        if !no_regs.is_empty() {
            notes.push(Diagnostic::new(
                codes::NO_REGISTERS,
                format!(
                    "{} ports reach no register through combinational cells and take the box of their net as anchor: {}",
                    no_regs.len(),
                    first_names(&no_regs)
                ),
            ));
        }
        let wants: Vec<Want> = to_place
            .iter()
            .zip(&made)
            .map(|(&i, m)| Want {
                port: i,
                anchor: m.0,
                limit: max_move.and_then(|max| current[i].map(|at| Limit { at, max })),
            })
            .collect();
        let grid = geo.grid(boundary);
        // The slots behind macros take no pin.
        let covers = sc_floorplan::halo::pin_covers(d, libs, boundary);
        let mut behind = [0usize; 4];
        let free: Vec<u64> = bound
            .free_slots(&grid, &geo, &fixed)
            .into_iter()
            .filter(|&i| {
                let Some(slot) = grid.get(i) else {
                    return false;
                };
                let closed = covers.blocks(&slot);
                if closed {
                    behind[slot.edge as usize] += 1;
                }
                !closed
            })
            .collect();
        let behind_all: usize = behind.iter().sum();
        if behind_all > 0 {
            notes.push(Diagnostic::new(
                codes::BEHIND_MACROS,
                format!(
                    "{behind_all} free slots lie behind macros and take no pin (bottom {}, right {}, top {}, left {})",
                    behind[0], behind[1], behind[2], behind[3]
                ),
            ));
            if wants.len() > free.len() {
                return Err(Diagnostic::new(
                    codes::MACROS_SHORT,
                    format!(
                        "{} ports to place and {} free slots in front of the macros; {behind_all} free slots lie behind macros (bottom {}, right {}, top {}, left {}); move the macros off the edges or leave a row of cells between them and the core edge, add a pin layer that routes over the macros, or widen the boundary",
                        wants.len(),
                        free.len(),
                        behind[0],
                        behind[1],
                        behind[2],
                        behind[3]
                    ),
                ));
            }
        }
        let settings = Settings {
            method: match p.method {
                MethodParam::Assign => Method::Assign,
                MethodParam::Nearest => Method::Nearest,
            },
            section_slots: section_slots as usize,
        };
        let out = sc_pins::assign(
            &geo, &grid, &bound, &names, &fixed, &free, &wants, &settings,
        )
        .map_err(|mut e| {
            if behind_all > 0 && *e.code() == codes::NO_SLOT {
                let _ = write!(
                    e.message,
                    "; {behind_all} free slots lie behind macros and are not counted"
                );
            }
            e
        })?;
        let cost2: i64 = out.pins.iter().map(|a| a.cost).sum();
        drop(snap);
        let mut tx = ctx.db.begin();
        let applied = (|| {
            for &pin in &removed {
                tx.delete_io_pin(pin)?;
            }
            for a in &out.pins {
                let pin = tx.add_io_pin(ids[a.port])?;
                tx.set_io_pin_shape(pin, Some(a.slot.layer), geo.shape(&a.slot))?;
                tx.place_io_pin(pin, a.slot.at, Orient::N, PlaceStatus::Placed)?;
            }
            Ok::<(), sc_db::DbError>(())
        })();
        if let Err(e) = applied {
            drop(tx);
            return Err(Diagnostic::from(e));
        }
        let _ = tx.commit("floorplan.place_pins");
        for n in notes {
            ctx.env.emit(n);
        }
        Ok(PlacePinsOut {
            placed: count(out.pins.len()),
            fixed: count(fixed.len()),
            removed: count(removed.len()),
            sections: count(out.sections),
            // Exact: a sum of doubled DBU far below 2^53.
            #[allow(clippy::cast_precision_loss, reason = "the sum is far below 2^53")]
            cost_dbu: cost2 as f64 / 2.0,
        })
    }
}

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

fn default_note(text: &str) -> Diagnostic {
    Diagnostic::new(codes::ASSIGN_DEFAULT, text.to_owned())
}

/// The first ten names, then the count of the rest.
fn first_names(v: &[&str]) -> String {
    let mut s = v.iter().take(10).copied().collect::<Vec<_>>().join(", ");
    if v.len() > 10 {
        let _ = write!(s, " and {} more", v.len() - 10);
    }
    s
}

/// The placed pins of the nets of the design as the anchors need them.
struct PortNets<'a> {
    model: &'a PlaceModel,
    /// The class of each net (the lowest net of the nets that module boundaries join), as
    /// the rows of the model's nets.
    class_of: Vec<u32>,
    /// The object of each model pin slot.
    slot_obj: Vec<u32>,
    /// The model pin slot of each database pin, `u32::MAX` for none.
    slot_of_pin: Vec<u32>,
    /// The pins of each net class (leaf instance pins), in pin order.
    class_pins: sc_db::Csr<PinId>,
    /// Whether each top port has a fixed pin (whose pin stays and counts).
    held_port: Vec<bool>,
    /// The index of each port in the held list, by port row.
    port_index: Vec<u32>,
}

impl<'a> PortNets<'a> {
    fn new(d: &Design, model: &'a PlaceModel, held: &[bool]) -> Result<PortNets<'a>, Diagnostic> {
        let prefix = sc_db::hier::module_prefixes(d).map_err(|s| {
            Diagnostic::new(
                sc_place::codes::HIERARCHICAL,
                format!(
                    "instance `{}` is a second instance of module `{}`, or an instance inside it ({} in all); run the `uniquify` stage of `synthesize`",
                    s.inst, s.module, s.count
                ),
            )
        })?;
        let mut classes = sc_db::hier::join_nets(d, &prefix);
        let class_of: Vec<u32> = (0..d.nets.len()).map(|n| classes.find(n)).collect();
        let mut slot_obj = vec![0_u32; model.pin_c2.len()];
        for obj in 0..model.objs.len() {
            for &s in model.obj_pins.row(obj) {
                slot_obj[s as usize] = u32::try_from(obj).unwrap_or(u32::MAX);
            }
        }
        let mut slot_of_pin = vec![u32::MAX; d.pins.len() as usize];
        for (s, o) in model.pin_origin.iter().enumerate() {
            if let PinOrigin::Inst(p) = o {
                slot_of_pin[p.index()] = u32::try_from(s).unwrap_or(u32::MAX);
            }
        }
        let pairs: Vec<(usize, PinId)> = (0..d.pins.len())
            .filter(|&p| slot_of_pin[p as usize] != u32::MAX)
            .filter_map(|p| {
                let net = (*d.pins.net.get(p))?;
                Some((class_of[net.index()] as usize, PinId::new(p)))
            })
            .collect();
        let class_pins = sc_db::Csr::from_pairs(d.nets.len() as usize, || pairs.iter().copied());
        let top = d.top;
        let mut port_index = vec![u32::MAX; d.ports.len() as usize];
        let mut k = 0_u32;
        for p in 0..d.ports.len() {
            if d.ports.is_alive(PortId::new(p)) && Some(*d.ports.module.get(p)) == top {
                port_index[p as usize] = k;
                k += 1;
            }
        }
        Ok(PortNets {
            model,
            class_of,
            slot_obj,
            slot_of_pin,
            class_pins,
            held_port: held.to_vec(),
            port_index,
        })
    }

    /// The doubled position of model pin slot `s`.
    fn pos2(&self, s: usize) -> [i64; 2] {
        let m = self.model;
        let obj = self.obj_of_slot(s);
        let at = m.objs.at[obj];
        let off = m.pin_off2(obj, s, m.objs.orient[obj]);
        [2 * i64::from(at.x) + off[0], 2 * i64::from(at.y) + off[1]]
    }

    fn obj_of_slot(&self, s: usize) -> usize {
        self.slot_obj[s] as usize
    }

    /// The doubled positions of the other pins of the net of port `port`: instance pins and
    /// fixed pins of other ports.
    fn net_points(&self, d: &Design, port: PortId) -> Vec<[i64; 2]> {
        let Some(net) = d.ports.net_of(port) else {
            return Vec::new();
        };
        let class = self.class_of[net.index()] as usize;
        let row = class;
        let mut v: Vec<[i64; 2]> = self
            .class_pins
            .row(row)
            .iter()
            .map(|p| self.pos2(self.slot_of_pin[p.index()] as usize))
            .collect();
        // Fixed pins of other ports on the same net.
        for pr in self.model.nets.row(row) {
            if let PinOrigin::Port(q) = self.model.pin_origin[pr.slot as usize]
                && q != port
                && self
                    .port_index
                    .get(q.index())
                    .is_some_and(|&k| self.held_port.get(k as usize).copied().unwrap_or(false))
            {
                v.push(self.pos2(pr.slot as usize));
            }
        }
        v
    }

    /// The anchor of `port`, whether it had no other pin (boundary centre) and whether the
    /// register walk found none.
    fn anchor(
        &self,
        d: &Design,
        port: PortId,
        kind: AnchorParam,
        centre: [i64; 2],
        boundary: Rect,
    ) -> (Anchor, bool, bool) {
        let pts = self.net_points(d, port);
        if pts.is_empty() {
            return (Anchor::point(centre[0], centre[1]), true, false);
        }
        let bbox = box_of(&pts);
        let mean = mean_of(&pts);
        match kind {
            AnchorParam::Net => (bbox, false, false),
            AnchorParam::Centroid => (Anchor::point(mean[0], mean[1]), false, false),
            AnchorParam::Crossing => {
                let c = crossing(centre, mean, boundary);
                (Anchor::point(c[0], c[1]), false, false)
            }
            AnchorParam::Registers => {
                let regs = self.registers(d, port);
                if regs.is_empty() {
                    (bbox, false, true)
                } else {
                    (box_of(&regs), false, false)
                }
            }
        }
    }

    /// The doubled positions of the register pins that the net of `port` reaches through
    /// combinational cells: forward from an input, backward from an output.
    fn registers(&self, d: &Design, port: PortId) -> Vec<[i64; 2]> {
        let Some(net) = d.ports.net_of(port) else {
            return Vec::new();
        };
        let Some(libs) = d.libs.as_deref() else {
            return Vec::new();
        };
        let forward = !matches!(*d.ports.dir.get(port.raw()), sc_db::PortDir::Output);
        let dir_of = |p: PinId| -> Option<(PinDirection, bool)> {
            let inst = *d.pins.inst.get(p.raw());
            let MasterRef::LibCell(cell) = *d.insts.master.get(inst.raw()) else {
                return None;
            };
            let m = libs.master(cell);
            let name = d.names.get(d.pins.port.get(p.raw()).raw());
            let i = m
                .pins
                .binary_search_by(|x| x.name.as_str().cmp(name))
                .ok()?;
            Some((m.pins[i].direction, m.seq.is_some()))
        };
        let mut out = Vec::new();
        let mut seen_class: HashSet<u32> = HashSet::new();
        let mut seen_inst: HashSet<u32> = HashSet::new();
        let mut todo = vec![self.class_of[net.index()]];
        seen_class.insert(todo[0]);
        while let Some(c) = todo.pop() {
            for &p in self.class_pins.row(c as usize) {
                let Some((dir, seq)) = dir_of(p) else {
                    continue;
                };
                let entry = if forward {
                    matches!(dir, PinDirection::Input | PinDirection::Inout)
                } else {
                    matches!(dir, PinDirection::Output | PinDirection::Inout)
                };
                if !entry {
                    continue;
                }
                if seq {
                    out.push(self.pos2(self.slot_of_pin[p.index()] as usize));
                    continue;
                }
                let inst = *d.pins.inst.get(p.raw());
                if !seen_inst.insert(inst.raw()) {
                    continue;
                }
                for q in d.pins_of(inst) {
                    let Some((qd, _)) = dir_of(q) else { continue };
                    let exit = if forward {
                        matches!(qd, PinDirection::Output | PinDirection::Inout)
                    } else {
                        matches!(qd, PinDirection::Input | PinDirection::Inout)
                    };
                    if !exit || q == p {
                        continue;
                    }
                    if let Some(n) = *d.pins.net.get(q.raw()) {
                        let c2 = self.class_of[n.index()];
                        if seen_class.insert(c2) {
                            todo.push(c2);
                        }
                    }
                }
            }
        }
        // The order of the walk does not reach the result: the box is order-free.
        out
    }
}

fn box_of(pts: &[[i64; 2]]) -> Anchor {
    let mut a = Anchor {
        lo: pts[0],
        hi: pts[0],
    };
    for p in pts {
        for (d, &v) in p.iter().enumerate() {
            a.lo[d] = a.lo[d].min(v);
            a.hi[d] = a.hi[d].max(v);
        }
    }
    a
}

fn mean_of(pts: &[[i64; 2]]) -> [i64; 2] {
    let n = i64::try_from(pts.len()).unwrap_or(i64::MAX).max(1);
    let s = pts
        .iter()
        .fold([0_i64, 0], |a, p| [a[0] + p[0], a[1] + p[1]]);
    [s[0].div_euclid(n), s[1].div_euclid(n)]
}

/// The doubled point where the ray from `centre` through `to` meets `boundary` (`to` itself
/// when it is the centre).
fn crossing(centre: [i64; 2], to: [i64; 2], boundary: Rect) -> [i64; 2] {
    let d = [to[0] - centre[0], to[1] - centre[1]];
    if d == [0, 0] {
        return to;
    }
    let lo = [2 * i64::from(boundary.lo.x), 2 * i64::from(boundary.lo.y)];
    let hi = [2 * i64::from(boundary.hi.x), 2 * i64::from(boundary.hi.y)];
    // The smallest t > 0 with centre + t d on a side: t = num / den per axis.
    let mut best: Option<(i128, i128)> = None;
    for k in 0..2 {
        if d[k] == 0 {
            continue;
        }
        let side = if d[k] > 0 { hi[k] } else { lo[k] };
        let (num, den) = (i128::from(side - centre[k]), i128::from(d[k]));
        let (num, den) = if den < 0 { (-num, -den) } else { (num, den) };
        if best.is_none_or(|(bn, bd)| num * bd < bn * den) {
            best = Some((num, den));
        }
    }
    let Some((num, den)) = best else { return to };
    let at = |k: usize| -> i64 {
        let v = i128::from(centre[k]) + (i128::from(d[k]) * num).div_euclid(den);
        i64::try_from(v.clamp(i128::from(lo[k]), i128::from(hi[k]))).unwrap_or(0)
    };
    [at(0), at(1)]
}

#[cfg(test)]
mod tests;
