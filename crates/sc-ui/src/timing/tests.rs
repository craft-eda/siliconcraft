#![allow(
    clippy::many_single_char_names,
    clippy::too_many_lines,
    clippy::similar_names,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::bool_assert_comparison,
    clippy::default_trait_access,
    clippy::field_reassign_with_default,
    clippy::manual_assert,
    clippy::assert_is_empty,
    clippy::unnecessary_wraps,
    reason = "test fixtures"
)]

use super::path::{self, Layout, RowKind};
use super::wire::{self, Capture, Check, Figures, Launch, PathsReply, Point};
use serde_json::json;
use std::sync::Arc;

use super::*;
use crate::kit::analysis::{AnalysisState, ChipKind, Progress};
use crate::model::Connected;

const CID: &str = "c1";

fn state(kind: &str) -> StateWire {
    StateWire {
        state: kind.into(),
        ..StateWire::default()
    }
}

fn ready() -> StateWire {
    StateWire {
        version: Some(7),
        age_secs: Some(3.0),
        wire_model: Some("steiner".into()),
        ..state("ready")
    }
}

fn answer(ask: Ask, reply: Reply) -> Answer {
    Answer { ask, reply }
}

fn figures() -> Figures {
    Figures {
        wns: Some(-1284.0),
        tns: -412_906.0,
        failing: 342,
    }
}

fn summary() -> Summary {
    Summary {
        wire_model: "steiner".into(),
        corner: "tt_025C_1v80".into(),
        endpoints: 1000,
        clocks: Vec::new(),
        checks: vec![
            CheckSummary {
                check: "setup".into(),
                timed: 1000,
                total: figures(),
                histogram: Histogram {
                    width: 250.0,
                    first: -1500.0,
                    counts: vec![2, 9, 38, 131, 342, 685, 100, 80],
                },
            },
            CheckSummary {
                check: "hold".into(),
                timed: 1000,
                total: figures(),
                histogram: Histogram {
                    width: 100.0,
                    first: 0.0,
                    counts: vec![10, 20],
                },
            },
        ],
    }
}

fn rows(n: usize, from_slack: f64) -> Vec<PathRow> {
    (0..n)
        .map(|i| PathRow {
            id: i,
            startpoint: format!("a{i}/CLK"),
            endpoint: format!("b{i}/D"),
            launch_clock: Some("clk".into()),
            capture_clock: Some("clk".into()),
            edge: "rise".into(),
            slack: from_slack + i as f64,
            depth: 3,
            delay: 100.0,
        })
        .collect()
}

/// A model with a ready timer and a summary, shown at time `now`.
fn ready_model(now: f64) -> Timing {
    let mut t = Timing::new(CID);
    t.touch(now);
    let asks = t.tick(now);
    assert_eq!(asks, vec![Ask::State { cid: CID.into() }]);
    t.apply(now, CID, answer(asks[0].clone(), Reply::State(ready())));
    let asks = t.tick(now + 1.5);
    assert_eq!(asks, vec![Ask::Summary { cid: CID.into() }]);
    t.apply(now, CID, answer(asks[0].clone(), Reply::Summary(summary())));
    t
}

/// The next paths request and its offset.
fn paths_ask(t: &mut Timing, now: f64) -> (Ask, usize) {
    t.touch(now);
    let asks = t.tick(now);
    let Some(a @ Ask::Paths { skip, count, .. }) =
        asks.into_iter().find(|a| matches!(a, Ask::Paths { .. }))
    else {
        panic!("no paths request");
    };
    assert_eq!(count, PAGE);
    (a, skip)
}

/// The answer to a paths request with `n` rows: the ids start at its offset, the slack of a
/// row is `from` plus its id.
fn paths_reply(ask: &Ask, n: usize, from: f64) -> Answer {
    let Ask::Paths { skip, .. } = ask else {
        panic!("paths");
    };
    let mut paths = rows(n, from + *skip as f64);
    for (i, r) in paths.iter_mut().enumerate() {
        r.id = skip + i;
    }
    answer(
        ask.clone(),
        Reply::Paths(PathsReply {
            check: "setup".into(),
            paths,
            scanned: None,
            truncated: false,
        }),
    )
}

#[test]
fn every_server_state_gives_its_chip() {
    let mut s = state("running");
    s.step = Some("Propagating arrivals".into());
    s.elapsed_secs = Some(14.0);
    s.fraction = Some(0.614);
    s.cancellable = Some(true);
    let a = s.analysis(0.0);
    let c = a.chip();
    assert_eq!((c.kind, c.text.as_str()), (ChipKind::Run, "61%"));
    assert!(a.cancellable());
    // No fraction: the step is the text.
    s.fraction = None;
    let c = s.analysis(0.0).chip();
    assert_eq!(
        (c.kind, c.text.as_str()),
        (ChipKind::Indeterminate, "Propagating arrivals")
    );
    assert_eq!(state("not_run").analysis(0.0), AnalysisState::NotRun);
    let c = ready().analysis(0.0).chip();
    assert_eq!((c.kind, c.text.as_str()), (ChipKind::Ready, "v7 · 3 s ago"));
    let mut f = state("failed");
    f.code = Some("TIM0404".into());
    f.short = Some("no placement".into());
    f.line = Some("the design has no placed instance".into());
    let c = f.analysis(0.0).chip();
    assert_eq!((c.kind, c.text.as_str()), (ChipKind::Failed, "TIM0404"));
    let mut u = state("unavailable");
    u.short = Some("no library".into());
    let c = u.analysis(0.0).chip();
    assert_eq!((c.kind, c.text.as_str()), (ChipKind::Na, "no library"));
    let c = StateWire::not_served().analysis(0.0).chip();
    assert_eq!(c.text, "not served");
    // A state this client does not know is shown as a failure, never as a result.
    let c = state("exploded").analysis(0.0).chip();
    assert_eq!(c.kind, ChipKind::Failed);
}

#[test]
fn the_age_and_the_elapsed_time_grow_between_polls() {
    let mut s = state("running");
    s.elapsed_secs = Some(2.0);
    let AnalysisState::Running(run) = s.analysis(3.5) else {
        panic!("running");
    };
    assert!((run.elapsed_secs - 5.5).abs() < 1e-9);
    assert_eq!(run.progress, Progress::Indeterminate);
    let AnalysisState::Ready { age_secs, .. } = ready().analysis(4.0) else {
        panic!("ready");
    };
    assert!((age_secs - 7.0).abs() < 1e-9);
    // A negative or broken time since does not move it back.
    let AnalysisState::Ready { age_secs, .. } = ready().analysis(f64::NAN) else {
        panic!("ready");
    };
    assert!((age_secs - 3.0).abs() < 1e-9);
}

#[test]
fn a_running_timer_is_polled_at_a_bounded_rate() {
    let mut t = Timing::new(CID);
    let mut asked = 0;
    let mut now = 0.0;
    // 10 seconds at 60 frames a second; every request is answered in the frame it is sent.
    while now < 10.0 {
        for ask in t.tick(now) {
            asked += 1;
            t.apply(now, CID, answer(ask, Reply::State(state("running"))));
        }
        now += 1.0 / 60.0;
    }
    assert!((9..=11).contains(&asked), "{asked} polls in 10 s");
    assert!(t.needs_wake(now), "a running timer keeps the frames coming");
}

#[test]
fn a_poll_that_is_on_its_way_is_not_asked_twice_and_failures_slow_it_down() {
    let mut t = Timing::new(CID);
    let mut asked = 0;
    for frame in 0..600 {
        asked += t.tick(f64::from(frame) / 60.0).len();
    }
    assert_eq!(asked, 1, "one request in flight, no reply");
    // The server cannot be reached: 2 s, then 4 s, then 5 s at most.
    let mut t = Timing::new(CID);
    let mut times = Vec::new();
    let mut now = 0.0;
    while now < 30.0 {
        for ask in t.tick(now) {
            times.push(now);
            t.apply(now, CID, answer(ask, Reply::Down("gone".into())));
        }
        now += 0.05;
    }
    let gaps: Vec<f64> = times.windows(2).map(|w| w[1] - w[0]).collect();
    assert!(gaps.iter().all(|g| *g >= 1.95), "{gaps:?}");
    assert!(gaps.iter().all(|g| *g <= 5.1), "{gaps:?}");
    assert!(times.len() <= 10, "{times:?}");
}

#[test]
fn a_ready_timer_is_not_polled() {
    let mut t = Timing::new(CID);
    let ask = t.tick(0.0).remove(0);
    t.apply(0.0, CID, answer(ask, Reply::State(ready())));
    for frame in 1..300 {
        assert!(t.tick(f64::from(frame)).is_empty());
    }
    assert!(!t.needs_wake(300.0));
}

/// H6: a timer that has not run is polled every few seconds, so the chip follows a build another
/// client started; a ready timer is not polled.
#[test]
fn a_timer_that_has_not_run_is_polled_slowly_and_the_chip_follows_a_build_started_elsewhere() {
    let mut t = Timing::new(CID);
    let ask = t.tick(0.0).remove(0);
    t.apply(0.0, CID, answer(ask, Reply::State(state("not_run"))));
    let mut polls = Vec::new();
    let mut now = 0.0;
    while now < 21.0 {
        now += 0.25;
        for a in t.tick(now) {
            assert_eq!(a, Ask::State { cid: CID.into() });
            polls.push(now);
            t.apply(now, CID, answer(a, Reply::State(state("not_run"))));
        }
    }
    assert_eq!(polls, vec![5.0, 10.0, 15.0, 20.0]);
    // Another client started the build: the next poll sees it.
    now = 25.0;
    let a = t.tick(now).remove(0);
    t.apply(now, CID, answer(a, Reply::State(ready())));
    assert_eq!(t.state.as_ref().map(|s| s.state.as_str()), Some("ready"));
    assert!((26..60).all(|f| t.tick(f64::from(f)).is_empty()));
}

#[test]
fn the_build_starts_when_a_panel_is_shown_and_not_after_a_cancel() {
    let mut t = Timing::new(CID);
    let ask = t.tick(0.0).remove(0);
    t.apply(0.0, CID, answer(ask, Reply::State(state("not_run"))));
    // No panel: the state is known and nothing starts the build.
    assert!(t.tick(2.0).is_empty());
    t.touch(2.0);
    assert_eq!(t.tick(2.0), vec![Ask::Summary { cid: CID.into() }]);
    // The reply says it runs: the summary is not asked again, the state is polled.
    t.apply(
        2.0,
        CID,
        answer(
            Ask::Summary { cid: CID.into() },
            Reply::Pending(state("running")),
        ),
    );
    assert_eq!(t.analysis(2.0).chip().kind, ChipKind::Indeterminate);
    t.touch(3.5);
    assert_eq!(t.tick(3.5), vec![Ask::State { cid: CID.into() }]);
    // The user cancels: nothing starts it again until the user asks.
    let mut s = state("running");
    s.cancellable = Some(true);
    t.apply(
        3.5,
        CID,
        answer(Ask::State { cid: CID.into() }, Reply::State(s)),
    );
    let cancel = t.cancel().expect("a running timer can be cancelled");
    assert_eq!(cancel, Ask::Cancel { cid: CID.into() });
    t.apply(4.0, CID, answer(cancel, Reply::State(state("not_run"))));
    assert!(t.held());
    for frame in 5..60 {
        t.touch(f64::from(frame));
        assert!(
            !t.tick(f64::from(frame))
                .iter()
                .any(|a| matches!(a, Ask::Summary { .. })),
            "a cancelled build starts again at {frame}"
        );
    }
    let rerun = t.rerun().expect("rerun");
    assert_eq!(rerun, Ask::Rerun { cid: CID.into() });
    assert!(!t.held());
}

#[test]
fn a_busy_server_is_asked_again_after_a_growing_wait() {
    let mut t = ready_model(0.0);
    let (ask, _) = paths_ask(&mut t, 10.0);
    t.apply(10.0, CID, answer(ask, Reply::Busy));
    t.touch(10.5);
    assert!(t.tick(10.5).iter().all(|a| !matches!(a, Ask::Paths { .. })));
    assert!(t.needs_wake(10.5), "a frame must come to send it again");
    let (ask, _) = paths_ask(&mut t, 11.0);
    t.apply(11.0, CID, answer(ask, Reply::Busy));
    // The second refusal waits two seconds.
    t.touch(12.5);
    assert!(t.tick(12.5).iter().all(|a| !matches!(a, Ask::Paths { .. })));
    let (ask, skip) = paths_ask(&mut t, 13.0);
    assert_eq!(skip, 0);
    t.apply(13.0, CID, paths_reply(&ask, 100, -50.0));
    assert_eq!(t.rows.len(), 100);
}

#[test]
fn rows_load_in_pages_of_a_hundred_that_append() {
    let mut t = ready_model(0.0);
    let (ask, skip) = paths_ask(&mut t, 10.0);
    assert_eq!(skip, 0);
    t.apply(10.0, CID, paths_reply(&ask, 100, -50.0));
    assert!(t.more);
    // Nothing more is asked until the user opens the next page.
    t.touch(11.0);
    assert!(t.tick(11.0).iter().all(|a| !matches!(a, Ask::Paths { .. })));
    t.load_more();
    let (ask, skip) = paths_ask(&mut t, 11.0);
    assert_eq!(skip, 100, "the next page, not the first 200 again");
    t.apply(11.0, CID, paths_reply(&ask, 100, -50.0));
    assert_eq!(t.rows.len(), 200);
    assert!(t.rows.iter().enumerate().all(|(i, r)| r.id == i));
    // A second call while the page is not loaded does not skip ahead.
    t.load_more();
    t.load_more();
    let (ask, skip) = paths_ask(&mut t, 12.0);
    assert_eq!(skip, 200);
    // A short answer: there is nothing more.
    t.apply(13.0, CID, paths_reply(&ask, 50, -50.0));
    assert_eq!(t.rows.len(), 250);
    assert!(!t.more);
    t.load_more();
    t.touch(14.0);
    assert!(t.tick(14.0).iter().all(|a| !matches!(a, Ask::Paths { .. })));
}

#[test]
fn the_pages_go_past_the_thousand_rows_of_one_request() {
    let mut t = ready_model(0.0);
    let mut at = 10.0;
    for page in 0..12 {
        let (ask, skip) = paths_ask(&mut t, at);
        assert_eq!(skip, page * PAGE);
        t.apply(at, CID, paths_reply(&ask, PAGE, 0.0));
        t.load_more();
        at += 1.0;
    }
    assert_eq!(t.rows.len(), 1200);
    assert!(t.more, "a full page: there may be more");
    let (ask, skip) = paths_ask(&mut t, at);
    assert_eq!(skip, 1200);
    // A stale page (another offset than the rows loaded) is dropped.
    let mut stale = ask.clone();
    if let Ask::Paths { skip, .. } = &mut stale {
        *skip = 700;
    }
    t.apply(at, CID, paths_reply(&stale, PAGE, 0.0));
    assert_eq!(t.rows.len(), 1200);
}

#[test]
fn a_histogram_bin_filters_the_table_by_slack_range_on_the_server() {
    let h = &summary().checks[0].histogram;
    let w = bin_window(h, 4).expect("bin 4");
    assert_eq!((w.lo, w.hi, w.count, w.start), (-500.0, -250.0, 342, 180));
    assert_eq!(bin_label(&w), "-0.50 to -0.25");
    assert!(bin_window(h, 8).is_none());
    // The edge belongs to the bin that starts there.
    let b = bin_window(h, 5).expect("bin 5");
    assert_eq!(b.lo, -250.0);
    assert_eq!(bin_label(&bin_window(h, 6).unwrap()), "0.00 to 0.25");
    // The edges are whole numbers of widths, as the server made them.
    let fine = Histogram {
        width: 0.1,
        first: -0.3,
        counts: vec![1; 8],
    };
    for bin in 0..8 {
        let w = bin_window(&fine, bin).unwrap();
        let edge = (bin as f64 - 3.0) * 0.1;
        assert_eq!(w.lo, edge, "bin {bin}");
    }
    assert_eq!(bin_note(&w), "342 endpoints");

    let mut t = ready_model(0.0);
    let (ask, _) = paths_ask(&mut t, 10.0);
    t.apply(10.0, CID, paths_reply(&ask, 100, -50.0));
    assert_eq!(t.rows.len(), 100);
    t.set_bin(Some(4));
    // The table is empty until the paths of the bin come; they are asked for by their range.
    assert!(t.rows.is_empty());
    let (ask, skip) = paths_ask(&mut t, 11.0);
    assert_eq!(skip, 0);
    let Ask::Paths { filter, .. } = &ask else {
        panic!("paths");
    };
    assert_eq!(
        filter.range,
        Some(SlackRange {
            lo: -500.0,
            hi: -250.0
        })
    );
    assert_eq!(filter.names(), 0, "the range is not a name");
    let sent = wire::paths_params(Check::Setup, filter, 0, 100, false);
    assert_eq!(
        (sent["slack_min"].as_f64(), sent["slack_max"].as_f64()),
        (Some(-500.0), Some(-250.0))
    );
    t.apply(11.0, CID, paths_reply(&ask, 100, -500.0));
    assert_eq!(t.rows.len(), 100);
    assert_eq!(t.bin_window().map(|w| w.count), Some(342));
    assert_eq!(t.note(), "342 endpoints");
    // The inspector asks for a path of the same bin.
    t.select(5);
    t.touch(12.0);
    let asks = t.tick(12.0);
    let Some(Ask::Path { filter, n: 5, .. }) = asks.iter().find(|a| matches!(a, Ask::Path { .. }))
    else {
        panic!("{asks:?}");
    };
    assert_eq!(
        filter.range,
        Some(SlackRange {
            lo: -500.0,
            hi: -250.0
        })
    );
    // Lifting the bin lists every path again from the first.
    t.set_bin(None);
    assert!(t.rows.is_empty() && t.filter.range.is_none());
    let (ask, skip) = paths_ask(&mut t, 13.0);
    let Ask::Paths { filter, .. } = &ask else {
        panic!("paths");
    };
    assert_eq!((skip, filter.range), (0, None));
    // The names keep the range when they change, and the range goes with a clear.
    t.set_bin(Some(4));
    t.edit.to = "b3/D".into();
    t.apply_edit();
    assert!(t.filter.range.is_some() && t.filter.to == "b3/D");
    t.clear_filter();
    assert!(t.filter.range.is_none() && t.bin.is_none());
    // Another check has its own bins: the bin is lifted.
    t.set_bin(Some(1));
    t.set_check(Check::Hold);
    assert_eq!((t.bin, t.filter.range), (None, None));
    assert!(t.rows.is_empty());
}

#[test]
fn the_selection_walks_every_path_not_only_the_loaded_rows() {
    let mut t = ready_model(0.0);
    let (ask, _) = paths_ask(&mut t, 10.0);
    t.apply(10.0, CID, paths_reply(&ask, 100, -50.0));
    t.step(1);
    assert_eq!(t.sel_id, Some(0));
    t.step(1);
    assert_eq!(t.sel_id, Some(1));
    t.step(-5);
    assert_eq!(t.sel_id, Some(0));
    t.select(99);
    t.step(1);
    assert_eq!(t.sel_id, Some(100), "past the loaded rows");
    assert_eq!(t.pages, 2, "at the last row, the next page opens");
    // Far past the first thousand: the path is asked for with its own id.
    t.select(64_116);
    t.step(1);
    assert_eq!(t.sel_id, Some(64_117));
    t.touch(20.0);
    let asks = t.tick(20.0);
    assert!(
        asks.iter().any(|a| matches!(
            a,
            Ask::Path {
                n: 64_117,
                check: Check::Setup,
                ..
            }
        )),
        "{asks:?}"
    );
    // The server says there is no such path: the selection goes back to the last one.
    let path_ask = asks
        .into_iter()
        .find(|a| matches!(a, Ask::Path { .. }))
        .unwrap();
    t.apply(20.0, CID, answer(path_ask, Reply::Missing));
    assert_eq!(t.sel_id, Some(64_116));
    assert_eq!(t.last_id(), Some(64_116));
    t.step(1);
    t.step(1);
    assert_eq!(t.sel_id, Some(64_116), "no step past the end");
    // Up to the first.
    t.step(-100_000);
    assert_eq!(t.sel_id, Some(0));
}

#[test]
fn the_end_of_a_short_list_is_the_last_path() {
    let mut t = ready_model(0.0);
    let (ask, _) = paths_ask(&mut t, 10.0);
    t.apply(10.0, CID, paths_reply(&ask, 3, 0.0));
    assert_eq!(t.last_id(), Some(2));
    t.select(2);
    t.step(1);
    assert_eq!(t.sel_id, Some(2));
}

fn path_with_stages(stages: usize) -> PathFull {
    let mut points = Vec::new();
    let mut arrival = 800.0;
    for s in 0..stages {
        arrival += 100.0;
        points.push(Point {
            kind: "pin".into(),
            pin: format!("U{s}/Y"),
            cell: Some(format!("U{s}")),
            master: Some("nand2_1".into()),
            fanout: None,
            cap: None,
            slew: Some(120.0),
            incr: 100.0,
            arrival,
            edge: "rise".into(),
            x: Some(1000 * i32::try_from(s).unwrap()),
            y: Some(500),
            rect: None,
        });
        if s + 1 < stages {
            arrival += 10.0;
            points.push(Point {
                kind: "net".into(),
                pin: format!("n{s}"),
                cell: None,
                master: None,
                fanout: Some(2),
                cap: Some(3.5),
                slew: Some(121.0),
                incr: 10.0,
                arrival,
                edge: "rise".into(),
                x: None,
                y: None,
                rect: None,
            });
        }
    }
    let required = 25_000.0 + 850.0 - 150.0 - 100.0;
    PathFull {
        id: 0,
        check: "setup".into(),
        startpoint: "r0/CLK".into(),
        endpoint: "r1/D".into(),
        launch_clock: Some("clk".into()),
        capture_clock: Some("clk".into()),
        edge: "rise".into(),
        slack: required - arrival,
        arrival,
        required,
        depth: 3,
        delay: arrival - 800.0,
        launch: Launch {
            clock: Some("clk".into()),
            edge: "rise".into(),
            kind: "reg".into(),
            name: "r0/CLK".into(),
            cell: Some("dfxtp_2".into()),
            edge_time: 0.0,
            latency: 800.0,
            propagated: true,
            ext_delay: None,
            borrow: None,
        },
        capture: Some(Capture {
            clock: Some("clk".into()),
            edge: "rise".into(),
            kind: "reg".into(),
            name: "r1/CLK".into(),
            cell: Some("dfxtp_1".into()),
            edge_time: 25_000.0,
            latency: 850.0,
            propagated: true,
            reconvergence_pessimism: None,
            uncertainty: -150.0,
            check: "lib_setup".into(),
            check_delta: -100.0,
        }),
        points,
    }
}

#[test]
fn the_timeline_puts_launch_and_capture_on_one_axis() {
    let p = path_with_stages(3);
    let tl = path::timeline(&p, Some(2)).expect("a timeline");
    // The latency first, then one bar per delay, each starting where the one before ended.
    assert_eq!((tl.launch[0].t0, tl.launch[0].t1), (0.0, 800.0));
    for w in tl.launch.windows(2) {
        assert!((w[1].t0 - w[0].t1).abs() < 1e-9, "{w:?}");
    }
    assert_eq!(tl.launch.len(), 1 + p.points.len());
    assert_eq!(tl.launch.last().unwrap().t1, p.arrival);
    assert_eq!(tl.period, Some((0.0, 25_000.0)));
    assert_eq!(tl.capture_latency, Some((25_000.0, 25_850.0)));
    assert!(tl.slack > 0.0);
    assert_eq!(tl.result.0, tl.arrival);
    assert_eq!(tl.result.1, tl.required);
    assert!(tl.tmax >= 25_850.0);
    // Exactly the selected point is outlined.
    let sel: Vec<_> = tl.launch.iter().filter(|s| s.sel).collect();
    assert_eq!(sel.len(), 1);
    assert_eq!(sel[0].point, Some(2));
    // The axis maps the ends to the ends and stays inside them.
    assert_eq!(crate::kit::axis::axis_x(0.0, tl.tmax, 58.0, 550.0), 58.0);
    assert_eq!(
        crate::kit::axis::axis_x(tl.tmax, tl.tmax, 58.0, 550.0),
        550.0
    );
    assert_eq!(
        crate::kit::axis::axis_x(tl.tmax * 2.0, tl.tmax, 58.0, 550.0),
        550.0
    );
    assert!((crate::kit::axis::axis_x(tl.tmax / 2.0, tl.tmax, 0.0, 100.0) - 50.0).abs() < 1e-4);
    // Ticks are round multiples inside the axis.
    assert!(tl.ticks.len() >= 2 && tl.ticks.len() <= 9, "{:?}", tl.ticks);
    assert_eq!(tl.ticks[0], 0.0);
    assert!(tl.ticks.iter().all(|t| *t <= tl.tmax + 1e-6));
    let step = tl.ticks[1] - tl.ticks[0];
    assert!(
        tl.ticks
            .windows(2)
            .all(|w| ((w[1] - w[0]) - step).abs() < 1e-6)
    );
    // A failing path draws its result bar from the arrival to the required time.
    let mut late = p.clone();
    late.arrival = late.required + 1284.0;
    late.slack = -1284.0;
    let tl = path::timeline(&late, None).expect("a timeline");
    assert_eq!(tl.result, (late.required, late.arrival));
    assert!(tl.tmax >= late.arrival);
    // No capture side: no period bar.
    late.capture = None;
    let tl = path::timeline(&late, None).expect("a timeline");
    assert_eq!((tl.period, tl.capture_latency), (None, None));
    assert!(
        path::timeline(
            &PathFull {
                points: Vec::new(),
                ..p
            },
            None
        )
        .is_none()
    );
}

#[test]
fn the_timeline_is_a_function_of_the_path_and_the_point_moves_only_the_marker() {
    let mut p = path_with_stages(4);
    // A point that adds nothing (an input pin) is still a bar: it must not appear and vanish.
    p.points[2].incr = 0.0;
    let base = path::timeline(&p, None).expect("a timeline");
    for sel in 0..p.points.len() {
        let tl = path::timeline(&p, Some(sel)).expect("a timeline");
        assert_eq!(tl.launch.len(), base.launch.len(), "selected {sel}");
        let same = |a: &crate::kit::timeline::Seg, b: &crate::kit::timeline::Seg| {
            (a.t0, a.t1, a.kind, a.point) == (b.t0, b.t1, b.kind, b.point)
        };
        assert!(
            tl.launch.iter().zip(&base.launch).all(|(a, b)| same(a, b)),
            "selected {sel}"
        );
        assert_eq!(tl.tmax, base.tmax);
        assert_eq!(tl.ticks, base.ticks);
        assert_eq!(
            (tl.period, tl.capture_latency, tl.result),
            (base.period, base.capture_latency, base.result)
        );
        // Only the flag of the selected point moves.
        let flagged: Vec<_> = tl
            .launch
            .iter()
            .filter(|s| s.sel)
            .map(|s| s.point)
            .collect();
        assert_eq!(flagged, vec![Some(sel)]);
    }
}

#[test]
fn the_profile_bar_spans_the_increment() {
    assert_eq!(path::profile_span(500.0, 100.0, 1000.0), Some((0.4, 0.5)));
    // A negative increment is a bar the other way round.
    assert_eq!(path::profile_span(500.0, -100.0, 1000.0), Some((0.5, 0.6)));
    assert_eq!(path::profile_span(5000.0, 100.0, 1000.0), Some((1.0, 1.0)));
    assert_eq!(path::profile_span(500.0, 100.0, 0.0), None);
}

#[test]
fn a_long_path_folds_its_middle_into_one_row() {
    let p = path_with_stages(40);
    let all = path::rows(
        &p,
        Layout {
            open_middle: true,
            ..Layout::default()
        },
    );
    let folded = path::rows(&p, Layout::default());
    let pins = |rows: &[path::Row]| {
        rows.iter()
            .filter(|r| r.kind == RowKind::Pin && r.stage.is_some())
            .count()
    };
    assert_eq!(pins(&all), 40);
    let more: Vec<_> = folded.iter().filter(|r| r.kind == RowKind::More).collect();
    assert_eq!(more.len(), 1);
    assert_eq!(more[0].point, "stages 4 to 37 · 68 points");
    // The three first and the three last stages stay, the sum of the increments is kept.
    assert_eq!(pins(&folded), 6);
    let hidden: f64 = p.points
        [path::stages(&p.points, 0)[3].start..path::stages(&p.points, 0)[36].end]
        .iter()
        .map(|q| q.incr)
        .sum();
    assert_eq!(more[0].incr, Some(hidden));
    assert_eq!(more[0].path, Some(p.points[p.points.len() - 6].arrival));
    // A short path is never folded.
    let short = path_with_stages(path::COLLAPSE_OVER);
    assert!(
        path::rows(&short, Layout::default())
            .iter()
            .all(|r| r.kind != RowKind::More)
    );
    // The stage of the selected point stays, and the fold splits in two around it.
    let sel = path::stages(&p.points, 0)[20].start;
    let split = path::rows(
        &p,
        Layout {
            selected: Some(sel),
            ..Layout::default()
        },
    );
    assert_eq!(split.iter().filter(|r| r.kind == RowKind::More).count(), 2);
    assert!(split.iter().any(|r| r.index == Some(sel)));
    // A folded section has only its header.
    let mut folded_sections = Layout::default();
    folded_sections.folded[path::Sec::Data.index()] = true;
    let rows = path::rows(&p, folded_sections);
    assert!(
        rows.iter()
            .all(|r| r.kind != RowKind::Pin || r.stage.is_none())
    );
}

#[test]
fn the_capture_rows_say_n_a_for_a_pessimism_the_timer_does_not_remove() {
    let p = path_with_stages(2);
    let rows = path::rows(&p, Layout::default());
    let r = rows
        .iter()
        .find(|r| r.point == "clock reconvergence pessimism")
        .expect("the row");
    assert_eq!(r.incr_text(), "n/a");
    let mut with = p.clone();
    with.capture.as_mut().unwrap().reconvergence_pessimism = Some(60.0);
    let rows = path::rows(&with, Layout::default());
    let r = rows
        .iter()
        .find(|r| r.point == "clock reconvergence pessimism")
        .unwrap();
    assert_eq!(r.incr_text(), "+0.060");
    // The uncertainty and the check have their own rows; the required time closes the section.
    let names: Vec<&str> = rows.iter().map(|r| r.point.as_str()).collect();
    assert!(names.contains(&"clock uncertainty"));
    assert!(names.contains(&"library setup time"));
    // Result: the slack of a failing path is VIOLATED.
    let mut late = p;
    late.slack = -1284.0;
    let rows = path::rows(&late, Layout::default());
    let last = rows.last().unwrap();
    assert_eq!(
        (last.kind, last.point.as_str()),
        (RowKind::Violated, "slack (VIOLATED)")
    );
    assert_eq!(last.path, Some(-1284.0));
}

#[test]
fn copy_as_text_writes_the_header_and_the_table() {
    let mut p = path_with_stages(2);
    p.slack = -1284.0;
    let text = path::path_text(&p);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], "Startpoint: r0/CLK (rising edge, clk)");
    assert_eq!(lines[1], "Endpoint: r1/D (rising edge, clk)");
    assert_eq!(lines[2], "Path group: clk");
    assert_eq!(lines[3], "Check: Setup (max delay)");
    assert_eq!(lines[4], "");
    assert!(
        lines[5].starts_with("Point") && lines[5].ends_with("Path"),
        "{}",
        lines[5]
    );
    assert_eq!(lines[6], "Launch clock");
    assert!(
        lines[7].starts_with("clock clk (rising edge)"),
        "{}",
        lines[7]
    );
    assert!(text.contains("\nData path\n"));
    assert!(text.contains("\nCapture clock\n"));
    // The net row and a pin row carry their numbers.
    let pin = lines
        .iter()
        .find(|l| l.starts_with("U0/Y"))
        .expect("pin row");
    assert!(
        pin.contains("nand2_1")
            && pin.contains("0.120")
            && pin.contains("0.100")
            && pin.ends_with(" r"),
        "{pin}"
    );
    let net = lines
        .iter()
        .find(|l| l.starts_with("n0 "))
        .expect("net row");
    assert!(
        net.contains("net") && net.contains("3.500") && net.contains("0.010"),
        "{net}"
    );
    assert!(text.contains("clock reconvergence pessimism"));
    assert!(text.contains("n/a"));
    assert!(text.trim_end().ends_with("slack (VIOLATED)                                                                       -1.284")
        || text.trim_end().lines().last().unwrap().contains("slack (VIOLATED)")
            && text.trim_end().ends_with("-1.284"));
    // Nothing is folded in the text, however long the path.
    let long = path::path_text(&path_with_stages(40));
    assert!(!long.contains("stages 4 to"));
    assert_eq!(long.matches("/Y").count(), 40);
    // No line ends in a blank.
    assert!(text.lines().all(|l| l == l.trim_end()));
}

#[test]
fn an_answer_for_another_content_id_is_dropped() {
    let mut t = ready_model(0.0);
    let (ask, _) = paths_ask(&mut t, 10.0);
    // The right answer to the wrong view: nothing changes.
    let mut other = ask.clone();
    if let Ask::Paths { cid, .. } = &mut other {
        *cid = "c2".into();
    }
    t.apply(10.0, CID, paths_reply(&other, 100, 0.0));
    assert!(t.rows.is_empty());
    // The answer of this view, but the view on screen is another one.
    t.apply(10.0, "c2", paths_reply(&ask, 100, 0.0));
    assert!(t.rows.is_empty());
    // A state of an old view does not turn a ready timer into anything else.
    t.apply(
        10.0,
        CID,
        answer(
            Ask::State { cid: "c0".into() },
            Reply::State(state("failed")),
        ),
    );
    assert_eq!(t.analysis(10.0).chip().kind, ChipKind::Ready);
    // The right one is taken.
    t.apply(10.0, CID, paths_reply(&ask, 100, 0.0));
    assert_eq!(t.rows.len(), 100);
}

#[test]
fn an_answer_for_other_names_or_another_check_is_dropped() {
    let mut t = ready_model(0.0);
    let (ask, _) = paths_ask(&mut t, 10.0);
    // The user changes the check while the request is on its way.
    t.set_check(Check::Hold);
    t.apply(10.0, CID, paths_reply(&ask, 100, 0.0));
    assert!(t.rows.is_empty(), "a setup table under the hold check");
    assert!(t.rows_key.is_none());
    // The same for the names.
    let mut t = ready_model(0.0);
    let (ask, _) = paths_ask(&mut t, 10.0);
    t.edit.to = "r1/D".into();
    t.apply_edit();
    t.apply(10.0, CID, paths_reply(&ask, 100, 0.0));
    assert!(t.rows.is_empty());
    let (ask2, _) = paths_ask(&mut t, 11.0);
    let Ask::Paths { filter, .. } = &ask2 else {
        panic!("paths");
    };
    assert_eq!(filter.to, "r1/D");
    t.apply(11.0, CID, paths_reply(&ask2, 3, 0.0));
    assert_eq!(t.rows.len(), 3);
    // A path of rows that are gone is dropped too.
    t.select(1);
    t.touch(12.0);
    let asks = t.tick(12.0);
    let path_ask = asks
        .iter()
        .find(|a| matches!(a, Ask::Path { .. }))
        .cloned()
        .expect("path ask");
    t.edit.to.clear();
    t.apply_edit();
    t.apply(
        12.0,
        CID,
        answer(path_ask, Reply::Path(Box::new(path_with_stages(2)))),
    );
    assert!(t.path.is_none());
}

#[test]
fn a_new_content_id_starts_the_timing_views_over() {
    let mut t = ready_model(0.0);
    let (ask, _) = paths_ask(&mut t, 10.0);
    t.apply(10.0, CID, paths_reply(&ask, 100, 0.0));
    t.select(3);
    t.check = Check::Hold;
    t.sync_cid(CID);
    assert_eq!(t.rows.len(), 100, "the same content id keeps its rows");
    t.sync_cid("c2");
    assert!(t.rows.is_empty() && t.summary.is_none() && t.sel_id.is_none() && t.path.is_none());
    assert!(t.state.is_none());
    // The user's choices stay.
    assert_eq!(t.check, Check::Hold);
    // The old view's answers no longer count.
    t.apply(11.0, "c2", paths_reply(&ask, 100, 0.0));
    assert!(t.rows.is_empty());
}

#[test]
fn a_failed_request_is_not_asked_again_until_something_changes() {
    let mut t = ready_model(0.0);
    let (ask, _) = paths_ask(&mut t, 10.0);
    t.apply(
        10.0,
        CID,
        answer(ask, Reply::Failed("400 invalid_params: TIM0702".into())),
    );
    assert_eq!(t.list_failure(), Some("400 invalid_params: TIM0702"));
    for frame in 11..40 {
        t.touch(f64::from(frame));
        assert!(
            t.tick(f64::from(frame))
                .iter()
                .all(|a| !matches!(a, Ask::Paths { .. }))
        );
    }
    t.edit.from = "other".into();
    t.apply_edit();
    assert!(t.list_failure().is_none());
    t.touch(41.0);
    assert!(t.tick(41.0).iter().any(|a| matches!(a, Ask::Paths { .. })));
}

#[test]
fn an_old_server_without_timing_is_shown_as_not_served() {
    let mut t = Timing::new(CID);
    let ask = t.tick(0.0).remove(0);
    t.apply(0.0, CID, answer(ask, Reply::Missing));
    let c = t.analysis(0.0).chip();
    assert_eq!((c.kind, c.text.as_str()), (ChipKind::Na, "not served"));
    assert!(
        t.tick(100.0).is_empty(),
        "no polling of a server without the route"
    );
}

#[test]
fn the_table_note_says_what_a_search_walked() {
    assert_eq!(list_note(1, false, None, false), "1 path");
    assert_eq!(
        list_note(1207, true, None, false),
        "1\u{202F}207 paths so far"
    );
    assert_eq!(
        list_note(3, false, Some(2000), true),
        "3 paths, scanned 2\u{202F}000 paths (limit reached, a match may be missing)"
    );
    assert_eq!(
        list_note(3, false, Some(40), false),
        "3 paths, scanned 40 paths"
    );
}

#[test]
fn numbers_are_written_like_the_mock_up() {
    assert_eq!(path::ns(-1284.0), "-1.284");
    assert_eq!(path::ns(-0.2), "0.000");
    assert_eq!(path::ns(25_000.0), "25.000");
    assert_eq!(path::group(1207), "1\u{202F}207");
    assert_eq!(path::group(18_412), "18\u{202F}412");
    assert_eq!(path::group(7), "7");
    assert_eq!(path::group(1_000_000), "1\u{202F}000\u{202F}000");
}

#[test]
fn round_steps_and_ticks() {
    assert_eq!(crate::kit::axis::nice_step(27.5, 8), 5.0);
    assert_eq!(crate::kit::axis::nice_step(1.0, 4), 0.5);
    assert_eq!(crate::kit::axis::nice_step(1600.0, 4), 500.0);
    assert_eq!(crate::kit::axis::nice_step(0.0, 4), 1.0);
    assert_eq!(
        crate::kit::axis::tick_positions(10.0, 5.0),
        vec![0.0, 5.0, 10.0]
    );
    assert_eq!(crate::kit::axis::tick_positions(f64::NAN, 5.0), vec![0.0]);
}

#[test]
fn zoom_to_path_fits_the_placed_pins() {
    let p = path_with_stages(3);
    let b = path::bbox(&p.points).expect("a box");
    assert_eq!(b, [0, 500, 2000, 500]);
    let cam = path::fit_box(b, 800.0, 600.0);
    assert_eq!(cam.center, [1000.0, 500.0]);
    // The box (at least 2000 DBU) fits with a margin.
    assert!(
        (cam.scale - 600.0 * 0.8 / 2000.0).abs() < 1e-9,
        "the shorter side limits"
    );
    // Pins without a place are not on the line.
    let mut q = p;
    q.points[0].x = None;
    assert_eq!(path::trace(&q.points).len(), 2);
    assert!(path::bbox(&[]).is_none());
    // The nearest point within the radius, by screen distance.
    let trace = path::trace(&path_with_stages(3).points);
    let to_screen = |p: [i32; 2]| [p[0] as f32 / 10.0, p[1] as f32 / 10.0];
    assert_eq!(
        path::nearest_point(&trace, [101.0, 51.0], 5.0, to_screen),
        Some(2)
    );
    assert_eq!(
        path::nearest_point(&trace, [150.0, 150.0], 5.0, to_screen),
        None
    );
}

#[test]
fn the_path_filter_is_sent_as_parameters_of_the_command_and_only_when_set() {
    let f = PathFilter {
        from: "a/b[3]".into(),
        to: "x y".into(),
        ..PathFilter::default()
    };
    // A window of the table: rows without points, from `skip`.
    let sent = wire::paths_params(Check::Hold, &f, 200, 100, false);
    assert_eq!(
        sent,
        json!({"check": "hold", "skip": 200, "count": 100, "points": false, "detail": false,
               "from": "a/b[3]", "endpoint": "x y"})
    );
    // One path: the window of one, with the points and their places.
    let sent = wire::paths_params(Check::Setup, &PathFilter::default(), 7, 1, true);
    assert_eq!(
        sent,
        json!({"check": "setup", "skip": 7, "count": 1, "points": true, "detail": true})
    );
    assert_eq!(f.names(), 2);
}

#[test]
fn the_answer_of_timing_paths_is_read_into_the_rows_and_the_path_of_the_panels() {
    // A row: no points; the number of nets and the delay are the command's.
    let raw: wire::PathsRaw = serde_json::from_value(json!({
        "check": "setup",
        "paths": [{
            "check": "setup", "endpoint": "f0/D", "edge": "fall", "tag": 2, "slack": -12.5,
            "arrival": 318.5, "required": 306.0,
            "launch": {"clock": "clk", "edge": "rise", "kind": "register", "start": "f1/CLK",
                       "name": "f1", "cell": "dff", "clock_time": 0.0, "latency": 18.5,
                       "ext_delay": null, "borrow": null},
            "capture": {"clock": "clk2", "edge": "rise", "kind": "flop", "name": "f0",
                        "cell": "dff", "check": "lib_setup", "edge_time": 1000.0, "latency": 0.0,
                        "check_delta": -117.2, "uncertainty_delta": -25.0},
            "points": [], "estimated_macros": [], "depth": 3, "delay": 300.0
        }],
        "scanned": 9, "truncated": true
    }))
    .unwrap();
    let rows = raw.rows(40);
    assert_eq!((rows.scanned, rows.truncated), (Some(9), true));
    let r = &rows.paths[0];
    assert_eq!((r.id, r.depth, r.delay), (40, 3, 300.0));
    assert_eq!(r.startpoint, "f1/CLK");
    assert_eq!(r.launch_clock.as_deref(), Some("clk"));
    assert_eq!(r.capture_clock.as_deref(), Some("clk2"));
    // One path in full: the instance of a pin is the `inst` of the point.
    let raw: wire::PathsRaw = serde_json::from_value(json!({
        "check": "setup",
        "paths": [{
            "check": "setup", "endpoint": "f0/D", "edge": "rise", "slack": 1.0, "arrival": 10.0,
            "required": 11.0, "depth": 1, "delay": 10.0,
            "launch": {"clock": null, "edge": "rise", "kind": "input_port", "start": "a",
                       "name": "a", "cell": null, "clock_time": 0.0, "latency": 0.0,
                       "ext_delay": null, "borrow": null, "propagated": true},
            "capture": {"clock": null, "edge": "rise", "kind": "flop", "name": "f0", "cell": null,
                        "check": "lib_setup", "edge_time": 0.0, "latency": 0.0,
                        "check_delta": 0.0, "uncertainty_delta": -25.0, "propagated": false},
            "points": [
                {"kind": "pin", "name": "u1/X", "cell": "buf", "fanout": null, "cap": null,
                 "slew": null, "incr": 0.0, "at": 5.0, "edge": "rise", "inst": "u1", "x": 10,
                 "y": 20, "rect": [0, 0, 100, 200]},
                {"kind": "net", "name": "n1", "cell": null, "fanout": 1, "cap": 1.0,
                 "slew": 2.0, "incr": 0.0, "at": 5.0, "edge": "rise"}
            ]
        }]
    }))
    .unwrap();
    let p = raw.full(7).unwrap();
    assert_eq!((p.id, p.depth, p.delay), (7, 1, 10.0));
    assert!(p.launch.propagated && !p.capture.as_ref().unwrap().propagated);
    assert_eq!(p.capture.as_ref().unwrap().uncertainty, -25.0);
    assert_eq!(p.capture.as_ref().unwrap().reconvergence_pessimism, None);
    let q = &p.points[0];
    assert_eq!(
        (q.pin.as_str(), q.cell.as_deref(), q.master.as_deref()),
        ("u1/X", Some("u1"), Some("buf"))
    );
    assert_eq!(
        (q.x, q.y, q.rect),
        (Some(10), Some(20), Some([0, 0, 100, 200]))
    );
    assert_eq!(p.points[1].cell, None);
    // An empty window is no path.
    let none: wire::PathsRaw =
        serde_json::from_value(json!({"check": "setup", "paths": []})).unwrap();
    assert!(none.full(3).is_none());
    // A field the command always gives is not made up when it is missing.
    let missing = serde_json::from_value::<wire::PathsRaw>(json!({"check": "setup", "paths": [{
        "check": "setup", "endpoint": "e", "edge": "rise", "slack": 1.0, "arrival": 1.0,
        "required": 1.0, "depth": 0,
        "launch": {"clock": null, "edge": "rise", "kind": "register", "start": "s", "name": "s",
                   "cell": null, "clock_time": 0.0, "latency": 0.0, "ext_delay": null,
                   "borrow": null}
    }]}));
    assert!(missing.is_err(), "no delay is an error");
}

#[test]
fn a_busy_server_gives_the_summary_again_after_a_wait() {
    let mut t = Timing::new(CID);
    t.touch(0.0);
    let asks = t.tick(0.0);
    t.apply(0.0, CID, answer(asks[0].clone(), Reply::State(ready())));
    let asks = t.tick(1.5);
    assert_eq!(asks, vec![Ask::Summary { cid: CID.into() }]);
    // A refusal shows nothing and is not an error.
    t.apply(1.5, CID, answer(asks[0].clone(), Reply::Busy));
    assert!(t.error.is_none());
    t.touch(2.0);
    assert!(
        t.tick(2.0)
            .iter()
            .all(|a| !matches!(a, Ask::Summary { .. })),
        "the summary waits"
    );
    assert!(t.needs_wake(2.0), "a frame must come to ask again");
    // After the wait it is asked again, and the answer is shown.
    t.touch(4.0);
    let asks: Vec<Ask> = t
        .tick(4.0)
        .into_iter()
        .filter(|a| matches!(a, Ask::Summary { .. }))
        .collect();
    assert_eq!(asks, vec![Ask::Summary { cid: CID.into() }]);
    t.apply(4.0, CID, answer(asks[0].clone(), Reply::Summary(summary())));
    assert!(t.summary.is_some());
}

/// A path the way the server gives it: the clock pin of the launch register first.
fn path_from_register(stages: usize) -> PathFull {
    let mut p = path_with_stages(stages);
    p.points.insert(
        0,
        Point {
            kind: "pin".into(),
            pin: "r0/CLK".into(),
            cell: Some("r0".into()),
            master: Some("dfxtp_2".into()),
            fanout: None,
            cap: None,
            slew: Some(0.0),
            incr: 0.0,
            arrival: 800.0,
            edge: "rise".into(),
            x: Some(-500),
            y: Some(500),
            rect: None,
        },
    );
    p.launch.name = "r0".into();
    p
}

#[test]
fn the_clock_pin_of_the_launch_register_is_in_the_launch_section() {
    let p = path_from_register(3);
    let rows = path::rows(&p, Layout::default());
    let launch_pin = rows
        .iter()
        .find(|r| r.kind == RowKind::Pin && r.point == "r0/CLK")
        .expect("the launch pin");
    assert_eq!(launch_pin.stage, None);
    assert_eq!(launch_pin.path, Some(800.0));
    let data: Vec<_> = rows
        .iter()
        .filter(|r| r.kind == RowKind::Pin && r.stage.is_some())
        .collect();
    // Stage 1 is the first pin after it.
    assert_eq!(data.len(), 3);
    assert_eq!((data[0].stage, data[0].point.as_str()), (Some(1), "U0/Y"));
    assert_eq!(path::stage_of(&p, 0), None);
    assert_eq!(path::stage_of(&p, 1), Some(0));
    // The launch pin is on the layout line, and nothing is listed twice.
    assert_eq!(path::trace(&p.points).len(), 4);
    assert_eq!(rows.iter().filter(|r| r.point == "r0/CLK").count(), 1);
}

#[test]
fn the_panels_and_the_canvas_draw_every_state_without_panicking() {
    use sc_server::testing::{options, run_dir, start, write_checkpoint};
    let dir = tempfile::tempdir().unwrap();
    let ck = write_checkpoint(dir.path());
    let run = run_dir(dir.path(), "run");
    let running = start(&options(&ck, &run));
    let repaint: Arc<dyn Fn() + Send + Sync> = crate::testwait::repaint();
    let session =
        crate::session::Session::open_socket(&running.sock, Arc::clone(&repaint)).unwrap();
    let mut c = Connected::new(session, repaint);
    let cid = c.cid();
    c.timing = Timing::new(&cid);
    let ctx = egui::Context::default();
    let draw = |c: &mut Connected, w: f32| {
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(w, 700.0),
        ));
        let out = ctx.run_ui(input, |ui| {
            for panel in 0..3 {
                ui.push_id(panel, |ui| match panel {
                    0 => view::paths_panel(ui, c),
                    1 => view::inspector_panel(ui, c),
                    _ => view::histogram_panel(ui, c),
                });
            }
            let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(w, 600.0));
            let style = crate::view_style::overlay_style(ui.ctx());
            let painter = ui.painter().clone();
            view::under(&painter, rect, c, &style);
            view::over(&painter, rect, c, style);
        });
        out.drop_without_applying_deltas();
    };
    // Nothing known, then every state the server can report.
    draw(&mut c, 900.0);
    for kind in ["not_run", "running", "failed", "unavailable", "exploded"] {
        c.timing.state = Some(state(kind));
        draw(&mut c, 900.0);
    }
    // A ready timer with a summary, rows, a path with its middle folded, a selected point.
    c.timing.state = Some(ready());
    c.timing.summary = Some(summary());
    c.timing.rows = rows(30, -2000.0);
    c.timing.sel_id = Some(2);
    c.timing.path = Some(path_from_register(40));
    c.timing.point = Some(7);
    c.timing.touch(0.0);
    for w in [260.0, 520.0, 900.0] {
        draw(&mut c, w);
    }
    // Hold, a bin selected, an empty histogram, a path without a capture side and with no place.
    c.timing.set_check(Check::Hold);
    c.timing.set_bin(Some(1));
    set_path_shown(&mut c, true);
    draw(&mut c, 900.0);
    let mut hollow = path_from_register(2);
    hollow.capture = None;
    for q in &mut hollow.points {
        q.x = None;
        q.y = None;
    }
    c.timing.path = Some(hollow);
    c.timing.point = None;
    c.timing.summary.as_mut().unwrap().checks[1]
        .histogram
        .counts
        .clear();
    draw(&mut c, 900.0);
    c.timing.path = Some(PathFull {
        points: Vec::new(),
        ..path_with_stages(1)
    });
    draw(&mut c, 900.0);
    // Folded sections and the opened middle.
    c.timing.path = Some(path_from_register(40));
    c.timing.layout.folded = [true; 4];
    draw(&mut c, 900.0);
    c.timing.layout = Layout {
        open_middle: true,
        ..Layout::default()
    };
    draw(&mut c, 900.0);
}

/// A path whose cells have boxes: the launch register and three gates in a row.
fn path_with_boxes() -> PathFull {
    let mut p = path_from_register(3);
    for q in &mut p.points {
        if let (Some(x), Some(y)) = (q.x, q.y) {
            q.rect = Some([x - 400, y - 300, x + 400, y + 300]);
        }
    }
    p
}

fn screen(dbu: [i32; 2]) -> egui::Pos2 {
    egui::pos2(dbu[0] as f32 / 10.0, dbu[1] as f32 / 10.0)
}

fn screen_box(b: [i32; 4]) -> Option<egui::Rect> {
    Some(egui::Rect::from_min_max(
        screen([b[0], b[1]]),
        screen([b[2], b[3]]),
    ))
}

#[test]
fn the_canvas_plan_has_the_line_the_cell_boxes_and_the_labels() {
    let view = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(400.0, 300.0));
    let mut p = path_with_boxes();
    // Select the second gate (point 3: after r0/CLK, U0/Y, n0).
    let plan = path::plan(&p, Some(3), view, screen, screen_box);
    // The line goes through the four placed pins in order; the nets have no place.
    assert_eq!(
        plan.line,
        vec![
            egui::pos2(-50.0, 50.0),
            egui::pos2(0.0, 50.0),
            egui::pos2(100.0, 50.0),
            egui::pos2(200.0, 50.0)
        ]
    );
    // One box per cell, none twice, none for a mark.
    assert_eq!(plan.boxes.len(), 4);
    assert_eq!(
        plan.boxes[1],
        egui::Rect::from_min_max(egui::pos2(-40.0, 20.0), egui::pos2(40.0, 80.0))
    );
    assert!(plan.marks.is_empty());
    // The ends are labelled with their cell and the stage; the launch pin is off the view.
    assert_eq!(plan.labels.len(), 2, "{:?}", plan.labels);
    assert_eq!(plan.labels[0].1, "3  U2  capture");
    assert_eq!(plan.labels[0].0, egui::pos2(200.0, 50.0));
    // The selected point has its outline and its label.
    assert_eq!(plan.selected, Some(egui::pos2(100.0, 50.0)));
    assert_eq!(plan.labels[1].1, "2  U1/Y");
    // A cell without a box is marked at its pin; a box that is off screen is dropped.
    p.points[1].rect = None;
    let plan = path::plan(&p, None, view, screen, |b| {
        (b[0] > 0).then(|| screen_box(b)).flatten()
    });
    assert_eq!(plan.marks, vec![egui::pos2(0.0, 50.0)]);
    assert_eq!(plan.boxes.len(), 2);
    assert_eq!(plan.selected, None);
    // Two pins of one cell give one box.
    let mut q = path_with_boxes();
    let again = q.points[1].clone();
    q.points.insert(2, again);
    assert_eq!(
        path::plan(&q, None, view, screen, screen_box).boxes.len(),
        4
    );
    // A path with no placed pin draws nothing.
    for pt in &mut q.points {
        pt.x = None;
        pt.y = None;
    }
    assert_eq!(
        path::plan(&q, None, view, screen, screen_box),
        path::Plan::default()
    );
}

/// Switches the Timing path row of the Layers tab, the one state of the path on the canvas.
fn set_path_shown(c: &mut Connected, on: bool) {
    c.layers.item_mut("an.path").unwrap().v = on;
    c.apply_layers();
}

pub(crate) fn connected() -> (Connected, tempfile::TempDir, sc_server::testing::Running) {
    connected_with(sc_server::testing::write_checkpoint)
}

/// [`connected`] to a server of the checkpoint that `write` puts in a fresh directory.
pub(crate) fn connected_with(
    write: fn(&std::path::Path) -> std::path::PathBuf,
) -> (Connected, tempfile::TempDir, sc_server::testing::Running) {
    use sc_server::testing::{options, run_dir, start};
    let dir = tempfile::tempdir().unwrap();
    let ck = write(dir.path());
    let run = run_dir(dir.path(), "run");
    let running = start(&options(&ck, &run));
    let repaint: Arc<dyn Fn() + Send + Sync> = crate::testwait::repaint();
    let session =
        crate::session::Session::open_socket(&running.sock, Arc::clone(&repaint)).unwrap();
    let mut c = Connected::new(session, repaint);
    let cid = c.cid();
    c.timing = Timing::new(&cid);
    (c, dir, running)
}

#[test]
fn the_overlay_is_drawn_for_a_shown_path_and_a_click_picks_the_nearest_point() {
    let (mut c, _dir, _running) = connected();
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
    // Nothing selected: nothing is drawn and nothing is picked.
    assert!(view::plan_of(&c, rect).is_none());
    c.timing.path = Some(path_with_boxes());
    c.timing.pick = true;
    // The camera on the pins: the second gate is at the centre of the view.
    c.cam = crate::tiles::Camera {
        center: [1000.0, 500.0],
        scale: 0.1,
    };
    assert!(!view::pick(
        &mut c,
        rect,
        rect.left_top() + egui::vec2(5.0, 5.0)
    ));
    let plan = view::plan_of(&c, rect).expect("a plan");
    assert_eq!(plan.line.len(), 4);
    assert_eq!(plan.boxes.len(), 4);
    let pin = |i: usize| plan.line[i];
    // A click 3 points from the third pin picks point 3 (U1/Y); one far from all picks none.
    let near = pin(2) + egui::vec2(3.0, -2.0);
    assert!(view::pick(&mut c, rect, near));
    assert_eq!(c.timing.point, Some(3));
    c.timing.point = None;
    assert!(!view::pick(&mut c, rect, pin(2) + egui::vec2(0.0, 40.0)));
    assert_eq!(c.timing.point, None);
    // Not in the Select mode: the click is the canvas's.
    c.timing.pick = false;
    assert!(!view::pick(&mut c, rect, near));
    // Hidden: no plan, no picking.
    c.timing.pick = true;
    set_path_shown(&mut c, false);
    assert!(view::plan_of(&c, rect).is_none());
    assert!(!view::pick(&mut c, rect, near));
    // The selected point is part of what is drawn.
    set_path_shown(&mut c, true);
    c.timing.point = Some(3);
    let plan = view::plan_of(&c, rect).unwrap();
    assert_eq!(plan.selected, Some(pin(2)));
    let ctx = egui::Context::default();
    let out = ctx.run_ui(egui::RawInput::default(), |ui| {
        let style = crate::view_style::overlay_style(ui.ctx());
        let painter = ui.painter().clone();
        view::under(&painter, rect, &c, &style);
        view::over(&painter, rect, &c, style);
    });
    // The dim, four boxes, the line with its halo and chevrons, the labels and the outline.
    assert!(out.shapes.len() >= 12, "{}", out.shapes.len());
    out.drop_without_applying_deltas();
}

#[test]
fn the_totals_of_the_summary_are_the_counts_of_the_views() {
    let mut t = ready_model(0.0);
    // The summary says 54 failing of 1000 endpoints timed: the table and the toolbar use them
    // whatever has been loaded.
    assert_eq!(t.totals(), Some((342, 1000)));
    assert_eq!(t.path_total(), Some((1000, false)));
    assert_eq!(t.note(), "342 failing of 1\u{202F}000 endpoints");
    let (ask, _) = paths_ask(&mut t, 10.0);
    t.apply(10.0, CID, paths_reply(&ask, 100, -50.0));
    assert_eq!(t.note(), "342 failing of 1\u{202F}000 endpoints");
    assert_eq!(t.path_total(), Some((1000, false)));
    // Names narrow the list: the rows that match, and the design's failing count beside.
    t.edit.to = "b3/D".into();
    t.apply_edit();
    let (ask, _) = paths_ask(&mut t, 11.0);
    t.apply(11.0, CID, paths_reply(&ask, 1, 0.0));
    assert_eq!(t.path_total(), Some((1, false)));
    assert_eq!(t.note(), "1 path · 342 failing in the design");
    // A bin: its endpoints.
    t.clear_filter();
    t.set_bin(Some(4));
    assert_eq!(t.path_total(), Some((342, false)));
    // The hold check has its own totals.
    t.set_check(Check::Hold);
    assert_eq!(t.totals(), Some((342, 1000)));
    t.summary.as_mut().unwrap().checks[1].total.failing = 0;
    t.summary.as_mut().unwrap().checks[1].timed = 64_117;
    assert_eq!(t.note(), "0 failing of 64\u{202F}117 endpoints");
}

#[test]
fn the_busy_wait_grows_to_four_seconds_and_no_further() {
    let mut t = ready_model(0.0);
    let mut now = 10.0;
    let mut gaps = Vec::new();
    for _ in 0..5 {
        let (ask, _) = paths_ask(&mut t, now);
        t.apply(now, CID, answer(ask, Reply::Busy));
        let mut next = now;
        loop {
            next += 0.25;
            t.touch(next);
            if t.tick(next).iter().any(|a| matches!(a, Ask::Paths { .. })) {
                break;
            }
        }
        gaps.push(next - now);
        // The request was sent by that tick: answer it with another refusal.
        t.s_list.inflight = false;
        now = next;
    }
    assert_eq!(gaps, vec![1.0, 2.0, 4.0, 4.0, 4.0]);
}

#[test]
fn a_waiting_first_poll_keeps_the_frames_coming() {
    let mut t = Timing::new(CID);
    let ask = t.tick(0.0).remove(0);
    t.apply(0.0, CID, answer(ask, Reply::Down("gone".into())));
    assert!(t.state.is_none());
    assert!(
        t.needs_wake(0.5),
        "the retry of the first poll needs a frame"
    );
    assert!(!t.needs_wake(10.0));
}

/// The widest the content of `panel` (0: paths, 1: inspector, 2: histogram) is when it is
/// given `w` points; a panel that asks for more than it is given cannot be dragged narrower.
fn used_width(c: &mut Connected, panel: u8, w: f32) -> f32 {
    let ctx = egui::Context::default();
    let mut used = 0.0;
    for _ in 0..3 {
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1400.0, 800.0),
        ));
        let mut out = ctx.run_ui(input, |ui| {
            let r = ui.allocate_ui(egui::vec2(w, 700.0), |ui| match panel {
                0 => view::paths_panel(ui, c),
                1 => view::inspector_panel(ui, c),
                _ => view::histogram_panel(ui, c),
            });
            used = r.response.rect.width();
        });
        out.textures_delta.clear();
    }
    used
}

#[test]
fn the_inspector_does_not_ask_for_more_width_than_its_dock_gives() {
    let (mut c, _dir, _running) = connected();
    c.timing.state = Some(ready());
    c.timing.summary = Some(summary());
    c.timing.rows = rows(30, -2000.0);
    c.timing.sel_id = Some(2);
    c.timing.path = Some(path_from_register(40));
    c.timing.point = Some(7);
    c.timing.touch(0.0);
    for w in [220.0, 260.0, 300.0, 420.0] {
        let used = used_width(&mut c, 1, w);
        assert!(
            used <= w + 0.5,
            "the inspector asks for {used} points of the {w} it is given"
        );
    }
}

/// One selection owns the Properties dock: the last thing selected, a node of the clock tree or
/// an object of the canvas.
#[test]
fn the_last_selection_owns_the_properties_dock() {
    let (mut c, _dir, _running) = connected();
    let node = |n: u32, parent: Option<u32>| {
        serde_json::json!({"node": n, "tree": 0, "local": n, "parent": parent, "role": "buffer",
            "level": 1, "at": [0, 0], "pin": format!("u/b{n}/A"), "instance": format!("u/b{n}"), "cell": "c", "state": "driver",
            "children": 0, "arrival": null, "slew": null,
            "agg": {"bbox": [0, 0, 1, 1], "sinks": 1, "buffers": 1, "inverters": 0, "gates": 0,
                    "min": {}, "max": {}}, "ticks": null})
    };
    c.ctree.cut = Some(
        serde_json::from_value::<crate::ctree::wire::Report>(
            serde_json::json!({"cut": {"total": 2, "nodes": [node(0, None), node(1, Some(0))]}}),
        )
        .unwrap()
        .cut
        .unwrap(),
    );
    // A node of the diagram is selected: the dock shows the node.
    c.ctree.select(Some(1));
    assert_eq!(c.props_owner(), crate::model::PropsOwner::ClockTree);
    assert!(crate::panels::properties_info(&c).starts_with("clock buffer"));
    // An instance is selected on the canvas afterwards: it owns the dock, and the node does not.
    c.select("instance", 45312);
    assert_eq!(c.props_owner(), crate::model::PropsOwner::Canvas);
    assert_eq!(crate::panels::properties_info(&c), "instance #45312");
    // A marker picked in the DRC panel takes the dock over, and the node again after it.
    c.drc.pick(
        17,
        Some(crate::drc::wire::Row {
            id: 17,
            rule: "metal_spacing".into(),
            title: "MetalSpacing".into(),
            layer: "met2".into(),
            ..Default::default()
        }),
        None,
    );
    assert_eq!(c.props_owner(), crate::model::PropsOwner::Marker);
    assert_eq!(crate::panels::properties_info(&c), "Marker · MetalSpacing");
    c.drc.unpick();
    // The node again, and then the canvas is clicked on nothing.
    c.ctree.select(Some(1));
    assert!(crate::panels::properties_info(&c).starts_with("clock buffer"));
    c.ctree.select(None);
    assert_eq!(crate::panels::properties_info(&c), "instance #45312");
}
