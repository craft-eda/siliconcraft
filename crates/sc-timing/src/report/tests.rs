//! Tests of the text views. The expected numbers come from the linear formulas of the hand
//! library of `timer_tests`; the expected layout is stated as rows of words, then the columns
//! are checked for alignment separately.

#![allow(
    clippy::float_cmp,
    clippy::assert_is_empty,
    clippy::items_after_statements,
    reason = "exact values of hand formulas and counts"
)]

use super::ReportOpts;
use super::summary::{Histogram, SummaryView, auto_histogram, histogram, summary_text};
use super::text::{number, path_text, paths_text};
use crate::path::{Check, PathClass, PathFilter, PathGroup, SummaryRow};
use crate::timer::tests::{HEAD, IO, at, ckq_d, ckq_s, inv_d, inv_s, reg_to_reg, setup, timer};
use crate::types::{ClockId, El, Rf};

/// Three decimals: the setup time of the hand design is a tie at two.
const DIGITS: u32 = 3;

fn words(s: &str) -> Vec<Vec<String>> {
    s.lines()
        .map(|l| l.split_whitespace().map(str::to_owned).collect())
        .collect()
}

fn w(s: &str) -> Vec<String> {
    s.split_whitespace().map(str::to_owned).collect()
}

fn with(prefix: &str, nums: &[f64]) -> Vec<String> {
    let mut v = w(prefix);
    v.extend(nums.iter().map(|x| number(*x, DIGITS)));
    v
}

#[test]
fn a_number_rounds_and_a_rounded_zero_has_no_sign() {
    assert_eq!(number(-0.004, 2), "0.00");
    assert_eq!(number(-0.0, 3), "0.000");
    assert_eq!(number(-0.006, 2), "-0.01");
    assert_eq!(number(0.004, 2), "0.00");
    assert_eq!(number(1234.5678, 1), "1234.6");
    assert_eq!(number(-0.4, 0), "0");
    assert_eq!(number(-0.6, 0), "-1");
    assert_eq!(number(-1.5, 3), "-1.500");
}

/// The hand values of the setup path to `u_ff2/D` of `reg_to_reg`, for the rising edge there.
struct Hand {
    rf: Rf,
    q_at: f64,
    q_slew: f64,
    d_at: f64,
    d_slew: f64,
    setup: f64,
    req: f64,
}

fn hand() -> Hand {
    let q_at = [ckq_d(true, 0.0, 2.0), ckq_d(false, 0.0, 2.0)];
    let q_slew = [ckq_s(true, 2.0), ckq_s(false, 2.0)];
    let d_at = [
        q_at[1] + inv_d(true, q_slew[1], 1.5),
        q_at[0] + inv_d(false, q_slew[0], 1.5),
    ];
    let d_slew = [inv_s(true, q_slew[1], 1.5), inv_s(false, q_slew[0], 1.5)];
    let slack = [
        1000.0 - setup(true, d_slew[0], 0.0) - d_at[0],
        1000.0 - setup(false, d_slew[1], 0.0) - d_at[1],
    ];
    let i = usize::from(slack[1] < slack[0]);
    Hand {
        rf: Rf::ALL[i],
        q_at: q_at[1 - i],
        q_slew: q_slew[1 - i],
        d_at: d_at[i],
        d_slew: d_slew[i],
        setup: setup(i == 0, d_slew[i], 0.0),
        req: 1000.0 - setup(i == 0, d_slew[i], 0.0),
    }
}

fn marker(rf: Rf) -> &'static str {
    if rf == Rf::Rise { "^" } else { "v" }
}

fn the_path(el: El) -> crate::path::Path {
    let snap = reg_to_reg("DFF");
    let (mut t, _) = timer(&snap, &format!("{HEAD}{IO}"));
    let d2 = at(&mut t, "u_ff2/D");
    t.critical_paths(
        crate::types::Scenario(0),
        1,
        &PathFilter {
            clock: None,
            endpoint: Some(d2),
            through: None,
            tag: None,
            el,
        },
    )
    .unwrap()
    .remove(0)
}

/// The rows of the setup path, as words, for the options with the columns of `extra`.
fn expected_setup(h: &Hand, fanout_cap: bool, nets: bool) -> Vec<Vec<String>> {
    let (in_rf, out_rf) = (h.rf.flip(), h.rf);
    let pin = |name: &str, cell: &str, slew: f64, incr: f64, at: f64, rf: Rf, extra: &[&str]| {
        let mut v = w(&format!("{name} ({cell})"));
        v.extend(extra.iter().map(|s| (*s).to_owned()));
        v.extend([slew, incr, at].map(|x| number(x, DIGITS)));
        v.push(marker(rf).to_owned());
        v
    };
    let mut rows = vec![
        w("Startpoint: u_ff1 (rising edge-triggered flip-flop clocked by clk)"),
        w("Endpoint: u_ff2 (rising edge-triggered flip-flop clocked by clk)"),
        w("Scenario: default"),
        w("Path Group: clk"),
        w("Path Type: max"),
        vec![],
        if fanout_cap {
            w("Point Fanout Cap Slew Incr Path")
        } else {
            w("Point Slew Incr Path")
        },
        vec!["-".to_owned()],
        with("clock clk (rise edge)", &[0.0, 0.0]),
        with("clock network delay (ideal)", &[0.0, 0.0]),
        pin("u_ff1/CK", "DFF", 0.0, 0.0, 0.0, Rf::Rise, &[]),
    ];
    let q_extra: &[&str] = if fanout_cap { &["1", "2.000"] } else { &[] };
    rows.push(pin(
        "u_ff1/Q", "DFF", h.q_slew, h.q_at, h.q_at, in_rf, q_extra,
    ));
    if nets {
        rows.push(with("n_q1 (net)", &[h.q_at]));
    }
    rows.push(pin("u_inv/A", "INV", h.q_slew, 0.0, h.q_at, in_rf, &[]));
    let y_extra: &[&str] = if fanout_cap { &["1", "1.500"] } else { &[] };
    rows.push(pin(
        "u_inv/Y",
        "INV",
        h.d_slew,
        h.d_at - h.q_at,
        h.d_at,
        out_rf,
        y_extra,
    ));
    if nets {
        rows.push(with("n_q1b (net)", &[h.d_at]));
    }
    rows.push(pin("u_ff2/D", "DFF", h.d_slew, 0.0, h.d_at, out_rf, &[]));
    rows.push(with("data arrival time", &[h.d_at]));
    rows.push(with("clock clk (rise edge)", &[1000.0, 1000.0]));
    rows.push(with("clock network delay (ideal)", &[0.0, 1000.0]));
    rows.push(with("clock uncertainty", &[0.0, 1000.0]));
    rows.push(with("library setup time", &[-h.setup, h.req]));
    rows.push(with("data required time", &[h.req]));
    rows.push(vec!["-".to_owned()]);
    rows.push(with("data required time", &[h.req]));
    rows.push(with("data arrival time", &[-h.d_at]));
    rows.push(vec!["-".to_owned()]);
    rows.push(with("slack (MET)", &[h.req - h.d_at]));
    rows
}

/// Dashes are compared by their first character only; the length is checked on its own.
fn norm(rows: Vec<Vec<String>>) -> Vec<Vec<String>> {
    rows.into_iter()
        .map(|r| {
            if r.len() == 1 && r[0].chars().all(|c| c == '-') {
                vec!["-".to_owned()]
            } else {
                r
            }
        })
        .collect()
}

#[test]
fn report_text_rows_of_a_setup_path() {
    let p = the_path(El::Late);
    let h = hand();
    for (fanout_cap, nets) in [(false, false), (true, false), (false, true), (true, true)] {
        let opts = ReportOpts {
            digits: DIGITS,
            fanout: fanout_cap,
            cap: fanout_cap,
            nets,
        };
        let text = path_text(&p, &opts);
        assert_eq!(
            norm(words(&text)),
            expected_setup(&h, fanout_cap, nets),
            "fanout and cap {fanout_cap}, nets {nets}:\n{text}"
        );
        assert!(!text.lines().any(|l| l.ends_with(' ')), "trailing space");
    }
}

#[test]
fn the_columns_line_up() {
    let p = the_path(El::Late);
    let h = hand();
    let opts = ReportOpts {
        digits: 2,
        fanout: true,
        cap: true,
        nets: true,
    };
    let text = path_text(&p, &opts);
    let head = text.lines().find(|l| l.starts_with("Point")).unwrap();
    let end_of = |name: &str| head.find(name).unwrap() + name.len();
    let (fo, cap, slew, incr, path) = (
        end_of("Fanout"),
        end_of("Cap"),
        end_of("Slew"),
        end_of("Incr"),
        end_of("Path"),
    );
    let sep = text.lines().find(|l| l.starts_with("---")).unwrap();
    assert!(sep.len() >= path + 2);
    let row = |prefix: &str| text.lines().find(|l| l.starts_with(prefix)).unwrap();
    // A number ends under the end of its column title.
    let q = row("u_ff1/Q");
    let end_at = |line: &str, value: &str, from: usize| {
        from + line[from..].find(value).unwrap() + value.len()
    };
    assert_eq!(end_at(q, "1", 25), fo);
    assert_eq!(end_at(q, "2.00", fo), cap);
    assert_eq!(end_at(q, &number(h.q_slew, 2), cap), slew);
    assert_eq!(end_at(q, &number(h.q_at, 2), slew), incr);
    assert_eq!(end_at(q, &number(h.q_at, 2), incr), path);
    // The marker follows the last column.
    assert_eq!(q.len(), path + 2);
    assert!(q.ends_with(marker(h.rf.flip())));
    // Rows without a marker end at the last column.
    assert_eq!(row("data arrival time").len(), path);
}

#[test]
fn report_text_digits_and_the_footer_of_a_violated_path() {
    // A clock so fast that ff2/D fails.
    let snap = reg_to_reg("DFF");
    let sdc = "set_units -time ps -capacitance fF\n\
               create_clock -name clk -period 60 -waveform {0 30} [get_ports clk]\n\
               set_output_delay 20 -clock clk [get_ports dout]\n\
               set_load 4 [get_ports dout]\n";
    let (mut t, _) = timer(&snap, sdc);
    let d2 = at(&mut t, "u_ff2/D");
    let p = t
        .critical_paths(
            crate::types::Scenario(0),
            1,
            &PathFilter {
                clock: None,
                endpoint: Some(d2),
                through: None,
                tag: None,
                el: El::Late,
            },
        )
        .unwrap()
        .remove(0);
    assert!(p.slack < 0.0);
    let opts = ReportOpts {
        digits: 4,
        ..ReportOpts::default()
    };
    let text = path_text(&p, &opts);
    let last = words(&text).pop().unwrap();
    assert_eq!(
        last,
        vec!["slack", "(VIOLATED)", number(p.slack, 4).as_str()]
    );
    assert!(number(p.slack, 4).starts_with('-'));
    // Four decimals everywhere: every number has a decimal point and four digits after it.
    let nums: Vec<String> = words(&text)
        .into_iter()
        .skip(6)
        .flatten()
        .filter(|x| x.parse::<f64>().is_ok())
        .collect();
    assert!(nums.len() > 20);
    for n in nums {
        assert_eq!(n.split_once('.').unwrap().1.len(), 4, "{n}");
    }
}

#[test]
fn report_text_of_a_hold_path_and_of_ports() {
    let snap = reg_to_reg("DFF");
    let (mut t, _) = timer(&snap, &format!("{HEAD}{IO}"));
    let all = t
        .critical_paths(
            crate::types::Scenario(0),
            10,
            &PathFilter {
                clock: None,
                endpoint: None,
                through: None,
                tag: None,
                el: El::Early,
            },
        )
        .unwrap();
    let opts = ReportOpts {
        digits: DIGITS,
        ..ReportOpts::default()
    };
    let text = paths_text(&all, &opts);
    // The three endpoints, separated by an empty line.
    assert_eq!(text.matches("Startpoint:").count(), 3);
    assert_eq!(text.matches("Path Type: min").count(), 3);
    assert_eq!(text.matches("\n\nStartpoint:").count(), 2);
    // The hold footer: arrival first, then the negated required time.
    let rows = words(&text);
    let i = rows
        .iter()
        .position(|r| r[..] == w("Startpoint: din (input port clocked by clk)")[..])
        .unwrap();
    let block: Vec<Vec<String>> = rows[i..]
        .iter()
        .take_while(|r| r.first().map(String::as_str) != Some("slack"))
        .cloned()
        .collect();
    assert!(block.contains(&with("input external delay", &[100.0, 100.0])));
    assert!(
        block
            .iter()
            .any(|r| r.len() >= 2 && r[..2] == w("din (in)")[..])
    );
    let foot = &block[block.len() - 4..];
    assert_eq!(foot[1][..3], w("data arrival time")[..]);
    assert_eq!(foot[2][..3], w("data required time")[..]);
    assert!(foot[2][3].starts_with('-') || foot[2][3] == "0.00");
    // The output port is `(out)` and its check is the output delay.
    let out = rows
        .iter()
        .position(|r| r[..] == w("Endpoint: dout (output port clocked by clk)")[..])
        .unwrap();
    assert!(
        rows[out..]
            .iter()
            .any(|r| r.len() >= 2 && r[..2] == w("dout (out)")[..])
    );
    assert!(
        rows[out..]
            .iter()
            .any(|r| r.len() >= 3 && r[..3] == w("output external delay")[..])
    );
}

#[test]
fn histogram_bins_put_an_edge_value_in_the_bin_that_starts_there() {
    let h = histogram(
        Check::Setup,
        &[-5.0, -1.0, 0.0, 0.5, 10.0, 10.0, 99.0],
        &[0.0, 10.0],
    );
    assert_eq!(h.counts, [2, 2, 3]);
    assert_eq!(h.label(0, 2), "< 0.00");
    assert_eq!(h.label(1, 2), "[0.00, 10.00)");
    assert_eq!(h.label(2, 2), ">= 10.00");
    let all = histogram(Check::Hold, &[1.0, 2.0], &[]);
    assert_eq!(all.counts, [2]);
    assert_eq!(all.label(0, 2), "all");
    // Nothing is lost: the counts add up to the number of slacks.
    assert_eq!(h.counts.iter().sum::<u64>(), 7);
}

/// The bins of the automatic histogram: the smallest width of 1, 2 or 5 times a power of ten with
/// at most 64 bins, 0 on an edge, a slack on an edge in the bin that starts there.
#[test]
fn the_automatic_histogram_has_a_round_width_and_zero_on_an_edge() {
    let none = auto_histogram(&[]);
    assert_eq!((none.width, none.first, none.counts.len()), (1.0, 0.0, 0));
    // 0 is an edge: no bin holds both signs.
    let mut slacks = vec![-120.0, -5.0, 0.0, 7.0, 480.0];
    let h = auto_histogram(&slacks);
    assert_eq!(h.width, 10.0);
    assert_eq!(h.first, -120.0);
    assert_eq!(h.counts.len(), 61);
    assert_eq!(h.counts[0], 1);
    // -5.0 is in [-10, 0), 0.0 in [0, 10), 7.0 with it.
    assert_eq!(h.counts[11], 1);
    assert_eq!(h.counts[12], 2);
    assert_eq!(h.counts[60], 1);
    assert_eq!((h.first / h.width).fract(), 0.0);
    // The smallest width that fits: one more bin would be 65.
    slacks.push(520.0);
    assert_eq!(auto_histogram(&slacks).width, 20.0);
    // A negative zero is written as zero.
    assert!(auto_histogram(&[-0.0]).first.is_sign_positive());
}

#[test]
fn the_summary_text_has_the_counts_the_rows_and_the_histogram() {
    let row = |class, wns: f64, tns: f64, violators| SummaryRow {
        group: PathGroup::Clock(ClockId(0)),
        check: Check::Setup,
        class,
        wns,
        tns,
        violators,
    };
    let rows = [
        row(PathClass::RegToReg, 12.5, 0.0, 0),
        row(PathClass::InToReg, -3.25, -4.0, 2),
        row(PathClass::All, -3.25, -4.0, 2),
    ];
    let names = vec!["clk".to_owned()];
    let hist = [Histogram {
        check: Check::Setup,
        edges: vec![0.0],
        counts: vec![2, 7],
    }];
    let text = summary_text(
        &SummaryView {
            estimated: &[],
            clamped: &[],
            rows: &rows,
            clock_names: &names,
            endpoints: 12,
            timed: [9, 0],
            histograms: &hist,
        },
        &ReportOpts::default(),
    );
    let rows = words(&text);
    assert_eq!(rows[0], w("Endpoints: 12"));
    assert_eq!(rows[1], w("Timed: setup 9, hold 0"));
    assert_eq!(rows[2], w("Not timed: setup 3, hold 12"));
    // The row for all classes leads its group.
    let setup = rows.iter().position(|r| r == &w("Setup")).unwrap();
    assert_eq!(
        rows[setup + 1],
        w("Group Class WNS (ps) TNS (ps) Violators")
    );
    assert_eq!(rows[setup + 2], w("clk all -3.25 -4.00 2"));
    assert_eq!(rows[setup + 3], w("clk reg_to_reg 12.50 0.00 0"));
    assert_eq!(rows[setup + 4], w("clk in_to_reg -3.25 -4.00 2"));
    // Hold has no row.
    let hold = rows.iter().position(|r| r == &w("Hold")).unwrap();
    assert_eq!(rows[hold + 1], w("no timed endpoint"));
    // The histogram.
    let h = rows
        .iter()
        .position(|r| r == &w("Setup slack histogram (endpoints, ps)"))
        .unwrap();
    assert_eq!(rows[h + 1], w("< 0.00 2"));
    assert_eq!(rows[h + 2], w(">= 0.00 7"));
}
