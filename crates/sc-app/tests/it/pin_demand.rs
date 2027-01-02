//! The pin accesses as static demand of the usable capacity, on the 20-cell sky130 DEF: which
//! pins are charged, where, and that the charge does not depend on the coarsening.

#![allow(clippy::unwrap_used, reason = "test code")]

use std::sync::Arc;

use craft_api::knob::Knobs as _;
use craft_kernel::Job;
use sc_grid::capacity::TRACK_FRAC_BITS;
use sc_grid::congestion::{PlacedView, Point2};
use sc_grid::reserve::{PIN_ACCESS_UNIT, pin_counts};
use sc_grid::usable::{Capacity, ReserveParams, UsableParams, usable_capacity};
use sc_place::model::{PinOrigin, PlaceModel};
use sc_place::source::SharedView;
use serde_json::json;

use crate::timing_driven::{new_ctx, run, sclib, standard};

/// No net at all: the capacity before any pin.
struct NoPins;

impl PlacedView for NoPins {
    fn net_count(&self) -> usize {
        0
    }

    fn pins(&self, _net: usize, out: &mut Vec<craft_core::geom::Point>) {
        out.clear();
    }

    fn pins_doubled(&self, _net: usize, out: &mut Vec<Point2>) {
        out.clear();
    }
}

fn placed() -> craft_kernel::Ctx {
    let reg = standard();
    let mut ctx = new_ctx();
    for d in sc_route::RouteEstimateKnobs::defs() {
        ctx.env.knobs.insert(d.name, d.default);
    }
    run(
        &reg,
        "lib.load",
        &mut ctx,
        json!({"corner": "tt", "sclib": [sclib(&reg)]}),
    )
    .unwrap();
    let def =
        std::path::Path::new(crate::manifest_dir()).join("../sc-io/testdata/def/sky130_flat.def");
    run(
        &reg,
        "io.read_placed_def",
        &mut ctx,
        json!({"def": def.display().to_string()}),
    )
    .unwrap();
    ctx
}

fn capacity(
    ctx: &craft_kernel::Ctx,
    model: &Arc<PlaceModel>,
    none: bool,
    coarsen: i64,
) -> Capacity {
    let snap = ctx.db.snapshot();
    let reserve = ReserveParams {
        max: 1.0,
        min: 1.0,
        mid: 0.5,
        slope: 4.0,
        rudy_weight: 1.0,
        layers: Vec::new(),
    };
    let p = UsableParams {
        tile_um: 6.9,
        min_layer: "met1",
        max_layer: "met5",
        coarsen,
        reserve: &reserve,
        pin_note: false,
    };
    let job = Job::new(None);
    let view = SharedView(Arc::clone(model));
    let no_pins = NoPins;
    let view: &dyn PlacedView = if none { &no_pins } else { &view };
    usable_capacity(&snap.design, view, model.dbu_per_um, &p, &job, &mut |_| {})
        .unwrap_or_else(|_| panic!("the capacity of the fixture"))
}

fn model(ctx: &craft_kernel::Ctx) -> Arc<PlaceModel> {
    let (m, _) = PlaceModel::build(&ctx.db.snapshot(), &Job::new(None)).unwrap();
    Arc::new(m)
}

/// The pins that need access, counted from the model: instance pins of nets with two pins or
/// more.
fn charged(m: &PlaceModel) -> (u64, u64, u64) {
    let (mut cells, mut ports, mut alone) = (0, 0, 0);
    for n in 0..m.net_count() {
        let row = m.nets.row(n);
        for p in row {
            match (m.pin_origin[p.slot as usize], row.len() >= 2) {
                (PinOrigin::Inst(_), true) => cells += 1,
                (PinOrigin::Port(_), true) => ports += 1,
                (_, false) => alone += 1,
            }
        }
    }
    (cells, ports, alone)
}

#[test]
fn the_access_layer_takes_half_a_track_per_cell_pin_and_no_other_layer_changes() {
    let ctx = placed();
    let m = model(&ctx);
    let (cells, ports, alone) = charged(&m);
    // The fixture has I/O ports on nets of two pins or more, which are not charged.
    assert!(
        cells > 20 && ports > 0,
        "{cells} cell pins, {ports} ports, {alone} alone"
    );
    let (none, with) = (capacity(&ctx, &m, true, 1), capacity(&ctx, &m, false, 1));
    let sum = |c: &Capacity, l: usize| {
        c.cap.layers()[l]
            .tracks
            .iter()
            .map(|&t| u64::from(t))
            .sum::<u64>()
    };
    // The cell pins per tile, by the model alone: a tile gives up half a track a pin and never
    // more than it has.
    let view = SharedView(Arc::clone(&m));
    let cell_pins = pin_counts(none.cap.grid(), &view, Some(&|_| true)).unwrap();
    assert_eq!(cell_pins.iter().map(|&n| u64::from(n)).sum::<u64>(), cells);
    let ports_in = ports_per_tile(&m, none.cap.grid());
    let drop = |n: &[u32]| -> u64 {
        n.iter()
            .zip(&none.cap.layers()[0].tracks)
            .map(|(&n, &t)| (u64::from(n) * u64::from(PIN_ACCESS_UNIT)).min(u64::from(t)))
            .sum()
    };
    let with_ports: Vec<u32> = cell_pins
        .iter()
        .zip(&ports_in)
        .map(|(a, b)| a + b)
        .collect();
    // Charging the ports as well would take more, so the equality below is a test of them.
    assert!(drop(&with_ports) > drop(&cell_pins), "{ports_in:?}");
    assert_eq!(
        sum(&none, 0) - sum(&with, 0),
        drop(&cell_pins),
        "{cells} cell pins of half a track, {alone} pins alone on their nets"
    );
    for l in 1..none.cap.layers().len() {
        assert_eq!(none.cap.layers()[l], with.cap.layers()[l], "layer {l}");
    }
    assert_eq!(PIN_ACCESS_UNIT, 1 << (TRACK_FRAC_BITS - 1));
}

#[test]
fn the_pin_charge_does_not_depend_on_the_coarsening() {
    let ctx = placed();
    let m = model(&ctx);
    let drop = |k: i64| {
        let a = capacity(&ctx, &m, true, k).cap.free_total(0);
        let b = capacity(&ctx, &m, false, k).cap.free_total(0);
        a - b
    };
    let (fine, coarse) = (drop(1), drop(2));
    assert!(fine > 0);
    // The merge rounds the tracks of a tile down; a pin charged after it would count twice.
    let off = (fine - coarse).abs();
    assert!(off * 20 < fine, "fine {fine}, coarse {coarse}");
}

/// The blockers are built once and the pins are counted per placement: `UsableBase::at` is the
/// capacity of `usable_capacity` for the same placement, bit for bit, for the placement of the
/// model and for a placement with no pin, so the pin charge follows the view and nothing else.
#[test]
fn a_base_gives_the_capacity_of_each_placement_it_is_asked_for() {
    let ctx = placed();
    let m = model(&ctx);
    let snap = ctx.db.snapshot();
    let reserve = ReserveParams {
        max: 1.0,
        min: 1.0,
        mid: 0.5,
        slope: 4.0,
        rudy_weight: 1.0,
        layers: Vec::new(),
    };
    let p = UsableParams {
        tile_um: 6.9,
        min_layer: "met1",
        max_layer: "met5",
        coarsen: 1,
        reserve: &reserve,
        pin_note: false,
    };
    let job = Job::new(None);
    let base = sc_grid::usable::usable_base(&snap.design, m.dbu_per_um, &p, &job, &mut |_| {})
        .unwrap_or_else(|_| panic!("the base of the fixture"));
    let placed = SharedView(Arc::clone(&m));
    let whole = capacity(&ctx, &m, false, 1);
    let empty = capacity(&ctx, &m, true, 1);
    let at = |v: &dyn PlacedView| base.at(v, &mut |_| {}).unwrap_or_else(|_| panic!("at"));
    assert_eq!(at(&placed).cap, whole.cap);
    assert_eq!(at(&NoPins).cap, empty.cap);
    assert_ne!(whole.cap, empty.cap, "the pins take capacity");
    // The base is not changed by a call: the same view again gives the same capacity.
    assert_eq!(at(&placed).cap, whole.cap);
    // No blocker of the placement is in the nominal capacity, so it is above the capacity.
    let nominal = base.nominal().unwrap();
    assert!(
        nominal
            .iter()
            .zip(whole.cap.lengths())
            .all(|(n, c)| *n >= c)
    );
}

/// The pins of ports of nets with two pins or more, per tile of `grid`.
fn ports_per_tile(m: &Arc<PlaceModel>, grid: &sc_grid::TileGrid) -> Vec<u32> {
    let [ax, ay] = grid.axis();
    let mut out = vec![0_u32; grid.len()];
    let view = SharedView(Arc::clone(m));
    let mut at = Vec::new();
    for n in 0..m.net_count() {
        let row = m.nets.row(n);
        if row.len() < 2 {
            continue;
        }
        view.pins(n, &mut at);
        for (p, q) in row.iter().zip(&at) {
            if matches!(m.pin_origin[p.slot as usize], PinOrigin::Port(_)) {
                out[grid.index(ax.at(i64::from(q.x)), ay.at(i64::from(q.y)))] += 1;
            }
        }
    }
    out
}

/// The blockage of a tile is what obstructions and pins take, not the share the reserve keeps
/// back: with a reserve of 0.9 on every layer the capacity is smaller, the free length before the
/// reserve and the blockage are those of no reserve, and a model that measures the blockage on the
/// reserved capacity reads the reserve as blocked.
#[test]
fn the_reserve_is_not_a_blockage() {
    let ctx = placed();
    let m = model(&ctx);
    let snap = ctx.db.snapshot();
    let job = Job::new(None);
    let placed = SharedView(Arc::clone(&m));
    let base_of = |share: f64| {
        let reserve = ReserveParams {
            max: share,
            min: share,
            mid: 0.5,
            slope: 4.0,
            rudy_weight: 1.0,
            layers: Vec::new(),
        };
        let p = UsableParams {
            tile_um: 6.9,
            min_layer: "met1",
            max_layer: "met5",
            coarsen: 1,
            reserve: &reserve,
            pin_note: false,
        };
        sc_grid::usable::usable_base(&snap.design, m.dbu_per_um, &p, &job, &mut |_| {})
            .unwrap_or_else(|_| panic!("the base of the fixture"))
    };
    let (open, reserved) = (base_of(1.0), base_of(0.9));
    let at = |b: &sc_grid::usable::UsableBase| b.at(&placed, &mut |_| {}).unwrap();
    let (c1, c9) = (at(&open), at(&reserved));
    assert_eq!(
        c1.unreserved, c9.unreserved,
        "the free length before the reserve does not depend on it"
    );
    assert_eq!(c1.unreserved, c1.cap.lengths());
    let (l1, l9) = (c1.cap.lengths(), c9.cap.lengths());
    assert!(
        l1.iter().zip(&l9).any(|(a, b)| b < a),
        "the reserve takes tracks"
    );
    let nominal = open.nominal().unwrap();
    let blockage = |c: Capacity, with: bool| {
        let unreserved = c.unreserved.clone();
        let r = sc_grid::resource::ResourceModel::new(c.cap)
            .with_nominal(nominal.clone())
            .unwrap();
        let r = if with {
            r.with_unreserved(unreserved).unwrap()
        } else {
            r
        };
        (0..r.grid().len())
            .map(|t| r.blockage(u32::try_from(t).unwrap()))
            .collect::<Vec<f64>>()
    };
    let none = blockage(at(&open), true);
    let kept = blockage(at(&reserved), true);
    let counted = blockage(at(&reserved), false);
    assert_eq!(kept, none, "obstructions and pins only");
    assert!(
        counted.iter().zip(&none).any(|(w, n)| *w > n + 0.05),
        "the reserve counted as blocked is what the blockage was before"
    );
}

/// The pins of one view and the places of the cells of another.
struct Split<'a> {
    pins: &'a SharedView,
    cells: Option<
        Vec<(
            craft_core::id::InstId,
            craft_core::geom::Point,
            craft_core::geom::Orient,
        )>,
    >,
}

impl PlacedView for Split<'_> {
    fn net_count(&self) -> usize {
        self.pins.net_count()
    }

    fn pins(&self, net: usize, out: &mut Vec<craft_core::geom::Point>) {
        self.pins.pins(net, out);
    }

    fn access_pins(
        &self,
        net: usize,
        cell_pin: &dyn Fn(craft_core::id::PinId) -> bool,
        out: &mut Vec<craft_core::geom::Point>,
    ) {
        self.pins.access_pins(net, cell_pin, out);
    }

    fn instance_places(
        &self,
        out: &mut Vec<(
            craft_core::id::InstId,
            craft_core::geom::Point,
            craft_core::geom::Orient,
        )>,
    ) -> bool {
        out.clear();
        match &self.cells {
            Some(c) => {
                out.extend_from_slice(c);
                true
            }
            None => false,
        }
    }
}

/// The obstructions of the cells are where the view has the cells: a view that does not say
/// keeps them where the design has them, and the same places give the same capacity; cells moved
/// or taken away change it, the pins being the same.
#[test]
fn the_obstructions_of_the_cells_follow_the_cells() {
    let ctx = placed();
    let m = model(&ctx);
    let snap = ctx.db.snapshot();
    let job = Job::new(None);
    let reserve = ReserveParams {
        max: 1.0,
        min: 1.0,
        mid: 0.5,
        slope: 4.0,
        rudy_weight: 1.0,
        layers: Vec::new(),
    };
    let p = UsableParams {
        tile_um: 6.9,
        min_layer: "li1",
        max_layer: "met5",
        coarsen: 1,
        reserve: &reserve,
        pin_note: false,
    };
    let base = sc_grid::usable::usable_base(&snap.design, m.dbu_per_um, &p, &job, &mut |_| {})
        .unwrap_or_else(|_| panic!("the base of the fixture"));
    let pins = SharedView(Arc::clone(&m));
    let places = |dx: i32, keep: bool| {
        let mut v = Vec::new();
        for (i, s) in m.objs.src.iter().enumerate() {
            if let sc_place::model::ObjSrc::Inst(inst) = s
                && keep
            {
                let at = m.objs.at[i];
                v.push((
                    *inst,
                    craft_core::geom::Point {
                        x: at.x + dx,
                        y: at.y,
                    },
                    m.objs.orient[i],
                ));
            }
        }
        v
    };
    let at = |cells: Option<Vec<_>>| {
        base.at(&Split { pins: &pins, cells }, &mut |_| {})
            .unwrap_or_else(|_| panic!("at"))
            .cap
    };
    let blind = at(None);
    let here = at(Some(places(0, true)));
    assert_eq!(
        blind, here,
        "the design's cells are where the view puts them"
    );
    let none = at(Some(places(0, false)));
    assert_ne!(here, none, "the obstructions of the cells block tracks");
    let um = i32::try_from(m.dbu_per_um).unwrap();
    let moved = at(Some(places(7 * um, true)));
    assert_ne!(here, moved, "the obstructions follow the cells");
    assert_ne!(none, moved);
}
