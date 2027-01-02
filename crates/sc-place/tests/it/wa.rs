//! Weighted-average wirelength: hand value, finite differences, the HPWL limit, one-pin nets,
//! far pins, weights, error codes and bit identity.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::many_single_char_names,
    clippy::needless_range_loop,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "tests"
)]

use crate::common;

use common::{Parts, design, model, nets as nets_text, nodes, obj, pl, scl};
use craft_kernel::run_at;
use sc_place::{GpState, PlaceModel, hpwl_f64, wa};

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

/// `cells` cells of 2 by 2 and `nets` nets of 1 to 5 pins, with pin offsets in {-1, 0, 1}.
fn random_model(cells: usize, nets: usize, seed: u64) -> PlaceModel {
    let names: Vec<String> = (0..cells).map(|i| format!("c{i}")).collect();
    let spec: Vec<(&str, i32, i32, bool)> =
        names.iter().map(|s| (s.as_str(), 2, 2, false)).collect();
    let at: Vec<(&str, i32, i32, bool)> = names
        .iter()
        .enumerate()
        .map(|(i, s)| (s.as_str(), (i as i32 % 40) * 2, (i as i32 / 40) * 2, false))
        .collect();
    let mut rng = Lcg(seed);
    let net_pins: Vec<Vec<(&str, f64, f64)>> = (0..nets)
        .map(|_| {
            let k = 1 + rng.below(5);
            (0..k)
                .map(|_| {
                    let c = names[rng.below(cells)].as_str();
                    (c, rng.below(3) as f64 - 1.0, rng.below(3) as f64 - 1.0)
                })
                .collect()
        })
        .collect();
    let refs: Vec<&[(&str, f64, f64)]> = net_pins.iter().map(Vec::as_slice).collect();
    let parts = Parts {
        nodes: nodes(&spec),
        nets: nets_text(&refs),
        pl: pl(&at),
        scl: scl(&(0..40).map(|r| (r * 2, 2, 1, 0, 100)).collect::<Vec<_>>()),
    };
    let db = design(&parts);
    model(&db).0
}

fn random_xy(m: &PlaceModel, seed: u64, span: f64) -> (Vec<f64>, Vec<f64>) {
    let mut rng = Lcg(seed);
    let n = m.objs.len();
    let x = (0..n).map(|_| rng.unit() * span).collect();
    let y = (0..n).map(|_| rng.unit() * span).collect();
    (x, y)
}

/// Two cells, one net of two pins at the cell centres.
fn two_cells(extra_net: bool) -> PlaceModel {
    let mut list: Vec<&[(&str, f64, f64)]> = vec![&[("a", 0.0, 0.0), ("b", 0.0, 0.0)]];
    if extra_net {
        list.push(&[("c", 0.0, 0.0)]);
    }
    let parts = Parts {
        nodes: nodes(&[("a", 2, 2, false), ("b", 2, 2, false), ("c", 2, 2, false)]),
        nets: nets_text(&list),
        pl: pl(&[("a", 0, 0, false), ("b", 4, 4, false), ("c", 8, 0, false)]),
        scl: scl(&[(0, 2, 1, 0, 40)]),
    };
    model(&design(&parts)).0
}

#[test]
fn wa_two_pin_hand_value() {
    // For two pins a distance d apart the model per axis is d tanh(d / (2 gamma)) (the two
    // weighted averages are d * e^(d/g) / (1 + e^(d/g)) and d / (1 + e^(d/g))), and its
    // derivative with respect to the far pin is tanh(r) + r / cosh(r)^2 for r = d / (2 gamma).
    // With gamma = 1, dx = 3, dy = 4:
    //   3 tanh(1.5) + 4 tanh(2) = 6.571555081237866
    //   d/dx = tanh(1.5) + 1.5 / cosh(1.5)^2 = 1.1762082120303392
    //   d/dy = tanh(2) + 2 / cosh(2)^2 = 1.1053292297821458
    let m = two_cells(false);
    let (a, b) = (obj(&m, "a"), obj(&m, "b"));
    let (mut x, mut y) = (vec![0.0; m.objs.len()], vec![0.0; m.objs.len()]);
    x[b] = 3.0;
    y[b] = 4.0;
    let mut grad = vec![[0.0; 2]; m.objs.len()];
    let total = wa(&m, &x, &y, 1.0, None, &mut grad, 16).unwrap();
    assert!((total - 6.571_555_081_237_866).abs() < 1e-12, "{total}");
    assert!(
        (grad[b][0] - 1.176_208_212_030_339_2).abs() < 1e-12,
        "{:?}",
        grad[b]
    );
    assert!(
        (grad[b][1] - 1.105_329_229_782_145_8).abs() < 1e-12,
        "{:?}",
        grad[b]
    );
    assert_eq!(grad[a][0], -grad[b][0]);
    assert_eq!(grad[a][1], -grad[b][1]);
}

#[test]
fn wa_gradient_matches_finite_difference() {
    // Central difference with step h = 1e-4 on 120 cells, gamma = 3, coordinates in [0, 60).
    // The function is smooth on the scale gamma, so the truncation error of the central
    // difference is about h^2 f''' / 6 <= h^2 / (6 gamma^2) per net term, below 1e-9 here.
    // The rounding error is about eps * |W| / h with |W| below 1e4, so about 2e-8. Every
    // partial is of order 1 (at most 2 per pin and net). The tolerance 1e-6 * (1 + |g|) is
    // 50 times the larger error, and a wrong sign, a lost factor or a missed pin is off by
    // order 1.
    let m = random_model(120, 160, 7);
    let (x, y) = random_xy(&m, 11, 60.0);
    let gamma = 3.0;
    let mut grad = vec![[0.0; 2]; m.objs.len()];
    wa(&m, &x, &y, gamma, None, &mut grad, 8).unwrap();
    let h = 1e-4;
    let mut scratch = vec![[0.0; 2]; m.objs.len()];
    let mut value = |x: &[f64], y: &[f64]| wa(&m, x, y, gamma, None, &mut scratch, 8).unwrap();
    let mut worst = 0.0_f64;
    let mut nonzero = 0;
    for i in 0..m.objs.len() {
        for dim in 0..2 {
            let (mut xp, mut yp, mut xm, mut ym) = (x.clone(), y.clone(), x.clone(), y.clone());
            if dim == 0 {
                xp[i] += h;
                xm[i] -= h;
            } else {
                yp[i] += h;
                ym[i] -= h;
            }
            let fd = (value(&xp, &yp) - value(&xm, &ym)) / (2.0 * h);
            let g = grad[i][dim];
            worst = worst.max((g - fd).abs() / (1.0 + g.abs()));
            nonzero += usize::from(g != 0.0);
        }
    }
    assert!(
        nonzero > 100,
        "the test needs non-trivial partials: {nonzero}"
    );
    assert!(worst < 1e-6, "worst relative difference {worst}");
}

#[test]
fn wa_tends_to_hpwl_as_gamma_shrinks() {
    // 12 cells in a row, 3 units apart, in a ring of two-pin and three-pin nets.
    let names: Vec<String> = (0..12).map(|i| format!("c{i}")).collect();
    let spec: Vec<(&str, i32, i32, bool)> =
        names.iter().map(|s| (s.as_str(), 2, 2, false)).collect();
    let at: Vec<(&str, i32, i32, bool)> = names
        .iter()
        .enumerate()
        .map(|(i, s)| (s.as_str(), i as i32 * 3, 0, false))
        .collect();
    let net_pins: Vec<Vec<(&str, f64, f64)>> = (0..12)
        .map(|i| {
            let mut v = vec![
                (names[i].as_str(), 0.0, 0.0),
                (names[(i + 5) % 12].as_str(), 0.0, 0.0),
            ];
            if i % 2 == 0 {
                v.push((names[(i + 7) % 12].as_str(), 0.0, 0.0));
            }
            v
        })
        .collect();
    let refs: Vec<&[(&str, f64, f64)]> = net_pins.iter().map(Vec::as_slice).collect();
    let parts = Parts {
        nodes: nodes(&spec),
        nets: nets_text(&refs),
        pl: pl(&at),
        scl: scl(&[(0, 2, 1, 0, 200)]),
    };
    let m = model(&design(&parts)).0;
    // Distinct x with gaps of at least 3 and y spread by multiples of 2.
    let x: Vec<f64> = (0..m.objs.len()).map(|i| i as f64 * 3.0).collect();
    let y: Vec<f64> = (0..m.objs.len())
        .map(|i| ((i * 5) % 7) as f64 * 2.0)
        .collect();
    let exact = hpwl_f64(&m, &x, &y, &m.objs.orient);
    assert!(exact > 100.0);
    let mut grad = vec![[0.0; 2]; m.objs.len()];
    let mut last = f64::INFINITY;
    for gamma in [8.0, 2.0, 0.5, 0.1, 0.01] {
        let w = wa(&m, &x, &y, gamma, None, &mut grad, 4).unwrap();
        let gap = exact - w;
        // WA13 Theorem 1 (p. 501): the model never exceeds the HPWL.
        assert!(gap >= -1e-9, "gamma {gamma}: gap {gap}");
        assert!(
            gap < last,
            "gamma {gamma}: gap {gap} did not shrink from {last}"
        );
        last = gap;
    }
    assert!(last < 1e-6, "gap at gamma 0.01: {last}");
}

#[test]
fn one_pin_net_has_zero_gradient() {
    let m = two_cells(true);
    let c = obj(&m, "c");
    let (x, y) = random_xy(&m, 3, 30.0);
    let mut grad = vec![[9.0; 2]; m.objs.len()];
    let total = wa(&m, &x, &y, 2.0, None, &mut grad, 4).unwrap();
    // The one-pin net on c adds nothing, and c is on no other net.
    assert_eq!(grad[c], [0.0, 0.0]);
    let mut grad2 = vec![[0.0; 2]; m.objs.len()];
    let again = wa(&m, &x, &y, 2.0, None, &mut grad2, 4).unwrap();
    assert_eq!(total.to_bits(), again.to_bits());
    assert!(total > 0.0);
    // The two-pin net pulls a and b together with equal and opposite partials.
    let (a, b) = (obj(&m, "a"), obj(&m, "b"));
    assert_eq!(grad[a][0], -grad[b][0]);
    assert_eq!(grad[a][1], -grad[b][1]);
}

#[test]
fn far_pins_no_overflow() {
    // exp(1e9) overflows; the shifted form must stay finite.
    let m = two_cells(false);
    let b = obj(&m, "b");
    let (mut x, mut y) = (vec![0.0; m.objs.len()], vec![0.0; m.objs.len()]);
    x[b] = 1.0e9;
    y[b] = -1.0e9;
    let mut grad = vec![[0.0; 2]; m.objs.len()];
    let total = wa(&m, &x, &y, 1.0, None, &mut grad, 4).unwrap();
    assert!((total - 2.0e9).abs() < 1e-3, "{total}");
    assert!((grad[b][0] - 1.0).abs() < 1e-12, "{:?}", grad[b]);
    assert!((grad[b][1] + 1.0).abs() < 1e-12, "{:?}", grad[b]);
    // A tiny gamma underflows every exponent but the largest: the HPWL, no NaN.
    let total = wa(&m, &x, &y, 1.0e-300, None, &mut grad, 4).unwrap();
    assert!((total - 2.0e9).abs() < 1e-3, "{total}");
    assert!(grad.iter().flatten().all(|g| g.is_finite()));
}

#[test]
fn weights_scale_value_and_gradient_per_net() {
    // Net 0 (a, b) has weight 2.5 and net 1 (one pin on c) has weight 7.
    let m = two_cells(true);
    let (x, y) = random_xy(&m, 5, 20.0);
    let mut g1 = vec![[0.0; 2]; m.objs.len()];
    let mut g2 = vec![[0.0; 2]; m.objs.len()];
    let v1 = wa(&m, &x, &y, 2.0, None, &mut g1, 4).unwrap();
    let v2 = wa(&m, &x, &y, 2.0, Some(&[2.5, 7.0]), &mut g2, 4).unwrap();
    assert!((v2 - 2.5 * v1).abs() < 1e-12 * v1.abs());
    for (a, b) in g1.iter().zip(&g2) {
        assert!((b[0] - 2.5 * a[0]).abs() < 1e-12 && (b[1] - 2.5 * a[1]).abs() < 1e-12);
    }
    // A zero weight removes the net.
    let v0 = wa(&m, &x, &y, 2.0, Some(&[0.0, 1.0]), &mut g2, 4).unwrap();
    assert_eq!(v0, 0.0);
    assert!(g2.iter().all(|g| *g == [0.0, 0.0]));
}

#[test]
fn bad_inputs_are_named_errors() {
    let m = two_cells(true);
    let b = obj(&m, "b");
    let (x, y) = random_xy(&m, 5, 20.0);
    let mut grad = vec![[0.0; 2]; m.objs.len()];
    for gamma in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        let d = wa(&m, &x, &y, gamma, None, &mut grad, 4).expect_err("refused");
        assert_eq!(d.code().as_str(), "PLC0202", "gamma {gamma}");
        assert!(
            d.message.contains(&format!("parameter {gamma} ")),
            "{}",
            d.message
        );
    }
    // A position that is not finite is refused whatever its nets are: b is on a live net, c
    // only on a one-pin net.
    for (name, obj_ix) in [("b", b), ("c", obj(&m, "c"))] {
        let mut bad = x.clone();
        bad[obj_ix] = f64::NAN;
        let d = wa(&m, &bad, &y, 1.0, None, &mut grad, 4).expect_err("refused");
        assert_eq!(d.code().as_str(), "PLC0203", "{name}");
        assert!(
            d.message
                .contains(&format!("object {name} (index {obj_ix})")),
            "{}",
            d.message
        );
        let mut bad_y = y.clone();
        bad_y[obj_ix] = f64::NEG_INFINITY;
        let d = wa(&m, &x, &bad_y, 1.0, None, &mut grad, 4).expect_err("refused");
        assert_eq!(d.code().as_str(), "PLC0203", "{name}");
    }
    // A weight that is not finite names its net, here net 1 (the one-pin net on c).
    let d = wa(&m, &x, &y, 1.0, Some(&[1.0, f64::INFINITY]), &mut grad, 4).expect_err("refused");
    assert_eq!(d.code().as_str(), "PLC0201");
    assert!(d.message.contains("net 1 "), "{}", d.message);
    assert!(d.message.contains("first on c"), "{}", d.message);
    // Coordinates so large that the sum of the distances overflows.
    let mut huge = vec![0.0; m.objs.len()];
    huge[b] = f64::MAX;
    let mut huge_y = vec![0.0; m.objs.len()];
    huge_y[b] = -f64::MAX;
    let d = wa(&m, &huge, &huge_y, 1.0, None, &mut grad, 4).expect_err("refused");
    assert_eq!(d.code().as_str(), "PLC0201");
    assert!(d.message.contains("net 0 "), "{}", d.message);
    assert!(d.message.contains("2 pins"), "{}", d.message);
    assert!(d.message.contains("first on a"), "{}", d.message);
}

#[test]
fn filler_tail_of_the_gradient_is_zeroed() {
    let m = two_cells(false);
    let n = m.objs.len();
    let (x, y) = random_xy(&m, 5, 20.0);
    let mut grad = vec![[9.0; 2]; n + 4];
    wa(&m, &x, &y, 2.0, None, &mut grad, 4).unwrap();
    assert!(
        grad[..n]
            .iter()
            .any(|g| (g[0] - 9.0).abs() > 1e-9 && (g[1] - 9.0).abs() > 1e-9)
    );
    assert!(
        grad[n..].iter().all(|g| *g == [0.0, 0.0]),
        "{:?}",
        &grad[n..]
    );
}

#[test]
fn gp_state_holds_the_snapshot_and_the_ranges() {
    let m = two_cells(true);
    let s = GpState::new(&m, 3);
    let n = m.objs.len();
    assert_eq!(s.x.len(), n + 3);
    assert_eq!(s.y.len(), n + 3);
    assert_eq!(s.fillers, n..n + 3);
    let b = obj(&m, "b");
    assert_eq!((s.x[b], s.y[b]), (4.0, 4.0));
    assert_eq!(s.movable, (0..n).collect::<Vec<_>>());
    assert!(s.x[n..].iter().all(|v| *v == 0.0));
}

#[test]
fn wa_bits_1_8_16() {
    // 6000 nets: many chunks at every grain. Same bits for the thread counts and the grains.
    let m = random_model(1500, 6000, 99);
    let (x, y) = random_xy(&m, 17, 80.0);
    let weights: Vec<f64> = (0..m.net_count()).map(|i| 0.5 + (i % 7) as f64).collect();
    let run = |grain: usize| {
        let mut grad = vec![[0.0; 2]; m.objs.len()];
        let v = wa(&m, &x, &y, 1.5, Some(&weights), &mut grad, grain).unwrap();
        let bits: Vec<[u64; 2]> = grad
            .iter()
            .map(|g| [g[0].to_bits(), g[1].to_bits()])
            .collect();
        (v.to_bits(), bits)
    };
    let one = run_at(1, || run(64)).unwrap();
    assert!(f64::from_bits(one.0) > 0.0);
    assert!(one.1.iter().any(|g| g[0] != 0 || g[1] != 0));
    for threads in [8, 16] {
        assert_eq!(
            run_at(threads, || run(64)).unwrap(),
            one,
            "{threads} threads"
        );
    }
    for grain in [1, 7, 4096] {
        assert_eq!(run_at(8, || run(grain)).unwrap(), one, "grain {grain}");
    }
}
