//! The pin accesses as static demand of the usable capacity, on the 20-cell sky130 DEF: which
//! pins are charged, where, and that the charge does not depend on the coarsening.

#![allow(clippy::unwrap_used, reason = "test code")]

use std::sync::Arc;

use sc_api::knob::Knobs as _;
use sc_grid::capacity::TRACK_FRAC_BITS;
use sc_grid::congestion::{PlacedView, Point2};
use sc_grid::reserve::{PIN_ACCESS_UNIT, pin_counts};
use sc_grid::usable::{Capacity, ReserveParams, UsableParams, usable_capacity};
use sc_kernel::Job;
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

    fn pins(&self, _net: usize, out: &mut Vec<sc_core::geom::Point>) {
        out.clear();
    }

    fn pins_doubled(&self, _net: usize, out: &mut Vec<Point2>) {
        out.clear();
    }
}

fn placed() -> sc_kernel::Ctx {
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

fn capacity(ctx: &sc_kernel::Ctx, model: &Arc<PlaceModel>, none: bool, coarsen: i64) -> Capacity {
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

fn model(ctx: &sc_kernel::Ctx) -> Arc<PlaceModel> {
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
