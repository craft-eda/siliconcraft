//! The wire estimate from the extraction tables and the stored global route, for the timer:
//! the rate field of the route and the estimated RC network of each of its nets.
//!
//! The source of the rates is the library, its model (`LibSet::rc_model`) or its extraction tables
//! (`LibSet::rcx_rules`), read by [`AppTables`], which the session gives to every command of a
//! step with `timing.wire = table`; the argument `data` of [`inputs`] and [`table`] is for the
//! harness. Nothing here is fitted on a routed design.
//!
//! - [`inputs`] turns the stored route, the tracks of its grid and the tables into what
//!   [`RateField::build`] reads (the occupancy of every tile and layer, the run laws, the layer
//!   rates), the same for the timer and for `cargo xtask wire-model`.
//! - [`table`] builds the field and, per net, the network of `sc_route::wire_geom` from the
//!   real pins, as an [`sc_timing::para::TableWire`] for `Estimator::set_table`.

use std::sync::Arc;

use craft_api::diag::{Code, Diagnostic};
use craft_api::knob::Knobs as _;
use craft_core::geom::Point;
use craft_core::id::NetId;
use craft_core::id::{LayerId, PinId};
use craft_db::library::model::LayerKind;
use craft_db::{Design, RcNet, RcNode, Snapshot};
use craft_kernel::Env;
use craft_kernel::Job;
use sc_grid::layers::RoutingLayer;
use sc_grid::rates::{LayerOcc, LayerRate, LengthLaw, RateField};
use sc_grid::tiles::TileGrid;
use sc_route::groute::{
    GROUTE, GViaRow, GWire, Groute, GrouteCapacity, GrouteGrid, GrouteLayer, NetRoute,
};
use sc_route::pattern::Scratch;
use sc_route::router::OneRoute;
use sc_route::wire_model::{occupancy, run_laws};
use sc_route::wire_network::{Network, net_network, net_parasitics_pins};
use sc_route::{PatternEstimator, PatternRouter, RouteGlobalKnobs, RouteGrid, RouteMazeKnobs};
use sc_steiner::{Lut, SteinerKnobs};
use sc_timing::TimingKnobs;
use sc_timing::para::{RouteSource, TableWire};
use sc_timing::wire::NetPin;

use super::estimate::{model_view, prepare, scope_of};
pub use super::table_model::{ModelRates, Rates, WireData};

/// Why a table or its inputs cannot be made: the text, and the code when the case has one of its
/// own (`APP1482` to `APP1487`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableError {
    /// The code of the case, if it has one.
    pub code: Option<Code>,
    /// The text.
    pub message: String,
}

impl TableError {
    fn coded(code: Code, message: impl Into<String>) -> Self {
        TableError {
            code: Some(code),
            message: message.into(),
        }
    }

    /// The diagnostic of the error: its code, else `APP1488`.
    #[must_use]
    pub fn diagnostic(self) -> Diagnostic {
        Diagnostic::new(
            self.code.unwrap_or(crate::codes::WIRE_TABLE_BUILD),
            self.message,
        )
    }
}

impl std::fmt::Display for TableError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for TableError {}

impl From<String> for TableError {
    fn from(message: String) -> Self {
        TableError {
            code: None,
            message,
        }
    }
}

impl From<&str> for TableError {
    fn from(message: &str) -> Self {
        TableError::from(message.to_owned())
    }
}

/// What the rate field of a stored route is built from.
pub struct Inputs {
    /// The expected rates of the wire data on the geometry of the layers.
    pub expect: Rates,
    /// The metal number of each library layer, from 1, for the routing layers.
    pub metal_of_layer: Vec<Option<u8>>,
    /// The library position of each layer of the route.
    pub positions: Vec<usize>,
    /// The layers of the route with their rates, lowest first.
    pub layers: Vec<LayerRate>,
    /// The occupancy of each layer of the route in each tile.
    pub occ: Vec<LayerOcc>,
    /// The law of the run lengths of each layer.
    pub laws: Vec<LengthLaw>,
    /// The tiles of the grid of the route.
    pub grid: TileGrid,
    /// The grid of the router of the route.
    pub rg: RouteGrid,
}

impl Inputs {
    /// The rate field.
    #[must_use]
    pub fn field(&self) -> RateField {
        RateField::build(
            &self.grid,
            self.expect.as_rates(),
            &self.layers,
            &self.occ,
            &self.laws,
        )
    }
}

/// The sum of the resistances of the cut layers of `range`.
fn cut_sum<'a>(
    range: impl Iterator<Item = &'a craft_db::library::model::Layer>,
) -> Result<f64, TableError> {
    range
        .filter(|l| l.kind == LayerKind::Cut)
        .map(|l| {
            l.via_r_kohm.ok_or_else(|| {
                TableError::coded(
                    crate::codes::WIRE_TABLE_NO_CUT_R,
                    format!("the cut layer {} has no resistance", l.name),
                )
            })
        })
        .sum()
}

/// The rates of the layers of the route: metal, width, resistance per um and the cuts of the
/// via stack above each (and below the first layer).
///
/// # Errors
/// `APP1484` for a layer with no metal number or no geometry in the tables, `APP1485` for a
/// layer with no resistance per um, `APP1486` for a cut layer of a stack with no resistance.
fn layer_rates(
    lib_layers: &[craft_db::library::model::Layer],
    positions: &[usize],
    metal_of_layer: &[Option<u8>],
    expect: &Rates,
) -> Result<Vec<LayerRate>, TableError> {
    positions
        .iter()
        .enumerate()
        .map(|(i, &p)| {
            let name = &lib_layers[p].name;
            let no_metal = |what: &str| {
                TableError::coded(
                    crate::codes::WIRE_TABLE_NO_METAL,
                    format!("the layer {name} {what}"),
                )
            };
            let metal = metal_of_layer[p]
                .map(usize::from)
                .ok_or_else(|| no_metal("of the route has no metal number"))?;
            let width_um = expect
                .width_um(metal)
                .ok_or_else(|| no_metal("has no wire data in the library"))?;
            let r_kohm_per_um = expect
                .res_per_um(metal)
                .or(lib_layers[p].r_kohm_per_um)
                .ok_or_else(|| {
                    TableError::coded(
                        crate::codes::WIRE_TABLE_NO_WIRE_R,
                        format!("the layer {name} has no resistance per um"),
                    )
                })?;
            let via_up_kohm = match positions.get(i + 1) {
                Some(&q) => cut_sum(lib_layers[p + 1..q].iter())?,
                None => 0.0,
            };
            let via_down_kohm = if i == 0 {
                cut_sum(
                    lib_layers[..p]
                        .iter()
                        .rev()
                        .take_while(|l| l.kind != LayerKind::Routing),
                )?
            } else {
                0.0
            };
            Ok(LayerRate {
                metal,
                via_down_kohm,
                width_um,
                r_kohm_per_um,
                via_up_kohm,
                via_c: expect.via_cap(metal, i == 0),
            })
        })
        .collect()
}

/// The inputs of the field for the route `g` of `snap` under the wire data `data`.
///
/// # Errors
/// The text of the first problem: no library, a library whose routing layers are not the
/// metals of the tables, a library with no database unit (`APP1487`), a route with no capacity
/// inputs (read from guides), a layer of the route that the library lacks, a layer with no
/// metal number, geometry or resistance and a cut layer with none (`APP1484` to `APP1486`), the
/// errors of the tracks of the grid.
pub fn inputs(
    snap: &Snapshot,
    g: &Groute,
    data: WireData<'_>,
    job: &Job,
) -> Result<Inputs, TableError> {
    let d = &snap.design;
    let libs = d.libs.as_ref().ok_or("the design has no library")?;
    let lib_layers = libs.layers();
    let dbu = f64::from(libs.dbu_per_micron());
    if dbu <= 0.0 {
        return Err(TableError::coded(
            crate::codes::WIRE_TABLE_NO_DBU,
            "the library set has no database unit per micron",
        ));
    }
    // Metal numbers from the bottom: the routing layers of the library in order.
    let mut metal_of_layer: Vec<Option<u8>> = Vec::new();
    let mut next = 1_u8;
    for l in lib_layers {
        if l.kind == LayerKind::Routing {
            metal_of_layer.push(Some(next));
            next += 1;
        } else {
            metal_of_layer.push(None);
        }
    }
    if let WireData::Tables(rules) = data
        && usize::from(next - 1) != usize::from(rules.layer_count)
    {
        return Err(format!(
            "the library has {} routing layers and the rules {} metals",
            next - 1,
            rules.layer_count
        )
        .into());
    }
    let inputs = g
        .grid
        .capacity
        .as_ref()
        .ok_or("the global route has no capacity inputs (read from guides)")?;
    let crate::route::map::TrackMaps {
        free,
        nominal,
        supply,
    } = crate::route::map::physical_tracks_of(snap, g, inputs, job).map_err(|e| e.message)?;
    let expect = Rates::new(data, (lib_layers, libs.vias()), dbu)?;
    let positions: Vec<usize> = g
        .grid
        .layers
        .iter()
        .map(|gl| {
            lib_layers
                .iter()
                .position(|l| l.name == gl.name)
                .ok_or_else(|| format!("layer {} of the route is not in the library", gl.name))
        })
        .collect::<Result<_, _>>()?;
    let layers = layer_rates(lib_layers, &positions, &metal_of_layer, &expect)?;
    let rg = g.route_grid(None).map_err(|e| e.message)?;
    let demand = g.demand(&rg).map_err(|e| e.message)?;
    let occ = occupancy(g, &demand, &free, &nominal, &supply).map_err(|e| e.message)?;
    let laws = run_laws(g, &rg);
    Ok(Inputs {
        expect,
        metal_of_layer,
        positions,
        layers,
        occ,
        laws,
        grid: free.grid().clone(),
        rg,
    })
}

/// One pin of a net: the cell pin, or `None` for a port, and its place in DBU.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PinAt {
    /// The cell pin, `None` for a port.
    pub pin: Option<PinId>,
    /// The place in DBU.
    pub x: i64,
    /// The place in DBU.
    pub y: i64,
}

/// The pins of every net of `d`, by net ID: cell pins in pin order, then ports.
#[must_use]
pub fn pins_of(d: &Design) -> Vec<Vec<PinAt>> {
    let n_nets = d.nets.len() as usize;
    let mut out: Vec<Vec<PinAt>> = vec![Vec::new(); n_nets];
    for i in 0..d.pins.len() {
        if !*d.pins.alive.get(i) {
            continue;
        }
        let Some(net) = d.pins.net.get(i) else {
            continue;
        };
        if net.index() >= n_nets {
            continue;
        }
        if let Ok(p) = d.pin_point(PinId::new(i)) {
            out[net.index()].push(PinAt {
                pin: Some(PinId::new(i)),
                x: i64::from(p.x),
                y: i64::from(p.y),
            });
        }
    }
    for i in 0..d.io_pins.len() {
        if !*d.io_pins.alive.get(i) {
            continue;
        }
        let Some(net) = d.ports.net_of(*d.io_pins.port.get(i)) else {
            continue;
        };
        if net.index() >= n_nets {
            continue;
        }
        if let Ok(p) = d.port_point_in(*d.io_pins.port.get(i), &[i]) {
            out[net.index()].push(PinAt {
                pin: None,
                x: i64::from(p.x),
                y: i64::from(p.y),
            });
        }
    }
    out
}

/// The stored form of a network: the pins by their IDs (ports by their places), the other nodes
/// on the library layer of their route layer. A node that is no pin and lies on the place of a
/// port moves one database unit, so that a port is the only node without a pin at its place.
#[must_use]
pub fn rc_net(n: &Network, pins: &[PinAt], positions: &[usize]) -> RcNet {
    let ports: Vec<(i64, i64)> = pins
        .iter()
        .filter(|p| p.pin.is_none())
        .map(|p| (p.x, p.y))
        .collect();
    let nodes = n
        .nodes
        .iter()
        .map(|nd| {
            let (mut x, y) = (nd.x, nd.y);
            let pin = nd.pin.map(|k| pins[k]);
            if pin.is_none() {
                while ports.contains(&(x, y)) {
                    x += 1;
                }
            }
            RcNode {
                pin: pin.and_then(|p| p.pin),
                at: Point {
                    x: i32::try_from(x).unwrap_or(i32::MAX),
                    y: i32::try_from(y).unwrap_or(i32::MAX),
                },
                layer: pin
                    .is_none()
                    .then(|| {
                        positions
                            .get(nd.layer)
                            .and_then(|&p| u32::try_from(p).ok().map(LayerId::new))
                    })
                    .flatten(),
            }
        })
        .collect();
    RcNet {
        nodes,
        res: n.res.clone(),
        gnd: n.c_ff.clone(),
        couple: Vec::new(),
    }
}

/// The pieces of the estimate of a route: the field, the lowest layers and the network of every
/// net with two or more pins.
struct Core {
    field: Arc<RateField>,
    layers: [usize; 2],
    nets: Vec<Option<Arc<RcNet>>>,
    positions: Vec<usize>,
    /// The layers of the route with their direction and length in it.
    mix: Vec<(usize, bool, f64)>,
    /// What the wire data lacks for the layers of the route.
    notes: Vec<Diagnostic>,
}

/// The layers of the route of `inp` without their part of the capacitance of a via (`TIM0462`).
fn via_notes(inp: &Inputs, layers: &[craft_db::library::model::Layer]) -> Vec<Diagnostic> {
    let metals: Vec<usize> = inp.layers.iter().map(|l| l.metal).collect();
    let lacks = inp.expect.lacks_via_cap(&metals);
    let names: Vec<&str> = layers
        .iter()
        .zip(&inp.metal_of_layer)
        .filter(|(_, m)| m.is_some_and(|m| lacks.contains(&usize::from(m))))
        .map(|(l, _)| l.name.as_str())
        .collect();
    sc_timing::wire::unit_rc::no_stack_c(&names)
        .into_iter()
        .collect()
}

/// The field and the networks of the route `g` of `snap` under the wire data `data`.
fn core_of(snap: &Snapshot, g: &Groute, data: WireData<'_>, job: &Job) -> Result<Core, TableError> {
    let inp = inputs(snap, g, data, job)?;
    let field = inp.field();
    if let Some(l) = field.without_rate() {
        let layers = snap.design.libs.as_ref().map_or(&[][..], |l| l.layers());
        let name = layers.get(inp.positions[l]).map_or("", |l| &l.name);
        return Err(TableError::coded(
            crate::codes::WIRE_TABLE_NO_METAL,
            format!("the wire data of the library has no capacitance for the layer {name}"),
        ));
    }
    let pins = pins_of(&snap.design);
    let area = inp.rg.tiles().area();
    let pins_fn = |net: u32, out: &mut Vec<(i64, i64)>| {
        out.extend(pins[net as usize].iter().map(|p| {
            let q = hold_inside(
                Point {
                    x: i32::try_from(p.x).unwrap_or(i32::MAX),
                    y: i32::try_from(p.y).unwrap_or(i32::MAX),
                },
                area,
            );
            (i64::from(q.x), i64::from(q.y))
        }));
    };
    let all = net_parasitics_pins(g, &inp.rg, &field, &pins_fn).map_err(|e| e.message)?;
    let mut nets: Vec<Option<Arc<RcNet>>> = vec![None; pins.len()];
    // `all` is in the order of the routes. A net whose pins are no longer in the `GCell`s its
    // route joined (a net split by a buffer, a cell that moved to another `GCell`) has no network
    // of the table: the source routes it, as it routes a net edited since the table was made.
    for (np, r) in all.iter().zip(g.routes()) {
        if let Some(n) = &np.network {
            let net = np.rc.net as usize;
            if !pin_cells_match(r.pins, &pins[net], &inp.rg, area) {
                continue;
            }
            nets[net] = Some(Arc::new(rc_net(n, &pins[net], &inp.positions)));
        }
    }
    let [h, v] = inp.rg.lowest();
    let demand = g.demand(&inp.rg).map_err(|e| e.message)?;
    #[allow(clippy::cast_precision_loss, reason = "a length in DBU")]
    let mix = (0..inp.layers.len())
        .map(|l| {
            let len: u64 = demand.layer(l).iter().map(|&d| u64::from(d)).sum();
            (l, inp.rg.horizontal(l), len as f64)
        })
        .collect();
    let layers = snap.design.libs.as_ref().map_or(&[][..], |l| l.layers());
    Ok(Core {
        notes: via_notes(&inp, layers),
        field: Arc::new(field),
        layers: [usize::from(h), usize::from(v)],
        nets,
        positions: inp.positions,
        mix,
    })
}

/// The estimate of the global route stored in `snap` under the wire data `data`: the rate field
/// and the network of every net with two or more pins that has a route. `clock` lets the nets of
/// the clock network take it too. The argument `data` is the one place the source
/// of the wire data is chosen.
///
/// # Errors
/// As [`inputs`]; the text of the checkpoint having no global route; `STN0001`.
pub fn table(
    snap: &Snapshot,
    data: WireData<'_>,
    clock: bool,
    job: &Job,
) -> Result<Arc<TableWire>, TableError> {
    let g = snap
        .design
        .ext::<Groute>(&GROUTE)
        .ok_or("the design has no global route")?;
    let c = core_of(snap, g, data, job)?;
    Ok(Arc::new(
        TableWire::new(c.field, c.layers, clock, c.nets)
            .with_layer_mix(c.mix)
            .with_notes(c.notes),
    ))
}

/// The estimate of the stored global route as [`table`], with the pattern router as the source
/// of the nets that have no valid network: the router is loaded with the stored routes, so a
/// net routed on its own meets the demand of the global route of the design, less its own route.
///
/// # Errors
/// As [`table`], and the errors of the placement model, the capacity and the router.
pub fn table_with_source(
    snap: &Snapshot,
    data: WireData<'_>,
    clock: bool,
    job: &Job,
) -> Result<Arc<TableWire>, TableError> {
    let g = snap
        .design
        .ext::<Groute>(&GROUTE)
        .ok_or("the design has no global route")?;
    let inputs = g
        .grid
        .capacity
        .as_ref()
        .ok_or("the global route has no capacity inputs (read from guides)")?;
    let (est, _) = routed_router(snap, inputs, Some(g), job)?;
    let c = core_of(snap, g, data, job)?;
    let source = PatternSource {
        est,
        field: Arc::clone(&c.field),
        positions: c.positions,
        lut: Lut::load().map_err(|e| e.message)?,
        knobs: SteinerKnobs::min_length(),
    };
    Ok(Arc::new(
        TableWire::new(c.field, c.layers, clock, c.nets)
            .with_layer_mix(c.mix)
            .with_notes(c.notes)
            .with_source(Arc::new(source)),
    ))
}

/// The point of `area` nearest to `p`: a pin outside the die (a cell pin of a global placement
/// that is not legal yet, a cell that overlaps the edge) is taken at the edge for the pattern
/// routes and the sums over them. `route.global` after legalisation never meets one.
fn hold_inside(p: Point, area: craft_core::geom::Rect) -> Point {
    Point {
        x: p.x.clamp(area.lo.x, area.hi.x),
        y: p.y.clamp(area.lo.y, area.hi.y),
    }
}

/// Whether the `GCell`s of `pins` (held inside `area`) are those a route joined (`stored`, sorted,
/// no repeats).
fn pin_cells_match(
    stored: &[(u16, u16)],
    pins: &[PinAt],
    rg: &RouteGrid,
    area: craft_core::geom::Rect,
) -> bool {
    let mut now: Vec<(u16, u16)> = pins
        .iter()
        .map(|p| {
            let q = hold_inside(
                Point {
                    x: i32::try_from(p.x).unwrap_or(i32::MAX),
                    y: i32::try_from(p.y).unwrap_or(i32::MAX),
                },
                area,
            );
            rg.cell(q, 0).unwrap_or((0, 0))
        })
        .collect();
    now.sort_unstable();
    now.dedup();
    now == stored
}

/// A placement view whose pins are held inside the area of the grid ([`hold_inside`]); the rest is
/// that of the view.
struct HeldInside<'a> {
    inner: sc_place::rudy::ModelView<'a>,
    area: craft_core::geom::Rect,
}

impl sc_grid::congestion::PlacedView for HeldInside<'_> {
    fn net_count(&self) -> usize {
        self.inner.net_count()
    }

    fn pins(&self, net: usize, out: &mut Vec<Point>) {
        self.inner.pins(net, out);
        for p in out.iter_mut() {
            *p = hold_inside(*p, self.area);
        }
    }

    fn access_pins(&self, net: usize, cell_pin: &dyn Fn(PinId) -> bool, out: &mut Vec<Point>) {
        self.inner.access_pins(net, cell_pin, out);
        for p in out.iter_mut() {
            *p = hold_inside(*p, self.area);
        }
    }

    fn instance_places(
        &self,
        out: &mut Vec<(craft_core::id::InstId, Point, craft_core::geom::Orient)>,
    ) -> bool {
        self.inner.instance_places(out)
    }

    fn pins_doubled(&self, net: usize, out: &mut Vec<[i64; 2]>) {
        self.inner.pins_doubled(net, out);
        let (lo, hi) = (self.area.lo, self.area.hi);
        for q in out.iter_mut() {
            q[0] = q[0].clamp(2 * i64::from(lo.x), 2 * i64::from(hi.x));
            q[1] = q[1].clamp(2 * i64::from(lo.y), 2 * i64::from(hi.y));
        }
    }
}

/// The pattern router of the estimate over the placement of `snap` on the grid, layers and
/// reserve of `inputs`, estimated, and with the stored routes of `stored` loaded when given.
fn routed_router(
    snap: &Snapshot,
    inputs: &GrouteCapacity,
    stored: Option<&Groute>,
    job: &Job,
) -> Result<(PatternEstimator, Vec<RoutingLayer>), TableError> {
    let mut env = env_of(inputs, job);
    let text = |d: craft_api::diag::Diagnostic| d.message;
    let scope =
        scope_of(&env, inputs.tile_um(), &inputs.min_layer, &inputs.max_layer).map_err(text)?;
    let full = (
        RouteGlobalKnobs::from_values(&env.knobs).map_err(text)?,
        RouteMazeKnobs::from_values(&env.knobs).map_err(text)?,
    );
    let mut prep = prepare(&mut env, snap, &scope, full).map_err(text)?;
    {
        let area = prep.est.router().grid().tiles().area();
        let view = HeldInside {
            inner: model_view(&prep.model),
            area,
        };
        prep.est.router_mut().estimate(&view, job).map_err(text)?;
    }
    if let Some(g) = stored {
        prep.est.router_mut().load_stored(g);
    }
    Ok((prep.est, prep.layers))
}

/// The stored route of every net of `router` with at least two pins: its final routes as `GCell`
/// wires and vias, on the grid and layers of the router.
pub(super) fn groute_of(
    router: &PatternRouter,
    layers: &[RoutingLayer],
    capacity: GrouteCapacity,
) -> Groute {
    let grid = router.grid();
    let [ax, ay] = grid.tiles().axis();
    let mut out = Groute::new(GrouteGrid {
        xs: ax.edges().to_vec(),
        ys: ay.edges().to_vec(),
        layers: layers
            .iter()
            .enumerate()
            .map(|(l, x)| GrouteLayer {
                name: x.name.clone(),
                horizontal: grid.horizontal(l),
            })
            .collect(),
        pin_layer: router.pin_layer(),
        capacity: Some(capacity),
    });
    let (mut runs, mut vias, mut pins) = (Vec::new(), Vec::new(), Vec::new());
    let mut wires: Vec<GWire> = Vec::new();
    let mut vrows: Vec<GViaRow> = Vec::new();
    for net in 0..router.net_count() {
        router.pin_cells(net, &mut pins);
        if pins.len() < 2 {
            continue;
        }
        pins.sort_unstable();
        pins.dedup();
        router.wires(net, &mut runs, &mut vias);
        wires.clear();
        wires.extend(runs.iter().map(|w| (w.layer, w.line, w.lo, w.hi)));
        vrows.clear();
        vrows.extend(vias.iter().map(|v| (v.layer, v.x, v.y)));
        out.push(
            u32::try_from(net).unwrap_or(u32::MAX),
            &wires,
            &vrows,
            &pins,
        );
    }
    out
}

/// The environment the router of a stored route was made in: the knobs of its capacity inputs
/// and the defaults of the other namespaces the router reads.
fn env_of(inputs: &GrouteCapacity, job: &Job) -> Env {
    let mut knobs = crate::route::map::knobs_of(inputs);
    for d in RouteGlobalKnobs::defs()
        .into_iter()
        .chain(RouteMazeKnobs::defs())
        .chain(TimingKnobs::defs())
    {
        knobs.insert(d.name.clone(), d.default.clone());
    }
    Env {
        job: job.clone(),
        knobs,
        ..Env::default()
    }
}

/// The estimate with no stored route: the pattern router of the estimate (`route.estimate`: the
/// trees, the layers by dynamic program, one rip-up pass) routes every net of the placement of
/// `snap` on the grid, the layers and the reserve of `inputs`; the occupancy of the tiles, and
/// so the rates, are those of these routes, and each net has its network from its route. The
/// router stays in the table as its [`RouteSource`]: a net whose network is gone (an edited net)
/// is routed on its own against the demand the estimate ended with, which is not updated.
///
/// # Errors
/// As [`table`], and the errors of the placement model, the capacity and the router.
pub fn pattern_table(
    snap: &Snapshot,
    inputs: &GrouteCapacity,
    data: WireData<'_>,
    clock: bool,
    job: &Job,
) -> Result<Arc<TableWire>, TableError> {
    let (est, layers) = routed_router(snap, inputs, None, job)?;
    let g = groute_of(est.router(), &layers, inputs.clone());
    let c = core_of(snap, &g, data, job)?;
    let source = PatternSource {
        est,
        field: Arc::clone(&c.field),
        positions: c.positions,
        lut: Lut::load().map_err(|e| e.message)?,
        knobs: SteinerKnobs::min_length(),
    };
    Ok(Arc::new(
        TableWire::new(c.field, c.layers, clock, c.nets)
            .with_layer_mix(c.mix)
            .with_notes(c.notes)
            .with_source(Arc::new(source)),
    ))
}

/// The pattern router of a table as the source of the networks of nets that have none.
struct PatternSource {
    est: PatternEstimator,
    field: Arc<RateField>,
    positions: Vec<usize>,
    lut: &'static Lut,
    knobs: SteinerKnobs,
}

impl std::fmt::Debug for PatternSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PatternSource")
    }
}

impl RouteSource for PatternSource {
    fn network(&self, net: Option<NetId>, pins: &[NetPin]) -> Option<Arc<RcNet>> {
        let pts: Vec<Point> = pins.iter().map(|p| p.at).collect::<Option<_>>()?;
        let router = self.est.router();
        let mut one = OneRoute::default();
        router
            .route_one(
                net.map(NetId::index),
                &pts,
                &mut Scratch::default(),
                &mut one,
            )
            .ok()?;
        let at: Vec<(i64, i64)> = pts
            .iter()
            .map(|p| (i64::from(p.x), i64::from(p.y)))
            .collect();
        let route = NetRoute {
            net: net.map_or(u32::MAX, NetId::raw),
            wires: &one.wires,
            vias: &one.vias,
            pins: &one.cells,
        };
        let np = net_network(
            &route,
            &at,
            router.grid(),
            &self.field,
            (&self.knobs, self.lut),
        );
        let pin_at: Vec<PinAt> = pins
            .iter()
            .zip(&pts)
            .map(|(p, pt)| PinAt {
                pin: (!p.port).then(|| PinId::new(p.id)),
                x: i64::from(pt.x),
                y: i64::from(pt.y),
            })
            .collect();
        Some(Arc::new(rc_net(&np.network?, &pin_at, &self.positions)))
    }
}

/// The tables of the commands of a step with `timing.wire = table`: the extraction tables of the
/// library, the stored global route (else the pattern routes of the placement on the grid of
/// `timing.table_tile_um` and `timing.table_layer_range`) and the placement of the snapshot.
///
/// One table serves every timer of the command that asks for the same epoch (the lock is kept
/// while a table is built, so timers built at once in parallel share it); another epoch builds
/// a new one. The demand of a table is frozen between builds (the design page "Wire capacitance
/// from the tables and the global route").
pub struct AppTables {
    /// The knobs `route.estimate.*` of the command: the capacity reserve of the pattern routes.
    est: sc_route::RouteEstimateKnobs,
    made: std::sync::Mutex<Option<Made>>,
}

/// The table of one epoch and one choice of clock nets.
struct Made {
    epoch: craft_core::id::Epoch,
    clock: bool,
    table: Arc<TableWire>,
}

impl AppTables {
    /// The source of a command with the knobs `values`.
    ///
    /// # Errors
    /// The diagnostic of a `route.estimate.*` value that is not valid.
    pub fn new(values: &craft_api::knob::KnobValues) -> Result<Self, Diagnostic> {
        Ok(AppTables {
            est: sc_route::RouteEstimateKnobs::from_values(values)?,
            made: std::sync::Mutex::default(),
        })
    }

    /// The grid, layers and reserve the pattern routes of a design with no stored route run on:
    /// the tile and the layer range of the knobs, the reserve of `route.estimate.reserve_*`.
    ///
    /// # Errors
    /// `APP1483` when the tile is not set or the layer range is not two names.
    fn grid_of(
        k: &sc_timing::TimingKnobs,
        est: &sc_route::RouteEstimateKnobs,
    ) -> Result<GrouteCapacity, TableError> {
        let need = |what: &str| {
            TableError::coded(
                crate::codes::WIRE_TABLE_NO_GRID,
                format!("the design has no stored global route and `{what}` is not set"),
            )
        };
        if k.table_tile_um.is_nan() || k.table_tile_um <= 0.0 {
            return Err(need("timing.table_tile_um"));
        }
        let [lo, hi] = k.table_layer_range.as_slice() else {
            return Err(need("timing.table_layer_range (two layer names)"));
        };
        Ok(GrouteCapacity::of(k.table_tile_um, lo, hi, est, [0; 32]))
    }

    fn build(
        &self,
        snap: &Snapshot,
        knobs: &sc_timing::TimingKnobs,
        job: &Job,
    ) -> Result<Arc<TableWire>, TableError> {
        let libs = snap.design.libs.as_deref();
        let data = match libs.and_then(craft_db::LibSet::rc_model) {
            Some(rc) => WireData::Model(rc),
            None => libs
                .and_then(craft_db::LibSet::rcx_rules)
                .map(WireData::Tables)
                .ok_or_else(|| {
                    TableError::coded(
                        crate::codes::WIRE_TABLE_NO_RULES,
                        "`timing.wire = table` needs the wire data in the library: build it with \
                         the `rc_model` or the `rcx_rules` parameter of `lib.build`",
                    )
                })?,
        };
        let stored = snap
            .design
            .ext::<Groute>(&GROUTE)
            .filter(|g| g.grid.capacity.is_some());
        match stored {
            Some(_) => table_with_source(snap, data, knobs.table_clock, job),
            None => pattern_table(
                snap,
                &Self::grid_of(knobs, &self.est)?,
                data,
                knobs.table_clock,
                job,
            ),
        }
    }
}

impl sc_timing::TableSource for AppTables {
    fn table(
        &self,
        snap: &Snapshot,
        knobs: &sc_timing::TimingKnobs,
        job: &Job,
    ) -> Result<Arc<TableWire>, Diagnostic> {
        let mut made = self
            .made
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(m) = made
            .as_ref()
            .filter(|m| m.epoch == snap.epoch && m.clock == knobs.table_clock)
        {
            return Ok(Arc::clone(&m.table));
        }
        let table = self
            .build(snap, knobs, job)
            .map_err(TableError::diagnostic)?;
        *made = Some(Made {
            epoch: snap.epoch,
            clock: knobs.table_clock,
            table: Arc::clone(&table),
        });
        Ok(table)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_db::library::model::Layer;
    use craft_rcx_rules::{Expect, MetalGeom, Rules};

    fn layer(name: &str, kind: LayerKind, r: Option<f64>, via: Option<f64>) -> Layer {
        Layer {
            name: name.to_owned(),
            kind,
            direction: None,
            pitch: Point { x: 460, y: 340 },
            offset: Point { x: 0, y: 0 },
            width: 140,
            r_kohm_per_um: r,
            c_ff_per_um: None,
            via_r_kohm: via,
            masks: None,
        }
    }

    /// met1, a cut, met2: the layers of the library and the metals of a table with no rows.
    fn stack(r2: Option<f64>, cut: Option<f64>) -> Vec<Layer> {
        vec![
            layer("met1", LayerKind::Routing, Some(0.125), None),
            layer("via", LayerKind::Cut, None, cut),
            layer("met2", LayerKind::Routing, r2, None),
        ]
    }

    fn expect() -> Rates {
        let rules = Rules::from_tables(2, false, craft_rcx_rules::SectionCounts::default(), vec![]);
        let g = |horizontal| MetalGeom {
            width_um: 0.14,
            pitch_um: 0.34,
            horizontal,
        };
        Rates::Tables(Expect::new(&rules, &[g(true), g(false)]))
    }

    fn rates(layers: &[Layer], metals: &[Option<u8>]) -> Result<Vec<LayerRate>, TableError> {
        layer_rates(layers, &[0, 2], metals, &expect())
    }

    #[test]
    fn a_complete_stack_gives_its_rates() {
        let r = rates(&stack(Some(0.125), Some(4.5)), &[Some(1), None, Some(2)]).unwrap();
        assert_eq!(r.len(), 2);
        assert!((r[0].via_up_kohm - 4.5).abs() < 1e-12);
        assert!((r[0].r_kohm_per_um - 0.125).abs() < 1e-12);
        assert!((r[0].width_um - 0.14).abs() < 1e-12);
        assert!(r[1].via_up_kohm.abs() < 1e-12);
    }

    #[test]
    fn a_layer_with_no_resistance_is_app1485() {
        let e = rates(&stack(None, Some(4.5)), &[Some(1), None, Some(2)]).unwrap_err();
        assert_eq!(e.code.as_ref().unwrap().as_str(), "APP1485");
        assert!(e.message.contains("met2"), "{e}");
    }

    #[test]
    fn a_cut_with_no_resistance_is_app1486() {
        let e = rates(&stack(Some(0.125), None), &[Some(1), None, Some(2)]).unwrap_err();
        assert_eq!(e.code.as_ref().unwrap().as_str(), "APP1486");
        assert!(e.message.contains("via"), "{e}");
    }

    #[test]
    fn a_layer_with_no_metal_number_is_app1484() {
        let e = rates(&stack(Some(0.125), Some(4.5)), &[Some(1), None, None]).unwrap_err();
        assert_eq!(e.code.as_ref().unwrap().as_str(), "APP1484");
        assert!(e.message.contains("met2"), "{e}");
    }

    #[test]
    fn a_pin_outside_the_die_is_held_at_its_edge() {
        let area = craft_core::geom::Rect {
            lo: Point { x: 0, y: 0 },
            hi: Point { x: 100, y: 50 },
        };
        let at = |x, y| hold_inside(Point { x, y }, area);
        assert_eq!(at(-15, 20), Point { x: 0, y: 20 });
        assert_eq!(at(130, 60), Point { x: 100, y: 50 });
        assert_eq!(at(7, 9), Point { x: 7, y: 9 });
    }

    #[test]
    fn a_table_error_without_a_code_is_app1488() {
        let d = TableError::from("no grid").diagnostic();
        assert_eq!(d.code().as_str(), "APP1488");
    }

    #[test]
    fn the_grid_of_the_pattern_routes_needs_its_knobs() {
        let mut k = sc_timing::TimingKnobs::default();
        let mut est = sc_route::RouteEstimateKnobs::default();
        let e = AppTables::grid_of(&k, &est).unwrap_err();
        assert_eq!(e.code.as_ref().unwrap().as_str(), "APP1483");
        assert!(e.message.contains("timing.table_tile_um"), "{e}");
        k.table_tile_um = 6.9;
        let e = AppTables::grid_of(&k, &est).unwrap_err();
        assert!(e.message.contains("timing.table_layer_range"), "{e}");
        k.table_layer_range = vec!["met1".into(), "met4".into()];
        let default = AppTables::grid_of(&k, &est).unwrap();
        est.reserve_max = 1.0;
        est.reserve_min = 1.0;
        let g = AppTables::grid_of(&k, &est).unwrap();
        assert_ne!(g, default, "the reserve of the knobs reaches the grid");
        assert_eq!(g.min_layer, "met1");
        assert_eq!(g.max_layer, "met4");
        assert_eq!(f64::from_bits(g.tile_um), 6.9);
    }
}
