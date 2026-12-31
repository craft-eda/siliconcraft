//! Global placement: the schedules, the start, the Nesterov solver and its codes.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::float_cmp,
    clippy::cast_precision_loss,
    clippy::many_single_char_names,
    clippy::manual_assert_eq,
    clippy::assert_is_empty,
    reason = "tests; exact comparisons of hand values and bits, the symbols of the papers, bit vectors too long to print"
)]

use crate::common;

use common::{Parts, design, model, nets, nodes, obj, pl, scl, synthetic, synthetic_at};
use sc_api::diag::Diagnostic;
use sc_kernel::{Env, Job, Rng, TaskKey};
use sc_place::codes::{
    BAD_SOLVER_KNOB, BAD_WEIGHTS, MAX_BACKTRACKS, MAX_ITERS, NO_DBU_PER_UM, NON_FINITE_STATE,
    START_SPREAD, WORK_BUDGET,
};
use sc_place::gp::density::Density;
use sc_place::gp::filler::{plan, scatter};
use sc_place::gp::init::{Init, box_muller, start};
use sc_place::gp::schedule::{gamma, lambda0, mu, scaled_change};
use sc_place::gp::{GpResult, GpState, global};
use sc_place::knobs::GlobalKnobs;
use sc_place::{NetWeigher, PlaceModel, hpwl_f64, incident_weight};

fn env() -> Env {
    Env {
        step: "gp".into(),
        seed: 7,
        ..Env::default()
    }
}

/// Runs global placement and returns the result with the diagnostics and metrics.
fn run(
    m: &PlaceModel,
    init: Init,
    k: &GlobalKnobs,
    w: Option<&mut dyn NetWeigher>,
) -> (
    Result<GpResult, Diagnostic>,
    Vec<Diagnostic>,
    Vec<sc_api::event::Metric>,
    Env,
) {
    let mut e = env();
    let r = global(m, init, k, w, &mut e);
    let (d, met) = e.events.take_sorted();
    (r, d.into_iter().map(|(_, _, d)| d).collect(), met, e)
}

fn synth(n: usize) -> PlaceModel {
    model(&design(&synthetic(n, 11))).0
}

#[test]
fn lambda0_hand_value() {
    // ePlace15 Eq. 35: (1 + 2 + 0 + 3) / (0.5 + 0.5 + 1 + 1) = 2.
    let wire = [[1.0, -2.0], [0.0, 3.0]];
    let dens = [[0.5, -0.5], [-1.0, 1.0]];
    assert_eq!(lambda0(&wire, &dens), 2.0);
    // No density force or no wire force: 1.
    assert_eq!(lambda0(&wire, &[[0.0, 0.0], [0.0, 0.0]]), 1.0);
    assert_eq!(lambda0(&[[0.0, 0.0]], &[[1.0, 0.0]]), 1.0);
}

#[test]
fn mu_schedule_hand_values() {
    let k = GlobalKnobs::default();
    // p < 0: mu_max max(0.9999^k, 0.98).
    assert_eq!(mu(-0.5, 0, &k), 1.05);
    let at100 = 1.05 * 0.9999_f64.powi(100);
    assert!(
        (mu(-0.5, 100, &k) - at100).abs() < 1e-15,
        "{}",
        mu(-0.5, 100, &k)
    );
    // 0.9999^500 = 0.951 is below the floor 0.98.
    assert!((mu(-1e-9, 500, &k) - 1.05 * 0.98).abs() < 1e-15);
    // 0 <= p: max(mu_min, mu_max^(1 - p)).
    assert_eq!(mu(0.0, 7, &k), 1.05);
    assert!((mu(0.5, 7, &k) - 1.05_f64.sqrt()).abs() < 1e-15);
    // p > 1: 1.05^-2 = 0.907 is below mu_min.
    assert_eq!(mu(3.0, 7, &k), 0.95);
    assert!((mu(1.5, 7, &k) - 1.05_f64.powf(-0.5)).abs() < 1e-15);
    // p = Delta HPWL / (3.5e5 um times the DBU per micron): at 1 DBU per micron (the ISPD 2005
    // Bookshelf load) the reference is 3.5e5 DBU, at 1000 (sky130) 3.5e8 DBU.
    assert_eq!(scaled_change(7.0e5, 1, &k), 2.0);
    assert_eq!(scaled_change(-3.5e5, 1, &k), -1.0);
    assert_eq!(scaled_change(7.0e8, 1000, &k), 2.0);
    assert_eq!(scaled_change(3.5e5, 1000, &k), 0.001);
}

#[test]
fn gamma_at_tau_1_and_0_1() {
    // ePlace15 p. A:23: gamma(1) = 80 w_b, gamma(0.1) = 0.8 w_b.
    for wb in [1.0, 3.5, 100.0] {
        assert!((gamma(1.0, wb) / (80.0 * wb) - 1.0).abs() < 1e-14);
        assert!((gamma(0.1, wb) / (0.8 * wb) - 1.0).abs() < 1e-14);
    }
    // Exponential in tau: gamma(0.55) is the geometric mean.
    assert!((gamma(0.55, 2.0) / (8.0 * 2.0) - 1.0).abs() < 1e-14);
}

#[test]
fn init_center_noise_bits() {
    let m = synth(2000);
    let k = GlobalKnobs::default();
    let mut st = GpState::new(&m, 0);
    start(&m, Init::Center, &k, &mut st, &mut env().rng(TaskKey(1)));
    // The first object by hand: BM58 Eq. 1 on the first two uniforms of the stream.
    let mut r = Rng::new(7, "gp", TaskKey(1));
    let u1 = 1.0 - r.next_f64();
    let u2 = r.next_f64();
    let rad = libm::sqrt(-2.0 * libm::log(u1));
    let t = 2.0 * std::f64::consts::PI * u2;
    let (rw, rh) = (m.region.width() as f64, m.region.height() as f64);
    let i = obj(&m, "c0");
    let (w, h) = m.objs.size(i, m.objs.orient[i]);
    let want_x = rw / 2.0 + rad * libm::cos(t) * 0.001 * rw - f64::from(w) / 2.0;
    let want_y = rh / 2.0 + rad * libm::sin(t) * 0.001 * rh - f64::from(h) / 2.0;
    assert_eq!(st.x[i].to_bits(), want_x.to_bits());
    assert_eq!(st.y[i].to_bits(), want_y.to_bits());
    // The centres spread like the noise: mean at the centre, deviation 0.1% of the side.
    let n = st.movable.len() as f64;
    let cx: Vec<f64> = st
        .movable
        .iter()
        .map(|&i| st.x[i] + f64::from(m.objs.w[i]) / 2.0)
        .collect();
    let mean = cx.iter().sum::<f64>() / n;
    let sd = (cx.iter().map(|x| (x - mean) * (x - mean)).sum::<f64>() / n).sqrt();
    assert!((mean - rw / 2.0).abs() < 0.0001 * rw, "{mean}");
    assert!((sd / (0.001 * rw) - 1.0).abs() < 0.1, "{sd}");
    // The deviates are standard normal: the variance of 20000 of them is near 1.
    let mut r = Rng::new(1, "t", TaskKey(1));
    let z: Vec<f64> = (0..10_000)
        .flat_map(|_| {
            let (a, b) = box_muller(&mut r);
            [a, b]
        })
        .collect();
    let var = z.iter().map(|v| v * v).sum::<f64>() / z.len() as f64;
    assert!((var - 1.0).abs() < 0.03, "{var}");
}

#[test]
fn small_design_converges_below_overflow_stop() {
    let m = synth(2000);
    let k = GlobalKnobs::default();
    let (r, diags, met, _) = run(&m, Init::Center, &k, None);
    let r = r.unwrap();
    assert!(diags.is_empty(), "{diags:?}");
    assert!(r.tau <= 0.1, "{}", r.tau);
    assert!(r.iters > 10 && r.iters < k.max_iters, "{}", r.iters);
    assert_eq!(r.backtracks.len(), r.iters);
    // Every object is inside the region.
    for &i in &GpState::new(&m, 0).movable {
        let (w, h) = (f64::from(m.objs.w[i]), f64::from(m.objs.h[i]));
        assert!(r.x[i] >= f64::from(m.region.lo.x) && r.x[i] + w <= f64::from(m.region.hi.x));
        assert!(r.y[i] >= f64::from(m.region.lo.y) && r.y[i] + h <= f64::from(m.region.hi.y));
    }
    // The last metric is the result.
    let last = |name: &str| met.iter().rev().find(|x| x.name == name).unwrap().clone();
    assert_eq!(last("place.global.overflow").value, r.tau);
    assert_eq!(
        last("place.global.overflow").iter,
        Some(u32::try_from(r.iters).unwrap())
    );
    let hpwl = hpwl_f64(&m, &r.x, &r.y, &m.objs.orient);
    assert_eq!(last("place.global.hpwl").value, hpwl);
}

#[test]
fn loose_design_converges_below_target_one() {
    // 2000 cells in a core about 35 percent full. On the density grid alone the cells, wider
    // than a bin, keep bins at density 1 above any rho_t below 1, the overflow stalls above
    // 0.1 and the penalty factor grows until the run reaches max_iters. The overflow of the
    // blocks of ten rows reaches the stop at rho_t 0.5 and 0.7 in a few hundred iterations.
    let m = model(&design(&synthetic_at(2000, 11, 35))).0;
    for target in [0.5, 0.7] {
        let k = GlobalKnobs {
            target_density: target,
            max_iters: 1000,
            ..GlobalKnobs::default()
        };
        let (r, diags, _, _) = run(&m, Init::Center, &k, None);
        let r = r.unwrap();
        assert!(diags.is_empty(), "{target}: {diags:?}");
        assert!(r.tau <= 0.1, "{target}: {}", r.tau);
        assert!(r.iters < 600, "{target}: {}", r.iters);
    }
}

#[test]
fn lambda0_scale_scales_the_first_penalty_factor() {
    let m = synth(600);
    let lam = |scale: f64| {
        let k = GlobalKnobs {
            lambda0_scale: scale,
            max_iters: 1,
            ..GlobalKnobs::default()
        };
        let (_, _, met, _) = run(&m, Init::Center, &k, None);
        met.iter()
            .find(|x| x.name == "place.global.lambda")
            .unwrap()
            .value
    };
    // One iteration: lambda_1 = lambda_0 mu, with the same mu in both runs.
    let ratio = lam(1.0) / lam(0.01);
    assert!((ratio - 100.0).abs() < 1.0, "{ratio}");
}

#[test]
fn gamma_scale_changes_the_run() {
    let m = synth(600);
    let iters = |scale: f64| {
        let k = GlobalKnobs {
            gamma_scale: scale,
            ..GlobalKnobs::default()
        };
        run(&m, Init::Center, &k, None).0.unwrap().x
    };
    assert_ne!(iters(8.0), iters(4.0));
}

#[test]
fn metrics_have_every_iteration() {
    let m = synth(300);
    let (r, _, met, _) = run(&m, Init::Center, &GlobalKnobs::default(), None);
    let r = r.unwrap();
    for name in [
        "place.global.hpwl",
        "place.global.overflow",
        "place.global.lambda",
        "place.global.backtracks",
    ] {
        let iters: Vec<u32> = met
            .iter()
            .filter(|x| x.name == name)
            .map(|x| x.iter.unwrap())
            .collect();
        let want: Vec<u32> = (1..=u32::try_from(r.iters).unwrap()).collect();
        assert_eq!(iters, want, "{name}");
    }
    let bt: Vec<f64> = met
        .iter()
        .filter(|x| x.name == "place.global.backtracks")
        .map(|x| x.value)
        .collect();
    let want: Vec<f64> = r.backtracks.iter().map(|&b| f64::from(b)).collect();
    assert_eq!(bt, want);
    // The penalty factor grows overall (ePlace15 Fig. 9).
    let lambda: Vec<f64> = met
        .iter()
        .filter(|x| x.name == "place.global.lambda")
        .map(|x| x.value)
        .collect();
    assert!(lambda.last().unwrap() > lambda.first().unwrap());
}

#[test]
fn backtracking_stops() {
    let m = synth(2000);
    let k = GlobalKnobs::default();
    let (r, diags, _, _) = run(&m, Init::Center, &k, None);
    let r = r.unwrap();
    assert!(
        !diags.iter().any(|d| d.code() == MAX_BACKTRACKS),
        "{diags:?}"
    );
    // Some iterations backtrack, none beyond the limit.
    let most = *r.backtracks.iter().max().unwrap();
    assert!(most >= 1, "{:?}", r.backtracks);
    assert!(most as usize <= k.max_backtracks);
}

#[test]
fn max_backtracks_is_plc0402() {
    // With no backtrack allowed, every iteration that would backtrack hits the limit.
    let m = synth(2000);
    let k = GlobalKnobs {
        max_backtracks: 0,
        ..GlobalKnobs::default()
    };
    let (r, diags, _, _) = run(&m, Init::Center, &k, None);
    let r = r.unwrap();
    assert!(r.backtracks.iter().all(|&b| b == 0));
    let w: Vec<&Diagnostic> = diags
        .iter()
        .filter(|d| d.code() == MAX_BACKTRACKS)
        .collect();
    assert_eq!(w.len(), 1, "{diags:?}");
    assert!(
        w[0].message
            .starts_with("steplength backtracking reached its limit of 0 in "),
        "{}",
        w[0].message
    );
    assert!(
        w[0].message
            .contains(&format!(" of {} iterations, first at iteration ", r.iters)),
        "{}",
        w[0].message
    );
}

#[test]
fn stacked_start_is_finite() {
    // Every cell at the origin and no noise: the start is one stack.
    let m = synth(500);
    let k = GlobalKnobs {
        max_iters: 50,
        ..GlobalKnobs::default()
    };
    for init in [Init::Current, Init::Center] {
        let k = GlobalKnobs {
            init_noise: 0.0,
            ..k
        };
        let (r, _, met, _) = run(&m, init, &k, None);
        let r = r.unwrap();
        assert!(r.x.iter().chain(&r.y).all(|v| v.is_finite()));
        assert!(met.iter().all(|x| x.value.is_finite()));
        assert_eq!(r.iters, 50);
    }
}

#[test]
fn init_current_starts_from_committed() {
    // After zero iterations the result is the committed placement; the overflow is above the
    // target, so PLC0401 says so.
    let m = synth(300);
    let k = GlobalKnobs {
        max_iters: 0,
        ..GlobalKnobs::default()
    };
    let (r, diags, met, _) = run(&m, Init::Current, &k, None);
    let r = r.unwrap();
    for i in 0..m.objs.len() {
        assert_eq!(r.x[i], f64::from(m.objs.at[i].x));
        assert_eq!(r.y[i], f64::from(m.objs.at[i].y));
    }
    assert_eq!(r.iters, 0);
    assert!(met.is_empty());
    assert_eq!(diags.len(), 1);
    assert_eq!(diags[0].code(), MAX_ITERS);
    assert!(
        diags[0]
            .message
            .starts_with("global placement stopped after 0 iterations (max_iters) at overflow "),
        "{}",
        diags[0].message
    );
    assert!(diags[0].message.ends_with("above overflow_stop 0.1"));
    // Moved committed cells start where they are: one step from them stays near them.
    let k1 = GlobalKnobs {
        max_iters: 1,
        ..GlobalKnobs::default()
    };
    let (r1, _, _, _) = run(&m, Init::Current, &k1, None);
    let (rc, _, _, _) = run(&m, Init::Center, &k1, None);
    let near = |r: &GpResult| r.x.iter().take(300).map(|x| x.abs()).sum::<f64>();
    assert!(near(&r1.unwrap()) < near(&rc.unwrap()));
}

#[test]
fn a_start_at_the_stop_moves_nothing_and_says_so() {
    // Every start is at most at an overflow of 1.
    let m = synth(300);
    let k = GlobalKnobs {
        overflow_stop: 1.0,
        ..GlobalKnobs::default()
    };
    let (r, diags, _, _) = run(&m, Init::Current, &k, None);
    assert_eq!(r.unwrap().iters, 0);
    let [d] = &diags[..] else { panic!("{diags:?}") };
    assert_eq!(d.code(), START_SPREAD);
    assert!(
        d.message
            .ends_with("at most overflow_stop 1, so no cell moved"),
        "{}",
        d.message
    );
    // The centre is no placement that a flow goes on from.
    let (r, diags, _, _) = run(&m, Init::Center, &k, None);
    assert_eq!(r.unwrap().iters, 0);
    assert!(diags.is_empty(), "{diags:?}");
}

/// The peak density of a run that stops at once (`max_iters` 0) is the largest bin of a density
/// model built by hand over the same start: the fixed, movable and filler charge of every bin.
/// Four cells of 2 by 2 tile a core of one row of 8 sites, so the cells cover the core.
#[test]
fn the_peak_density_is_the_largest_bin_of_the_start() {
    let parts = Parts {
        nodes: nodes(&[
            ("a", 2, 2, false),
            ("b", 2, 2, false),
            ("c", 2, 2, false),
            ("d", 2, 2, false),
        ]),
        nets: nets(&[&[("a", 0.0, 0.0), ("d", 0.0, 0.0)]]),
        pl: pl(&[
            ("a", 0, 0, false),
            ("b", 2, 0, false),
            ("c", 4, 0, false),
            ("d", 6, 0, false),
        ]),
        scl: scl(&[(0, 2, 1, 0, 8)]),
    };
    let m = model(&design(&parts)).0;
    let k = GlobalKnobs {
        max_iters: 0,
        target_density: 1.0,
        init_noise: 0.0,
        ..GlobalKnobs::default()
    };
    let (r, _, _, e) = run(&m, Init::Current, &k, None);
    let got = r.unwrap().peak_density;
    // The same model by hand: the start of `setup` and one charge.
    let p = plan(&m, &k).unwrap();
    let mut st = GpState::new(&m, p.count);
    scatter(&p, &m.region, &mut st, &mut e.rng(TaskKey(0)));
    start(&m, Init::Current, &k, &mut st, &mut e.rng(TaskKey(1)));
    let mut d = Density::new(&m, &p, &k).unwrap();
    d.charge(&m, &st).unwrap();
    let bins = d.density();
    let want = bins.iter().copied().fold(0.0, f64::max);
    assert_eq!(got, want);
    // Hand check of the value: a bin is full when cells cover it, never above 1 here, and the
    // cells cover the core, so the largest bin is the density of a covered bin.
    assert!(got > 0.5 && got <= 1.0 + 1e-9, "{got}");
    // A bin with less charge exists or all are equal: the peak is not below the mean.
    let mean = bins.iter().sum::<f64>() / bins.len() as f64;
    assert!(got >= mean);
}

/// The peak is the largest bin, not the mean: with the cells stacked in one corner it is above
/// the density of the tiled core, and the run of a spread start is above 0 and finite.
#[test]
fn the_peak_density_is_the_largest_bin() {
    let m = synth(300);
    let k = GlobalKnobs {
        max_iters: 0,
        ..GlobalKnobs::default()
    };
    let (r, _, _, _) = run(&m, Init::Current, &k, None);
    let stacked = r.unwrap().peak_density;
    assert!(stacked.is_finite() && stacked > 1.0, "{stacked}");
    let k = GlobalKnobs {
        max_iters: 3000,
        ..GlobalKnobs::default()
    };
    let (r, _, _, _) = run(&m, Init::Center, &k, None);
    let r = r.unwrap();
    assert!(
        r.peak_density > 0.0 && r.peak_density < stacked,
        "{}",
        r.peak_density
    );
}

#[test]
fn max_iters_is_plc0401() {
    let m = synth(2000);
    let k = GlobalKnobs {
        max_iters: 20,
        ..GlobalKnobs::default()
    };
    let (r, diags, _, _) = run(&m, Init::Center, &k, None);
    let r = r.unwrap();
    assert_eq!(r.iters, 20);
    assert_eq!(diags.len(), 1, "{diags:?}");
    assert_eq!(diags[0].code(), MAX_ITERS);
    assert!(
        diags[0].message.starts_with(&format!(
            "global placement stopped after 20 iterations (max_iters) at overflow {}",
            r.tau
        )),
        "{}",
        diags[0].message
    );
}

#[test]
fn no_movable_object_runs_no_iteration() {
    let parts = Parts {
        nodes: nodes(&[("t", 2, 4, true)]),
        nets: nets(&[]),
        pl: pl(&[("t", 4, 0, true)]),
        scl: scl(&[(0, 4, 1, 0, 32)]),
    };
    let m = model(&design(&parts)).0;
    let (r, diags, met, e) = run(&m, Init::Center, &GlobalKnobs::default(), None);
    let r = r.unwrap();
    assert_eq!(
        (r.iters, r.x.clone(), r.y.clone()),
        (0, vec![4.0], vec![0.0])
    );
    assert!(diags.is_empty() && met.is_empty());
    assert_eq!(e.job.progress().done, 0);
}

/// A weigher that returns fixed weights and counts its calls; it cancels the job on call
/// `cancel_at`.
struct Fixed {
    w: Vec<f64>,
    calls: usize,
    cancel_at: usize,
}

impl NetWeigher for Fixed {
    fn weights(
        &mut self,
        _iter: usize,
        x: &[f64],
        y: &[f64],
        m: &PlaceModel,
        job: &Job,
    ) -> Result<Vec<f64>, Diagnostic> {
        assert!(x.len() >= m.objs.len() && y.len() >= m.objs.len());
        self.calls += 1;
        if self.calls == self.cancel_at {
            job.cancel();
        }
        Ok(self.w.clone())
    }
}

#[test]
fn weigher_of_ones_equals_none() {
    let m = synth(1000);
    let k = GlobalKnobs::default();
    let (a, _, _, _) = run(&m, Init::Center, &k, None);
    let mut ones = Fixed {
        w: vec![1.0; m.net_count()],
        calls: 0,
        cancel_at: 0,
    };
    let (b, _, _, _) = run(&m, Init::Center, &k, Some(&mut ones));
    let (a, b) = (a.unwrap(), b.unwrap());
    let bits = |r: &GpResult| {
        r.x.iter()
            .chain(&r.y)
            .map(|v| v.to_bits())
            .collect::<Vec<u64>>()
    };
    assert!(bits(&a) == bits(&b));
    assert_eq!(a.iters, b.iters);
    // Once before the first gradient and once per iteration.
    assert_eq!(ones.calls, a.iters + 1);
    // Weights change the result.
    let mut heavy = Fixed {
        w: (0..m.net_count())
            .map(|n| if n % 2 == 0 { 4.0 } else { 1.0 })
            .collect(),
        calls: 0,
        cancel_at: 0,
    };
    let (c, _, _, _) = run(&m, Init::Center, &k, Some(&mut heavy));
    assert!(bits(&a) != bits(&c.unwrap()));
}

/// A weigher that is due every `n` iterations from `from` on, and records the iterations of
/// its calls and the iteration and overflow of every `due` question.
struct Every {
    n: usize,
    from: usize,
    seen: Vec<usize>,
    asked: Vec<(usize, f64)>,
    heavy: Vec<f64>,
}

impl NetWeigher for Every {
    fn due(&mut self, iter: usize, overflow: f64) -> bool {
        self.asked.push((iter, overflow));
        iter >= self.from && (iter - self.from).is_multiple_of(self.n)
    }

    fn weights(
        &mut self,
        iter: usize,
        _x: &[f64],
        _y: &[f64],
        _m: &PlaceModel,
        _job: &Job,
    ) -> Result<Vec<f64>, Diagnostic> {
        self.seen.push(iter);
        Ok(self.heavy.clone())
    }
}

/// The preconditioner's wirelength term is the sum of the weights of the nets of an object
/// (DP4-22 Eq. 15, p. 942): each net once, however many pins the object has on it, and no net
/// of one pin.
#[test]
fn incident_weight_hand_values() {
    let parts = Parts {
        nodes: nodes(&[
            ("a", 2, 2, false),
            ("b", 2, 2, false),
            ("c", 2, 2, false),
            ("d", 2, 2, false),
        ]),
        nets: nets(&[
            &[("a", 0.0, 0.0), ("b", 0.0, 0.0), ("c", 0.0, 0.0)],
            &[("b", 0.0, 0.0), ("d", 0.0, 0.0)],
            &[("a", 0.0, 0.0)],
            &[("c", 0.0, 0.0), ("d", 0.0, 0.0)],
            &[("b", 0.0, 0.0), ("b", 1.0, 0.0), ("d", 0.0, 0.0)],
        ]),
        pl: pl(&[
            ("a", 0, 0, false),
            ("b", 10, 4, false),
            ("c", 3, 8, false),
            ("d", 7, 2, false),
        ]),
        scl: scl(&[(0, 2, 1, 0, 40)]),
    };
    let m = model(&design(&parts)).0;
    let at = |name: &str| obj(&m, name);
    let w = [1.0, 2.0, 3.0, 4.0, 5.0];
    let sum = incident_weight(&m, Some(&w));
    // a: net 0 (the one-pin net 2 is left out); b: nets 0, 1 and 4 once; c: nets 0 and 3;
    // d: nets 1, 3 and 4.
    assert_eq!(
        [at("a"), at("b"), at("c"), at("d")].map(|i| sum[i]),
        [1.0, 8.0, 5.0, 11.0]
    );
    // Without weights: the numbers of nets.
    let count = incident_weight(&m, None);
    assert_eq!(
        [at("a"), at("b"), at("c"), at("d")].map(|i| count[i]),
        [1.0, 3.0, 2.0, 3.0]
    );
}

#[test]
fn weigher_is_called_before_the_start_and_when_due() {
    let m = synth(1000);
    let k = GlobalKnobs::default();
    let mut f = Every {
        n: 7,
        from: 10,
        seen: Vec::new(),
        asked: Vec::new(),
        heavy: (0..m.net_count())
            .map(|n| if n % 3 == 0 { 3.0 } else { 1.0 })
            .collect(),
    };
    let (r, _, met, _) = run(&m, Init::Center, &k, Some(&mut f));
    let r = r.unwrap();
    assert!(r.iters > 40, "{}", r.iters);
    // The call before the first gradient, then iterations 10, 17, 24, ... up to the last.
    let mut want = vec![0];
    want.extend((10..=r.iters).step_by(7));
    assert_eq!(f.seen, want);
    // `due` is asked once per iteration, in order, with the overflow of the positions the
    // weights would be taken for: that of the start at iteration 1 (above the stop), then the
    // overflow the iteration before ended with (its metric).
    let iters: Vec<usize> = f.asked.iter().map(|a| a.0).collect();
    assert_eq!(iters, (1..=r.iters).collect::<Vec<_>>());
    assert!(f.asked[0].1 > k.overflow_stop, "{}", f.asked[0].1);
    for &(it, tau) in &f.asked[1..] {
        let before = met
            .iter()
            .find(|m| {
                m.name == "place.global.overflow" && m.iter == Some(u32::try_from(it - 1).unwrap())
            })
            .unwrap();
        assert_eq!(tau.to_bits(), before.value.to_bits(), "iteration {it}");
    }
    // The weights of the first call (iteration 0) are in force until iteration 10, so the
    // run differs from one that never weights.
    let (a, _, _, _) = run(&m, Init::Center, &k, None);
    assert!(a.unwrap().x != r.x);
}

#[test]
fn bad_weights_are_plc0405() {
    let m = synth(200);
    let k = GlobalKnobs::default();
    let n = m.net_count();
    for (w, want) in [
        (
            vec![1.0; n + 1],
            format!("{} net weights for {n} nets", n + 1),
        ),
        (
            (0..n).map(|i| if i == 3 { 0.5 } else { 1.0 }).collect(),
            "net 3 has the weight 0.5, not finite and at least 1".to_owned(),
        ),
        (
            (0..n)
                .map(|i| if i == 5 { f64::NAN } else { 1.0 })
                .collect(),
            "net 5 has the weight NaN, not finite and at least 1".to_owned(),
        ),
    ] {
        let mut f = Fixed {
            w,
            calls: 0,
            cancel_at: 0,
        };
        let (r, _, _, _) = run(&m, Init::Center, &k, Some(&mut f));
        let e = r.unwrap_err();
        assert_eq!(e.code(), BAD_WEIGHTS);
        assert_eq!(e.message, want);
    }
}

#[test]
fn cancel_after_tenth_charge() {
    let m = synth(1000);
    let k = GlobalKnobs::default();
    // One iteration is the pins, the objects and fillers, and the bins squared.
    let plan = sc_place::gp::filler::plan(&m, &k).unwrap();
    let bins = sc_place::gp::Density::new(&m, &plan, &k).unwrap().bins();
    let per = sc_place::gp::nesterov::work_per_iter(&m, m.objs.len() + plan.count, bins);
    // The weigher is called before the first gradient and before every charge: its call 11
    // comes before charge 10 and its call 12 after it.
    let mut f = Fixed {
        w: vec![1.0; m.net_count()],
        calls: 0,
        cancel_at: 12,
    };
    let (r, _, met, e) = run(&m, Init::Center, &k, Some(&mut f));
    let err = r.unwrap_err();
    assert_eq!(err.code().as_str(), "KRN0003");
    assert_eq!(e.job.progress().done, 10 * per);
    // Ten iterations ran.
    assert_eq!(
        met.iter().filter(|x| x.name == "place.global.hpwl").count(),
        10
    );
}

#[test]
fn budget_is_charged_per_iteration() {
    let m = synth(1000);
    let k = GlobalKnobs::default();
    let mut e = env();
    let r = global(&m, Init::Center, &k, None, &mut e).unwrap();
    let p = e.job.progress();
    assert_eq!(p.done % u64::try_from(r.iters).unwrap(), 0);
    let per = p.done / u64::try_from(r.iters).unwrap();
    assert_eq!(p.total, per * 3000);
    // A budget of three iterations stops in the fourth.
    let mut e = env();
    e.job = Job::new(Some(per * 3));
    let err = global(&m, Init::Center, &k, None, &mut e).unwrap_err();
    assert_eq!(err.code().as_str(), "KRN0002");
    assert_eq!(e.job.progress().done, per * 4);
}

#[test]
fn bad_solver_knob_is_plc0406() {
    let m = synth(200);
    let k = GlobalKnobs {
        backtrack_eps: 1.5,
        ..GlobalKnobs::default()
    };
    let (r, _, _, _) = run(&m, Init::Center, &k, None);
    let e = r.unwrap_err();
    assert_eq!(e.code(), BAD_SOLVER_KNOB);
    assert_eq!(e.message, "backtrack_eps 1.5 is not above 0 and at most 1");
}

#[test]
fn no_dbu_per_micron_is_plc0407() {
    // The reference HPWL change is in microns: without the DBU per micron of the model it has
    // no length in DBU, and the run stops before any iteration.
    let mut m = synth(200);
    m.dbu_per_um = 0;
    let (r, _, _, _) = run(&m, Init::Center, &GlobalKnobs::default(), None);
    let e = r.unwrap_err();
    assert_eq!(e.code(), NO_DBU_PER_UM);
    assert_eq!(
        e.message,
        "the design has no database units per micron (no library), so `hpwl_ref_um` has no length in DBU"
    );
}

#[test]
fn runaway_penalty_is_plc0403() {
    // A multiplier of 1e300 per iteration overflows the penalty factor or the gradient within
    // a few iterations.
    let m = synth(300);
    let k = GlobalKnobs {
        mu_max: 1e300,
        mu_min: 1.0,
        ..GlobalKnobs::default()
    };
    let (r, _, _, _) = run(&m, Init::Center, &k, None);
    let e = r.unwrap_err();
    assert_eq!(e.code(), NON_FINITE_STATE);
    assert!(e.message.contains(" is not finite ("), "{}", e.message);
    assert!(e.message.contains(") at iteration "), "{}", e.message);
}

/// The iterations and the work of a run without a budget, to size the budgets of the tests.
fn unbudgeted(m: &PlaceModel) -> (usize, u64) {
    let k = GlobalKnobs::default();
    let (r, diags, _, _) = run(m, Init::Center, &k, None);
    let r = r.unwrap();
    assert!(diags.is_empty(), "{diags:?}");
    assert!(r.iters > 10, "{}", r.iters);
    assert_eq!(r.work % u64::try_from(r.iters).unwrap(), 0);
    (r.iters, r.work)
}

#[test]
fn work_budget_stops_with_a_note_plc0408() {
    let m = synth(2000);
    let (iters, work) = unbudgeted(&m);
    let per = work / u64::try_from(iters).unwrap();
    let k = GlobalKnobs {
        work_budget: per * 5 + per / 2,
        ..GlobalKnobs::default()
    };
    let (r, diags, _, e) = run(&m, Init::Center, &k, None);
    let r = r.unwrap();
    assert_eq!(r.iters, 5);
    assert_eq!(r.work, per * 5);
    assert_eq!(e.job.progress().done, per * 5);
    assert!(r.tau > k.overflow_stop);
    assert_eq!(diags.len(), 1, "{diags:?}");
    assert_eq!(diags[0].code(), WORK_BUDGET);
    assert_eq!(
        diags[0].message,
        format!(
            "global placement stopped at the work budget of {} units after 5 iterations at overflow {}, above overflow_stop 0.1",
            k.work_budget, r.tau
        )
    );
}

#[test]
fn the_note_names_the_units_per_cell_when_the_budget_came_from_them() {
    let m = synth(2000);
    let (iters, work) = unbudgeted(&m);
    let per = work / u64::try_from(iters).unwrap();
    let k = GlobalKnobs {
        work_budget: per * 5 + per / 2,
        work_per_cell: 1234,
        ..GlobalKnobs::default()
    };
    let (r, diags, _, _) = run(&m, Init::Center, &k, None);
    let r = r.unwrap();
    assert_eq!(diags.len(), 1, "{diags:?}");
    assert_eq!(
        diags[0].message,
        format!(
            "global placement stopped at the work budget of {} units (1234 per cell) after 5 iterations at overflow {}, above overflow_stop 0.1",
            k.work_budget, r.tau
        )
    );
}

#[test]
fn overflow_stop_before_the_budget_has_no_note() {
    let m = synth(2000);
    let (iters, work) = unbudgeted(&m);
    let per = work / u64::try_from(iters).unwrap();
    let k = GlobalKnobs {
        work_budget: per * (u64::try_from(iters).unwrap() + 10),
        ..GlobalKnobs::default()
    };
    let (r, diags, _, _) = run(&m, Init::Center, &k, None);
    let r = r.unwrap();
    assert_eq!((r.iters, r.work), (iters, work));
    assert!(r.tau <= k.overflow_stop);
    assert!(diags.is_empty(), "{diags:?}");
    // A budget of exactly the iterations needed also reaches the stop.
    let k = GlobalKnobs {
        work_budget: work,
        ..GlobalKnobs::default()
    };
    let (r, diags, _, _) = run(&m, Init::Center, &k, None);
    assert_eq!(r.unwrap().iters, iters);
    assert!(diags.is_empty(), "{diags:?}");
}

#[test]
fn iteration_limit_below_the_budget_is_still_plc0401() {
    let m = synth(2000);
    let (_, work) = unbudgeted(&m);
    let k = GlobalKnobs {
        max_iters: 4,
        work_budget: work * 2,
        ..GlobalKnobs::default()
    };
    let (r, diags, _, _) = run(&m, Init::Center, &k, None);
    assert_eq!(r.unwrap().iters, 4);
    assert_eq!(diags.len(), 1, "{diags:?}");
    assert_eq!(diags[0].code(), MAX_ITERS);
}

#[test]
fn work_budget_run_is_identical_at_any_thread_count() {
    let m = synth(3000);
    let (iters, work) = unbudgeted(&m);
    let per = work / u64::try_from(iters).unwrap();
    let k = GlobalKnobs {
        work_budget: per * 7,
        ..GlobalKnobs::default()
    };
    let bits = |threads: usize| {
        sc_kernel::run_at(threads, || {
            let (r, diags, met, _) = run(&m, Init::Center, &k, None);
            let r = r.unwrap();
            let mut out: Vec<u64> = r.x.iter().chain(&r.y).map(|v| v.to_bits()).collect();
            out.push(r.tau.to_bits());
            out.push(r.work);
            out.extend(met.iter().map(|x| x.value.to_bits()));
            (
                out,
                r.iters,
                diags.iter().map(|d| d.message.clone()).collect::<Vec<_>>(),
            )
        })
        .unwrap()
    };
    let one = bits(1);
    assert_eq!(one.1, 7);
    assert_eq!(one.2.len(), 1);
    assert!(one == bits(8), "8 threads");
    assert!(one == bits(16), "16 threads");
}

/// A target density of 0 in the knobs is the default rule: 0.60 where the cells fit, the uniform
/// density plus 0.01 where they would not, and the note `PLC0418` says what was taken.
#[test]
fn an_unset_target_density_follows_the_default_rule() {
    use sc_place::gp::filler::default_density;
    let loose = model(&design(&synthetic_at(2000, 11, 35))).0;
    let (d, u) = default_density(&loose);
    assert_eq!(d, 0.6);
    assert!((u - 0.35).abs() < 0.02, "{u}");
    let dense = model(&design(&synthetic_at(2000, 11, 80))).0;
    let (d, u) = default_density(&dense);
    assert!(u > 0.7, "{u}");
    assert_eq!(d, (u + 0.01).min(1.0));
    // The run with the rule is the run at the density it names, plus the note.
    let auto = GlobalKnobs {
        density_auto: true,
        max_iters: 400,
        ..GlobalKnobs::default()
    };
    let fixed = GlobalKnobs {
        target_density: 0.6,
        max_iters: 400,
        ..GlobalKnobs::default()
    };
    let (ra, da, _, _) = run(&loose, Init::Center, &auto, None);
    let (rf, df, _, _) = run(&loose, Init::Center, &fixed, None);
    let (ra, rf) = (ra.unwrap(), rf.unwrap());
    assert_eq!(ra.x, rf.x);
    assert_eq!(ra.iters, rf.iters);
    assert!(df.is_empty(), "{df:?}");
    assert_eq!(da.len(), 1, "{da:?}");
    assert_eq!(da[0].code().as_str(), "PLC0418");
    assert!(da[0].message.contains("0.6000 taken"), "{}", da[0].message);
}
