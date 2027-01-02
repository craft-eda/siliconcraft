//! The electrostatic density model: bins, fillers, charges, dark nodes, field, overflow, codes
//! and bit identity.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::many_single_char_names,
    clippy::needless_range_loop,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::float_cmp,
    reason = "tests; exact comparisons of fixed-point sums and of unwritten values"
)]

use crate::common;

use common::{Parts, Row, design, model, nets as nets_text, nodes, obj, pl, scl};
use craft_kernel::{Rng, TaskKey, run_at};
use sc_place::GpState;
use sc_place::PlaceModel;
use sc_place::codes::{
    BAD_BINS, BAD_DENSITY_KNOB, NON_FINITE_DENSITY_POS, OVER_CAPACITY, TOO_MANY_CHARGES,
    TOO_MANY_FILLERS,
};
use sc_place::gp::density::{
    CHARGE_FRAC_BITS, CHARGE_SCALE, Density, MAX_OBJECTS, bins_for, check_count,
};
use sc_place::gp::filler::{plan, scatter};
use sc_place::knobs::GlobalKnobs;

/// A small deterministic generator.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }

    fn below(&mut self, n: usize) -> usize {
        self.next() as usize % n
    }

    /// Uniform in `[0, 1)`.
    fn unit(&mut self) -> f64 {
        (self.next() % (1 << 30)) as f64 / f64::from(1_u32 << 30)
    }
}

/// `n` rows of height `h`, one site wide, `sites` sites long, from y = 0.
fn rows(n: i32, h: i32, sites: u32) -> Vec<Row> {
    (0..n).map(|r| (r * h, h, 1, 0, sites)).collect()
}

/// A model with movable `cells` `(name, w, h)` (all at the origin) and fixed `terms`
/// `(name, w, h, x, y)` on the given rows.
fn build(
    cells: &[(String, i32, i32)],
    terms: &[(&str, i32, i32, i32, i32)],
    r: &[Row],
) -> PlaceModel {
    let mut spec: Vec<(&str, i32, i32, bool)> = cells
        .iter()
        .map(|(n, w, h)| (n.as_str(), *w, *h, false))
        .collect();
    let mut at: Vec<(&str, i32, i32, bool)> = cells
        .iter()
        .map(|(n, _, _)| (n.as_str(), 0, 0, false))
        .collect();
    for &(n, w, h, x, y) in terms {
        spec.push((n, w, h, true));
        at.push((n, x, y, true));
    }
    let parts = Parts {
        nodes: nodes(&spec),
        nets: nets_text(&[]),
        pl: pl(&at),
        scl: scl(r),
    };
    model(&design(&parts)).0
}

/// `n` cells of the given size, named `c0`, `c1`, ...
fn same(n: usize, w: i32, h: i32) -> Vec<(String, i32, i32)> {
    (0..n).map(|i| (format!("c{i}"), w, h)).collect()
}

fn knobs(target: f64) -> GlobalKnobs {
    GlobalKnobs {
        target_density: target,
        ..GlobalKnobs::default()
    }
}

/// Sets object `name` to the lower-left corner `(x, y)`.
fn put(m: &PlaceModel, st: &mut GpState, name: &str, x: f64, y: f64) {
    let i = obj(m, name);
    st.x[i] = x;
    st.y[i] = y;
}

#[test]
fn filler_size_trims_ten_percent() {
    // Ten cells (w, h), already in area order: areas 1, 2, 3, 4, 5, 12, 14, 16, 20, 200.
    let sizes = [
        (1, 1),
        (2, 1),
        (3, 1),
        (4, 1),
        (5, 1),
        (6, 2),
        (7, 2),
        (8, 2),
        (10, 2),
        (100, 2),
    ];
    let cells: Vec<(String, i32, i32)> = sizes
        .iter()
        .enumerate()
        .map(|(i, &(w, h))| (format!("c{i}"), w, h))
        .collect();
    let m = build(&cells, &[], &[(0, 2, 1, 0, 1000)]);
    // The default trim 0.1 drops the smallest and the largest cell: widths 2, 3, 4, 5, 6, 7,
    // 8, 10 (sum 45) and heights 1, 1, 1, 1, 2, 2, 2, 2.
    let p = plan(&m, &GlobalKnobs::default()).unwrap();
    assert!((p.w - 5.625).abs() < 1e-12, "{p:?}");
    assert!((p.h - 1.5).abs() < 1e-12, "{p:?}");
    // No trim: widths sum to 146, heights to 15.
    let p = plan(
        &m,
        &GlobalKnobs {
            filler_trim: 0.0,
            ..GlobalKnobs::default()
        },
    )
    .unwrap();
    assert!((p.w - 14.6).abs() < 1e-12, "{p:?}");
    assert!((p.h - 1.5).abs() < 1e-12, "{p:?}");
    // A trim of 0.2 drops two cells at each end: widths 3 to 8 (sum 33), heights 1, 1, 1, 2, 2, 2.
    let p = plan(
        &m,
        &GlobalKnobs {
            filler_trim: 0.2,
            ..GlobalKnobs::default()
        },
    )
    .unwrap();
    assert!((p.w - 5.5).abs() < 1e-12, "{p:?}");
    assert!((p.h - 1.5).abs() < 1e-12, "{p:?}");
}

#[test]
fn filler_size_excludes_macros() {
    // A movable object taller than the row (height 6 in rows of height 2) is a macro: it is in
    // the movable area but not in the filler size.
    let mut cells = same(4, 2, 2);
    cells.push(("big".to_owned(), 20, 6));
    let m = build(&cells, &[], &[(0, 2, 1, 0, 1000)]);
    let p = plan(&m, &knobs(0.5)).unwrap();
    assert!(
        (p.w - 2.0).abs() < 1e-12 && (p.h - 2.0).abs() < 1e-12,
        "{p:?}"
    );
    assert!((p.movable_area - 136.0).abs() < 1e-12, "{p:?}");
    // The macro's charge is scaled by rho_t (see `movable_macro_charge_is_scaled_by_target`),
    // so the fillers fill rho_t * A_ws - A_std - rho_t * A_macro = 1000 - 16 - 60 = 924, which
    // is 231 fillers of 4. Without the scaling it would be 216.
    assert_eq!(p.count, 231, "{p:?}");
}

#[test]
fn filler_area_hand_value() {
    // One row of 100 sites and height 2 (area 200) with a fixed block of 10 by 2 on it:
    // whitespace 180. Four cells of 2 by 2: movable area 16, filler of 4.
    let m = build(
        &same(4, 2, 2),
        &[("blk", 10, 2, 40, 0)],
        &[(0, 2, 1, 0, 100)],
    );
    // Eq. 13: A_fc = 0.8 * 180 - 16 = 128, 32 fillers.
    let p = plan(&m, &knobs(0.8)).unwrap();
    assert_eq!(p.count, 32, "{p:?}");
    assert!((p.whitespace - 180.0).abs() < 1e-12 && (p.movable_area - 16.0).abs() < 1e-12);
    // 0.54 * 180 - 16 = 81.2, 20.3 fillers: 20 (a ceiling gives 21).
    assert_eq!(plan(&m, &knobs(0.54)).unwrap().count, 20);
    // 0.555 * 180 - 16 = 83.9, 20.975 fillers: 21 (a floor gives 20).
    assert_eq!(plan(&m, &knobs(0.555)).unwrap().count, 21);
}

#[test]
fn area_equal_to_capacity_has_no_fillers() {
    // 25 cells of area 4 fill 0.5 of 200 exactly.
    let m = build(&same(25, 2, 2), &[], &[(0, 2, 1, 0, 100)]);
    let p = plan(&m, &knobs(0.5)).unwrap();
    assert_eq!(p.count, 0);
    assert!((p.whitespace - 200.0).abs() < 1e-12 && (p.movable_area - 100.0).abs() < 1e-12);
}

#[test]
fn area_over_capacity_is_plc0311() {
    let m = build(&same(30, 2, 2), &[], &[(0, 2, 1, 0, 100)]);
    let e = plan(&m, &knobs(0.5)).unwrap_err();
    assert_eq!(e.code(), &OVER_CAPACITY);
    let msg = e.message.clone();
    for want in ["120", "200", "0.5", "100"] {
        assert!(msg.contains(want), "{want} not in {msg}");
    }
}

#[test]
fn fixed_charge_scaled_by_target() {
    // 16 by 16 core, a fixed block of 4 by 4 at (4, 4). Four cells.
    let m = build(&same(4, 2, 2), &[("blk", 4, 4, 4, 4)], &rows(8, 2, 16));
    // rho_t 0.5: whitespace 240, 26 fillers, 30 objects, 8 bins of 2 by 2: the block covers
    // the four bins (2..4, 2..4), each at density 0.5 (a covered bin is scaled by rho_t).
    let k = knobs(0.5);
    let p = plan(&m, &k).unwrap();
    assert_eq!(p.count, 26);
    let d = Density::new(&m, &p, &k).unwrap();
    assert_eq!(d.bins(), 8);
    assert_eq!(d.bin_size(), (2.0, 2.0));
    let f = d.fixed_density();
    for ix in 0..8 {
        for iy in 0..8 {
            let want = if (2..4).contains(&ix) && (2..4).contains(&iy) {
                0.5
            } else {
                0.0
            };
            assert!(
                (f[ix * 8 + iy] - want).abs() < 1e-8,
                "({ix}, {iy}): {}",
                f[ix * 8 + iy]
            );
        }
    }
    // rho_t 0.25: 11 fillers, 15 objects, 4 bins of 4 by 4: the block is the bin (1, 1).
    let k = knobs(0.25);
    let p = plan(&m, &k).unwrap();
    assert_eq!(p.count, 11);
    let d = Density::new(&m, &p, &k).unwrap();
    assert_eq!(d.bins(), 4);
    let f = d.fixed_density();
    for ix in 0..4 {
        for iy in 0..4 {
            let want = if ix == 1 && iy == 1 { 0.25 } else { 0.0 };
            assert!(
                (f[ix * 4 + iy] - want).abs() < 1e-8,
                "({ix}, {iy}): {}",
                f[ix * 4 + iy]
            );
        }
    }
}

#[test]
fn dark_node_covers_row_gap() {
    // Two rows, y 0..2 and y 6..8, of 8 sites: the gap y 2..6 is no row. Two cells.
    let r: Vec<Row> = vec![(0, 2, 1, 0, 8), (6, 2, 1, 0, 8)];
    let m = build(&same(2, 2, 2), &[], &r);
    // Whitespace 32, rho_t 1: 24 filler area, 6 fillers, 8 objects, 4 bins of 2 by 2.
    let k = knobs(1.0);
    let p = plan(&m, &k).unwrap();
    assert_eq!(p.count, 6);
    let d = Density::new(&m, &p, &k).unwrap();
    assert_eq!(d.bins(), 4);
    let f = d.fixed_density();
    for ix in 0..4 {
        for iy in 0..4 {
            let want = if iy == 1 || iy == 2 { 1.0 } else { 0.0 };
            assert!(
                (f[ix * 4 + iy] - want).abs() < 1e-8,
                "({ix}, {iy}): {}",
                f[ix * 4 + iy]
            );
        }
    }
}

#[test]
fn uniform_density_has_zero_field() {
    // Sixteen cells of 2 by 2 tile an 8 by 8 core at rho_t 1: no fillers, 4 by 4 bins, every
    // bin at density 1.
    let m = build(&same(16, 2, 2), &[], &rows(4, 2, 8));
    let k = knobs(1.0);
    let p = plan(&m, &k).unwrap();
    assert_eq!(p.count, 0);
    let mut d = Density::new(&m, &p, &k).unwrap();
    let mut st = GpState::new(&m, 0);
    for i in 0..16 {
        put(
            &m,
            &mut st,
            &format!("c{i}"),
            f64::from((i / 4) * 2),
            f64::from((i % 4) * 2),
        );
    }
    d.charge(&m, &st).unwrap();
    let e = d.field();
    assert_eq!(d.density().len(), 16);
    assert_eq!(d.field_x().len(), 16);
    for v in d.density() {
        assert!((v - 1.0).abs() < 1e-8, "{v}");
    }
    assert!(e.abs() < 1e-12, "{e}");
    for v in d.field_x().iter().chain(d.field_y()) {
        assert!(v.abs() < 1e-8, "{v}");
    }
}

#[test]
fn the_field_without_the_potential_is_the_field_bit_for_bit() {
    // The descent reads the field only: `field_only` skips the potential and the energy, and
    // the field components are those of `field`, twice in a row (the transforms keep a scratch
    // map between calls).
    let m = build(&same(3, 2, 2), &[], &rows(16, 2, 32));
    let k = knobs(0.05);
    let p = plan(&m, &k).unwrap();
    let mut d = Density::with_bins(&m, &p, &k, 16).unwrap();
    let mut st = GpState::new(&m, p.count);
    put(&m, &mut st, "c0", 10.0, 14.0);
    put(&m, &mut st, "c1", 12.0, 14.0);
    put(&m, &mut st, "c2", 3.0, 20.0);
    d.charge(&m, &st).unwrap();
    assert!(d.field() > 0.0);
    let bits = |v: &[f64]| v.iter().map(|x| x.to_bits()).collect::<Vec<u64>>();
    let full = (bits(d.field_x()), bits(d.field_y()));
    assert_ne!(d.potential().len(), 0);
    d.field_only();
    assert_eq!(d.potential().len(), 0, "the potential is dropped");
    assert_eq!((bits(d.field_x()), bits(d.field_y())), full);
    assert!(
        full.0.iter().any(|&b| f64::from_bits(b) != 0.0),
        "a field to compare"
    );
}

#[test]
fn single_cell_field_points_outward() {
    // One cell of 2 by 2 in a 32 by 32 core, 16 by 16 bins of 2 by 2, on bin (5, 7). The
    // target density is area / whitespace = 2^-8, so there are no fillers.
    let m = build(&same(1, 2, 2), &[], &rows(16, 2, 32));
    let k = knobs(0.003_906_25);
    let p = plan(&m, &k).unwrap();
    assert_eq!(p.count, 0);
    let mut d = Density::with_bins(&m, &p, &k, 16).unwrap();
    let mut st = GpState::new(&m, 0);
    put(&m, &mut st, "c0", 10.0, 14.0);
    d.charge(&m, &st).unwrap();
    assert!(d.field() > 0.0);
    let at = |ix: usize, iy: usize| ix * 16 + iy;
    let (ex, ey, psi) = (d.field_x(), d.field_y(), d.potential());
    // A positive charge: the field points away from it, and the potential peaks on it.
    assert!(
        ex[at(8, 7)] > 1e-6 && ex[at(2, 7)] < -1e-6,
        "{} {}",
        ex[at(8, 7)],
        ex[at(2, 7)]
    );
    assert!(
        ey[at(5, 11)] > 1e-6 && ey[at(5, 3)] < -1e-6,
        "{} {}",
        ey[at(5, 11)],
        ey[at(5, 3)]
    );
    let top = psi.iter().copied().fold(f64::MIN, f64::max);
    assert!((psi[at(5, 7)] - top).abs() < 1e-12);
}

/// The model for the finite-difference tests: a 64 by 32 core (bins 2 by 1 at 32 bins), 60 cells
/// of width 2 to 6 and height 1 or 2 and a fixed block.
fn fd_model() -> PlaceModel {
    let mut rng = Lcg(11);
    let cells: Vec<(String, i32, i32)> = (0..60)
        .map(|i| {
            (
                format!("c{i}"),
                2 + rng.below(5) as i32,
                1 + rng.below(2) as i32,
            )
        })
        .collect();
    build(&cells, &[("blk", 8, 6, 24, 10)], &rows(16, 2, 64))
}

/// The fit of the gradient to the central difference of the energy on the model of
/// [`fd_model`] with `bins` bins per side: per axis the regression coefficient
/// `sum(fd g) / sum(fd^2)` and the correlation `sum(fd g) / sqrt(sum(fd^2) sum(g^2))` over all
/// movable cells.
fn fd_fit(bins: usize) -> [(f64, f64); 2] {
    let m = fd_model();
    let k = knobs(0.6);
    let p = plan(&m, &k).unwrap();
    assert!(p.count > 50, "{p:?}");
    let mut d = Density::with_bins(&m, &p, &k, bins).unwrap();
    assert_eq!(d.bin_size(), (64.0 / bins as f64, 32.0 / bins as f64));
    let mut st = GpState::new(&m, p.count);
    let mut rng = Lcg(5);
    for &i in &st.movable.clone() {
        let (w, h) = m.objs.size(i, m.objs.orient[i]);
        st.x[i] = 1.0 + rng.unit() * (62.0 - f64::from(w));
        st.y[i] = 1.0 + rng.unit() * (30.0 - f64::from(h));
    }
    let mut r = Rng::new(3, "t", TaskKey(0));
    scatter(&p, &m.region, &mut st, &mut r);
    d.charge(&m, &st).unwrap();
    d.field();
    let mut grad = vec![[9.0; 2]; st.x.len()];
    d.gradient(&st, &mut grad);
    // The fixed block has no gradient; the buffer is written for every object and filler.
    assert_eq!(grad[obj(&m, "blk")], [0.0, 0.0]);
    assert!(grad.iter().all(|g| g[0] != 9.0));
    let energy = |d: &mut Density, st: &GpState| {
        d.charge(&m, st).unwrap();
        d.field()
    };
    let h = 0.02;
    // Per axis: the sums of fd * fd, fd * g and g * g over all movable cells.
    let mut sums = [[0.0_f64; 3]; 2];
    for &i in &st.movable.clone() {
        for axis in 0..2 {
            let mut s = st.clone();
            let c = if axis == 0 { &mut s.x } else { &mut s.y };
            c[i] += h;
            let up = energy(&mut d, &s);
            let c = if axis == 0 { &mut s.x } else { &mut s.y };
            c[i] -= 2.0 * h;
            let down = energy(&mut d, &s);
            let (fd, g) = ((up - down) / (2.0 * h), grad[i][axis]);
            sums[axis][0] += fd * fd;
            sums[axis][1] += fd * g;
            sums[axis][2] += g * g;
        }
    }
    sums.map(|[ff, fg, gg]| (fg / ff, fg / (ff * gg).sqrt()))
}

#[test]
fn gradient_matches_finite_difference_of_the_energy() {
    // A 64 by 32 core (bins of 1 by 0.5, a ratio of 2). The gradient is the field averaged over
    // the cell (ePlace15 Eq. 16); the finite difference is the exact slope of the discrete
    // energy. They agree up to the difference between the spectral derivative and a difference
    // of the potential over the bins, which is noise from the cell edges (about 2 percent in
    // the coefficient at 64 bins, by seed). So this case tests the fit only to 5 percent: a
    // field of the wrong scale in one axis (the bin width used for the height), a sign or a
    // swapped axis moves the coefficient by 50 percent or more.
    for (axis, (slope, corr)) in fd_fit(64).into_iter().enumerate() {
        assert!((slope - 1.0).abs() < 0.05, "axis {axis}: slope {slope}");
        assert!(corr > 0.97, "axis {axis}: corr {corr}");
    }
}

#[test]
fn gradient_scale_is_exact_on_resolved_cells() {
    // 256 bins of 0.25 by 0.125: every cell (width 2 to 6, height 1 or 2) is at least 8 bins
    // wide and tall, so the edge noise is small and the coefficient is tested to 1 percent. A
    // factor of 64 / 63 in the frequencies (1.6 percent) fails it.
    for (axis, (slope, corr)) in fd_fit(256).into_iter().enumerate() {
        assert!((slope - 1.0).abs() < 0.01, "axis {axis}: slope {slope}");
        assert!(corr > 0.99, "axis {axis}: corr {corr}");
    }
}

#[test]
fn smoothing_keeps_area() {
    // A 16 by 16 core, 8 by 8 bins of 2 by 2, one movable object, rho_t = area / 256 (no fillers
    // for a cell; a macro leaves room for one, which the movable map does not count).
    let one = |w: i32, h: i32, x: f64, y: f64| {
        let cells = vec![("c0".to_owned(), w, h)];
        let m = build(&cells, &[], &rows(8, 2, 16));
        let k = knobs(f64::from(w * h) / 256.0);
        let p = plan(&m, &k).unwrap();
        let mut d = Density::with_bins(&m, &p, &k, 8).unwrap();
        let mut st = GpState::new(&m, p.count);
        put(&m, &mut st, "c0", x, y);
        d.charge(&m, &st).unwrap();
        d.movable_density()
    };
    // 1 by 1 on a bin corner: stretched to 2 by 2 at density 1/4 (Eq. 25), four bins, each
    // 1 * 1 * 0.25 / 4 = 1/16.
    let map = one(1, 1, 5.5, 5.5);
    for ix in 0..8 {
        for iy in 0..8 {
            let want = if (2..4).contains(&ix) && (2..4).contains(&iy) {
                0.0625
            } else {
                0.0
            };
            assert!(
                (map[ix * 8 + iy] - want).abs() < 1e-8,
                "({ix}, {iy}): {}",
                map[ix * 8 + iy]
            );
        }
    }
    // The area is kept: 1, 3 by 1 (wider than a bin: stretched in y only) and 5 by 5 (no
    // stretch), in bin area units of 4. The 5 by 5 object is a macro (the rows are 2 high), so
    // its charge is its area times rho_t = 25 / 256.
    for (w, h, x, y) in [
        (1, 1, 3.3, 4.7),
        (3, 1, 6.1, 9.2),
        (5, 5, 2.3, 7.9),
        (1, 1, 1.0, 1.0),
    ] {
        let sum: f64 = one(w, h, x, y).iter().sum();
        let want = f64::from(w * h) * if h > 2 { f64::from(w * h) / 256.0 } else { 1.0 };
        assert!((sum * 4.0 - want).abs() < 1e-8, "{w}x{h}: {sum}");
    }
    // The part of the widened box outside the core is lost: a 1 by 1 object at the corner
    // (0, 0) is stretched to [-0.5, 1.5]^2 and 1.5 by 1.5 of it is inside, 2.25 of 4 of its
    // area, so 0.5625 is kept.
    let sum: f64 = one(1, 1, 0.0, 0.0).iter().sum();
    assert!((sum * 4.0 - 0.5625).abs() < 1e-8, "{sum}");
}

/// `(bins, blocks, overflow)` of `d`.
fn parts(d: &Density) -> (f64, f64, f64) {
    let (a, b) = d.overflow_parts();
    (a, b, d.overflow())
}

#[test]
fn overflow_hand_value() {
    // 8 by 8 core, four cells of 2 by 2, rho_t 0.5: A_fc = 32 - 16 = 16, four fillers, 8
    // objects, 4 by 4 bins of 2 by 2 (area 4). Rows of height 2: one row per block
    // (`overflow_bin_rows` 1), so a block is one bin and the second sum is Eq. 37 at rho_t.
    let m = build(&same(4, 2, 2), &[], &rows(4, 2, 8));
    let k = GlobalKnobs {
        overflow_bin_rows: 1,
        ..knobs(0.5)
    };
    let p = plan(&m, &k).unwrap();
    assert_eq!(p.count, 4);
    let mut d = Density::new(&m, &p, &k).unwrap();
    assert_eq!(d.bins(), 4);
    assert_eq!(d.overflow_blocks(), (1, 1));
    let mut st = GpState::new(&m, 4);
    // All four cells in bin (0, 0): density 4. Capacity 1: excess (4 - 1) * 4 = 12; capacity
    // 0.5: (4 - 0.5) * 4 = 14; over the movable area 16.
    for i in 0..4 {
        put(&m, &mut st, &format!("c{i}"), 0.0, 0.0);
    }
    for f in st.fillers.clone() {
        st.x[f] = 6.0;
        st.y[f] = 6.0;
    }
    d.charge(&m, &st).unwrap();
    let (a, b, t) = parts(&d);
    assert!((a - 0.75).abs() < 1e-8, "{a}");
    assert!((b - 0.875).abs() < 1e-8, "{b}");
    assert_eq!(t, b);
    // One cell in each of four bins, the fillers stacked in one: density 1 in the cell bins,
    // no bin over 1, excess 0.5 * 4 each at rho_t, 8 over 16. The fillers do not count.
    for i in 0..4 {
        put(
            &m,
            &mut st,
            &format!("c{i}"),
            f64::from(i * 2),
            f64::from(i * 2),
        );
    }
    d.charge(&m, &st).unwrap();
    let (a, b, t) = parts(&d);
    assert_eq!(a, 0.0);
    assert!((b - 0.5).abs() < 1e-8, "{b}");
    assert_eq!(t, b);
    // With blocks of ten rows (the default) the whole core is one block, at 16 / 64 = 0.25 of
    // the target 0.5: only the bins count, and the stacked cells give 0.75.
    let k = knobs(0.5);
    let mut d = Density::new(&m, &p, &k).unwrap();
    assert_eq!(d.overflow_blocks(), (4, 4));
    for i in 0..4 {
        put(&m, &mut st, &format!("c{i}"), 0.0, 0.0);
    }
    d.charge(&m, &st).unwrap();
    let (a, b, t) = parts(&d);
    assert!((a - 0.75).abs() < 1e-8, "{a}");
    assert_eq!(b, 0.0);
    assert_eq!(t, a);
}

#[test]
fn spread_cells_reach_a_target_below_one() {
    // 16 by 16 core, rows of height 2, 8 by 8 bins of 2 by 2, rho_t 0.5. 32 cells of 2 by 2 on a
    // checkerboard of the bins: a legal placement at the target. Every bin is at density 1 or
    // 0, so Eq. 37 at rho_t on the bins is (1 - 0.5) * 4 * 32 / 128 = 0.5 whatever the
    // placement, and the stop 0.1 is never reached. With blocks of two rows (2 by 2 bins) each
    // block holds two cells, at density 0.5: the overflow is 0.
    let m = build(&same(32, 2, 2), &[], &rows(8, 2, 16));
    let k = GlobalKnobs {
        overflow_bin_rows: 2,
        ..knobs(0.5)
    };
    let p = plan(&m, &k).unwrap();
    let mut d = Density::with_bins(&m, &p, &k, 8).unwrap();
    assert_eq!(d.overflow_blocks(), (2, 2));
    let mut st = GpState::new(&m, p.count);
    let mut c = 0;
    for ix in 0..8 {
        for iy in 0..8 {
            if (ix + iy) % 2 == 0 {
                put(
                    &m,
                    &mut st,
                    &format!("c{c}"),
                    f64::from(ix * 2),
                    f64::from(iy * 2),
                );
                c += 1;
            }
        }
    }
    assert_eq!(c, 32);
    d.charge(&m, &st).unwrap();
    assert_eq!(parts(&d), (0.0, 0.0, 0.0));
    let one_row = GlobalKnobs {
        overflow_bin_rows: 1,
        ..k
    };
    let mut d = Density::with_bins(&m, &p, &one_row, 8).unwrap();
    d.charge(&m, &st).unwrap();
    let (a, b, _) = parts(&d);
    assert_eq!(a, 0.0);
    assert!((b - 0.5).abs() < 1e-8, "{b}");
    // c1 moved onto c0 in bin (0, 0): that bin is at 2, excess (2 - 1) * 4 = 4; its block
    // holds three cells, 12 of 16, excess (0.75 - 0.5) * 16 = 4; over 128.
    let mut d = Density::with_bins(&m, &p, &k, 8).unwrap();
    put(&m, &mut st, "c1", 0.0, 0.0);
    d.charge(&m, &st).unwrap();
    let (a, b, _) = parts(&d);
    assert!((a - 4.0 / 128.0).abs() < 1e-8, "{a}");
    assert!((b - 4.0 / 128.0).abs() < 1e-8, "{b}");
    // And c3 onto it as well: the bin at 3, excess 8; the block at 1, excess 8.
    put(&m, &mut st, "c3", 0.0, 0.0);
    let mut d = Density::with_bins(&m, &p, &k, 8).unwrap();
    d.charge(&m, &st).unwrap();
    let (a, b, _) = parts(&d);
    assert!((a - 8.0 / 128.0).abs() < 1e-8, "{a}");
    assert!((b - 8.0 / 128.0).abs() < 1e-8, "{b}");
}

#[test]
fn overflow_at_target_one_is_eq37_on_the_bins() {
    // At rho_t 1 a block's excess is never above the sum of its bins' excesses, so the overflow
    // is the first sum, bit for bit, for any placement and any block size.
    let m = build(&same(300, 3, 2), &[], &rows(30, 2, 60));
    let p = plan(&m, &knobs(1.0)).unwrap();
    let mut rng = Rng::new(5, "t", TaskKey(0));
    for rows in [1, 2, 3, 10] {
        let k = GlobalKnobs {
            overflow_bin_rows: rows,
            ..knobs(1.0)
        };
        let mut d = Density::with_bins(&m, &p, &k, 32).unwrap();
        let mut st = GpState::new(&m, p.count);
        for spread in [5.0, 20.0, 57.0] {
            for i in st.movable.clone() {
                st.x[i] = rng.next_f64() * spread;
                st.y[i] = rng.next_f64() * spread;
            }
            d.charge(&m, &st).unwrap();
            let (a, b, t) = parts(&d);
            assert!(b <= a, "{rows} {spread}: {b} > {a}");
            assert_eq!(t.to_bits(), a.to_bits(), "{rows} {spread}");
            assert!(a > 0.0, "{rows} {spread}");
        }
    }
}

#[test]
fn overflow_blocks_span_the_rows() {
    // 40 by 40 core of rows of height 4: 64 bins of 0.625. Ten rows are 40: 64 bins, all of
    // them (one block). Three rows are 12: 19.2 bins, 20. One row: 6.4 bins, 7.
    let m = build(&same(4, 2, 4), &[], &rows(10, 4, 40));
    let p = plan(&m, &knobs(1.0)).unwrap();
    for (r, want) in [(10, 64), (3, 20), (1, 7), (100, 64)] {
        let k = GlobalKnobs {
            overflow_bin_rows: r,
            ..knobs(1.0)
        };
        let d = Density::with_bins(&m, &p, &k, 64).unwrap();
        assert_eq!(d.overflow_blocks(), (want, want), "{r}");
    }
}

#[test]
fn charge_scale_cannot_overflow() {
    // The most one object adds to one bin is 1 (a density), at 2^frac_bits steps. The fixed
    // charge adds at most one more. The sum of all of them fits in an i64.
    assert_eq!(CHARGE_SCALE.frac_bits(), CHARGE_FRAC_BITS);
    let one = CHARGE_SCALE.to_fixed(1.0).unwrap();
    assert_eq!(one, 1_i64 << CHARGE_FRAC_BITS);
    assert!((MAX_OBJECTS as u128 + 1) * (one as u128) <= i64::MAX as u128);
    assert!((MAX_OBJECTS as u128 + 2) * (one as u128) > i64::MAX as u128);
    assert!(check_count(MAX_OBJECTS).is_ok());
    let e = check_count(MAX_OBJECTS + 1).unwrap_err();
    assert_eq!(e.code(), &TOO_MANY_CHARGES);
    assert!(
        e.message.contains(&(MAX_OBJECTS + 1).to_string()),
        "{}",
        e.message
    );
    assert!(
        e.message.contains(&MAX_OBJECTS.to_string()),
        "{}",
        e.message
    );
}

#[test]
fn many_cells_in_one_bin_add_exactly() {
    // 1000 cells of 2 by 2, all at the origin, in a 64 by 64 core with 32 by 32 bins of 2 by 2:
    // bin (0, 0) holds density 1000 exactly (each contribution is exactly 1 in fixed point).
    let m = build(&same(1000, 2, 2), &[], &rows(32, 2, 64));
    let k = knobs(1.0);
    let p = plan(&m, &k).unwrap();
    assert_eq!(p.count, 24);
    let mut d = Density::with_bins(&m, &p, &k, 32).unwrap();
    let st = GpState::new(&m, p.count);
    d.charge(&m, &st).unwrap();
    let map = d.movable_density();
    assert_eq!(map[0], 1000.0);
    assert_eq!(map.iter().sum::<f64>(), 1000.0);
    // The fillers sit on the same bin, so the total is 1024.
    assert_eq!(d.density()[0], 1024.0);
}

#[test]
fn bin_count_rule() {
    // ePlace15 section 6.1: the power of two at or above the square root of the object count,
    // capped.
    for (n, cap, want) in [
        (0, 1024, 2),
        (1, 1024, 2),
        (4, 1024, 2),
        (5, 1024, 4),
        (16, 1024, 4),
        (17, 1024, 8),
        (64, 1024, 8),
        (65, 1024, 16),
        (1_000_000, 1024, 1024),
        (1_000_000, 256, 256),
        (1_048_576, 4096, 1024),
        (1_048_577, 4096, 2048),
    ] {
        assert_eq!(bins_for(n, cap), want, "n {n} cap {cap}");
    }
}

#[test]
fn bad_knobs_are_named_errors() {
    let m = build(&same(4, 2, 2), &[], &[(0, 2, 1, 0, 100)]);
    for bad in [0.0, -0.5, 1.5, f64::NAN] {
        let e = plan(&m, &knobs(bad)).unwrap_err();
        assert_eq!(e.code(), &BAD_DENSITY_KNOB);
        assert!(e.message.contains("target_density"), "{}", e.message);
        assert!(e.message.contains(&format!("{bad}")), "{}", e.message);
    }
    for bad in [0.5, 0.7, -0.1, f64::NAN] {
        let k = GlobalKnobs {
            filler_trim: bad,
            ..GlobalKnobs::default()
        };
        let e = plan(&m, &k).unwrap_err();
        assert_eq!(e.code(), &BAD_DENSITY_KNOB);
        assert!(e.message.contains("filler_trim"), "{}", e.message);
    }
    let p = plan(&m, &knobs(0.5)).unwrap();
    for bad in [0, 1, 3, 100, 8192] {
        let k = GlobalKnobs {
            bins_max: bad,
            ..GlobalKnobs::default()
        };
        for e in [
            Density::new(&m, &p, &k).err().unwrap(),
            plan(&m, &k).unwrap_err(),
        ] {
            assert_eq!(e.code(), &BAD_DENSITY_KNOB);
            assert!(e.message.contains("bins_max"), "{}", e.message);
            assert!(e.message.contains(&bad.to_string()), "{}", e.message);
        }
    }
    let k = GlobalKnobs {
        overflow_bin_rows: 0,
        ..GlobalKnobs::default()
    };
    for e in [
        Density::new(&m, &p, &k).err().unwrap(),
        plan(&m, &k).unwrap_err(),
    ] {
        assert_eq!(e.code(), &BAD_DENSITY_KNOB);
        assert!(e.message.contains("overflow_bin_rows 0"), "{}", e.message);
    }
    for bad in [0, 1, 3, 100, 8192] {
        let e = Density::with_bins(&m, &p, &GlobalKnobs::default(), bad)
            .err()
            .unwrap();
        assert_eq!(e.code(), &BAD_BINS);
    }
}

#[test]
fn non_finite_position_is_plc0313() {
    let m = build(&same(3, 2, 2), &[], &[(0, 2, 1, 0, 100)]);
    let k = knobs(0.5);
    let p = plan(&m, &k).unwrap();
    let mut d = Density::new(&m, &p, &k).unwrap();
    let mut st = GpState::new(&m, p.count);
    st.y[2] = f64::INFINITY;
    st.x[1] = f64::NAN;
    let e = d.charge(&m, &st).unwrap_err();
    assert_eq!(e.code(), &NON_FINITE_DENSITY_POS);
    assert!(
        e.message.contains("c1") && e.message.contains("index 1"),
        "{}",
        e.message
    );
    // A filler is checked too.
    let mut st = GpState::new(&m, p.count);
    let f = st.fillers.start + 2;
    st.x[f] = f64::NEG_INFINITY;
    let e = d.charge(&m, &st).unwrap_err();
    assert_eq!(e.code(), &NON_FINITE_DENSITY_POS);
    assert!(e.message.contains(&format!("index {f}")), "{}", e.message);
}

#[test]
fn objects_far_outside_the_core_do_not_panic() {
    let m = build(&same(3, 2, 2), &[], &[(0, 2, 1, 0, 100)]);
    let k = knobs(0.5);
    let p = plan(&m, &k).unwrap();
    let mut d = Density::new(&m, &p, &k).unwrap();
    let mut st = GpState::new(&m, p.count);
    st.x[0] = -1e30;
    st.y[1] = 1e300;
    st.x[2] = 1e18;
    d.charge(&m, &st).unwrap();
    let e = d.field();
    assert!(e.is_finite());
    assert!(d.bins() >= 2);
    assert_eq!(d.field_x().len(), d.bins() * d.bins());
    let mut g = vec![[0.0; 2]; st.x.len()];
    d.gradient(&st, &mut g);
    assert!(g.iter().all(|v| v[0].is_finite() && v[1].is_finite()));
}

#[test]
fn fillers_start_inside_the_core() {
    let m = build(&same(4, 2, 2), &[], &rows(8, 2, 16));
    let k = knobs(0.5);
    let p = plan(&m, &k).unwrap();
    assert!(p.count > 5);
    let run = |seed: u64| {
        let mut st = GpState::new(&m, p.count);
        let before = st.clone();
        let mut r = Rng::new(seed, "t", TaskKey(0));
        scatter(&p, &m.region, &mut st, &mut r);
        // The objects keep their snapshot positions.
        assert_eq!(st.x[..4], before.x[..4]);
        st
    };
    let a = run(1);
    for f in a.fillers.clone() {
        assert!((0.0..=16.0 - p.w).contains(&a.x[f]), "{}", a.x[f]);
        assert!((0.0..=16.0 - p.h).contains(&a.y[f]), "{}", a.y[f]);
    }
    assert_eq!(a, run(1));
    assert_ne!(a, run(2));
    // Not all on one point.
    let xs: Vec<f64> = a.fillers.clone().map(|f| a.x[f]).collect();
    assert!(xs.iter().any(|&x| x != xs[0]));
}

#[test]
fn density_bits_1_8_16() {
    // 70000 cells of 2 by 2 in a 1000 by 502 core at rho_t 0.8: about 30000 fillers, 100000
    // objects in all, 512 by 512 bins.
    let cells = same(70_000, 2, 2);
    let m = build(&cells, &[("blk", 40, 20, 100, 100)], &rows(251, 2, 1000));
    let k = knobs(0.8);
    let run = |threads: usize| {
        run_at(threads, || {
            let p = plan(&m, &k).unwrap();
            let mut d = Density::new(&m, &p, &k).unwrap();
            let mut st = GpState::new(&m, p.count);
            let mut rng = Lcg(99);
            for &i in &st.movable.clone() {
                st.x[i] = rng.unit() * 995.0;
                st.y[i] = rng.unit() * 497.0;
            }
            let mut r = Rng::new(1, "t", TaskKey(0));
            scatter(&p, &m.region, &mut st, &mut r);
            d.charge(&m, &st).unwrap();
            let e = d.field();
            let mut g = vec![[0.0; 2]; st.x.len()];
            d.gradient(&st, &mut g);
            let bits = |v: &[f64]| v.iter().map(|x| x.to_bits()).collect::<Vec<u64>>();
            let mut out = vec![e.to_bits(), d.overflow().to_bits(), p.count as u64];
            out.extend(bits(&d.density()));
            out.extend(bits(d.potential()));
            out.extend(bits(d.field_x()));
            out.extend(bits(d.field_y()));
            out.extend(g.iter().flat_map(|v| [v[0].to_bits(), v[1].to_bits()]));
            (d.bins(), st.x.len(), out)
        })
        .unwrap()
    };
    let one = run(1);
    assert!(one.1 >= 100_000, "{}", one.1);
    assert_eq!(one.0, 512);
    assert!(one.2 == run(8).2, "8 threads");
    assert!(one.2 == run(16).2, "16 threads");
    assert!(f64::from_bits(one.2[0]) > 0.0);
}

#[test]
fn movable_macro_charge_is_scaled_by_target() {
    // ePlace15 p. A:9: the charge of every fixed or movable large macro is scaled down to the
    // target density. A 8 by 6 macro (taller than the rows of 2) on bins of 2 by 2 at rho_t 0.5
    // is 0.5 on its twelve bins; a 2 by 2 cell on one bin is 1.
    let cells = vec![("c0".to_owned(), 2, 2), ("mac".to_owned(), 8, 6)];
    let m = build(&cells, &[], &rows(8, 2, 16));
    let k = knobs(0.5);
    let p = plan(&m, &k).unwrap();
    let mut d = Density::with_bins(&m, &p, &k, 8).unwrap();
    let mut st = GpState::new(&m, p.count);
    put(&m, &mut st, "mac", 4.0, 4.0);
    put(&m, &mut st, "c0", 12.0, 12.0);
    d.charge(&m, &st).unwrap();
    let map = d.movable_density();
    for ix in 0..8 {
        for iy in 0..8 {
            let want = match (ix, iy) {
                (2..=5, 2..=4) => 0.5,
                (6, 6) => 1.0,
                _ => 0.0,
            };
            assert!(
                (map[ix * 8 + iy] - want).abs() < 1e-8,
                "({ix}, {iy}): {}",
                map[ix * 8 + iy]
            );
        }
    }
}

#[test]
fn overflow_uses_the_unsmoothed_area() {
    // Four cells of 1 by 1, stacked at [2.2, 3.2] x [2.5, 3.5], inside the bin (1, 1) of 2 by 2
    // bins (an 8 by 8 core, rho_t 0.5, blocks of one bin). The true density there is 4 / 4 = 1,
    // so the excess is (1 - 0.5) * 4 = 2 over the movable area 4: 0.5. The smoothed map (Eq. 25)
    // spreads each cell over two bins in x and gives 0.85 in the bin and an overflow of 0.35,
    // which could stop the solver early.
    let m = build(&same(4, 1, 1), &[], &rows(4, 2, 8));
    let k = GlobalKnobs {
        overflow_bin_rows: 1,
        ..knobs(0.5)
    };
    let p = plan(&m, &k).unwrap();
    assert_eq!(p.count, 28);
    let mut d = Density::with_bins(&m, &p, &k, 4).unwrap();
    let mut st = GpState::new(&m, p.count);
    for i in 0..4 {
        put(&m, &mut st, &format!("c{i}"), 2.2, 2.5);
    }
    d.charge(&m, &st).unwrap();
    let smoothed = d.movable_density();
    assert!((smoothed[4 + 1] - 0.85).abs() < 1e-8, "{}", smoothed[5]);
    assert!((d.overflow() - 0.5).abs() < 1e-8, "{}", d.overflow());
}

#[test]
fn filler_count_bound_is_64_per_object() {
    // One 1 by 1 cell: 1 object, so the bound is 64. A row of n sites of height 2 at rho_t 1
    // takes 2 n - 1 fillers of 1 by 1: 63 for n = 32 passes, 65 for n = 33 is refused.
    let k = knobs(1.0);
    let m = build(&same(1, 1, 1), &[], &[(0, 2, 1, 0, 32)]);
    assert_eq!(plan(&m, &k).unwrap().count, 63);
    let m = build(&same(1, 1, 1), &[], &[(0, 2, 1, 0, 33)]);
    let e = plan(&m, &k).unwrap_err();
    assert_eq!(e.code(), &TOO_MANY_FILLERS);
    for want in ["65", "64", "66"] {
        assert!(e.message.contains(want), "{want} not in {}", e.message);
    }
}

#[test]
fn realistic_filler_ratios_pass() {
    // 32 fillers for 4 cells (8 per movable cell, 6 per object) are above bins_max squared (4)
    // and above the movable count (4); the ISPD 2005 suite needs up to about 7 per object.
    let m = build(
        &same(4, 2, 2),
        &[("blk", 10, 2, 40, 0)],
        &[(0, 2, 1, 0, 100)],
    );
    let k = GlobalKnobs {
        target_density: 0.8,
        bins_max: 2,
        ..GlobalKnobs::default()
    };
    assert_eq!(plan(&m, &k).unwrap().count, 32);
}

#[test]
fn huge_filler_count_is_refused_before_allocating() {
    // One cell of 1 by 1 in a row of 2e9 sites of height 2: 3999999999 fillers of 1 by 1 at
    // rho_t 1. The message carries the true count, and nothing of that size is allocated.
    let m = build(&same(1, 1, 1), &[], &[(0, 2, 1, 0, 2_000_000_000)]);
    let e = plan(&m, &knobs(1.0)).unwrap_err();
    assert_eq!(e.code(), &TOO_MANY_FILLERS);
    assert!(e.message.contains("3999999999"), "{}", e.message);
    assert!(e.message.contains("bound is 64"), "{}", e.message);
}

#[test]
fn placed_macro_adds_no_overflow() {
    // A movable 8 by 6 macro on aligned 2 by 2 bins at rho_t 0.8 has charge density 0.8 on its
    // bins, which is the target, so it adds no overflow; its raw map is scaled like its charge.
    // Blocks of one bin, so the target applies bin by bin.
    let m = build(&[("mac".to_owned(), 8, 6)], &[], &rows(8, 2, 16));
    let k = GlobalKnobs {
        overflow_bin_rows: 1,
        ..knobs(0.8)
    };
    let p = plan(&m, &k).unwrap();
    let mut d = Density::with_bins(&m, &p, &k, 8).unwrap();
    let mut st = GpState::new(&m, p.count);
    put(&m, &mut st, "mac", 4.0, 4.0);
    d.charge(&m, &st).unwrap();
    assert_eq!(d.overflow(), 0.0);
}

#[test]
#[ignore = "measurement; needs SC_ISPD2005 (nix develop .#bench)"]
fn ispd2005_filler_counts() {
    // Run: nix develop .#bench -c cargo nextest run -p sc-place --release --run-ignored only
    // ispd2005_filler_counts --no-capture. Prints the filler count at rho_t 1 and the bound for
    // the eight benchmarks, and asserts none is refused.
    let root = std::path::PathBuf::from(std::env::var_os("SC_ISPD2005").unwrap());
    for name in [
        "adaptec1", "adaptec2", "adaptec3", "adaptec4", "bigblue1", "bigblue2", "bigblue3",
        "bigblue4",
    ] {
        let dir = root.join(name);
        let rd = |ext: &str| {
            String::from_utf8_lossy(&std::fs::read(dir.join(format!("{name}.{ext}"))).unwrap())
                .into_owned()
        };
        let parts = Parts {
            nodes: rd("nodes"),
            nets: rd("nets"),
            pl: rd("pl"),
            scl: rd("scl"),
        };
        let m = model(&design(&parts)).0;
        let p = plan(&m, &knobs(1.0)).unwrap_or_else(|e| panic!("{name}: {}", e.message));
        println!(
            "{name}: {} objects, {} fillers, {:.2} per object, bound {}",
            m.objs.len(),
            p.count,
            p.count as f64 / m.objs.len() as f64,
            64 * m.objs.len()
        );
    }
}

#[test]
fn the_overflow_of_a_shaped_target_is_over_the_sum_of_the_bin_targets() {
    // Sixteen cells of 2 by 2 tile an 8 by 8 core at rho_t 1, one in each of the 4 by 4 bins of
    // 2 by 2; the rows cover every bin. The bin (0, 0) has the target 0.5 and the others 1, so
    // the one block of the core holds 16 of 15.5 and the excess is half a bin: 0.5 * 4 / 64.
    let m = build(&same(16, 2, 2), &[], &rows(4, 2, 8));
    let k = knobs(1.0);
    let p = plan(&m, &k).unwrap();
    let mut d = Density::new(&m, &p, &k).unwrap();
    let mut st = GpState::new(&m, 0);
    for i in 0..16 {
        put(
            &m,
            &mut st,
            &format!("c{i}"),
            f64::from((i / 4) * 2),
            f64::from((i % 4) * 2),
        );
    }
    d.charge(&m, &st).unwrap();
    assert_eq!(
        d.overflow_parts(),
        (0.0, 0.0),
        "the flat target holds all of them"
    );
    let mut shape = vec![1.0; 16];
    shape[0] = 0.5;
    d.set_shape(&shape);
    assert_eq!(d.overflow_parts(), (0.0, 0.03125));
    assert_eq!(d.overflow(), 0.03125);
}

#[test]
fn the_capacity_of_a_shaped_block_counts_the_covered_share_of_each_bin() {
    // Two rows, y 0..2 and y 6..8, of 8 sites: each of the 2 by 2 bins of 4 by 4 is half
    // covered. Four cells of 2 by 2 fill the bin (0, 0) at rho_t 0.5; one bin per block. Flat,
    // the bin takes 0.5 and 0.5 of it is over; with a shape of ones it takes 0.5 * 0.5 and
    // 0.75 is over.
    let r: Vec<Row> = vec![(0, 2, 1, 0, 8), (6, 2, 1, 0, 8)];
    let m = build(&same(4, 2, 2), &[], &r);
    let k = GlobalKnobs {
        overflow_bin_rows: 1,
        ..knobs(0.5)
    };
    let p = plan(&m, &k).unwrap();
    assert_eq!(p.count, 0);
    let mut d = Density::new(&m, &p, &k).unwrap();
    assert_eq!(d.bins(), 2);
    let mut st = GpState::new(&m, 0);
    for (i, (x, y)) in [(0.0, 0.0), (2.0, 0.0), (0.0, 2.0), (2.0, 2.0)]
        .iter()
        .enumerate()
    {
        put(&m, &mut st, &format!("c{i}"), *x, *y);
    }
    d.charge(&m, &st).unwrap();
    assert_eq!(d.overflow_parts(), (0.0, 0.5));
    d.set_shape(&[1.0; 4]);
    assert_eq!(d.overflow_parts(), (0.0, 0.75));
}
