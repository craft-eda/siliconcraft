//! The `groute` extension: the stored global route of `route.global`.
//!
//! Two sections, each a format byte and a canonical postcard encoding:
//! - `groute.grid`: the grid cell boundaries per axis in DBU, the routing layers (name and
//!   direction), the pin layer as an index into them and, for a route of `route.global`, the
//!   inputs of the capacity the router planned on (`GrouteCapacity`);
//! - `groute.nets`: per routed net (by net row, ascending) its wires (layer, row or column,
//!   first and last grid cell, from grid cell centre to grid cell centre), its vias (lower layer, grid cell)
//!   and the grid cells of its pins, as offsets into three lists.
//!
//! Compaction renumbers the nets and drops the route of a net it drops. Every command that
//! changes a net or moves a cell invalidates the fact `global_routed`, so a stale route is
//! never read as current: `io.write_guides` requires the fact.

use std::sync::Arc;

use craft_core::id::DpRegionId;
use craft_db::checkpoint::{CheckpointError, ElemKind, RawSection, SectionDoc};
use craft_db::{Column, ExtReader, Extension, ExtensionDef};
use serde::{Deserialize, Serialize};

/// The first byte of each section: the layout of the bytes that follow. A change of the layout
/// of an existing field bumps it.
pub const FORMAT: u8 = 1;

/// A routing layer of the grid.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct GrouteLayer {
    /// The library name.
    pub name: String,
    /// True for horizontal wires.
    pub horizontal: bool,
}

/// The inputs of the capacity of a step beyond the design, as `route.estimate` and `route.global`
/// read them (`sc_route::host::usable_capacity`): with the design they give the capacity the
/// router planned on again. Floats are stored by their bits, so the value is exact.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct GrouteCapacity {
    /// The side of a `GCell` in microns before merging, as bits.
    pub tile_um: u64,
    /// The lowest routing layer of the step.
    pub min_layer: String,
    /// The highest routing layer of the step.
    pub max_layer: String,
    /// `route.estimate.coarsen`.
    pub coarsen: i64,
    /// `route.estimate.reserve_max`, `reserve_min`, `reserve_mid`, `reserve_slope` and
    /// `reserve_rudy_weight`, as bits.
    pub reserve: [u64; 5],
    /// `route.estimate.reserve_layers`.
    pub reserve_layers: Vec<String>,
    /// A digest of the capacity the router planned on ([`capacity_digest`]): the free tracks of
    /// every `GCell` on every layer of its edge view. The capacity made again from the design must
    /// give the same digest, or the design changed after the route (a cell, a macro, a blockage or
    /// special wiring).
    pub digest: [u8; 32],
}

/// The digest of an edge view `cap`: BLAKE3 over the number of layers and `GCell`s and the free
/// tracks of each layer in `GCell` order (little endian). The grid is checked on its own.
#[must_use]
pub fn capacity_digest(cap: &sc_grid::capacity::CapacityMap) -> [u8; 32] {
    let mut h = blake3::Hasher::new();
    h.update(&(cap.layers().len() as u64).to_le_bytes());
    h.update(&(cap.grid().len() as u64).to_le_bytes());
    for l in cap.layers() {
        for t in &l.tracks {
            h.update(&t.to_le_bytes());
        }
    }
    *h.finalize().as_bytes()
}

impl GrouteCapacity {
    /// The inputs of a step with the layer range and the grid side it was given and the knobs.
    #[must_use]
    pub fn of(
        tile_um: f64,
        min_layer: &str,
        max_layer: &str,
        k: &crate::RouteEstimateKnobs,
        digest: [u8; 32],
    ) -> Self {
        let r = crate::host::reserve_params(k);
        GrouteCapacity {
            tile_um: tile_um.to_bits(),
            min_layer: min_layer.to_owned(),
            max_layer: max_layer.to_owned(),
            coarsen: k.coarsen,
            reserve: [r.max, r.min, r.mid, r.slope, r.rudy_weight].map(f64::to_bits),
            reserve_layers: r.layers,
            digest,
        }
    }

    /// The side of a `GCell` in microns before merging.
    #[must_use]
    pub fn tile_um(&self) -> f64 {
        f64::from_bits(self.tile_um)
    }

    /// The reserve settings.
    #[must_use]
    pub fn reserve(&self) -> sc_grid::usable::ReserveParams {
        let [max, min, mid, slope, rudy_weight] = self.reserve.map(f64::from_bits);
        sc_grid::usable::ReserveParams {
            max,
            min,
            mid,
            slope,
            rudy_weight,
            layers: self.reserve_layers.clone(),
        }
    }
}

/// The value of `groute.grid`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
pub struct GrouteGrid {
    /// The grid cell boundaries along x in DBU, ascending: one more than the columns.
    pub xs: Vec<i64>,
    /// The grid cell boundaries along y in DBU, ascending: one more than the rows.
    pub ys: Vec<i64>,
    /// The routing layers, lowest first.
    pub layers: Vec<GrouteLayer>,
    /// The layer of the pins as an index into the layers (below 0 under the lowest).
    pub pin_layer: i32,
    /// What the capacity of the router was built from; none for a route read from guides.
    pub capacity: Option<GrouteCapacity>,
}

/// The nets per task of [`Groute::demand`].
const NET_CHUNK: usize = 1024;

/// A wire: layer, row (horizontal layer) or column, first and last grid cell along it.
pub type GWire = (u8, u16, u16, u16);
/// A via: lower layer, column, row.
pub type GViaRow = (u8, u16, u16);

/// The value of `groute.nets`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
pub struct GrouteNets {
    /// The net rows with a route, ascending.
    pub nets: Vec<u32>,
    /// Offsets into `wires`, `vias` and `pins`: one more than the nets each, from 0.
    pub wire_off: Vec<u32>,
    /// Offsets into `vias`.
    pub via_off: Vec<u32>,
    /// Offsets into `pins`.
    pub pin_off: Vec<u32>,
    /// The wires.
    pub wires: Vec<GWire>,
    /// The vias.
    pub vias: Vec<GViaRow>,
    /// The grid cells of the pins (column, row), without repeats.
    pub pins: Vec<(u16, u16)>,
}

/// The stored global route.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Groute {
    /// The grid.
    pub grid: GrouteGrid,
    /// The routes.
    pub nets: GrouteNets,
}

/// One routed net of a [`Groute`].
#[derive(Clone, Copy, Debug)]
pub struct NetRoute<'a> {
    /// The net row.
    pub net: u32,
    /// The wires.
    pub wires: &'a [GWire],
    /// The vias.
    pub vias: &'a [GViaRow],
    /// The pin grid cells.
    pub pins: &'a [(u16, u16)],
}

/// The extension definition.
pub static GROUTE: ExtensionDef = ExtensionDef {
    name: "groute",
    about: "The global route of `route.global`: the GCell grid and, per routed net, its wires, vias and pin GCells in GCell coordinates.",
    sections: &[
        SectionDoc {
            name: "groute.grid",
            kind: ElemKind::U8,
            doc: "A format byte (1), then the postcard encoding of the GCell boundaries along x and y in DBU, the routing layers (name, horizontal), the pin layer as an index into them and, for a route of `route.global`, the inputs of its capacity (the side of a GCell, the layer range, the coarsening and the reserve settings; none for a route read from guides). The reader checks the format byte, the canonical form, at least one GCell per axis with ascending boundaries, at most 65535 GCells per axis, at least one layer and at most 255.",
        },
        SectionDoc {
            name: "groute.nets",
            kind: ElemKind::U8,
            doc: "A format byte (1), then the postcard encoding of the routed net rows (ascending), the offsets of each net into the wires, vias and pin GCells, the wires (layer, row or column, first and last GCell, first below last), the vias (lower layer, column, row) and the pin GCells (column, row). The reader checks the format byte, the canonical form, that the offsets start at 0, ascend and end at the list lengths, and that every layer and GCell is inside the grid.",
        },
    ],
    load,
};

fn encode<T: Serialize>(v: &T) -> Result<Vec<u8>, postcard::Error> {
    let mut out = vec![FORMAT];
    out.extend(postcard::to_stdvec(v)?);
    Ok(out)
}

fn decode<T: Serialize + for<'de> Deserialize<'de>>(bytes: &[u8]) -> Result<T, String> {
    let Some((&format, body)) = bytes.split_first() else {
        return Err("does not decode: it is empty".to_owned());
    };
    if format != FORMAT {
        return Err(format!("has an unknown global route format {format}"));
    }
    let (v, rest) =
        postcard::take_from_bytes::<T>(body).map_err(|e| format!("does not decode: {e}"))?;
    if !rest.is_empty() {
        return Err("is not in canonical form".to_owned());
    }
    let again = encode(&v).map_err(|e| format!("does not encode: {e}"))?;
    if again[1..] != *body {
        return Err("is not in canonical form".to_owned());
    }
    Ok(v)
}

fn offsets(off: &[u32], nets: usize, len: usize, what: &str) -> Result<(), String> {
    if off.len() != nets + 1
        || off.first() != Some(&0)
        || off.last().map(|&v| v as usize) != Some(len)
        || off.windows(2).any(|w| w[0] > w[1])
    {
        return Err(format!("has bad {what} offsets"));
    }
    Ok(())
}

impl Groute {
    /// The bytes of the two sections.
    ///
    /// # Errors
    /// The postcard error, which cannot happen for these types.
    pub fn to_bytes(&self) -> Result<(Vec<u8>, Vec<u8>), postcard::Error> {
        Ok((encode(&self.grid)?, encode(&self.nets)?))
    }

    /// Decodes the two sections; they must be canonical and valid.
    ///
    /// # Errors
    /// What is wrong with the bytes.
    pub fn from_bytes(grid: &[u8], nets: &[u8]) -> Result<Groute, String> {
        let g = Groute {
            grid: decode(grid).map_err(|e| {
                if decode::<GridBefore>(grid).is_ok() {
                    OLD_GRID.to_owned()
                } else {
                    e
                }
            })?,
            nets: decode(nets)?,
        };
        g.validate()?;
        Ok(g)
    }

    /// Checks the value.
    ///
    /// # Errors
    /// The first rule that fails.
    pub fn validate(&self) -> Result<(), String> {
        let g = &self.grid;
        for (axis, e) in [("x", &g.xs), ("y", &g.ys)] {
            if e.len() < 2
                || e.len() > usize::from(u16::MAX) + 1
                || e.windows(2).any(|w| w[0] >= w[1])
            {
                return Err(format!("has bad GCell boundaries along {axis}"));
            }
        }
        if g.layers.is_empty() || g.layers.len() > 255 {
            return Err("has a bad layer count".to_owned());
        }
        let n = &self.nets;
        if n.nets.windows(2).any(|w| w[0] >= w[1]) {
            return Err("has nets out of order".to_owned());
        }
        let k = n.nets.len();
        offsets(&n.wire_off, k, n.wires.len(), "wire")?;
        offsets(&n.via_off, k, n.vias.len(), "via")?;
        offsets(&n.pin_off, k, n.pins.len(), "pin")?;
        let (nx, ny) = (g.xs.len() - 1, g.ys.len() - 1);
        let nl = g.layers.len();
        for &(l, line, lo, hi) in &n.wires {
            let l = usize::from(l);
            if l >= nl || lo >= hi {
                return Err("has a bad wire".to_owned());
            }
            let (lines, along) = if g.layers[l].horizontal {
                (ny, nx)
            } else {
                (nx, ny)
            };
            if usize::from(line) >= lines || usize::from(hi) >= along {
                return Err("has a wire outside the grid".to_owned());
            }
        }
        for &(l, x, y) in &n.vias {
            if usize::from(l) + 1 >= nl || usize::from(x) >= nx || usize::from(y) >= ny {
                return Err("has a via outside the grid".to_owned());
            }
        }
        for &(x, y) in &n.pins {
            if usize::from(x) >= nx || usize::from(y) >= ny {
                return Err("has a pin GCell outside the grid".to_owned());
            }
        }
        Ok(())
    }

    /// The grid of the router for this route over the capacity `cap` (the edge view the router
    /// planned on, see `sc_grid::capacity::CapacityMap::edges`), or, without one, over a
    /// capacity of no tracks at all, which gives the demand and nothing to divide it by.
    ///
    /// # Errors
    /// `GRD0002` for a grid the route does not describe, `GRD0007` and `RTE0001` to `RTE0003`
    /// from the grid of the router (a capacity of another size, too many columns, no layer of a
    /// direction).
    pub fn route_grid(
        &self,
        cap: Option<sc_grid::capacity::CapacityMap>,
    ) -> Result<crate::RouteGrid, craft_api::diag::Diagnostic> {
        let cap = if let Some(c) = cap {
            c
        } else {
            let to = |v: &[i64]| -> Vec<craft_core::geom::Dbu> {
                v.iter()
                    .map(|x| {
                        craft_core::geom::Dbu::try_from(*x).unwrap_or(craft_core::geom::Dbu::MAX)
                    })
                    .collect()
            };
            let grid = sc_grid::TileGrid::from_edges(&to(&self.grid.xs), &to(&self.grid.ys))?;
            let tiles = grid.len();
            let layers = self
                .grid
                .layers
                .iter()
                .enumerate()
                .map(|(l, x)| sc_grid::capacity::LayerMap {
                    id: craft_core::id::LayerId::new(u32::try_from(l).unwrap_or(u32::MAX)),
                    horizontal: x.horizontal,
                    tracks: vec![0; tiles],
                    track_count: 0,
                    total_dbu: 0,
                    blocked_dbu: 0,
                })
                .collect();
            sc_grid::capacity::CapacityMap::from_layers(grid, layers)?
        };
        crate::RouteGrid::from_edges(cap)
    }

    /// The demand of the stored wires per layer and `GCell` (the edge into the `GCell`, as the
    /// router counts it: one `GCell` length per crossed edge, `RouteGrid::walk`), the same
    /// numbers `route.global` ends with. Nets are summed in parallel into the atomic map of the
    /// router, so the result does not depend on the thread count; memory is the map, 4 bytes
    /// per `GCell` and layer.
    ///
    /// # Errors
    /// `RTE0005` when a `GCell` holds more than 2^32 - 1 DBU on a layer.
    pub fn demand(
        &self,
        grid: &crate::RouteGrid,
    ) -> Result<crate::grid::DemandMap, craft_api::diag::Diagnostic> {
        let n = &self.nets;
        let map = crate::grid::DemandMap::new(grid.layers(), grid.tiles().len());
        let chunks: Vec<usize> = (0..n.nets.len().div_ceil(NET_CHUNK)).collect();
        craft_kernel::try_map(&chunks, |_, &c| {
            let (lo, hi) = (c * NET_CHUNK, ((c + 1) * NET_CHUNK).min(n.nets.len()));
            for &(l, line, a, b) in &n.wires[n.wire_off[lo] as usize..n.wire_off[hi] as usize] {
                let along = |i: u16| {
                    if grid.horizontal(usize::from(l)) {
                        grid.centre_x(i)
                    } else {
                        grid.centre_y(i)
                    }
                };
                let leg = crate::grid::Leg::new(l, line, along(a), along(b));
                grid.walk(&leg, |t, len| map.add(usize::from(l), t, len));
            }
            Ok(())
        })?;
        map.check()?;
        Ok(map)
    }

    /// The routed nets, in net order.
    pub fn routes(&self) -> impl Iterator<Item = NetRoute<'_>> {
        let n = &self.nets;
        (0..n.nets.len()).map(move |k| {
            let r = |off: &[u32]| off[k] as usize..off[k + 1] as usize;
            NetRoute {
                net: n.nets[k],
                wires: &n.wires[r(&n.wire_off)],
                vias: &n.vias[r(&n.via_off)],
                pins: &n.pins[r(&n.pin_off)],
            }
        })
    }

    /// Appends the route of `net` (rows ascending across calls).
    pub fn push(&mut self, net: u32, wires: &[GWire], vias: &[GViaRow], pins: &[(u16, u16)]) {
        let n = &mut self.nets;
        if n.wire_off.is_empty() {
            n.wire_off.push(0);
            n.via_off.push(0);
            n.pin_off.push(0);
        }
        n.nets.push(net);
        n.wires.extend_from_slice(wires);
        n.vias.extend_from_slice(vias);
        n.pins.extend_from_slice(pins);
        let o = |v: usize| u32::try_from(v).unwrap_or(u32::MAX);
        n.wire_off.push(o(n.wires.len()));
        n.via_off.push(o(n.vias.len()));
        n.pin_off.push(o(n.pins.len()));
    }

    /// An empty route list over `grid`, with its offsets started.
    #[must_use]
    pub fn new(grid: GrouteGrid) -> Groute {
        Groute {
            grid,
            nets: GrouteNets {
                wire_off: vec![0],
                via_off: vec![0],
                pin_off: vec![0],
                ..GrouteNets::default()
            },
        }
    }
}

/// What a `groute.grid` written before the capacity inputs says when it is loaded.
pub const OLD_GRID: &str = "was written before the capacity inputs; run route.global again";

/// The section a load error is about: `groute.grid` for an old grid, else `groute.nets`.
fn section_of(error: &str) -> &'static str {
    if error == OLD_GRID {
        "groute.grid"
    } else {
        "groute.nets"
    }
}

/// The grid section as it was before the capacity inputs.
#[derive(Serialize, Deserialize)]
struct GridBefore {
    xs: Vec<i64>,
    ys: Vec<i64>,
    layers: Vec<GrouteLayer>,
    pin_layer: i32,
}

fn load(r: &ExtReader<'_>) -> Result<Arc<dyn Extension>, CheckpointError> {
    let grid: Vec<u8> = r
        .column("groute.grid", Some::<u8>)?
        .iter()
        .copied()
        .collect();
    let nets: Vec<u8> = r
        .column("groute.nets", Some::<u8>)?
        .iter()
        .copied()
        .collect();
    let v = Groute::from_bytes(&grid, &nets).map_err(|e| r.malformed(section_of(&e), &e))?;
    Ok(Arc::new(v))
}

fn section(name: &'static str, bytes: Vec<u8>) -> RawSection<'static> {
    let mut col: Column<u8> = Column::new();
    for b in bytes {
        col.push(b);
    }
    RawSection {
        stored: None,
        name,
        kind: ElemKind::U8,
        rows: u64::from(col.len()),
        chunk: Box::new(move |i| col.chunk(i).to_vec()),
    }
}

impl Extension for Groute {
    fn def(&self) -> &'static ExtensionDef {
        &GROUTE
    }

    fn sections(&self) -> Result<Vec<RawSection<'_>>, CheckpointError> {
        let (g, n) = self.to_bytes().map_err(|e| CheckpointError::Malformed {
            what: format!("the global route does not encode: {e}"),
        })?;
        Ok(vec![section("groute.grid", g), section("groute.nets", n)])
    }

    fn content_eq(&self, other: &dyn Extension) -> bool {
        other.downcast_ref::<Groute>().is_some_and(|o| self == o)
    }

    fn retag(&self, _: DpRegionId, _: Option<DpRegionId>) -> Option<Arc<dyn Extension>> {
        None
    }

    fn dp_region_modules(&self, _: DpRegionId) -> Vec<u32> {
        Vec::new()
    }

    fn dp_region_tag_end(&self) -> u32 {
        0
    }

    fn remap(&self, map: &craft_db::Remap) -> Option<Arc<dyn Extension>> {
        let mut out = Groute::new(self.grid.clone());
        let mut moved: Vec<(u32, NetRoute<'_>)> = self
            .routes()
            .filter_map(|r| {
                let to = map.nets.get(r.net as usize).copied().flatten()?;
                Some((to.raw(), r))
            })
            .collect();
        moved.sort_by_key(|x| x.0);
        for (to, r) in moved {
            out.push(to, r.wires, r.vias, r.pins);
        }
        Some(Arc::new(out))
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::many_single_char_names,
        reason = "test code"
    )]

    use super::*;

    fn sample() -> Groute {
        let mut g = Groute::new(GrouteGrid {
            xs: vec![0, 100, 200, 300],
            ys: vec![0, 100, 200],
            layers: vec![
                GrouteLayer {
                    name: "met1".into(),
                    horizontal: true,
                },
                GrouteLayer {
                    name: "met2".into(),
                    horizontal: false,
                },
            ],
            pin_layer: -1,
            capacity: None,
        });
        g.push(0, &[(0, 0, 0, 2)], &[], &[(0, 0), (2, 0)]);
        g.push(
            3,
            &[(0, 1, 0, 1), (1, 1, 0, 1)],
            &[(0, 1, 1)],
            &[(0, 1), (1, 0)],
        );
        g
    }

    #[test]
    fn the_record_round_trips_and_rejects_bad_bytes() {
        let g = sample();
        g.validate().unwrap();
        let (a, b) = g.to_bytes().unwrap();
        assert_eq!(Groute::from_bytes(&a, &b).unwrap(), g);
        let mut bad = b.clone();
        bad[0] = 9;
        assert!(
            Groute::from_bytes(&a, &bad)
                .unwrap_err()
                .contains("unknown global route format 9")
        );
        let mut extra = b.clone();
        extra.push(0);
        assert_eq!(
            Groute::from_bytes(&a, &extra).unwrap_err(),
            "is not in canonical form"
        );
        // A wire past the last column.
        let mut w = g.clone();
        w.nets.wires[0].3 = 3;
        let (a2, b2) = w.to_bytes().unwrap();
        assert_eq!(
            Groute::from_bytes(&a2, &b2).unwrap_err(),
            "has a wire outside the grid"
        );
        // A via from the top layer.
        let mut v = g.clone();
        v.nets.vias[0].0 = 1;
        assert_eq!(v.validate().unwrap_err(), "has a via outside the grid");
        let mut o = g;
        o.nets.via_off[1] = 2;
        assert_eq!(o.validate().unwrap_err(), "has bad via offsets");
    }

    #[test]
    fn a_grid_from_before_the_capacity_inputs_says_so_and_names_its_section() {
        let g = sample();
        let (_, nets) = g.to_bytes().unwrap();
        let old = encode(&GridBefore {
            xs: g.grid.xs.clone(),
            ys: g.grid.ys.clone(),
            layers: g.grid.layers.clone(),
            pin_layer: g.grid.pin_layer,
        })
        .unwrap();
        let e = Groute::from_bytes(&old, &nets).unwrap_err();
        assert_eq!(
            e,
            "was written before the capacity inputs; run route.global again"
        );
        assert_eq!(section_of(&e), "groute.grid");
        // Any other fault is about the nets, and garbage is not mistaken for an old grid.
        assert_eq!(section_of("has a bad wire"), "groute.nets");
        assert_ne!(Groute::from_bytes(&[9, 9], &nets).unwrap_err(), OLD_GRID);
    }

    #[test]
    fn the_digest_follows_every_free_track_of_every_layer() {
        let cap = |tracks: Vec<u32>| {
            let grid = sc_grid::TileGrid::from_edges(&[0, 10, 20], &[0, 10]).unwrap();
            let layer = |id: u32, t: Vec<u32>| sc_grid::capacity::LayerMap {
                id: craft_core::id::LayerId::new(id),
                horizontal: id == 0,
                tracks: t,
                track_count: 0,
                total_dbu: 0,
                blocked_dbu: 0,
            };
            sc_grid::capacity::CapacityMap::from_layers(
                grid,
                vec![layer(0, tracks), layer(1, vec![256, 256])],
            )
            .unwrap()
        };
        let a = capacity_digest(&cap(vec![256, 512]));
        assert_eq!(a, capacity_digest(&cap(vec![256, 512])));
        assert_ne!(a, capacity_digest(&cap(vec![256, 511])), "one track");
        assert_ne!(a, capacity_digest(&cap(vec![512, 256])), "the order");
    }

    #[test]
    fn compaction_renumbers_and_drops_nets() {
        let g = sample();
        let map = craft_db::Remap {
            nets: vec![None, None, None, Some(craft_core::id::NetId::new(1))],
            ..craft_db::Remap::default()
        };
        let r = g.remap(&map).unwrap();
        let r = r.downcast_ref::<Groute>().unwrap();
        let routes: Vec<_> = r
            .routes()
            .map(|x| (x.net, x.wires.len(), x.vias.len()))
            .collect();
        assert_eq!(routes, vec![(1, 2, 1)]);
        r.validate().unwrap();
    }
}
