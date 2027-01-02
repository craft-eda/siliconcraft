//! Mixed-size placement: mGP, macro legalisation (mLG), filler-only placement and cGP.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::float_cmp,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::manual_assert_eq,
    clippy::many_single_char_names,
    clippy::assert_is_empty,
    reason = "tests; exact comparisons of hand values and bits, bit vectors too long to print, \
              coordinates"
)]

use crate::common;

use common::{Parts, design, model, nets, nodes, obj, pl, scl, synthetic_mixed};
use craft_api::diag::Diagnostic;
use craft_core::geom::Point;
use craft_kernel::{Env, Job, run_at};
use sc_place::codes::{BAD_MIXED_KNOB, CGP_MAX_ITERS, MACRO_OFF_ROWS, MACROS_OVERLAP};
use sc_place::gp::schedule::{buffered_mu, mu};
use sc_place::gp::{GpResult, Init, global};
use sc_place::knobs::{GlobalKnobs, MlgKnobs};
use sc_place::mixed::mlg::{MLG_CHARGE_BATCH, legalize_macros, radius, temperature};
use sc_place::mixed::{buffer_iters, prototype};
use sc_place::{PlaceModel, Scope, check, legalize};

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
    k: &GlobalKnobs,
) -> (
    Result<GpResult, Diagnostic>,
    Vec<Diagnostic>,
    Vec<craft_api::event::Metric>,
) {
    let mut e = env();
    let r = global(m, Init::Center, k, None, &mut e);
    let (d, met) = e.events.take_sorted();
    (r, d.into_iter().map(|(_, _, d)| d).collect(), met)
}

/// The values of metric `name`, in iteration order.
fn series(met: &[craft_api::event::Metric], name: &str) -> Vec<f64> {
    met.iter()
        .filter(|m| m.name == name)
        .map(|m| m.value)
        .collect()
}

fn mixed_500() -> PlaceModel {
    model(&design(&synthetic_mixed(500, 10, 3))).0
}

/// Rows of height 4 with `sites` sites, `count` of them from y 0.
fn rows(count: i32, sites: u32) -> String {
    scl(&(0..count)
        .map(|r| (r * 4, 4, 1, 0, sites))
        .collect::<Vec<_>>())
}

/// The macros (movable objects taller than a row) of `m`.
fn macros(m: &PlaceModel) -> Vec<usize> {
    (0..m.objs.len())
        .filter(|&i| m.objs.movable[i] && m.objs.multi_row[i])
        .collect()
}

/// Asserts that the macros of `m` at `x`, `y` sit on whole rows and sites of rows of height 4
/// inside `[0, w) x [0, h)` and do not overlap.
fn assert_macros_legal(m: &PlaceModel, x: &[f64], y: &[f64], w: f64, h: f64) {
    let ms = macros(m);
    for &i in &ms {
        let (mw, mh) = (f64::from(m.objs.w[i]), f64::from(m.objs.h[i]));
        assert_eq!(x[i].fract(), 0.0, "{}", m.objs.name[i]);
        assert_eq!(y[i] % 4.0, 0.0, "{}", m.objs.name[i]);
        assert!(
            x[i] >= 0.0 && x[i] + mw <= w,
            "{} x {}",
            m.objs.name[i],
            x[i]
        );
        assert!(
            y[i] >= 0.0 && y[i] + mh <= h,
            "{} y {}",
            m.objs.name[i],
            y[i]
        );
    }
    for (a, &i) in ms.iter().enumerate() {
        for &j in &ms[a + 1..] {
            let ox =
                (x[i] + f64::from(m.objs.w[i])).min(x[j] + f64::from(m.objs.w[j])) - x[i].max(x[j]);
            let oy =
                (y[i] + f64::from(m.objs.h[i])).min(y[j] + f64::from(m.objs.h[j])) - y[i].max(y[j]);
            assert!(
                ox <= 0.0 || oy <= 0.0,
                "{} and {} overlap",
                m.objs.name[i],
                m.objs.name[j]
            );
        }
    }
}

#[test]
fn mlg_removes_overlap_of_two_macros() {
    // Two 8 by 8 macros on one spot of a 32 by 32 core, one cell between them.
    let parts = Parts {
        nodes: nodes(&[("a", 2, 4, false), ("m0", 8, 8, false), ("m1", 8, 8, false)]),
        nets: nets(&[
            &[("a", 0.0, 0.0), ("m0", 0.0, 0.0)],
            &[("a", 0.0, 0.0), ("m1", 0.0, 0.0)],
        ]),
        pl: pl(&[
            ("a", 0, 0, false),
            ("m0", 12, 12, false),
            ("m1", 12, 12, false),
        ]),
        scl: rows(8, 32),
    };
    let m = model(&design(&parts)).0;
    let (x, y): (Vec<f64>, Vec<f64>) = m
        .objs
        .at
        .iter()
        .map(|p| (f64::from(p.x), f64::from(p.y)))
        .unzip();
    let mut e = env();
    let r = legalize_macros(&m, &x, &y, 4, &MlgKnobs::default(), &mut e).unwrap();
    assert_macros_legal(&m, &r.x, &r.y, 32.0, 32.0);
    let st = &r.stats;
    assert_eq!(st.macros, 2);
    // The full overlap of the snapped start: 8 by 8.
    assert_eq!(st.overlap_start, 64.0);
    assert!(st.iters >= 1 && st.moves >= 1 && st.accepted >= 1, "{st:?}");
    // The cell does not move.
    let a = obj(&m, "a");
    assert_eq!((r.x[a], r.y[a]), (0.0, 0.0));
    let (_, met) = e.events.take_sorted();
    let ov = series(&met, "place.mlg.overlap");
    assert_eq!(ov.len(), st.iters);
    assert_eq!(*ov.last().unwrap(), 0.0);
    // Work: whole batches of moves.
    assert_eq!(
        e.job.progress().done,
        st.moves.div_ceil(MLG_CHARGE_BATCH) * MLG_CHARGE_BATCH
    );
}

#[test]
fn mlg_moves_a_macro_off_a_fixed_block_and_a_row_gap() {
    // An 8 by 8 macro on a fixed 8 by 8 block in a 32 by 32 core whose row at y 16 is missing.
    let parts = Parts {
        nodes: nodes(&[("m0", 8, 8, false), ("blk", 8, 8, true), ("t", 2, 2, true)]),
        nets: nets(&[&[("t", 0.0, 0.0), ("m0", 0.0, 0.0)]]),
        pl: pl(&[
            ("m0", 12, 12, false),
            ("blk", 12, 8, true),
            ("t", 0, 30, true),
        ]),
        scl: scl(&(0..8)
            .filter(|&r| r != 4)
            .map(|r| (r * 4, 4, 1, 0, 32))
            .collect::<Vec<_>>()),
    };
    let m = model(&design(&parts)).0;
    let (x, y): (Vec<f64>, Vec<f64>) = m
        .objs
        .at
        .iter()
        .map(|p| (f64::from(p.x), f64::from(p.y)))
        .unzip();
    let r = legalize_macros(&m, &x, &y, 4, &MlgKnobs::default(), &mut env()).unwrap();
    // The start covers 8 by 4 of the block (y 12 to 16) and 8 by 4 of the gap (y 16 to 20).
    assert_eq!(r.stats.overlap_start, 64.0);
    let pos: Vec<Point> =
        r.x.iter()
            .zip(&r.y)
            .map(|(&x, &y)| Point {
                x: x as i32,
                y: y as i32,
            })
            .collect();
    // The macro is legal for the checker.
    let report = check(&m, &pos, &m.objs.orient);
    assert!(report.is_legal(), "{report:?}");
}

#[test]
fn mlg_moves_only_overlapping_macros() {
    // Nine legal 8 by 8 macros on a grid of a 96 by 96 core, and two on one spot in a corner.
    // Only macros with overlap are picked, so the nine stay unless a move lands on them.
    let names: Vec<String> = (0..11).map(|i| format!("m{i}")).collect();
    let spec: Vec<(&str, i32, i32, bool)> =
        names.iter().map(|n| (n.as_str(), 8, 8, false)).collect();
    let mut at: Vec<(&str, i32, i32, bool)> = (0_i32..9)
        .map(|i| {
            (
                names[usize::try_from(i).unwrap()].as_str(),
                24 + 24 * (i % 3),
                24 + 24 * (i / 3),
                false,
            )
        })
        .collect();
    at.push((names[9].as_str(), 0, 0, false));
    at.push((names[10].as_str(), 0, 0, false));
    let net_pins: Vec<[(&str, f64, f64); 2]> = (0..10)
        .map(|i| {
            [
                (names[i].as_str(), 0.0, 0.0),
                (names[i + 1].as_str(), 0.0, 0.0),
            ]
        })
        .collect();
    let refs: Vec<&[(&str, f64, f64)]> = net_pins.iter().map(|n| &n[..]).collect();
    let parts = Parts {
        nodes: nodes(&spec),
        nets: nets(&refs),
        pl: pl(&at),
        scl: rows(24, 96),
    };
    let m = model(&design(&parts)).0;
    let (x, y): (Vec<f64>, Vec<f64>) = m
        .objs
        .at
        .iter()
        .map(|p| (f64::from(p.x), f64::from(p.y)))
        .unzip();
    let r = legalize_macros(&m, &x, &y, 4, &MlgKnobs::default(), &mut env()).unwrap();
    assert_macros_legal(&m, &r.x, &r.y, 96.0, 96.0);
    for name in &names[..9] {
        let i = obj(&m, name);
        assert_eq!((r.x[i], r.y[i]), (x[i], y[i]), "{name}");
    }
}

#[test]
fn mlg_wirelength_term_picks_the_closer_spot() {
    // A 128 by 8 core (two rows) with a fixed block over x 8 to 104: an 8 by 8 macro is legal
    // only at x 0 (24 away from its start at 24) or at x 104 to 120 (80 away). Ten nets
    // tie it to a terminal at the right edge. On the block every move keeps O_m, so with a low
    // temperature only the wirelength term of Eq. 30 decides, and it leads right, to the
    // spot closer to the terminal; without it the walk reaches the nearer spot on the left.
    let nets_list: Vec<[(&str, f64, f64); 2]> = (0..10)
        .map(|_| [("m0", 0.0, 0.0), ("t", 0.0, 0.0)])
        .collect();
    let refs: Vec<&[(&str, f64, f64)]> = nets_list.iter().map(|n| &n[..]).collect();
    let parts = Parts {
        nodes: nodes(&[("m0", 8, 8, false), ("blk", 96, 8, true), ("t", 2, 2, true)]),
        nets: nets(&refs),
        pl: pl(&[
            ("m0", 24, 0, false),
            ("blk", 8, 0, true),
            ("t", 126, 6, true),
        ]),
        scl: rows(2, 128),
    };
    let m = model(&design(&parts)).0;
    let (x, y): (Vec<f64>, Vec<f64>) = m
        .objs
        .at
        .iter()
        .map(|p| (f64::from(p.x), f64::from(p.y)))
        .unzip();
    let k = MlgKnobs {
        dfmax_start: 1e-4,
        dfmax_end: 1e-6,
        ..MlgKnobs::default()
    };
    let r = legalize_macros(&m, &x, &y, 4, &k, &mut env()).unwrap();
    let m0 = obj(&m, "m0");
    assert!(r.x[m0] >= 104.0, "{}", r.x[m0]);
    assert!(r.stats.hpwl_end < r.stats.hpwl_start, "{:?}", r.stats);
}

#[test]
fn mlg_cannot_resolve_is_plc0502() {
    // Two 8 by 8 macros in a 12 by 8 core cannot both fit.
    let parts = Parts {
        nodes: nodes(&[("m0", 8, 8, false), ("m1", 8, 8, false)]),
        nets: nets(&[&[("m0", 0.0, 0.0), ("m1", 0.0, 0.0)]]),
        pl: pl(&[("m0", 0, 0, false), ("m1", 2, 0, false)]),
        scl: rows(2, 12),
    };
    let m = model(&design(&parts)).0;
    let (x, y): (Vec<f64>, Vec<f64>) = m
        .objs
        .at
        .iter()
        .map(|p| (f64::from(p.x), f64::from(p.y)))
        .unzip();
    let k = MlgKnobs {
        outer_iters: 3,
        sa_iters: 20,
        ..MlgKnobs::default()
    };
    let mut e = env();
    let err = legalize_macros(&m, &x, &y, 4, &k, &mut e).unwrap_err();
    assert_eq!(err.code(), MACROS_OVERLAP);
    assert!(
        err.message
            .starts_with("after 3 macro legalisation iterations 2 macros still overlap"),
        "{}",
        err.message
    );
    assert!(err.message.contains("m0, m1"), "{}", err.message);
    // Three iterations of 40 moves ran; the overlap metric has one entry per iteration.
    let (_, met) = e.events.take_sorted();
    assert_eq!(series(&met, "place.mlg.overlap").len(), 3);
    assert!(series(&met, "place.mlg.overlap").iter().all(|&o| o > 0.0));
}

#[test]
fn macro_off_rows_is_plc0503() {
    // A macro 6 tall on rows of 4 is placed: it ends inside a row, which it takes.
    let parts = Parts {
        nodes: nodes(&[("a", 2, 4, false), ("m0", 8, 6, false)]),
        nets: nets(&[&[("a", 0.0, 0.0), ("m0", 0.0, 0.0)]]),
        pl: pl(&[("a", 0, 0, false), ("m0", 0, 0, false)]),
        scl: rows(8, 32),
    };
    let m = model(&design(&parts)).0;
    let (r, _, _) = run(&m, &GlobalKnobs::default());
    let g = r.unwrap_or_else(|e| panic!("{e:?}"));
    let k = obj(&m, "m0");
    let y = g.y[k];
    assert_eq!(y.rem_euclid(4.0), 0.0, "on a row boundary: {y}");
    assert!(y + 6.0 <= 32.0, "inside the core: {y}");
    // A macro wider than the core.
    let parts = Parts {
        nodes: nodes(&[("a", 2, 4, false), ("m0", 40, 8, false)]),
        nets: nets(&[&[("a", 0.0, 0.0), ("m0", 0.0, 0.0)]]),
        pl: pl(&[("a", 0, 0, false), ("m0", 0, 0, false)]),
        scl: rows(8, 32),
    };
    let m = model(&design(&parts)).0;
    let e = run(&m, &GlobalKnobs::default()).0.unwrap_err();
    assert_eq!(e.code(), MACRO_OFF_ROWS);
    assert!(e.message.contains("larger than the rows"), "{}", e.message);
}

#[test]
fn mixed_knob_out_of_range_is_plc0501() {
    let m = mixed_500();
    let k = GlobalKnobs {
        mlg: MlgKnobs {
            beta: 0.5,
            ..MlgKnobs::default()
        },
        ..GlobalKnobs::default()
    };
    let (r, _, met) = run(&m, &k);
    let e = r.unwrap_err();
    assert_eq!(e.code(), BAD_MIXED_KNOB);
    assert!(
        e.message.starts_with("beta 0.5 is not at least 1"),
        "{}",
        e.message
    );
    assert!(met.is_empty());
}

#[test]
fn mlg_temperature_schedule_hand_values() {
    let k = MlgKnobs::default();
    let ln2 = std::f64::consts::LN_2;
    // ePlaceMS15 section VII: t = dfmax f / ln 2, dfmax linear from 0.03 beta^j to
    // 0.0001 beta^j.
    assert_eq!(temperature(0, 0, 100, 1000.0, &k), 0.03 * 1000.0 / ln2);
    assert!((temperature(0, 100, 100, 1000.0, &k) - 0.0001 * 1000.0 / ln2).abs() < 1e-12);
    let mid = f64::midpoint(0.03, 0.0001) * 1.5 * 1.5 * 2000.0 / ln2;
    assert!((temperature(2, 50, 100, 2000.0, &k) - mid).abs() < 1e-9);
    // The temperature scales with the cost: a cost increase of dfmax f is accepted with
    // probability 1/2.
    for f in [1.0, 37.5, 1.0e9] {
        let t = temperature(1, 30, 120, f, &k);
        let df = (0.03 + (0.0001 - 0.03) * 30.0 / 120.0) * 1.5 * f;
        assert!(((-df / t).exp() - 0.5).abs() < 1e-12, "{f}");
    }
    // The radius: the side of the core over sqrt(m), times 0.05 beta^j.
    let core = craft_core::geom::Rect {
        lo: Point { x: 0, y: 0 },
        hi: Point { x: 400, y: 200 },
    };
    assert_eq!(radius(0, 16, &core, &k), (5.0, 2.5));
    assert_eq!(radius(1, 16, &core, &k), (7.5, 3.75));
}

#[test]
fn cgp_lambda_buffering_hand_values() {
    let k = GlobalKnobs::default();
    // ePlaceMS15 section VIII: m = mGP iterations / 10 buffering iterations of 1.1.
    assert_eq!(buffer_iters(253, &k), 25);
    assert_eq!(buffer_iters(9, &k), 0);
    assert_eq!(buffered_mu(0.5, 0, 25, &k), 1.1);
    assert_eq!(buffered_mu(-0.5, 24, 25, &k), 1.1);
    assert_eq!(buffered_mu(0.5, 25, 25, &k), mu(0.5, 25, &k));
    assert_eq!(buffered_mu(0.5, 0, 0, &k), mu(0.5, 0, &k));

    // In a run: cGP starts from the last mGP penalty factor, multiplied by 1.1 in each of its
    // first m iterations. cGP of this design ends within the default buffering, so a larger
    // divisor leaves iterations after it.
    let m = mixed_500();
    let k = GlobalKnobs {
        buffer_div: 40,
        ..k
    };
    let (r, _, met) = run(&m, &k);
    let r = r.unwrap();
    let mixed = r.mixed.unwrap();
    let mgp = series(&met, "place.global.lambda");
    let cgp = series(&met, "place.global.cgp.lambda");
    assert_eq!(mgp.len(), mixed.mgp_iters);
    assert_eq!(cgp.len(), mixed.cgp_iters);
    let buffer = mixed.mgp_iters / 40;
    assert_eq!(mixed.cgp_buffer, buffer);
    assert!(buffer >= 1 && mixed.cgp_iters > buffer, "{mixed:?}");
    let mut want = *mgp.last().unwrap();
    for (k, &got) in cgp.iter().take(buffer).enumerate() {
        want *= 1.1;
        assert_eq!(got.to_bits(), want.to_bits(), "cGP iteration {}", k + 1);
    }
    // After the buffering the multiplier is mu, within [0.95, 1.05].
    let ratio = cgp[buffer] / cgp[buffer - 1];
    assert!((0.95..=1.05).contains(&ratio), "{ratio}");
}

#[test]
fn mixed_flow_runs_on_synthetic_mixed_design() {
    let m = mixed_500();
    assert_eq!(macros(&m).len(), 10);
    let k = GlobalKnobs::default();
    let (r, diags, met) = run(&m, &k);
    let r = r.unwrap();
    assert!(
        diags.iter().all(|d| d.code().as_str() == "PLC0402"),
        "{diags:?}"
    );
    let mixed = r.mixed.clone().unwrap();
    assert_eq!(mixed.mlg.macros, 10);
    assert!(mixed.mgp_tau <= k.overflow_stop, "{mixed:?}");
    assert!(r.tau <= k.cgp_overflow_stop, "{}", r.tau);
    assert_eq!(mixed.filler_iters, 20);
    assert_eq!(
        r.iters,
        mixed.mgp_iters + mixed.filler_iters + mixed.cgp_iters
    );
    assert_eq!(r.backtracks.len(), r.iters);
    assert_eq!(series(&met, "place.global.filler.overflow").len(), 20);
    assert_eq!(
        *series(&met, "place.global.cgp.overflow").last().unwrap(),
        r.tau
    );
    let side = m.region.width() as f64;
    assert_macros_legal(&m, &r.x, &r.y, side, side);
    // Row legalisation keeps the macros as obstacles and the result is legal.
    let pos: Vec<Point> =
        r.x.iter()
            .zip(&r.y)
            .map(|(&x, &y)| Point {
                x: x.round() as i32,
                y: y.round() as i32,
            })
            .collect();
    let (lg, orient, _) = legalize(&m, &pos, Scope::All, &Job::new(None)).unwrap();
    assert!(check(&m, &lg, &orient).is_legal());
    for &i in &macros(&m) {
        assert_eq!(lg[i], pos[i], "{}", m.objs.name[i]);
    }
}

#[test]
fn cgp_max_iters_is_plc0504() {
    let m = mixed_500();
    let k = GlobalKnobs {
        max_iters: 6,
        ..GlobalKnobs::default()
    };
    let (r, diags, _) = run(&m, &k);
    let r = r.unwrap();
    let mixed = r.mixed.unwrap();
    assert_eq!(mixed.cgp_iters, 6);
    let w = diags
        .iter()
        .find(|d| d.code() == CGP_MAX_ITERS)
        .unwrap_or_else(|| panic!("{diags:?}"));
    assert!(
        w.message.starts_with(
            "the global placement of the standard cells after macro legalisation stopped after 6 iterations (max_iters) at overflow"
        ),
        "{}",
        w.message
    );
    assert!(
        w.message.ends_with("above cgp_overflow_stop 0.07"),
        "{}",
        w.message
    );
    // mGP hit its limit too: PLC0401.
    assert!(diags.iter().any(|d| d.code().as_str() == "PLC0401"));
}

/// The bits of every position, the overflow, the backtracks and every metric of a mixed run.
fn bits(m: &PlaceModel, threads: usize) -> Vec<u64> {
    run_at(threads, || {
        let mut e = env();
        let r = global(m, Init::Center, &GlobalKnobs::default(), None, &mut e).unwrap();
        let (_, met) = e.events.take_sorted();
        let mut out: Vec<u64> = r.x.iter().chain(&r.y).map(|v| v.to_bits()).collect();
        out.push(r.tau.to_bits());
        out.extend(r.backtracks.iter().map(|&b| u64::from(b)));
        out.extend(met.iter().map(|x| x.value.to_bits()));
        out
    })
    .unwrap()
}

#[test]
fn mlg_bits_repeat_and_threads() {
    let m = mixed_500();
    let one = bits(&m, 1);
    assert!(one == bits(&m, 1), "repeat");
    assert!(one == bits(&m, 8), "8 threads");
    assert!(one == bits(&m, 16), "16 threads");
    // mLG alone, repeated: same positions and stats.
    let (x, y): (Vec<f64>, Vec<f64>) = m
        .objs
        .at
        .iter()
        .map(|p| (f64::from(p.x), f64::from(p.y)))
        .unzip();
    let a = legalize_macros(&m, &x, &y, 8, &MlgKnobs::default(), &mut env()).unwrap();
    let b = run_at(8, || {
        legalize_macros(&m, &x, &y, 8, &MlgKnobs::default(), &mut env())
    })
    .unwrap()
    .unwrap();
    assert_eq!(a.stats, b.stats);
    assert!(a.x == b.x && a.y == b.y);
}

/// A weigher that records the phases and the iterations of its calls; every weight is 1.
struct Phases {
    nets: usize,
    log: Vec<(String, usize)>,
}

impl sc_place::NetWeigher for Phases {
    fn phase(&mut self, prefix: &str) {
        self.log.push((prefix.to_owned(), 0));
    }

    fn weights(
        &mut self,
        iter: usize,
        _x: &[f64],
        _y: &[f64],
        _m: &PlaceModel,
        _job: &Job,
    ) -> Result<Vec<f64>, Diagnostic> {
        self.log.last_mut().unwrap().1 = iter;
        Ok(vec![1.0; self.nets])
    }
}

#[test]
fn the_weigher_is_told_the_phase_in_mgp_and_cgp_only() {
    // Each phase starts with `phase(prefix)`, then `weights(0)`, then every iteration (the
    // default `due`): the log keeps the last iteration of each phase. The filler-only phase
    // has no weigher.
    let m = mixed_500();
    let mut w = Phases {
        nets: m.net_count(),
        log: Vec::new(),
    };
    let mut e = env();
    let r = global(
        &m,
        Init::Center,
        &GlobalKnobs::default(),
        Some(&mut w),
        &mut e,
    )
    .unwrap();
    let stats = r.mixed.unwrap();
    assert_eq!(
        w.log,
        [
            ("place.global".to_owned(), stats.mgp_iters),
            ("place.global.cgp".to_owned(), stats.cgp_iters),
        ]
    );
}

#[test]
fn a_mixed_size_run_opens_its_phases_in_order() {
    // One movable macro: density model, mGP, mLG, the fillers alone, cGP.
    let m = model(&design(&synthetic_mixed(500, 1, 3))).0;
    assert_eq!(macros(&m).len(), 1);
    let seen = craft_api::live::testing::PhaseLog::default();
    let mut e = env();
    seen.record(|| {
        // The handle is made under the recording subscriber: its spans belong to it.
        e.live = craft_api::live::Live::for_step(
            0,
            "gp".into(),
            "place.global",
            &["density", "global", "mlg", "filler", "cgp"],
            &[],
            &[
                ("global", "iterations"),
                ("filler", "iterations"),
                ("cgp", "iterations"),
            ],
        );
        global(&m, Init::Center, &GlobalKnobs::default(), None, &mut e)
    })
    .unwrap();
    assert_eq!(seen.paths(), ["density", "global", "mlg", "filler", "cgp"]);
}

#[test]
fn work_budget_cuts_mgp_then_cgp_with_the_note_plc0408() {
    let m = mixed_500();
    let (r, diags, _) = run(&m, &GlobalKnobs::default());
    let r = r.unwrap();
    assert!(diags.is_empty(), "{diags:?}");
    let st = r.mixed.as_ref().unwrap();
    assert!(st.mgp_iters > 10 && st.cgp_iters > 10, "{st:?}");
    let per = r.work / u64::try_from(r.iters).unwrap();
    let all = |k: &GlobalKnobs| {
        let (r, diags, _) = run(&m, k);
        let r = r.unwrap();
        let notes: Vec<_> = diags
            .iter()
            .filter(|d| d.code().as_str() == "PLC0408")
            .collect();
        let other: Vec<_> = diags
            .iter()
            .filter(|d| d.code().as_str() != "PLC0408")
            .map(|d| d.code().as_str().to_string())
            .collect();
        (
            r,
            notes
                .into_iter()
                .map(|d| d.message.clone())
                .collect::<Vec<_>>(),
            other,
        )
    };

    // The budget ends in mGP: 5 iterations, the 20 filler iterations, no cGP iteration.
    let k = GlobalKnobs {
        work_budget: per * 5,
        ..GlobalKnobs::default()
    };
    let (r, notes, other) = all(&k);
    let st = r.mixed.as_ref().unwrap();
    assert_eq!((st.mgp_iters, st.filler_iters, st.cgp_iters), (5, 20, 0));
    assert_eq!(r.work, per * 25);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(
        notes[0].starts_with("global placement stopped at the work budget of")
            && notes[0].contains("after 5 iterations at overflow"),
        "{}",
        notes[0]
    );
    assert!(other.is_empty(), "{other:?}");

    // mGP reaches its stop; the budget ends in cGP after 3 iterations.
    let k = GlobalKnobs {
        work_budget: per * (u64::try_from(st_mgp(&m)).unwrap() + 20 + 3),
        ..GlobalKnobs::default()
    };
    let (r, notes, other) = all(&k);
    let st = r.mixed.as_ref().unwrap();
    assert_eq!(st.cgp_iters, 3);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(
        notes[0].starts_with("the global placement of the standard cells after macro legalisation stopped at the work budget of")
            && notes[0].contains("after 3 iterations at overflow"),
        "{}",
        notes[0]
    );
    assert!(other.is_empty(), "{other:?}");
}

/// The mGP iterations of the run without a budget.
fn st_mgp(m: &PlaceModel) -> usize {
    run(m, &GlobalKnobs::default())
        .0
        .unwrap()
        .mixed
        .unwrap()
        .mgp_iters
}

/// The two placements of a flow that assigns pins between them: `first` from the centre, then
/// the default knobs from where it left the objects.
fn two_placements(m: &PlaceModel, first: &GlobalKnobs) -> (GpResult, GpResult) {
    let (r, _, _) = run(m, first);
    let r = r.unwrap();
    let mut placed = m.clone();
    for i in 0..placed.objs.len() {
        if placed.objs.movable[i] {
            placed.objs.at[i] = Point {
                x: r.x[i].round() as i32,
                y: r.y[i].round() as i32,
            };
        }
    }
    let knobs = GlobalKnobs::default();
    let second = global(&placed, Init::Current, &knobs, None, &mut env()).unwrap();
    (r, second)
}

/// `overflow_stop` alone does not make a first placement of a design with macros coarse: cGP
/// still runs to its own stop, and the second placement then has no mGP, so the macros stay where
/// the macro legalisation of the coarse first placement put them. With `cgp_overflow_stop` too,
/// the first placement ends after its macro legalisation and the second one moves the macros.
#[test]
fn a_coarse_first_placement_with_macros_needs_both_stops() {
    let m = mixed_500();
    let side = m.region.width() as f64;
    let moved = |a: &GpResult, b: &GpResult| {
        macros(&m)
            .into_iter()
            .filter(|&i| a.x[i].round() != b.x[i] || a.y[i].round() != b.y[i])
            .count()
    };

    let one_stop = GlobalKnobs {
        overflow_stop: 0.5,
        ..GlobalKnobs::default()
    };
    let (a, b) = two_placements(&m, &one_stop);
    let (am, bm) = (a.mixed.clone().unwrap(), b.mixed.clone().unwrap());
    assert!(am.cgp_iters > 100, "{am:?}");
    assert_eq!(bm.mgp_iters, 0, "{bm:?}");
    assert_eq!(moved(&a, &b), 0);

    let both_stops = GlobalKnobs {
        cgp_overflow_stop: 0.5,
        ..one_stop
    };
    let (a, b) = two_placements(&m, &both_stops);
    let (am, bm) = (a.mixed.clone().unwrap(), b.mixed.clone().unwrap());
    assert_eq!(am.cgp_iters, 0, "{am:?}");
    assert!(a.tau <= 0.5, "{}", a.tau);
    assert!(bm.mgp_iters > 0, "{bm:?}");
    assert!(moved(&a, &b) > 0);
    assert!(
        b.tau <= GlobalKnobs::default().cgp_overflow_stop,
        "{}",
        b.tau
    );
    assert_macros_legal(&m, &a.x, &a.y, side, side);
    assert_macros_legal(&m, &b.x, &b.y, side, side);
}

/// The hook: a strip that is asked once the macros are legal, with their final boxes.
fn run_with_strip(
    m: &PlaceModel,
    strip: Option<craft_core::geom::Rect>,
) -> (
    Result<GpResult, Diagnostic>,
    Vec<Vec<craft_core::geom::Rect>>,
) {
    let mut asked: Vec<Vec<craft_core::geom::Rect>> = Vec::new();
    let mut hook = |boxes: &[craft_core::geom::Rect]| {
        asked.push(boxes.to_vec());
        Ok(strip.into_iter().collect())
    };
    let mut e = env();
    let r = sc_place::global_with(
        m,
        Init::Center,
        &GlobalKnobs::default(),
        None,
        Some(&mut hook),
        &mut e,
    );
    (r, asked)
}

#[test]
fn blockages_added_after_the_macros_are_asked_once_with_the_legal_boxes() {
    let m = mixed_500();
    let side = m.region.hi.x - m.region.lo.x;
    let strip = craft_core::geom::Rect {
        lo: Point {
            x: side * 4 / 10,
            y: 0,
        },
        hi: Point {
            x: side * 5 / 10,
            y: m.region.hi.y,
        },
    };
    let (plain, none) = run_with_strip(&m, None);
    let (cut, asked) = run_with_strip(&m, Some(strip));
    let (plain, cut) = (plain.unwrap(), cut.unwrap());
    assert_eq!(none.len(), 1);
    assert_eq!(asked.len(), 1, "asked once");
    let ms = macros(&m);
    assert_eq!(asked[0].len(), ms.len());
    for (b, &i) in asked[0].iter().zip(&ms) {
        // The boxes are the final macro positions: the macros are fixed after the hook.
        assert_eq!((f64::from(b.lo.x), f64::from(b.lo.y)), (cut.x[i], cut.y[i]));
        let (w, h) = m.objs.size(i, m.objs.orient[i]);
        assert_eq!((b.hi.x - b.lo.x, b.hi.y - b.lo.y), (w, h));
    }
    assert_macros_legal(&m, &cut.x, &cut.y, f64::from(side), f64::from(side));
    // The standard cells leave the strip: fewer centres in it than without the hook.
    let inside = |r: &GpResult| {
        (0..m.objs.len())
            .filter(|&i| m.objs.movable[i] && !m.objs.multi_row[i])
            .filter(|&i| r.x[i] >= f64::from(strip.lo.x) && r.x[i] < f64::from(strip.hi.x))
            .count()
    };
    assert!(
        inside(&cut) < inside(&plain),
        "{} cells in the strip with the hook, {} without",
        inside(&cut),
        inside(&plain)
    );
}

#[test]
fn the_hook_changes_nothing_across_threads() {
    let m = mixed_500();
    let side = m.region.hi.x - m.region.lo.x;
    let strip = craft_core::geom::Rect {
        lo: Point { x: side / 3, y: 0 },
        hi: Point {
            x: side / 3 + side / 20,
            y: m.region.hi.y,
        },
    };
    let bits = |threads: usize| {
        run_at(threads, || {
            let r = run_with_strip(&m, Some(strip)).0.unwrap();
            r.x.iter()
                .chain(&r.y)
                .map(|v| v.to_bits())
                .collect::<Vec<_>>()
        })
        .unwrap()
    };
    assert!(bits(1) == bits(8), "1 and 8 threads");
}

#[test]
fn a_blockage_that_leaves_no_room_for_the_cells_is_plc0311() {
    let m = mixed_500();
    let (r, _) = run_with_strip(&m, Some(m.region));
    let e = r.unwrap_err();
    assert_eq!(e.code().as_str(), "PLC0311");
    assert!(
        e.message
            .contains("after the blockages added once the macros are placed"),
        "{}",
        e.message
    );
}

#[test]
fn segments_with_cuts_the_rows_at_the_extra_rectangles_by_hand() {
    let m = mixed_500();
    assert_eq!(m.segments_with(&[]), m.rows.segments);
    let r0 = *m
        .rows
        .segments
        .iter()
        .find(|s| s.x_hi - s.x_lo >= 4 * s.site_w)
        .unwrap();
    let pitch = r0.site_w;
    // A box over the first row, from the second site to the fourth.
    let cut = craft_core::geom::Rect {
        lo: Point {
            x: r0.x_lo + pitch,
            y: r0.y,
        },
        hi: Point {
            x: r0.x_lo + 3 * pitch,
            y: r0.y + m.rows.height,
        },
    };
    let got = m.segments_with(&[cut]);
    let width = |v: &[sc_place::Segment], y: i32| {
        v.iter()
            .filter(|s| s.y == y)
            .map(|s| i64::from(s.x_hi - s.x_lo))
            .sum::<i64>()
    };
    // Two sites are gone from the first row.
    assert_eq!(
        width(&m.rows.segments, r0.y) - width(&got, r0.y),
        2 * i64::from(pitch)
    );
    // The other rows are as they were.
    let rest = |v: &[sc_place::Segment]| {
        v.iter()
            .filter(|s| s.y != r0.y)
            .copied()
            .collect::<Vec<_>>()
    };
    assert_eq!(rest(&got), rest(&m.rows.segments));
}

/// Runs the prototype (mGP alone) and returns the result with the diagnostics and metrics.
fn run_prototype(
    m: &PlaceModel,
    k: &GlobalKnobs,
) -> (GpResult, Vec<Diagnostic>, Vec<craft_api::event::Metric>) {
    let mut e = env();
    let r = prototype(m, Init::Center, k, &mut e).unwrap();
    let (d, met) = e.events.take_sorted();
    (r, d.into_iter().map(|(_, _, d)| d).collect(), met)
}

/// The prototype is the mGP of the full run: the same iterations, the same overflow series and
/// the same overflow at its end, and no other phase (no filler or cGP metric, macros where mGP
/// left them, overlapping or not). Its bits are the same at 1, 8 and 16 threads.
#[test]
fn the_prototype_is_the_mgp_of_the_mixed_run() {
    let m = mixed_500();
    let k = GlobalKnobs::default();
    let (full, _, full_met) = run(&m, &k);
    let st = full.unwrap().mixed.unwrap();
    let (r, diags, met) = run_prototype(&m, &k);
    assert!(
        diags.iter().all(|d| d.code().as_str() == "PLC0402"),
        "{diags:?}"
    );
    assert!(r.mixed.is_none());
    assert_eq!(r.iters, st.mgp_iters);
    assert_eq!(r.tau.to_bits(), st.mgp_tau.to_bits());
    assert_eq!(r.backtracks.len(), r.iters);
    assert_eq!(
        series(&met, "place.global.overflow"),
        series(&full_met, "place.global.overflow")
    );
    assert!(series(&met, "place.global.filler.overflow").is_empty());
    assert!(series(&met, "place.global.cgp.overflow").is_empty());
    let per = full_met.len();
    assert!(met.len() < per, "{} metrics against {per}", met.len());
    let bits = |threads: usize| {
        run_at(threads, || {
            let (r, _, _) = run_prototype(&m, &k);
            r.x.iter()
                .chain(&r.y)
                .map(|v| v.to_bits())
                .collect::<Vec<u64>>()
        })
        .unwrap()
    };
    let one = bits(1);
    assert!(one == bits(8), "8 threads");
    assert!(one == bits(16), "16 threads");
}

/// A work budget that ends the prototype is the note `PLC0408` naming it, after that many
/// iterations.
#[test]
fn a_budget_that_ends_the_prototype_is_plc0408() {
    let m = mixed_500();
    let (r, _, _) = run_prototype(&m, &GlobalKnobs::default());
    let per = r.work / u64::try_from(r.iters).unwrap();
    let k = GlobalKnobs {
        work_budget: per * 4,
        ..GlobalKnobs::default()
    };
    let (r, diags, _) = run_prototype(&m, &k);
    assert_eq!(r.iters, 4);
    assert_eq!(r.work, per * 4);
    let notes: Vec<&Diagnostic> = diags
        .iter()
        .filter(|d| d.code().as_str() == "PLC0408")
        .collect();
    assert_eq!(notes.len(), 1, "{diags:?}");
    assert!(
        notes[0]
            .message
            .starts_with("the mixed-size prototype stopped at the work budget of")
            && notes[0].message.contains("after 4 iterations at overflow"),
        "{}",
        notes[0].message
    );
}

#[test]
fn mlg_constructive_fallback_resolves_heavy_overlap_deterministically() {
    // 25 macros of varied sizes all starting stacked near the center of a 120 by 120 core, with
    // stdcells on a shared high-fanout net. With only 1 outer iteration and 5 SA moves per macro,
    // SA alone leaves overlap (`PLC0502`); enabling `macro_legalize_fallback` legalises every
    // macro deterministically across thread counts.
    let mut spec: Vec<(String, i32, i32, bool)> =
        (0..100).map(|i| (format!("c{i}"), 2, 4, false)).collect();
    let mut locs: Vec<(String, i32, i32, bool)> = (0..100)
        .map(|i| (format!("c{i}"), (i % 10) * 10, (i / 10) * 8, false))
        .collect();
    for k in 0..25 {
        let (w, h) = match k % 3 {
            0 => (24, 16),
            1 => (16, 12),
            _ => (12, 8),
        };
        spec.push((format!("m{k}"), w, h, false));
        locs.push((format!("m{k}"), 48, 48, false));
    }
    let spec_refs: Vec<(&str, i32, i32, bool)> = spec
        .iter()
        .map(|(n, w, h, f)| (n.as_str(), *w, *h, *f))
        .collect();
    let loc_refs: Vec<(&str, i32, i32, bool)> = locs
        .iter()
        .map(|(n, x, y, f)| (n.as_str(), *x, *y, *f))
        .collect();
    let mut high_fanout: Vec<(&str, f64, f64)> =
        (0..100).map(|i| (spec[i].0.as_str(), 0.0, 0.0)).collect();
    for k in 0..25 {
        high_fanout.push((spec[100 + k].0.as_str(), 0.0, 0.0));
    }
    let parts = Parts {
        nodes: nodes(&spec_refs),
        nets: nets(&[&high_fanout]),
        pl: pl(&loc_refs),
        scl: rows(30, 120),
    };
    let m = model(&design(&parts)).0;
    let strict = GlobalKnobs {
        mlg: MlgKnobs {
            outer_iters: 1,
            sa_iters: 5,
            ..MlgKnobs::default()
        },
        ..GlobalKnobs::default()
    };
    let (r_strict, _, _) = run(&m, &strict);
    assert_eq!(r_strict.unwrap_err().code(), MACROS_OVERLAP);

    let fallback = GlobalKnobs {
        macro_legalize_fallback: true,
        ..strict
    };
    let run_threads = |threads: usize| {
        run_at(threads, || {
            let (r, _, met) = run(&m, &fallback);
            let r = r.unwrap();
            assert_macros_legal(&m, &r.x, &r.y, 120.0, 120.0);
            assert_eq!(*series(&met, "place.mlg.overlap").last().unwrap(), 0.0);
            let pos: Vec<Point> =
                r.x.iter()
                    .zip(&r.y)
                    .map(|(&x, &y)| Point {
                        x: x.round() as i32,
                        y: y.round() as i32,
                    })
                    .collect();
            let (lg, orient, _) = legalize(&m, &pos, Scope::All, &Job::new(None)).unwrap();
            assert!(check(&m, &lg, &orient).is_legal());
            r.x.iter()
                .chain(&r.y)
                .map(|v| v.to_bits())
                .collect::<Vec<_>>()
        })
        .unwrap()
    };
    let one = run_threads(1);
    assert_eq!(one, run_threads(8));
}

#[test]
fn mlg_constructive_fallback_still_refuses_impossible_core_with_plc0502() {
    // Two 6 by 8 macros (area 96 <= 112 free row area) in a 16 by 8 core with a fixed 4 by 4
    // blockage at (5, 0): the left gap [0, 5) is narrower than 6 and the right gap [9, 16) fits
    // only one macro, so even with constructive fallback enabled mLG must fail with PLC0502.
    let parts = Parts {
        nodes: nodes(&[
            ("m0", 6, 8, false),
            ("m1", 6, 8, false),
            ("blk", 4, 4, true),
        ]),
        nets: nets(&[&[("m0", 0.0, 0.0), ("m1", 0.0, 0.0)]]),
        pl: pl(&[
            ("m0", 0, 0, false),
            ("m1", 2, 0, false),
            ("blk", 5, 0, true),
        ]),
        scl: rows(2, 16),
    };
    let m = model(&design(&parts)).0;
    let k = GlobalKnobs {
        macro_legalize_fallback: true,
        mlg: MlgKnobs {
            outer_iters: 2,
            sa_iters: 10,
            ..MlgKnobs::default()
        },
        ..GlobalKnobs::default()
    };
    let err = run(&m, &k).0.unwrap_err();
    assert_eq!(err.code(), MACROS_OVERLAP);
}

#[test]
fn mlg_fast_net_len_matches_bits_on_high_fanout_net() {
    let mut spec: Vec<(String, i32, i32, bool)> =
        (0..200).map(|i| (format!("c{i}"), 2, 4, false)).collect();
    let mut locs: Vec<(String, i32, i32, bool)> = (0..200)
        .map(|i| (format!("c{i}"), (i % 20) * 5, (i / 20) * 4, false))
        .collect();
    for k in 0..4 {
        spec.push((format!("m{k}"), 12, 8, false));
        locs.push((format!("m{k}"), 20 + k * 2, 8, false));
    }
    let spec_refs: Vec<(&str, i32, i32, bool)> = spec
        .iter()
        .map(|(n, w, h, f)| (n.as_str(), *w, *h, *f))
        .collect();
    let loc_refs: Vec<(&str, i32, i32, bool)> = locs
        .iter()
        .map(|(n, x, y, f)| (n.as_str(), *x, *y, *f))
        .collect();
    let mut net_all: Vec<(&str, f64, f64)> =
        (0..204).map(|i| (spec[i].0.as_str(), 0.0, 0.0)).collect();
    // Mix pin offsets across macro pins too.
    net_all[200] = ("m0", 12.0, 8.0);
    let parts = Parts {
        nodes: nodes(&spec_refs),
        nets: nets(&[&net_all]),
        pl: pl(&loc_refs),
        scl: rows(20, 120),
    };
    let m = model(&design(&parts)).0;
    let x: Vec<f64> = m.objs.at.iter().map(|p| f64::from(p.x)).collect();
    let y: Vec<f64> = m.objs.at.iter().map(|p| f64::from(p.y)).collect();
    let mut e1 = env();
    let r1 = legalize_macros(&m, &x, &y, 32, &MlgKnobs::default(), &mut e1).unwrap();
    let mut e2 = env();
    let r2 = legalize_macros(&m, &x, &y, 32, &MlgKnobs::default(), &mut e2).unwrap();
    assert_eq!(r1.stats, r2.stats);
    let bits = |r: &sc_place::mixed::mlg::MlgResult| -> Vec<u64> {
        r.x.iter().chain(&r.y).map(|v| v.to_bits()).collect()
    };
    assert_eq!(bits(&r1), bits(&r2));
    assert_macros_legal(&m, &r1.x, &r1.y, 120.0, 80.0);
}

#[test]
fn mlg_constructive_fallback_exercises_pass_a_pass_b_and_pass_c() {
    let tiny_sa = GlobalKnobs {
        max_iters: 0,
        filler_iters: 0,
        macro_legalize_fallback: true,
        mlg: MlgKnobs {
            outer_iters: 1,
            sa_iters: 1,
            radius: 1e-6,
            ..MlgKnobs::default()
        },
        ..GlobalKnobs::default()
    };
    let run_current = |m: &PlaceModel| {
        let mut e = env();
        let r = global(m, Init::Current, &tiny_sa, None, &mut e).unwrap();
        let (_, met) = e.events.take_sorted();
        (r, met)
    };

    // Pass A: keep currently legal macro (`m0` at (0, 0), `own == 0`) fixed, place overlapping
    // `m1` (which overlaps fixed `blk` at (12, 0)) into [4, 12) or [16, 24).
    let pa = Parts {
        nodes: nodes(&[
            ("m0", 4, 8, false),
            ("m1", 4, 8, false),
            ("blk", 4, 8, true),
        ]),
        nets: nets(&[&[("m0", 0.0, 0.0), ("m1", 0.0, 0.0)]]),
        pl: pl(&[
            ("m0", 0, 0, false),
            ("m1", 12, 0, false),
            ("blk", 12, 0, true),
        ]),
        scl: rows(2, 24),
    };
    let ma = model(&design(&pa)).0;
    let (ra, met_a) = run_current(&ma);
    let mix_a = ra.mixed.unwrap();
    assert_eq!(mix_a.mlg.iters, 2);
    assert_eq!(ra.x[0], 0.0, "Pass A keeps non-overlapping m0 fixed");
    assert_eq!(ra.y[0], 0.0);
    assert_macros_legal(&ma, &ra.x, &ra.y, 24.0, 8.0);
    assert_eq!(*series(&met_a, "place.mlg.overlap").last().unwrap(), 0.0);
    assert!(mix_a.mlg.hpwl_end.is_finite());

    // Pass B: `m_small` (2x8) is already legal at (3, 0), stranding [0, 3) and [5, 8); `m_big`
    // (6x8) overlaps `blk` at [8, 12). Pass A cannot keep `m_small` at (3, 0); Pass B re-places
    // area-descending (`m_big` to [2, 8), `m_small` to [0, 2)).
    let pb = Parts {
        nodes: nodes(&[
            ("m_small", 2, 8, false),
            ("m_big", 6, 8, false),
            ("blk", 4, 8, true),
        ]),
        nets: nets(&[&[("m_small", 0.0, 0.0), ("m_big", 0.0, 0.0)]]),
        pl: pl(&[
            ("m_small", 3, 0, false),
            ("m_big", 8, 0, false),
            ("blk", 8, 0, true),
        ]),
        scl: rows(2, 16),
    };
    let mb = model(&design(&pb)).0;
    let (rb, met_b) = run_current(&mb);
    assert_eq!(rb.mixed.unwrap().mlg.iters, 2);
    assert_macros_legal(&mb, &rb.x, &rb.y, 16.0, 8.0);
    assert_eq!(*series(&met_b, "place.mlg.overlap").last().unwrap(), 0.0);

    // Pass C: `m0` (6x6, non-row-multiple height on row_h=4) starts at (5, 0) (`[5, 11)` legal),
    // leaving [0, 5) and [11, 16) both narrower than `m1` (6x8) and `m2` (4x8) combined on one
    // side! Pass A fails (`[5, 11)` blocks 6+4), Pass B fails (places `m1` or `m0` cleanly leaving
    // two width-5 pockets), and Pass C packs [0, 6), [6, 12), [12, 16).
    let pc = Parts {
        nodes: nodes(&[
            ("m0", 6, 6, false),
            ("m1", 6, 8, false),
            ("m2", 4, 8, false),
        ]),
        nets: nets(&[&[("m0", 0.0, 0.0), ("m1", 0.0, 0.0), ("m2", 0.0, 0.0)]]),
        pl: pl(&[
            ("m0", 5, 0, false),
            ("m1", 5, 0, false),
            ("m2", 12, 0, false),
        ]),
        scl: rows(2, 16),
    };
    let mc = model(&design(&pc)).0;
    let (rc, met_c) = run_current(&mc);
    let mix_c = rc.mixed.unwrap();
    assert_eq!(mix_c.mlg.iters, 2);
    assert_macros_legal(&mc, &rc.x, &rc.y, 16.0, 8.0);
    assert_eq!(*series(&met_c, "place.mlg.overlap").last().unwrap(), 0.0);
    let pos: Vec<Point> =
        rc.x.iter()
            .zip(&rc.y)
            .map(|(&x, &y)| Point {
                x: x.round() as i32,
                y: y.round() as i32,
            })
            .collect();
    let (lg, orient, _) = legalize(&mc, &pos, Scope::All, &Job::new(None)).unwrap();
    assert!(check(&mc, &lg, &orient).is_legal());
}

/// A design of two movable macros and two fixed terminals, no standard cell (the top of the
/// stage `buffer` on block units has this shape): the cell phases have nothing to move and the
/// run ends with a result, with no steplength that is no number (`PLC0403`).
#[test]
fn a_design_with_only_macros_and_terminals_places() {
    let rows: Vec<common::Row> = (0..8).map(|r| (r * 4, 4, 1, 0, 32)).collect();
    let net_a: &[(&str, f64, f64)] = &[("m0", -2.0, 0.0), ("t0", 0.0, 0.0)];
    let net_b: &[(&str, f64, f64)] = &[("m1", 2.0, 0.0), ("t1", 0.0, 0.0)];
    let net_c: &[(&str, f64, f64)] = &[("m0", 2.0, 0.0), ("m1", -2.0, 0.0)];
    let parts = Parts {
        nodes: nodes(&[
            ("m0", 8, 8, false),
            ("m1", 8, 8, false),
            ("t0", 2, 2, true),
            ("t1", 2, 2, true),
        ]),
        nets: nets(&[net_a, net_b, net_c]),
        pl: pl(&[
            ("m0", 0, 0, false),
            ("m1", 0, 0, false),
            ("t0", 0, 0, true),
            ("t1", 28, 28, true),
        ]),
        scl: scl(&rows),
    };
    let m = model(&design(&parts)).0;
    let (r, diags, _) = run(&m, &GlobalKnobs::default());
    let r = r.unwrap_or_else(|e| panic!("{} {}", e.code().as_str(), e.message));
    assert!(
        diags.iter().all(|d| d.code().as_str() == "PLC0402"),
        "{diags:?}"
    );
    assert_eq!(r.x.len(), 4);
}
