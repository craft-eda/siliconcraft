//! The contracts of the stages of `synthesize`: each stage meta agrees with its row of
//! `SYNTH_CONTRACTS` and declares the knob namespaces its body reads.

use sc_api::command::{Command as _, CommandKind, CommandMeta};
use sc_api::fact::{Fact, SYNTH_CONTRACTS};

use crate::clock_gate::ClockGateCmd;
use crate::datapath::DatapathCmd;
use crate::logic_opt::LogicOptCmd;
use crate::lower::LowerCmd;
use crate::map::MapCmd;
use crate::remove_unread::RemoveUnreadCmd;

fn row_of(m: &CommandMeta) -> &'static [Fact] {
    SYNTH_CONTRACTS
        .iter()
        .find(|r| r.command == m.id)
        .unwrap_or_else(|| panic!("no contract row for {}", m.id))
        .requires
}

#[test]
fn lower_contract_and_knobs() {
    let m = LowerCmd.meta();
    assert_eq!(m.requires, row_of(&m));
    assert_eq!(m.provides, [Fact::Bit]);
    assert_eq!(m.invalidates, [Fact::Netlist]);
    assert_eq!(m.kind, CommandKind::Mutation);
    assert!(m.undoable);
    assert_eq!(
        m.knobs,
        ["synth", "run.self_check", "datapath", "check", "sat", "hier"]
    );
}

#[test]
fn dce_contract_and_knobs() {
    let m = RemoveUnreadCmd.meta();
    assert_eq!(m.requires, row_of(&m));
    assert_eq!(m.requires, [Fact::Bit]);
    assert_eq!(m.invalidates, [Fact::Netlist]);
    assert_eq!(m.kind, CommandKind::Mutation);
    assert!(m.undoable && m.cancellable);
    assert_eq!(
        m.knobs,
        [
            "synth",
            "run.self_check",
            "hier",
            "equiv.resets",
            "equiv.clock",
            "equiv.reset_steps",
            "check",
            "sat",
            "datapath"
        ]
    );
}

#[test]
fn logic_opt_contract_and_knobs() {
    let m = LogicOptCmd.meta();
    assert_eq!(m.requires, row_of(&m));
    assert_eq!(m.requires, [Fact::Bit]);
    assert_eq!(m.invalidates, [Fact::Netlist]);
    assert_eq!(m.kind, CommandKind::Mutation);
    assert!(m.undoable && m.cancellable);
    assert_eq!(m.knobs, ["logic_opt", "worker", "synth.dont_use", "hier"]);
}

#[test]
fn clock_gating_contract_and_knobs() {
    let m = ClockGateCmd.meta();
    assert_eq!(m.requires, row_of(&m));
    assert_eq!(m.requires, [Fact::Bit, Fact::Library]);
    assert_eq!(m.provides, [] as [Fact; 0]);
    assert_eq!(m.invalidates, [Fact::Netlist]);
    assert_eq!(m.kind, CommandKind::Mutation);
    assert!(m.undoable && m.cancellable);
    assert_eq!(m.knobs, ["synth", "run.self_check", "check", "sat"]);
}

#[test]
fn map_contract_and_knobs() {
    let m = MapCmd.meta();
    assert_eq!(m.requires, row_of(&m));
    assert_eq!(m.requires, [Fact::Bit, Fact::Library, Fact::Constraints]);
    assert_eq!(m.provides, [Fact::Netlist]);
    assert_eq!(
        m.knobs,
        [
            "map",
            "synth",
            "run.self_check",
            "dft",
            "hier",
            "check",
            "sat",
            "opt",
            "timing",
            "wire",
            "place.global",
            "place.mlg",
            "kernel.backend.place"
        ]
    );
    assert_eq!(m.kind, CommandKind::Mutation);
    assert!(m.undoable);
    assert!(m.cancellable);
}

#[test]
fn datapath_contract_has_its_row() {
    let m = DatapathCmd.meta();
    assert_eq!(m.requires, row_of(&m));
    assert_eq!(m.kind, CommandKind::Mutation);
}
