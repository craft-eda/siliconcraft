//! Tests of the timing exceptions (false paths, multicycle paths, maximum delays) through the
//! timer, on the hand library of `timer_tests`. Each value is checked against the same design
//! without the exception, so the difference is exactly what the exception moves.

#![allow(
    clippy::float_cmp,
    clippy::many_single_char_names,
    reason = "differences of exact clock edge times in numeric tests; t is a timer, f one \
              without the exception"
)]

use sc_api::diag::{Diagnostic, Location, Severity};
use sc_db::PortDir;

use crate::path::PathFilter;
use crate::timer::Timer;
use crate::timer::tests::{
    HEAD, SC, at, close, design, knobs, only, reg_to_reg, timer, timer_with,
};
use crate::types::El;

/// The slack of pin `name` for `el`, by edge; `None` when it has no check.
fn slack(t: &mut Timer, name: &str, el: El) -> Option<[f64; 2]> {
    let v = at(t, name);
    t.slack(v, SC, el).unwrap()
}

/// `slack(name, el)` with `extra` after `HEAD` on `reg_to_reg("DFF")`, less the slack without.
fn moved(extra: &str, name: &str, el: El) -> [f64; 2] {
    moved_on("", extra, name, el)
}

/// [`moved`] with `base` after `HEAD` in both timers.
fn moved_on(base: &str, extra: &str, name: &str, el: El) -> [f64; 2] {
    let snap = reg_to_reg("DFF");
    let (mut t, _) = timer(&snap, &format!("{HEAD}{base}{extra}"));
    let (mut f, _) = timer(&snap, &format!("{HEAD}{base}"));
    let a = slack(&mut t, name, el).unwrap();
    let b = slack(&mut f, name, el).unwrap();
    [a[0] - b[0], a[1] - b[1]]
}

fn close2(a: [f64; 2], d: f64) {
    close(a[0], d);
    close(a[1], d);
}

/// The text of the span of `d` in `src`.
fn span_text<'a>(src: &'a str, d: &Diagnostic) -> &'a str {
    match &d.locations[..] {
        [Location::Span { start, end, .. }] => &src[*start as usize..*end as usize],
        other => panic!("expected one span, got {other:?}"),
    }
}

/// A false path from the clock pin of `u_ff1` to the data pin of `u_ff2` leaves `u_ff2/D`
/// without a check, and the note names it; the other paths stay timed.
#[test]
fn false_path_from_to_removes_check() {
    let snap = reg_to_reg("DFF");
    let fp = "set_false_path -from [get_pins u_ff1/CK] -to [get_pins u_ff2/D]\n";
    let (mut t, _) = timer(&snap, &format!("{HEAD}{fp}"));
    let (mut f, _) = timer(&snap, HEAD);
    for el in El::ALL {
        assert!(slack(&mut t, "u_ff2/D", el).is_none(), "{el:?}");
        assert!(slack(&mut f, "u_ff2/D", el).is_some(), "{el:?}");
    }
    let notes = t.notes().unwrap().to_vec();
    let n = only(&notes, "TIM0511");
    assert_eq!(n.severity(), Severity::Note);
    assert_eq!(
        n.message,
        "1 endpoints are reached only by false paths and are not timed; first: `u_ff2/D`"
    );
    // Not counted as an endpoint no launch reaches (`u_ff1/D` is one: `din` has no delay).
    let n = only(&notes, "TIM0505");
    assert!(!n.message.contains("u_ff2/D"), "{}", n.message);
    // The worst slack leaves the endpoint out.
    let (wns, _) = t.wns_tns(SC, El::Late).unwrap();
    assert!(wns.is_none());
}

/// `u_ff1/Q` reaches `u_ff2/D` through two branches into `u_and`: `u_a1 .. u_a3` (slow) and
/// `u_b` (fast).
fn branches() -> sc_db::Snapshot {
    design(
        &[
            (
                "u_ff1",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_d"), ("Q", "n_q1")],
            ),
            ("u_a1", "INV", &[("A", "n_q1"), ("Y", "n_a1")]),
            ("u_a2", "INV", &[("A", "n_a1"), ("Y", "n_a2")]),
            ("u_a3", "INV", &[("A", "n_a2"), ("Y", "n_a3")]),
            ("u_b", "INV", &[("A", "n_q1"), ("Y", "n_b")]),
            (
                "u_and",
                "AND2",
                &[("A", "n_a3"), ("B", "n_b"), ("Y", "n_y")],
            ),
            (
                "u_ff2",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_y"), ("Q", "n_o")],
            ),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("din", PortDir::Input, "n_d"),
            ("dout", PortDir::Output, "n_o"),
        ],
    )
}

/// The setup slack at `u_ff2/D` of the worst path through pin `through` in `t`.
fn through_slack(t: &mut Timer, through: &str) -> f64 {
    let f = PathFilter {
        clock: None,
        endpoint: Some(at(t, "u_ff2/D")),
        through: Some(at(t, through)),
        tag: None,
        el: El::Late,
    };
    let paths = t.critical_paths(1, &f).unwrap();
    paths[0].slack
}

/// A false path through the slow branch leaves the fast branch checked: the slack at
/// `u_ff2/D` is that of the path through `u_b`.
#[test]
fn false_path_through_only_matching_branch() {
    let snap = branches();
    let (mut f, _) = timer(&snap, HEAD);
    let (s_a, s_b) = (
        through_slack(&mut f, "u_a3/Y"),
        through_slack(&mut f, "u_b/Y"),
    );
    assert!(s_a < s_b, "{s_a} {s_b}");
    let worst = |t: &mut Timer| {
        let s = slack(t, "u_ff2/D", El::Late).unwrap();
        s[0].min(s[1])
    };
    close(worst(&mut f), s_a);
    let (mut t, _) = timer(
        &snap,
        &format!("{HEAD}set_false_path -through [get_pins u_a2/Y]\n"),
    );
    close(worst(&mut t), s_b);
    close(through_slack(&mut t, "u_b/Y"), s_b);
    // A path through the false branch has no check any more.
    let f = PathFilter {
        clock: None,
        endpoint: None,
        through: Some(at(&mut t, "u_a2/Y")),
        tag: None,
        el: El::Late,
    };
    assert_eq!(t.critical_paths(1, &f).unwrap().len(), 0);
    // The hold side keeps the fast branch too.
    assert!(slack(&mut t, "u_ff2/D", El::Early).is_some());
}

/// `-through a -through b` matches a path through `a` then `b`, never one through `b` then
/// `a`.
#[test]
fn through_order_matters() {
    let snap = branches();
    let both = |order: &str| {
        let (mut t, _) = timer(&snap, &format!("{HEAD}set_false_path {order}\n"));
        slack(&mut t, "u_ff2/D", El::Late)
    };
    let (mut f, _) = timer(&snap, HEAD);
    let all = slack(&mut f, "u_ff2/D", El::Late).unwrap();
    // In path order the slow branch is false and the fast one is left.
    let s = both("-through [get_pins u_a1/Y] -through [get_pins u_a3/Y]").unwrap();
    close(s[0].min(s[1]), through_slack(&mut f, "u_b/Y"));
    // Against the path order nothing matches.
    let s = both("-through [get_pins u_a3/Y] -through [get_pins u_a1/Y]").unwrap();
    assert_eq!(s.map(f64::to_bits), all.map(f64::to_bits));
    // A required time crosses the pin that moves the state on: before `u_a2/Y` the slow
    // branch has the slack of the multicycle through it.
    let (mut m, _) = timer(
        &snap,
        &format!("{HEAD}set_multicycle_path 2 -setup -through [get_pins u_a2/Y]\n"),
    );
    let a = slack(&mut m, "u_a1/Y", El::Late).unwrap();
    let b = slack(&mut f, "u_a1/Y", El::Late).unwrap();
    close(a[0] - b[0], 1000.0);
    close(a[1] - b[1], 1000.0);
    // And a path walks back across it.
    let p = PathFilter {
        clock: None,
        endpoint: None,
        through: Some(at(&mut m, "u_a1/Y")),
        tag: None,
        el: El::Late,
    };
    let paths = m.critical_paths(1, &p).unwrap();
    assert_eq!(paths[0].endpoint_name, "u_ff2/D");
    close(paths[0].slack, a[0].min(a[1]));
}

/// A setup multicycle of 2 moves the setup edge one capture period (1000 ps) later.
#[test]
fn multicycle_setup_2_moves_edge() {
    let d = moved(
        "set_multicycle_path 2 -setup -from [get_pins u_ff1/CK] -to [get_pins u_ff2/D]\n",
        "u_ff2/D",
        El::Late,
    );
    close2(d, 1000.0);
    // `-start` counts launch periods, the same here.
    let d = moved(
        "set_multicycle_path 3 -setup -start -to [get_pins u_ff2/D]\n",
        "u_ff2/D",
        El::Late,
    );
    close2(d, 2000.0);
}

/// After a setup multicycle the hold edge is the new setup edge less one capture period, so
/// it moves with it (BC09 p. 264); a hold multicycle of N-1 moves it back.
#[test]
fn multicycle_hold_default_after_setup() {
    let mcp = "set_multicycle_path 3 -setup -to [get_pins u_ff2/D]\n";
    // The hold required time is 2000 later, so the hold slack is 2000 less.
    close2(moved(mcp, "u_ff2/D", El::Early), -2000.0);
    let back = format!("{mcp}set_multicycle_path 2 -hold -to [get_pins u_ff2/D]\n");
    close2(moved(&back, "u_ff2/D", El::Early), 0.0);
    // The setup side keeps its multicycle.
    close2(moved(&back, "u_ff2/D", El::Late), 2000.0);
}

/// `clk` (1000 ps) launches at `u_ff1`, `clk2` (500 ps) captures at `u_ff2`.
fn two_clocks() -> sc_db::Snapshot {
    design(
        &[
            (
                "u_ff1",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_d"), ("Q", "n_q1")],
            ),
            ("u_inv", "INV", &[("A", "n_q1"), ("Y", "n_q1b")]),
            (
                "u_ff2",
                "DFF",
                &[("CK", "n_clk2"), ("D", "n_q1b"), ("Q", "n_o")],
            ),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("clk2", PortDir::Input, "n_clk2"),
            ("din", PortDir::Input, "n_d"),
            ("dout", PortDir::Output, "n_o"),
        ],
    )
}

/// A hold multicycle counts launch periods by default (`-start`, BC09 p. 288) and capture
/// periods with `-end`.
#[test]
fn multicycle_hold_start_reference() {
    let clocks =
        format!("{HEAD}create_clock -name clk2 -period 500 -waveform {{0 250}} [get_ports clk2]\n");
    let snap = two_clocks();
    let (mut f, _) = timer(&snap, &clocks);
    let base = slack(&mut f, "u_ff2/D", El::Early).unwrap();
    for (opt, period) in [("", 1000.0), ("-start", 1000.0), ("-end", 500.0)] {
        let (mut t, _) = timer(
            &snap,
            &format!(
                "{clocks}set_multicycle_path 1 -hold {opt} -from [get_clocks clk] \
                 -to [get_clocks clk2]\n"
            ),
        );
        let s = slack(&mut t, "u_ff2/D", El::Early).unwrap();
        close(s[0] - base[0], period);
        close(s[1] - base[1], period);
    }
}

/// A maximum delay replaces the capture edge with the launch edge plus the value: the setup
/// required time is 300 - setup at a launch at 0, 700 earlier than the clock edge at 1000.
/// Hold is left as it is.
#[test]
fn max_delay_sets_required() {
    let md = "set_max_delay 300 -from [get_pins u_ff1/CK] -to [get_pins u_ff2/D]\n";
    close2(moved(md, "u_ff2/D", El::Late), -700.0);
    close2(moved(md, "u_ff2/D", El::Early), 0.0);
    // To an output port: the output delay still applies.
    close2(
        moved_on(
            "set_output_delay 50 -clock clk [get_ports dout]\n",
            "set_max_delay 400 -to [get_ports dout]\n",
            "dout",
            El::Late,
        ),
        -600.0,
    );
}

/// On one path a false path wins over a maximum delay, which wins over a multicycle,
/// whatever the order of the commands.
#[test]
fn precedence_false_over_max_over_multicycle() {
    let to = "-to [get_pins u_ff2/D]";
    let mcp = format!("set_multicycle_path 3 -setup {to}\n");
    let md = format!("set_max_delay 300 {to}\n");
    let fp = format!("set_false_path -setup {to}\n");
    // Max delay over multicycle, in both orders.
    close2(moved(&format!("{mcp}{md}"), "u_ff2/D", El::Late), -700.0);
    close2(moved(&format!("{md}{mcp}"), "u_ff2/D", El::Late), -700.0);
    // False path over both, in every place.
    let snap = reg_to_reg("DFF");
    for cmds in [
        format!("{fp}{md}{mcp}"),
        format!("{md}{fp}{mcp}"),
        format!("{mcp}{md}{fp}"),
    ] {
        let (mut t, _) = timer(&snap, &format!("{HEAD}{cmds}"));
        assert!(slack(&mut t, "u_ff2/D", El::Late).is_none(), "{cmds}");
        // `-setup` leaves hold, and the hold edge stays where the clock puts it.
        assert!(slack(&mut t, "u_ff2/D", El::Early).is_some(), "{cmds}");
    }
    close2(moved(&format!("{fp}{mcp}"), "u_ff2/D", El::Early), 0.0);
}

/// Within one kind a pin wins over a clock whatever the order; between two of one rank the
/// later command wins.
#[test]
fn specificity_pin_over_clock() {
    let pin = "set_multicycle_path 3 -setup -to [get_pins u_ff2/D]\n";
    let clock = "set_multicycle_path 2 -setup -from [get_clocks clk]\n";
    close2(moved(&format!("{pin}{clock}"), "u_ff2/D", El::Late), 2000.0);
    close2(moved(&format!("{clock}{pin}"), "u_ff2/D", El::Late), 2000.0);
    // A cell is between the two.
    let cell = "set_multicycle_path 4 -setup -to [get_cells u_ff2]\n";
    close2(moved(&format!("{pin}{cell}"), "u_ff2/D", El::Late), 2000.0);
    close2(
        moved(&format!("{clock}{cell}"), "u_ff2/D", El::Late),
        3000.0,
    );
    // Two pins: the later command.
    let other = "set_multicycle_path 5 -setup -from [get_pins u_ff1/CK]\n";
    close2(moved(&format!("{pin}{other}"), "u_ff2/D", El::Late), 4000.0);
    close2(moved(&format!("{other}{pin}"), "u_ff2/D", El::Late), 2000.0);
}

/// A maximum delay to a pin that is no endpoint needs path segmentation: `TIM0251` at the
/// command, naming the pin and the issue.
#[test]
fn max_delay_internal_pin_is_tim0251() {
    let snap = reg_to_reg("DFF");
    for (cmd, pin) in [
        ("set_max_delay 300 -to [get_pins u_inv/Y]", "u_inv/Y"),
        ("set_max_delay 300 -from [get_pins u_inv/A]", "u_inv/A"),
    ] {
        let text = format!("{HEAD}{cmd}\n");
        let Err(d) = timer_with(&snap, &text, &knobs()) else {
            panic!("{cmd} resolves");
        };
        assert_eq!(d.code().as_str(), "TIM0251", "{cmd}");
        assert_eq!(d.severity(), Severity::Error);
        assert!(d.message.contains(&format!("`{pin}`")), "{}", d.message);
        assert!(d.message.contains("#134"), "{}", d.message);
        assert_eq!(span_text(&text, &d), cmd);
    }
}

/// A false path or multicycle from a pin that starts no path matches nothing: `TIM0253`.
#[test]
fn false_path_from_internal_pin_is_tim0253() {
    let snap = reg_to_reg("DFF");
    let text = format!("{HEAD}set_false_path -from [get_pins u_inv/Y]\n");
    let Err(d) = timer_with(&snap, &text, &knobs()) else {
        panic!("resolves");
    };
    assert_eq!(d.code().as_str(), "TIM0253");
    assert!(d.message.contains("`u_inv/Y`"), "{}", d.message);
}

/// A multicycle without `-setup` or `-hold` applies to setup, with the note `TIM0252`.
#[test]
fn mcp_without_setup_or_hold_note_tim0252() {
    let mcp = "set_multicycle_path 2 -to [get_pins u_ff2/D]";
    let text = format!("{HEAD}{mcp}\n");
    let (_, notes) = timer(&reg_to_reg("DFF"), &text);
    let n = only(&notes, "TIM0252");
    assert_eq!(n.severity(), Severity::Note);
    assert_eq!(
        n.message,
        "`set_multicycle_path` has neither `-setup` nor `-hold`; it applies to setup"
    );
    assert_eq!(span_text(&text, &n), mcp);
    close2(moved(&format!("{mcp}\n"), "u_ff2/D", El::Late), 1000.0);
    // And the hold edge follows the setup edge.
    close2(moved(&format!("{mcp}\n"), "u_ff2/D", El::Early), -1000.0);
}

/// `-from` and `-to` take generated clocks: a false path from `clk` to the divided clock
/// `div` leaves the crossing unchecked.
#[test]
fn exception_clocks_may_be_generated() {
    let snap = design(
        &[
            (
                "u_div",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_din"), ("Q", "n_div")],
            ),
            (
                "u_src",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_din"), ("Q", "n_q")],
            ),
            (
                "u_ff",
                "DFF",
                &[("CK", "n_div"), ("D", "n_q"), ("Q", "n_o")],
            ),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("din", PortDir::Input, "n_din"),
            ("dout", PortDir::Output, "n_o"),
        ],
    );
    let gclk = format!(
        "{HEAD}create_generated_clock -name div -source [get_ports clk] -divide_by 2 \
         [get_pins u_div/Q]\n"
    );
    let (mut f, _) = timer(&snap, &gclk);
    assert!(slack(&mut f, "u_ff/D", El::Late).is_some());
    let (mut t, _) = timer(
        &snap,
        &format!("{gclk}set_false_path -from [get_clocks clk] -to [get_clocks div]\n"),
    );
    assert!(slack(&mut t, "u_ff/D", El::Late).is_none());
    // A multicycle to the generated clock counts its periods (2000 ps).
    let (mut m, _) = timer(
        &snap,
        &format!("{gclk}set_multicycle_path 2 -setup -to [get_clocks div]\n"),
    );
    let a = slack(&mut m, "u_ff/D", El::Late).unwrap();
    let b = slack(&mut f, "u_ff/D", El::Late).unwrap();
    close(a[0] - b[0], 2000.0);
    close(a[1] - b[1], 2000.0);
}
