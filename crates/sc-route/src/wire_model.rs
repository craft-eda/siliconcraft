//! The expected wire capacitance and resistance of the nets of a stored global route.
//!
//! [`occupancy`] turns the demand of the stored wires and the free tracks of the grid into the
//! occupancy of every tile and layer; [`sc_grid::rates::RateField::build`] gives the expected
//! capacitance per um of each layer in each tile from it (the model of
//! [`craft_rcx_rules::Expect`]); [`net_rcs`] then sums, per net, the length of each wire in each
//! tile it crosses times the rate there.
//!
//! What a wire is: a stored wire runs from the centre of its first `GCell` to the centre of its
//! last, and it is cut at the `GCell` edges as the demand is (`RouteGrid::walk`), so the length
//! in a tile is the length the demand counts there. A wire inside one `GCell` has no length
//! (its pins have the access wires below). A via adds the resistance of its stack and no
//! capacitance, as the extraction does. A pin access wire is a length the caller gives per
//! net and tile; it takes the rate of the lowest layer of the route in that tile.
//!
//! Work: one task per chunk of nets, each net a pass over its wires; the result is in net
//! order and the same at any thread count. Memory: the field (8 bytes per tile and layer) and
//! the result.

use craft_api::diag::Diagnostic;
use craft_kernel::try_map;
use sc_grid::CapacityMap;
use sc_grid::capacity::TRACK_FRAC_BITS;
use sc_grid::rates::{LayerOcc, RateField};

use crate::grid::{DemandMap, Leg, RouteGrid};
use crate::groute::Groute;

/// The pin access wires of a net: pushes the tile and the length in um of each.
pub type Access<'a> = &'a (dyn Fn(u32, &mut Vec<(usize, f64)>) + Sync);

/// The nets per task.
const NET_CHUNK: usize = 256;

/// The expected parasitics of one net.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NetRc {
    /// The net row.
    pub net: u32,
    /// The wire capacitance in fF.
    pub c_ff: f64,
    /// The wire and via resistance in kOhm, summed along every wire and via (not a path
    /// resistance).
    pub r_kohm: f64,
    /// The length of the net on each layer in um, access wires on the lowest layer.
    pub len_um: Vec<f64>,
}

/// The occupancy of every layer of `groute` in every tile: the signal tracks from `demand`,
/// the tracks that the supply wires take from the difference of `nominal` and `supply` (the
/// free tracks with only the special wiring out; blockages, via pads, obstructions and pin
/// shapes are not neighbours of a wire in the extraction), all over the grid and layers of the route
/// (see `sc_grid::usable::UsableBase`). `free` gives the length along the tracks of a tile.
///
/// # Errors
/// `GRD0007` when a map does not have the grid or the layers of the route.
pub fn occupancy(
    groute: &Groute,
    demand: &DemandMap,
    free: &CapacityMap,
    nominal: &CapacityMap,
    supply: &CapacityMap,
) -> Result<Vec<LayerOcc>, Diagnostic> {
    let layers = groute.grid.layers.len();
    let tiles = free.grid().len();
    if free.layers().len() != layers
        || nominal.layers().len() != layers
        || supply.layers().len() != layers
        || tiles != nominal.grid().len()
    {
        return Err(Diagnostic::new(
            sc_grid::codes::LAYER_SIZE,
            format!(
                "the capacity has {} layers and {tiles} tiles, the route {layers} layers",
                free.layers().len()
            ),
        ));
    }
    let scale = f64::from(1_u32 << TRACK_FRAC_BITS);
    Ok((0..layers)
        .map(|l| {
            let mut o = LayerOcc::default();
            for t in 0..tiles {
                #[allow(clippy::cast_possible_truncation, reason = "below MAX_TILES")]
                let tile = t as u32;
                let n = f64::from(nominal.tracks(l, tile)) / scale;
                let f = f64::from(supply.tracks(l, tile)) / scale;
                let along = free.along(l, tile).max(1);
                #[allow(clippy::cast_precision_loss, reason = "a length in DBU")]
                let s = f64::from(demand.get(l, t)) / along as f64;
                #[allow(
                    clippy::cast_possible_truncation,
                    reason = "occupancy is stored in f32"
                )]
                {
                    o.tracks.push(n as f32);
                    o.supply.push((n - f).max(0.0) as f32);
                    o.signal.push(s as f32);
                }
            }
            o
        })
        .collect())
}

/// The expected capacitance and resistance of every routed net of `groute`, in net order.
/// `access(net, out)` pushes the pin access wires of a net: the tile and the length in um.
///
/// # Errors
/// The diagnostic of the parallel map (none today).
pub fn net_rcs(
    groute: &Groute,
    grid: &RouteGrid,
    field: &RateField,
    access: Access<'_>,
) -> Result<Vec<NetRc>, Diagnostic> {
    let n = &groute.nets;
    let chunks: Vec<usize> = (0..n.nets.len().div_ceil(NET_CHUNK)).collect();
    let layers = field.layers();
    let parts = try_map(&chunks, |_, &c| {
        let (lo, hi) = (c * NET_CHUNK, ((c + 1) * NET_CHUNK).min(n.nets.len()));
        let mut out = Vec::with_capacity(hi - lo);
        let mut acc = Vec::new();
        for k in lo..hi {
            let net = n.nets[k];
            let mut rc = NetRc {
                net,
                len_um: vec![0.0; layers.len()],
                ..NetRc::default()
            };
            for &(l, line, a, b) in &n.wires[n.wire_off[k] as usize..n.wire_off[k + 1] as usize] {
                let l = usize::from(l);
                let along = |i: u16| {
                    if grid.horizontal(l) {
                        grid.centre_x(i)
                    } else {
                        grid.centre_y(i)
                    }
                };
                let leg = Leg::new(u8::try_from(l).unwrap_or(u8::MAX), line, along(a), along(b));
                grid.walk(&leg, |t, len| {
                    #[allow(clippy::cast_precision_loss, reason = "a length in DBU")]
                    let um = len as f64 / 1000.0;
                    #[allow(clippy::cast_possible_truncation, reason = "below MAX_TILES")]
                    let tile = t as u32;
                    rc.c_ff += um * field.c_per_um(l, tile);
                    rc.r_kohm += um * layers[l].r_kohm_per_um;
                    rc.len_um[l] += um;
                });
            }
            for &(l, _, _) in &n.vias[n.via_off[k] as usize..n.via_off[k + 1] as usize] {
                rc.r_kohm += layers[usize::from(l)].via_up_kohm;
            }
            acc.clear();
            access(net, &mut acc);
            for &(t, um) in &acc {
                #[allow(clippy::cast_possible_truncation, reason = "below MAX_TILES")]
                let tile = t as u32;
                rc.c_ff += um * field.c_per_um(0, tile);
                rc.r_kohm += um * layers[0].r_kohm_per_um;
                rc.len_um[0] += um;
            }
            out.push(rc);
        }
        Ok(out)
    })?;
    Ok(parts.into_iter().flatten().collect())
}

/// The law of the run lengths of every layer of `groute` (between `GCell` centres, in um), for
/// the share of the wire of a layer that lies in runs long enough to carry the diagonal term to
/// its source (`sc_grid::rates::RateField::build`).
#[must_use]
pub fn run_laws(groute: &Groute, grid: &RouteGrid) -> Vec<sc_grid::rates::LengthLaw> {
    let mut lens: Vec<Vec<f64>> = vec![Vec::new(); groute.grid.layers.len()];
    for r in groute.routes() {
        for &(l, _, a, b) in r.wires {
            let l = usize::from(l);
            let centre = |i: u16| {
                if grid.horizontal(l) {
                    grid.centre_x(i)
                } else {
                    grid.centre_y(i)
                }
            };
            #[allow(clippy::cast_precision_loss, reason = "a length in DBU")]
            lens[l].push((centre(b) - centre(a)).abs() as f64 / 1000.0);
        }
    }
    lens.into_iter()
        .map(sc_grid::rates::LengthLaw::new)
        .collect()
}
