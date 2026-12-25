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
