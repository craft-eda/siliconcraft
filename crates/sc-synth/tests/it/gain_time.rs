//! Duplication, sizing and merging of the gain mapper (`map/gain_time.rs`, Hu et al., DAC 2003,
//! sections 3.2.2, 3.2.4 and 3.2.5) and its timer.
//!
//! Fixture: one class of a two-input function with `e = 1`, `p = 1`, gain 4, so its delay is 5
//! and each member has `C_L = 4 * C_IN`. Member 0 (cell 10, area 4) has `C_IN` 1 and `C_L` 4,
//! member 1 (cell 11, area 8) has `C_IN` 2 and `C_L` 8. The delay of a member at a load is
//! `load / C_IN + 1`. `C_2pin` is 0.5, so a net of `n` reader pins has `n * 0.5` of wire.

#![allow(
    clippy::unwrap_used,
    clippy::float_cmp,
    clippy::many_single_char_names,
    reason = "tests; the numbers are chosen so that the arithmetic is exact, a and b are nodes"
)]

use sc_core::id::LibCellId;
use sc_synth::codes::{SYN0439, SYN0440};
use sc_synth::map::gain_time::{GateId, Net, TimeError, per_pin};
use sc_synth::matchlib::gain::{GainCell, GainClass, GainLib, Spread};

fn class(inputs: u8, bits: u64, gain: f64, members: &[(u32, f64)]) -> GainClass {
    let c_in_ff: Vec<f64> = members.iter().map(|m| m.1).collect();
    GainClass {
        inputs,
        bits,
        footprint: None,
        e: 1.0,
        p: 1.0,
        gain,
        delay_ps: gain + 1.0,
        members: members
            .iter()
            .map(|&(c, cap)| GainCell {
                cell: LibCellId::new(c),
                e: 1.0,
                p: 1.0,
                c_in_ff: cap,
            })
            .collect(),
        c_l_ff: c_in_ff.iter().map(|c| c * gain).collect(),
        c_in_ff,
        spread: Spread {
            e_min: 1.0,
            e_max: 1.0,
            p_min: 1.0,
            p_max: 1.0,
        },
    }
}

fn lib() -> GainLib {
    GainLib {
        global_gain: 4.0,
        target_slew_ps: 10.0,
        e_inv: 1.0,
        classes: vec![class(2, 0b1000, 4.0, &[(10, 1.0), (11, 2.0)])],
        notes: Vec::new(),
    }
}

fn area(c: LibCellId) -> f64 {
    match c.raw() {
        10 => 4.0,
        11 => 8.0,
        _ => 1.0,
    }
}

/// A source `(node, 0)` with arrival 0 and a large drive.
fn src(net: &mut Net<'_>, node: u32) -> GateId {
    net.add_source((node, 0), 0.0, 100.0).unwrap()
}

fn and(net: &mut Net<'_>, node: u32, member: u32, a: GateId, b: GateId) -> GateId {
    net.add_cell((node, 0), 0, member, &[a, b]).unwrap()
}

macro_rules! net {
    ($n:ident, $lib:ident, $wire:ident) => {
        let $lib = lib();
        let $wire = per_pin(0.5);
        #[allow(unused_mut)]
        let mut $n = Net::new(&$lib, &area, &$wire);
    };
}

#[test]
fn the_timer_equals_a_hand_computation_on_three_gates() {
    net!(net, l, w);
    let a = net.add_source((0, 0), 2.0, 100.0).unwrap();
    let b = net.add_source((1, 0), 1.0, 100.0).unwrap();
    let g1 = and(&mut net, 2, 0, a, b);
    let g2 = and(&mut net, 3, 0, g1, a);
    let g3 = and(&mut net, 4, 0, g2, b);
    net.add_output(g3, 2.5, 20.0).unwrap();
    let t = net.time();
    // Loads: g3 2.5 (output); g2 and g1 one reader pin: 1 + 0.5; a and b two pins: 2 + 1.
    assert_eq!(
        (
            t.load[g3 as usize],
            t.load[g2 as usize],
            t.load[g1 as usize]
        ),
        (2.5, 1.5, 1.5)
    );
    assert_eq!((t.load[a as usize], t.load[b as usize]), (3.0, 3.0));
    // Delays: g3 2.5/1 + 1 = 3.5, g2 and g1 1.5/1 + 1 = 2.5.
    // Arrivals: g1 max(2, 1) + 2.5, g2 max(4.5, 2) + 2.5, g3 max(7, 1) + 3.5.
    assert_eq!(
        (
            t.arrival[g1 as usize],
            t.arrival[g2 as usize],
            t.arrival[g3 as usize]
        ),
        (4.5, 7.0, 10.5)
    );
    // Required: g3 20, g2 20 - 3.5, g1 16.5 - 2.5; a and b through g1 (14 - 2.5).
    assert_eq!(
        (
            t.required[g3 as usize],
            t.required[g2 as usize],
            t.required[g1 as usize]
        ),
        (20.0, 16.5, 14.0)
    );
    assert_eq!(
        (t.required[a as usize], t.required[b as usize]),
        (11.5, 11.5)
    );
    assert_eq!(t.worst_slack_ps, 9.5);
    assert_eq!(t.slack(g1), 14.0 - 4.5);
}

/// Source nodes 0 and 1, a gate `x` (node 2) on them, and three readers (nodes 3 to 5) that
/// are outputs with the load and required time given. The load of `x` is 3 * 1 + 1.5 = 4.5,
/// above the max load 4 of member 0.
fn fan3(net: &mut Net<'_>, out_load: f64, required: f64) -> (GateId, [GateId; 3]) {
    let a = src(net, 0);
    let b = src(net, 1);
    let x = and(net, 2, 0, a, b);
    let ys = [3, 4, 5].map(|n| and(net, n, 0, x, a));
    for y in ys {
        net.add_output(y, out_load, required).unwrap();
    }
    (x, ys)
}

#[test]
fn a_violated_max_load_off_the_critical_path_is_not_duplicated() {
    net!(net, l, w);
    let (x, _) = fan3(&mut net, 1.0, 100.0);
    assert_eq!(net.load_of(x), 4.5);
    let (copies, _) = net.duplicate_pass().unwrap();
    assert_eq!(copies, 0);
    assert_eq!(net.gates_of((2, 0)).len(), 1);
}

#[test]
fn a_violated_max_load_on_the_critical_path_is_duplicated_and_the_readers_are_split() {
    net!(net, l, w);
    // The outputs load 3.9 (delay 4.9), required 10 = D(y). Real required time of x
    // 10 - 4.9 = 5.1, D(x) = 5, so S(x) = 0.1; the extra delay at load 4.5 is 5.5 - 5 = 0.5, which
    // S does not cover; the real arrival 5.5 is past 5.1: critical.
    let (x, [y1, y2, y3]) = fan3(&mut net, 3.9, 10.0);
    let (copies, _) = net.duplicate_pass().unwrap();
    assert_eq!(copies, 1);
    let g = net.gates_of((2, 0));
    assert_eq!(g.len(), 2);
    assert_eq!(g[0], x);
    // All readers are equally late: the order is by reader. The original takes the pins that
    // fit below its max load 4 (two pins: 3.0; three: 4.5), the copy the last one.
    assert_eq!(net.readers_of(g[0]), vec![(y1, 0), (y2, 0)]);
    assert_eq!(net.readers_of(g[1]), vec![(y3, 0)]);
    assert_eq!(net.fanin_of(y3)[0], g[1]);
    assert_eq!((net.load_of(g[0]), net.load_of(g[1])), (3.0, 1.5));
    // The copy reads the fanins of the original: each fanin has one more pin.
    assert_eq!(net.fanin_of(g[1]), net.fanin_of(g[0]));
}

#[test]
fn the_outputs_stay_on_the_original_copy_and_count_in_its_load() {
    net!(net, l, w);
    // x also drives an output (load 2, required 100). Load 6.5; the original keeps the output,
    // so it takes one reader pin (2 + 1.5 = 3.5 < 4) and the copy the other two (3.0).
    let (x, [y1, y2, y3]) = fan3(&mut net, 3.9, 10.0);
    net.add_output(x, 2.0, 100.0).unwrap();
    assert_eq!(net.duplicate_pass().unwrap().0, 1);
    let g = net.gates_of((2, 0));
    assert_eq!(net.readers_of(g[0]), vec![(y1, 0)]);
    assert_eq!(net.readers_of(g[1]), vec![(y2, 0), (y3, 0)]);
    assert_eq!((net.load_of(g[0]), net.load_of(g[1])), (3.5, 3.0));
}

#[test]
fn a_violation_that_the_partial_slack_tolerates_is_not_duplicated_even_on_the_critical_path() {
    net!(net, l, w);
    // f (node 3) reads a, b and has three readers: x (node 4), p1 and p2; x has three readers
    // y1 to y3 (outputs, load 3.2, required 15). Both f and x have load 4.5 (delay 5.5, extra
    // 0.5 over their class delay 5). Real arrivals: f 5.5, x 11.
    // x: R' = 15 - 4.2 = 10.8, D(x) = 10, S = 0.8 >= 0.5: tolerated although the slack
    // 10.8 - 11 is negative (critical).
    // f: R' = 10.8 - 5.5 = 5.3, D(f) = 5, S = 0.3 < 0.5: not tolerated and critical: duplicated.
    let a = src(&mut net, 0);
    let b = src(&mut net, 1);
    let c = src(&mut net, 2);
    let f = and(&mut net, 3, 0, a, b);
    let x = and(&mut net, 4, 0, f, c);
    let p1 = and(&mut net, 5, 0, f, c);
    let p2 = and(&mut net, 6, 0, f, c);
    let ys = [7, 8, 9].map(|n| and(&mut net, n, 0, x, c));
    for y in ys {
        net.add_output(y, 3.2, 15.0).unwrap();
    }
    net.add_output(p1, 1.0, 100.0).unwrap();
    net.add_output(p2, 1.0, 100.0).unwrap();
    let t = net.time();
    assert_eq!((t.load[f as usize], t.load[x as usize]), (4.5, 4.5));
    assert_eq!((t.arrival[f as usize], t.arrival[x as usize]), (5.5, 11.0));
    let (copies, _) = net.duplicate_pass().unwrap();
    assert_eq!(copies, 1);
    assert_eq!(net.gates_of((4, 0)).len(), 1, "x is tolerated");
    let g = net.gates_of((3, 0));
    assert_eq!(g.len(), 2, "f is not");
    // x is the most critical reader of f (R' 5.3 against 98): it goes to the copy.
    assert_eq!(net.readers_of(g[1]), vec![(x, 0)]);
    assert_eq!(net.readers_of(g[0]), vec![(p1, 0), (p2, 0)]);
}

#[test]
fn a_violation_that_the_partial_slack_does_not_cover_is_left_when_the_real_slack_is_positive() {
    net!(net, l, w);
    // As the critical case, but x is fed by a gate f that drives only x: its real delay is
    // 1.5 / 1 + 1 = 2.5, not its class delay 5. Outputs load 3.9, required 15 = D(y): R'(x) =
    // 15 - 4.9 = 10.1, D(x) = 10, S(x) = 0.1 < 0.5: EQ7 does not tolerate the violation. The
    // real arrival of x is 2.5 + 5.5 = 8, so the real slack is 2.1: not on the critical path.
    let a = src(&mut net, 0);
    let b = src(&mut net, 1);
    let c = src(&mut net, 2);
    let f = and(&mut net, 3, 0, a, b);
    let x = and(&mut net, 4, 0, f, c);
    for n in [5, 6, 7] {
        let y = and(&mut net, n, 0, x, c);
        net.add_output(y, 3.9, 15.0).unwrap();
    }
    let t = net.time();
    assert_eq!((t.arrival[x as usize], t.required[x as usize]), (8.0, 10.1));
    assert_eq!(net.duplicate_pass().unwrap().0, 0);
    assert_eq!(net.gates_of((4, 0)).len(), 1);
}

fn single_x(required: f64) -> (u32, u32) {
    net!(net, l, w);
    let a = src(&mut net, 0);
    let b = src(&mut net, 1);
    let x = and(&mut net, 2, 1, a, b);
    net.add_output(x, 6.0, required).unwrap();
    let (_, sized) = net.duplicate_pass().unwrap();
    (sized, net.member_of(x).unwrap())
}

#[test]
fn sizing_picks_the_smallest_cell_that_the_partial_slack_tolerates() {
    // Member 1 (selected, `C_L` 8) drives 6. Member 0 has delay 6 / 1 + 1 = 7, 2 over the class
    // delay 5. With the output required at 6 the partial slack is 1: member 0 is refused.
    assert_eq!(single_x(6.0), (0, 1));
    // At 7 it is 2: member 0 is the smallest that meets it.
    assert_eq!(single_x(7.0), (1, 0));
}

/// Nodes 2 (two gates, member `m`, reading the same sources) and 3, 4 (readers, member 0, one
/// per gate), and outputs on 3 and 4.
fn two_copies(m: u32, req3: f64, req4: f64) -> (Net<'static>, [GateId; 4]) {
    let lib: &'static GainLib = Box::leak(Box::new(lib()));
    let wire: &'static dyn Fn(usize) -> f64 = Box::leak(Box::new(per_pin(0.5)));
    let area: &'static dyn Fn(LibCellId) -> f64 = &area;
    let mut net = Net::new(lib, area, wire);
    let a = src(&mut net, 0);
    let b = src(&mut net, 1);
    let x0 = and(&mut net, 2, m, a, b);
    let x1 = and(&mut net, 2, m, a, b);
    let y1 = and(&mut net, 3, 0, x0, a);
    let y2 = and(&mut net, 4, 0, x1, b);
    net.add_output(y1, 1.0, req3).unwrap();
    net.add_output(y2, 1.0, req4).unwrap();
    (net, [x0, x1, y1, y2])
}

#[test]
fn merging_lets_one_copy_drive_the_readers_of_both() {
    let (mut net, [x0, _, y1, y2]) = two_copies(1, 100.0, 100.0);
    assert_eq!(net.merge_pass(), 1);
    assert_eq!(net.gates_of((2, 0)), vec![x0]);
    assert_eq!(net.fanin_of(y1)[0], x0);
    assert_eq!(net.fanin_of(y2)[0], x0);
    // Two pins and their wire: 2 + 1.
    assert_eq!(net.load_of(x0), 3.0);
    // The sources lost one reader pin.
    let a = net.fanin_of(x0)[0];
    assert_eq!(net.readers_of(a).len(), 2);
}

#[test]
fn merging_is_refused_when_the_host_would_be_late() {
    // Alone, a copy drives 1.5: delay 1.5 / 2 + 1 = 1.75. y1 is required at 4: its delay 2
    // leaves 2 for x0. Both readers: load 3, delay 2.5 > 2.
    let (mut net, [..]) = two_copies(1, 4.0, 100.0);
    assert_eq!(net.merge_pass(), 0);
    assert_eq!(net.gates_of((2, 0)).len(), 2);
    // Relaxed to 5 (3 for x0): it merges.
    let (mut net, [..]) = two_copies(1, 5.0, 100.0);
    assert_eq!(net.merge_pass(), 1);
}

#[test]
fn merging_is_refused_when_the_host_could_not_drive_all_the_readers() {
    // Member 0 has max load 4; four reader pins load 4 + 2 = 6.
    let lib: &'static GainLib = Box::leak(Box::new(lib()));
    let wire: &'static dyn Fn(usize) -> f64 = Box::leak(Box::new(per_pin(0.5)));
    let area: &'static dyn Fn(LibCellId) -> f64 = &area;
    let mut net = Net::new(lib, area, wire);
    let a = src(&mut net, 0);
    let b = src(&mut net, 1);
    let x0 = and(&mut net, 2, 0, a, b);
    let x1 = and(&mut net, 2, 0, a, b);
    for (i, x) in [x0, x0, x1, x1].into_iter().enumerate() {
        let y = and(&mut net, 3 + u32::try_from(i).unwrap(), 0, x, a);
        net.add_output(y, 1.0, 100.0).unwrap();
    }
    assert_eq!(net.merge_pass(), 0);
    assert_eq!(net.gates_of((2, 0)).len(), 2);
}

#[test]
fn a_merged_gate_is_down_sized_by_the_real_slack() {
    let (mut net, [x0, _, ..]) = two_copies(1, 100.0, 100.0);
    assert_eq!(net.member_of(x0), Some(1));
    let before = net.area();
    assert_eq!(net.merge_pass(), 1);
    // Member 0 at load 3: 3 / 1 + 1 = 4, well within the slack.
    assert_eq!(net.downsize_pass(), 1);
    assert_eq!(net.member_of(x0), Some(0));
    assert!(net.area() < before);
}

#[test]
fn down_sizing_keeps_a_cell_that_the_real_slack_does_not_allow_to_be_smaller() {
    // y1 required at 5: x0 is required at 3 and member 1 (2.5) meets it, member 0 (4) does not.
    let (mut net, [x0, ..]) = two_copies(1, 5.0, 100.0);
    assert_eq!(net.merge_pass(), 1);
    assert_eq!(net.downsize_pass(), 0);
    assert_eq!(net.member_of(x0), Some(1));
}

#[test]
fn finish_runs_the_three_passes_and_reports_the_final_timing() {
    net!(net, l, w);
    let (_, ys) = fan3(&mut net, 3.9, 10.0);
    let r = net.finish().unwrap();
    assert_eq!((r.copies, r.merged), (1, 0));
    assert_eq!(net.gates_of((2, 0)).len(), 2);
    let t = net.time();
    assert_eq!(r.timing, t);
    // The copy is lighter loaded: the real arrival of the output on it is earlier.
    assert!(t.arrival[ys[2] as usize] < t.arrival[ys[0] as usize]);
}

#[test]
fn a_malformed_network_is_refused_with_its_code() {
    net!(net, l, w);
    let a = src(&mut net, 0);
    let e = net.add_cell((1, 0), 0, 0, &[a]).unwrap_err();
    assert!(matches!(e, TimeError::Malformed(_)), "{e:?}");
    assert_eq!(*e.diagnostic().code(), SYN0440);
    let e = net.add_cell((1, 0), 0, 7, &[a, a]).unwrap_err();
    assert_eq!(*e.diagnostic().code(), SYN0440);
    let e = net.add_output(9, 1.0, 1.0).unwrap_err();
    assert_eq!(*e.diagnostic().code(), SYN0440);
}

#[test]
fn more_copies_than_a_copy_number_names_is_an_error_with_its_code() {
    // The class of a tiny gain: `C_L` 0.5, so every reader pin (1.5) needs a copy of its own.
    let l = GainLib {
        classes: vec![class(2, 0b1000, 0.5, &[(10, 1.0)])],
        ..lib()
    };
    let w = per_pin(0.5);
    let mut net = Net::new(&l, &area, &w);
    let a = src(&mut net, 0);
    let b = src(&mut net, 1);
    let x = and(&mut net, 2, 0, a, b);
    for i in 0..70_000u32 {
        let y = and(&mut net, 3 + i, 0, x, a);
        net.add_output(y, 0.1, 0.0).unwrap();
    }
    let e = net.duplicate_pass().unwrap_err();
    assert_eq!(e, TimeError::Copies { node: 2, phase: 0 });
    assert_eq!(*e.diagnostic().code(), SYN0439);
    assert!(e.diagnostic().message.contains("node 2"));
}
