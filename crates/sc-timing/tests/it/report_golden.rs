//! Needs `SC_SKY130_HD`.
//!
//! - `report_text_golden` pins the text of the setup and hold paths of `testdata/small.v` with
//!   every optional column off and on. **The text was recorded from the report itself**, so it
//!   says that nothing changed, not that the numbers are right; the numbers are checked against
//!   the timer's own slacks below and against hand formulas in `src/report/tests.rs`. To record
//!   new text after a meant change, run the test with `SC_BLESS=1`.
//! - `the_paths_of_the_small_design_agree_with_the_slacks` ties every path to the slack the
//!   timer reads at its endpoint, bit for bit, and to the sum of its points.
#![allow(clippy::unwrap_used, reason = "test code")]

use crate::common;

use sc_db::Db;
use sc_kernel::{Job, run_at};
use sc_timing::report::ReportOpts;
use sc_timing::report::summary::{SummaryView, histogram, summary_text};
use sc_timing::report::text::paths_text;
use sc_timing::{El, Path, PathFilter, Scenario, Timer, TimingKnobs, WireKnobs};

const SC: Scenario = Scenario(0);

fn timer() -> Timer {
    let dir = std::path::Path::new(crate::manifest_dir()).join("testdata");
    let v = std::fs::read(dir.join("small.v")).unwrap();
    let sdc = std::fs::read_to_string(dir.join("small.sdc")).unwrap();
    let (netlist, _) = sc_io::verilog::read::read(&v, "small.v").unwrap();
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(common::sky130().clone()).unwrap();
    sc_io::verilog::load(&[netlist], Some("top"), &mut t).unwrap();
    t.add_constraints("small.sdc", "default", common::sdc(&sdc, "small.sdc"))
        .unwrap();
    let _ = t.commit("small");
    let snap = db.snapshot();
    let knobs = TimingKnobs {
        delay_calc: "correlate".to_owned(),
        paths_per_endpoint: 2,
        ..TimingKnobs::default()
    };
    Timer::new(&snap, &knobs, &WireKnobs::default(), &Job::new(None))
        .unwrap()
        .0
}

fn filter(el: El) -> PathFilter {
    PathFilter {
        clock: None,
        endpoint: None,
        through: None,
        tag: None,
        el,
    }
}

fn all_paths(t: &mut Timer) -> (Vec<Path>, Vec<Path>) {
    (
        t.critical_paths(sc_timing::Scenario(0), 100, &filter(El::Late))
            .unwrap(),
        t.critical_paths(sc_timing::Scenario(0), 100, &filter(El::Early))
            .unwrap(),
    )
}

fn check_golden(name: &str, got: &str) {
    let path = std::path::Path::new(crate::manifest_dir())
        .join("testdata")
        .join(name);
    if std::env::var_os("SC_BLESS").is_some() {
        std::fs::write(&path, got).unwrap();
    }
    let want = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{name} is missing ({e}); run with SC_BLESS=1"));
    assert!(
        got == want,
        "{name} differs; run with SC_BLESS=1 if the change is meant.\n--- got ---\n{got}"
    );
}

#[test]
fn report_text_golden() {
    let mut t = timer();
    let (setup, hold) = all_paths(&mut t);
    // Five endpoints, two edges each.
    assert_eq!((setup.len(), hold.len()), (10, 10));
    let plain = ReportOpts::default();
    let full = ReportOpts {
        digits: 3,
        fanout: true,
        cap: true,
        nets: true,
    };
    for (name, opts) in [("plain", plain), ("full", full)] {
        let text = format!(
            "{}\n{}",
            paths_text(&setup[..3], &opts),
            paths_text(&hold[..3], &opts)
        );
        check_golden(&format!("small_report_{name}.txt"), &text);
    }
    // The summary and a histogram on the same design.
    let rows = t.summary(SC).unwrap();
    let names: Vec<String> = t.resolved().clocks.iter().map(|c| c.name.clone()).collect();
    let slacks: Vec<f64> = t
        .endpoint_slacks(SC, El::Late)
        .unwrap()
        .iter()
        .map(|s| s.1)
        .collect();
    let hold_slacks: Vec<f64> = t
        .endpoint_slacks(SC, El::Early)
        .unwrap()
        .iter()
        .map(|s| s.1)
        .collect();
    let hist = [
        histogram(sc_timing::path::Check::Setup, &slacks, &[0.0, 100.0, 300.0]),
        histogram(
            sc_timing::path::Check::Hold,
            &hold_slacks,
            &[0.0, 100.0, 300.0],
        ),
    ];
    let text = summary_text(
        &SummaryView {
            estimated: &[],
            clamped: &[],
            rows: &rows,
            clock_names: &names,
            endpoints: t.endpoints().len(),
            timed: [slacks.len(), hold_slacks.len()],
            histograms: &hist,
        },
        &plain,
    );
    check_golden("small_summary.txt", &text);
}

#[test]
fn the_paths_of_the_small_design_agree_with_the_slacks() {
    let mut t = timer();
    let (setup, hold) = all_paths(&mut t);
    for (paths, el) in [(&setup, El::Late), (&hold, El::Early)] {
        for p in paths {
            // Exactly the arrival and the required time of its tag and edge at the endpoint.
            let arr = t.arrival(p.endpoint, SC).unwrap();
            let req = t.required(p.endpoint, SC).unwrap();
            let a = arr.iter().find(|x| x.0 == p.tag).unwrap().1[el.idx()][p.rf.idx()];
            let r = req.iter().find(|x| x.0 == p.tag).unwrap().1[el.idx()][p.rf.idx()];
            let slack = if el == El::Late { r - a } else { a - r };
            let name = t.name(p.endpoint);
            assert_eq!(p.arrival.to_bits(), a.to_bits(), "{name}");
            assert_eq!(p.required.to_bits(), r.to_bits(), "{name}");
            assert_eq!(p.slack.to_bits(), (slack + 0.0).to_bits(), "{name}");
            // Every arrival is the one before plus the increment, as the forward pass adds.
            for w in p.points.windows(2) {
                assert_eq!(
                    w[1].at.to_bits(),
                    (w[0].at + w[1].incr).to_bits(),
                    "{name} {}",
                    w[1].name
                );
            }
            assert_eq!(
                p.points.last().unwrap().at.to_bits(),
                p.arrival.to_bits(),
                "{name}"
            );
        }
        // The first path of each endpoint is its worst: its slack is the endpoint slack.
        let mut seen = std::collections::BTreeSet::new();
        for p in paths {
            if seen.insert(p.endpoint) {
                let s = t.slack(p.endpoint, SC, el).unwrap().unwrap();
                assert_eq!(
                    p.slack.to_bits(),
                    (s[0].min(s[1]) + 0.0).to_bits(),
                    "{}",
                    t.name(p.endpoint)
                );
            }
        }
        assert_eq!(seen.len(), 5);
    }
}

#[test]
fn the_paths_and_the_summary_are_bit_identical_at_any_thread_count() {
    let run = |threads: usize| {
        run_at(threads, || {
            let mut t = timer();
            let (setup, hold) = all_paths(&mut t);
            let opts = ReportOpts {
                digits: 6,
                fanout: true,
                cap: true,
                nets: true,
            };
            let mut bits: Vec<u64> = setup
                .iter()
                .chain(&hold)
                .flat_map(|p| {
                    p.points
                        .iter()
                        .flat_map(|x| [x.at.to_bits(), x.incr.to_bits()])
                })
                .collect();
            for r in t.summary(SC).unwrap() {
                bits.extend([r.wns.to_bits(), r.tns.to_bits(), u64::from(r.violators)]);
            }
            (bits, paths_text(&setup, &opts) + &paths_text(&hold, &opts))
        })
        .unwrap()
    };
    let one = run(1);
    for threads in [8, 16] {
        assert!(run(threads) == one, "{threads} threads differ");
    }
}
