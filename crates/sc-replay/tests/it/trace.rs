//! The bits of a trace under a scope.

#![allow(clippy::unwrap_used, reason = "test code")]

use sc_replay::{map_names, read_trace};
use sc_wave::{ActivityOptions, Wave};

/// A trace of the reset and one register: `q[1]` rises at 5 ns, before the release of the
/// reset (95 ns), `q[0]` after it, and `r` rises once before it and never after.
const VCD: &str = "$timescale 1ps $end\n\
$scope module ibex_tb $end\n$var wire 1 ! rst_ni $end\n$scope module dut $end\n\
$var wire 2 \" q [1:0] $end\n$var wire 1 # r $end\n$var wire 1 $ s $end\n\
$upscope $end\n$upscope $end\n$enddefinitions $end\n\
#0\n$dumpvars\n1!\nb00 \"\n0#\n0$\n$end\n\
#1000\n0!\n#5000\n1#\nb10 \"\n#95000\n1!\n#100000\nb11 \"\n#200000\nb10 \"\n#300000\n";

fn wave(vcd: &str) -> Wave {
    Wave::from_vcd_bytes(vcd.as_bytes())
        .map_err(|d| d.message)
        .unwrap()
}

#[test]
fn toggles_are_counted_from_the_release_of_the_reset() {
    let t = read_trace(&wave(VCD), "ibex_tb/dut", Some(95_000), None).unwrap();
    let toggles: Vec<(&str, u64)> = t
        .bits
        .iter()
        .map(|b| (b.name.as_str(), b.toggles))
        .collect();
    // `q[1]` rose at 5 ns, before the release, and never changed after it; `q[0]` rises at
    // 100 ns and falls at 200 ns; `r` rose before the release only.
    assert_eq!(toggles, vec![("q[0]", 2), ("q[1]", 0), ("r", 0), ("s", 0)]);
    // Over the whole trace `r` has one toggle: the window is what makes it constant.
    let all = wave(VCD)
        .activity(&[2], &ActivityOptions::default())
        .map_err(|d| d.message)
        .unwrap();
    assert_eq!(all.of(&all.vars[0])[0].transitions, 1);
    assert_eq!(t.bits[0].width, 2);
    assert!(t.bits.iter().all(|b| b.zero_based));
    // The variable and the position of a bit are those of the trace.
    assert_eq!((t.bits[0].var, t.bits[0].position), (1, 0));
    assert_eq!((t.bits[1].var, t.bits[1].position), (1, 1));
    // The reset is outside the scope: one bit, counted.
    assert_eq!(t.outside, 1);
    // A bit that rose once before the release and never after is a constant bit.
    let flops = vec!["\\r_reg[3]".to_owned()];
    let m = map_names(&flops, &[], &[], &t.bits);
    assert_eq!(m.bit_constant.first, vec!["r"], "{}", m.render());
}

#[test]
fn a_scope_that_is_not_in_the_file_is_an_error() {
    let e = read_trace(&wave(VCD), "ibex_tb/nope", None, None).unwrap_err();
    assert_eq!(e.code().as_str(), "WAV0117");
}

#[test]
fn only_a_vector_of_the_range_width_minus_one_to_zero_is_zero_based() {
    let vcd = VCD.replace(
        "$var wire 1 $ s $end",
        "$var wire 1 $ s $end\n$var wire 4 ' a [0:3] $end\n$var wire 4 ( b [7:4] $end\n$var wire 4 ) c [3:0] $end",
    );
    let t = read_trace(&wave(&vcd), "ibex_tb/dut", Some(95_000), None).unwrap();
    let zero = |p: &str| {
        let v: Vec<bool> = t
            .bits
            .iter()
            .filter(|b| b.name.starts_with(p))
            .map(|b| b.zero_based)
            .collect();
        assert_eq!(v.len(), 4, "{p}");
        v
    };
    assert_eq!(zero("a["), vec![false; 4]);
    assert_eq!(zero("b["), vec![false; 4]);
    assert_eq!(zero("c["), vec![true; 4]);
}

#[test]
fn variables_that_are_no_bits_are_counted_by_kind() {
    let vcd = VCD.replace(
        "$var wire 1 $ s $end",
        "$var wire 1 $ s $end\n$var real 64 % x $end\n$var event 1 & ev $end",
    );
    let t = read_trace(&wave(&vcd), "ibex_tb/dut", Some(95_000), None).unwrap();
    assert_eq!(t.not_bits.get("real"), Some(&1));
    assert_eq!(t.not_bits.get("event"), Some(&1));
    assert_eq!(t.bits.len(), 4);
}
