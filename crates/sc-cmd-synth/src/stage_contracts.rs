//! The contracts of the stages of `synthesize`: each stage meta agrees with its row of
//! `SYNTH_CONTRACTS` and declares the knob namespaces its body reads.

use sc_api::command::{Command as _, CommandKind, CommandMeta};
use sc_api::fact::{Fact, SYNTH_CONTRACTS};

use crate::clock_gate::ClockGateCmd;
use crate::datapath::DatapathCmd;
use crate::logic_opt::LogicOptCmd;
use crate::lower::LowerCmd;
use crate::map::MapCmd;
use crate::datapath_pass::Datapath;
use crate::remove_unread::RemoveUnreadCmd;
use crate::uniquify::Uniquify;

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

/// The ids of the passes that this crate owns are in the table of pass names (`sc_pass::names`),
/// in US snake case, and the Rust type is the `UpperCamelCase` form of the id. The passes of
/// `sc-synth` are checked in its `tests/it/pass_names.rs`.
#[test]
fn datapath_and_uniquify_are_in_the_table_of_pass_names() {
    use sc_pass::names::{banned_spelling, camel, is_pass_name, is_snake};
    fn bare<T>() -> String {
        let full = std::any::type_name::<T>();
        let name = full.split('<').next().unwrap_or(full);
        name.rsplit("::").next().unwrap_or(name).to_owned()
    }
    let rows = [
        (Datapath::META.name, bare::<Datapath<'static>>()),
        (Uniquify::META.name, bare::<Uniquify>()),
    ];
    assert_eq!(rows[0].0, "datapath");
    assert_eq!(rows[1].0, "uniquify");
    for (id, ty) in rows {
        assert!(is_pass_name(id), "`{id}` is not in the table of pass names");
        assert!(is_snake(id), "`{id}` is not lower snake case");
        assert_eq!(banned_spelling(id), None, "`{id}` is not US spelling");
        assert_eq!(ty, camel(id), "the type of pass `{id}`");
    }
}
