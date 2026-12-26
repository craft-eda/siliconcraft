//! The pass `late_cofactor` gives the same Bit IR and notes at any thread count: a module of 24
//! late chains of twelve gates, each a root that misses its required time by more than the least miss and whose
//! trial runs as its own task, is run at one, eight and sixteen threads with the default
//! selection (unit levels, a least miss of two gate units).
#![allow(clippy::unwrap_used, reason = "tests")]

use std::fmt::Write as _;

use sc_synth::host::BitText;

use crate::case_checks::lib_set;
use crate::late_cofactor_host::run_late;

const SDC: &str = "set_units -time ps -capacitance fF
create_clock -name clk -period 300
set_input_delay 0 -clock clk [get_ports {a*}]
set_input_delay 600 -clock clk [get_ports {late*}]
set_output_delay 0 -clock clk [get_ports {y*}]
set_load 2 [get_ports {y*}]
";

/// `chains` chains of twelve gates, each entered at the bottom by its own late input.
fn chains(chains: u32) -> String {
    let mut s = String::from("sc.bit 1\nmodule \"top\" {\n");
    let mut id = 1u32;
    let mut next = || {
        let n = id;
        id += 1;
        n
    };
    for k in 0..chains {
        let late = next();
        let _ = writeln!(s, "  %{late} = input \"late\" {k}");
        let a: Vec<u32> = (0..12)
            .map(|j| {
                let n = next();
                let _ = writeln!(s, "  %{n} = input \"a\" {}", 12 * k + j);
                n
            })
            .collect();
        let mut f = next();
        let _ = writeln!(s, "  %{f} = and %{late}, %{}", a[0]);
        for (j, &x) in a.iter().enumerate().skip(1) {
            let g = next();
            if j % 2 == 0 {
                let _ = writeln!(s, "  %{g} = and %{x}, %{f}");
            } else {
                let _ = writeln!(s, "  %{g} = and ~%{x}, ~%{f}");
            }
            f = g;
        }
        let _ = writeln!(s, "  output \"y\" {k} %{f}");
    }
    s.push_str("}\n");
    s
}

#[test]
fn the_pass_gives_the_same_result_at_one_eight_and_sixteen_threads() {
    let text = BitText::read(&chains(24), "chains.sb").unwrap();
    let run = |threads: usize| {
        run_late(
            &text,
            &format!(
                "bit(late_cofactor) knob=logic_opt.late_cofactor_budget_pct:1000 threads={threads}"
            ),
            Some((SDC, "chains.sdc")),
            lib_set(),
            None,
        )
        .unwrap()
        .print()
    };
    let one = run(1);
    assert!(one.contains("SYN0930"), "{one}");
    assert!(!one.contains(" 0 replaced"), "no root was replaced: {one}");
    assert_eq!(run(8), one);
    assert_eq!(run(16), one);
}

/// The constraints of the shared late inputs: so late that every root gains its depth less two levels.
const SDC_SHARED: &str = "set_units -time ps -capacitance fF
create_clock -name clk -period 300
set_input_delay 0 -clock clk [get_ports {a*}]
set_input_delay 3000 -clock clk [get_ports {late*}]
set_output_delay 0 -clock clk [get_ports {y*}]
set_load 2 [get_ports {y*}]
";

/// `groups` late inputs, each entering three chains at the bottom, so three roots select on
/// each late input. The chains have 6 to 12 gates in an order that is not the order of the
/// output slots, so the roots differ in gain and gates and the rank is not the slot order.
fn shared(groups: u32) -> String {
    let mut s = String::from("sc.bit 1\nmodule \"top\" {\n");
    let mut id = 1u32;
    let mut next = || {
        let n = id;
        id += 1;
        n
    };
    let mut input = 0u32;
    for k in 0..groups {
        let late = next();
        let _ = writeln!(s, "  %{late} = input \"late\" {k}");
        for third in 0..3 {
            let gates = 6 + (5 * (3 * k + third)) % 7;
            let a: Vec<u32> = (0..gates)
                .map(|_| {
                    let n = next();
                    let _ = writeln!(s, "  %{n} = input \"a\" {input}");
                    input += 1;
                    n
                })
                .collect();
            let mut f = next();
            let _ = writeln!(s, "  %{f} = and %{late}, %{}", a[0]);
            for (j, &x) in a.iter().enumerate().skip(1) {
                let g = next();
                if j % 2 == 0 {
                    let _ = writeln!(s, "  %{g} = and %{x}, %{f}");
                } else {
                    let _ = writeln!(s, "  %{g} = and ~%{x}, ~%{f}");
                }
                f = g;
            }
            let _ = writeln!(s, "  output \"y\" {} %{f}", 3 * k + third);
        }
    }
    s.push_str("}\n");
    s
}

/// The charge of the readers of a select signal is counted in the order of the commits, which
/// is the rank and not the order the trials end in. 16 late inputs with three roots of
/// different depths each (the arrivals of the trial, so the late input is the late signal):
/// some roots are replaced and some are left for the readers the roots before gave their
/// signal, with the same Bit IR and note at one, eight and sixteen threads.
#[test]
fn the_charge_of_a_shared_select_signal_is_the_same_at_one_eight_and_sixteen_threads() {
    let text = BitText::read(&shared(16), "shared.sb").unwrap();
    let run = |threads: usize| {
        run_late(
            &text,
            &format!(
                "bit(late_cofactor) knob=logic_opt.late_cofactor_unit_levels:false knob=logic_opt.late_cofactor_budget_pct:1000 knob=logic_opt.late_cofactor_min_gain:4 threads={threads}"
            ),
            Some((SDC_SHARED, "shared.sdc")),
            lib_set(),
            None,
        )
        .unwrap()
        .print()
    };
    let one = run(1);
    assert!(one.contains("SYN0930"), "{one}");
    assert!(!one.contains(" 0 replaced"), "no root was replaced: {one}");
    assert!(
        !one.contains(" 0 left for the readers"),
        "no root was left for the readers of its select signal: {one}"
    );
    assert_eq!(run(8), one);
    assert_eq!(run(16), one);
}
