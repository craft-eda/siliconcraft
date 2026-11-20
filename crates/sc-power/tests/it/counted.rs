//! The counts of a cell: hand cases of the leakage states, the output and input arcs, the cause
//! of an output change, the default group and a flop, evaluated by the scalar reference of the
//! graph (`Dag::simulate`).
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "test code; pins and groups are a, b, d, q, y and g as in the cells"
)]

use sc_db::library::{FnVar, Function, InternalPowerArc, LeakageState, Master};
use sc_power::counted::{CellParts, Item, Part, PartKind, Skip, Var, cell_parts};

use crate::common::sky130;

fn master(cell: &str) -> Master {
    sky130().libs[0]
        .library
        .masters
        .iter()
        .find(|m| m.name == cell)
        .unwrap()
        .clone()
}

fn pin(m: &Master, name: &str) -> u16 {
    u16::try_from(m.pins.iter().position(|p| p.name == name).unwrap()).unwrap()
}

/// `pin` if `positive`, else its complement.
fn lit(p: u16, positive: bool) -> Function {
    Function::TruthTable {
        vars: vec![FnVar::Pin(p)],
        bits: if positive { 0b10 } else { 0b01 },
    }
}

/// `a == va && b == vb`.
fn both(a: u16, va: bool, b: u16, vb: bool) -> Function {
    let row = usize::from(va) | usize::from(vb) << 1;
    Function::TruthTable {
        vars: vec![FnVar::Pin(a), FnVar::Pin(b)],
        bits: 1 << row,
    }
}

fn group(related: &[u16], when: Option<Function>) -> InternalPowerArc {
    InternalPowerArc {
        related: related.to_vec(),
        when,
        pg_pin: None,
        rise: None,
        fall: None,
    }
}

fn part(cp: &CellParts, kind: PartKind) -> &Part {
    cp.parts.iter().find(|p| p.kind == kind).unwrap()
}

/// The count of each item of `p` for pin values by name `(pin, values per cycle)`.
fn counts(p: &Part, pins: &[(u16, &[bool])], cycles: usize) -> Vec<(Item, u64)> {
    let outs = p.dag.simulate(cycles, |v, t| match v {
        Var::Pin(i) => pins.iter().find(|x| x.0 == i).map(|x| x.1[t]).unwrap(),
        Var::State => panic!("no state in this case"),
        Var::Tick(_) => t > 0,
    });
    p.items
        .iter()
        .zip(outs)
        .map(|(&i, o)| (i, o.iter().filter(|&&b| b).count() as u64))
        .collect()
}

fn count(c: &[(Item, u64)], item: Item) -> u64 {
    c.iter().find(|x| x.0 == item).unwrap().1
}

fn ev(group: u16, related: Option<u16>, rise: bool) -> Item {
    Item::Event {
        group,
        related,
        rise,
    }
}

/// A NAND2 whose output has four groups: for each related pin, a condition on the other pin.
fn nand2() -> (Master, u16, u16, u16) {
    let mut m = master("sky130_fd_sc_hd__nand2_1");
    let (a, b, y) = (pin(&m, "A"), pin(&m, "B"), pin(&m, "Y"));
    m.pins[usize::from(y)].internal = vec![
        group(&[a], Some(lit(b, false))),
        group(&[a], Some(lit(b, true))),
        group(&[b], Some(lit(a, false))),
        group(&[b], Some(lit(a, true))),
    ];
    (m, a, b, y)
}

const A: [bool; 5] = [true, false, true, true, false];
const B: [bool; 5] = [true, false, true, false, true];

#[test]
fn an_output_change_is_counted_for_the_group_of_its_cause_and_its_condition() {
    let (m, a, b, y) = nand2();
    let cp = cell_parts(&m);
    let c = counts(part(&cp, PartKind::Pin(y)), &[(a, &A), (b, &B)], 5);
    // Y: 0 1 0 1 1. Cycle 1 (both change, rise): neither alone changes Y at the new values, so
    // the first changed pin, A, and `!B`. Cycle 2 (both change, fall): both are sensitive, A is
    // first, `B` holds. Cycle 3 (only B changes, rise): `A`.
    assert_eq!(count(&c, ev(0, Some(a), true)), 1);
    assert_eq!(count(&c, ev(1, Some(a), false)), 1);
    assert_eq!(count(&c, ev(3, Some(b), true)), 1);
    let total: u64 = c
        .iter()
        .filter(|x| matches!(x.0, Item::Event { .. }))
        .map(|x| x.1)
        .sum();
    assert_eq!(total, 3, "{c:?}");
    assert_eq!(count(&c, Item::Unmatched), 0);
    // The attribution chose between two changed pins in cycles 1 and 2.
    assert_eq!(count(&c, Item::Multi), 2);
}

#[test]
fn one_changed_input_needs_no_rule() {
    let (m, a, b, y) = nand2();
    let cp = cell_parts(&m);
    // Only A changes: B stays at 1, so every output change is A's with `B`.
    let a_seq = [true, false, true, false, true];
    let b_seq = [true; 5];
    let c = counts(part(&cp, PartKind::Pin(y)), &[(a, &a_seq), (b, &b_seq)], 5);
    assert_eq!(count(&c, ev(1, Some(a), true)), 2);
    assert_eq!(count(&c, ev(1, Some(a), false)), 1 + 1);
    assert_eq!(count(&c, Item::Multi), 0);
}

#[test]
fn the_edge_is_the_edge_of_the_output() {
    let (m, a, b, y) = nand2();
    let cp = cell_parts(&m);
    let a_seq = [true, false, true, false];
    let b_seq = [true; 4];
    let c = counts(part(&cp, PartKind::Pin(y)), &[(a, &a_seq), (b, &b_seq)], 4);
    // Y: 0 1 0 1: rises in cycles 1 and 3, falls in cycle 2.
    assert_eq!(count(&c, ev(1, Some(a), true)), 2);
    assert_eq!(count(&c, ev(1, Some(a), false)), 1);
}

#[test]
fn a_change_no_group_covers_is_counted_as_unmatched() {
    let (mut m, a, b, y) = nand2();
    // Without the group (B, `A`) the rise of cycle 3 has no group.
    m.pins[usize::from(y)].internal.pop();
    let cp = cell_parts(&m);
    let c = counts(part(&cp, PartKind::Pin(y)), &[(a, &A), (b, &B)], 5);
    assert_eq!(count(&c, Item::Unmatched), 1);
    assert_eq!(count(&c, ev(0, Some(a), true)), 1);
}

#[test]
fn the_condition_is_read_at_the_new_values() {
    let (m, a, b, y) = nand2();
    let cp = cell_parts(&m);
    // Cycle 1 of A and B: B was 1 and is 0 now. The group with `!B` applies, not the one
    // with `B`.
    let c = counts(part(&cp, PartKind::Pin(y)), &[(a, &A), (b, &B)], 5);
    assert_eq!(count(&c, ev(1, Some(a), true)), 0);
    assert_eq!(count(&c, ev(0, Some(a), true)), 1);
}

#[test]
fn a_group_without_condition_applies_when_no_conditional_group_of_the_pin_does() {
    let (mut m, a, b, y) = nand2();
    let internal = &mut m.pins[usize::from(y)].internal;
    internal.truncate(1);
    // Group 0: A with `!B`. Group 1: A with no condition, the default.
    internal.push(group(&[a], None));
    let cp = cell_parts(&m);
    let c = counts(part(&cp, PartKind::Pin(y)), &[(a, &A), (b, &B)], 5);
    // The rise of cycle 1 has B at 0: group 0. The fall of cycle 2 has B at 1: the default.
    assert_eq!(count(&c, ev(0, Some(a), true)), 1);
    assert_eq!(count(&c, ev(1, Some(a), true)), 0);
    assert_eq!(count(&c, ev(1, Some(a), false)), 1);
    assert_eq!(count(&c, ev(0, Some(a), false)), 0);
}

#[test]
fn a_group_without_related_pin_applies_to_every_output_change() {
    let (mut m, a, b, y) = nand2();
    m.pins[usize::from(y)].internal = vec![group(&[], Some(lit(a, true)))];
    let cp = cell_parts(&m);
    let c = counts(part(&cp, PartKind::Pin(y)), &[(a, &A), (b, &B)], 5);
    // Y changes in cycles 1 (rise, A=0), 2 (fall, A=1) and 3 (rise, A=1): the condition `A`
    // holds in the last two.
    assert_eq!(count(&c, ev(0, None, true)), 1);
    assert_eq!(count(&c, ev(0, None, false)), 1);
}

#[test]
fn an_input_pin_counts_its_edges_with_the_condition() {
    let mut m = master("sky130_fd_sc_hd__nand2_1");
    let (a, b) = (pin(&m, "A"), pin(&m, "B"));
    m.pins[usize::from(a)].internal = vec![
        group(&[], Some(lit(b, false))),
        group(&[], Some(lit(b, true))),
    ];
    let cp = cell_parts(&m);
    let a_seq = [false, true, true, false, true, false];
    let b_seq = [false, false, true, true, false, true];
    let c = counts(part(&cp, PartKind::Pin(a)), &[(a, &a_seq), (b, &b_seq)], 6);
    // A rises in cycles 1 (B=0), 4 (B=0); falls in cycles 3 (B=1), 5 (B=1).
    assert_eq!(count(&c, ev(0, None, true)), 2);
    assert_eq!(count(&c, ev(1, None, true)), 0);
    assert_eq!(count(&c, ev(0, None, false)), 0);
    assert_eq!(count(&c, ev(1, None, false)), 2);
}

#[test]
fn the_leakage_state_is_the_first_group_of_the_supply_pin_that_holds() {
    let mut m = master("sky130_fd_sc_hd__nand2_1");
    let (a, b) = (pin(&m, "A"), pin(&m, "B"));
    let vpwr = pin(&m, "VPWR");
    let vgnd = pin(&m, "VGND");
    let ls = |when, v, pg| LeakageState {
        when,
        value_nw: v,
        pg_pin: Some(pg),
    };
    m.leakage_states = vec![
        ls(both(a, false, b, false), 1.0, vpwr),
        ls(lit(a, false), 2.0, vpwr),
        ls(both(a, true, b, true), 4.0, vgnd),
    ];
    let cp = cell_parts(&m);
    let a_seq = [false, false, true, true, false];
    let b_seq = [false, true, false, true, false];
    let c = counts(part(&cp, PartKind::Leakage), &[(a, &a_seq), (b, &b_seq)], 5);
    // Group 0 on VPWR holds in cycles 0 and 4. Group 1 on VPWR holds in cycles 0, 1 and 4 but
    // only counts where group 0 does not: cycle 1. Group 2 on VGND holds in cycle 3. Cycle 2
    // (A=1, B=0) is covered by no group.
    assert_eq!(count(&c, Item::Leak(0)), 2);
    assert_eq!(count(&c, Item::Leak(1)), 1);
    assert_eq!(count(&c, Item::Leak(2)), 1);
    assert_eq!(count(&c, Item::Uncovered), 1);
}

#[test]
fn a_cell_with_no_conditional_leakage_group_has_no_leakage_part() {
    let mut m = master("sky130_fd_sc_hd__nand2_1");
    m.leakage_states.clear();
    let cp = cell_parts(&m);
    assert!(cp.parts.iter().all(|p| p.kind != PartKind::Leakage));
}

#[test]
fn a_flop_output_is_caused_by_the_clock_and_reads_the_condition_before_the_edge() {
    let mut m = master("sky130_fd_sc_hd__dfxtp_1");
    let (clk, d, q) = (pin(&m, "CLK"), pin(&m, "D"), pin(&m, "Q"));
    m.pins[usize::from(q)].internal = vec![
        group(&[clk], Some(lit(d, true))),
        group(&[clk], Some(lit(d, false))),
    ];
    let cp = cell_parts(&m);
    let p = part(&cp, PartKind::Pin(q));
    // The state is Q: 0 1 1 0 1, D: 1 1 0 1 1. A change of Q at cycle `t` is read with D of
    // cycle `t - 1`, the value the flop captured.
    let q_seq = [false, true, true, false, true];
    let d_seq = [true, true, false, true, true];
    let outs = p.dag.simulate(5, |v, t| match v {
        Var::State => q_seq[t],
        Var::Tick(_) => t > 0,
        Var::Pin(i) if i == d => d_seq[t],
        Var::Pin(_) => false,
    });
    let get = |item: Item| {
        let i = p.items.iter().position(|&x| x == item).unwrap();
        outs[i].iter().filter(|&&b| b).count()
    };
    // Rises at cycles 1 and 4 (D before: 1, 1), a fall at cycle 3 (D before: 0... D at 2 is 0).
    assert_eq!(get(ev(0, Some(clk), true)), 2);
    assert_eq!(get(ev(1, Some(clk), false)), 1);
    assert_eq!(get(ev(1, Some(clk), true)), 0);
    assert_eq!(get(Item::Unmatched), 0);
}

#[test]
fn the_clock_pin_of_a_flop_has_a_rise_and_a_fall_in_every_cycle_but_the_first() {
    let mut m = master("sky130_fd_sc_hd__dfxtp_1");
    let (clk, d) = (pin(&m, "CLK"), pin(&m, "D"));
    m.pins[usize::from(clk)].internal = vec![group(&[], Some(lit(d, true))), group(&[], None)];
    let cp = cell_parts(&m);
    let p = part(&cp, PartKind::Pin(clk));
    let d_seq = [true, false, true, true, false];
    let outs = p.dag.simulate(5, |v, t| match v {
        Var::Tick(_) => t > 0,
        Var::Pin(i) if i == d => d_seq[t],
        _ => false,
    });
    let get = |item: Item| {
        let i = p.items.iter().position(|&x| x == item).unwrap();
        outs[i].iter().filter(|&&b| b).count()
    };
    // The rising edge of cycle `t` reads D of cycle `t - 1` (1, 0, 1, 1 for t = 1 to 4); the
    // falling edge reads D of `t` (0, 1, 1, 0).
    assert_eq!(get(ev(0, None, true)), 3, "rise with D before");
    assert_eq!(get(ev(0, None, false)), 2, "fall with D now");
    // The default group takes the others: 4 edges in all, minus those of the conditional one.
    assert_eq!(get(ev(1, None, true)) + get(ev(0, None, true)), 4);
    assert_eq!(get(ev(1, None, false)) + get(ev(0, None, false)), 4);
}

#[test]
fn an_inout_pin_and_a_condition_that_is_too_large_are_skipped_with_a_reason() {
    let mut m = master("sky130_fd_sc_hd__nand2_1");
    let (a, y) = (pin(&m, "A"), pin(&m, "Y"));
    m.pins[usize::from(y)].internal = vec![group(&[a], None)];
    m.pins[usize::from(y)].direction = sc_db::library::PinDirection::Inout;
    let cp = cell_parts(&m);
    assert!(
        cp.skipped.contains(&(PartKind::Pin(y), Skip::Inout)),
        "{:?}",
        cp.skipped
    );
    let mut m = master("sky130_fd_sc_hd__nand2_1");
    let (a, b) = (pin(&m, "A"), pin(&m, "B"));
    // A condition over 13 variables (an AIG, because a table has at most 6).
    let vars: Vec<FnVar> = (0..13).map(|_| FnVar::Pin(a)).collect();
    m.leakage_states = vec![LeakageState {
        when: Function::Aig(sc_db::library::Aig {
            vars,
            ands: vec![],
            output: 2,
        }),
        value_nw: 1.0,
        pg_pin: None,
    }];
    let _ = b;
    let cp = cell_parts(&m);
    assert!(
        cp.skipped.contains(&(PartKind::Leakage, Skip::TooLarge)),
        "{:?}",
        cp.skipped
    );
}

#[test]
fn the_cause_is_the_first_changed_pin_whose_change_alone_changes_the_output() {
    // X = (A1 and A2) or B1. A1 falls and B1 rises together while A2 is 0: A1 comes first but
    // its change alone changes nothing (A2 is 0), B1's does, so B1 is the cause.
    let mut m = master("sky130_fd_sc_hd__a21o_1");
    let (a1, a2, b1, x) = (pin(&m, "A1"), pin(&m, "A2"), pin(&m, "B1"), pin(&m, "X"));
    m.pins[usize::from(x)].internal = vec![group(&[a1], None), group(&[b1], None)];
    let cp = cell_parts(&m);
    let a1_seq = [true, false, false];
    let a2_seq = [false; 3];
    let b1_seq = [false, true, true];
    let c = counts(
        part(&cp, PartKind::Pin(x)),
        &[(a1, &a1_seq), (a2, &a2_seq), (b1, &b1_seq)],
        3,
    );
    assert_eq!(count(&c, ev(1, Some(b1), true)), 1);
    assert_eq!(count(&c, ev(0, Some(a1), true)), 0);
    assert_eq!(count(&c, Item::Multi), 1);
    // When no changed pin alone changes the output, the first changed one is the cause:
    // A1 and A2 fall together, B1 stays 0 (X falls, and neither alone changes it at the new values).
    let a1_seq = [true, false];
    let a2_seq = [true, false];
    let b1_seq = [false, false];
    let c = counts(
        part(&cp, PartKind::Pin(x)),
        &[(a1, &a1_seq), (a2, &a2_seq), (b1, &b1_seq)],
        2,
    );
    assert_eq!(count(&c, ev(0, Some(a1), false)), 1);
}

#[test]
#[ignore = "prints the size of the parts of some cells"]
fn size_of_parts() {
    for cell in [
        "nand2_1", "mux2_1", "a21oi_1", "xor2_1", "dfxtp_1", "and2_1", "buf_1", "o21ai_1",
        "a22o_1", "inv_1",
    ] {
        let m = master(&format!("sky130_fd_sc_hd__{cell}"));
        let cp = cell_parts(&m);
        let total: usize = cp.parts.iter().map(|p| p.dag.ops.len()).sum();
        let by: Vec<String> = cp
            .parts
            .iter()
            .map(|p| {
                format!(
                    "{:?}:{}ops/{}outs",
                    p.kind,
                    p.dag.ops.len(),
                    p.dag.outs.len()
                )
            })
            .collect();
        println!("{cell}: {total} ops; {}", by.join(" "));
    }
}
