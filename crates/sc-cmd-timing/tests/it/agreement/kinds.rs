//! The samples of each move kind: the estimate of a candidate and the change the timer gives
//! for the same edit, over the seeded fixtures.
//!
//! The actual change of a resize and of a split is the worst-slack change of the cone of
//! `Timer::evaluate` (`Delta::wns`: the worst slack after minus the worst before, over the
//! endpoints the cone reaches). A swap of two input pins is no move the cone trial takes, so it
//! is committed and the timer is built again; the change is read over the endpoints whose slack
//! moved and the endpoint of the path. That is the quantity the estimates are written to give:
//! the change of the worst slack of the path and of the other sinks they count.
#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::many_single_char_names,
    reason = "test code"
)]

use std::collections::BTreeSet;

use sc_cmd_timing::testing::{Opts, Proposal, proposals};
use sc_core::id::LibCellId;
use sc_db::Db;
use sc_opt::setup::{Dir, Move};
use sc_timing::{El, Timer};

use super::fixture::{SC, Stats, cell, design, endpoints, name_of, pin_of, timer, trial};

/// What an estimate is compared with.
#[derive(Clone, Debug)]
pub struct Sample {
    /// The estimated gain in ps.
    pub est: f64,
    /// The change of the worst slack of the cone in ps.
    pub actual: f64,
    /// The change of the slack of the endpoint of the path in ps.
    pub path: f64,
    /// The stage and move, for the message.
    pub what: String,
    /// The sinks of the net of the driver other than the one on the path.
    pub other_sinks: usize,
    /// A net in front of a side input of the driver is driven by a cell and has more sinks than
    /// the pin of the driver.
    pub side_shared: bool,
    /// The stage, in the order of the walk: samples of one stage are neighbours.
    pub stage: String,
}

/// The seeds of the fixtures.
pub const SEEDS: u64 = 60;

/// The wire models the tests run on.
pub const WIRES: [&str; 3] = ["none", "steiner", "steiner/correlate"];

fn path_change(t: &Timer, d: &sc_timing::Delta, ev: sc_timing::VertexId, before: [f64; 2]) -> f64 {
    let _ = t;
    d.endpoints.iter().find(|x| x.0 == ev).map_or(0.0, |x| {
        (before[0] + x.1[0]).min(before[1] + x.1[1]) - before[0].min(before[1])
    })
}

/// Runs `each` on the stages of the worst path of every endpoint of every fixture, once per
/// stage and move (a stage shared by several paths is judged once).
fn walk(
    wire: &str,
    o: &Opts,
    mut each: impl FnMut(u64, &mut Db, &mut Timer, usize, &Proposal, &mut BTreeSet<String>),
) {
    for seed in 0..SEEDS {
        let mut db = design(seed);
        let mut t = timer(&db, wire);
        let mut seen = BTreeSet::new();
        for (e, _) in endpoints(&mut t) {
            for p in proposals(&mut t, &db, e, o).unwrap() {
                each(seed, &mut db, &mut t, e, &p, &mut seen);
            }
        }
    }
}

/// The resizes of `dir` (and with `flops` only those of a sequential driver).
pub fn resizes(wire: &str, dir: Dir, flops: bool) -> Vec<Sample> {
    let o = Opts {
        sequential: flops,
        ..Opts::default()
    };
    let mut out = Vec::new();
    walk(wire, &o, |seed, db, t, e, p, seen| {
        if p.stage.setup_pin.is_some() != flops {
            return;
        }
        let ev = t.endpoints()[e].vertex;
        let before = t.slack(ev, SC, El::Late).unwrap().unwrap();
        for c in &p.candidates {
            let Move::Resize {
                inst, to, dir: d, ..
            } = c.mv
            else {
                continue;
            };
            if d != dir || !seen.insert(format!("{inst:?}{to:?}")) {
                continue;
            }
            let dl = trial(t, db, &sc_timing::Move::Resize { inst, to });
            if dl.truncated {
                continue;
            }
            out.push(Sample {
                other_sinks: p.stage.sinks.len() - 1,
                side_shared: p
                    .stage
                    .sides
                    .iter()
                    .any(|sd| sd.port.is_none() && sd.sinks.len() > sd.pins.len()),
                stage: format!("{wire} {seed} {e} {}", p.stage.inst.raw()),
                est: c.gain_fs as f64 / 1000.0,
                actual: dl.wns,
                path: path_change(t, &dl, ev, before),
                what: format!(
                    "{wire} seed {seed} {} {:?} to {} (sinks {}, sides {}, next {}, fanin {}, slack {:.1})",
                    name_of(db, inst),
                    dir,
                    sky(to),
                    p.stage.sinks.len(),
                    p.stage.sides.len(),
                    p.stage.next.is_some(),
                    p.stage.fanin.as_ref().map_or("none", |f| if f.port.is_some() { "port" } else { "cell" }),
                    p.stage.slack_ps
                ),
            });
        }
    });
    out
}

fn sky(c: LibCellId) -> String {
    super::fixture::sky130().master(c).name.clone()
}

/// The splits of a stage behind one of the buffers.
pub fn splits(wire: &str) -> Vec<Sample> {
    let o = Opts {
        buffers: ["buf_1", "buf_2", "buf_4"]
            .iter()
            .map(|n| cell(n))
            .collect(),
        ..Opts::default()
    };
    let mut out = Vec::new();
    walk(wire, &o, |seed, db, t, e, p, seen| {
        let ev = t.endpoints()[e].vertex;
        let before = t.slack(ev, SC, El::Late).unwrap().unwrap();
        for c in &p.candidates {
            let Move::Split {
                inst,
                buffer,
                ref sinks,
                at,
            } = c.mv
            else {
                continue;
            };
            let pins: Vec<_> = sinks
                .iter()
                .filter_map(|&i| p.sink_pins[i as usize])
                .collect();
            if pins.len() != sinks.len() || !seen.insert(format!("{inst:?}{buffer:?}{sinks:?}")) {
                continue;
            }
            let mv = sc_timing::Move::Buffer {
                net: p.stage.net,
                cell: buffer,
                sinks: pins,
                at,
            };
            let dl = trial(t, db, &mv);
            if dl.truncated {
                continue;
            }
            out.push(Sample {
                other_sinks: p.stage.sinks.len() - 1,
                side_shared: false,
                stage: String::new(),
                est: c.gain_fs as f64 / 1000.0,
                actual: dl.wns,
                path: path_change(t, &dl, ev, before),
                what: format!(
                    "{wire} seed {seed} {} split {} of {} sinks behind {}",
                    name_of(db, inst),
                    sinks.len(),
                    p.stage.sinks.len(),
                    sky(buffer)
                ),
            });
        }
    });
    out
}

/// The swaps of the path pin of a stage with another pin of the same function.
pub fn swaps(wire: &str) -> Vec<Sample> {
    let mut out = Vec::new();
    for seed in 0..SEEDS {
        let orig = design(seed);
        let mut t = timer(&orig, wire);
        let mut seen = BTreeSet::new();
        for (e, _) in endpoints(&mut t) {
            for p in proposals(&mut t, &orig, e, &Opts::default()).unwrap() {
                let Some((c, sp)) = p.swap else { continue };
                if !seen.insert(format!("{:?}", p.stage.inst)) {
                    continue;
                }
                // The slack of every endpoint before, then with the two pins on each other's net.
                let all = endpoints(&mut t);
                let before: Vec<f64> = all.iter().map(|x| x.1).collect();
                let mut db2 = design(seed);
                let (pa, pb) = (
                    pin_of(&db2, p.stage.inst, &pin_name(&orig, sp.a.0)),
                    pin_of(&db2, p.stage.inst, &pin_name(&orig, sp.b.0)),
                );
                {
                    let mut x = db2.begin();
                    x.connect(pa, Some(sp.b.1)).unwrap();
                    x.connect(pb, Some(sp.a.1)).unwrap();
                    let _ = x.commit("swap");
                }
                let mut t2 = timer(&db2, wire);
                let after_all = endpoints(&mut t2);
                assert_eq!(after_all.len(), all.len(), "a swap keeps the endpoints");
                let after: Vec<f64> = after_all.iter().map(|x| x.1).collect();
                let mut moved: Vec<usize> = (0..all.len())
                    .filter(|&k| (after[k] - before[k]).abs() > 1e-9 || all[k].0 == e)
                    .collect();
                moved.sort_unstable();
                let worst = |v: &[f64]| moved.iter().map(|&k| v[k]).fold(f64::INFINITY, f64::min);
                let k = all.iter().position(|x| x.0 == e).unwrap();
                out.push(Sample {
                    other_sinks: p.stage.sinks.len() - 1,
                    side_shared: false,
                    stage: String::new(),
                    est: c.gain_fs as f64 / 1000.0,
                    actual: worst(&after) - worst(&before),
                    path: after[k] - before[k],
                    what: format!(
                        "{wire} seed {seed} {} swap {} with {}",
                        name_of(&orig, p.stage.inst),
                        pin_name(&orig, sp.a.0),
                        pin_name(&orig, sp.b.0)
                    ),
                });
            }
        }
    }
    out
}

fn pin_name(db: &Db, p: sc_core::id::PinId) -> String {
    let snap = db.snapshot();
    db.name(*snap.design.pins.port.get(p.raw())).to_owned()
}

/// A bound on the error of an estimate: the error at the 95th percentile and the worst, in ps,
/// and the most estimates of a gain above 1 ps whose move lost more than 1 ps.
#[derive(Clone, Copy, Debug)]
pub struct Bound {
    pub p95: f64,
    pub worst: f64,
    pub flips: usize,
}

/// Prints the table line of `samples` and asserts `bound` on the error against the change of the
/// worst slack of the cone.
pub fn check(kind: &str, samples: &[Sample], bound: Bound) {
    let mut s = Stats::default();
    let mut p = Stats::default();
    for x in samples {
        s.add(x.est, x.actual);
        p.add(x.est, x.path);
    }
    println!("{}", s.line(&format!("{kind} vs cone")));
    println!("{}", p.line(&format!("{kind} vs path")));
    let mut worst: Vec<&Sample> = samples.iter().collect();
    worst.sort_by(|a, b| {
        (b.est - b.actual)
            .abs()
            .total_cmp(&(a.est - a.actual).abs())
    });
    for x in worst.iter().take(3) {
        println!(
            "  worst: est {:.1} cone {:.1} path {:.1}: {}",
            x.est, x.actual, x.path, x.what
        );
    }
    assert!(
        samples.len() >= 5,
        "{kind}: only {} samples; the fixtures no longer exercise the estimate",
        samples.len()
    );
    assert!(
        s.pct(0.95) <= bound.p95,
        "{kind}: p95 error {:.2} ps above the recorded {:.2}",
        s.pct(0.95),
        bound.p95
    );
    assert!(
        s.worst <= bound.worst,
        "{kind}: worst error {:.2} ps above the recorded {:.2}",
        s.worst,
        bound.worst
    );
    assert!(
        s.sign_flips <= bound.flips,
        "{kind}: {} estimates of a gain whose move lost, above the recorded {}",
        s.sign_flips,
        bound.flips
    );
}
