//! The capacity reserve: pins and wire per tile, the congestion, the ratio and the derated
//! capacity, all by hand.

use sc_core::geom::Point;
use sc_grid::capacity::{RATIO_ONE, TRACK_FRAC_BITS};
use sc_grid::congestion::PlacedView;
use sc_grid::reserve::{Reserve, congestion, local_use, reserve_capacity, reserve_uniform};
use sc_kernel::run_at;

/// The nets per task of the pass over the nets (a private constant of the module).
const NET_GRAIN: usize = 1024;

use crate::common::{grid, pt, tile_cap};

struct Nets(Vec<Vec<Point>>);

impl PlacedView for Nets {
    fn net_count(&self) -> usize {
        self.0.len()
    }

    fn pins(&self, net: usize, out: &mut Vec<Point>) {
        out.clear();
        out.extend_from_slice(&self.0[net]);
    }
}

/// Wire in the fixed point of `LocalUse::wire`: 8 fractional bits.
const F: u64 = 256;

fn nets() -> Nets {
    Nets(vec![
        // Straight along x through three tiles: 50, 100 and 50 DBU of its 200.
        vec![pt(50, 50), pt(250, 50)],
        // A small net inside tile 0: 20 DBU.
        vec![pt(60, 10), pt(70, 20)],
        // A box of 100 by 80 from x 50 to 150: half of its 180 DBU in each of tiles 0 and 1.
        vec![pt(50, 10), pt(150, 90)],
        // One pin: a pin, no wire.
        vec![pt(299, 99)],
    ])
}

fn reserve() -> Reserve {
    Reserve {
        max: 0.9,
        min: 0.5,
        mid: 1.0,
        slope: 10.0,
        rudy_weight: 1.0,
        layers: vec![true, true],
    }
}

#[test]
fn pins_count_per_tile_and_wire_spreads_over_the_box_of_a_net() {
    let g = grid(3, 1, 2, &[]);
    let u = local_use(g.tiles(), &nets()).unwrap();
    // Pins: tile 0 has 1 + 2 + 1, tile 1 has 1, tile 2 has 1 + the upper corner pin.
    assert_eq!(u.pins, [4, 1, 2]);
    // Wire: 50 + 20 + 90, 100 + 90, 50.
    assert_eq!(u.wire, [160 * F, 190 * F, 50 * F]);
}

#[test]
fn use_is_the_same_at_any_thread_count() {
    let g = grid(3, 1, 2, &[]);
    // Several chunks of nets run in parallel, all adding into the same three tiles.
    let n = Nets(
        (0..2 * NET_GRAIN + 300)
            .map(|k| {
                let k = i32::try_from(k).unwrap();
                vec![pt(1 + k % 97, 1 + k % 89), pt(120 + k % 171, 5 + k % 61)]
            })
            .collect(),
    );
    let one = run_at(1, || local_use(g.tiles(), &n).unwrap()).unwrap();
    let many = run_at(8, || local_use(g.tiles(), &n).unwrap()).unwrap();
    assert_eq!(one, many);
    assert!(one.pins.iter().all(|&p| p > 1000), "{:?}", one.pins);
}

#[test]
fn the_uniform_path_gives_the_capacity_of_the_shaped_one_with_equal_bounds() {
    let g = grid(3, 1, 2, &[]);
    let tc = &tile_cap(3, 1, 2, &[]);
    let u = local_use(g.tiles(), &nets()).unwrap();
    let r = Reserve {
        max: 0.9,
        min: 0.9,
        layers: vec![true, false],
        ..reserve()
    };
    let (mut shaped, mut uniform) = (tc.clone(), tc.clone());
    reserve_capacity(&mut shaped, &u, &r);
    reserve_uniform(&mut uniform, &r);
    assert_eq!(shaped, uniform);
    assert_ne!(&uniform, tc);
}

#[test]
fn congestion_is_pins_per_site_plus_weighted_wire_per_free_length() {
    let g = grid(3, 1, 2, &[]);
    let tc = &tile_cap(3, 1, 2, &[]);
    let u = local_use(g.tiles(), &nets()).unwrap();
    // A tile has 10 horizontal and 10 vertical tracks: 100 sites; its two layers have
    // 2000 DBU of free track.
    let c = congestion(tc, &u, 1.0);
    let want = [
        4.0 / 100.0 + 160.0 / 2000.0,
        1.0 / 100.0 + 190.0 / 2000.0,
        2.0 / 100.0 + 50.0 / 2000.0,
    ];
    for (a, b) in c.iter().zip(want) {
        assert!((a - b).abs() < 1e-9, "{a} against {b}");
    }
    // The weight scales the wire term only.
    let half = congestion(tc, &u, 0.5);
    assert!((half[0] - (4.0 / 100.0 + 0.5 * 160.0 / 2000.0)).abs() < 1e-9);
}

#[test]
fn the_ratio_falls_from_max_to_min_around_mid() {
    let r = reserve();
    let one = f64::from(RATIO_ONE);
    let at = |c: f64| f64::from(r.ratio(c)) / one;
    assert!((at(0.0) - 0.9).abs() < 2.0 / one, "{}", at(0.0));
    assert!((at(1.0) - 0.7).abs() < 2.0 / one, "{}", at(1.0));
    assert!((at(9.0) - 0.5).abs() < 2.0 / one, "{}", at(9.0));
    let mut last = r.ratio(0.0);
    for k in 1..100 {
        let now = r.ratio(f64::from(k) * 0.05);
        assert!(now <= last);
        last = now;
    }
}

#[test]
fn a_ratio_of_one_changes_nothing_and_only_the_chosen_layers_are_derated() {
    let g = grid(3, 1, 2, &[]);
    let tc = &tile_cap(3, 1, 2, &[]);
    let u = local_use(g.tiles(), &nets()).unwrap();
    let mut off = tc.clone();
    let flat = Reserve {
        max: 1.0,
        min: 1.0,
        ..reserve()
    };
    reserve_capacity(&mut off, &u, &flat);
    assert_eq!(&off, tc);

    let mut c = tc.clone();
    let only_top = Reserve {
        mid: 0.1,
        slope: 5.0,
        layers: vec![false, true],
        ..reserve()
    };
    reserve_capacity(&mut c, &u, &only_top);
    assert_eq!(c.layers()[0], tc.layers()[0]);
    let hard = f64::from(tc.layers()[1].tracks[0]);
    let soft = f64::from(c.layers()[1].tracks[0]);
    // Tile 0: congestion 0.12, a ratio of 0.69.
    assert!(soft < hard * 0.70 && soft > hard * 0.68, "{soft} of {hard}");
    // The tile with the least use keeps the most.
    let share = |t: usize| f64::from(c.layers()[1].tracks[t]) / f64::from(tc.layers()[1].tracks[t]);
    assert!(share(0) < share(2));
    assert_eq!(tc.layers()[1].tracks[0], 10 << TRACK_FRAC_BITS);
}
