//! Tests of `all_registers` with the clock filters `-clock`, `-rise_clock` and `-fall_clock`
//! through the timer, on the hand library of `timer_tests`: the registers a clock reaches come
//! from the clock network, which is traced before the queries are resolved.

use craft_api::diag::{Diagnostic, Location};
use craft_db::PortDir;

use crate::codes::{CLOCK_FILTER_DEFINES, QUERY_EMPTY};
use crate::timer::Timer;
use crate::timer::tests::{HEAD, at, design, knobs, timer, timer_with};
use crate::types::VertexId;

/// Registers on one clock net `n_clk`: `u_a` (rising edge), `u_n` (falling edge), `u_l` (a
/// latch that opens at the rising edge), `u_b` (a rising edge flop behind an inverter, so a
/// falling edge of the clock), `u_h` (behind a clock gate, which is no register), the divider
/// `u_d`, and `u_g`, clocked by the output of the divider.
fn regs() -> craft_db::Snapshot {
    design(
        &[
            (
                "u_a",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_din"), ("Q", "n_qa")],
            ),
            (
                "u_n",
                "DFFN",
                &[("CK", "n_clk"), ("D", "n_din"), ("Q", "n_qn")],
            ),
            (
                "u_l",
                "LAT",
                &[("G", "n_clk"), ("D", "n_din"), ("Q", "n_ql")],
            ),
            ("u_i", "INV", &[("A", "n_clk"), ("Y", "n_clkb")]),
            (
                "u_b",
                "DFF",
                &[("CK", "n_clkb"), ("D", "n_din"), ("Q", "n_qb")],
            ),
            (
                "u_c",
                "ICG",
                &[("CLK", "n_clk"), ("GATE", "n_din"), ("GCLK", "n_gclk")],
            ),
            (
                "u_h",
                "DFF",
                &[("CK", "n_gclk"), ("D", "n_din"), ("Q", "n_qh")],
            ),
            (
                "u_d",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_din"), ("Q", "n_div")],
            ),
            (
                "u_g",
                "DFF",
                &[("CK", "n_div"), ("D", "n_din"), ("Q", "n_qg")],
            ),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("din", PortDir::Input, "n_din"),
        ],
    )
}

/// The divider clock `div` on the output of `u_d`.
const DIV: &str = "create_generated_clock -name div -source [get_ports clk] -divide_by 2 \
                   [get_pins u_d/Q]\n";

/// The data pins of the registers `names`, sorted.
fn data_pins(t: &mut Timer, names: &[&str]) -> Vec<VertexId> {
    let mut v: Vec<VertexId> = names.iter().map(|n| at(t, &format!("{n}/D"))).collect();
    v.sort_unstable();
    v
}

/// The `-to` data pins of the first exception of `all_registers {filter} -data_pins`.
fn found(filter: &str) -> (Timer, Vec<VertexId>) {
    let (t, _) = timer(
        &regs(),
        &format!("{HEAD}{DIV}set_false_path -to [all_registers {filter} -data_pins]\n"),
    );
    let pins = t.resolved().exceptions[0].to.pins.clone();
    (t, pins)
}

fn fails(sdc: &str) -> Diagnostic {
    timer_with(&regs(), &format!("{HEAD}{DIV}{sdc}"), &knobs())
        .map(|_| ())
        .expect_err("the constraints resolve")
}

/// `-clock` gives the registers whose clock pin the clock reaches: flops and latches, those
/// behind an inverter, a buffer or a clock gate included, but not the clock gate itself and not
/// the registers behind the output of a divider, which the generated clock reaches.
#[test]
fn clock_filter_gives_the_registers_the_clock_reaches() {
    let (mut t, got) = found("-clock clk");
    let want = data_pins(&mut t, &["u_a", "u_n", "u_l", "u_b", "u_h", "u_d"]);
    assert_eq!(got, want);
    // A list of clocks is the union.
    let (mut t, got) = found("-clock {clk div}");
    let all = data_pins(&mut t, &["u_a", "u_n", "u_l", "u_b", "u_h", "u_d", "u_g"]);
    assert_eq!(got, all);
}

/// A generated clock reaches the registers behind its pins; its master does not.
#[test]
fn a_generated_clock_filters_by_its_own_registers() {
    let (mut t, got) = found("-clock div");
    assert_eq!(got, data_pins(&mut t, &["u_g"]));
    let (mut t, got) = found("-clock [get_clocks div]");
    assert_eq!(got, data_pins(&mut t, &["u_g"]));
}

/// A register is rise-clocked when the rising edge of the clock triggers it (a flop) or opens
/// it (a latch), counted at the source of the clock: behind an inverter a rising-edge flop is
/// triggered by the falling edge of the clock.
#[test]
fn rise_and_fall_clock_follow_the_edge_at_the_source() {
    let (mut t, rise) = found("-rise_clock clk");
    assert_eq!(rise, data_pins(&mut t, &["u_a", "u_l", "u_h", "u_d"]));
    let (mut t, fall) = found("-fall_clock clk");
    assert_eq!(fall, data_pins(&mut t, &["u_n", "u_b"]));
}

/// The options combine as a conjunction, the clocks of one option as a union.
#[test]
fn options_combine_by_intersection() {
    let (mut t, got) = found("-clock clk -rise_clock clk");
    assert_eq!(got, data_pins(&mut t, &["u_a", "u_l", "u_h", "u_d"]));
    // No register is triggered by both edges of a clock.
    let d = fails("set_false_path -to [all_registers -rise_clock clk -fall_clock clk]\n");
    assert_eq!(d.code().as_str(), QUERY_EMPTY.as_str());
    // The clock of one option does not reach the registers of another.
    let d = fails("set_false_path -to [all_registers -clock div -rise_clock clk]\n");
    assert_eq!(d.code().as_str(), QUERY_EMPTY.as_str());
}

/// The result flags keep their meaning with a filter: the clock pin, the data pin, the output
/// pin and the cell of the registers.
#[test]
fn result_flags_with_a_filter() {
    let (mut t, _) = timer(
        &regs(),
        &format!(
            "{HEAD}{DIV}\
             set_false_path -from [all_registers -clock div -clock_pins]\n\
             set_false_path -from [all_registers -clock div -output_pins]\n\
             set_false_path -to [all_registers -clock div]\n\
             set_false_path -to [get_cells u_g]\n"
        ),
    );
    let ex = t.resolved().exceptions.clone();
    assert_eq!(ex[0].from.pins, [at(&mut t, "u_g/CK")]);
    assert_eq!(ex[2].from.pins, [at(&mut t, "u_g/Q")]);
    assert_eq!(ex[4].to, ex[6].to);
    assert_eq!(ex[4].to.cells.len(), 1);
}

/// A clock that no register is clocked by finds nothing: `TIM0201`, naming the clock.
#[test]
fn a_clock_that_reaches_no_register_is_tim0201() {
    let sdc = "create_clock -name idle -period 10\n\
               set_false_path -to [all_registers -clock idle -data_pins]\n";
    let d = fails(sdc);
    assert_eq!(d.code().as_str(), QUERY_EMPTY.as_str());
    assert!(
        d.message.contains("all_registers -clock idle -data_pins"),
        "{}",
        d.message
    );
}

/// A clock the file does not define is `TIM0201` with the name and the span of the query.
#[test]
fn an_unknown_clock_is_tim0201() {
    let sdc = "set_false_path -to [all_registers -rise_clock nope]\n";
    let d = fails(sdc);
    assert_eq!(d.code().as_str(), QUERY_EMPTY.as_str());
    assert!(d.message.contains("`nope`"), "{}", d.message);
    let text = format!("{HEAD}{DIV}{sdc}");
    let Location::Span { start, end, .. } = d.locations[0] else {
        panic!("no span: {:?}", d.locations);
    };
    assert_eq!(
        &text[craft_api::diag::text_index(start)..craft_api::diag::text_index(end)],
        "[all_registers -rise_clock nope]"
    );
}

/// The command that defines a clock cannot take a register set by a clock: the clock network
/// is traced from the clocks, so the set would depend on its own result.
#[test]
fn a_clock_filter_in_a_clock_definition_is_refused() {
    let d = fails("create_clock -name c2 -period 10 -add [all_registers -clock clk -clock_pins]\n");
    assert_eq!(d.code().as_str(), CLOCK_FILTER_DEFINES.as_str());
    assert!(d.message.contains("create_clock"), "{}", d.message);
    let d = fails(
        "create_generated_clock -name g2 -source [all_registers -clock clk -clock_pins] \
         -divide_by 2 [get_pins u_g/Q]\n",
    );
    assert_eq!(d.code().as_str(), CLOCK_FILTER_DEFINES.as_str());
    assert!(
        d.message.contains("create_generated_clock"),
        "{}",
        d.message
    );
}

/// The registers of a clock are those of the whole file: a clock defined after the query
/// that stops `clk` at a pin of its own changes the result of the query before it.
#[test]
fn a_query_sees_the_clocks_defined_after_it() {
    let query = "set_false_path -to [all_registers -clock clk -data_pins]\n";
    let stop = "create_clock -name c2 -period 10 [get_pins u_i/Y]\n";
    let run = |sdc: &str| {
        let (mut t, _) = timer(&regs(), &format!("{HEAD}{DIV}{sdc}"));
        (
            t.resolved().exceptions[0].to.pins.clone(),
            data_pins(&mut t, &["u_a", "u_n", "u_l", "u_h", "u_d"]),
        )
    };
    let (before, want) = run(&format!("{query}{stop}"));
    let (after, _) = run(&format!("{stop}{query}"));
    // `u_b` is behind `u_i/Y`, where `c2` is defined: `clk` stops there.
    assert_eq!(before, want);
    assert_eq!(after, want);
}
