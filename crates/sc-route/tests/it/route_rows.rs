//! The rows of global and detailed routing: one row per iteration with the figures the
//! iteration has, the layer detail after each row, and a stop for each way out of the loop.

#![allow(
    clippy::float_cmp,
    clippy::cast_precision_loss,
    clippy::too_many_lines,
    reason = "figures compared exactly against the report they come from"
)]

use craft_api::diag::Diagnostic;
use craft_api::live::Live;
use craft_api::live::testing::{Logged, RowLog};
use craft_api::progress::{Kind, StopClass, check_row, route_detailed_iter, route_global_iter};
use craft_kernel::Job;
use sc_route::detailed::repair::RepairStop;
use sc_route::detailed::{route, route_with};
use sc_route::router::{PatternRouter, RouterParts, WINDOW};
use sc_route::rows::{EndGuard, FinalFigures, class_of, classes};
use sc_route::{NegotiationReport, Stop};

use crate::common::{grid, pt, units};
use crate::detailed::{cheap, input, net, scatter, store_of, tech, term};
use crate::router::{Nets, hotspot_case, negotiation, one_row_case, router_with};

/// What a log holds, split.
struct Seen {
    /// The rows: iteration, limit, values.
    rows: Vec<(u64, u64, Vec<f64>)>,
    /// The stops.
    stops: Vec<String>,
    /// The details: iteration, labels, values.
    details: Vec<(u64, Vec<String>, Vec<f64>)>,
    /// Everything in order.
    order: Vec<Logged>,
}

fn seen(items: Vec<Logged>) -> Seen {
    let mut s = Seen {
        rows: Vec::new(),
        stops: Vec::new(),
        details: Vec::new(),
        order: items.clone(),
    };
    for i in items {
        match i {
            Logged::Row {
                iter,
                limit,
                values,
                ..
            } => s.rows.push((iter, limit, values)),
            Logged::Stop(c) => s.stops.push(c),
            Logged::Detail {
                iter,
                labels,
                values,
            } => s.details.push((iter, labels, values)),
        }
    }
    s
}

/// The rows, details and stops are in the order row, detail of the same iteration, ..., stop,
/// and every row fits the kind.
fn check_shape(k: &'static Kind, s: &Seen) {
    for r in &s.rows {
        assert!(check_row(k, &r.2), "{r:?}");
    }
    let n = s.order.len();
    if s.stops.is_empty() {
        assert_eq!(n, 2 * s.rows.len());
    } else {
        assert_eq!(s.stops.len(), 1, "{:?}", s.stops);
        assert!(matches!(s.order[n - 1], Logged::Stop(_)));
        assert_eq!(n, 2 * s.rows.len() + 1);
    }
    for (k, pair) in s.order.chunks(2).enumerate() {
        if let [Logged::Row { iter: a, .. }, Logged::Detail { iter: b, .. }] = pair {
            assert_eq!(a, b, "pair {k}");
        } else if pair.len() == 2 {
            panic!("a row is followed by its detail: {pair:?}");
        }
    }
}

fn global_figures(st: &sc_route::IterStat) -> Vec<f64> {
    vec![
        st.overflow as f64 / 256.0 / 1000.0,
        st.demand as f64 / 1000.0,
        st.vias as f64,
    ]
}

type Cfg = (u32, f64, u32);

fn run_global(
    mut router: PatternRouter,
    view: &Nets,
    budget: Option<u64>,
) -> (Result<NegotiationReport, Diagnostic>, Seen) {
    let log = RowLog::default();
    let r = log.record(|| {
        let live = Live::for_step(
            0,
            "g".into(),
            "route.global",
            &[],
            &[
                "iteration",
                "rip_up",
                "maze",
                "regions",
                "bulk",
                "take_out",
                "refresh",
                "search",
                "add",
                "check",
                "cost_cache",
                "plan",
                "merge",
                "scan",
                "best_copy",
            ],
            &[],
        );
        router.route_with(view, &Job::new(budget), &live)
    });
    (r, seen(log.items()))
}

/// Checks the rows of a global run against its report; true when the last row repeats an
/// iteration with the figures of the state kept.
fn check_global(g_layers: usize, cfg: Cfg, rep: &NegotiationReport, s: &Seen) -> bool {
    let k = route_global_iter();
    check_shape(k, s);
    let runs = rep.runs();
    // The first row is the estimate, with its figures.
    assert_eq!(s.rows[0].0, 0);
    assert_eq!(s.rows[0].2, global_figures(&rep.iterations[0]));
    assert!(s.rows[0].2[0] >= 0.0 && s.rows[0].2[2] > 0.0 || s.rows[0].2[2] == 0.0);
    let repeat = s.rows.len() >= 2 && s.rows[s.rows.len() - 1].0 == s.rows[s.rows.len() - 2].0;
    let own = s.rows.len() - usize::from(repeat);
    // Iteration numbers rise by one, once each.
    for (i, r) in s.rows[..own].iter().enumerate() {
        assert_eq!(r.0, i as u64, "{:?}", s.rows);
        assert_eq!(r.1, u64::from(cfg.0 + cfg.2));
        if i > 0 {
            assert_eq!(r.2, global_figures(&rep.iterations[i]), "row {i}");
        }
    }
    assert_eq!(u32::try_from(own).unwrap(), runs + 1);
    if repeat {
        // The state kept is not that of the last iteration: its figures at that iteration.
        assert!(rep.best < runs, "{rep:?}");
        assert_eq!(
            s.rows[own].2,
            global_figures(&rep.iterations[rep.best as usize])
        );
    } else {
        // Without a repeat the state kept shows in the last row.
        assert_eq!(
            global_figures(&rep.iterations[rep.best as usize]),
            global_figures(&rep.iterations[runs as usize]),
            "{rep:?}"
        );
    }
    // The layer detail: one value per layer named as the units name them, none below 0.
    let names: Vec<String> = (0..g_layers.min(12)).map(|i| format!("L{i}")).collect();
    for d in &s.details {
        assert_eq!(d.1, names);
        assert_eq!(d.2.len(), names.len());
        assert!(d.2.iter().all(|v| *v >= 0.0));
    }
    assert!(
        s.details[0].2.iter().any(|v| *v > 0.0),
        "{:?}",
        s.details[0]
    );
    // The stop names the way out.
    let code = match (rep.stop, rep.main_end, cfg.2) {
        (Stop::Clean, ..) => "clean",
        (Stop::NoNet, ..) => "no_net",
        (Stop::Bound, Some(sc_route::MainEnd::Threshold), 0) => "share",
        (Stop::Stall, ..) => "stall",
        (Stop::Bound, ..) => "limit",
    };
    assert_eq!(s.stops, [code]);
    assert!(k.stops.iter().any(|x| x.code == code));
    repeat
}

#[test]
fn global_route_rows_match_their_kind() {
    let k = route_global_iter();
    assert_eq!(k.name, "route.global.iter");
    assert_eq!(k.headline, ["overflow", "demand"]);
    assert_eq!(
        k.fields.iter().map(|f| f.name).collect::<Vec<_>>(),
        ["overflow", "demand", "vias"]
    );
    assert_eq!(k.fields[0].bad_if_above, Some(0.0));
    assert_eq!(
        (k.fields[1].shown_unit, k.fields[1].scale),
        ("m", 0.000_001)
    );
    assert!(matches!(
        k.detail,
        craft_api::progress::Detail::Bars { labels: None, .. }
    ));
    let class = |c: &str| k.stops.iter().find(|s| s.code == c).unwrap().class;
    assert_eq!(class("clean"), StopClass::Reached);
    assert_eq!(class("limit"), StopClass::GaveUp);
    assert_eq!(class("share"), StopClass::GaveUp);
    assert_eq!(class("no_net"), StopClass::GaveUp);
    assert_eq!(class("failed"), StopClass::Failed);

    let mut codes = std::collections::BTreeSet::new();
    let mut repeated = false;
    // One row of two nets that the maze takes apart: clean.
    let (g, view) = one_row_case();
    let (r, s) = run_global(router_with(&g, WINDOW, (50, 0.0, 10)), &view, None);
    let rep = r.unwrap();
    assert_eq!(rep.stop, Stop::Clean);
    assert!(s.rows[0].2[0] > 0.0, "overflow at the start: {:?}", s.rows);
    assert_eq!(s.rows.last().unwrap().2[0], 0.0);
    repeated |= check_global(g.layers(), (50, 0.0, 10), &rep, &s);
    codes.insert(s.stops[0].clone());
    // No refinement iteration and a threshold above the overflow: the estimate is the row.
    let (r, s) = run_global(router_with(&g, WINDOW, (50, 1.0, 0)), &view, None);
    let rep = r.unwrap();
    assert_eq!(s.rows.len(), 1);
    repeated |= check_global(g.layers(), (50, 1.0, 0), &rep, &s);
    codes.insert(s.stops[0].clone());
    // Tight cases that end on a bound, some on a state worse than the best.
    for (seed, nets) in [(3, 200), (5, 200), (7, 150), (9, 200), (11, 180)] {
        let (g, view) = hotspot_case(seed, nets);
        for (iterations, refine) in [2, 3, 5, 8, 12].into_iter().flat_map(|i| [(i, 3), (i, 6)]) {
            let cfg = (iterations, 0.0, refine);
            let (r, s) = run_global(router_with(&g, WINDOW, cfg), &view, None);
            let rep = r.unwrap();
            repeated |= check_global(g.layers(), cfg, &rep, &s);
            codes.insert(s.stops[0].clone());
        }
    }
    assert!(repeated, "a case must end on a state worse than the best");
    for c in ["clean", "limit", "share"] {
        assert!(codes.contains(c), "{codes:?}");
    }
}

#[test]
fn global_route_with_nets_too_large_for_a_search_stops_with_no_net() {
    let (g, view) = one_row_case();
    let mut neg = negotiation();
    neg.max_nodes = 1;
    let router = PatternRouter::new(RouterParts {
        grid: g.clone(),
        cost: Box::new(sc_route::LogisticCost::new(4.0, 1.0, 20)),
        topology: Box::new(
            sc_route::SteinerTopology::new(sc_steiner::SteinerKnobs::new(11, 0.45)).unwrap(),
        ),
        assign: Box::new(sc_route::PatternDp),
        pin_layer: -1,
        z: true,
        window: WINDOW,
        schedule: sc_route::router::Schedule::default(),
        negotiation: neg,
    });
    let (r, s) = run_global(router, &view, None);
    let rep = r.unwrap();
    assert_eq!(rep.stop, Stop::NoNet);
    assert_eq!(s.stops, ["no_net"]);
    // The idle iteration has its row, with the figures of the estimate.
    assert_eq!(s.rows.len(), 2);
    assert_eq!((s.rows[0].0, s.rows[1].0), (0, 1));
    assert_eq!(s.rows[0].2, s.rows[1].2);
    assert_eq!(rep.runs(), 1);
    check_global(g.layers(), (50, 0.0, 10), &rep, &s);
}

#[test]
fn global_route_that_fails_after_its_first_row_stops_with_failed() {
    let (g, view) = hotspot_case(7, 150);
    let (mut with_rows, mut b) = (0, 1_u64);
    while b < 4_000_000 {
        let (r, s) = run_global(router_with(&g, WINDOW, (5, 0.0, 3)), &view, Some(b));
        if r.is_err() {
            if s.rows.is_empty() {
                // Refused before the loop: no row, no stop.
                assert!(s.stops.is_empty() && s.details.is_empty(), "{:?}", s.order);
            } else {
                with_rows += 1;
                assert_eq!(s.stops, ["failed"], "budget {b}");
                assert!(matches!(s.order.last(), Some(Logged::Stop(_))));
                // Iterations rise one by one up to the failure.
                for (i, r) in s.rows.iter().enumerate() {
                    assert_eq!(r.0, i as u64);
                }
            }
        }
        b = b * 5 / 4 + 1;
    }
    assert!(with_rows > 0, "a budget must end the loop after a row");
    let k = route_global_iter();
    assert_eq!(
        k.stops.iter().find(|x| x.code == "failed").unwrap().class,
        StopClass::Failed
    );
}

#[test]
fn global_route_rows_name_the_lowest_layers_and_the_command_gives_the_note() {
    // 13 layers of free tracks and one net: 12 bars, labelled by the first 12 layers.
    let g = grid(5, 3, 13, &[]);
    let view = Nets::of(vec![vec![pt(50, 150), pt(450, 150)]]);
    let (r, s) = run_global(router_with(&g, WINDOW, (50, 0.0, 10)), &view, None);
    let rep = r.unwrap();
    assert_eq!(s.details.len(), s.rows.len());
    for d in &s.details {
        assert_eq!(d.1.len(), 12);
        assert_eq!((d.1[0].as_str(), d.1[11].as_str()), ("L0", "L11"));
        assert_eq!(d.2.len(), 12);
    }
    // The note comes from the command before the loop, not from the report at its end.
    assert!(
        rep.diagnostics(&crate::common::units(0))
            .iter()
            .all(|d| d.code().as_str() != "RTE0042")
    );
}

const DETAILED_PHASES: &[&str] = &[
    "guides",
    "track_assignment",
    "windows",
    "pieces",
    "route",
    "tidy",
    "picks",
    "swap_access",
    "repair_build",
    "check",
    "clips",
    "claim",
    "congest",
    "cut",
    "rip",
    "edit",
    "repair",
    "rebuild",
    "compact",
    "best",
    "loops",
];

/// Runs the pass and ends the loop as the command does: the figures of the routes (counted by
/// an engine of their own) after it, or `failed` when `finish` is false.
fn run_detailed(
    (i, t, fixed): (
        &sc_route::detailed::DetailedInput,
        &sc_drc::Tech,
        &[sc_drc::Shape],
    ),
    e: &sc_drc::Store,
    o: &sc_route::detailed::DetailedOptions,
    cancel_after: Option<u32>,
    finish: bool,
) -> (Result<sc_route::detailed::DetailedResult, Diagnostic>, Seen) {
    let log = RowLog::default();
    let r = log.record(|| {
        let live = Live::for_step(
            0,
            "d".into(),
            "route.detailed",
            &[],
            DETAILED_PHASES,
            &[("route", "windows")],
        );
        let units = units(3);
        let job = Job::default();
        let mut r = route_with(i, e.clone(), o, &job, &live, &units, &mut |d| {
            if cancel_after.is_some_and(|k| d.iter.iteration >= k) {
                job.cancel();
            }
        })?;
        let mut end = EndGuard::new(&live, r.repair.row_end.take());
        if finish {
            let rules: Vec<(sc_drc::Rule, u64)> =
                crate::detailed::rules_with(t, i, &r, fixed.to_vec())
                    .iter()
                    .map(|x| (x.0, 1))
                    .collect();
            let mut by_layer = vec![0_u64; i.layers.len()];
            let mut vias = 0;
            for n in &r.routes {
                for w in &n.wires {
                    by_layer[usize::from(w.layer)] +=
                        u64::from((w.a.x - w.b.x).unsigned_abs() + (w.a.y - w.b.y).unsigned_abs());
                }
                vias += n.vias.len() as u64;
            }
            end.finish(
                &units,
                &FinalFigures {
                    kinds: classes(&rules),
                    wire_dbu: by_layer.iter().sum(),
                    vias,
                    wire_by_layer: by_layer,
                },
            );
        }
        Ok(r)
    });
    (r, seen(log.items()))
}

/// The row values of an iteration of the report.
fn detailed_figures(it: &sc_route::detailed::repair::RepairIter) -> Vec<f64> {
    let mut by = [0_u64; 6];
    for &(r, n) in &it.rules {
        by[class_of(r)] += n;
    }
    let mut v = vec![it.ripped as f64, it.violations as f64];
    v.extend(by.iter().map(|&n| n as f64));
    v.push(it.wire_dbu as f64 / 1000.0);
    v.push(it.vias as f64);
    v
}

/// The options of the repair of [`scatter`]: windows of a few nets, `n` rows.
fn scattered(n: u32) -> sc_route::detailed::DetailedOptions {
    sc_route::detailed::DetailedOptions { ..cheap(n) }
}

fn shorted() -> sc_route::detailed::DetailedInput {
    input(
        1,
        vec![
            net(1, vec![term(100, 500, 0), term(1900, 500, 0)]),
            net(2, vec![term(700, 500, 0), term(1300, 500, 0)]),
        ],
    )
}

#[test]
fn detailed_route_rows_match_their_kind() {
    let k = route_detailed_iter();
    assert_eq!(k.name, "route.detailed.iter");
    assert_eq!(k.headline, ["violations", "wire"]);
    assert_eq!(
        k.fields.iter().map(|f| f.name).collect::<Vec<_>>(),
        [
            "rerouted",
            "violations",
            "short",
            "spacing",
            "min_area",
            "width",
            "enclosure",
            "other",
            "wire",
            "vias"
        ]
    );
    assert!(
        k.fields[2..8].iter().all(|f| f.group == Some("kinds")),
        "{:?}",
        k.fields
    );
    assert_eq!(k.fields[1].bad_if_above, Some(0.0));
    assert_eq!(k.fields[8].shown_unit, "m");
    // The stops are the rules of the repair, and the way a run fails.
    for s in [
        RepairStop::Clean,
        RepairStop::Iterations,
        RepairStop::Settled,
        RepairStop::Open,
        RepairStop::Cancelled,
    ] {
        assert!(k.stops.iter().any(|x| x.code == s.name()), "{s:?}");
    }
    let class = |c: &str| k.stops.iter().find(|s| s.code == c).unwrap().class;
    assert_eq!(class("clean"), StopClass::Reached);
    assert_eq!(class("iterations"), StopClass::GaveUp);
    assert_eq!(class("settled"), StopClass::Reached);
    assert_eq!(class("failed"), StopClass::Failed);

    // Shorts and spacing violations row 0 left, and the repair.
    let (i, t) = scatter();
    let e = store_of(t.clone(), Vec::new());
    let (r, s) = run_detailed((&i, &t, &[]), &e, &scattered(8), None, true);
    let r = r.unwrap();
    let rep = &r.repair;
    assert_eq!(rep.stop, RepairStop::Iterations);
    check_shape(k, &s);
    assert!(s.rows.len() >= rep.iterations.len(), "{:?}", s.rows);
    for (n, it) in rep.iterations.iter().enumerate() {
        let row = &s.rows[n];
        assert_eq!(row.0, n as u64);
        assert_eq!(row.1, 8);
        assert_eq!(row.2, detailed_figures(it), "row {n}");
    }
    // The first row is row 0: every net routed from nothing, violations left.
    assert!(s.rows[0].2[0] > 0.0, "{:?}", s.rows[0]);
    assert!(s.rows[0].2[1] > 0.0, "{:?}", s.rows[0]);
    assert!(s.rows[1].2[0] >= 1.0);
    // The last row has the violations of the kept state and the wire of the routes.
    let last = &s.rows.last().unwrap().2;
    assert_eq!(last[1], rep.iterations[rep.best as usize].violations as f64);
    let wire: i64 = r
        .routes
        .iter()
        .flat_map(|n| &n.wires)
        .map(|w| i64::from((w.a.x - w.b.x).abs() + (w.a.y - w.b.y).abs()))
        .sum();
    assert_eq!(last[8], wire as f64 / 1000.0);
    // The kinds add up to the violations in every row; the layer detail adds up to the wire.
    for (row, d) in s.rows.iter().zip(&s.details) {
        assert_eq!(row.2[2..8].iter().sum::<f64>(), row.2[1]);
        assert_eq!(d.1, ["L0", "L1", "L2"]);
        assert!((d.2.iter().sum::<f64>() - row.2[8]).abs() < 1e-9, "{d:?}");
    }
    assert_eq!(s.stops, ["iterations"]);
}

#[test]
fn detailed_route_ending_on_a_worse_state_repeats_the_kept_one_and_stops_with_iterations() {
    let (i, t) = scatter();
    let e = store_of(t.clone(), Vec::new());
    let (r, s) = run_detailed((&i, &t, &[]), &e, &scattered(20), None, true);
    let rep = r.unwrap().repair;
    assert_eq!(rep.stop, RepairStop::Iterations);
    assert!(rep.best > 0);
    check_shape(route_detailed_iter(), &s);
    assert_eq!(s.stops, ["iterations"]);
    // One row per iteration; the command's figures are those of the kept state, which an
    // extra row at the iteration of the last row brings. It keeps the `rerouted` of the last
    // row.
    let n = rep.iterations.len();
    for (j, row) in s.rows[..n].iter().enumerate() {
        assert_eq!(row.0, j as u64);
    }
    let kept = detailed_figures(&rep.iterations[rep.best as usize]);
    let last = s.rows.last().unwrap();
    assert_eq!(last.2[1..], kept[1..]);
    assert!(
        rep.best as usize + 1 < rep.iterations.len(),
        "the kept state is not that of the last row: {} of {}",
        rep.best,
        rep.iterations.len()
    );
    assert_eq!(s.rows.len(), n + 1, "the repeated end row");
    let before = &s.rows[n - 1];
    assert_eq!((last.0, last.2[0]), (before.0, before.2[0]));
}

/// The row and the detail that `finish` adds when the stored routes differ from the last row,
/// and none when they do not.
#[test]
fn finishing_the_loop_adds_a_row_only_when_the_figures_differ() {
    let i = shorted();
    let t = tech(|_| {});
    let e = store_of(t, Vec::new());
    let u = units(3);
    // The figures of the repair's last iteration, plus `(wire_dbu, vias)` more.
    let go = |(dw, dv): (u64, u64)| {
        let log = RowLog::default();
        log.record(|| {
            let live = Live::for_step(
                0,
                "d".into(),
                "route.detailed",
                &[],
                DETAILED_PHASES,
                &[("route", "windows")],
            );
            let mut r = route(&i, e.clone(), &cheap(8), &Job::default(), &live, &u).unwrap();
            let last = r.repair.iterations.last().unwrap().clone();
            assert_eq!(last.violations, 0);
            let mut end = EndGuard::new(&live, r.repair.row_end.take());
            end.finish(
                &u,
                &FinalFigures {
                    kinds: [0; 6],
                    wire_dbu: last.wire_dbu + dw,
                    vias: last.vias + dv,
                    wire_by_layer: vec![last.wire_dbu + dw, 0, 0],
                },
            );
        });
        seen(log.items())
    };
    let s = go((0, 0));
    assert_eq!(s.stops, ["clean"]);
    assert_eq!(s.order.len(), 2 * s.rows.len() + 1);
    let n = s.rows.len();
    // More wire and a via more than the repair counted: one more row at the last iteration.
    let s2 = go((2000, 1));
    assert_eq!(s2.rows.len(), n + 1);
    let (a, b) = (&s2.rows[n - 1], &s2.rows[n]);
    assert_eq!(a.0, b.0);
    assert_eq!(
        b.2[0], a.2[0],
        "the end row keeps the rerouted of the row it replaces"
    );
    assert_eq!(b.2[8], a.2[8] + 2.0);
    assert_eq!(b.2[9], a.2[9] + 1.0);
    assert_eq!(s2.details[n].2[0], b.2[8]);
    assert_eq!(s2.stops, ["clean"]);
    assert!(matches!(s2.order.last(), Some(Logged::Stop(_))));
}

/// The end row of a loop whose last round ripped nets keeps the count and has the new figures.
#[test]
fn the_end_row_keeps_the_nets_the_last_round_rerouted() {
    use sc_route::rows::RowEnd;
    let u = units(3);
    let log = RowLog::default();
    log.record(|| {
        let live = Live::for_step(
            0,
            "d".into(),
            "route.detailed",
            &[],
            DETAILED_PHASES,
            &[("route", "windows")],
        );
        let end = RowEnd {
            iter: 4,
            limit: 8,
            last: vec![7.0, 3.0, 3.0, 0.0, 0.0, 0.0, 0.0, 0.0, 10.0, 20.0],
            stop: "iterations",
        };
        end.finish(
            &live,
            &u,
            &FinalFigures {
                kinds: [1, 0, 0, 0, 0, 0],
                wire_dbu: 12_000,
                vias: 21,
                wire_by_layer: vec![12_000, 0, 0],
            },
        );
    });
    let s = seen(log.items());
    assert_eq!(s.rows.len(), 1, "{:?}", s.order);
    assert_eq!(s.rows[0].0, 4);
    assert_eq!(s.rows[0].2[0], 7.0);
    assert_eq!(s.rows[0].2[1], 1.0);
    assert_eq!(s.stops, ["iterations"]);
}

#[test]
fn detailed_route_without_a_repair_sends_no_row_and_a_cancel_stops_with_cancelled() {
    let (i, t) = scatter();
    let e = store_of(t.clone(), Vec::new());
    let (r, s) = run_detailed((&i, &t, &[]), &e, &scattered(0), None, true);
    assert_eq!(r.unwrap().repair.stop, RepairStop::Iterations);
    assert_eq!(s.rows.len(), 1, "{:?}", s.order);
    assert_eq!(s.rows[0].0, 0);
    // A cancel after row `k` ends the loop as its last row does, with `cancelled`, after the
    // rows so far (and the row of the kept state when its figures differ); a run that does not
    // end the loop stops with `failed`.
    for k in 0..3_u32 {
        let (r, s) = run_detailed((&i, &t, &[]), &e, &scattered(8), Some(k), true);
        let rep = r.unwrap().repair;
        assert_eq!(rep.stop, RepairStop::Cancelled, "cancel after row {k}");
        assert_eq!(rep.stop_iteration, k);
        assert_eq!(
            s.rows.iter().map(|r| r.0).max(),
            Some(u64::from(k)),
            "{:?}",
            s.order
        );
        assert!(s.rows.len() > k as usize, "{:?}", s.order);
        assert_eq!(s.stops, ["cancelled"], "cancel after row {k}");
        assert!(matches!(s.order.last(), Some(Logged::Stop(_))));
        let (_, s) = run_detailed((&i, &t, &[]), &e, &scattered(8), Some(k), false);
        assert_eq!(s.stops, ["failed"], "cancel after row {k}");
    }
}

#[test]
fn an_error_of_the_command_after_the_loop_stops_with_failed_not_the_rule() {
    let i = shorted();
    let t = tech(|_| {});
    let e = store_of(t.clone(), Vec::new());
    let (r, s) = run_detailed((&i, &t, &[]), &e, &cheap(8), None, false);
    assert!(r.is_ok());
    assert_eq!(s.stops, ["failed"], "{:?}", s.order);
    assert!(matches!(s.order.last(), Some(Logged::Stop(_))));
    assert_eq!(s.rows.len(), r.unwrap().repair.iterations.len());
}
