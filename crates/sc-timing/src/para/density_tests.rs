//! The density term of the signal capacitance: a net over a dense region carries more
//! capacitance per um than the same net over a sparse one, in the ratio the slope and the density
//! give; with no term the estimate is the flat one, and a clock net never takes it.
#![allow(
    clippy::float_cmp,
    clippy::many_single_char_names,
    clippy::unwrap_used,
    reason = "hand values in numeric tests"
)]

use std::sync::Arc;

use craft_core::geom::{Point, Rect};
use sc_steiner::{Lut, SteinerKnobs};

use super::density::{DensityTerm, WireDensity, net_box};
use super::*;
use crate::types::VertexId;

const SIGNAL_C: f64 = 0.9;
const CLOCK_C: f64 = 0.5;
/// The rise of the capacitance per um for 1 um of wire per square um, in fF.
const SLOPE: f64 = 2.0;

fn um(v: i32) -> Point {
    Point { x: v * 1000, y: 0 }
}

fn rect(x0: i32, y0: i32, x1: i32, y1: i32) -> Rect {
    Rect::new(
        Point {
            x: x0 * 1000,
            y: y0 * 1000,
        },
        Point {
            x: x1 * 1000,
            y: y1 * 1000,
        },
    )
}

/// The map of the boxes `b` on tiles of `tile` um at 1000 database units per um.
fn built(b: &[Option<Rect>], tile: f64) -> Result<WireDensity, craft_api::diag::Diagnostic> {
    let boxes: Vec<_> = b.iter().map(|b| b.map(net_box)).collect();
    WireDensity::build(&boxes, tile, 1000.0)
}

/// A flat signal unit and no tables; the density term when `term`.
fn ctx(term: bool) -> WireCtx {
    // Five nets over the left half of a 200 by 100 um die, and one over all of it: the density
    // is 5 * 200 / (100 * 100) + 300 / (200 * 100) = 0.115 on the left and 0.015 on the right.
    let mut boxes = vec![Some(rect(0, 0, 100, 100)); 5];
    boxes.push(Some(rect(0, 0, 200, 100)));
    let map = built(&boxes, 10.0).unwrap();
    WireCtx {
        unit: UnitRc {
            h: (0.001, SIGNAL_C),
            v: (0.002, SIGNAL_C),
            via: crate::wire::unit_rc::NO_VIA,
            sink_c: 0.0,
        },
        clock_unit: Ok(UnitRc {
            h: (0.001, CLOCK_C),
            v: (0.001, CLOCK_C),
            via: crate::wire::unit_rc::NO_VIA,
            sink_c: 0.0,
        }),
        clock_note: None,
        dbu_per_um: 1000.0,
        knobs: SteinerKnobs::new(0, 0.3),
        c_table: None,
        detour: None,
        notes: Vec::new(),
        density: term.then(|| DensityTerm {
            slope: SLOPE,
            map: Arc::new(map),
        }),
        table: None,
    }
}

fn pin(at: Point, id: u32) -> HypoPin {
    HypoPin {
        at: Some(at),
        id,
        name: format!("p{id}"),
        cap: [0.0; 2],
    }
}

/// The wire capacitance in fF of a net of 20 um from `x` um, on the clock unit or the signal one.
fn wire_c(c: &WireCtx, clock: bool, x: i32) -> f64 {
    let lut = Lut::load().unwrap();
    let w = hypothetical_net_of(
        &c.env(lut),
        clock,
        "n",
        &pin(um(x), 0),
        &[pin(um(x + 20), 1)],
    )
    .unwrap()
    .0;
    w.pi[0].moments()[0]
}

#[test]
fn signal_unit_adds_the_rise_to_the_rate_before_the_detour_factor() {
    let u = UnitRc {
        h: (0.1, 0.5),
        v: (0.2, 0.7),
        via: crate::wire::unit_rc::Vias {
            pin: [0.01, 0.03],
            bend: 0.04,
            ..crate::wire::unit_rc::NO_VIA
        },
        sink_c: 0.02,
    };
    let flat = signal_unit(&u, None, None, 10.0, 1, 0.0);
    assert_eq!(flat, u);
    let up = signal_unit(&u, None, None, 10.0, 1, 0.25);
    assert_eq!((up.h, up.v), ((0.1, 0.75), (0.2, 0.95)));
    assert_eq!((up.via, up.sink_c), (u.via, 0.02));
    // With the detour factor the rate per um of Steiner length is (c + rise) times the factor,
    // and the resistance is the factor times its rate as before; the via stacks and the stub
    // do not scale.
    let d = Detour::by_sinks("k", &["1:1.5".to_owned()])
        .unwrap()
        .unwrap();
    let up = signal_unit(&u, None, Some(&d), 10.0, 1, 0.25);
    assert_eq!(up.h, (0.1 * 1.5, 0.75 * 1.5));
    assert_eq!(up.v, (0.2 * 1.5, 0.95 * 1.5));
    assert_eq!((up.via, up.sink_c), (u.via, 0.02));
}

#[test]
fn a_net_over_a_dense_region_carries_more_capacitance_than_the_same_net_over_a_sparse_one() {
    let c = ctx(true);
    let (dense, sparse) = (wire_c(&c, false, 10), wire_c(&c, false, 150));
    // Both nets are 20 um on a line: the boxes are inside the left half and the right half.
    let rho_dense = c.density.as_ref().unwrap().map.rho(rect(10, 0, 30, 0));
    let rho_sparse = c.density.as_ref().unwrap().map.rho(rect(150, 0, 170, 0));
    assert!((rho_dense - 0.115).abs() < 1e-9, "{rho_dense}");
    assert!((rho_sparse - 0.015).abs() < 1e-9, "{rho_sparse}");
    assert!(
        (dense - (SIGNAL_C + SLOPE * 0.115) * 20.0).abs() < 1e-9,
        "{dense}"
    );
    assert!(
        (sparse - (SIGNAL_C + SLOPE * 0.015) * 20.0).abs() < 1e-9,
        "{sparse}"
    );
    // The stated ratio: (0.9 + 0.23) over (0.9 + 0.03).
    assert!((dense / sparse - 1.13 / 0.93).abs() < 1e-9);
}

#[test]
fn without_the_term_the_two_nets_are_equal_and_flat() {
    let c = ctx(false);
    let (a, b) = (wire_c(&c, false, 10), wire_c(&c, false, 150));
    assert_eq!(a.to_bits(), b.to_bits());
    assert!((a - SIGNAL_C * 20.0).abs() < 1e-9);
}

#[test]
fn a_clock_net_never_reads_the_term() {
    let c = ctx(true);
    for x in [10, 150] {
        let got = wire_c(&c, true, x);
        assert!((got - CLOCK_C * 20.0).abs() < 1e-9, "{x}: {got}");
    }
}

fn spec(from: i32, to: i32, sinks: usize) -> NetSpec {
    let at = |x: i32, id: u32| NetPin {
        at: Some(um(x)),
        id,
        name: format!("p{id}"),
        port: false,
    };
    let mut pins = vec![at(from, 0)];
    pins.extend((0..sinks).map(|k| at(to, u32::try_from(k + 1).unwrap())));
    NetSpec {
        name: "n".to_owned(),
        pins,
        sink_caps: [vec![0.0; sinks], vec![0.0; sinks]],
        clock_unit: false,
        buffered_ok: false,
        drive: 0,
        stored: None,
    }
}

#[test]
fn the_strip_bound_and_the_trees_of_the_parasitics_writer_carry_the_term() {
    let c = ctx(true);
    let lut = Lut::load().unwrap();
    let env = c.env(lut);
    let flat = ctx(false);
    let flat_env = flat.env(lut);
    for (x, rho) in [(10, 0.115), (150, 0.015)] {
        // The strip bound: the whole capacitance is lumped at the driver.
        let s = spec(x, x + 20, 1);
        let (w, _) = bounded_wire(&env, &s).unwrap();
        let want = (SIGNAL_C + SLOPE * rho) * strips_of(&env, &s).unwrap().length();
        assert!((w.pi[0].moments()[0] - want).abs() < 1e-9, "{x}");
        // The writer's RC tree: the wire capacitance of the edges.
        let p = write::net_parasitics(&env, 0, &s, vec![VertexId(0), VertexId(1)]).unwrap();
        let sum: f64 = p.rc.edge_c.iter().sum();
        assert!(
            (sum - (SIGNAL_C + SLOPE * rho) * 20.0).abs() < 1e-9,
            "{x}: {sum}"
        );
        let q = write::net_parasitics(&flat_env, 0, &s, vec![VertexId(0), VertexId(1)]).unwrap();
        let flat_sum: f64 = q.rc.edge_c.iter().sum();
        assert!((flat_sum - SIGNAL_C * 20.0).abs() < 1e-9);
    }
}

#[test]
fn a_box_without_a_place_gets_no_term() {
    let c = ctx(true);
    let u = c.unit_at(&c.unit, false, 20.0, 1, None);
    assert_eq!(u, c.unit);
    let at = c.unit_at(&c.unit, false, 20.0, 1, Some(rect(10, 0, 30, 0)));
    assert!((at.h.1 - (SIGNAL_C + SLOPE * 0.115)).abs() < 1e-9);
    // A clock net never takes it, with or without a place.
    let clock = c.clock_unit.clone().unwrap();
    assert_eq!(
        c.unit_at(&clock, true, 20.0, 1, Some(rect(10, 0, 30, 0))),
        clock
    );
}

#[test]
fn a_term_is_equal_to_another_of_the_same_slope_and_map_only() {
    let a = ctx(true);
    let b = ctx(true);
    // Two maps built from the same boxes are equal, whether they are the same allocation or not.
    assert_eq!(a, b);
    assert_eq!(a, a.clone());
    let mut slope = ctx(true);
    slope.density.as_mut().unwrap().slope = 2.5;
    assert_ne!(a, slope);
    let mut other = ctx(true);
    other.density = Some(DensityTerm {
        slope: SLOPE,
        map: Arc::new(built(&[Some(rect(0, 0, 50, 50))], 10.0).unwrap()),
    });
    assert_ne!(a, other);
}

#[test]
fn a_map_of_no_wire_is_empty_and_every_density_is_zero() {
    let m = built(&[None, None], 10.0).unwrap();
    assert_eq!(m.rho(rect(0, 0, 5, 5)), 0.0);
    // A tile side the grid refuses is its error.
    let e = built(&[Some(rect(0, 0, 5, 5))], 0.0).unwrap_err();
    assert_eq!(e.code().as_str(), "GRD0002");
}

#[test]
fn the_map_and_the_densities_are_the_same_at_1_and_8_threads() {
    // 6000 boxes of a fixed generator, more than one task of the map build.
    let mut s = 12_345_u64;
    let mut next = |m: i32| {
        s = s
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        i32::try_from((s >> 33) % u64::try_from(m).unwrap()).unwrap()
    };
    let boxes: Vec<Option<Rect>> = (0..6000)
        .map(|k| {
            let (x, y) = (next(900), next(900));
            (k % 17 != 0).then(|| rect(x, y, x + 1 + next(100), y + next(100)))
        })
        .collect();
    let probes: Vec<Rect> = (0..200)
        .map(|_| {
            let (x, y) = (next(1000), next(1000));
            rect(x, y, x + next(80), y + next(80))
        })
        .collect();
    let at = |n: usize| {
        craft_kernel::run_at(n, || {
            let m = built(&boxes, 7.0).unwrap();
            let rho: Vec<u64> = probes.iter().map(|&p| m.rho(p).to_bits()).collect();
            (m, rho)
        })
        .unwrap()
    };
    let (one, eight) = (at(1), at(8));
    assert_eq!(one, eight);
    assert!(one.1.iter().any(|&b| f64::from_bits(b) > 0.0));
}
