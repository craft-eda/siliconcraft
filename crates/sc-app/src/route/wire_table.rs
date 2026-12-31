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

use sc_core::geom::Point;
use sc_core::id::{LayerId, PinId};
use sc_db::library::model::{Direction, LayerKind};
use sc_db::{Design, RcNet, RcNode, Snapshot};
use sc_grid::rates::{LayerOcc, LayerRate, LengthLaw, RateField};
use sc_grid::tiles::TileGrid;
use sc_kernel::Job;
use sc_rcx_rules::{Expect, MetalGeom, Rules};
use sc_route::RouteGrid;
use sc_route::groute::{GROUTE, Groute};
use sc_route::wire_geom::{Network, net_parasitics_pins};
use sc_route::wire_model::{occupancy, run_laws};
use sc_timing::para::TableWire;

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

/// The estimate of the global route stored in `snap` under the tables `rules`: the rate field
/// and the network of every net with two or more pins that has a route. `clock` lets the nets of
/// the clock network take it too. The tables are `rules` when given, else those of the library
/// (`LibSet::rcx_rules`), the one place the source of the tables is chosen.
///
/// # Errors
/// As [`inputs`]; the text of the checkpoint having no global route; `STN0001`.
pub fn table(
    snap: &Snapshot,
    rules: Option<&Rules>,
    clock: bool,
    job: &Job,
) -> Result<Arc<TableWire>, String> {
    let d = &snap.design;
    let rules = rules
        .or_else(|| d.libs.as_ref().and_then(|l| l.rcx_rules()))
        .ok_or("the library has no extraction tables and none were given")?;
    let g = d
        .ext::<Groute>(&GROUTE)
        .ok_or("the design has no global route")?;
    let inp = inputs(snap, g, rules, job)?;
    let field = inp.field();
    let pins = pins_of(d);
    let pins_fn = |net: u32, out: &mut Vec<(i64, i64)>| {
        out.extend(pins[net as usize].iter().map(|p| (p.x, p.y)));
    };
    let all = net_parasitics_pins(g, &inp.rg, &field, &pins_fn, true).map_err(|e| e.message)?;
    let mut nets: Vec<Option<Arc<RcNet>>> = vec![None; pins.len()];
    for np in all {
        if let Some(n) = &np.network {
            let net = np.rc.net as usize;
            nets[net] = Some(Arc::new(rc_net(n, &pins[net], &inp.positions)));
        }
    }
    let [h, v] = inp.rg.lowest();
    Ok(Arc::new(TableWire::new(
        Arc::new(field),
        [usize::from(h), usize::from(v)],
        clock,
        nets,
    )))
}
