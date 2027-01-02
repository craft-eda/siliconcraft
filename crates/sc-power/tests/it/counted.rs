//! The counts of a cell: hand cases of the leakage states, the output and input arcs, the cause
//! of an output change, the default group and a flop, evaluated by the scalar reference of the
//! graph (`Dag::simulate`).
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "test code; pins and groups are a, b, d, q, y and g as in the cells"
)]

use craft_db::library::{FnVar, Function, InternalPowerArc, LeakageState, Master};
use sc_power::counted::{CellParts, Item, Part, PartKind, SPLIT, Skip, Var, cell_parts};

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
    let n = p.counts(cycles, |v, t| match v {
        Var::Pin(i) => pins.iter().find(|x| x.0 == i).map(|x| x.1[t]).unwrap(),
        Var::State => panic!("no state in this case"),
        Var::Tick(_) => t > 0,
    });
    p.items.iter().copied().zip(n).collect()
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
fn an_output_change_is_shared_over_the_decisive_pins_and_counted_for_the_groups_that_hold() {
    let (m, a, b, y) = nand2();
    let cp = cell_parts(&m);
    let c = counts(part(&cp, PartKind::Pin(y)), &[(a, &A), (b, &B)], 5);
    // Y: 0 1 0 1 1. Cycle 1 (both fall, Y rises): neither pin alone changes Y at the new values
    // (the other is 0), so both changed pins are decisive and share the change: A with `!B`
    // (group 0) and B with `!A` (group 2) take half each. Cycle 2 (both rise, Y falls): both are
    // sensitive, so half each again: A with `B` (group 1), B with `A` (group 3). Cycle 3 (only
    // B falls, Y rises): B alone is decisive and takes the whole, with `A` (group 3).
    let half = SPLIT / 2;
    assert_eq!(count(&c, ev(0, Some(a), true)), half);
    assert_eq!(count(&c, ev(2, Some(b), true)), half);
    assert_eq!(count(&c, ev(1, Some(a), false)), half);
    assert_eq!(count(&c, ev(3, Some(b), false)), half);
    assert_eq!(count(&c, ev(3, Some(b), true)), SPLIT);
    let total: u64 = c
        .iter()
        .filter(|x| matches!(x.0, Item::Event { .. }))
        .map(|x| x.1)
        .sum();
    assert_eq!(
        total,
        3 * SPLIT,
        "three transitions of one event each: {c:?}"
    );
    assert_eq!(count(&c, Item::Unmatched), 0);
    // The energy was shared in cycles 1 and 2, of the three output changes.
    assert_eq!(count(&c, Item::Multi), 2);
    assert_eq!(count(&c, Item::Changes), 3);
}

#[test]
fn one_changed_input_needs_no_rule() {
    let (m, a, b, y) = nand2();
    let cp = cell_parts(&m);
    // Only A changes: B stays at 1, so every output change is A's with `B`.
    let a_seq = [true, false, true, false, true];
    let b_seq = [true; 5];
    let c = counts(part(&cp, PartKind::Pin(y)), &[(a, &a_seq), (b, &b_seq)], 5);
    assert_eq!(count(&c, ev(1, Some(a), true)), 2 * SPLIT);
    assert_eq!(count(&c, ev(1, Some(a), false)), 2 * SPLIT);
    assert_eq!(count(&c, Item::Multi), 0);
    assert_eq!(count(&c, Item::Changes), 4);
}

#[test]
fn the_edge_is_the_edge_of_the_output() {
    let (m, a, b, y) = nand2();
    let cp = cell_parts(&m);
    let a_seq = [true, false, true, false];
    let b_seq = [true; 4];
    let c = counts(part(&cp, PartKind::Pin(y)), &[(a, &a_seq), (b, &b_seq)], 4);
    // Y: 0 1 0 1: rises in cycles 1 and 3, falls in cycle 2.
    assert_eq!(count(&c, ev(1, Some(a), true)), 2 * SPLIT);
    assert_eq!(count(&c, ev(1, Some(a), false)), SPLIT);
}

#[test]
fn a_change_no_group_covers_is_counted_as_unmatched() {
    let (mut m, a, b, y) = nand2();
    // Without the group (B, `A`) the fall of cycle 2 has A's group only, and the rise of cycle 3
    // (decisive pin B, which has only `!A` now) has none.
    m.pins[usize::from(y)].internal.pop();
    let cp = cell_parts(&m);
    let c = counts(part(&cp, PartKind::Pin(y)), &[(a, &A), (b, &B)], 5);
    assert_eq!(count(&c, Item::Unmatched), 1);
    assert_eq!(count(&c, ev(0, Some(a), true)), SPLIT / 2);
}

#[test]
fn the_condition_is_read_at_the_new_values() {
    let (m, a, b, y) = nand2();
    let cp = cell_parts(&m);
    // Cycle 1 of A and B: B was 1 and is 0 now. The group with `!B` applies, not the one
    // with `B`.
    let c = counts(part(&cp, PartKind::Pin(y)), &[(a, &A), (b, &B)], 5);
    assert_eq!(count(&c, ev(1, Some(a), true)), 0);
    assert_eq!(count(&c, ev(0, Some(a), true)), SPLIT / 2);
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
    // Only A is a related pin here. Cycle 1 (A and B fall): A is decisive with B, half each, and B
    // has no group, so half of the change is A's, with B at 0: group 0. Cycle 2 (both rise): B at
    // 1, group 0 does not hold, so the default group takes A's half. Cycle 3 (B only) has no group
    // of A.
    assert_eq!(count(&c, ev(0, Some(a), true)), SPLIT / 2);
    assert_eq!(count(&c, ev(1, Some(a), true)), 0);
    assert_eq!(count(&c, ev(1, Some(a), false)), SPLIT / 2);
    assert_eq!(count(&c, ev(0, Some(a), false)), 0);
    assert_eq!(
        count(&c, Item::Unmatched),
        1,
        "the rise of cycle 3, whose decisive pin is B"
    );
}

#[test]
fn a_group_without_related_pin_applies_to_every_output_change() {
    let (mut m, a, b, y) = nand2();
    m.pins[usize::from(y)].internal = vec![group(&[], Some(lit(a, true)))];
    let cp = cell_parts(&m);
    let c = counts(part(&cp, PartKind::Pin(y)), &[(a, &A), (b, &B)], 5);
    // Y changes in cycles 1 (rise, A=0), 2 (fall, A=1) and 3 (rise, A=1): the condition `A`
    // holds in the last two. A group with no related pin takes a whole event.
    assert_eq!(count(&c, ev(0, None, true)), SPLIT);
    assert_eq!(count(&c, ev(0, None, false)), SPLIT);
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
    assert_eq!(count(&c, ev(0, None, true)), 2 * SPLIT);
    assert_eq!(count(&c, ev(1, None, true)), 0);
    assert_eq!(count(&c, ev(0, None, false)), 0);
    assert_eq!(count(&c, ev(1, None, false)), 2 * SPLIT);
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
    // Cycle 2 is uncovered on VPWR (no group of VPWR holds) and on VGND. Cycle 0, 1 and 4 are
    // covered on VPWR, not on VGND; the cycle 3 is covered on VGND, not on VPWR.
    assert_eq!(count(&c, Item::Uncovered(0)), 2, "VPWR: cycles 2 and 3");
    assert_eq!(count(&c, Item::Uncovered(1)), 4, "VGND: all but cycle 3");
}

#[test]
fn a_cell_with_no_conditional_leakage_group_has_no_leakage_part() {
    let mut m = master("sky130_fd_sc_hd__nand2_1");
    m.leakage_states.clear();
    let cp = cell_parts(&m);
    assert!(cp.parts.iter().all(|p| p.kind != PartKind::Leakage));
}

/// The count of `item` of the part `p` with values from `state`, `d` and the ticks.
fn flop_counts(p: &Part, d: u16, q_seq: &[bool], d_seq: &[bool]) -> impl Fn(Item) -> u64 {
    let n = p.counts(q_seq.len(), |v, t| match v {
        Var::State => q_seq[t],
        Var::Tick(_) => t > 0,
        Var::Pin(i) if i == d => d_seq[t],
        Var::Pin(_) => false,
    });
    let items = p.items.clone();
    move |item| n[items.iter().position(|&x| x == item).unwrap()]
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
    let get = flop_counts(
        p,
        d,
        &[false, true, true, false, true],
        &[true, true, false, true, true],
    );
    // Rises at cycles 1 and 4 (D before: 1, 1), a fall at cycle 3 (D before: 0).
    assert_eq!(get(ev(0, Some(clk), true)), 2 * SPLIT);
    assert_eq!(get(ev(1, Some(clk), false)), SPLIT);
    assert_eq!(get(ev(1, Some(clk), true)), 0);
    assert_eq!(get(Item::Unmatched), 0);
    assert_eq!(get(Item::Changes), 3);
}

#[test]
fn the_clock_pin_of_a_flop_has_a_rise_and_a_fall_in_every_cycle_but_the_first() {
    let mut m = master("sky130_fd_sc_hd__dfxtp_1");
    let (clk, d) = (pin(&m, "CLK"), pin(&m, "D"));
    m.pins[usize::from(clk)].internal = vec![group(&[], Some(lit(d, true))), group(&[], None)];
    let cp = cell_parts(&m);
    let p = part(&cp, PartKind::Pin(clk));
    let get = flop_counts(p, d, &[false; 5], &[true, false, true, true, false]);
    // The rising edge of cycle `t` reads D of cycle `t - 1` (1, 0, 1, 1 for t = 1 to 4); the
    // falling edge reads D of `t` (0, 1, 1, 0).
    assert_eq!(get(ev(0, None, true)), 3 * SPLIT, "rise with D before");
    assert_eq!(get(ev(0, None, false)), 2 * SPLIT, "fall with D now");
    // The default group takes the others: 4 edges in all, minus those of the conditional one.
    assert_eq!(get(ev(1, None, true)) + get(ev(0, None, true)), 4 * SPLIT);
    assert_eq!(get(ev(1, None, false)) + get(ev(0, None, false)), 4 * SPLIT);
}

#[test]
fn a_change_of_a_flop_with_an_asynchronous_clear_holding_is_no_clock_event() {
    // dfrtp has an asynchronous clear on RESET_B (active low).
    let mut m = master("sky130_fd_sc_hd__dfrtp_1");
    let (clk, q) = (pin(&m, "CLK"), pin(&m, "Q"));
    let rb = pin(&m, "RESET_B");
    m.pins[usize::from(q)].internal = vec![group(&[clk], None)];
    let cp = cell_parts(&m);
    let p = part(&cp, PartKind::Pin(q));
    // Q: 0 1 1 0 1 1 0; RESET_B: 1 1 1 0 1 1 1. The fall at cycle 3 is the clear (RESET_B is 0
    // now); the rise at cycle 4 follows the cycle with the clear held (RESET_B was 0 before):
    // both are asynchronous. The rise at cycle 1 and the fall at cycle 6 are the clock's.
    let q_seq = [false, true, true, false, true, true, false];
    let rb_seq = [true, true, true, false, true, true, true];
    let n = p.counts(7, |v, t| match v {
        Var::State => q_seq[t],
        Var::Tick(_) => t > 0,
        Var::Pin(i) if i == rb => rb_seq[t],
        Var::Pin(_) => false,
    });
    let at = |item: Item| n[p.items.iter().position(|&x| x == item).unwrap()];
    assert_eq!(at(ev(0, Some(clk), true)), SPLIT, "the rise at cycle 1");
    assert_eq!(at(ev(0, Some(clk), false)), SPLIT, "the fall at cycle 6");
    assert_eq!(at(Item::Async), 2, "cycles 3 and 4");
    assert_eq!(at(Item::Changes), 4);
    assert_eq!(at(Item::Unmatched), 0);
}

#[test]
fn an_inout_pin_and_a_condition_that_is_too_large_are_skipped_with_a_reason() {
    let mut m = master("sky130_fd_sc_hd__nand2_1");
    let (a, y) = (pin(&m, "A"), pin(&m, "Y"));
    m.pins[usize::from(y)].internal = vec![group(&[a], None)];
    m.pins[usize::from(y)].direction = craft_db::library::PinDirection::Inout;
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
        when: Function::Aig(craft_db::library::Aig {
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
fn a_decisive_pin_with_no_group_takes_its_share_and_the_change_is_unmatched_when_it_is_alone() {
    // X = (A1 and A2) or B1 with a group for A1 only. A1 falls (A2 is 1, B1 is 0, so A1's change
    // alone changes X) while B1 rises (A1's old value no longer matters: B1 alone changes X too
    // when A1 is 0 at the new values... here A1 is 0 now, so B1's change is decisive as well):
    // both are decisive, A1 takes half and B1, which has no group, the other half.
    let mut m = master("sky130_fd_sc_hd__a21o_1");
    let (a1, a2, b1, x) = (pin(&m, "A1"), pin(&m, "A2"), pin(&m, "B1"), pin(&m, "X"));
    m.pins[usize::from(x)].internal = vec![group(&[a1], None)];
    let cp = cell_parts(&m);
    let p = part(&cp, PartKind::Pin(x));
    // Cycle 1: A1 1 -> 0, B1 0 -> 1, A2 = 1: X stays 1 (no change). Use B1 alone instead: cycle
    // 1: B1 0 -> 1 with A1 = 0: X rises, B1 is the only changed pin: decisive, no group.
    let c = counts(
        p,
        &[
            (a1, &[false, false]),
            (a2, &[true, true]),
            (b1, &[false, true]),
        ],
        2,
    );
    assert_eq!(
        count(&c, Item::Unmatched),
        1,
        "the decisive pin has no group: {c:?}"
    );
    assert_eq!(
        count(&c, ev(0, Some(a1), true)),
        0,
        "A1 did not change and gets no share"
    );
    // A1 falls and B1 falls together while A2 is 1: X falls (1 -> 0); each alone changes nothing
    // at the new values? A1 alone: B1 is 0 now, so flipping A1 changes X: A1 is decisive; B1 alone
    // with A1 = 0 does too: both decisive, A1 takes half, B1 has no group.
    let c = counts(
        p,
        &[
            (a1, &[true, false]),
            (a2, &[true, true]),
            (b1, &[true, false]),
        ],
        2,
    );
    assert_eq!(count(&c, ev(0, Some(a1), false)), SPLIT / 2);
    assert_eq!(count(&c, Item::Multi), 1);
    assert_eq!(count(&c, Item::Unmatched), 0, "A1's half is a group's");
}

#[test]
fn an_output_change_shared_over_more_than_twelve_pins_of_the_function_and_the_related_pins_is_skipped_as_too_large()
 {
    let mut m = master("sky130_fd_sc_hd__nand2_1");
    let y = pin(&m, "Y");
    let template = m.pins[usize::from(pin(&m, "A"))].clone();
    let mut related = Vec::new();
    for k in 0..11 {
        let mut p = template.clone();
        p.name = format!("EXTRA{k}");
        p.internal.clear();
        m.pins.push(p);
        related.push(u16::try_from(m.pins.len() - 1).unwrap());
    }
    m.pins[usize::from(y)].internal = vec![group(&related, None)];
    let cp = cell_parts(&m);
    assert!(
        cp.skipped.contains(&(PartKind::Pin(y), Skip::TooLarge)),
        "{:?}",
        cp.skipped
    );
    // The two pins of the function and ten related pins are twelve pins, shared exactly: the
    // part exists.
    m.pins[usize::from(y)].internal = vec![group(&related[..10], None)];
    assert!(
        cell_parts(&m)
            .parts
            .iter()
            .any(|p| p.kind == PartKind::Pin(y))
    );
}

#[test]
fn the_decisive_pins_are_the_changed_pins_whose_change_alone_changes_the_output() {
    // X = (A1 and A2) or B1. A1 falls and B1 rises together while A2 is 0: A1's change alone
    // changes nothing (A2 is 0), B1's does, so B1 alone is decisive and takes the whole event.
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
    assert_eq!(count(&c, ev(1, Some(b1), true)), SPLIT);
    assert_eq!(count(&c, ev(0, Some(a1), true)), 0);
    assert_eq!(count(&c, Item::Multi), 0, "one decisive pin");
    // When no changed pin alone changes the output, all changed pins are decisive: A1 and A2 fall
    // together, B1 stays 0 (X falls, and neither alone changes it at the new values). A2 is no
    // related pin, so A1 takes its half and the other half is no group's.
    let a1_seq = [true, false];
    let a2_seq = [true, false];
    let b1_seq = [false, false];
    let c = counts(
        part(&cp, PartKind::Pin(x)),
        &[(a1, &a1_seq), (a2, &a2_seq), (b1, &b1_seq)],
        2,
    );
    assert_eq!(count(&c, ev(0, Some(a1), false)), SPLIT / 2);
    assert_eq!(count(&c, Item::Multi), 1);
    assert_eq!(count(&c, Item::Unmatched), 0);
}

/// A value of a variable in a cycle that is the same wherever it is asked, and looks random.
fn hashed(seed: u64, v: Var, t: usize) -> bool {
    let k = match v {
        Var::Pin(i) => u64::from(i),
        Var::State => 1000,
        Var::Tick(i) => 2000 + u64::from(i),
    };
    let mut z = seed
        ^ k.wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ (t as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 30)).wrapping_mul(0x94D0_49BB_1331_11EB);
    (z ^ (z >> 31)) & 4 != 0
}

#[test]
fn prev_is_pushed_down_to_the_variables_and_the_merged_program_equals_its_parts() {
    use sc_power::counted::{Node, Op};
    for cell in [
        "nand2_1", "a21o_1", "mux2_1", "xor2_1", "a22oi_1", "or4_1", "buf_1", "inv_1", "dfxtp_1",
        "dfrtp_1", "sdfxtp_1", "dlclkp_1",
    ] {
        let m = master(&format!("sky130_fd_sc_hd__{cell}"));
        let cp = cell_parts(&m);
        assert!(!cp.parts.is_empty(), "{cell}");
        let prog = cp.program();
        // Every `prev` reads a variable, in the parts and in the merge.
        for d in cp.parts.iter().map(|p| &p.dag).chain([&prog.dag]) {
            for op in &d.ops {
                if let Op::Prev(r) = op {
                    assert!(
                        matches!(r.node(), Node::Var(_)) && !r.inv(),
                        "{cell}: {op:?}"
                    );
                }
            }
        }
        for seed in [1_u64, 2, 3] {
            let var = |v: Var, t: usize| hashed(seed, v, t);
            let merged = prog.dag.simulate(40, var);
            for (k, part) in cp.parts.iter().enumerate() {
                let alone = part.dag.simulate(40, var);
                assert_eq!(
                    &merged[prog.part_outs[k].clone()],
                    &alone[..],
                    "{cell} part {:?}",
                    part.kind
                );
                // And the counts of the items, through the terms of the merge.
                let mut n = vec![0u64; part.items.len()];
                for (o, t) in merged[prog.part_outs[k].clone()]
                    .iter()
                    .zip(&prog.terms[prog.part_outs[k].clone()])
                {
                    n[usize::from(t.item)] +=
                        u64::from(t.weight) * o.iter().filter(|&&b| b).count() as u64;
                }
                assert_eq!(n, part.counts(40, var), "{cell} part {:?}", part.kind);
            }
        }
        assert!(
            prog.dag.ops.len() <= cp.parts.iter().map(|p| p.dag.ops.len()).sum::<usize>(),
            "{cell}: the merge shares what the parts share"
        );
    }
}

#[test]
fn the_cycle_before_a_gate_of_variables_is_the_gate_of_the_cycles_before() {
    // `prev(a & !b)` is `prev(a) & !prev(b)`: no `prev` node of an and.
    use sc_power::counted::{Builder, Node, Op};
    let mut b = Builder::new();
    let (x, y) = (b.var(Var::Pin(0)), b.var(Var::Pin(1)));
    let and = b.and(x, y);
    let p = b.prev(and);
    let q = b.prev(and);
    assert_eq!(p, q, "made once");
    let d = b.finish(&[p]);
    let prevs = d.ops.iter().filter(|o| matches!(o, Op::Prev(_))).count();
    assert_eq!(prevs, 2, "one for each variable, none for the and");
    assert!(
        d.ops
            .iter()
            .all(|o| !matches!(o, Op::Prev(r) if !matches!(r.node(), Node::Var(_))))
    );
    // The values: cycle `t` of the output is the and of the variables in cycle `t - 1`.
    let a = [true, true, false, true, false];
    let c = [false, true, true, true, false];
    let out = d.simulate(5, |v, t| match v {
        Var::Pin(0) => a[t],
        Var::Pin(1) => c[t],
        _ => false,
    });
    let want: Vec<bool> = (0..5)
        .map(|t: usize| {
            let u = t.saturating_sub(1);
            a[u] && c[u]
        })
        .collect();
    assert_eq!(out[0], want);
}

#[test]
fn a_flop_clocked_on_the_falling_edge_or_with_a_second_clock_is_skipped_with_the_clock_reason() {
    let mut m = master("sky130_fd_sc_hd__dfxtp_1");
    let (clk, q) = (pin(&m, "CLK"), pin(&m, "Q"));
    m.pins[usize::from(q)].internal = vec![group(&[clk], None)];
    m.pins[usize::from(clk)].internal = vec![group(&[], None)];
    assert!(sc_power::counted::plain_rising_clock(&m));
    let cp = cell_parts(&m);
    assert!(cp.parts.iter().any(|p| p.kind == PartKind::Pin(q)));
    // Clocked on the complement of the pin: a falling-edge flop.
    m.seq.as_mut().unwrap().clocked_on = Some(Function::TruthTable {
        vars: vec![FnVar::Pin(clk)],
        bits: 0b01,
    });
    assert!(!sc_power::counted::plain_rising_clock(&m));
    let cp = cell_parts(&m);
    assert!(
        cp.parts.iter().all(|p| !matches!(p.kind, PartKind::Pin(_))),
        "{:?}",
        cp.parts.iter().map(|p| p.kind).collect::<Vec<_>>()
    );
    for p in [clk, q] {
        assert!(
            cp.skipped.contains(&(PartKind::Pin(p), Skip::Clock)),
            "{:?}",
            cp.skipped
        );
    }
    // A second clock (the slave clock of a two-stage flop).
    let mut m2 = master("sky130_fd_sc_hd__dfxtp_1");
    m2.pins[usize::from(q)].internal = vec![group(&[clk], None)];
    m2.seq.as_mut().unwrap().clocked_on_also = Some(lit(clk, false));
    assert!(!sc_power::counted::plain_rising_clock(&m2));
    assert!(
        cell_parts(&m2)
            .skipped
            .contains(&(PartKind::Pin(q), Skip::Clock))
    );
}

#[test]
fn the_key_names_the_cell_and_the_layout_of_its_parts() {
    let (m, a, _, y) = nand2();
    let cp = cell_parts(&m);
    let key = cp.key("nand2_1");
    assert_eq!(key, cell_parts(&m).key("nand2_1"), "the same on every call");
    assert_ne!(key, cp.key("nand2_2"), "another name");
    // Another order of the groups of the output pin is another layout.
    let mut swapped = m.clone();
    swapped.pins[usize::from(y)].internal.swap(0, 2);
    assert_ne!(key, cell_parts(&swapped).key("nand2_1"));
    // A group more is another layout.
    let mut more = m.clone();
    more.pins[usize::from(y)].internal.push(group(&[a], None));
    assert_ne!(key, cell_parts(&more).key("nand2_1"));
    // The split of counts: exactly the items of the named parts.
    let n: usize = cp.parts.iter().map(|p| p.items.len()).sum();
    let all = vec![0u64; n];
    let mask = (1u64 << cp.parts.len()) - 1;
    assert_eq!(cp.split(mask, &all).unwrap().len(), cp.parts.len());
    assert!(cp.split(mask, &all[..n - 1]).is_none(), "one count short");
    let mut long = all.clone();
    long.push(0);
    assert!(cp.split(mask, &long).is_none(), "one count too many");
    assert!(
        cp.split(mask | 1 << 40, &all).is_none(),
        "a part the cell has not"
    );
}

#[test]
fn the_buffers_and_inverters_of_the_library_have_pulse_parts_for_their_output_pins() {
    for cell in [
        "buf_1",
        "buf_4",
        "clkbuf_4",
        "clkbuf_16",
        "inv_1",
        "clkinv_4",
        "clkdlybuf4s50_1",
    ] {
        let m = master(&format!("sky130_fd_sc_hd__{cell}"));
        let a = pin(&m, "A");
        assert_eq!(sc_power::counted::pulse_input(&m), Some(a), "{cell}");
        let cp = cell_parts(&m);
        assert_eq!(cp.pulse, Some(a), "{cell}");
        let out = m
            .pins
            .iter()
            .position(|p| p.direction == craft_db::library::PinDirection::Output)
            .unwrap();
        assert!(
            cp.parts
                .iter()
                .any(|p| p.kind == PartKind::Pulse(u16::try_from(out).unwrap())),
            "{cell}: {:?}",
            cp.parts.iter().map(|p| p.kind).collect::<Vec<_>>()
        );
    }
}

#[test]
fn the_units_of_an_event_split_exactly_over_up_to_twelve_pins() {
    for k in 1..=12_u64 {
        assert_eq!(SPLIT % k, 0, "{k}");
    }
    assert_eq!(SPLIT, 27_720);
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
