//! `route.pin_access`: access points of every pin, reported and written for the detailed router.

#![allow(
    clippy::many_single_char_names,
    clippy::too_many_lines,
    reason = "one pass per table of the design, named by its table and row"
)]

use std::collections::BTreeMap;
use std::fmt::Write as _;

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_api::knob::Knobs as _;
use sc_core::geom::{Point, Rect, turn_rect};
use sc_core::id::{InstId, LayerId, LibCellId};
use sc_db::library::{
    Direction, LayerKind, Master, MasterClass, PinUse, ViaRule, enclosure_choices,
};
use sc_db::tracks::{Tracks, tracks_of};
use sc_db::{Design, LibSet, MasterRef, PlaceStatus, TrackDir};
use sc_drc::Tech;
use sc_format::IO0002;
use sc_grid::codes::NOT_A_ROUTING_LAYER;
use sc_grid::layers::{fixed_wiring, routing_layers};
use sc_kernel::{Ctx, try_map};
use sc_route::RoutePinAccessKnobs;
use sc_route::access::{
    AccessCell, AccessInput, AccessInst, AccessLayer, AccessOptions, AccessPin, AccessResult,
    AccessVia, DrcRules, LayerClass, NO_VIA, Piece, PinPort, Selection, analyse,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::place::maps::die;

/// The rows per task when reading the instance and pin tables.
const INST_GRAIN: u32 = 1 << 14;

pub(super) fn add(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>) {
    reg.add_knobs(RoutePinAccessKnobs::defs());
    reg.add(Box::new(RoutePinAccessCmd));
}

/// The parameters of `route.pin_access`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RoutePinAccessParams {
    /// The lowest routing layer that carries wires, by its library name.
    pub min_layer: String,
    /// The highest routing layer that carries wires, by its library name.
    pub max_layer: String,
    /// A tab-separated file with one line per instance pin: instance, master, pin, whether it
    /// has a net, the chosen point (x, y in DBU, layer, via, its two coordinate types) or the
    /// reason it has none. Nothing is written without it.
    #[serde(default)]
    pub report_out: Option<String>,
    /// The access data for the detailed router: a format byte, then the data in the canonical
    /// postcard encoding. Nothing is written without it.
    #[serde(default)]
    pub access_out: Option<String>,
}

/// The output of `route.pin_access`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct RoutePinAccessOut {
    /// The placed cells, I/O pins included.
    pub instances: u64,
    /// The unique instances: same cell, orientation, offsets to the tracks and spanning shapes.
    pub unique_instances: u64,
    /// The access points of the unique instances.
    pub access_points: u64,
    /// The access patterns of the unique instances.
    pub patterns: u64,
    /// The conflicting pairs of points inside the unique instances.
    pub conflict_pairs: u64,
    /// The clusters of neighbours.
    pub clusters: u64,
    /// The signal pins of the placed cells and I/O pins.
    pub pins: u64,
    /// Those of them with a net.
    pub pins_with_net: u64,
    /// The pins with no access.
    pub pins_without_access: u64,
    /// Those of them with a net.
    pub connected_without_access: u64,
    /// The pairs of chosen points that conflict.
    pub conflicts: u64,
    /// The chosen points blocked by a fixed shape.
    pub blocked: u64,
    /// The sum of the costs of the chosen points (the costs of their coordinate types).
    pub cost: u64,
    /// The components a SAT solver ran on.
    pub sat_components: u64,
    /// The SAT calls.
    pub sat_calls: u64,
}

/// The input and how to name what is in it.
pub(crate) struct Built {
    pub input: AccessInput,
    /// Per placed cell the instance, or `None` for an I/O pin.
    pub inst_of: Vec<Option<InstId>>,
    /// Per I/O pin entry its port name.
    pub io_names: BTreeMap<u32, String>,
    /// Per I/O pin entry its port row.
    pub io_port: BTreeMap<u32, u32>,
    /// The rule checks.
    pub rules: DrcRules,
    /// Notes from reading the layers.
    pub notes: Vec<Diagnostic>,
}

fn layer_class(kind: LayerKind) -> LayerClass {
    match kind {
        LayerKind::Routing => LayerClass::Routing,
        LayerKind::Cut => LayerClass::Cut,
        _ => LayerClass::Other,
    }
}

fn index(l: LayerId) -> Option<u16> {
    u16::try_from(l.index()).ok()
}

fn pieces(shapes: &[sc_db::library::Shape]) -> Vec<Piece> {
    shapes
        .iter()
        .filter_map(|s| {
            Some(Piece {
                layer: index(s.layer)?,
                rect: s.rect,
            })
        })
        .collect()
}

/// The pins of the cell of master `m`: one per pin of the master, in its order, with the first
/// port of a signal pin that must be joined; then the other ports of those pins.
fn access_pins(m: &Master) -> Vec<AccessPin> {
    let mut out = Vec::with_capacity(m.pins.len());
    let mut more = Vec::new();
    for (i, p) in m.pins.iter().enumerate() {
        let signal = !matches!(p.use_, PinUse::Power | PinUse::Ground);
        let count = p.must_join_ports.len();
        let pin = |shapes: &[sc_db::library::Shape], index: usize| AccessPin {
            name: p.name.clone(),
            signal,
            via_only: signal && p.via_in_pin_only,
            pieces: pieces(shapes),
            port: (signal && count > 1).then(|| PinPort {
                of: u16::try_from(i).unwrap_or(u16::MAX),
                index: u16::try_from(index).unwrap_or(u16::MAX),
                count: u16::try_from(count).unwrap_or(u16::MAX),
            }),
        };
        if signal && count > 1 {
            let mut ports = p.ports().enumerate();
            out.extend(ports.next().map(|(k, s)| pin(s, k)));
            more.extend(ports.map(|(k, s)| pin(s, k)));
        } else {
            out.push(pin(&p.shapes, 0));
        }
    }
    out.extend(more);
    out
}

/// The vias of a generate rule: the choice of [`enclosure_choices`] and the suffix of the name.
/// This is the order of the vias of the technology: both pairs as written, both turned, then one
/// of the two turned.
const GENERATED: [(usize, &str); 4] = [(0, "_gen"), (3, "_gen_r"), (1, "_gen_t"), (2, "_gen_b")];

/// A via made from a `VIARULE GENERATE` rule: the cut of the rule and the enclosures of the
/// metals, as the choice `choice` of [`enclosure_choices`].
fn generated(rule: &ViaRule, (choice, suffix): (usize, &str)) -> Option<AccessVia> {
    if !rule.generate {
        return None;
    }
    let cut = rule.layers.iter().find(|l| l.rect.is_some())?;
    let cut_rect = cut.rect?;
    let mut metals: Vec<_> = rule
        .layers
        .iter()
        .filter(|l| l.enclosure.is_some())
        .collect();
    metals.sort_by_key(|l| l.layer.index());
    let [bottom, top] = metals.as_slice() else {
        return None;
    };
    let (enc_bottom, enc_top) = enclosure_choices(bottom.enclosure?, top.enclosure?)[choice];
    let grown = |l: &sc_db::library::ViaRuleLayer, e: Point| {
        Some(Piece {
            layer: index(l.layer)?,
            rect: Rect {
                lo: Point {
                    x: cut_rect.lo.x - e.x,
                    y: cut_rect.lo.y - e.y,
                },
                hi: Point {
                    x: cut_rect.hi.x + e.x,
                    y: cut_rect.hi.y + e.y,
                },
            },
        })
    };
    Some(AccessVia {
        name: format!("{}{suffix}", rule.name),
        default: false,
        generated: true,
        bottom: index(bottom.layer)?,
        cut: index(cut.layer)?,
        top: index(top.layer)?,
        pieces: vec![
            grown(bottom, enc_bottom)?,
            Piece {
                layer: index(cut.layer)?,
                rect: cut_rect,
            },
            grown(top, enc_top)?,
        ],
    })
}

/// The vias of the technology: those the library lists, then those its generate rules make,
/// without repeats of one geometry.
fn access_vias(libs: &LibSet) -> Vec<AccessVia> {
    let mut out: Vec<AccessVia> = Vec::new();
    for v in libs.vias() {
        let (Some(bottom), Some(cut), Some(top)) = (index(v.bottom), index(v.cut), index(v.top))
        else {
            continue;
        };
        let pieces = pieces(&v.shapes);
        if !pieces.is_empty() {
            out.push(AccessVia {
                name: v.name.clone(),
                default: v.default,
                generated: false,
                bottom,
                cut,
                top,
                pieces,
            });
        }
    }
    let same = |a: &AccessVia, b: &AccessVia| {
        let sorted = |v: &AccessVia| {
            let mut p = v.pieces.clone();
            p.sort_unstable();
            p
        };
        a.bottom == b.bottom && a.top == b.top && sorted(a) == sorted(b)
    };
    for r in libs.via_rules() {
        for which in GENERATED {
            if let Some(v) = generated(r, which)
                && !out.iter().any(|o| same(o, &v))
            {
                out.push(v);
            }
        }
    }
    out
}

/// Fills the input of the analysis from the design.
pub(crate) fn build(
    d: &Design,
    libs: &LibSet,
    min_layer: &str,
    max_layer: &str,
) -> Result<Built, Diagnostic> {
    let area = die(d)?;
    let (range, mut notes) = routing_layers(d, libs, area, min_layer, max_layer)?;
    let (Some(first), Some(last)) = (range.first(), range.last()) else {
        return Err(Diagnostic::new(
            NOT_A_ROUTING_LAYER,
            format!("no routing layer from `{min_layer}` to `{max_layer}`"),
        ));
    };
    let (min, max) = (index(first.id), index(last.id));
    let (Some(min), Some(max)) = (min, max) else {
        return Err(Diagnostic::new(
            NOT_A_ROUTING_LAYER,
            format!("the layer `{max_layer}` is beyond the 16-bit range of pin access"),
        ));
    };
    let mut layers = Vec::with_capacity(libs.layers().len());
    for (i, l) in libs.layers().iter().enumerate() {
        let id = LayerId::new(u32::try_from(i).unwrap_or(u32::MAX));
        let tracks = |dir: TrackDir| {
            if l.kind != LayerKind::Routing {
                return Vec::new();
            }
            match tracks_of(d, id, l, dir, area) {
                Tracks::Design(v) | Tracks::Default(v) => v,
                Tracks::NoDefault(_) => Vec::new(),
            }
        };
        layers.push(AccessLayer {
            name: l.name.clone(),
            class: layer_class(l.kind),
            horizontal: l.direction.map(|x| matches!(x, Direction::Horizontal)),
            width: l.width,
            min_width: l.width,
            x_tracks: tracks(TrackDir::X),
            y_tracks: tracks(TrackDir::Y),
            on_grid: libs
                .layer_rules()
                .get(i)
                .is_some_and(|x| x.right_way_on_grid_only.is_some()),
        });
    }
    let vias = access_vias(libs);
    // One cell per library master, so an instance reads its cell by the master index.
    let mut cells: Vec<AccessCell> = (0..libs.cell_count())
        .map(|c| {
            let m = libs.master(LibCellId::new(c));
            AccessCell {
                name: m.name.clone(),
                size: m.size,
                pins: access_pins(m),
                obstructions: pieces(&m.obstructions),
                block: matches!(
                    m.class,
                    MasterClass::Block | MasterClass::Pad | MasterClass::Ring
                ),
            }
        })
        .collect();
    let t = &d.insts;
    let rows: Vec<(u32, u32)> = (0..t.len())
        .step_by(INST_GRAIN as usize)
        .map(|s| (s, s.saturating_add(INST_GRAIN).min(t.len())))
        .collect();
    let parts = try_map(&rows, |_, &(s, e)| {
        let mut v = Vec::new();
        for r in s..e {
            if !*t.alive.get(r) || *t.status.get(r) == PlaceStatus::Unplaced {
                continue;
            }
            let MasterRef::LibCell(c) = *t.master.get(r) else {
                continue;
            };
            v.push((
                InstId::new(r),
                AccessInst {
                    cell: c.raw(),
                    at: Point {
                        x: *t.x.get(r),
                        y: *t.y.get(r),
                    },
                    orient: *t.orient.get(r),
                    in_row: true,
                },
            ));
        }
        Ok(v)
    })?;
    let total: usize = parts.iter().map(Vec::len).sum();
    let mut insts = Vec::with_capacity(total);
    let mut inst_of = Vec::with_capacity(total);
    for (id, inst) in parts.into_iter().flatten() {
        insts.push(inst);
        inst_of.push(Some(id));
    }
    // I/O pins: a cell per shape size and layer, with its one pin.
    let mut io_cell: BTreeMap<(u16, i64, i64), u32> = BTreeMap::new();
    let mut io_names = BTreeMap::new();
    let mut io_port = BTreeMap::new();
    let io = &d.io_pins;
    for r in 0..io.len() {
        if !*io.alive.get(r) || *io.status.get(r) == PlaceStatus::Unplaced {
            continue;
        }
        let id = sc_core::id::IoPinId::new(r);
        let Some(layer) = io.layer_of(id).and_then(index) else {
            continue;
        };
        let Some(shape) = turn_rect(*io.shape.get(r), *io.orient.get(r), *io.at.get(r)) else {
            continue;
        };
        let size = Point {
            x: shape.hi.x - shape.lo.x,
            y: shape.hi.y - shape.lo.y,
        };
        let key = (layer, shape.width(), shape.height());
        let cell = *io_cell.entry(key).or_insert_with(|| {
            cells.push(AccessCell {
                name: format!("I/O pin on {}", layers[usize::from(layer)].name),
                size,
                pins: vec![AccessPin {
                    name: "PIN".to_owned(),
                    signal: true,
                    pieces: vec![Piece {
                        layer,
                        rect: Rect {
                            lo: Point { x: 0, y: 0 },
                            hi: size,
                        },
                    }],
                    port: None,
                    via_only: false,
                }],
                obstructions: Vec::new(),
                block: true,
            });
            u32::try_from(cells.len() - 1).unwrap_or(u32::MAX)
        });
        let k = u32::try_from(insts.len()).unwrap_or(u32::MAX);
        let port = *io.port.get(r);
        io_port.insert(k, port.raw());
        io_names.insert(
            k,
            d.names.get(d.ports.name.get(port.raw()).raw()).to_string(),
        );
        insts.push(AccessInst {
            cell,
            at: shape.lo,
            orient: sc_core::geom::Orient::N,
            in_row: false,
        });
        inst_of.push(None);
    }
    let ids: Vec<LayerId> = (0..layers.len())
        .map(|i| LayerId::new(u32::try_from(i).unwrap_or(u32::MAX)))
        .collect();
    let (fixed, fixed_notes) = fixed_wiring(d, libs, &ids)?;
    notes.extend(fixed_notes);
    let grid = libs.manufacturing_grid().max(1);
    let (tech, tech_notes) = Tech::ignoring_masks(
        libs.layers(),
        libs.layer_rules(),
        libs.dbu_per_micron(),
        libs.manufacturing_grid(),
    );
    notes.extend(tech_notes);
    for (i, l) in layers.iter_mut().enumerate() {
        l.min_width = tech.min_width(i).unwrap_or(l.width);
    }
    let rules = DrcRules::new(tech);
    Ok(Built {
        input: AccessInput {
            layers,
            vias,
            cells,
            insts,
            fixed,
            min_layer: min,
            max_layer: max,
            grid,
        },
        inst_of,
        io_names,
        io_port,
        rules,
        notes,
    })
}

/// True when the pin of the master of `inst` has a net.
pub(super) fn has_net(d: &Design, libs: &LibSet, inst: InstId, pin: u16) -> bool {
    let MasterRef::LibCell(c) = *d.insts.master.get(inst.raw()) else {
        return false;
    };
    let Some(mp) = libs.master(c).pins.get(usize::from(pin)) else {
        return false;
    };
    d.pins_of(inst).into_iter().any(|p| {
        d.pins.net.get(p.raw()).is_some()
            && d.names.get(d.pins.port.get(p.raw()).raw()).as_ref() == mp.name.as_str()
    })
}

pub(super) fn inst_name(d: &Design, b: &Built, k: u32) -> String {
    match b.inst_of.get(k as usize).copied().flatten() {
        Some(id) => d.inst_name(id).to_string(),
        None => b.io_names.get(&k).cloned().unwrap_or_default(),
    }
}

/// The text of the report: one line per signal pin of every placed cell.
fn report_text(d: &Design, libs: &LibSet, b: &Built, r: &AccessResult) -> String {
    let mut out = String::from("instance\tmaster\tpin\tnet\tx\ty\tlayer\tvia\tt0\tt1\treason\n");
    let mut why: BTreeMap<(u32, u16), String> = BTreeMap::new();
    for a in &r.no_access {
        why.insert((a.inst, a.pin), format!("{:?}", a.reason));
    }
    for (k, inst) in b.input.insts.iter().enumerate() {
        let k32 = u32::try_from(k).unwrap_or(u32::MAX);
        let cell = &b.input.cells[inst.cell as usize];
        let name = inst_name(d, b, k32);
        let id = b.inst_of[k];
        for (pin, p) in cell.pins.iter().enumerate() {
            if !p.signal {
                continue;
            }
            let pin16 = u16::try_from(pin).unwrap_or(u16::MAX);
            let net = id.is_none_or(|id| has_net(d, libs, id, cell.master_pin(pin16)));
            let _ = write!(
                out,
                "{name}\t{}\t{}\t{}",
                cell.name,
                p.label(),
                u8::from(net)
            );
            if let Some(w) = why.get(&(k32, pin16)) {
                let _ = writeln!(out, "\t\t\t\t\t\t\t{w}");
            } else if let Some(c) = r.data.chosen(k32, pin16) {
                let via = if c.point.via == NO_VIA {
                    "planar"
                } else {
                    r.data.via_names[usize::from(c.point.via)].as_str()
                };
                let _ = writeln!(
                    out,
                    "\t{}\t{}\t{}\t{via}\t{}\t{}\t",
                    c.x,
                    c.y,
                    b.input.layers[usize::from(c.point.layer)].name,
                    c.point.t0,
                    c.point.t1
                );
            } else {
                let _ = writeln!(out, "\t\t\t\t\t\t\t");
            }
        }
    }
    out
}

struct RoutePinAccessCmd;

impl Command<Ctx> for RoutePinAccessCmd {
    type Params = RoutePinAccessParams;
    type Output = RoutePinAccessOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "route.pin_access",
            "Pin access analysis: access points of every pin, chosen so that neighbours do not conflict",
            CommandKind::Query,
            Stability::Experimental,
            &["route.pin_access"],
            &[],
        )
        .with_outputs(&["report_out", "access_out"])
        .with_phases(&[
            "unique", "group", "points", "clusters", "pairs", "pair keys", "tables", "select",
            "result",
        ])
        .with_plain_strings(&["min_layer", "max_layer"])
        .with_description(
            "Finds where the detailed router can end on every signal pin of the placed cells and of the I/O pins, and reads no routing. Instances with the same master, orientation, offsets to the tracks the analysis reads and fixed shapes spanning their window share one analysis (a unique instance). Per pin it tries coordinates in the published order: on-track, half-track, shape centre and enclosure boundary across the preferred direction, on-track, half-track and shape centre along it; a point is valid when a via to a layer of the routing range has an exit (the via and a wire three widths long leaving its pad in at least one of four directions break no rule against the shapes of the cell), or a planar stub on such a layer breaks no rule. It stops once the pin has `route.pin_access.points` points at the end of a coordinate class.\n\n\
            Then it finds the conflicts between points of different pins of a cell and between points of neighbouring cells of a row, once per pair of unique instances and distance, and chooses one point per pin for each instance: by incremental SAT over the points of each pin (`route.pin_access.selection` `sat`), or by the program over `route.pin_access.patterns` access patterns of each cell along the cluster (`dp`). A fixed shape that ends near an instance (a via of a power stack) is checked per instance.\n\n\
            A pin with a net and no access is the error `RTE0012`, one without a net the note `RTE0013`; both name the instance, the pin and the reason. A signal pin with `LEF58_MUSTJOINALLPORTS` and several ports is analysed port by port, as one pin each: its ports get their own points, the chosen points of two ports do not conflict, and the counts of pins count each port. A port of such a pin with a net and no access is the warning `RTE0089`. A component of the conflict graph with no choice free of conflicts takes the choice of fewest conflicts. A conflict left is the warning `RTE0014` and a chosen point blocked by a fixed shape the warning `RTE0016`. The rule checks are those of `route.check` (`sc-drc`) without minimum area and minimum enclosed area, which the detailed router meets, and the manufacturing grid, which the points meet when they are made; the rules of the technology it does not check are the note `DRC0101`. The metrics, each under `route.pin_access.`, are `unique_instances`, `access_points`, `patterns`, `conflict_pairs`, `clusters`, `pair_keys`, `pins`, `pins_with_net`, `pins_without_access`, `connected_without_access`, `conflicts`, `blocked`, `cost` and `sat_calls`.",
        )
        .with_examples(const { &[
            Example::script(
                "Pin access of a placed DEF with routing on met1 to met5",
                r"lib.load -corner tt -sclib out/help/hd.sclib -label load
io.read_placed_def -def crates/sc-io/testdata/def/sky130_flat.def -label place
route.pin_access -min_layer met1 -max_layer met5 -label access
",
            ),
        ]})
        .with_see_also(&["route.global", "io.read_placed_def"])
        .with_diagnostics(&[
            "GRD0001", "GRD0002", "GRD0014", "GRD0017", "RTE0012", "RTE0013", "RTE0014",
            "RTE0015", "RTE0016", "RTE0017", "RTE0018", "RTE0089", "DRC0101", "PLC0001", "IO0002",
        ])
        .with_summary(&[
            "route.pin_access.pins_without_access",
            "route.pin_access.conflicts",
        ])
        .with_facts(
            &[Fact::Library, Fact::Netlist, Fact::Floorplan, Fact::Placed],
            &[],
            &[],
        )
    }

    fn run(&self, ctx: &mut Ctx, p: RoutePinAccessParams) -> Result<RoutePinAccessOut, Diagnostic> {
        let k = RoutePinAccessKnobs::from_values(&ctx.env.knobs)?;
        let snap = ctx.db.snapshot();
        let d = &snap.design;
        let Some(libs) = d.libs.clone() else {
            return Err(Diagnostic::new(
                NOT_A_ROUTING_LAYER,
                format!(
                    "no library is loaded, so `{}` is not a routing layer",
                    p.min_layer
                ),
            ));
        };
        let built = build(d, &libs, &p.min_layer, &p.max_layer)?;
        let options = AccessOptions {
            points: usize::try_from(k.points).unwrap_or(3),
            candidates: usize::try_from(k.candidates).unwrap_or(3),
            patterns: usize::try_from(k.patterns).unwrap_or(3),
            alpha: k.alpha,
            selection: if k.selection == "dp" {
                Selection::Dp
            } else {
                Selection::Sat
            },
        };
        let r = analyse(
            &built.input,
            &built.rules,
            &options,
            &ctx.env.job,
            &ctx.env.live,
        )?;
        for n in &built.notes {
            ctx.env.emit(n.clone());
        }
        let name = |i: u32| inst_name(d, &built, i);
        let connected = |i: u32, pin: u16| {
            built
                .inst_of
                .get(i as usize)
                .copied()
                .flatten()
                .is_none_or(|id| {
                    let cell = &built.input.cells[built.input.insts[i as usize].cell as usize];
                    has_net(d, &libs, id, cell.master_pin(pin))
                })
        };
        for x in r.diagnostics(&built.input, &name, &connected) {
            ctx.env.emit(x);
        }
        if let Some(out) = &p.report_out {
            std::fs::write(out, report_text(d, &libs, &built, &r))
                .map_err(|e| Diagnostic::new(IO0002, format!("cannot write {out}: {e}")))?;
        }
        if let Some(out) = &p.access_out {
            std::fs::write(out, r.data.encode()?)
                .map_err(|e| Diagnostic::new(IO0002, format!("cannot write {out}: {e}")))?;
        }
        let ranges: Vec<(u32, u32)> = (0..d.pins.len())
            .step_by(INST_GRAIN as usize)
            .map(|s| (s, s.saturating_add(INST_GRAIN).min(d.pins.len())))
            .collect();
        let pins_with_net: u64 = try_map(&ranges, |_, &(s, e)| {
            let mut n = 0u64;
            for q in s..e {
                if !*d.pins.alive.get(q) || d.pins.net.get(q).is_none() {
                    continue;
                }
                let i = *d.pins.inst.get(q);
                let MasterRef::LibCell(c) = *d.insts.master.get(i.raw()) else {
                    continue;
                };
                let name = d.names.get(d.pins.port.get(q).raw());
                n += u64::from(libs.master(c).pins.iter().any(|mp| {
                    !matches!(mp.use_, PinUse::Power | PinUse::Ground)
                        && mp.name.as_str() == name.as_ref()
                }));
            }
            Ok(n)
        })?
        .into_iter()
        .sum();
        let connected_without_access = r
            .no_access
            .iter()
            .filter(|a| connected(a.inst, a.pin))
            .count() as u64;
        let s = r.stats;
        #[allow(clippy::cast_precision_loss, reason = "counts")]
        {
            let ev = &mut ctx.env.events;
            for (n, v) in [
                ("route.pin_access.unique_instances", s.uniques),
                ("route.pin_access.access_points", s.points),
                ("route.pin_access.pins", s.pins),
                ("route.pin_access.pins_without_access", s.no_access),
                ("route.pin_access.conflicts", s.conflicts),
                ("route.pin_access.blocked", s.blocked),
                ("route.pin_access.cost", s.cost),
                ("route.pin_access.sat_calls", s.sat_calls),
                ("route.pin_access.patterns", s.patterns),
                ("route.pin_access.conflict_pairs", s.conflict_pairs),
                ("route.pin_access.clusters", s.clusters),
                ("route.pin_access.pair_keys", s.pair_keys),
                ("route.pin_access.pins_with_net", pins_with_net),
                (
                    "route.pin_access.connected_without_access",
                    connected_without_access,
                ),
            ] {
                ev.metric(None, n, v as f64);
            }
        }
        Ok(RoutePinAccessOut {
            instances: s.insts,
            unique_instances: s.uniques,
            access_points: s.points,
            patterns: s.patterns,
            conflict_pairs: s.conflict_pairs,
            clusters: s.clusters,
            pins: s.pins,
            pins_with_net,
            pins_without_access: s.no_access,
            connected_without_access,
            conflicts: s.conflicts,
            blocked: s.blocked,
            cost: s.cost,
            sat_components: s.sat_components,
            sat_calls: s.sat_calls,
        })
    }
}
