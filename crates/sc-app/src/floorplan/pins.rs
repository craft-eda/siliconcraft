//! The I/O pin steps: `floorplan.pin_rules`, `floorplan.place_pin`, `floorplan.remove_pins`
//! and `floorplan.pin_check`.
//!
//! The rules, the slots and the check are in `sc-pins`; these commands read the design, call
//! it and apply the result in one transaction. The rules live in the `pin_rules` extension of the
//! design, beside the pin geometry that `floorplan.init` stores.

use std::collections::BTreeSet;
use std::sync::Arc;

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Registry as _, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_core::geom::{Orient, Point, Rect};
use sc_core::id::{LayerId, ModuleId, PortId};
use sc_core::units::DbuPerMicron;
use sc_db::library::LayerKind;
use sc_db::tracks::{Tracks, tracks_of};
use sc_db::{Design, LibSet, PlaceStatus};
use sc_kernel::Ctx;
use sc_pins::{PinAt, PinBoundary, PinRecord, PinRequest, PinRules, codes};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::registry::Registry;

pub(crate) fn add(reg: &mut Registry) {
    reg.add(Box::new(PinRulesCmd));
    reg.add(Box::new(PlacePinCmd));
    reg.add(Box::new(RemovePinsCmd));
    reg.add(Box::new(PinCheckCmd));
}

/// The design, its library set and its top module.
pub(super) fn context(d: &Design) -> Result<(&LibSet, ModuleId), Diagnostic> {
    let libs = d.libs.as_deref().ok_or_else(|| {
        Diagnostic::new(
            sc_floorplan::codes::NO_LIBRARY,
            "the design has no library set",
        )
    })?;
    let top = d.top.ok_or_else(|| {
        Diagnostic::new(sc_floorplan::codes::NO_TOP, "the design has no top module")
    })?;
    Ok((libs, top))
}

/// The live ports of the top module in port ID order, with their names.
pub(super) fn top_ports(d: &Design, top: ModuleId) -> (Vec<PortId>, Vec<String>) {
    let ids: Vec<PortId> = d.module_ports(top).into_iter().map(PortId::new).collect();
    let names = ids.iter().map(|p| d.port_names(p.raw()).0).collect();
    (ids, names)
}

/// The stored pin geometry (`PIN0015` without one).
pub(super) fn stored_geometry(d: &Design) -> Result<PinRequest, Diagnostic> {
    sc_pins::record_of(d)
        .and_then(|r| r.geometry.clone())
        .ok_or_else(|| {
            Diagnostic::new(
                codes::NO_GEOMETRY,
                "the design has no pin layer lists; run floorplan.init first, or floorplan.pin_rules with a geometry table",
            )
        })
}

/// The pin boundary of `boundary`: the die, or the core (the rows). `PIN0021` without it.
pub(super) fn boundary_of(
    d: &Design,
    libs: &LibSet,
    boundary: PinBoundary,
) -> Result<Rect, Diagnostic> {
    let r = match boundary {
        PinBoundary::Die => d.die,
        PinBoundary::Core => sc_floorplan::pdn::build::core(d, libs),
    };
    r.ok_or_else(|| {
        Diagnostic::new(
            codes::NO_BOUNDARY,
            format!(
                "the I/O pins sit on the {} edge, and the design has no {}; run floorplan.init or read a DEF with a die first",
                boundary.name(),
                match boundary {
                    PinBoundary::Die => "die",
                    PinBoundary::Core => "rows",
                }
            ),
        )
    })
}

/// The pin geometry of `req` on the tracks of the design (or the default tracks of each layer
/// over the die), without the notes of its defaults: they were reported when it was set.
pub(super) fn resolved(
    d: &Design,
    libs: &LibSet,
    req: &PinRequest,
) -> Result<PinRules, Diagnostic> {
    let die = boundary_of(d, libs, PinBoundary::Die)?;
    let layers = libs.layers();
    let mut rules = sc_pins::resolve(
        &sc_pins::PinTech::of(libs),
        req,
        &|id, dir| match tracks_of(d, id, &layers[id.index()], dir, die) {
            Tracks::Design(v) | Tracks::Default(v) => v,
            Tracks::NoDefault(_) => Vec::new(),
        },
    )?;
    rules.notes.clear();
    Ok(rules)
}

/// The placed and fixed pins of the top ports `ids`, in pin order, by port index.
fn placed_pins(d: &Design, ids: &[PortId]) -> Vec<PinAt> {
    let index: std::collections::HashMap<PortId, usize> =
        ids.iter().enumerate().map(|(i, &p)| (p, i)).collect();
    let t = &d.io_pins;
    (0..t.len())
        .filter(|&i| *t.alive.get(i) && *t.status.get(i) != PlaceStatus::Unplaced)
        .filter_map(|i| {
            index.get(t.port.get(i)).map(|&port| PinAt {
                port,
                at: *t.at.get(i),
                layer: t.layer_of(sc_core::id::IoPinId::new(i)),
                shape: Some(*t.shape.get(i)),
            })
        })
        .collect()
}

// ------------------------------------------------------------------------------------------
// floorplan.pin_rules

/// The parameters of `floorplan.pin_rules`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PinRulesParams {
    /// The pin rule file (TOML; see the pin rule file reference).
    pub file: String,
}

/// The output of `floorplan.pin_rules`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct PinRulesOut {
    /// The groups.
    pub groups: u32,
    /// The edge interval rules.
    pub regions: u32,
    /// The mirrored pairs.
    pub mirrors: u32,
    /// The excluded intervals.
    pub excluded: u32,
    /// The layer rules.
    pub layer_rules: u32,
    /// Whether the file set the pin geometry.
    pub geometry: bool,
    /// The I/O groups of pad ports.
    pub io_groups: u32,
    /// The pads at absolute positions.
    pub io_pads: u32,
    /// The supply pads.
    pub io_supplies: u32,
    /// Whether the file set the I/O rules (an `io` table).
    pub io: bool,
    /// Whether the slots of the edge intervals were counted (the design has a die and pin
    /// layer lists).
    pub slots_checked: bool,
}

/// The names among `names` that an instance of the top module `top` already has. The scan over
/// the instances is parallel and returns at most `names.len()` names.
fn existing_instances(d: &Design, top: ModuleId, names: &BTreeSet<&str>) -> BTreeSet<String> {
    use rayon::prelude::*;
    use sc_core::names::NameLookup as _;
    if names.is_empty() {
        return BTreeSet::new();
    }
    let t = &d.insts;
    (0..t.name.len())
        .into_par_iter()
        .filter(|&i| *t.alive.get(i) && *t.parent.get(i) == top)
        .map(|i| d.name(*t.name.get(i)))
        .filter(|n| names.contains(n))
        .map(str::to_owned)
        .collect::<BTreeSet<String>>()
}

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

struct PinRulesCmd;

impl Command<Ctx> for PinRulesCmd {
    type Params = PinRulesParams;
    type Output = PinRulesOut;

    /// Keeps the power intent: it stores pin rules only; no cell or net changes.
    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "floorplan.pin_rules",
            "Set the I/O pin rules from a rule file",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &["file"],
        )
        .with_keeps_power_intent()
        .with_description(
            "Reads a pin rule file and stores its rules in the design, replacing the rules stored before. The rules are groups of ports placed together on one edge (optionally in list order), edge intervals of ports or groups, mirrored pairs (opposite edges, the same position along the edge), excluded edge intervals and layer rules (a subset of the pin layer lists per port or group). An optional `geometry` table sets the pin layer lists, the boundary, the spacing in tracks and the corner keep-out under the parameter names of `floorplan.init`; without it the geometry `floorplan.init` stored stays. The format is on the pin rule file reference page.\n\n\
            Port names may use `*` (any run) and `?` (one character); each matches at least one port of the top module (`PIN0009`). A port is in at most one rule of each kind (`PIN0010`). Values out of range are `PIN0011`, an unknown group `PIN0012`, a layer outside the lists `PIN0013`, rules that contradict each other `PIN0014` (for example an interval inside the excluded intervals, or a pair in one group) and a layer rule without pin layer lists `PIN0015`. With a die, each edge interval must hold as many slots as it has ports (`PIN0016`). The rules are user input: the step decides no placement and changes no pin. `floorplan.pin_check` checks the pins against them. The I/O tables (`io`, `io_cells`, `io_supply_nets`, `io_group`, `io_pad`, `io_supply`) describe a ring of pad cells: the pad ports of each guide, the supply pads and the cells and nets that fill the roles. They are stored with the pin rules and checked against the top module and the library roles of its I/O cells (`PIN0044` to `PIN0064`). The library's supply domain is a hint: the tables decide which pad feeds which net, and a decided hint that disagrees is the warning `PIN0053`. A role that the library leaves ambiguous is named in `io_cells`; a name outside the candidates is `PIN0052`. The position grid is the site of the pads, else the narrowest filler (note `PIN0058`), else `slot_um`. A file replaces every stored rule, the I/O rules too; the list of instances that the I/O steps made (the supply pads of `floorplan.place_pads`) stays, and those instances are not taken names when they still have the cell the step gave them (`PIN0050` is for an instance the steps did not make). A failed check changes nothing.",
        )
        .with_examples(const { &[Example::flow(
            "Keep the data inputs together on the left edge",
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
"#,
                r#"
[[step]]
path = "rules"
command = "floorplan.pin_rules"
params = { file = "crates/sc-app/help/data/pins.toml" }
"#
            ),
        )]})
        .with_see_also(&["floorplan.place_pin", "floorplan.pin_check", "floorplan.init"])
        .with_diagnostics(&["FLP0009", "FLP0010", "FLP0155", "IO0002", "PIN0001", "PIN0005", "PIN0007", "PIN0008", "PIN0009", "PIN0010", "PIN0011", "PIN0012", "PIN0013", "PIN0014", "PIN0015", "PIN0016", "PIN0044", "PIN0045", "PIN0046", "PIN0047", "PIN0048", "PIN0049", "PIN0050", "PIN0051", "PIN0052", "PIN0053", "PIN0054", "PIN0055", "PIN0056", "PIN0057", "PIN0058", "PIN0059", "PIN0060", "PIN0061", "PIN0062", "PIN0063", "PIN0064", "PIN0065", "PIN0066", "PIN0067", "PIN0068"])
        .with_undoable(true)
        .with_facts(&[Fact::Library, Fact::Netlist], &[], &[])
    }

    fn run(&self, ctx: &mut Ctx, p: PinRulesParams) -> Result<PinRulesOut, Diagnostic> {
        let text = std::fs::read_to_string(&p.file).map_err(|e| {
            Diagnostic::new(sc_format::IO0002, format!("cannot read `{}`: {e}", p.file))
        })?;
        let file = sc_pins::file::parse(&text, &p.file)?;
        let snap = ctx.db.snapshot();
        let d = &snap.design;
        let (libs, top) = context(d)?;
        let (_, names) = top_ports(d, top);
        let stored = sc_pins::record_of(d).and_then(|r| r.geometry.clone());
        let built = sc_pins::file::build(&file, &names, libs.dbu_per_micron(), stored.as_ref())?;
        let supply_names: BTreeSet<&str> =
            file.io_supplies.iter().map(|s| s.name.as_str()).collect();
        // Instances that the I/O steps made (listed, with the recorded cell) are the pads of their
        // rows, not names taken.
        let stored_made = sc_pins::record_of(d).map_or(&[][..], |r| &r.made[..]);
        let ours = sc_floorplan::pads::made_names(d, libs, top, stored_made);
        let existing: BTreeSet<String> = existing_instances(d, top, &supply_names)
            .into_iter()
            .filter(|n| !ours.contains(n))
            .collect();
        let lib_refs: Vec<&sc_db::library::Library> =
            libs.libs.iter().map(|l| &*l.library).collect();
        let io = sc_pins::io::build(
            &file,
            &names,
            libs.dbu_per_micron(),
            &built.rules,
            &lib_refs,
            &existing,
        )?;
        if let Some(rules) = &io.rules {
            super::intent::pads(d, rules)?;
        }
        let geometry = built.geometry.clone().or(stored);
        let mut slots_checked = false;
        if let (Some(req), Some(_)) = (&geometry, d.die) {
            let geo = resolved(d, libs, req)?;
            let boundary = boundary_of(d, libs, geo.boundary)?;
            let bound = sc_pins::bind(&built.rules, &geo, boundary, &names)?;
            bound.check_region_slots(&geo.grid(boundary), &geo)?;
            slots_checked = true;
        }
        let r = &built.rules;
        let out = PinRulesOut {
            groups: count(r.groups.len()),
            regions: count(r.regions.len()),
            mirrors: count(r.mirrors.len()),
            excluded: count(r.excluded.len()),
            layer_rules: count(r.layers.len()),
            io_groups: count(io.rules.as_ref().map_or(0, |i| i.groups.len())),
            io_pads: count(io.rules.as_ref().map_or(0, |i| i.pads.len())),
            io_supplies: count(io.rules.as_ref().map_or(0, |i| i.supplies.len())),
            io: io.rules.is_some(),
            geometry: built.geometry.is_some(),
            slots_checked,
        };
        let record = PinRecord {
            geometry,
            rules: built.rules,
            io: io.rules,
            made: sc_pins::record_of(&snap.design)
                .map(|r| r.made.clone())
                .unwrap_or_default(),
            ring: sc_pins::record_of(&snap.design)
                .map(|r| r.ring.clone())
                .unwrap_or_default(),
        };
        drop(snap);
        let mut t = ctx.db.begin();
        if let Err(e) = t.set_extension(Arc::new(record)) {
            drop(t);
            return Err(Diagnostic::from(e));
        }
        let _ = t.commit("floorplan.pin_rules");
        for n in built.notes.into_iter().chain(io.notes) {
            ctx.env.emit(n);
        }
        Ok(out)
    }
}

// ------------------------------------------------------------------------------------------
// floorplan.place_pin

/// The parameters of `floorplan.place_pin`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlacePinParams {
    /// The port of the top module (`name[bit]` for a bit of a vector port).
    pub port: String,
    /// The routing layer of the pin.
    pub layer: String,
    /// The pin point in microns, on an edge of the pin boundary.
    pub at_um: [f64; 2],
    /// The pin shape in microns: the size along the edge and the depth into the boundary,
    /// centred on the point along the edge. A size below the area of the layer is `PIN0043`.
    /// Not given: the layer width along the edge and the depth that meets the area of the layer
    /// (note `PIN0020`).
    #[serde(default)]
    pub size_um: Option<[f64; 2]>,
}

/// The output of `floorplan.place_pin`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct PlacePinOut {
    /// The port.
    pub port: String,
    /// The edge: `bottom`, `right`, `top` or `left`.
    pub edge: String,
    /// The pin point in DBU.
    pub x: i32,
    /// The pin point in DBU.
    pub y: i32,
    /// The pins of the port it replaced.
    pub replaced: u32,
}

struct PlacePinCmd;

/// The size along the edge and the depth of the pin of `p`, and the note `PIN0020` when the
/// layer width `width` gives both.
fn pin_size(
    units: DbuPerMicron,
    p: &PlacePinParams,
    width: i32,
    tech: &sc_pins::PinTech<'_>,
    layer: LayerId,
) -> Result<((i32, i32), Option<Diagnostic>), Diagnostic> {
    let Some([s, d]) = p.size_um else {
        let depth = tech.min_depth(layer, width);
        let note = Diagnostic::new(
            codes::SHAPE_DEFAULT,
            format!(
                "size_um is not given: the pin of {} is {width} by {depth} DBU on {}: the layer width along the edge and the depth that meets its area",
                p.port, p.layer
            ),
        );
        return Ok(((width, depth), Some(note)));
    };
    let (along, depth) = (
        dbu(units, "size_um along", s)?,
        dbu(units, "size_um depth", d)?,
    );
    if along <= 0 || depth <= 0 {
        return Err(Diagnostic::new(
            codes::BAD_PLACE_VALUE,
            format!("size_um is [{s}, {d}]; each size must be above 0"),
        ));
    }
    if let Some(min) = tech.min_area(layer) {
        let area = i64::from(along) * i64::from(depth);
        if area < min {
            return Err(Diagnostic::new(
                codes::SIZE_BELOW_AREA,
                format!(
                    "size_um of {} is {along} by {depth} DBU, {area} DBU2, below the area of {min} DBU2 of {}; at {along} DBU along the edge the pin needs a depth of {} DBU",
                    p.port,
                    p.layer,
                    tech.min_depth(layer, along)
                ),
            ));
        }
    }
    Ok(((along, depth), None))
}

fn dbu(units: DbuPerMicron, what: &str, v: f64) -> Result<i32, Diagnostic> {
    units.to_dbu(v).map_err(|_| {
        Diagnostic::new(
            codes::BAD_PLACE_VALUE,
            format!(
                "{what} is {v} um; it must be a whole number of DBU ({} per micron) within the coordinate range",
                units.get()
            ),
        )
    })
}

impl Command<Ctx> for PlacePinCmd {
    type Params = PlacePinParams;
    type Output = PlacePinOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "floorplan.place_pin",
            "Place one I/O pin by hand, fixed",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_description(
            "Places the pin of one port of the top module at `at_um` on `layer`, with status `Fixed` and orientation `N`, so `floorplan.init` and the other pin steps keep it. The pins the port had are replaced. The point must lie on an edge of the pin boundary, not on a corner (`PIN0018`): the die, or the core when the stored pin geometry says `io_edge = \"core\"`. The shape is `size_um` (along the edge, centred on the point, and into the boundary), never lengthened: a size below the area of the layer is `PIN0043`. Without it the shape is the layer width along the edge and the depth that meets the area of the layer (note `PIN0020`).\n\n\
            A port the top module does not have is `PIN0009`, a layer that is not a routing layer `PIN0019`, a point or size that is not a whole number of DBU or a size not above 0 `PIN0035`, a design without a die (or rows for the core edge) `PIN0021`. The step does not check the pin against the tracks, the spacing or the rules; `floorplan.pin_check` does. A failed check changes nothing.",
        )
        .with_examples(const { &[Example::flow(
            "Fix the clock pin on the bottom edge",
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
"#,
                r#"
[[step]]
path = "clk"
command = "floorplan.place_pin"
params = { port = "clk", layer = "met2", at_um = [10.35, 0.0] }
"#
            ),
        )]})
        .with_see_also(&["floorplan.remove_pins", "floorplan.pin_check", "floorplan.pin_rules"])
        .with_diagnostics(&["FLP0009", "FLP0010", "PIN0009", "PIN0018", "PIN0019", "PIN0020", "PIN0021", "PIN0035", "PIN0043"])
        .with_undoable(true)
        .with_plain_strings(&["port", "layer"])
        .with_facts(
            &[Fact::Library, Fact::Netlist, Fact::Floorplan],
            &[],
            &[Fact::Parasitics, Fact::GlobalRouted],
        )
    }

    fn run(&self, ctx: &mut Ctx, p: PlacePinParams) -> Result<PlacePinOut, Diagnostic> {
        let snap = ctx.db.snapshot();
        let d = &snap.design;
        let (libs, top) = context(d)?;
        let (ids, names) = top_ports(d, top);
        let port = names
            .iter()
            .position(|n| *n == p.port)
            .map(|i| ids[i])
            .ok_or_else(|| {
                Diagnostic::new(
                    codes::UNKNOWN_PORT,
                    format!(
                        "floorplan.place_pin names port {}, which the top module does not have",
                        p.port
                    ),
                )
            })?;
        let layers = libs.layers();
        let (layer, lyr) = layers
            .iter()
            .enumerate()
            .find(|(_, l)| l.kind == LayerKind::Routing && l.name == p.layer)
            .map(|(i, l)| (LayerId::new(count(i)), l))
            .ok_or_else(|| {
                let routing: Vec<&str> = layers
                    .iter()
                    .filter(|l| l.kind == LayerKind::Routing)
                    .map(|l| l.name.as_str())
                    .collect();
                Diagnostic::new(
                    codes::PLACE_LAYER,
                    format!(
                        "floorplan.place_pin names layer {}, which is not a routing layer of the library set; routing layers: {}",
                        p.layer,
                        routing.join(", ")
                    ),
                )
            })?;
        let units = DbuPerMicron::new(libs.dbu_per_micron()).map_err(|_| {
            Diagnostic::new(codes::BAD_PLACE_VALUE, "the library has no DBU per micron")
        })?;
        let at = Point {
            x: dbu(units, "at_um x", p.at_um[0])?,
            y: dbu(units, "at_um y", p.at_um[1])?,
        };
        let which = sc_pins::record_of(d)
            .and_then(|r| r.geometry.as_ref())
            .and_then(|g| g.boundary)
            .unwrap_or(PinBoundary::Die);
        let boundary = boundary_of(d, libs, which)?;
        let edge = sc_pins::edge_of(boundary, at).ok_or_else(|| {
            Diagnostic::new(
                codes::OFF_BOUNDARY,
                format!(
                    "floorplan.place_pin puts {} at ({}, {}) DBU, which is not on an edge of the {} ({}, {}) to ({}, {}), or is on a corner",
                    p.port,
                    at.x,
                    at.y,
                    which.name(),
                    boundary.lo.x,
                    boundary.lo.y,
                    boundary.hi.x,
                    boundary.hi.y
                ),
            )
        })?;
        let ((size, depth), note) =
            pin_size(units, &p, lyr.width, &sc_pins::PinTech::of(libs), layer)?;
        let shape = sc_pins::pin_rect(edge, size, depth);
        let old = d.io_pins_of(port);
        drop(snap);
        let mut t = ctx.db.begin();
        let applied = (|| {
            for &pin in &old {
                t.delete_io_pin(pin)?;
            }
            let pin = t.add_io_pin(port)?;
            t.set_io_pin_shape(pin, Some(layer), shape)?;
            t.place_io_pin(pin, at, Orient::N, PlaceStatus::Fixed)?;
            Ok::<(), sc_db::DbError>(())
        })();
        if let Err(e) = applied {
            drop(t);
            return Err(Diagnostic::from(e));
        }
        let _ = t.commit("floorplan.place_pin");
        if let Some(n) = note {
            ctx.env.emit(n);
        }
        Ok(PlacePinOut {
            port: p.port,
            edge: sc_pins::ports::edge_name(edge).to_owned(),
            x: at.x,
            y: at.y,
            replaced: count(old.len()),
        })
    }
}

// ------------------------------------------------------------------------------------------
// floorplan.remove_pins

/// Which pins `floorplan.remove_pins` removes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum RemoveStatusParam {
    /// The pins that are not fixed (placed or unplaced); fixed pins stay.
    Placed,
    /// Every pin.
    All,
}

/// The parameters of `floorplan.remove_pins`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RemovePinsParams {
    /// `placed` (every pin that is not fixed) or `all`.
    pub status: RemoveStatusParam,
}

/// The output of `floorplan.remove_pins`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct RemovePinsOut {
    /// The pins removed.
    pub removed: u32,
    /// The pins kept.
    pub kept: u32,
}

struct RemovePinsCmd;

impl Command<Ctx> for RemovePinsCmd {
    type Params = RemovePinsParams;
    type Output = RemovePinsOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "floorplan.remove_pins",
            "Remove I/O pins",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_description(
            "Removes the I/O pins of the top ports: with `status = \"placed\"` every pin that is not fixed, so the pins placed by hand stay; with `status = \"all\"` every pin. The pin rules stay. A run that removes nothing changes nothing.",
        )
        .with_examples(const { &[Example::flow(
            "Remove the pins that are not fixed",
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
params = { utilisation = 0.5, aspect_ratio = 1.0, core_margin_um = 2.0, site = "unithd", io_layers_horizontal = ["met3"], io_layers_vertical = ["met2"] }

[[step]]
path = "remove"
command = "floorplan.remove_pins"
params = { status = "placed" }
"#,
        )]})
        .with_see_also(&["floorplan.place_pin", "floorplan.init"])
        .with_diagnostics(&[])
        .with_undoable(true)
        .with_facts(&[Fact::Netlist], &[], &[Fact::Parasitics, Fact::GlobalRouted])
    }

    fn run(&self, ctx: &mut Ctx, p: RemovePinsParams) -> Result<RemovePinsOut, Diagnostic> {
        let snap = ctx.db.snapshot();
        let t = &snap.design.io_pins;
        let live: Vec<u32> = (0..t.len()).filter(|&i| *t.alive.get(i)).collect();
        let gone: Vec<sc_core::id::IoPinId> = live
            .iter()
            .filter(|&&i| {
                p.status == RemoveStatusParam::All || *t.status.get(i) != PlaceStatus::Fixed
            })
            .map(|&i| sc_core::id::IoPinId::new(i))
            .collect();
        let kept = count(live.len() - gone.len());
        drop(snap);
        if !gone.is_empty() {
            let mut t = ctx.db.begin();
            let applied = (|| {
                for &pin in &gone {
                    t.delete_io_pin(pin)?;
                }
                Ok::<(), sc_db::DbError>(())
            })();
            if let Err(e) = applied {
                drop(t);
                return Err(Diagnostic::from(e));
            }
            let _ = t.commit("floorplan.remove_pins");
        }
        Ok(RemovePinsOut {
            removed: count(gone.len()),
            kept,
        })
    }
}

// ------------------------------------------------------------------------------------------
// floorplan.pin_check

/// What `floorplan.pin_check` does with violations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum PinRequireParam {
    /// One error per kind of violation.
    Clean,
    /// One note with the counts; the step succeeds.
    Report,
}

/// The parameters of `floorplan.pin_check`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PinCheckParams {
    /// `clean` (each kind of violation is an error) or `report` (one note with the counts).
    pub require: PinRequireParam,
}

/// The count of one kind of violation.
#[derive(Debug, Serialize, JsonSchema)]
pub struct PinViolations {
    /// The code of the kind.
    pub code: String,
    /// The count.
    pub count: u64,
}

/// The output of `floorplan.pin_check`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct PinCheckOut {
    /// The ports of the top module.
    pub ports: u64,
    /// The placed and fixed pins.
    pub pins: u64,
    /// The I/O cells checked (pads, corners and fillers); not given without I/O rules.
    #[serde(skip_serializing_if = "is_zero")]
    pub io_cells: u64,
    /// The kinds with violations: the pin kinds in code order, then the I/O kinds.
    pub violations: Vec<PinViolations>,
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "the signature serde asks for"
)]
fn is_zero(n: &u64) -> bool {
    *n == 0
}

struct PinCheckCmd;

impl Command<Ctx> for PinCheckCmd {
    type Params = PinCheckParams;
    type Output = PinCheckOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "floorplan.pin_check",
            "Check the I/O pins against the pin geometry and rules",
            CommandKind::Query,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_description(
            "Checks the placed and fixed I/O pins of the top ports against the stored pin geometry and the port rules. Each kind of violation has its own code: a port without a pin (`PIN0022`), a pin off the edges or on a corner (`PIN0023`), a layer that is not in the list of its edge (`PIN0024`), a pin off the tracks of its layer (`PIN0025`), two pins of one layer closer than the spacing (`PIN0026`), a pin in a corner keep-out (`PIN0027`), outside its edge interval (`PIN0028`), in an excluded interval (`PIN0029`), a group not together (`PIN0030`) or out of order (`PIN0031`), a mirrored pair not mirrored (`PIN0032`) and a pin off its layer rule (`PIN0033`). Each message gives the count and the first findings with their ports, points, layers and limits.\n\n\
            `require` is `clean` or `report`. With `clean`, each kind with findings is one error. With `report`, one note `PIN0034` gives the counts and the step succeeds. A design without stored pin geometry is `PIN0015`, without a die `PIN0021`. It changes nothing.\n\n\
            With I/O rules stored (`floorplan.pin_rules`) it also checks the I/O ring, one code per kind: a rule without a pad (`FLP0080`), a pad port without a rule (`FLP0081`), a pad that is not placed (`FLP0098`), a supply pad that is not made (`FLP0122`), a pad off the strip of its guide (`FLP0099`) or the position grid (`FLP0123`), a filler on no guide (`FLP0124`), a corner on no corner square (`FLP0125`), overlapping cells (`FLP0105`), a gap on a filled guide (`FLP0110`), cells of a run that touch and do not abut (`FLP0111`), a rail segment on another net than `io_ring_nets` gives (`FLP0112`), stored ring nets that are not the ring of the cells and rules now (`FLP0129`), a rail segment without the supply pad of a net it needs (`FLP0113`), a group out of order or outside its interval (`FLP0114`), a pad terminal not on its pad (`FLP0115`), a signal pad with no port (`FLP0116`) and, as a note, a port without a pad on a chip with pads (`FLP0117`). With `report` the note `FLP0120` gives the counts. A pad port has its terminal on its pad and is not counted as missing a pin; a chip with pads and no pin geometry gets the ring checks alone, and `io_cells` in the output counts the I/O cells checked.",
        )
        .with_examples(const { &[Example::flow(
            "Check the pins of a floorplan",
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
params = { utilisation = 0.5, aspect_ratio = 1.0, core_margin_um = 2.0, site = "unithd", io_layers_horizontal = ["met3"], io_layers_vertical = ["met2"] }

[[step]]
path = "check"
command = "floorplan.pin_check"
params = { require = "report" }
"#,
        )]})
        .with_see_also(&["floorplan.pin_rules", "floorplan.place_pin", "floorplan.finish_io", "floorplan.write_pin_rules"])
        .with_diagnostics(&["FLP0009", "FLP0010", "PIN0007", "PIN0009", "PIN0013", "PIN0015", "PIN0021", "PIN0022", "PIN0023", "PIN0024", "PIN0025", "PIN0026", "PIN0027", "PIN0028", "PIN0029", "PIN0030", "PIN0031", "PIN0032", "PIN0033", "PIN0034", "PIN0050", "FLP0080", "FLP0081", "FLP0098", "FLP0099", "FLP0105", "FLP0110", "FLP0111", "FLP0112", "FLP0113", "FLP0114", "FLP0115", "FLP0116", "FLP0117", "FLP0120", "FLP0122", "FLP0123", "FLP0124", "FLP0125", "FLP0129", "PIN0068"])
        .with_facts(&[Fact::Library, Fact::Netlist, Fact::Floorplan], &[], &[])
    }

    fn run(&self, ctx: &mut Ctx, p: PinCheckParams) -> Result<PinCheckOut, Diagnostic> {
        let snap = ctx.db.snapshot();
        let d = &snap.design;
        let (libs, top) = context(d)?;
        // The ring first: a chip with pads and no pin geometry still has its I/O checks.
        let io_report = sc_floorplan::io_check::check(d, libs, top)?;
        let report = match stored_geometry(d) {
            Ok(req) => {
                let geo = resolved(d, libs, &req)?;
                let boundary = boundary_of(d, libs, geo.boundary)?;
                let (ids, names) = top_ports(d, top);
                let rules = sc_pins::record_of(d)
                    .map(|r| r.rules.clone())
                    .unwrap_or_default();
                let bound = sc_pins::bind(&rules, &geo, boundary, &names)?;
                // A pad port has its terminal on its pad: it has no pin on the boundary.
                let mut pad = vec![false; ids.len()];
                let index: std::collections::HashMap<PortId, usize> =
                    ids.iter().enumerate().map(|(i, &q)| (q, i)).collect();
                for q in sc_floorplan::pads::pad_ports(d, libs, top)? {
                    if let Some(&i) = index.get(&q.port) {
                        pad[i] = true;
                    }
                }
                let mut pins = placed_pins(d, &ids);
                pins.retain(|q| !pad[q.port]);
                Some(sc_pins::check_except(&bound, &geo, &names, &pins, &pad))
            }
            Err(e) if io_report.is_none() => return Err(e),
            Err(_) => None,
        };
        match p.require {
            PinRequireParam::Clean => {
                for e in report.iter().flat_map(sc_pins::Report::errors) {
                    ctx.env.emit(e);
                }
                for e in io_report
                    .iter()
                    .flat_map(sc_floorplan::io_check::IoReport::diagnostics)
                {
                    ctx.env.emit(e);
                }
            }
            PinRequireParam::Report => {
                if let Some(n) = report.as_ref().and_then(sc_pins::Report::summary) {
                    ctx.env.emit(n);
                }
                if let Some(n) = io_report
                    .as_ref()
                    .and_then(sc_floorplan::io_check::IoReport::summary)
                {
                    ctx.env.emit(n);
                }
            }
        }
        let violation = |code: &sc_api::diag::Code, count: u64| PinViolations {
            code: code.as_str().to_owned(),
            count,
        };
        let mut violations: Vec<PinViolations> = report
            .iter()
            .flat_map(|r| r.kinds.iter())
            .filter(|k| k.count > 0)
            .map(|k| violation(&k.code, k.count))
            .collect();
        violations.extend(
            io_report
                .iter()
                .flat_map(|r| r.kinds.iter())
                .filter(|k| k.count > 0)
                .map(|k| violation(&k.code, k.count)),
        );
        Ok(PinCheckOut {
            ports: report.as_ref().map_or(0, |r| r.ports),
            pins: report.as_ref().map_or(0, |r| r.pins),
            io_cells: io_report.as_ref().map_or(0, |r| r.cells),
            violations,
        })
    }
}

#[cfg(test)]
mod tests;
