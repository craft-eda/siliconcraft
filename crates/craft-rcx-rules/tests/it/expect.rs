#![allow(
    clippy::float_cmp,
    clippy::unwrap_used,
    reason = "exact float checks; test helpers unwrap"
)]

use craft_rcx_rules::{Context, Expect, Fill, MetalGeom, Rules};

use super::reader::SKY130HD;

/// The metals of sky130: li1, met1 to met5 (width, pitch, horizontal).
fn sky() -> (Rules, Expect) {
    let (r, _) = craft_rcx_rules::read(SKY130HD, "rcx_patterns.rules").unwrap();
    let g = |w, p, h| MetalGeom {
        width_um: w,
        pitch_um: p,
        horizontal: h,
    };
    let e = Expect::new(
        &r,
        &[
            g(0.17, 0.46, false),
            g(0.14, 0.34, true),
            g(0.14, 0.46, false),
            g(0.30, 0.68, true),
            g(0.30, 0.92, false),
            g(1.6, 3.4, true),
        ],
    );
    (r, e)
}

/// The rate without the diagonal term, which the rows of one side do not have.
fn rate0(e: &Expect, metal: usize, p: f64, fills: &[Fill]) -> f64 {
    let t = e.terms(metal, p, fills);
    t.total() - t.fringe[4]
}

fn row(r: &Rules, metal: u8, ctx: Context, w: f64, d: f64) -> f64 {
    let x = r.lookup(metal, ctx, w, d).unwrap();
    x.fringe + x.coupling
}

#[test]
fn full_tracks_give_the_row_at_the_track_spacing() {
    let (r, e) = sky();
    // Metal 3 (met2) with nothing around it: over the substrate.
    let full = rate0(&e, 3, 1.0, &[]);
    let want = 2.0 * row(&r, 3, Context::Over { below: 0 }, 0.14, 0.46 - 0.14);
    assert!((full - want).abs() < 1e-12, "{full} {want}");
}

#[test]
fn an_empty_layer_gives_the_far_row() {
    let (r, e) = sky();
    let empty = rate0(&e, 3, 0.0, &[]);
    let want = 2.0 * row(&r, 3, Context::Over { below: 0 }, 0.14, r.far_um());
    assert!((empty - want).abs() < 1e-12, "{empty} {want}");
}

#[test]
fn the_rate_does_not_fall_with_the_neighbour_occupancy() {
    let (_, e) = sky();
    for metal in 2..=5 {
        let mut last = 0.0;
        for i in 0..=20 {
            let v = rate0(&e, metal, f64::from(i) / 20.0, &[]);
            assert!(v >= last - 1e-12, "metal {metal} at {i}: {v} < {last}");
            last = v;
        }
        assert!(rate0(&e, metal, 1.0, &[]) > rate0(&e, metal, 0.0, &[]) * 1.05);
    }
}

#[test]
fn a_covering_layer_changes_the_context() {
    let (r, e) = sky();
    // Metal 3 (met2, vertical) over a fully covered met1 (metal 2, supply): over metal 2.
    let mut fills = vec![Fill::default(); 6];
    fills[1] = Fill {
        signal: 0.0,
        supply: 1.0,
    };
    let v = rate0(&e, 3, 1.0, &fills);
    let want = 2.0 * row(&r, 3, Context::Over { below: 2 }, 0.14, 0.46 - 0.14);
    assert!((v - want).abs() < 1e-12, "{v} {want}");
    // A signal layer that runs the same way (metal 5 runs along y like metal 3) does not cover.
    let mut fills = vec![Fill::default(); 6];
    fills[4] = Fill {
        signal: 1.0,
        supply: 0.0,
    };
    assert_eq!(rate0(&e, 3, 1.0, &fills), rate0(&e, 3, 1.0, &[]));
    // A signal layer across (metal 4 runs along x) covers.
    fills[4] = Fill::default();
    fills[3] = Fill {
        signal: 1.0,
        supply: 0.0,
    };
    assert_ne!(rate0(&e, 3, 1.0, &fills), rate0(&e, 3, 1.0, &[]));
}

#[test]
fn a_half_covered_wire_is_the_mix_of_its_contexts() {
    let (_, e) = sky();
    let mut half = vec![Fill::default(); 6];
    half[3].signal = 0.5;
    let mut full = vec![Fill::default(); 6];
    full[3].signal = 1.0;
    let (a, b, h) = (
        rate0(&e, 3, 0.5, &[]),
        rate0(&e, 3, 0.5, &full),
        rate0(&e, 3, 0.5, &half),
    );
    assert!((h - f64::midpoint(a, b)).abs() < 1e-12, "{h} {a} {b}");
}

#[test]
fn the_resistance_is_the_value_of_the_rules() {
    let (_, e) = sky();
    assert_eq!(e.res_per_um(2), Some(0.001_205_66));
    assert_eq!(e.res_per_um(0), None);
    assert_eq!(e.res_per_um(9), None);
}

#[test]
fn the_laws_are_probabilities_and_the_groups_add_up_to_the_rate() {
    let (_, e) = sky();
    let w = e.neighbour_law(0.37);
    assert!((w.iter().sum::<f64>() - 1.0).abs() < 1e-12);
    let mut fills = vec![Fill::default(); 6];
    fills[1].supply = 0.4;
    fills[3].signal = 0.5;
    fills[4].supply = 0.2;
    let (below, above) = e.cover_law(3, &fills);
    assert!((below.iter().sum::<f64>() - 1.0).abs() < 1e-12);
    assert!((above.iter().sum::<f64>() - 1.0).abs() < 1e-12);
    assert!((e.context_law(3, &fills).iter().sum::<f64>() - 1.0).abs() < 1e-12);
    let t = e.terms(3, 0.37, &fills);
    assert!((t.total() - e.rate(3, 0.37, &fills)).abs() < 1e-12);
    // The groups of the extractor by the rows that `group_rates` averages.
    let by_group = e.group_rates(3, &fills, &w);
    let shares = e.context_law(3, &fills);
    let wire: f64 = (0..4).map(|g| shares[g] * by_group[g]).sum();
    assert!((wire - (t.total() - t.fringe[4])).abs() < 1e-9, "{wire}");
}

#[test]
fn the_diagonal_is_the_target_term_of_a_layer_two_below_and_only_for_signal_wires() {
    let (_, e) = sky();
    // Metal 4 (met3, along x) as the target of metal 2 (met1, along x): no wires below, none.
    assert_eq!(e.terms(4, 0.5, &[]).fringe[4], 0.0);
    let mut fills = vec![Fill::default(); 6];
    fills[1].signal = 0.5;
    fills[3].signal = 0.5;
    let d = e.terms(4, 0.5, &fills).fringe[4];
    assert!(d > 0.0);
    // The same layer with supply wiring only is no signal target: no capacitance.
    fills[3] = Fill {
        signal: 0.0,
        supply: 0.5,
    };
    assert_eq!(e.terms(4, 0.5, &fills).fringe[4], 0.0);
    // Signal wires of metal 3 (along y, across) that cover metal 2 hide it from metal 4.
    fills[3] = Fill {
        signal: 0.5,
        supply: 0.0,
    };
    fills[2].signal = 1.0;
    assert!(e.terms(4, 0.5, &fills).fringe[4] < 1e-12);
}
