//! `route.detailed`: the first detailed routing pass and the repair of its violations, stored as
//! regular wiring of the design.

#![allow(
    clippy::many_single_char_names,
    clippy::too_many_lines,
    clippy::cast_possible_wrap,
    reason = "one pass per table of the design; track patterns inside the die"
)]

use std::collections::{BTreeMap, BTreeSet};

use craft_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use craft_api::diag::API0003;
use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_api::knob::{KnobValue, KnobValues, Knobs as _};
use craft_core::id::{InstId, LayerId, NetId};
use craft_db::library::PinUse;
use craft_db::{Design, LibSet, RouteKind, RouteShape, RouteStatus, Seg, TrackDir, Via, ViaRef};
use craft_format::IO0002;
use craft_kernel::Ctx;
use sc_drc::{Class, Owner, Scope, Shape, Store, Tech};
use sc_floorplan::pdn::supply::SupplyPins;
use sc_io::def::{DEF_USE, DefUse, UseClass};
use sc_route::access::{AccessOptions, AccessResult, NO_VIA, Selection, analyse};
use sc_route::codes::{LOOPS_LEFT, NO_GUIDES, NO_TRACKS, OPEN_NETS, PORT_NO_ACCESS, WIRED_ALREADY};
use sc_route::codes::{REPAIR_CANCELLED, REPAIR_STOP, SAVED_ROWS};
use sc_route::detailed::repair::{IterDone, RepairReport, RepairStop};
use sc_route::detailed::strategy::RipUp;
use sc_route::detailed::{
    DetailedInput, DetailedLayer, DetailedNet, DetailedOptions, DetailedResult, Effort, NetClass,
    Terminal, ViaOnlyPin, route_rows, saved::RowIo,
};
use sc_route::{RouteDetailedKnobs, RoutePinAccessKnobs};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::check::{
    Masks, RuleCount, check_design, layer_name, rule_counts, tally, violations_text,
};
use super::pin_access::{Built, build, inst_name};
use sc_route::groute::{GROUTE, Groute};

pub(super) fn add(reg: &mut dyn craft_api::command::Registry<craft_kernel::Ctx>) {
    reg.add_knobs(RouteDetailedKnobs::defs());
    reg.add(Box::new(RouteDetailedCmd));
}

/// The parameters of `route.detailed`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RouteDetailedParams {
    /// A file for every violation after the pass, as `route.check` writes it.
    #[serde(default)]
    pub violations_out: Option<String>,
    /// A file with the anatomy of each violation after the pass, as `route.check` writes it
    /// (`anatomy_out`), in the order of `violations_out`.
    #[serde(default)]
    pub anatomy_out: Option<String>,
    /// A file with one line per placed library instance: its master and its box in DBU.
    #[serde(default)]
    pub instances_out: Option<String>,
    /// A file that takes the state of the repair after each finished row, replaced each time
    /// (`route.detailed.save_rows`).
    #[serde(default)]
    pub rows_out: Option<String>,
    /// A file written by `rows_out` of an earlier run of this step: the repair goes on from its
    /// state at `route.detailed.start_row`.
    #[serde(default)]
    pub rows_in: Option<String>,
}

/// The saved rows a run asks for, checked against its knobs, and the bytes to start from.
///
/// # Errors
/// `RTE0043` when the knobs and the files do not go together, `IO0002` for a file that cannot be
/// read.
fn rows_request(
    knobs: &RouteDetailedKnobs,
    p: &RouteDetailedParams,
) -> Result<Option<Vec<u8>>, Diagnostic> {
    let ask = |what: String| {
        Diagnostic::new(SAVED_ROWS, format!("the saved rows cannot be used: {what}"))
    };
    if knobs.save_rows && p.rows_out.is_none() {
        return Err(ask(
            "`route.detailed.save_rows` is on and no `rows_out` file is given".to_owned(),
        ));
    }
    if !knobs.save_rows && p.rows_out.is_some() {
        return Err(ask(
            "a `rows_out` file is given and `route.detailed.save_rows` is off".to_owned(),
        ));
    }
    match (&p.rows_in, knobs.start_row) {
        (None, 0) => Ok(None),
        (None, k) => Err(ask(format!(
            "`route.detailed.start_row` is {k} and no `rows_in` file is given"
        ))),
        (Some(_), 0) => Err(ask(
            "a `rows_in` file is given and `route.detailed.start_row` is 0".to_owned(),
        )),
        (Some(path), _) => std::fs::read(path)
            .map(Some)
            .map_err(|e| Diagnostic::new(IO0002, format!("cannot read {path}: {e}"))),
    }
}

/// Replaces `path` by `bytes`: written beside it and renamed, so a reader sees a whole file.
fn replace_file(path: &str, bytes: &[u8]) -> Result<(), Diagnostic> {
    let tmp = format!("{path}.partial");
    std::fs::write(&tmp, bytes)
        .and_then(|()| std::fs::rename(&tmp, path))
        .map_err(|e| Diagnostic::new(IO0002, format!("cannot write {path}: {e}")))
}

/// The level of effort of the flow (`run.effort`).
///
/// # Errors
/// `API0003` when the knob has no value or a value that is no level.
pub(super) fn effort_of(v: &KnobValues) -> Result<Effort, Diagnostic> {
    match v.get("run.effort") {
        Some(KnobValue::Str(name)) => match name.as_str() {
            "low" => Ok(Effort::Low),
            "normal" => Ok(Effort::Normal),
            "high" => Ok(Effort::High),
            _ => Err(Diagnostic::new(
                API0003,
                format!("knob `run.effort` has the value `{name}`, which is no level"),
            )),
        },
        _ => Err(Diagnostic::new(
            API0003,
            "knob `run.effort` has no value of the right type",
        )),
    }
}

/// The last row of the table the repair runs: the level's, unless `route.detailed.iterations` was
/// given a value (by a flow table, a step table or `--set`, also one equal to its default), which
/// wins.
pub(super) fn last_row_of(level: Effort, k: &RouteDetailedKnobs, v: &KnobValues) -> u32 {
    if v.is_given("route.detailed.iterations") {
        u32::try_from(k.iterations).unwrap_or(u32::MAX)
    } else {
        level.last_row()
    }
}

/// The stall rule of the repair from the knobs.
pub(super) fn stall_of(k: &RouteDetailedKnobs) -> sc_route::detailed::stall::StallRule {
    sc_route::detailed::stall::StallRule {
        violations: u64::try_from(k.stall_violations).unwrap_or(0),
        share: k.stall_share,
    }
}

/// The warning of a repair that the stall rule stopped: the row, the two counts and the knobs.
pub(super) fn stall_note(
    r: &RepairReport,
    rule: &sc_route::detailed::stall::StallRule,
) -> Option<Diagnostic> {
    let s = r.stall?;
    Some(Diagnostic::new(
        sc_route::codes::REPAIR_STALL,
        format!(
            "the repair stopped after row {} because the least count of violations, {}, fell by less than {} of the {} at the end of the block before (`route.detailed.stall_violations` {}, `route.detailed.stall_share` {})",
            s.row, s.best, rule.share, s.before, rule.violations, rule.share
        ),
    ))
}

/// Why the repair stopped.
#[derive(Debug, Serialize, JsonSchema)]
pub struct StopOut {
    /// The rule: `clean`, `iterations` (the last row of the table that
    /// runs is done), `settled` (`route.eco`: no changed net is open and no more violations than
    /// before the change), `open` (`route.eco`: no violation is left but a changed net is still open),
    /// `stall` (no progress over a block of rows, `route.detailed.stall_violations`) or
    /// `cancelled` (a cancel stopped it; the best state of the iterations that ended is
    /// kept).
    pub rule: String,
    /// The last iteration that ran; 0 is row 0, the first routes.
    pub iteration: u32,
    /// The violations after that iteration.
    pub violations: u64,
}

/// The stop of a repair.
pub(super) fn stop_of(r: &RepairReport) -> StopOut {
    let violations = r
        .iterations
        .get(r.stop_iteration as usize)
        .map_or(0, |i| i.violations);
    StopOut {
        rule: r.stop.name().to_owned(),
        iteration: r.stop_iteration,
        violations,
    }
}

/// What `route.detailed` stored on one routing layer.
#[derive(Debug, Default, Serialize, JsonSchema)]
pub struct DetailedLayerOut {
    /// The length of the wires on the layer in um, centre lines.
    pub wire_um: f64,
    /// The vias that leave the layer upwards: the bottom layer of the via is this layer (the
    /// access vias from the pin layer count on the pin layer). The sum over the layers is
    /// `vias` of the output.
    pub vias: u64,
}

/// The warning for the nets that keep a loop: the count and the first three names, `name` giving
/// the name of the net of a row of the design.
pub(super) fn loops_note(
    name: impl Fn(u32) -> String,
    input: &DetailedInput,
    left: &[u32],
) -> Option<Diagnostic> {
    if left.is_empty() {
        return None;
    }
    let first: Vec<String> = left
        .iter()
        .take(3)
        .map(|&k| name(input.nets[k as usize].id))
        .collect();
    Some(Diagnostic::new(
        LOOPS_LEFT,
        format!(
            "{} nets keep a loop in their wiring; first: {}",
            left.len(),
            first.join(", ")
        ),
    ))
}

/// The name of net row `row` of `d`.
pub(super) fn net_row_name(d: &Design, row: u32) -> String {
    sc_io::def::write::net_name(d, NetId::new(row)).unwrap_or_else(|_| format!("net#{row}"))
}

/// The pins with a net and no access: their count and the names of the first of them.
#[derive(Debug, Default)]
pub(super) struct Missing {
    pub count: u64,
    first: Vec<String>,
    /// Those of them that are ports of a pin that must be joined, and the names of the first.
    ports: u64,
    first_ports: Vec<String>,
}

/// How many names of open nets or pins the note of `RTE0023` gives.
const OPEN_FIRST: usize = 5;

impl Missing {
    /// Counts one pin; `name` is made only while the first names are not full.
    fn add(&mut self, name: impl FnOnce() -> String) {
        self.count += 1;
        if self.first.len() < OPEN_FIRST {
            self.first.push(name());
        }
    }

    /// Counts one port of a pin that must be joined.
    fn add_port(&mut self, name: impl Fn() -> String) {
        self.add(&name);
        self.ports += 1;
        if self.first_ports.len() < OPEN_FIRST {
            self.first_ports.push(name());
        }
    }

    /// The warning `RTE0089` of the ports without access.
    fn ports_note(&self) -> Option<Diagnostic> {
        (self.ports > 0).then(|| {
            Diagnostic::new(
                PORT_NO_ACCESS,
                format!(
                    "{} ports of pins that must be joined have no access and get no wire; first: {}",
                    self.ports,
                    self.first_ports.join(", ")
                ),
            )
        })
    }
}

/// The note `RTE0023` of the nets left open and the pins without access. It names the first open
/// nets, or the first pins without access when no net is open.
pub(super) fn open_nets_note(
    d: &Design,
    open_rows: impl Iterator<Item = u32>,
    open_count: u64,
    missing: &Missing,
) -> Diagnostic {
    let mut names: Vec<String> = open_rows
        .take(OPEN_FIRST)
        .map(|row| net_row_name(d, row))
        .collect();
    if names.is_empty() {
        names.clone_from(&missing.first);
    }
    Diagnostic::new(
        OPEN_NETS,
        format!(
            "{open_count} nets open, {} pins without access; first: {}",
            missing.count,
            names.join(", ")
        ),
    )
}

/// The output of `route.detailed`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct RouteDetailedOut {
    /// The nets with at least one pin with access.
    pub nets: u64,
    /// The wires stored.
    pub wires: u64,
    /// The vias stored.
    pub vias: u64,
    /// The wire length in DBU, centre lines.
    pub wire_dbu: u64,
    /// The nets not connected.
    pub opens: u64,
    /// The pins with a net and no access.
    pub pins_without_access: u64,
    /// The pairs of chosen access points that conflict (`RTE0014`): above 0 the plan failed.
    pub access_conflicts: u64,
    /// The violations of `sc-drc` over regular wiring.
    pub violations: u64,
    /// The nets whose routes hold a loop (`RTE0078`).
    pub loops: u64,
    /// The violations the repair counted after each pass, by the number of the pass as a
    /// string: pass 1 is the first routing pass, the others are the repair iterations. Without
    /// the repair (`route.detailed.iterations` 0) there is pass 1 only, with the final count.
    /// The count of the kept pass is `violations`.
    pub violations_per_pass: BTreeMap<String, u64>,
    /// The wire and vias by layer name, every layer of the global route.
    pub per_layer: BTreeMap<String, DetailedLayerOut>,
    /// The rule kinds with violations, in code order.
    pub rules: Vec<RuleCount>,
    /// The rule that stopped the repair.
    pub stop: StopOut,
}

/// The rows of the nets that belong to the power grid: the supply nets of the design
/// (`supplies`, from `floorplan.supply_nets` or the special nets of a DEF file) and the nets a
/// DEF file gave `USE POWER` or `USE GROUND`, on the net or on one of its I/O pins. Such a net
/// gets no route; its metal stays an obstacle. A net tied to a constant by a tie cell is a signal
/// net and is not here.
pub(super) fn supply_rows(d: &Design, supplies: &[SupplyPins]) -> BTreeSet<u32> {
    let mut rows: BTreeSet<u32> = supplies.iter().map(|s| s.net.raw()).collect();
    let Some(uses) = d.ext::<DefUse>(&DEF_USE) else {
        return rows;
    };
    let is_supply = |u: Option<UseClass>| matches!(u, Some(UseClass::Power | UseClass::Ground));
    for n in 0..d.nets.len() {
        if *d.nets.alive.get(n) && is_supply(uses.net(NetId::new(n))) {
            rows.insert(n);
        }
    }
    for p in 0..d.ports.len() {
        let port = craft_core::id::PortId::new(p);
        if *d.ports.alive.get(p)
            && is_supply(uses.port(port))
            && let Some(n) = d.ports.net_of(port)
        {
            rows.insert(n.raw());
        }
    }
    rows
}

/// The pins of `pins` that are signal pins of a library cell (the master pin is not power or
/// ground).
fn signal_pins_of(d: &Design, libs: &LibSet, pins: &[craft_core::id::PinId]) -> usize {
    pins.iter()
        .filter(|p| {
            let q = p.raw();
            let i: InstId = *d.pins.inst.get(q);
            let craft_db::MasterRef::LibCell(c) = *d.insts.master.get(i.raw()) else {
                return false;
            };
            let name = d.names.get(d.pins.port.get(q).raw());
            libs.master(c)
                .pins
                .iter()
                .find(|mp| mp.name.as_str() == name.as_ref())
                .is_some_and(|mp| !matches!(mp.use_, PinUse::Power | PinUse::Ground))
        })
        .count()
}

/// The input of the pass, the pins with a net that have no access, and the nets with two pins or
/// more of which fewer than two have access (net rows): they are not routed and count as open.
/// The nets of `supply` are left out whole: they belong to the power grid.
fn input_of(
    d: &Design,
    libs: &LibSet,
    g: &Groute,
    built: &Built,
    access: &AccessResult,
    supply: &BTreeSet<u32>,
) -> Result<(DetailedInput, Missing, Vec<u32>), Diagnostic> {
    let mut layers = Vec::with_capacity(g.grid.layers.len());
    let mut route_of: BTreeMap<u16, u8> = BTreeMap::new();
    for (k, l) in g.grid.layers.iter().enumerate() {
        let lib = built
            .input
            .layers
            .iter()
            .position(|x| x.name == l.name)
            .ok_or_else(|| {
                Diagnostic::new(
                    NO_TRACKS,
                    format!("the guide layer `{}` is not in the library", l.name),
                )
            })?;
        let al = &built.input.layers[lib];
        let pats = if l.horizontal {
            &al.y_tracks
        } else {
            &al.x_tracks
        };
        let mut tracks: Vec<i32> = pats
            .iter()
            .flat_map(|p| (0..p.count).map(|i| p.start + i as i32 * p.step))
            .collect();
        tracks.sort_unstable();
        tracks.dedup();
        if tracks.is_empty() {
            return Err(Diagnostic::new(
                NO_TRACKS,
                format!(
                    "the routing layer `{}` has no tracks; set them with `floorplan.init` or `TRACKS` in the DEF",
                    l.name
                ),
            ));
        }
        let lib16 = u16::try_from(lib).unwrap_or(u16::MAX);
        route_of.insert(lib16, u8::try_from(k).unwrap_or(u8::MAX));
        layers.push(DetailedLayer {
            lib: lib16,
            horizontal: l.horizontal,
            width: al.width,
            tracks,
        });
    }
    // Instance rows to the entries of the access input.
    let mut entry: BTreeMap<u32, u32> = BTreeMap::new();
    for (k, i) in built.inst_of.iter().enumerate() {
        if let Some(id) = i {
            entry.insert(id.raw(), u32::try_from(k).unwrap_or(u32::MAX));
        }
    }
    let mut route_at: BTreeMap<u32, (usize, usize)> = BTreeMap::new();
    for (k, r) in g.routes().enumerate() {
        route_at.insert(r.net, (k, 0));
    }
    // The layers the access vias leave from, below the range: direction and tracks for the
    // points off their tracks.
    let mut pin_layers: Vec<DetailedLayer> = Vec::new();
    for v in &built.input.vias {
        let lib = usize::from(v.bottom);
        if route_of.contains_key(&v.bottom) || pin_layers.iter().any(|x| usize::from(x.lib) == lib)
        {
            continue;
        }
        let Some(al) = built.input.layers.get(lib) else {
            continue;
        };
        let Some(horizontal) = al.horizontal else {
            continue;
        };
        let pats = if horizontal {
            &al.y_tracks
        } else {
            &al.x_tracks
        };
        let mut tracks: Vec<i32> = pats
            .iter()
            .flat_map(|p| (0..p.count).map(|i| p.start + i as i32 * p.step))
            .collect();
        tracks.sort_unstable();
        tracks.dedup();
        pin_layers.push(DetailedLayer {
            lib: v.bottom,
            horizontal,
            width: al.width,
            tracks,
        });
    }
    // `via_only`: a pin on a layer of the range is reached by the via of its point all the
    // same, never on its layer.
    let as_terminal = |c: &sc_route::access::PlacedPoint, via_only: bool| -> Option<Terminal> {
        let at = craft_core::geom::Point { x: c.x, y: c.y };
        if !via_only && let Some(&layer) = route_of.get(&c.point.layer) {
            return Some(Terminal {
                at,
                layer,
                via: None,
            });
        }
        if c.point.via == NO_VIA {
            return None;
        }
        let v = built.input.vias.get(usize::from(c.point.via))?;
        let &layer = route_of.get(&v.top)?;
        Some(Terminal {
            at,
            layer,
            via: Some(u32::from(c.point.via)),
        })
    };
    let terminal = |k: u32, pin: u16| -> Option<(Terminal, Vec<Terminal>)> {
        let c = access.data.chosen(k, pin)?;
        let via_only = built.input.cells[built.input.insts[k as usize].cell as usize]
            .pins
            .get(usize::from(pin))
            .is_some_and(|p| p.via_only);
        let first = as_terminal(&c, via_only)?;
        // The other points of the pin, best first: the route may end at any of them.
        let mut alts: Vec<Terminal> = Vec::new();
        for q in access.data.points_of(k, pin) {
            if let Some(t) = as_terminal(&q, via_only)
                && t != first
                && !alts.contains(&t)
            {
                alts.push(t);
            }
        }
        Some((first, alts))
    };
    let net_pins = d.net_pins();
    let mut io_of_net: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for (&k, &port) in &built.io_port {
        if let Some(n) = d.ports.net_of(craft_core::id::PortId::new(port)) {
            io_of_net.entry(n.raw()).or_default().push(k);
        }
    }
    let routes: Vec<_> = g.routes().collect();
    // The nets of the clock trees: they only sort the counters of the repair. The design holds
    // no non-default routing rule of a net, so no net is of that class.
    let clock_nets: std::collections::BTreeSet<u32> = sc_ctree::ClockTreeRecord::of(d)
        .map(sc_ctree::ClockTreeRecord::clock_nets)
        .unwrap_or_default()
        .into_iter()
        .map(craft_core::id::NetId::raw)
        .collect();
    let mut nets = Vec::new();
    // A port on a net with no placed I/O pin has no access either.
    let placed_ports: std::collections::BTreeSet<u32> = built.io_port.values().copied().collect();
    let mut missing = Missing::default();
    for p in 0..d.ports.len() {
        if *d.ports.alive.get(p)
            && !placed_ports.contains(&p)
            && let Some(n) = d
                .ports
                .net_of(craft_core::id::PortId::new(p))
                .filter(|n| !supply.contains(&n.raw()))
        {
            missing.add(|| format!("the port of net {}", net_row_name(d, n.raw())));
        }
    }
    let mut unaccessed: Vec<u32> = Vec::new();
    for row in 0..d.nets.len() {
        if supply.contains(&row) {
            // The net is left to the power grid; a signal pin of a cell on it has no way to
            // connect, so the net is open.
            if signal_pins_of(d, libs, net_pins.row(row as usize)) > 0 {
                unaccessed.push(row);
            }
            continue;
        }
        let mut terminals: Vec<(Terminal, Vec<Terminal>)> = Vec::new();
        // The shapes of the pins on the layers of the range that only a via may reach.
        let mut via_only: Vec<ViaOnlyPin> = Vec::new();
        // The pins of the net that need access: the signal pins and the I/O pins.
        let mut real = 0usize;
        for &p in net_pins.row(row as usize) {
            let q = p.raw();
            let i: InstId = *d.pins.inst.get(q);
            let name = d.names.get(d.pins.port.get(q).raw());
            let pin_name = || craft_core::hier_name::object(&d.inst_name(i), name);
            let Some(&k) = entry.get(&i.raw()) else {
                real += 1;
                missing.add(pin_name);
                continue;
            };
            let craft_db::MasterRef::LibCell(c) = *d.insts.master.get(i.raw()) else {
                real += 1;
                missing.add(pin_name);
                continue;
            };
            let master = libs.master(c);
            let Some(pin) = master
                .pins
                .iter()
                .position(|mp| mp.name.as_str() == name.as_ref())
            else {
                real += 1;
                missing.add(pin_name);
                continue;
            };
            if matches!(master.pins[pin].use_, PinUse::Power | PinUse::Ground) {
                continue;
            }
            // A pin that must be joined is one terminal per port: the tree of the net
            // reaches each on its own.
            let cell = &built.input.cells[built.input.insts[k as usize].cell as usize];
            let pin16 = u16::try_from(pin).unwrap_or(u16::MAX);
            for p in cell.ports_of(pin16, master.pins.len()) {
                real += 1;
                let found = terminal(k, p);
                via_only.extend(via_only_pins(built, &route_of, k, p, found.as_ref()));
                match found {
                    Some(t) => terminals.push(t),
                    None => match cell.pins.get(usize::from(p)).and_then(|a| a.port) {
                        Some(port) => missing.add_port(|| {
                            format!("{} (port {} of {})", pin_name(), port.index + 1, port.count)
                        }),
                        None => missing.add(pin_name),
                    },
                }
            }
        }
        for &k in io_of_net.get(&row).map_or(&[][..], Vec::as_slice) {
            real += 1;
            match terminal(k, 0) {
                Some(t) => terminals.push(t),
                None => missing.add(|| format!("an I/O pin of net {}", net_row_name(d, row))),
            }
        }
        // A net with two pins or more and fewer than two with access cannot be connected: it is
        // not routed (no lone access via, no pad under the minimum area) and it is open.
        if real >= 2 && terminals.len() < 2 {
            unaccessed.push(row);
            continue;
        }
        if terminals.is_empty() {
            continue;
        }
        // A net with one pin in all, a cell pin, is not routed: its access via would be a lone
        // pad under the minimum area of its layer. An I/O pin keeps its via and its metal. A
        // lone pin that must be joined has a terminal per port, so its ports are routed.
        if net_pins.row(row as usize).len() == 1
            && !io_of_net.contains_key(&row)
            && terminals.len() < 2
        {
            continue;
        }
        terminals.sort_by_key(|t| (t.0.layer, t.0.at.x, t.0.at.y));
        terminals.dedup_by(|b, a| a.0 == b.0);
        let (terminals, alts): (Vec<Terminal>, Vec<Vec<Terminal>>) = terminals.into_iter().unzip();
        let (wires, vias) = match route_at.get(&row) {
            Some(&(k, _)) => (routes[k].wires.to_vec(), routes[k].vias.to_vec()),
            None => (Vec::new(), Vec::new()),
        };
        nets.push(DetailedNet {
            id: row,
            terminals,
            alts,
            pin_metal: Vec::new(),
            wires,
            vias,
            class: NetClass {
                clock: clock_nets.contains(&row),
                ndr: false,
            },
            via_only,
        });
    }
    let bounds = |v: &[i64]| -> Vec<i32> {
        v.iter()
            .map(|&x| i32::try_from(x).unwrap_or(i32::MAX))
            .collect()
    };
    Ok((
        DetailedInput {
            xs: bounds(&g.grid.xs),
            ys: bounds(&g.grid.ys),
            layers,
            pin_layers,
            vias: built.input.vias.clone(),
            nets,
            held: sc_route::detailed::held::Held::default(),
            // Filled with the shapes of the design, once they are read.
            masks: sc_route::masks::WireMasks::default(),
        },
        missing,
        unaccessed,
    ))
}

/// Pin `pin` of the placed cell `k`, once per layer of the range it has shapes on, when only a
/// via may reach it.
fn via_only_pins(
    built: &Built,
    route_of: &BTreeMap<u16, u8>,
    k: u32,
    pin: u16,
    points: Option<&(Terminal, Vec<Terminal>)>,
) -> Vec<ViaOnlyPin> {
    let inst = &built.input.insts[k as usize];
    let cell = &built.input.cells[inst.cell as usize];
    let Some(p) = cell.pins.get(usize::from(pin)).filter(|p| p.via_only) else {
        return Vec::new();
    };
    let shapes: Vec<(u16, craft_core::geom::Rect)> = p
        .pieces
        .iter()
        .filter_map(|x| {
            let r = craft_core::geom::place_rect(x.rect, cell.size, inst.orient, inst.at)?;
            Some((x.layer, r))
        })
        .collect();
    let on: BTreeSet<u8> = shapes
        .iter()
        .filter_map(|s| route_of.get(&s.0).copied())
        .collect();
    // The pads the vias of its points leave on a layer.
    let pads = |layer: u8| -> Vec<craft_core::geom::Rect> {
        let lib = route_of.iter().find(|x| *x.1 == layer).map(|x| *x.0);
        let mut out = Vec::new();
        let all = points
            .into_iter()
            .flat_map(|(first, more)| std::iter::once(first).chain(more));
        for t in all {
            let Some(v) = t.via.and_then(|v| built.input.vias.get(v as usize)) else {
                continue;
            };
            out.extend(v.pieces.iter().filter(|p| Some(p.layer) == lib).map(|p| {
                craft_core::geom::Rect {
                    lo: craft_core::geom::Point {
                        x: p.rect.lo.x + t.at.x,
                        y: p.rect.lo.y + t.at.y,
                    },
                    hi: craft_core::geom::Point {
                        x: p.rect.hi.x + t.at.x,
                        y: p.rect.hi.y + t.at.y,
                    },
                }
            }));
        }
        out
    };
    on.into_iter()
        .map(|layer| ViaOnlyPin {
            layer,
            shapes: shapes.clone(),
            pads: pads(layer),
        })
        .collect()
}

/// The supply nets that have a placed I/O pin.
fn supply_with_io_pins(built: &Built, d: &Design, supply: &BTreeSet<u32>) -> u64 {
    built
        .io_port
        .values()
        .filter_map(|&p| d.ports.net_of(craft_core::id::PortId::new(p)))
        .map(craft_core::id::NetId::raw)
        .filter(|n| supply.contains(n))
        .collect::<BTreeSet<u32>>()
        .len() as u64
}

/// Fills the pin metal of each net: the fixed shapes of its pins on the routing layers.
fn pin_metal_of(input: &mut DetailedInput, shapes: &[Shape]) {
    let mut at: BTreeMap<u32, usize> = BTreeMap::new();
    for (k, n) in input.nets.iter().enumerate() {
        at.insert(n.id, k);
    }
    for s in shapes {
        let Owner::Net(id) = s.owner else { continue };
        if s.class != Class::Fixed {
            continue;
        }
        let Some(&k) = at.get(&id) else { continue };
        if let Some(l) = input.layers.iter().position(|l| l.lib == s.layer) {
            input.nets[k]
                .pin_metal
                .push((u8::try_from(l).unwrap_or(u8::MAX), s.rect));
        }
    }
}

/// The access vias of the terminals as shapes of their nets.
fn access_shapes(input: &DetailedInput, out: &mut Vec<Shape>) {
    for n in &input.nets {
        for t in &n.terminals {
            let Some(v) = t.via else { continue };
            for p in &input.vias[v as usize].pieces {
                out.push(Shape {
                    layer: p.layer,
                    owner: Owner::Net(n.id),
                    rect: craft_core::geom::Rect {
                        lo: craft_core::geom::Point {
                            x: p.rect.lo.x + t.at.x,
                            y: p.rect.lo.y + t.at.y,
                        },
                        hi: craft_core::geom::Point {
                            x: p.rect.hi.x + t.at.x,
                            y: p.rect.hi.y + t.at.y,
                        },
                    },
                    class: Class::Routed,
                    mask: input.masks.pad(p.layer, t.at),
                });
            }
        }
    }
}

/// The `GCELLGRID` patterns of the boundaries `v`: `(start, lines, step)` per run of one step. A
/// last, partial `GCell` needs no line of its own: the die edge closes it, the form the reference
/// tool writes and the only one it reads, one pattern per axis on a regular grid.
fn grid_patterns(v: &[i32]) -> Vec<(i32, u32, i32)> {
    let mut out = Vec::new();
    let mut i = 0;
    let last_line = v.len().saturating_sub(2);
    while i <= last_line && i + 1 < v.len() {
        let step = v[i + 1] - v[i];
        let mut j = i + 1;
        while j <= last_line && j + 1 < v.len() && v[j + 1] - v[j] == step {
            j += 1;
        }
        // A short last GCell joins the run: its line is the end of the run.
        let lines = if j == last_line && v[j + 1] - v[j] < step {
            j - i + 1
        } else {
            j - i
        };
        out.push((v[i], u32::try_from(lines).unwrap_or(u32::MAX), step));
        i += lines;
    }
    out
}

/// The violations after each pass by the 1-based number of the pass: the repair iterations (0 is
/// row 0), or row 0 alone with the final count `last` when the repair did not run.
/// The metrics `route.detailed.repair.*` of one finished iteration of the repair, tagged with the
/// iteration, recorded when the iteration ends so the stream shows them while the step runs.
/// `row` is the row of the strategy table, `rip_mode` the mode of the row (0 `drc`, 1 `neardrc`,
/// 2 `all`), `clip_size` the side of a clip in `GCell`s, `busy_ns` the CPU
/// time of the clips summed over the threads and `wall_ns` the wall time of the iteration. The
/// metrics `wire_dbu.<layer>` and `vias.<layer>` split the totals by routing layer (the vias by
/// the layer below their cut).
#[allow(clippy::cast_precision_loss, reason = "counts")]
pub(super) fn emit_iteration(
    ev: &mut craft_api::event::EventBuf,
    d: &IterDone<'_>,
    layers: &[String],
) {
    let it = d.iter;
    let tag = Some(it.iteration);
    let mode = match it.mode {
        None | Some(RipUp::Drc) => 0,
        Some(RipUp::NearDrc) => 1,
        Some(RipUp::All) => 2,
    };
    for (n, v) in [
        ("route.detailed.repair.violations", it.violations),
        ("route.detailed.repair.row", u64::from(d.row)),
        ("route.detailed.repair.rip_mode", mode),
        ("route.detailed.repair.clip_size", u64::from(d.clip_size)),
        ("route.detailed.repair.windows", it.windows),
        ("route.detailed.repair.colours", it.colours),
        ("route.detailed.repair.ripped", it.ripped),
        ("route.detailed.repair.refused_work", it.refused_work),
        ("route.detailed.repair.failed_searches", it.failed_searches),
        ("route.detailed.repair.clips_run", it.clips_run),
        ("route.detailed.repair.refused", it.refused),
        ("route.detailed.repair.pops", d.pops),
        ("route.detailed.repair.busy_ns", d.busy_ns),
        ("route.detailed.repair.wall_ns", d.wall_ns),
        ("route.detailed.repair.wire_dbu", it.wire_dbu),
        ("route.detailed.repair.vias", it.vias),
        ("route.detailed.repair.loops_cut", it.loops_cut),
        ("route.detailed.repair.loops_kept", it.loops_kept),
    ] {
        ev.metric(tag, n, v as f64);
    }
    // Per routing layer: the wire length, and the vias by the layer below their cut.
    for (k, name) in layers.iter().enumerate() {
        for (what, by) in [("wire_dbu", d.wire_by), ("vias", d.vias_by)] {
            if let Some(&v) = by.get(k) {
                ev.metric(
                    tag,
                    &format!("route.detailed.repair.{what}.{name}"),
                    v as f64,
                );
            }
        }
    }
    for (rule, n) in &it.rules {
        ev.metric(
            tag,
            &format!("route.detailed.repair.{}", rule.name()),
            *n as f64,
        );
    }
    emit_row_counters(ev, it.iteration, d.ctr);
}

/// The counters of one finished iteration as metrics `route.detailed.row.*`, tagged with the
/// iteration: the searches and states of the clock nets and of the nets with a non-default rule
/// next to those of all nets, the routes per net and the searches per route (the percentiles
/// are the low end of their bucket), the searches over half their window, and the busy time
/// split in the searches, the marks and engine edits, and the rule checks (nanoseconds, summed
/// over the threads; the only values that differ between thread counts).
#[allow(clippy::cast_precision_loss, reason = "counts")]
fn emit_row_counters(
    ev: &mut craft_api::event::EventBuf,
    iteration: u32,
    c: &sc_route::detailed::counters::Counters,
) {
    let mut put = |name: &str, v: u64| {
        ev.metric(
            Some(iteration),
            &format!("route.detailed.row.{name}"),
            v as f64,
        );
    };
    put("searches", c.searches);
    put("pops", c.pops);
    put("clock_searches", c.clock.searches);
    put("clock_pops", c.clock.pops);
    put("ndr_searches", c.ndr.searches);
    put("ndr_pops", c.ndr.pops);
    for (name, h) in [
        ("tries", &c.tries),
        ("searches_per_route", &c.searches_per_route),
    ] {
        put(&format!("{name}.count"), h.count());
        put(&format!("{name}.sum"), h.sum());
        put(&format!("{name}.p50"), h.quantile(1, 2));
        put(&format!("{name}.p90"), h.quantile(9, 10));
        put(&format!("{name}.max"), h.max());
    }
    put("wide_searches", c.wide_searches);
    put("search_ns", c.search_ns);
    put("marks_ns", c.marks_ns);
    put("check_ns", c.check_ns);
}

/// The counters of a phase as metrics `route.detailed.ctr.<phase>.*` (times in nanoseconds; the
/// percentiles of a histogram are the low end of their bucket, within an eighth above 16).
#[allow(clippy::cast_precision_loss, reason = "counts")]
pub(super) fn emit_counters(
    ev: &mut craft_api::event::EventBuf,
    phase: &str,
    c: &sc_route::detailed::counters::Counters,
) {
    let mut put = |name: &str, v: u64| {
        ev.metric(
            None,
            &format!("route.detailed.ctr.{phase}.{name}"),
            v as f64,
        );
    };
    put("searches", c.searches);
    put("pops", c.pops);
    put("pushes", c.pushes);
    put("multi_searches", c.multi_searches);
    put("multi_pops", c.multi_pops);
    for (name, h) in [
        ("pops_per_search", &c.pops_per_search),
        ("box_states", &c.box_states),
        ("box_permille", &c.box_permille),
    ] {
        put(&format!("{name}.p50"), h.quantile(1, 2));
        put(&format!("{name}.p90"), h.quantile(9, 10));
        put(&format!("{name}.p99"), h.quantile(99, 100));
        put(&format!("{name}.max"), h.max());
    }
    put("box_states.sum", c.box_states.sum());
    put("windows", c.windows);
    for (name, s) in [
        ("nodes", c.nodes),
        ("track_nodes", c.track_nodes),
        ("line_nodes", c.line_nodes),
        ("states", c.states),
        ("pin_nodes", c.pin_nodes),
        ("marks_bytes", c.marks_bytes),
        ("base_bytes", c.base_bytes),
        ("tables_bytes", c.tables_bytes),
        ("record_bytes", c.record_bytes),
    ] {
        put(&format!("{name}.sum"), s.sum);
        put(&format!("{name}.max"), s.max);
    }
    put("refused", c.refused);
    put("refused_same", c.refused_same);
    put("refused_searches", c.refused_searches);
    put("refused_pops", c.refused_pops);
    put("busy_ns", c.busy_ns);
    put("refused_busy_ns", c.refused_busy_ns);
    put("refused_same_busy_ns", c.refused_same_busy_ns);
}

fn per_pass(
    iterations: &[sc_route::detailed::repair::RepairIter],
    last: u64,
) -> BTreeMap<String, u64> {
    let mut out: BTreeMap<String, u64> = iterations
        .iter()
        .map(|it| ((it.iteration + 1).to_string(), it.violations))
        .collect();
    if out.is_empty() {
        out.insert("1".to_owned(), last);
    }
    out
}

/// What the commit stored.
pub(super) struct Committed {
    pub(super) wires: u64,
    pub(super) vias: u64,
    /// The length of the wires in DBU.
    pub(super) length: u64,
    /// Per library layer index: the wire length in DBU and the vias whose lower layer it is.
    pub(super) layers: BTreeMap<u32, (u64, u64)>,
}

/// Stores the routes as regular wiring. Vias the library lacks (from a generate rule) become via
/// definitions of the design. One pass over the routes; the table write is serial, and the
/// totals per layer are one more step per wire and via of that pass.
/// What an ECO changes in the stored wiring: the nets whose routes are written (by index into the
/// input, ascending) and the rows of the wiring that go first.
pub(super) struct Replace {
    pub nets: Vec<u32>,
    pub segs: Vec<u32>,
    pub vias: Vec<u32>,
}

pub(super) fn commit(
    ctx: &mut Ctx,
    libs: &LibSet,
    input: &DetailedInput,
    r: &DetailedResult,
    replace: Option<&Replace>,
) -> Result<Committed, Diagnostic> {
    let via_lib: BTreeMap<&str, u32> = libs
        .vias()
        .iter()
        .enumerate()
        .map(|(k, v)| (v.name.as_str(), u32::try_from(k).unwrap_or(u32::MAX)))
        .collect();
    let d_has_no_grid = {
        let snap = ctx.db.snapshot();
        let g = &snap.design.gcell_grid;
        !(0..g.len()).any(|i| *g.alive.get(i))
    };
    let mut t = ctx.db.begin();
    let mut refs: Vec<Option<ViaRef>> = vec![None; input.vias.len()];
    let (mut n_wires, mut n_vias, mut length) = (0u64, 0u64, 0u64);
    let mut layers: BTreeMap<u32, (u64, u64)> = input
        .layers
        .iter()
        .map(|l| (u32::from(l.lib), (0, 0)))
        .collect();
    if let Some(x) = replace {
        for &r in &x.segs {
            t.delete_seg(craft_core::id::SegId::new(r))
                .map_err(Diagnostic::from)?;
        }
        for &r in &x.vias {
            t.delete_via(craft_core::id::ViaId::new(r))
                .map_err(Diagnostic::from)?;
        }
    }
    for (k, (n, route)) in input.nets.iter().zip(&r.routes).enumerate() {
        if let Some(x) = replace
            && x.nets
                .binary_search(&u32::try_from(k).unwrap_or(u32::MAX))
                .is_err()
        {
            continue;
        }
        let net = NetId::new(n.id);
        for w in &route.wires {
            let l = &input.layers[usize::from(w.layer)];
            let mut seg = Seg::wire(net, LayerId::new(u32::from(l.lib)), w.a, w.b, l.width);
            seg.mask = input.masks.wire(l.lib, w.a, w.b);
            t.add_seg(seg).map_err(Diagnostic::from)?;
            n_wires += 1;
            let len = u64::from((w.a.x - w.b.x).unsigned_abs() + (w.a.y - w.b.y).unsigned_abs());
            length += len;
            layers.entry(u32::from(l.lib)).or_default().0 += len;
        }
        for v in &route.vias {
            let k = v.via as usize;
            let via = if let Some(x) = refs[k] {
                x
            } else {
                let a = &input.vias[k];
                let x = if let Some(&i) = via_lib.get(a.name.as_str()) {
                    ViaRef::Lib(i)
                } else {
                    let rects = a
                        .pieces
                        .iter()
                        .map(|p| {
                            craft_db::library::Shape::unmasked(
                                LayerId::new(u32::from(p.layer)),
                                p.rect,
                            )
                        })
                        .collect();
                    ViaRef::Design(
                        t.add_via_def(
                            &a.name,
                            LayerId::new(u32::from(a.bottom)),
                            LayerId::new(u32::from(a.cut)),
                            LayerId::new(u32::from(a.top)),
                            rects,
                            None,
                        )
                        .map_err(Diagnostic::from)?,
                    )
                };
                refs[k] = Some(x);
                x
            };
            t.add_via(Via {
                mask: {
                    let a = &input.vias[k];
                    input.masks.via(a.bottom, a.top, v.at)
                },
                net,
                via,
                at: v.at,
                orient: craft_core::geom::Orient::N,
                kind: RouteKind::Regular,
                status: RouteStatus::Routed,
                shape: RouteShape::None,
            })
            .map_err(Diagnostic::from)?;
            n_vias += 1;
            layers.entry(u32::from(input.vias[k].bottom)).or_default().1 += 1;
        }
    }
    // The grid of the route, which a reader of the wiring needs, when the design has none.
    if d_has_no_grid {
        for (axis, v) in [(TrackDir::X, &input.xs), (TrackDir::Y, &input.ys)] {
            for (start, count, step) in grid_patterns(v) {
                t.add_gcell_grid(axis, start, count, step)
                    .map_err(Diagnostic::from)?;
            }
        }
    }
    let _ = t.commit("route.detailed");
    Ok(Committed {
        wires: n_wires,
        vias: n_vias,
        length,
        layers,
    })
}

/// What both routing commands that run the detailed router build from the design: the input, the
/// counts of the pins with no access, the technology and the fixed shapes with the access vias.
pub(super) struct Prepared {
    pub input: DetailedInput,
    /// The pins with a net and no access.
    pub missing: Missing,
    /// The nets with two pins or more of which fewer than two have access.
    pub unaccessed: Vec<u32>,
    /// The pairs of chosen access points that conflict.
    pub access_conflicts: u64,
    pub tech: Tech,
    pub shapes: Vec<Shape>,
}

/// The pin access, the input of the pass and the shapes of the design that `keep` accepts, with
/// the access vias of the terminals; the notes and warnings of the steps go out on `ctx`.
///
/// # Errors
/// `GRD`/`RTE` codes of the guides and the library, as `route.detailed` raises them.
pub(super) fn prepare(
    ctx: &mut Ctx,
    d: &Design,
    libs: &LibSet,
    g: &Groute,
    keep: &(dyn Fn(&Shape) -> bool + Sync),
) -> Result<Prepared, Diagnostic> {
    let k_access = RoutePinAccessKnobs::from_values(&ctx.env.knobs)?;
    let (Some(first), Some(last)) = (g.grid.layers.first(), g.grid.layers.last()) else {
        return Err(Diagnostic::new(
            NO_GUIDES,
            "the stored global route has no layers",
        ));
    };
    let built = build(d, libs, &first.name, &last.name)?;
    let options = AccessOptions {
        points: usize::try_from(k_access.points).unwrap_or(3),
        candidates: usize::try_from(k_access.candidates).unwrap_or(3),
        patterns: usize::try_from(k_access.patterns).unwrap_or(3),
        alpha: k_access.alpha,
        selection: if k_access.selection == "dp" {
            Selection::Dp
        } else {
            Selection::Sat
        },
    };
    let access = analyse(
        &built.input,
        &built.rules,
        &options,
        &ctx.env.job,
        &ctx.env.live,
    )?;
    // A plan with a conflict left is a failed plan: every pair is a warning of its own.
    let access_conflicts = access.stats.conflicts;
    for x in access.conflict_diagnostics(&built.input, &|i| inst_name(d, &built, i)) {
        ctx.env.emit(x);
    }
    let supplies = sc_floorplan::pdn::supply::supply_pins(d)?;
    let supply_nets = supply_rows(d, &supplies);
    let (mut input, missing, unaccessed) = input_of(d, libs, g, &built, &access, &supply_nets)?;
    let with_pins = supply_with_io_pins(&built, d, &supply_nets);
    if with_pins > 0 {
        ctx.env.emit(
            Diagnostic::new(
                sc_route::codes::SUPPLY_NOT_ROUTED,
                format!(
                    "{with_pins} supply nets with I/O pins are left to the power grid and get no route"
                ),
            )
            .with_payload(serde_json::json!({ "nets": with_pins })),
        );
    }
    let masked = super::masks::masked_tracks(d, libs)?;
    if let Some(n) = missing.ports_note() {
        ctx.env.emit(n);
    }
    for n in super::masks::unmasked_layers(libs, &input, &masked) {
        ctx.env.emit(n);
    }
    let (mut tech, notes) = super::masks::router_tech(libs, &masked);
    for n in notes {
        ctx.env.emit(n);
    }
    if tech.wants_supply_nets() {
        tech.supply_nets.clone_from(&supply_nets);
    }
    let supply = |_: u32, pin: &str| {
        supplies
            .iter()
            .find(|s| s.pins.iter().any(|p| p == pin))
            .map(|s| s.net.raw())
    };
    let (mut shapes, diags) = sc_drc::extract::shapes_where(d, libs, &supply, keep)?;
    for x in diags {
        ctx.env.emit(x);
    }
    super::masks::clear_unread(&mut shapes, &masked);
    input.masks = super::masks::wire_masks(&input, &shapes, &masked);
    pin_metal_of(&mut input, &shapes);
    access_shapes(&input, &mut shapes);
    Ok(Prepared {
        input,
        missing,
        unaccessed,
        access_conflicts,
        tech,
        shapes,
    })
}

struct RouteDetailedCmd;

/// The phases of the pass, in the order they open: the pin access it runs, then the routing.
pub(super) const PHASES: &[&str] = &[
    "unique",
    "group",
    "points",
    "clusters",
    "pairs",
    "pair keys",
    "tables",
    "select",
    "result",
    "guides",
    "track_assignment",
    "tidy",
];

/// The phases a pass opens only in some runs: the pins that end at another point, and the
/// repair rounds.
const OPTIONAL_PHASES: &[&str] = &[
    "swap_access",
    "repair_build",
    "check",
    "clips",
    "claim",
    "congest",
    "cut",
    "rip",
    "edit",
    "repair",
    "rebuild",
    "compact",
    "best",
    "loops",
];

impl Command<Ctx> for RouteDetailedCmd {
    type Params = RouteDetailedParams;
    type Output = RouteDetailedOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "route.detailed",
            "Detailed routing: track-level wires and vias along the global route, then repair of the violations",
            CommandKind::Mutation,
            Stability::Experimental,
            &["route.detailed", "route.pin_access", "run.effort"],
            &["rows_in"],
        )
        .with_outputs(&["violations_out", "anatomy_out", "instances_out", "rows_out"])
        .with_phases(PHASES)
        .with_optional_phases(OPTIONAL_PHASES)
        .with_description(
            "Routes every net with a pin between its access points (from the analysis of `route.pin_access`, run here) along its stored global route, and stores the wires and vias as regular wiring. The layers and the grid are those of `route.global`. Row 0 of the table makes the first routes: the design is cut into clips of GCells, and each clip routes every net inside it from nothing, one at a time, on one graph of all its tracks, with a price for what would short or come too close to another owner, for wire outside the guide and for a segment below the minimum area. The clips of one colour run in parallel, one colour after the other, and the output is the same at any thread count. The repair runs the rows of the table, one per iteration, up to the last row set by `route.detailed.iterations`: each row gives the side and the offset of the clips of a grid, the nets a clip rips up first (the owners of a violation, the nets near one, or every net), the most times a net is routed in a clip and the costs of the search; a clip with a violation near it routes its nets one at a time among the others, keeps every reroute and its final state when it holds no more violations than at its start, else its old metal. The state with the fewest violations is stored. `sc-drc` counts what is left. The knob `run.effort` (`low`, `normal` or `high`; `normal` by default) sets the last row: `low` ends after row 16, the others run all rows; `route.detailed.iterations`, when given a value (a flow table, a step table or `--set`), wins over the level. The note `RTE0041` names the rule that stopped the repair and the output field `stop` carries it. A cancel (SIGINT or SIGTERM of `siliconcraft run`) after the first iteration ended stops the repair at its next check and ends it as at its last row: the state with the fewest violations of the iterations that ended is stored, checked and reported, the warning `RTE0051` says so, `stop` is `cancelled`, and the run ends after this step as cancelled.\n\n\
            With no stored global route the step fails with `RTE0022`. A design with regular wiring is `RTE0025`; a pair of layers without a via `RTE0020`, layers in one direction `RTE0021`, a layer without tracks `RTE0024`. Nets left open give the warning `RTE0023`; a net with two pins or more of which fewer than two have access is not routed and counts as open. A supply net (power or ground, from the power grid or the `USE` of the DEF file) belongs to the power grid: it gets no detailed route, its I/O pins are not open, and its metal stays an obstacle; a signal pin of a cell on it makes it open. The note `RTE0084` gives the count of such nets with an I/O pin. The metrics, each under `route.detailed.`, are the fields of the output.",
        )
        .with_examples(const { &[Example::script(
            "Global and detailed routing of a placed DEF",
            r"lib.load -corner tt -sclib out/help/hd.sclib -label load
io.read_placed_def -def crates/sc-io/testdata/def/sky130_flat.def -label place
route.global -tile_um 6.9 -min_layer met1 -max_layer met5 -label global
route.detailed -label detailed
",
        )]})
        .with_see_also(&["route.global", "route.pin_access", "route.check", "io.write_def"])
        .with_diagnostics(&[
            "GRD0001", "GRD0002", "GRD0014", "GRD0017", "RTE0012", "RTE0013", "RTE0014",
            "RTE0015", "RTE0016", "RTE0017", "RTE0018", "RTE0020", "RTE0021",
            "RTE0022", "RTE0023", "RTE0024", "RTE0025", "RTE0041", "RTE0042", "RTE0043", "RTE0044", "RTE0051", "RTE0078", "RTE0085", "RTE0086", "RTE0089", "PLC0001", "IO0002", "KRN0002", "KRN0003",
            "DRC0020", "DRC0021", "DRC0090", "DRC0101", "DRC0102", "DRC0103", "DRC0104", "DRC0105", "DRC0106", "DRC0022", "DRC0108", "DRC0023", "DRC0109", "DRC0024",
        ])
        .with_summary(&[
            "route.detailed.opens",
            "route.detailed.violations",
            "route.detailed.wire_dbu",
            "route.detailed.vias",
        ])
        .with_facts(
            &[
                Fact::Library,
                Fact::Netlist,
                Fact::Floorplan,
                Fact::Placed,
                Fact::GlobalRouted,
            ],
            &[Fact::DetailedRouted],
            &[],
        )
    }

    #[allow(
        clippy::too_many_lines,
        reason = "the inputs, the pass and the report in order"
    )]
    fn run(&self, ctx: &mut Ctx, p: RouteDetailedParams) -> Result<RouteDetailedOut, Diagnostic> {
        let knobs = RouteDetailedKnobs::from_values(&ctx.env.knobs)?;
        let resume_bytes = rows_request(&knobs, &p)?;
        let snap = ctx.db.snapshot();
        let d = &snap.design;
        let Some(g) = d.ext::<Groute>(&GROUTE) else {
            return Err(Diagnostic::new(
                NO_GUIDES,
                "the design has no global route; run `route.global` first",
            ));
        };
        let Some(libs) = d.libs.clone() else {
            return Err(Diagnostic::new(
                NO_GUIDES,
                "the design has no library, so no global route can be read",
            ));
        };
        let wired = (0..d.segs.len())
            .any(|r| *d.segs.alive.get(r) && *d.segs.kind.get(r) == RouteKind::Regular)
            || (0..d.vias.len())
                .any(|r| *d.vias.alive.get(r) && *d.vias.kind.get(r) == RouteKind::Regular);
        if wired {
            return Err(Diagnostic::new(
                WIRED_ALREADY,
                "the design already has regular wiring; read the placed DEF without routing",
            ));
        }
        let Prepared {
            input,
            missing,
            unaccessed,
            access_conflicts,
            tech,
            shapes,
        } = prepare(ctx, d, &libs, g, &|_| true)?;
        ctx.env.job.charge(shapes.len() as u64)?;
        // The warnings of polygons too large to build (DRC0102) come out of the check of the
        // result below, which builds the polygons of the fixed shapes and the routes.
        let store = Store::build(tech, shapes, Scope::Routed)?;
        let clamp = |v: i64| u32::try_from(v).unwrap_or(u32::MAX);
        let effort = effort_of(&ctx.env.knobs)?;
        let last_row = last_row_of(effort, &knobs, &ctx.env.knobs);
        let o = DetailedOptions {
            outside_guide: clamp(knobs.outside_guide),
            wrong_way_factor: clamp(knobs.wrong_way_factor),
            access_points: knobs.access_points,
            access_cost: clamp(knobs.access_cost),
            repair_access: knobs.repair_access,
            iterations: last_row,
            stall: stall_of(&knobs),
        };
        let units = sc_route::RowUnits {
            dbu_per_um: libs.dbu_per_micron(),
            layers: g.grid.layers.iter().map(|l| l.name.clone()).collect(),
        };
        if o.iterations > 0
            && let Some(n) = sc_route::rows::layers_note(units.layers.len())
        {
            ctx.env.emit(n);
        }
        let events = &mut ctx.env.events;
        let mut save = |_: u32, bytes: &[u8]| -> Result<(), Diagnostic> {
            match &p.rows_out {
                Some(path) => replace_file(path, bytes),
                None => Ok(()),
            }
        };
        let mut io = RowIo {
            resume: resume_bytes.as_deref(),
            start_row: clamp(knobs.start_row),
            save: if knobs.save_rows {
                Some(&mut save)
            } else {
                None
            },
        };
        let mut r = route_rows(
            &input,
            store,
            &o,
            &ctx.env.job,
            &ctx.env.live,
            &units,
            &mut |d| {
                emit_iteration(events, d, &units.layers);
            },
            &mut io,
        )?;
        // From here an error ends the loop of the rows with `failed`; `finish` ends it well.
        let mut end = sc_route::rows::EndGuard::new(&ctx.env.live, r.repair.row_end.take());
        for n in &r.notes {
            ctx.env.emit(n.clone());
        }
        let stop = stop_of(&r.repair);
        // A repair stopped by a cancel ends as at its last row: the routes it kept are stored,
        // checked and reported on a job that no cancel reaches (the work left is the commit and
        // one check, bounded by the design), and the job of the step goes back before it ends,
        // so the session sees the cancel and ends the run after this step.
        let cancelled = (r.repair.stop == RepairStop::Cancelled)
            .then(|| std::mem::replace(&mut ctx.env.job, craft_kernel::Job::new(None)));
        if cancelled.is_some() {
            let kept = r.repair.best;
            let violations = r
                .repair
                .iterations
                .get(kept as usize)
                .map_or(0, |i| i.violations);
            ctx.env.emit(Diagnostic::new(
                REPAIR_CANCELLED,
                format!(
                    "detailed route stopped at iteration {} by a cancel; the best state (iteration {kept}, {violations} violations) is kept",
                    stop.iteration
                ),
            ));
        } else if r.repair.stop != RepairStop::Clean {
            if let Some(n) = stall_note(&r.repair, &o.stall) {
                ctx.env.emit(n);
            }
            ctx.env.emit(Diagnostic::new(
                REPAIR_STOP,
                format!(
                    "the repair stopped at iteration {} by the rule `{}` at effort `{}` with {} violations",
                    stop.iteration,
                    stop.rule,
                    effort.name(),
                    stop.violations
                ),
            ));
        }
        let open_count = (r.opens.len() + unaccessed.len()) as u64;
        if open_count > 0 || missing.count > 0 {
            let rows = unaccessed
                .iter()
                .copied()
                .chain(r.opens.iter().map(|&k| input.nets[k as usize].id));
            ctx.env.emit(open_nets_note(d, rows, open_count, &missing));
        }
        if let Some(n) = loops_note(|row| net_row_name(d, row), &input, &r.loops_left) {
            ctx.env.emit(n);
        }
        let Committed {
            wires: n_wires,
            vias: n_vias,
            length,
            layers: layer_totals,
        } = commit(ctx, &libs, &input, &r, None)?;
        // What the rule engine says of the result.
        let (_, _, _, violations) = check_design(ctx, Scope::Routed, Masks::Router)?;
        let snap = ctx.db.snapshot();
        let d = &snap.design;
        if let Some(path) = &p.violations_out {
            let t = violations_text(d, &libs, &violations);
            std::fs::write(path, t)
                .map_err(|e| Diagnostic::new(IO0002, format!("cannot write {path}: {e}")))?;
        }
        if let Some(path) = &p.anatomy_out {
            let t = super::anatomy::anatomy_text(d, &libs, &violations)?;
            std::fs::write(path, t)
                .map_err(|e| Diagnostic::new(IO0002, format!("cannot write {path}: {e}")))?;
        }
        if let Some(path) = &p.instances_out {
            std::fs::write(path, super::anatomy::instances_text(d, &libs))
                .map_err(|e| Diagnostic::new(IO0002, format!("cannot write {path}: {e}")))?;
        }
        let rules = rule_counts(&libs, &tally(&violations)?);
        if !violations.is_empty() {
            let counts: Vec<String> = rules
                .iter()
                .map(|x| format!("{} {}", x.count, x.rule))
                .collect();
            ctx.env.emit(Diagnostic::new(
                sc_drc::codes::REPORT,
                format!(
                    "{} rule violations after detailed routing: {}",
                    violations.len(),
                    counts.join(", ")
                ),
            ));
        }
        let mut kinds = [0_u64; sc_route::rows::CLASSES];
        for v in &violations {
            kinds[sc_route::rows::class_of(v.rule)] += 1;
        }
        end.finish(
            &units,
            &sc_route::rows::FinalFigures {
                kinds,
                wire_dbu: length,
                vias: n_vias,
                wire_by_layer: input
                    .layers
                    .iter()
                    .map(|l| layer_totals.get(&u32::from(l.lib)).map_or(0, |t| t.0))
                    .collect(),
            },
        );
        let violations_per_pass = per_pass(&r.repair.iterations, violations.len() as u64);
        let dbu_per_um = f64::from(libs.dbu_per_micron());
        #[allow(clippy::cast_precision_loss, reason = "a length for reporting")]
        let per_layer: BTreeMap<String, DetailedLayerOut> = layer_totals
            .iter()
            .map(|(&l, &(wire, vias))| {
                (
                    layer_name(&libs, u16::try_from(l).unwrap_or(u16::MAX)),
                    DetailedLayerOut {
                        wire_um: wire as f64 / dbu_per_um,
                        vias,
                    },
                )
            })
            .collect();
        #[allow(clippy::cast_precision_loss, reason = "counts")]
        {
            let ev = &mut ctx.env.events;
            for (n, v) in [
                ("route.detailed.nets", input.nets.len() as u64),
                ("route.detailed.wires", n_wires),
                ("route.detailed.vias", n_vias),
                ("route.detailed.wire_dbu", length),
                ("route.detailed.opens", open_count),
                ("route.detailed.pins_without_access", missing.count),
                ("route.detailed.access_conflicts", access_conflicts),
                ("route.detailed.violations", violations.len() as u64),
                ("route.detailed.loops", r.loops_left.len() as u64),
                ("route.detailed.ta.iroutes", r.ta.report.iroutes),
                ("route.detailed.ta.assigned_0", r.ta.report.assigned[0]),
                ("route.detailed.ta.assigned_1", r.ta.report.assigned[1]),
                ("route.detailed.ta.cost_0", r.ta.report.cost[0]),
                ("route.detailed.ta.cost_1", r.ta.report.cost[1]),
                ("route.detailed.ta.no_track", r.ta.report.no_track),
                ("route.detailed.ta.strips", r.ta.report.units),
                ("route.detailed.ta.batches", r.ta.report.batches),
                ("route.detailed.ta.peak_bytes", r.ta.report.peak_bytes),
                (
                    "route.detailed.repair.kept_iteration",
                    u64::from(r.repair.best),
                ),
            ] {
                ev.metric(None, n, v as f64);
            }
            for (name, l) in &per_layer {
                ev.metric(
                    None,
                    &format!("route.detailed.wire_dbu.{name}"),
                    l.wire_um * dbu_per_um,
                );
                ev.metric(None, &format!("route.detailed.vias.{name}"), l.vias as f64);
            }
        }
        #[allow(clippy::cast_precision_loss, reason = "KiB counts")]
        {
            emit_counters(&mut ctx.env.events, "repair", &r.repair.search);
            let ev = &mut ctx.env.events;
            for (at, rss, hwm) in &r.repair.rss {
                ev.metric(
                    None,
                    &format!("route.detailed.mem.{at}.rss_kib"),
                    *rss as f64,
                );
                ev.metric(
                    None,
                    &format!("route.detailed.mem.{at}.peak_kib"),
                    *hwm as f64,
                );
            }
        }
        let out = RouteDetailedOut {
            nets: input.nets.len() as u64,
            wires: n_wires,
            vias: n_vias,
            wire_dbu: length,
            opens: open_count,
            pins_without_access: missing.count,
            access_conflicts,
            violations: violations.len() as u64,
            loops: r.loops_left.len() as u64,
            violations_per_pass,
            per_layer,
            rules,
            stop,
        };
        if let Some(job) = cancelled {
            ctx.env.job = job;
        }
        Ok(out)
    }
}

#[cfg(test)]
mod effort_tests {
    use super::*;
    use sc_route::detailed::repair::RepairIter;

    /// The knob values of a flow: every default, and `given` set as a table would set them.
    fn values(effort: &str, given: &[(&str, KnobValue)]) -> (RouteDetailedKnobs, KnobValues) {
        let mut v = KnobValues::new();
        for d in RouteDetailedKnobs::defs() {
            v.insert(d.name, d.default);
        }
        v.insert("run.effort".into(), KnobValue::Str(effort.into()));
        for (n, x) in given {
            v.insert(format!("route.detailed.{n}"), x.clone());
            v.mark_given(&format!("route.detailed.{n}"));
        }
        (RouteDetailedKnobs::from_values(&v).unwrap(), v)
    }

    fn at(level: Effort, given: &[(&str, KnobValue)]) -> u32 {
        let (k, v) = values("normal", given);
        last_row_of(level, &k, &v)
    }

    #[test]
    fn a_level_sets_the_last_row_and_normal_and_high_run_the_whole_table() {
        let k = RouteDetailedKnobs::default();
        assert_eq!(i64::from(at(Effort::Normal, &[])), k.iterations);
        assert_eq!(i64::from(at(Effort::High, &[])), k.iterations);
        assert_eq!(at(Effort::Normal, &[]), 64);
        // Low ends with the first block of rows that rip the owners of the violations.
        assert_eq!(at(Effort::Low, &[]), 16);
        assert_eq!(
            sc_route::detailed::strategy::TABLE[17].mode,
            sc_route::detailed::strategy::RipUp::All
        );
    }

    #[test]
    fn the_knob_that_was_given_wins_over_the_level_also_at_its_default_value() {
        let k = RouteDetailedKnobs::default();
        for level in [Effort::Low, Effort::Normal, Effort::High] {
            assert_eq!(
                at(level, &[("iterations", KnobValue::Int(9))]),
                9,
                "{level:?}"
            );
        }
        // A knob given its own default value still wins: low would end at row 16.
        assert_eq!(
            i64::from(at(
                Effort::Low,
                &[("iterations", KnobValue::Int(k.iterations))]
            )),
            k.iterations
        );
    }

    #[test]
    fn the_level_is_read_from_the_knob_and_a_missing_or_bad_value_is_an_error() {
        for (name, level) in [
            ("low", Effort::Low),
            ("normal", Effort::Normal),
            ("high", Effort::High),
        ] {
            assert_eq!(effort_of(&values(name, &[]).1).unwrap(), level);
        }
        let d = effort_of(&values("extreme", &[]).1).unwrap_err();
        assert_eq!(d.code().as_str(), "API0003");
        assert!(d.message.contains("extreme"), "{}", d.message);
        let d = effort_of(&KnobValues::new()).unwrap_err();
        assert_eq!(d.code().as_str(), "API0003");
    }

    #[test]
    fn the_stop_names_the_rule_the_iteration_and_its_count() {
        let it = |i: u32, v: u64| RepairIter {
            iteration: i,
            violations: v,
            ..RepairIter::default()
        };
        let r = RepairReport {
            iterations: vec![it(0, 90), it(1, 40), it(2, 30)],
            stop: sc_route::detailed::repair::RepairStop::Iterations,
            stop_iteration: 2,
            ..RepairReport::default()
        };
        let s = stop_of(&r);
        assert_eq!(
            (s.rule.as_str(), s.iteration, s.violations),
            ("iterations", 2, 30)
        );
        assert_eq!(stop_of(&RepairReport::default()).rule, "iterations");
    }
}

#[cfg(test)]
mod pass_tests {
    use sc_route::detailed::repair::RepairIter;

    use super::{loops_note, per_pass};
    use sc_route::detailed::DetailedInput;

    fn it(iteration: u32, violations: u64) -> RepairIter {
        RepairIter {
            iteration,
            violations,
            ..RepairIter::default()
        }
    }

    /// The best pass is the second of three: the passes keep their own counts, so the count of
    /// the kept pass (30) is `violations` while the last pass has more (40).
    #[test]
    fn a_kept_pass_that_is_not_the_last_keeps_its_own_count() {
        let m = per_pass(&[it(0, 50), it(1, 30), it(2, 40)], 30);
        assert_eq!(
            m.into_iter().collect::<Vec<_>>(),
            [
                ("1".to_owned(), 50),
                ("2".to_owned(), 30),
                ("3".to_owned(), 40)
            ]
        );
    }

    #[test]
    fn without_the_repair_row_0_has_the_final_count() {
        assert_eq!(
            per_pass(&[], 7).into_iter().collect::<Vec<_>>(),
            [("1".to_owned(), 7)]
        );
    }

    #[test]
    fn nets_that_keep_a_loop_are_counted_and_the_first_three_named_in_one_warning() {
        let mut input = DetailedInput::default();
        for id in [7, 8, 9, 10, 11] {
            input.nets.push(sc_route::detailed::DetailedNet {
                id,
                ..sc_route::detailed::DetailedNet::default()
            });
        }
        assert!(loops_note(|r| format!("n{r}"), &input, &[]).is_none());
        let n = loops_note(|r| format!("n{r}"), &input, &[1, 2, 4, 0]).unwrap();
        assert_eq!(n.code().as_str(), "RTE0078");
        assert_eq!(
            n.message,
            "4 nets keep a loop in their wiring; first: n8, n9, n11"
        );
    }
}

#[cfg(test)]
mod open_note_tests {
    use super::*;

    fn missing(names: &[&str]) -> Missing {
        let mut m = Missing::default();
        for n in names {
            m.add(|| (*n).to_owned());
        }
        m
    }

    #[test]
    fn only_pins_without_access_are_named_when_no_net_is_open() {
        let d = Design::new();
        let m = missing(&["u1/A", "u2/B", "u3/C", "u4/D", "u5/E", "u6/F", "u7/G"]);
        let n = open_nets_note(&d, std::iter::empty(), 0, &m);
        assert_eq!(n.code().as_str(), "RTE0023");
        assert_eq!(
            n.message,
            "0 nets open, 7 pins without access; first: u1/A, u2/B, u3/C, u4/D, u5/E"
        );
    }
}
