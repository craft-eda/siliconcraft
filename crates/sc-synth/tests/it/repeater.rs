//! The buffers of the kit libraries (sky130 and asap7): the cells that the mapper's rule, the
//! timer's rule and `Master::repeater` accept are the same, and the inverters are the other
//! kind of repeater.

#![allow(clippy::unwrap_used, reason = "tests")]

use craft_db::LibSet;
use craft_db::library::{
    ArcKind, FnVar, Function, Master, MasterClass, PinDirection, PinUse, Repeater, Sense,
};

use crate::common::fixture::{asap7_libs, libs};

/// The mapper's rule as it stood before the shared one: the first output pin has a one
/// variable function that copies its variable.
fn mapper_rule(m: &Master) -> bool {
    let Some(p) = m.pins.iter().find(|p| p.direction == PinDirection::Output) else {
        return false;
    };
    let Some(Function::TruthTable { vars, bits }) = &p.function else {
        return false;
    };
    vars.iter().all(|v| matches!(v, FnVar::Pin(_))) && vars.len() == 1 && bits & 3 == 2
}

/// The timer's rule as it stood before the shared one.
fn timer_rule(m: &Master) -> bool {
    let signal = |d: PinDirection| {
        m.pins
            .iter()
            .enumerate()
            .filter(|(_, p)| p.direction == d && matches!(p.use_, PinUse::Signal))
            .map(|(i, _)| i)
            .collect::<Vec<_>>()
    };
    let (ins, outs) = (signal(PinDirection::Input), signal(PinDirection::Output));
    let ([a], [y]) = (ins.as_slice(), outs.as_slice()) else {
        return false;
    };
    let (Ok(a16), Ok(y16)) = (u16::try_from(*a), u16::try_from(*y)) else {
        return false;
    };
    let follows = matches!(
        &m.pins[*y].function,
        Some(Function::TruthTable { vars, bits }) if vars.as_slice() == [FnVar::Pin(a16)] && bits & 0b11 == 0b10
    );
    follows
        && m.seq.is_none()
        && m.class == MasterClass::Core
        && m.pins[*y].three_state.is_none()
        && m.arcs.iter().any(|t| {
            t.kind == ArcKind::Combinational
                && t.sense == Sense::Positive
                && t.from == a16
                && t.to == y16
        })
}

fn names(libs: &LibSet, f: impl Fn(&Master) -> bool) -> Vec<String> {
    let mut v: Vec<String> = (0..libs.cell_count())
        .map(|i| libs.master(craft_core::id::LibCellId::new(i)))
        .filter(|m| f(m))
        .map(|m| m.name.clone())
        .collect();
    v.sort();
    v
}

/// The cells the mapper's old rule took for buffers and `Master::repeater` does not: three-state
/// buffers (a second input and a three-state output) and well-tap level shifters (special cells
/// of class `CoreWelltap`).
const SKY130_WIDER: [&str; 10] = [
    "sky130_fd_sc_hd__ebufn_1",
    "sky130_fd_sc_hd__ebufn_2",
    "sky130_fd_sc_hd__ebufn_4",
    "sky130_fd_sc_hd__ebufn_8",
    "sky130_fd_sc_hd__lpflow_lsbuf_lh_hl_isowell_tap_1",
    "sky130_fd_sc_hd__lpflow_lsbuf_lh_hl_isowell_tap_2",
    "sky130_fd_sc_hd__lpflow_lsbuf_lh_hl_isowell_tap_4",
    "sky130_fd_sc_hd__lpflow_lsbuf_lh_isowell_tap_1",
    "sky130_fd_sc_hd__lpflow_lsbuf_lh_isowell_tap_2",
    "sky130_fd_sc_hd__lpflow_lsbuf_lh_isowell_tap_4",
];

fn check(libs: &LibSet, expect_some: &str, wider: &[&str]) {
    let old_mapper = names(libs, mapper_rule);
    let old_timer = names(libs, timer_rule);
    let shared = names(libs, |m| {
        m.repeater().is_some_and(|r| r.kind == Repeater::Buffer)
    });
    assert!(
        shared.iter().any(|n| n.contains(expect_some)),
        "no buffer found: {shared:?}"
    );
    // The timer's old rule is the shared rule.
    assert_eq!(old_timer, shared, "timer rule against Master::repeater");
    // The mapper's old rule was wider by exactly these cells.
    let extra: Vec<String> = old_mapper
        .iter()
        .filter(|n| !shared.contains(n))
        .cloned()
        .collect();
    assert_eq!(extra, wider, "cells of the old mapper rule only");
    assert!(shared.iter().all(|n| old_mapper.contains(n)));
    // The mapper uses the shared rule.
    assert_eq!(
        names(libs, sc_synth::is_buffer),
        shared,
        "sc_synth::is_buffer"
    );
    let inverters = names(libs, |m| {
        m.repeater().is_some_and(|r| r.kind == Repeater::Inverter)
    });
    assert!(
        inverters.iter().any(|n| n.to_lowercase().contains("inv")),
        "no inverter found: {inverters:?}"
    );
    assert!(inverters.iter().all(|n| !shared.contains(n)));
}

#[test]
fn sky130_buffers_agree() {
    check(libs(), "buf_1", &SKY130_WIDER);
}

#[test]
fn asap7_buffers_agree() {
    check(asap7_libs(), "BUF", &[]);
}
