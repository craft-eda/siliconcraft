//! Tests of the timing exceptions (false paths, multicycle paths, maximum delays) through the
//! timer, on the hand library of `timer_tests`. Each value is checked against the same design
//! without the exception, so the difference is exactly what the exception moves.

#![allow(
    clippy::float_cmp,
    clippy::many_single_char_names,
    reason = "differences of exact clock edge times in numeric tests; t is a timer, f one \
              without the exception"
)]

use std::fmt::Write as _;

use craft_api::diag::{Diagnostic, Location, Severity};
use craft_db::PortDir;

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
        [Location::Span { start, end, .. }] => {
            &src[craft_api::diag::text_index(*start)..craft_api::diag::text_index(*end)]
        }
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
fn branches() -> craft_db::Snapshot {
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
    let paths = t.critical_paths(crate::types::Scenario(0), 1, &f).unwrap();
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
    assert_eq!(
        t.critical_paths(crate::types::Scenario(0), 1, &f)
            .unwrap()
            .len(),
        0
    );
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
    let paths = m.critical_paths(crate::types::Scenario(0), 1, &p).unwrap();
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
fn two_clocks() -> craft_db::Snapshot {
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

/// A false path or multicycle from a pin that starts no path: the warning `TIM0253`, and the
/// pin is left out. A list left empty matches nothing, so no check is dropped or moved.
#[test]
fn false_path_from_internal_pin_is_tim0253() {
    let snap = reg_to_reg("DFF");
    let fp = "set_false_path -from [get_pins u_inv/Y]";
    let text = format!("{HEAD}{fp}\n");
    let (mut t, notes) = timer(&snap, &text);
    let d = only(&notes, "TIM0253");
    assert_eq!(d.severity(), Severity::Warning);
    assert!(d.message.contains("`u_inv/Y`"), "{}", d.message);
    assert!(d.message.contains("-from` the clock"), "{}", d.message);
    assert_eq!(span_text(&text, &d), fp);
    assert_eq!(t.resolved().exceptions.len(), 0);
    let (mut f, _) = timer(&snap, HEAD);
    for el in El::ALL {
        assert_eq!(
            slack(&mut t, "u_ff2/D", el).map(|s| s.map(f64::to_bits)),
            slack(&mut f, "u_ff2/D", el).map(|s| s.map(f64::to_bits))
        );
    }
}

/// Two maximum delays on one path: the smaller is checked (BC09 p. 223), whatever their
/// specificity or order. A wide one of 300 ps from the clock and a local one of 500 ps to the
/// pin: the wide one wins.
#[test]
fn two_max_delays_the_smaller_is_checked() {
    let wide = "set_max_delay 300 -from [get_clocks clk]\n";
    let local = "set_max_delay 500 -to [get_pins u_ff2/D]\n";
    close2(
        moved(&format!("{wide}{local}"), "u_ff2/D", El::Late),
        -700.0,
    );
    close2(
        moved(&format!("{local}{wide}"), "u_ff2/D", El::Late),
        -700.0,
    );
    let local = "set_max_delay 200 -to [get_pins u_ff2/D]\n";
    close2(
        moved(&format!("{wide}{local}"), "u_ff2/D", El::Late),
        -800.0,
    );
}

/// One instance: name, cell and pins.
type Inst<'a> = (&'a str, &'a str, &'a [(&'a str, &'a str)]);

/// `n` independent flop pairs `s<i> -> d<i>` on `clk`.
fn pairs(n: usize) -> craft_db::Snapshot {
    let names: Vec<[String; 6]> = (0..n)
        .map(|i| {
            [
                format!("s{i}"),
                format!("d{i}"),
                format!("n_q{i}"),
                format!("n_o{i}"),
                format!("n_x{i}"),
                String::new(),
            ]
        })
        .collect();
    let pins: Vec<[[(&str, &str); 3]; 2]> = names
        .iter()
        .map(|x| {
            [
                [("CK", "n_clk"), ("D", "n_d"), ("Q", x[2].as_str())],
                [("CK", "n_clk"), ("D", x[2].as_str()), ("Q", x[4].as_str())],
            ]
        })
        .collect();
    let mut insts: Vec<Inst<'_>> = Vec::new();
    for (x, p) in names.iter().zip(&pins) {
        insts.push((x[0].as_str(), "DFF", &p[0][..]));
        insts.push((x[1].as_str(), "DFF", &p[1][..]));
    }
    design(
        &insts,
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("din", PortDir::Input, "n_d"),
        ],
    )
}

/// 500 point-to-point maximum delays: each pair is checked against its own value, the
/// launches start in 500 states (the empty state makes 501), the note `TIM0513` gives the
/// count, and a smaller `timing.exc_states` than the states needed is `TIM0512`.
#[test]
fn many_point_to_point_exceptions() {
    let n = 500;
    let snap = pairs(n);
    let mut sdc = HEAD.to_owned();
    for i in 0..n {
        let _ = writeln!(
            sdc,
            "set_max_delay {} -from [get_pins s{i}/CK] -to [get_pins d{i}/D]",
            100 + i
        );
    }
    let (mut t, _) = timer(&snap, &sdc);
    let (mut f, _) = timer(&snap, HEAD);
    for i in [0, 1, 250, n - 1] {
        let name = format!("d{i}/D");
        let a = slack(&mut t, &name, El::Late).unwrap();
        let b = slack(&mut f, &name, El::Late).unwrap();
        #[allow(clippy::cast_precision_loss, reason = "a small count")]
        let want = (100 + i) as f64 - 1000.0;
        close(a[0] - b[0], want);
        close(a[1] - b[1], want);
    }
    assert_eq!(
        t.tags(crate::types::Scenario(0)).unwrap().states().len(),
        n + 1
    );
    let notes = t.notes().unwrap().to_vec();
    let d = only(&notes, "TIM0513");
    assert_eq!(d.severity(), Severity::Note);
    assert!(
        d.message.starts_with("501 exception states"),
        "{}",
        d.message
    );
    // Beyond the knob.
    let k = crate::knobs::TimingKnobs {
        exc_states: 100,
        ..knobs()
    };
    let (mut t, _) = timer_with(&snap, &sdc, &k).unwrap();
    let Err(e) = t.update(&craft_kernel::Job::new(None)) else {
        panic!("more states than the knob allows");
    };
    assert_eq!(e.code().as_str(), "TIM0512");
    assert_eq!(e.severity(), Severity::Error);
    assert!(e.message.contains("need at least "), "{}", e.message);
    assert!(
        e.message.contains("`timing.exc_states` (100)"),
        "{}",
        e.message
    );
}

/// A `-through` pin of the ideal clock network carries no data, so the exception never
/// matches there: the warning `TIM0255`, and the checks stay.
#[test]
fn through_a_clock_network_pin_is_tim0255() {
    let snap = reg_to_reg("DFF");
    let fp = "set_false_path -through [get_pins u_ff2/CK]";
    let text = format!("{HEAD}{fp}\n");
    let (mut t, notes) = timer(&snap, &text);
    let d = only(&notes, "TIM0255");
    assert_eq!(d.severity(), Severity::Warning);
    assert!(d.message.contains("`u_ff2/CK`"), "{}", d.message);
    assert_eq!(span_text(&text, &d), fp);
    assert!(slack(&mut t, "u_ff2/D", El::Late).is_some());
}

/// `-from` the port a clock is defined on starts no data path: the warning `TIM0256`, which
/// advises `-from` the clock.
#[test]
fn from_a_clock_port_is_tim0256() {
    let snap = reg_to_reg("DFF");
    let fp = "set_false_path -from [get_ports clk]";
    let text = format!("{HEAD}{fp}\n");
    let (mut t, notes) = timer(&snap, &text);
    let d = only(&notes, "TIM0256");
    assert_eq!(d.severity(), Severity::Warning);
    assert!(d.message.contains("`clk`"), "{}", d.message);
    assert!(
        d.message.contains("-from [get_clocks clk]"),
        "{}",
        d.message
    );
    assert!(slack(&mut t, "u_ff2/D", El::Late).is_some());
}

/// `din -> u_inv -> dout` with no I/O delay.
fn port_to_port() -> craft_db::Snapshot {
    design(
        &[("u_inv", "INV", &[("A", "n_d"), ("Y", "n_o")])],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("din", PortDir::Input, "n_d"),
            ("dout", PortDir::Output, "n_o"),
        ],
    )
}

/// A maximum delay from an input port to an output port with no I/O delay: the path starts at
/// 0 at the port and is checked against the value at the output.
#[test]
fn unclocked_max_delay_port_to_port() {
    let snap = port_to_port();
    let env =
        format!("{HEAD}set_input_transition 20 [get_ports din]\nset_load 4 [get_ports dout]\n");
    let (mut f, notes) = timer(&snap, &env);
    assert!(slack(&mut f, "dout", El::Late).is_none());
    assert!(notes.iter().any(|d| d.code().as_str() == "TIM0501"));
    let (mut t, notes) = timer(
        &snap,
        &format!("{env}set_max_delay 100 -from [get_ports din] -to [get_ports dout]\n"),
    );
    assert!(
        !notes.iter().any(|d| d.code().as_str() == "TIM0501"),
        "{notes:?}"
    );
    let s = slack(&mut t, "dout", El::Late).unwrap();
    close(s[0], 100.0 - crate::timer::tests::inv_d(true, 20.0, 4.0));
    close(s[1], 100.0 - crate::timer::tests::inv_d(false, 20.0, 4.0));
    // The path walks back to the port.
    let f = PathFilter {
        clock: None,
        endpoint: Some(at(&mut t, "dout")),
        through: None,
        tag: None,
        el: El::Late,
    };
    let p = t
        .critical_paths(crate::types::Scenario(0), 1, &f)
        .unwrap()
        .remove(0);
    close(p.slack, s[0].min(s[1]));
    assert_eq!(p.launch.kind, crate::path::StartKind::InputPort);
    assert_eq!(p.launch.name, "din");
}

/// The clocks of the BC09 section 8.8 examples: `clk` launches at `u_ff1`, `clk2` captures
/// at `u_ff2`.
fn bc09_clocks(launch: u32, capture: u32) -> String {
    format!(
        "set_units -time ps -capacitance fF\n\
         create_clock -name clk -period {launch} -waveform {{0 {}}} [get_ports clk]\n\
         create_clock -name clk2 -period {capture} -waveform {{0 {}}} [get_ports clk2]\n",
        launch / 2,
        capture / 2
    )
}

/// The capture edge time of the worst path to `u_ff2/D` for `el`.
fn capture_edge(t: &mut Timer, el: El) -> f64 {
    let f = PathFilter {
        clock: None,
        endpoint: Some(at(t, "u_ff2/D")),
        through: None,
        tag: None,
        el,
    };
    t.critical_paths(crate::types::Scenario(0), 1, &f).unwrap()[0]
        .capture
        .as_ref()
        .unwrap()
        .capture
        .edge_time
}

/// BC09 section 8.8.1, pp. 285 to 288: from a 20 ns clock to a 5 ns clock, a setup multicycle
/// of 4 with `-end` puts the setup edge at 20 ns, the default hold edge at 15 ns, and a hold
/// multicycle of 3 with `-end` moves it back to 0.
#[test]
fn bc09_slow_to_fast_end_4_3() {
    let base = bc09_clocks(20_000, 5_000);
    let mcp = format!(
        "{base}set_multicycle_path 4 -setup -end -from [get_clocks clk] -to [get_clocks clk2]\n"
    );
    let (mut t, _) = timer(&two_clocks(), &mcp);
    close(capture_edge(&mut t, El::Late), 20_000.0);
    close(capture_edge(&mut t, El::Early), 15_000.0);
    let (mut t, _) = timer(
        &two_clocks(),
        &format!(
            "{mcp}set_multicycle_path 3 -hold -end -from [get_clocks clk] -to [get_clocks clk2]\n"
        ),
    );
    close(capture_edge(&mut t, El::Late), 20_000.0);
    close(capture_edge(&mut t, El::Early), 0.0);
}

/// BC09 section 8.8.2, pp. 289 to 294: from a 5 ns clock to a 20 ns clock the closest setup
/// is 5 ns (launch at 15, capture at 20); a setup multicycle of 2 with `-start` moves the
/// launch to 10 ns, 10 ns before the capture, and a hold multicycle of 1 with `-start` puts
/// the hold edge back at 0.
#[test]
fn bc09_fast_to_slow_start_2_1() {
    let base = bc09_clocks(5_000, 20_000);
    let (mut f, _) = timer(&two_clocks(), &base);
    close(capture_edge(&mut f, El::Late), 5_000.0);
    close(capture_edge(&mut f, El::Early), 0.0);
    let (mut t, _) = timer(
        &two_clocks(),
        &format!(
            "{base}set_multicycle_path 2 -setup -start -from [get_clocks clk] -to [get_clocks clk2]\n\
             set_multicycle_path 1 -hold -start -from [get_clocks clk] -to [get_clocks clk2]\n"
        ),
    );
    close(capture_edge(&mut t, El::Late), 10_000.0);
    close(capture_edge(&mut t, El::Early), 0.0);
}

/// One latch on clock `p`, open from 0 to 500, between `din` and `dout`; the input delay
/// launches at 500 and arrives at 1600, for the pulse that opens at 1000 and closes at 1500.
fn latch_timer(extra: &str) -> Timer {
    let snap = design(
        &[("u_l", "LAT", &[("D", "n_d"), ("G", "n_ck"), ("Q", "n_q")])],
        &[
            ("ck", PortDir::Input, "n_ck"),
            ("din", PortDir::Input, "n_d"),
            ("dout", PortDir::Output, "n_q"),
        ],
    );
    let sdc = format!(
        "set_units -time ps -capacitance fF\n\
         create_clock -name p -period 1000 -waveform {{0 500}} [get_ports ck]\n\
         set_input_delay 1100 -clock p -clock_fall [get_ports din]\n\
         set_input_transition 20 [get_ports din]\n\
         set_output_delay 100 -clock p [get_ports dout]\n\
         set_load 4 [get_ports dout]\n{extra}"
    );
    timer(&snap, &sdc).0
}

/// A setup multicycle of 2 at a latch moves its pulse a period on: it opens at 2000, after the
/// data at 1600, so nothing is borrowed and the slack is 400.
#[test]
fn latch_multicycle_moves_the_window() {
    let mut t = latch_timer("set_multicycle_path 2 -setup -to [get_pins u_l/D]\n");
    close2(slack(&mut t, "u_l/D", El::Late).unwrap(), 400.0);
}

/// A maximum delay at a latch bounds its borrow window: launched at 500 with 700 ps the window
/// ends at 1200 less setup, so the latch borrows up to 200 less setup. With 300 ps the limit, 800,
/// is before the opening edge at 1000: no time can be borrowed, and the check is a plain setup
/// check at the limit, 800 less setup against the arrival at 1600. The limit is never moved to the
/// opening edge, so 200 ps less of maximum delay are 200 ps less of slack on both sides of it.
#[test]
fn latch_max_delay_bounds_the_borrow_window() {
    let setup = crate::timer::tests::setup;
    let mut t = latch_timer("set_max_delay 700 -to [get_pins u_l/D]\n");
    let s = slack(&mut t, "u_l/D", El::Late).unwrap();
    close(s[0], -400.0 - setup(true, 20.0, 0.0));
    close(s[1], -400.0 - setup(false, 20.0, 0.0));
    let mut t = latch_timer("set_max_delay 300 -to [get_pins u_l/D]\n");
    let s = slack(&mut t, "u_l/D", El::Late).unwrap();
    close(s[0], -800.0 - setup(true, 20.0, 0.0));
    close(s[1], -800.0 - setup(false, 20.0, 0.0));
    let f = PathFilter {
        clock: None,
        endpoint: Some(at(&mut t, "u_l/D")),
        through: None,
        tag: None,
        el: El::Late,
    };
    let p = t
        .critical_paths(crate::types::Scenario(0), 1, &f)
        .unwrap()
        .remove(0);
    let c = p.capture.unwrap().capture;
    assert_eq!(c.label, crate::checks::flop::CheckLabel::LibSetup);
}

/// An ordinary latch whose window ends before it opens: open from 0 to 500 with a setup
/// uncertainty of 600, the window of the pulse that opens at 1000 ends at 1500 less 600 less
/// setup, 900 less setup. Data at 950, 50 before the opening, fails by 50 plus setup: a setup
/// check at the end of the window, never the time to the opening edge.
#[test]
fn a_latch_window_that_ends_before_it_opens_is_a_setup_check() {
    let snap = design(
        &[("u_l", "LAT", &[("D", "n_d"), ("G", "n_ck"), ("Q", "n_q")])],
        &[
            ("ck", PortDir::Input, "n_ck"),
            ("din", PortDir::Input, "n_d"),
            ("dout", PortDir::Output, "n_q"),
        ],
    );
    let sdc = "set_units -time ps -capacitance fF\n\
               create_clock -name p -period 1000 -waveform {0 500} [get_ports ck]\n\
               set_clock_uncertainty -setup 600 [get_clocks p]\n\
               set_input_delay 950 -clock p [get_ports din]\n\
               set_input_transition 20 [get_ports din]\n";
    let (mut t, _) = timer(&snap, sdc);
    let setup = crate::timer::tests::setup;
    let s = slack(&mut t, "u_l/D", El::Late).unwrap();
    close(s[0], -50.0 - setup(true, 20.0, 0.0));
    close(s[1], -50.0 - setup(false, 20.0, 0.0));
}

/// A path with no launch clock (from an input port without an input delay that a maximum
/// delay starts) at the data pin of a latch is checked like at a flop: against the delay less
/// the setup time, with no pulse to borrow in; it does not pass the latch, whose output keeps
/// the paths of the latch clock only.
#[test]
fn an_unclocked_path_ends_at_a_latch_data_pin() {
    let snap = design(
        &[("u_l", "LAT", &[("D", "n_d"), ("G", "n_ck"), ("Q", "n_q")])],
        &[
            ("ck", PortDir::Input, "n_ck"),
            ("din", PortDir::Input, "n_d"),
            ("dout", PortDir::Output, "n_q"),
        ],
    );
    let base = "set_units -time ps -capacitance fF\n\
                create_clock -name p -period 1000 -waveform {0 500} [get_ports ck]\n\
                set_input_transition 20 [get_ports din]\n\
                set_output_delay 100 -clock p [get_ports dout]\n\
                set_load 4 [get_ports dout]\n";
    let (mut f, _) = timer(&snap, base);
    assert!(slack(&mut f, "u_l/D", El::Late).is_none());
    let (mut t, _) = timer(
        &snap,
        &format!("{base}set_max_delay 300 -from [get_ports din] -to [get_pins u_l/D]\n"),
    );
    let setup = crate::timer::tests::setup;
    let s = slack(&mut t, "u_l/D", El::Late).unwrap();
    close(s[0], 300.0 - setup(true, 20.0, 0.0));
    close(s[1], 300.0 - setup(false, 20.0, 0.0));
    assert!(slack(&mut t, "u_l/D", El::Early).is_none());
    // The latch output carries what it carried without the maximum delay.
    let q = at(&mut t, "u_l/Q");
    let w = at(&mut f, "u_l/Q");
    let bits = |a: Vec<(crate::types::TagId, [[f64; 2]; 2])>| -> Vec<u64> {
        a.iter()
            .flat_map(|r| r.1.iter().flatten().map(|x| x.to_bits()))
            .collect()
    };
    assert_eq!(
        bits(t.arrival(q, SC).unwrap()),
        bits(f.arrival(w, SC).unwrap())
    );
}

/// `u_ff -> u_x -> dout` and `u_ff -> dout2`, no output delay on either port.
fn reg_to_outputs() -> craft_db::Snapshot {
    design(
        &[
            (
                "u_ff",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_d"), ("Q", "n_q")],
            ),
            ("u_x", "INV", &[("A", "n_q"), ("Y", "n_o")]),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("din", PortDir::Input, "n_d"),
            ("dout", PortDir::Output, "n_o"),
            ("dout2", PortDir::Output, "n_q"),
        ],
    )
}

/// The setup slack of `name` by edge and whether WNS counts it, with `TIM0501` in neither the
/// build notes nor the notes of the update for it.
fn checked(t: &mut Timer, notes: &[Diagnostic], name: &str) -> [f64; 2] {
    let s = slack(t, name, El::Late).unwrap();
    let (wns, _) = t.wns_tns(SC, El::Late).unwrap();
    assert!(wns.unwrap() <= s[0].min(s[1]), "{wns:?} {s:?}");
    let later = t.notes().unwrap().to_vec();
    for d in notes.iter().chain(&later) {
        if d.code().as_str() == "TIM0501" {
            assert!(!d.message.contains(&format!("`{name}`")), "{}", d.message);
        }
    }
    s
}

/// An output port without an output delay is an endpoint with a check when a maximum delay
/// applies to a path to it: from a port with no `-to`, through a pin only, or from a clock.
/// The check is the launch edge plus the value; it counts in WNS and is not `TIM0501`. An
/// output that a maximum delay could end at and that no matching path reaches is `TIM0501`.
#[test]
fn max_delays_make_outputs_without_delay_endpoints() {
    // From a port, with no `-to`.
    let snap = port_to_port();
    let env =
        format!("{HEAD}set_input_transition 20 [get_ports din]\nset_load 4 [get_ports dout]\n");
    let (mut t, notes) = timer(
        &snap,
        &format!("{env}set_max_delay 100 -from [get_ports din]\n"),
    );
    let s = checked(&mut t, &notes, "dout");
    close(s[0], 100.0 - crate::timer::tests::inv_d(true, 20.0, 4.0));
    // Through a pin only, and from a clock to the port: against the arrival from the clock
    // edge at 0.
    let snap = reg_to_outputs();
    for (cmd, d) in [
        ("set_max_delay 300 -through [get_pins u_x/Y]", 300.0),
        (
            "set_max_delay 400 -from [get_clocks clk] -to [get_ports dout]",
            400.0,
        ),
    ] {
        let (mut t, notes) = timer(&snap, &format!("{HEAD}{cmd}\n"));
        let a = crate::timer::tests::late(&mut t, "dout");
        let s = checked(&mut t, &notes, "dout");
        close(s[0], d - a[0]);
        close(s[1], d - a[1]);
        let rows = t.summary(SC).unwrap();
        assert!(
            rows.iter()
                .any(|r| r.group == crate::path::PathGroup::Unclocked),
            "{cmd}"
        );
    }
    // `dout2` could end the maximum delay with no `-to` but no path through `u_x` reaches it.
    let (mut t, _) = timer(
        &snap,
        &format!("{HEAD}set_max_delay 300 -through [get_pins u_x/Y]\n"),
    );
    assert!(slack(&mut t, "dout2", El::Late).is_none());
    let notes = t.notes().unwrap().to_vec();
    let d = only(&notes, "TIM0501");
    assert!(d.message.contains("`dout2`"), "{}", d.message);
    assert!(!d.message.contains("`dout`"), "{}", d.message);
}

/// An output without an output delay whose maximum delay a false path overrides has no slack
/// because of the false path: `TIM0511`, not the `TIM0501` of no capture clock.
#[test]
fn a_false_path_at_an_output_without_delay_is_not_tim0501() {
    let snap = reg_to_outputs();
    let (mut t, _) = timer(
        &snap,
        &format!(
            "{HEAD}set_max_delay 300 -through [get_pins u_x/Y]\n\
             set_false_path -to [get_ports dout]\n"
        ),
    );
    assert!(slack(&mut t, "dout", El::Late).is_none());
    let notes = t.notes().unwrap().to_vec();
    let d = only(&notes, "TIM0511");
    assert!(d.message.contains("`dout`"), "{}", d.message);
    for d in &notes {
        if d.code().as_str() == "TIM0501" {
            assert!(!d.message.contains("`dout`"), "{}", d.message);
        }
    }
}

/// A clock of the constraints named like the group of the checks with no capture clock is
/// another clock: it captures `dout2` in rows of its own, the checks with no capture clock
/// (`dout`) are in the unclocked group, and a path query for the clock finds only its paths.
#[test]
fn a_clock_named_unclocked_is_not_the_unclocked_group() {
    let snap = reg_to_outputs();
    let (mut t, _) = timer(
        &snap,
        &format!(
            "{HEAD}create_clock -name {{(unclocked)}} -period 1000\n\
             set_output_delay 50 -clock {{(unclocked)}} [get_ports dout2]\n\
             set_max_delay 400 -to [get_ports dout]\n"
        ),
    );
    let user = t
        .resolved()
        .clocks
        .iter()
        .position(|c| c.name == "(unclocked)")
        .unwrap();
    let user = crate::types::ClockId(u32::try_from(user).unwrap());
    let rows = t.summary(SC).unwrap();
    assert!(
        rows.iter()
            .any(|r| r.group == crate::path::PathGroup::Unclocked)
    );
    assert!(
        rows.iter()
            .any(|r| r.group == crate::path::PathGroup::Clock(user))
    );
    let f = PathFilter {
        clock: Some(user),
        endpoint: None,
        through: None,
        tag: None,
        el: El::Late,
    };
    let paths = t.critical_paths(crate::types::Scenario(0), 10, &f).unwrap();
    assert_eq!(paths.len(), 1);
    assert_eq!(paths[0].endpoint_name, "dout2");
    let f = PathFilter { clock: None, ..f };
    let names: Vec<String> = t
        .critical_paths(crate::types::Scenario(0), 10, &f)
        .unwrap()
        .iter()
        .map(|p| p.endpoint_name.clone())
        .collect();
    assert!(names.contains(&"dout".to_owned()), "{names:?}");
}

/// `-through` a clock gate cell: its enable pin is a data pin, so paths pass the cell and
/// there is no `TIM0255`; `-through` its clock pin is.
#[test]
fn through_a_clock_gate_cell_is_not_tim0255() {
    let snap = design(
        &[
            (
                "u_g",
                "ICG",
                &[("CLK", "n_clk"), ("GATE", "n_en"), ("GCLK", "n_gclk")],
            ),
            (
                "u_ff",
                "DFF",
                &[("CK", "n_gclk"), ("D", "n_din"), ("Q", "n_o")],
            ),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("en", PortDir::Input, "n_en"),
            ("din", PortDir::Input, "n_din"),
            ("dout", PortDir::Output, "n_o"),
        ],
    );
    let (_, notes) = timer(
        &snap,
        &format!("{HEAD}set_false_path -through [get_cells u_g]\n"),
    );
    assert!(
        !notes.iter().any(|d| d.code().as_str() == "TIM0255"),
        "{notes:?}"
    );
    let (_, notes) = timer(
        &snap,
        &format!("{HEAD}set_false_path -through [get_pins u_g/CLK]\n"),
    );
    let d = only(&notes, "TIM0255");
    assert!(d.message.contains("pin `u_g/CLK`"), "{}", d.message);
}

/// An instance with owned names: name, cell and `(pin, net)`.
type Owned = (String, &'static str, Vec<(String, String)>);

/// 64 flops `s<i>` into an OR tree, through `u_x`, into `d`: one tag per launching flop
/// reaches `u_x/Y`, each in its own state.
fn or_tree(n: usize) -> craft_db::Snapshot {
    let mut owned: Vec<Owned> = Vec::new();
    let mut level: Vec<String> = Vec::new();
    for i in 0..n {
        owned.push((
            format!("s{i}"),
            "DFF",
            vec![
                ("CK".into(), "n_clk".into()),
                ("D".into(), "n_d".into()),
                ("Q".into(), format!("n_s{i}")),
            ],
        ));
        level.push(format!("n_s{i}"));
    }
    let mut k = 0;
    while level.len() > 1 {
        let mut next = Vec::new();
        for pair in level.chunks(2) {
            let out = format!("n_t{k}");
            owned.push((
                format!("u_or{k}"),
                "OR2",
                vec![
                    ("A".into(), pair[0].clone()),
                    ("B".into(), pair[1].clone()),
                    ("Y".into(), out.clone()),
                ],
            ));
            next.push(out);
            k += 1;
        }
        level = next;
    }
    owned.push((
        "u_x".into(),
        "INV",
        vec![("A".into(), level[0].clone()), ("Y".into(), "n_x".into())],
    ));
    owned.push((
        "d".into(),
        "DFF",
        vec![
            ("CK".into(), "n_clk".into()),
            ("D".into(), "n_x".into()),
            ("Q".into(), "n_o".into()),
        ],
    ));
    let pins: Vec<Vec<(&str, &str)>> = owned
        .iter()
        .map(|x| x.2.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect())
        .collect();
    let insts: Vec<Inst<'_>> = owned
        .iter()
        .zip(&pins)
        .map(|(x, p)| (x.0.as_str(), x.1, &p[..]))
        .collect();
    design(
        &insts,
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("din", PortDir::Input, "n_d"),
        ],
    )
}

/// Many `-through` exceptions meet at one vertex: 64 tags of 64 launch states reach `u_x/Y`,
/// which moves each on and merges none. A maximum delay through it (in every state) wins over
/// the multicycles, and a multicycle of `s7` only is set where its state alone completes.
#[test]
fn many_through_states_meet_at_one_vertex() {
    let n = 64;
    let snap = or_tree(n);
    let mut sdc = HEAD.to_owned();
    for i in 0..n {
        let _ = writeln!(
            sdc,
            "set_multicycle_path 2 -setup -from [get_pins s{i}/CK] -through [get_pins u_x/Y]"
        );
    }
    let (mut f, _) = timer(&snap, HEAD);
    let (mut m, _) = timer(&snap, &sdc);
    // Every path has its multicycle: the slack moves by one period.
    let a = slack(&mut m, "d/D", El::Late).unwrap();
    let b = slack(&mut f, "d/D", El::Late).unwrap();
    close(a[0] - b[0], 1000.0);
    close(a[1] - b[1], 1000.0);
    let x = at(&mut m, "u_x/Y");
    assert_eq!(m.arrival(x, SC).unwrap().len(), n);
    let _ = writeln!(sdc, "set_max_delay 300 -through [get_pins u_x/Y]");
    let (mut t, _) = timer(&snap, &sdc);
    let a = slack(&mut t, "d/D", El::Late).unwrap();
    close(a[0] - b[0], -700.0);
    close(a[1] - b[1], -700.0);
    let x = at(&mut t, "u_x/Y");
    assert_eq!(t.arrival(x, SC).unwrap().len(), n);
    // A multicycle of `s7` only: its state alone completes at `u_x/Y`, so only the path from
    // `s7` moves.
    let (mut o, _) = timer(
        &snap,
        &format!(
            "{HEAD}set_multicycle_path 3 -setup -from [get_pins s7/CK] -through [get_pins u_x/Y]\n"
        ),
    );
    let through = |t: &mut Timer, f: &mut Timer, pin: &str| {
        let filter = |t: &mut Timer| PathFilter {
            clock: None,
            endpoint: Some(at(t, "d/D")),
            through: Some(at(t, pin)),
            tag: None,
            el: El::Late,
        };
        let a = filter(t);
        let b = filter(f);
        t.critical_paths(crate::types::Scenario(0), 1, &a).unwrap()[0].slack
            - f.critical_paths(crate::types::Scenario(0), 1, &b).unwrap()[0].slack
    };
    close(through(&mut o, &mut f, "s7/Q"), 2000.0);
    close(through(&mut o, &mut f, "s8/Q"), 0.0);
}
/// `-rise_to` and `-fall_to` select the edge of the data at the endpoint.
#[test]
fn rise_to_and_fall_to_select_the_data_edge() {
    let snap = reg_to_reg("DFF");
    let (mut f, _) = timer(&snap, HEAD);
    let base = slack(&mut f, "u_ff2/D", El::Late).unwrap();
    let (mut t, _) = timer(
        &snap,
        &format!("{HEAD}set_false_path -rise_to [get_pins u_ff2/D]\n"),
    );
    let s = slack(&mut t, "u_ff2/D", El::Late).unwrap();
    assert_eq!(s[0], f64::INFINITY);
    assert_eq!(s[1].to_bits(), base[1].to_bits());
    let (mut t, _) = timer(
        &snap,
        &format!("{HEAD}set_max_delay 300 -fall_to [get_pins u_ff2/D]\n"),
    );
    let s = slack(&mut t, "u_ff2/D", El::Late).unwrap();
    assert_eq!(s[0].to_bits(), base[0].to_bits());
    close(s[1] - base[1], -700.0);
}

/// `-to` a clock on an exception with a `-from`: it applies where that clock captures.
#[test]
fn to_clock_on_a_tracked_exception() {
    let snap = reg_to_reg("DFF");
    let virt = "create_clock -name v -period 500\n";
    let (mut t, _) = timer(
        &snap,
        &format!("{HEAD}{virt}set_false_path -from [get_pins u_ff1/CK] -to [get_clocks clk]\n"),
    );
    assert!(slack(&mut t, "u_ff2/D", El::Late).is_none());
    let (mut t, _) = timer(
        &snap,
        &format!("{HEAD}{virt}set_false_path -from [get_pins u_ff1/CK] -to [get_clocks v]\n"),
    );
    assert!(slack(&mut t, "u_ff2/D", El::Late).is_some());
}

/// `-rise_to` or `-fall_to` with a clock: no held source says whether the edge is that of the
/// clock or of the data, so the timer refuses it (`TIM0257`).
#[test]
fn rise_to_a_clock_is_tim0257() {
    let snap = reg_to_reg("DFF");
    let fp = "set_false_path -rise_to [get_clocks clk]";
    let text = format!("{HEAD}{fp}\n");
    let Err(d) = timer_with(&snap, &text, &knobs()) else {
        panic!("resolves");
    };
    assert_eq!(d.code().as_str(), "TIM0257");
    assert_eq!(d.severity(), Severity::Error);
    assert_eq!(span_text(&text, &d), fp);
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

/// The forward pass gives the same bits whatever the number of vertices of a level it
/// computes at once: one at a time and a whole level, with pending exception states in the
/// level (a `-through` that a level moves on).
#[test]
fn forward_values_do_not_depend_on_the_piece_size() {
    let snap = branches();
    let (t, _) = timer(
        &snap,
        &format!(
            "{HEAD}set_false_path -through [get_pins u_a1/Y] -through [get_pins u_a3/Y]\n\
             set_multicycle_path 2 -setup -through [get_pins u_b/Y]\n"
        ),
    );
    let job = craft_kernel::Job::new(None);
    let run = |piece: usize| {
        let mut vals = t.sv[0].vals.clone();
        let mut tags = crate::prop::tags::TagTable::new();
        let out = crate::prop::fwd::forward_in_pieces(
            &t.env(),
            &mut vals,
            &mut tags,
            t.grain,
            piece,
            &job,
        )
        .unwrap();
        let bits = |x: &[f64]| x.iter().map(|v| v.to_bits()).collect::<Vec<_>>();
        let delays: Vec<u64> = out
            .arc_delay
            .iter()
            .flat_map(|d| d.into_iter().flatten().flatten().map(f64::to_bits))
            .collect();
        (
            bits(&vals.slew),
            bits(&vals.arrival),
            vals.tag_slots.clone(),
            vals.tag_lo.clone(),
            vals.tag_hi.clone(),
            delays,
            tags.states().len(),
        )
    };
    let whole = run(usize::MAX);
    assert!(whole.6 > 1, "the level moves exception states on");
    assert_eq!(run(1), whole);
    assert_eq!(run(2), whole);
}

/// `-rise_through` and `-fall_through` keep the paths whose edge at the pin is the other one.
/// The slow branch of `branches` inverts at every cell: a rising edge at `u_a2/Y` is a falling
/// edge at `u_ff2/D`, and the other way round.
#[test]
fn rise_through_and_fall_through_split_the_paths_by_the_edge_at_the_pin() {
    let snap = branches();
    let late = |extra: &str, name: &str| {
        let (mut t, _) = timer(&snap, &format!("{HEAD}{extra}"));
        slack(&mut t, name, El::Late).unwrap()
    };
    let base = late("", "u_ff2/D");
    let rise = late(
        "set_false_path -rise_through [get_pins u_a2/Y]\n",
        "u_ff2/D",
    );
    let fall = late(
        "set_false_path -fall_through [get_pins u_a2/Y]\n",
        "u_ff2/D",
    );
    let both = late("set_false_path -through [get_pins u_a2/Y]\n", "u_ff2/D");
    // Index 0 is the rising edge at the endpoint. The slow branch falls at the endpoint when it
    // rises at `u_a2/Y`, so `-rise_through` frees the falling edge only.
    close(rise[0], base[0]);
    assert!(rise[1] > base[1], "{rise:?} {base:?}");
    close(fall[1], base[1]);
    assert!(fall[0] > base[0], "{fall:?} {base:?}");
    // Both together are the plain `-through`.
    close(both[0], fall[0]);
    close(both[1], rise[1]);
    // The required time walks back across the pin by the edge: at `u_a1/Y` the edge that
    // becomes a rising edge at `u_a2/Y` has no check, the other one keeps its check.
    let a1 = late("set_false_path -rise_through [get_pins u_a2/Y]\n", "u_a1/Y");
    // A rising edge at `u_a1/Y` falls at `u_a2/Y`, which the exception does not name.
    assert!(a1[0].is_finite() && a1[1].is_infinite(), "{a1:?}");
    // A path through the pin with the edge that matches has no check, and one with the other
    // edge is timed.
    let (mut t, _) = timer(
        &snap,
        &format!("{HEAD}set_false_path -rise_through [get_pins u_a2/Y]\n"),
    );
    let f = PathFilter {
        clock: None,
        endpoint: None,
        through: Some(at(&mut t, "u_a2/Y")),
        tag: None,
        el: El::Late,
    };
    let paths = t.critical_paths(crate::types::Scenario(0), 1, &f).unwrap();
    assert_eq!(paths.len(), 1);
    assert_eq!(paths[0].endpoint_name, "u_ff2/D");
    // The check of a multicycle path of one edge moves by the cycle and the other edge stays.
    let mc = late(
        "set_multicycle_path 2 -setup -rise_through [get_pins u_a2/Y]\n",
        "u_ff2/D",
    );
    close(mc[0], base[0]);
    assert!(mc[1] > base[1], "{mc:?} {base:?}");
}
