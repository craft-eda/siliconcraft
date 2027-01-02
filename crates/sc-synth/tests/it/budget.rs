//! The slack budget of `map/budget.rs`: the one-pass proportional split at cut points.
//!
//! The property tests run on random DAGs with a fixed seed. Each rule of the budget has a mutant
//! here (an even split, a per-tag merge, rounding the wrong way) that the checks must reject.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "tests; a, q, s, l, d are the letters of the proof"
)]

use craft_bit::{Lit, NodeId};
use sc_synth::map::budget::{Point, Role, Window, budget, budget_point};
use sc_synth::map::{FS_INF, Fs};

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// A value in `lo..=hi`.
    fn range(&mut self, lo: i64, hi: i64) -> i64 {
        lo + i64::try_from(self.next() % u64::try_from(hi - lo + 1).unwrap()).unwrap()
    }
}

/// A DAG whose edges go from a lower to a higher index, with its envelope times.
struct Dag {
    window: Window,
    points: Vec<Point>,
    /// `(from, to, delay)`.
    edges: Vec<(usize, usize, Fs)>,
}

fn lit(i: usize) -> Lit {
    Lit::new(NodeId::new(u32::try_from(i + 1).unwrap()), false)
}

/// One tag: sources launch at `launch` plus a delay, sinks are captured at `capture` less a
/// margin; arrivals are longest paths and required times shortest backward paths. The capture
/// takes any value around the longest path, so the slack has both signs.
fn dag(rng: &mut Rng) -> Dag {
    let n = usize::try_from(rng.range(2, 14)).unwrap();
    let mut edges = Vec::new();
    for to in 1..n {
        for from in 0..to {
            if rng.range(0, 3) == 0 {
                edges.push((from, to, rng.range(1, 200)));
            }
        }
    }
    let launch = rng.range(0, 100);
    let mut arr = vec![0; n];
    for v in 0..n {
        let mut a = None;
        for &(f, t, d) in &edges {
            if t == v {
                a = Some(a.map_or(arr[f] + d, |x: Fs| x.max(arr[f] + d)));
            }
        }
        arr[v] = a.unwrap_or(launch + rng.range(0, 50));
    }
    let latest = *arr.iter().max().unwrap();
    let capture = latest + rng.range(-150, 400);
    let mut req = vec![0; n];
    for v in (0..n).rev() {
        let mut r = None;
        for &(f, t, d) in &edges {
            if f == v {
                r = Some(r.map_or(req[t] - d, |x: Fs| x.min(req[t] - d)));
            }
        }
        req[v] = r.unwrap_or(capture - rng.range(0, 50));
    }
    let points = (0..n)
        .map(|i| Point {
            lit: lit(i),
            arrival: arr[i],
            required: req[i],
        })
        .collect();
    Dag {
        window: Window { launch, capture },
        points,
        edges,
    }
}

type Budgeter = dyn Fn(&[Point], Window, Role) -> Vec<(Lit, Fs)>;

#[derive(Copy, Clone)]
struct Checks {
    /// Within 1 fs on the tight side of the exact value.
    exact: bool,
    /// The edge bound.
    edge: bool,
}

/// The first violated property over `cases` random DAGs.
fn violation(f: &Budgeter, checks: Checks, cases: usize) -> Option<String> {
    let mut rng = Rng(0x05EE_D0B0_D6E7);
    for case in 0..cases {
        let g = dag(&mut rng);
        for role in [Role::Arrival, Role::Required] {
            let t = f(&g.points, g.window, role);
            if !t.windows(2).all(|w| w[0].0 < w[1].0) {
                return Some(format!("case {case}: not sorted by literal"));
            }
            let at = |i: usize| t[i].1;
            // The independent rational form: t = (A * L + s * a) / L.
            let parts = |p: &Point| {
                let a = i128::from(p.arrival - g.window.launch);
                let q = i128::from(g.window.capture - p.required);
                (a, q, a + q, i128::from(p.required - p.arrival))
            };
            if checks.exact {
                for (i, p) in g.points.iter().enumerate() {
                    let (a, q, l, _) = parts(p);
                    if l == 0 {
                        if at(i) != p.arrival {
                            return Some(format!("case {case}: L = 0 moved the time"));
                        }
                        continue;
                    }
                    // Independent form: a convex mix of the launch and the capture.
                    let num = i128::from(g.window.launch) * q + i128::from(g.window.capture) * a;
                    let off = match role {
                        Role::Arrival => i128::from(at(i)) * l - num,
                        Role::Required => num - i128::from(at(i)) * l,
                    };
                    if !(0..l).contains(&off) {
                        return Some(format!(
                            "case {case} point {i} {role:?}: {} is not the exact value, off {off} of {l}",
                            at(i)
                        ));
                    }
                }
            }
            if checks.edge {
                for &(v, w, d) in &g.edges {
                    let (a, q, l, s) = parts(&g.points[v]);
                    let seg = at(w) - at(v);
                    if s >= 0 && seg < d {
                        return Some(format!(
                            "case {case} {role:?}: edge {v}->{w} delay {d} gets {seg} at slack {s}"
                        ));
                    }
                    let p = a + q + s;
                    if l > 0 && i128::from(seg + 1) * l <= i128::from(d) * p {
                        return Some(format!(
                            "case {case} {role:?}: edge {v}->{w} delay {d} gets {seg}, below the share d*P/L"
                        ));
                    }
                }
            }
        }
    }
    None
}

const ALL: Checks = Checks {
    exact: true,
    edge: true,
};

#[test]
fn budget_holds_the_properties_on_random_dags() {
    assert_eq!(violation(&budget, ALL, 500), None);
}

#[test]
fn an_even_split_per_point_breaks_the_edge_bound() {
    let even = |ps: &[Point], _: Window, role: Role| {
        let mut v: Vec<_> = ps
            .iter()
            .map(|p| {
                let s = p.required - p.arrival;
                let t = match role {
                    Role::Arrival => p.arrival + (s + 1).div_euclid(2),
                    Role::Required => p.arrival + s.div_euclid(2),
                };
                (p.lit, t)
            })
            .collect();
        v.sort_by_key(|x| x.0);
        v
    };
    let r = violation(
        &even,
        Checks {
            exact: false,
            edge: true,
        },
        500,
    );
    assert!(r.as_ref().is_some_and(|m| m.contains("edge")), "{r:?}");
}

#[test]
fn rounding_the_wrong_way_breaks_the_one_sided_bound() {
    let swapped = |ps: &[Point], w: Window, role: Role| {
        budget(
            ps,
            w,
            match role {
                Role::Arrival => Role::Required,
                Role::Required => Role::Arrival,
            },
        )
    };
    let r = violation(
        &swapped,
        Checks {
            exact: true,
            edge: false,
        },
        500,
    );
    assert!(
        r.as_ref()
            .is_some_and(|m| m.contains("not the exact value")),
        "{r:?}"
    );
}

#[test]
fn an_exact_value_off_by_one_is_rejected() {
    let late = |ps: &[Point], w: Window, role: Role| {
        budget(ps, w, role)
            .into_iter()
            .map(|(l, t)| (l, t + 1))
            .collect()
    };
    let r = violation(&late, ALL, 500);
    assert!(
        r.as_ref()
            .is_some_and(|m| m.contains("not the exact value")),
        "{r:?}"
    );
}

#[test]
fn an_input_rounded_up_and_an_output_rounded_down_lose_at_most_one_fs() {
    let mut rng = Rng(0xA11CE);
    for _ in 0..500 {
        let g = dag(&mut rng);
        let up = budget(&g.points, g.window, Role::Arrival);
        let down = budget(&g.points, g.window, Role::Required);
        for &(v, w, d) in &g.edges {
            let p = &g.points[v];
            if p.required - p.arrival >= 0 {
                assert!(down[w].1 - up[v].1 >= d - 1, "edge {v}->{w} delay {d}");
            }
        }
    }
}

const WINDOW: Window = Window {
    launch: 0,
    capture: 20,
};

/// Two tags at the points `i` and `o` of a unit with the segment `i -> o` of 2 fs: tag A with
/// capture 10 (a period) and tag B with capture 20 (a multicycle path); both launch at 0 and
/// both pass through both points.
#[test]
fn two_tags_give_a_feasible_segment_under_the_envelope() {
    // (arrival, required) per tag A, B.
    let at_i = [(2, 8), (2, 18)];
    let at_o = [(4, 10), (4, 20)];
    let envelope = |l, t: &[(Fs, Fs); 2]| Point {
        lit: l,
        arrival: t.iter().map(|x| x.0).max().unwrap(),
        required: t.iter().map(|x| x.1).min().unwrap(),
    };
    let (pi, po) = (envelope(lit(0), &at_i), envelope(lit(1), &at_o));
    let input = budget_point(&pi, WINDOW, Role::Arrival);
    let output = budget_point(&po, WINDOW, Role::Required);
    assert_eq!((input, output), (3, 5));
    assert!(output - input >= 2);

    // The mutant: a budget per tag, then the latest input and the earliest output.
    let tag = |t: &[(Fs, Fs); 2], k: usize, role| {
        let w = Window {
            launch: 0,
            capture: [10, 20][k],
        };
        budget_point(
            &Point {
                lit: lit(0),
                arrival: t[k].0,
                required: t[k].1,
            },
            w,
            role,
        )
    };
    let m_in = (0..2).map(|k| tag(&at_i, k, Role::Arrival)).max().unwrap();
    let m_out = (0..2).map(|k| tag(&at_o, k, Role::Required)).min().unwrap();
    assert!(
        m_out - m_in < 2,
        "the per-tag merge gives {} fs",
        m_out - m_in
    );
}

/// Tag A (capture 10) runs u -> w -> o and tag B (capture 20) runs v -> w -> o; v -> w takes
/// 2 fs, u -> w 1 fs, w -> o 1 fs. A maximum and minimum over the tags at each vertex is not
/// monotone along v -> w (only B reaches v, but A sets R*(w)); the tag-less pass is.
#[test]
fn the_envelope_must_come_from_a_tag_less_pass() {
    let pv = |required| Point {
        lit: lit(0),
        arrival: 2,
        required,
    };
    let pw = Point {
        lit: lit(1),
        arrival: 4,
        required: 9,
    };
    // Per-vertex minimum over the tags present: R*(v) = 17 (tag B only).
    let gap = |v: Point| {
        budget_point(&pw, WINDOW, Role::Required) - budget_point(&v, WINDOW, Role::Arrival)
    };
    assert!(gap(pv(17)) < 2, "{}", gap(pv(17)));
    // The backward minimum through the edges: R*(v) = R*(w) - 2 = 7.
    assert!(gap(pv(7)) >= 2, "{}", gap(pv(7)));
}

#[test]
fn infinite_slack_keeps_the_time_and_says_so() {
    let p = Point {
        lit: lit(0),
        arrival: 700,
        required: FS_INF,
    };
    let w = Window {
        launch: 0,
        capture: 1000,
    };
    assert!(p.is_unconstrained());
    assert_eq!(budget_point(&p, w, Role::Arrival), 700);
    assert_eq!(budget_point(&p, w, Role::Required), FS_INF);
    let q = Point {
        arrival: FS_INF,
        required: 100,
        ..p
    };
    assert!(q.is_unconstrained());
    assert_eq!(budget_point(&q, w, Role::Required), FS_INF);
    assert!(!Point { required: 900, ..p }.is_unconstrained());
}

#[test]
fn no_time_since_launch_and_none_to_capture_keeps_the_arrival() {
    let p = Point {
        lit: lit(0),
        arrival: 5,
        required: 5,
    };
    let w = Window {
        launch: 5,
        capture: 5,
    };
    assert_eq!(budget_point(&p, w, Role::Arrival), 5);
    assert_eq!(budget_point(&p, w, Role::Required), 5);
}

#[test]
fn the_slack_splits_in_proportion_to_the_time_used() {
    let w = Window {
        launch: 0,
        capture: 1000,
    };
    // a = 100, q = 300, s = 600: t = 100 + 600 * 100 / 400 = 250.
    let p = Point {
        lit: lit(0),
        arrival: 100,
        required: 700,
    };
    assert_eq!(budget_point(&p, w, Role::Arrival), 250);
    assert_eq!(budget_point(&p, w, Role::Required), 250);
    // Negative slack: a = 100, q = 100, s = -50 (capture 150): t = 100 - 50 / 2 = 75.
    let n = Point {
        lit: lit(0),
        arrival: 100,
        required: 50,
    };
    let wn = Window {
        launch: 0,
        capture: 150,
    };
    assert_eq!(budget_point(&n, wn, Role::Arrival), 75);
    // A fraction: 100 + 100 * 100 / 300 = 133.33.
    let f = Point {
        lit: lit(0),
        arrival: 100,
        required: 200,
    };
    let wf = Window {
        launch: 0,
        capture: 400,
    };
    assert_eq!(budget_point(&f, wf, Role::Arrival), 134);
    assert_eq!(budget_point(&f, wf, Role::Required), 133);
}

#[test]
fn the_budget_is_sorted_and_the_same_at_any_thread_count() {
    let mut rng = Rng(9);
    let mut g = dag(&mut rng);
    g.points.reverse();
    let out = craft_kernel::determinism_check(|| budget(&g.points, g.window, Role::Arrival));
    assert!(out.windows(2).all(|w| w[0].0 < w[1].0));
}
