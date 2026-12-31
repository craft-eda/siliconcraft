//! The wire estimate from the extraction tables and the stored global route, for the timer:
//! the rate field of the route and the estimated RC network of each of its nets.
//!
//! The source of the tables is the argument `rules` of [`inputs`] and [`table`], the one place
//! the library accessor of the tables takes over. Nothing here is fitted on a routed design.
//!
//! - [`inputs`] turns the stored route, the tracks of its grid and the tables into what
//!   [`RateField::build`] reads (the occupancy of every tile and layer, the run laws, the layer
//!   rates), the same for the timer and for `cargo xtask wire-model`.
//! - [`table`] builds the field and, per net, the network of `sc_route::wire_geom` from the
//!   real pins, as an [`sc_timing::para::TableWire`] for `Estimator::set_table`.

use std::sync::Arc;

use sc_api::knob::Knobs as _;
use sc_core::geom::Point;
use sc_core::id::NetId;
use sc_core::id::{LayerId, PinId};
use sc_db::library::model::{Direction, LayerKind};
use sc_db::{Design, RcNet, RcNode, Snapshot};
use sc_grid::layers::RoutingLayer;
use sc_grid::rates::{LayerOcc, LayerRate, LengthLaw, RateField};
use sc_grid::tiles::TileGrid;
use sc_kernel::Env;
use sc_kernel::Job;
use sc_rcx_rules::{Expect, MetalGeom, Rules};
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

/// What the rate field of a stored route is built from.
pub struct Inputs {
    /// The expected rates of the tables on the geometry of the layers.
    pub expect: Expect,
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
            &self.expect,
            &self.layers,
            &self.occ,
            &self.laws,
        )
    }
}

/// The rates of the layers of the route: metal, width, resistance per um and the cuts of the
/// via stack above each (and below the first layer).
fn layer_rates(
    lib_layers: &[sc_db::library::model::Layer],
    positions: &[usize],
    metal_of_layer: &[Option<u8>],
    expect: &Expect,
) -> Vec<LayerRate> {
    positions
        .iter()
        .enumerate()
        .map(|(i, &p)| {
            let metal = usize::from(metal_of_layer[p].unwrap_or(1));
            let via_up = positions.get(i + 1).map_or(0.0, |&q| {
                lib_layers[p + 1..q]
                    .iter()
                    .filter(|l| l.kind == LayerKind::Cut)
                    .filter_map(|l| l.via_r_kohm)
                    .sum()
            });
            LayerRate {
                metal,
                via_down_kohm: if i == 0 {
                    lib_layers[..p]
                        .iter()
                        .rev()
                        .take_while(|l| l.kind != LayerKind::Routing)
                        .filter(|l| l.kind == LayerKind::Cut)
                        .filter_map(|l| l.via_r_kohm)
                        .sum()
                } else {
                    0.0
                },
                width_um: expect.geom(metal).map_or(0.0, |g| g.width_um),
                r_kohm_per_um: expect
                    .res_per_um(metal)
                    .or(lib_layers[p].r_kohm_per_um)
                    .unwrap_or(0.0),
                via_up_kohm: via_up,
            }
        })
        .collect()
}

/// The inputs of the field for the route `g` of `snap` under the tables `rules`.
///
/// # Errors
/// The text of the first problem: no library, a library whose routing layers are not the
/// metals of the tables, a route with no capacity inputs (read from guides), a layer of the
/// route that the library lacks, the errors of the tracks of the grid.
pub fn inputs(snap: &Snapshot, g: &Groute, rules: &Rules, job: &Job) -> Result<Inputs, String> {
    let d = &snap.design;
    let libs = d.libs.as_ref().ok_or("the design has no library")?;
    let lib_layers = libs.layers();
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
    if usize::from(next - 1) != usize::from(rules.layer_count) {
        return Err(format!(
            "the library has {} routing layers and the rules {} metals",
            next - 1,
            rules.layer_count
        ));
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
    let geoms: Vec<MetalGeom> = lib_layers
        .iter()
        .filter(|l| l.kind == LayerKind::Routing)
        .map(|l| {
            let horizontal = l.direction == Some(Direction::Horizontal);
            let pitch = if horizontal { l.pitch.y } else { l.pitch.x };
            MetalGeom {
                width_um: f64::from(l.width) / 1000.0,
                pitch_um: f64::from(pitch) / 1000.0,
                horizontal,
            }
        })
        .collect();
    let expect = Expect::new(rules, &geoms);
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
    let layers = layer_rates(lib_layers, &positions, &metal_of_layer, &expect);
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
}

/// The field and the networks of the route `g` of `snap` under the tables `rules`.
fn core_of(snap: &Snapshot, g: &Groute, rules: &Rules, job: &Job) -> Result<Core, String> {
    let inp = inputs(snap, g, rules, job)?;
    let field = inp.field();
    let pins = pins_of(&snap.design);
    let pins_fn = |net: u32, out: &mut Vec<(i64, i64)>| {
        out.extend(pins[net as usize].iter().map(|p| (p.x, p.y)));
    };
    let all = net_parasitics_pins(g, &inp.rg, &field, &pins_fn).map_err(|e| e.message)?;
    let mut nets: Vec<Option<Arc<RcNet>>> = vec![None; pins.len()];
    for np in all {
        if let Some(n) = &np.network {
            let net = np.rc.net as usize;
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
    Ok(Core {
        field: Arc::new(field),
        layers: [usize::from(h), usize::from(v)],
        nets,
        positions: inp.positions,
        mix,
    })
}

/// The estimate of the global route stored in `snap` under the tables `rules`: the rate field
/// and the network of every net with two or more pins that has a route. `clock` lets the nets of
/// the clock network take it too. The tables are the argument `rules`, the one place the source
/// of the tables is chosen.
///
/// # Errors
/// As [`inputs`]; the text of the checkpoint having no global route; `STN0001`.
pub fn table(
    snap: &Snapshot,
    rules: &Rules,
    clock: bool,
    job: &Job,
) -> Result<Arc<TableWire>, String> {
    let g = snap
        .design
        .ext::<Groute>(&GROUTE)
        .ok_or("the design has no global route")?;
    let c = core_of(snap, g, rules, job)?;
    Ok(Arc::new(
        TableWire::new(c.field, c.layers, clock, c.nets).with_layer_mix(c.mix),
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
    rules: &Rules,
    clock: bool,
    job: &Job,
) -> Result<Arc<TableWire>, String> {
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
    let c = core_of(snap, g, rules, job)?;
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
            .with_source(Arc::new(source)),
    ))
}

/// The pattern router of the estimate over the placement of `snap` on the grid, layers and
/// reserve of `inputs`, estimated, and with the stored routes of `stored` loaded when given.
fn routed_router(
    snap: &Snapshot,
    inputs: &GrouteCapacity,
    stored: Option<&Groute>,
    job: &Job,
) -> Result<(PatternEstimator, Vec<RoutingLayer>), String> {
    let mut env = env_of(inputs, job);
    let text = |d: sc_api::diag::Diagnostic| d.message;
    let scope =
        scope_of(&env, inputs.tile_um(), &inputs.min_layer, &inputs.max_layer).map_err(text)?;
    let full = (
        RouteGlobalKnobs::from_values(&env.knobs).map_err(text)?,
        RouteMazeKnobs::from_values(&env.knobs).map_err(text)?,
    );
    let mut prep = prepare(&mut env, snap, &scope, full).map_err(text)?;
    {
        let view = model_view(&prep.model);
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
    rules: &Rules,
    clock: bool,
    job: &Job,
) -> Result<Arc<TableWire>, String> {
    let (est, layers) = routed_router(snap, inputs, None, job)?;
    let g = groute_of(est.router(), &layers, inputs.clone());
    let c = core_of(snap, &g, rules, job)?;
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
