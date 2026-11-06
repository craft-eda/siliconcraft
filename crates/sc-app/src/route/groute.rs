//! The `groute` extension: the stored global route of `route.global`.
//!
//! Two sections, each a format byte and a canonical postcard encoding:
//! - `groute.grid`: the grid cell boundaries per axis in DBU, the routing layers (name and
//!   direction) and the pin layer as an index into them;
//! - `groute.nets`: per routed net (by net row, ascending) its wires (layer, row or column,
//!   first and last grid cell, from grid cell centre to grid cell centre), its vias (lower layer, grid cell)
//!   and the grid cells of its pins, as offsets into three lists.
//!
//! Compaction renumbers the nets and drops the route of a net it drops. Every command that
//! changes a net or moves a cell invalidates the fact `global_routed`, so a stale route is
//! never read as current: `io.write_guides` requires the fact.

use std::sync::Arc;

use sc_core::id::DpRegionId;
use sc_db::checkpoint::{CheckpointError, ElemKind, RawSection, SectionDoc};
use sc_db::{Column, ExtReader, Extension, ExtensionDef};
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
}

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
            doc: "A format byte (1), then the postcard encoding of the GCell boundaries along x and y in DBU, the routing layers (name, horizontal) and the pin layer as an index into them. The reader checks the format byte, the canonical form, at least one GCell per axis with ascending boundaries, at most 65535 GCells per axis, at least one layer and at most 255.",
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
            grid: decode(grid)?,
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
    let v = Groute::from_bytes(&grid, &nets).map_err(|e| r.malformed("groute.nets", &e))?;
    Ok(Arc::new(v))
}

fn section(name: &'static str, bytes: Vec<u8>) -> RawSection<'static> {
    let mut col: Column<u8> = Column::new();
    for b in bytes {
        col.push(b);
    }
    RawSection {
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

    fn retained_is_immutable(&self) -> bool {
        true
    }

    fn account_retained(
        &self,
        a: &mut sc_db::accounting::Accounting,
    ) -> Result<(), sc_db::accounting::AccountingError> {
        a.vec(&self.grid.xs)?;
        a.vec(&self.grid.ys)?;
        a.vec(&self.grid.layers)?;
        for l in &self.grid.layers {
            a.visit()?;
            a.string(&l.name)?;
        }
        let n = &self.nets;
        a.vec(&n.nets)?;
        a.vec(&n.wire_off)?;
        a.vec(&n.via_off)?;
        a.vec(&n.pin_off)?;
        a.vec(&n.wires)?;
        a.vec(&n.vias)?;
        a.vec(&n.pins)?;
        Ok(())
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

    fn remap(&self, map: &sc_db::Remap) -> Option<Arc<dyn Extension>> {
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
    fn compaction_renumbers_and_drops_nets() {
        let g = sample();
        let map = sc_db::Remap {
            nets: vec![None, None, None, Some(sc_core::id::NetId::new(1))],
            ..sc_db::Remap::default()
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
