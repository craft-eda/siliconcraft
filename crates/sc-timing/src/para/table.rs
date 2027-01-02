//! The wire estimate from the extraction tables: the rates of every routing layer in every
//! tile ([`sc_grid::rates::RateField`]) priced on the geometry of a net.
//!
//! A net that has an estimated network (made from the stored global route, outside this
//! crate) is timed with it, when the pins are where the network was made for them. Every other
//! net, and a net whose cells moved, takes the Steiner tree of the timer with each edge priced
//! by the same rates on the lowest horizontal and the lowest vertical layer of the route, with
//! the via stacks of the pins and of the bends: the rule of `sc_route::wire_geom` for a net
//! with no stored wire, through the one function [`RateField::wire`].
//!
//! The networks are kept here and never in the design: a stored network of the design is an
//! extraction (`RcState::Stored`), an estimated one is `RcState::Estimated`, and an estimate
//! never takes the place of an extraction.
//!
//! The field takes 1000 database units to the um, as the stored route does.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use craft_api::diag::Diagnostic;
use craft_core::geom::{Point, Rect};
use craft_core::id::NetId;
use craft_db::RcNet;
use sc_grid::rates::RateField;

use crate::wire::NetPin;
use crate::wire::unit_rc::{UnitRc, Vias};

/// A router of single nets for the nets that have no valid network (an edited net, a net the
/// stored route does not have): the pins of the net in, its network out. The answer depends on
/// the pins and on what the source was made from alone, so any number of nets may be asked in
/// parallel. `None` is a net the source cannot route (a pin without a place, a failed route):
/// it takes the Steiner tree and is counted ([`TableCounts::trees`]).
pub trait RouteSource: Send + Sync + std::fmt::Debug {
    /// The network of a net with `pins` (the driver, then the sinks, as the timer has them).
    /// `net` is the net of the design the route replaces: its present route is left out of what
    /// the source sees (it goes away when the new one comes), so a net does not meet itself;
    /// `None` for a net that is no net of the design (a buffer splits it off), which meets the
    /// whole present demand unless the caller names the net it comes from.
    fn network(&self, net: Option<NetId>, pins: &[NetPin]) -> Option<Arc<RcNet>>;
}

/// How the nets of a table were served, since it was made.
#[derive(Debug, Default)]
pub struct TableCounts {
    /// Nets served by their network of the table.
    pub network: AtomicU64,
    /// Nets served by a route of the source.
    pub routed: AtomicU64,
    /// Nets with no network and no route: the Steiner tree priced by the tiles.
    pub trees: AtomicU64,
    /// Nets the source was asked for and could not route (a part of `trees`).
    pub failed: AtomicU64,
}

/// The wire estimate from the tables of a design: the rate field, the layers the trees of nets
/// with no global route run on, and the networks of the nets that have one.
#[derive(Clone, Debug)]
pub struct TableWire {
    field: Arc<RateField>,
    /// The lowest horizontal and the lowest vertical route layer, as indices of the field.
    layers: [usize; 2],
    /// Whether the nets of the clock network take the estimate too.
    clock: bool,
    /// The estimated network of each net by database net ID.
    nets: Vec<Option<Arc<RcNet>>>,
    /// The rates of the whole design, for a wire with no place.
    mean: UnitRc,
    /// The router of a net that has no valid network.
    source: Option<Arc<dyn RouteSource>>,
    /// The layers the route of the design really uses, for the rate of a wire with no place:
    /// layer, whether it runs horizontally, and its length in the route (any unit).
    mix: Vec<(usize, bool, f64)>,
    /// What the wire data of the table lacks.
    notes: Vec<Diagnostic>,
    counts: Arc<TableCounts>,
}

/// Two tables are the same only when they are one object: a new table is a new context of the
/// estimator.
impl PartialEq for TableWire {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
    }
}

impl TableWire {
    /// The estimate on `field`, whose layers `layers` (horizontal, vertical) are the lowest of
    /// each direction; `clock` lets the nets of the clock network take it; `nets` are the
    /// estimated networks by net ID.
    #[must_use]
    pub fn new(
        field: Arc<RateField>,
        layers: [usize; 2],
        clock: bool,
        nets: Vec<Option<Arc<RcNet>>>,
    ) -> Self {
        let mut t = TableWire {
            field,
            layers,
            clock,
            nets,
            source: None,
            mix: Vec::new(),
            notes: Vec::new(),
            counts: Arc::new(TableCounts::default()),
            mean: UnitRc {
                h: (0.0, 0.0),
                v: (0.0, 0.0),
                via: crate::wire::unit_rc::NO_VIA,
                sink_c: 0.0,
            },
        };
        let whole = t.field.grid().area();
        t.mean = t.mean_over(Some(whole));
        t
    }

    /// Whether a net on the clock unit (`clock`) takes the estimate.
    #[must_use]
    pub fn applies(&self, clock: bool) -> bool {
        self.clock || !clock
    }

    /// The via stacks: from the pin layer to each direction, and between them.
    fn vias(&self) -> Vias {
        let [h, v] = self.layers;
        Vias {
            pin: [self.field.pin_stack_kohm(h), self.field.pin_stack_kohm(v)],
            bend: self.field.stack_kohm(h, v),
            // The ends of the wires are those of each edge.
            pin_c: [self.field.pin_stack_ff(h), self.field.pin_stack_ff(v)],
            bend_c: self.field.stack_ff(h, v, [true; 2]),
            end_c: [0.0; 2],
        }
    }

    /// The unit RC to build a tree with: no rate per um (the rate of each edge is
    /// [`TableWire::edge`]) and the via stacks.
    #[must_use]
    pub fn tree_unit(&self) -> UnitRc {
        UnitRc {
            h: (0.0, 0.0),
            v: (0.0, 0.0),
            via: self.vias(),
            sink_c: 0.0,
        }
    }

    /// The resistance in kOhm and the capacitance in fF of the tree edge from `a` to `b`: the
    /// horizontal part on the lowest horizontal layer, then the vertical part on the lowest
    /// vertical layer, each priced by its tiles (the wire of `sc_route::wire_geom` for a net
    /// with no stored wire).
    #[must_use]
    pub fn edge(&self, from: Point, to: Point) -> (f64, f64) {
        let [hl, vl] = self.layers;
        let (ax, ay, bx, by) = (
            i64::from(from.x),
            i64::from(from.y),
            i64::from(to.x),
            i64::from(to.y),
        );
        let (mut res, mut cap) = (0.0, 0.0);
        let mut part = |layer: usize, horizontal: bool, fixed: i64, ends: (i64, i64)| {
            #[allow(clippy::cast_precision_loss, reason = "from length in DBU")]
            let long = (ends.0 - ends.1).abs() as f64 / 1000.0 >= self.field.source_min_um(layer);
            let seg = self
                .field
                .wire(layer, horizontal, fixed, ends, (long, true, true));
            res += seg.r_kohm;
            cap += seg.c_ff;
        };
        if ax != bx {
            part(hl, true, ay, (ax, bx));
        }
        if ay != by {
            part(vl, false, bx, (ay, by));
        }
        (res, cap)
    }

    /// The rates per um of the two directions over `over` (the mean of the tiles of the box on
    /// the lowest layer of each direction), the whole design when `None`: the rate of a wire
    /// that has no tree to price, a planning rate. The via stacks of the tree are in it.
    #[must_use]
    pub fn mean_unit(&self, over: Option<Rect>) -> UnitRc {
        match over {
            None => self.mean,
            Some(_) => self.mean_over(over),
        }
    }

    fn mean_over(&self, over: Option<Rect>) -> UnitRc {
        let grid = self.field.grid();
        let [ax, ay] = grid.axis();
        let area = over.unwrap_or_else(|| grid.area());
        let (i0, i1) = (ax.at(i64::from(area.lo.x)), ax.at(i64::from(area.hi.x)));
        let (j0, j1) = (ay.at(i64::from(area.lo.y)), ay.at(i64::from(area.hi.y)));
        #[allow(clippy::cast_precision_loss, reason = "a count of tiles")]
        let count = ((i1 - i0 + 1) * (j1 - j0 + 1)) as f64;
        // The mean capacitance of a layer over the tiles of the box.
        let c_mean = |layer: usize| -> f64 {
            let mut c = 0.0_f64;
            for j in j0..=j1 {
                for i in i0..=i1 {
                    #[allow(clippy::cast_possible_truncation, reason = "below MAX_TILES")]
                    let tile = grid.index(i, j) as u32;
                    c += self.field.c_per_um(layer, tile);
                }
            }
            c / count.max(1.0)
        };
        let layers = self.field.layers();
        // The layers of a direction with their weights: by length in the route, else the
        // lowest layer of the direction.
        let rate = |lowest: usize, horizontal: bool| -> (f64, f64) {
            let used: Vec<(usize, f64)> = self
                .mix
                .iter()
                .filter(|m| m.1 == horizontal && m.2 > 0.0)
                .map(|m| (m.0, m.2))
                .collect();
            let total: f64 = used.iter().map(|u| u.1).sum();
            if used.is_empty() || total <= 0.0 {
                return (layers[lowest].r_kohm_per_um, c_mean(lowest));
            }
            used.iter().fold((0.0, 0.0), |a, &(l, w)| {
                (
                    a.0 + w / total * layers[l].r_kohm_per_um,
                    a.1 + w / total * c_mean(l),
                )
            })
        };
        let [hl, vl] = self.layers;
        UnitRc {
            h: rate(hl, true),
            v: rate(vl, false),
            via: self.vias(),
            sink_c: 0.0,
        }
    }

    /// The estimated network of `net` when it was made for `pins`: every cell pin has its node
    /// at the place of the pin and every port a node without a pin at its place, and no node
    /// stands for a pin the net no longer has. A moved cell, an added or a removed pin gives
    /// `None` (the net takes the tree).
    #[must_use]
    pub fn network(&self, net: NetId, pins: &[NetPin]) -> Option<Arc<RcNet>> {
        if let Some(rc) = self.stored_network(net, pins) {
            self.counts.network.fetch_add(1, Ordering::Relaxed);
            return Some(rc);
        }
        self.route(Some(net), pins)
    }

    /// Whether the table has a source for the nets with no network.
    #[must_use]
    pub fn has_source(&self) -> bool {
        self.source.is_some()
    }

    /// The route of the source for a net with `pins` (`origin`: the net of the design whose
    /// present route goes away, see [`RouteSource::network`]); counted as served by the source,
    /// or as failed. `None` without a source or when it cannot route the net.
    #[must_use]
    pub fn route(&self, origin: Option<NetId>, pins: &[NetPin]) -> Option<Arc<RcNet>> {
        let source = self.source.as_ref()?;
        if let Some(rc) = source.network(origin, pins) {
            self.counts.routed.fetch_add(1, Ordering::Relaxed);
            return Some(rc);
        }
        self.counts.failed.fetch_add(1, Ordering::Relaxed);
        None
    }

    /// The network of the table for `net`, when it was made for `pins`.
    fn stored_network(&self, net: NetId, pins: &[NetPin]) -> Option<Arc<RcNet>> {
        let rc = self.nets.get(net.index())?.as_ref()?;
        let mut by_pin: Vec<(u32, Point)> = rc
            .nodes
            .iter()
            .filter_map(|n| n.pin.map(|p| (p.raw(), n.at)))
            .collect();
        by_pin.sort_unstable_by_key(|e| e.0);
        let cells = pins.iter().filter(|p| !p.port).count();
        if by_pin.len() != cells {
            return None;
        }
        for p in pins {
            let at = p.at?;
            let ok = if p.port {
                rc.nodes.iter().any(|n| n.pin.is_none() && n.at == at)
            } else {
                by_pin
                    .binary_search_by_key(&p.id, |e| e.0)
                    .is_ok_and(|i| by_pin[i].1 == at)
            };
            if !ok {
                return None;
            }
        }
        Some(Arc::clone(rc))
    }

    /// The same estimate with no network and no source: every net takes the tree priced by the
    /// tiles.
    #[must_use]
    pub fn trees_only(&self) -> TableWire {
        TableWire {
            nets: Vec::new(),
            source: None,
            counts: Arc::new(TableCounts::default()),
            ..self.clone()
        }
    }

    /// The same estimate with `source` for the nets whose network is missing or no longer
    /// valid.
    #[must_use]
    pub fn with_source(self, source: Arc<dyn RouteSource>) -> TableWire {
        TableWire {
            source: Some(source),
            counts: Arc::new(TableCounts::default()),
            ..self
        }
    }

    /// The same estimate whose rate for a wire with no place (a planning rate, a wire with no
    /// tree) is the mean over the layers the route of the design uses, each layer by its length
    /// in the route and within its direction, in place of the lowest layer of each direction.
    /// `mix` lists the layer, whether it runs horizontally and its length in the route.
    #[must_use]
    pub fn with_layer_mix(mut self, mix: Vec<(usize, bool, f64)>) -> TableWire {
        self.mix = mix;
        let whole = self.field.grid().area();
        self.mean = self.mean_over(Some(whole));
        self
    }

    /// The same estimate with the warnings `notes` about its wire data, which a timer on it passes on.
    #[must_use]
    pub fn with_notes(mut self, notes: Vec<Diagnostic>) -> TableWire {
        self.notes = notes;
        self
    }

    /// The warnings about the wire data.
    #[must_use]
    pub fn notes(&self) -> &[Diagnostic] {
        &self.notes
    }

    /// The same estimate with the networks of the nets for which `keep` is false dropped.
    #[must_use]
    pub fn without_networks(&self, keep: impl Fn(NetId) -> bool) -> TableWire {
        let nets = self
            .nets
            .iter()
            .enumerate()
            .map(|(i, n)| {
                n.as_ref()
                    .filter(|_| u32::try_from(i).is_ok_and(|i| keep(NetId::new(i))))
                    .cloned()
            })
            .collect();
        TableWire {
            nets,
            counts: Arc::new(TableCounts::default()),
            ..self.clone()
        }
    }

    /// How the nets were served so far.
    #[must_use]
    pub fn counts(&self) -> &TableCounts {
        &self.counts
    }

    /// Counts a net served by the Steiner tree.
    pub(crate) fn count_tree(&self) {
        self.counts.trees.fetch_add(1, Ordering::Relaxed);
    }

    /// The number of nets that have an estimated network.
    #[must_use]
    pub fn network_count(&self) -> usize {
        self.nets.iter().filter(|n| n.is_some()).count()
    }

    /// The field.
    #[must_use]
    pub fn field(&self) -> &RateField {
        &self.field
    }
}
