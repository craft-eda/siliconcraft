//! The contracts of the stages of `synthesize`: each stage meta agrees with its row of
//! `SYNTH_CONTRACTS` and declares the knob namespaces its body reads.

use sc_api::command::{Command as _, CommandKind, CommandMeta};
use sc_api::fact::{Fact, SYNTH_CONTRACTS};

use crate::clock_gate::ClockGateCmd;
use crate::datapath::DatapathCmd;
use crate::dft::insert::ScanCmd;
use crate::expand::ExpandCmd;
use crate::logic_opt::LogicOptCmd;
use crate::lower::LowerCmd;
use crate::map::MapCmd;
use crate::remove_unread::RemoveUnreadCmd;
use crate::tie::InsertTiesCmd;
use crate::uniquify::UniquifyCmd;
use sc_opt::datapath::Datapath;
use sc_synth::Uniquify;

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
        [
            "synth",
            "run.self_check",
            "datapath",
            "check",
            "sat",
            "hier",
            "frontend"
        ]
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
    assert_eq!(
        m.knobs,
        [
            "logic_opt",
            "synth.dont_use",
            "hier",
            "synth.self_check_patterns",
            "run.self_check"
        ]
    );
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
            "wire"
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

/// The stages after the map are not rows of `SYNTH_CONTRACTS`: their contract is the facts they
/// read and the facts a placed design loses.
const LOST_BY_NEW_CELLS: [Fact; 4] = [
    Fact::Placed,
    Fact::Legal,
    Fact::Parasitics,
    Fact::GlobalRouted,
];

#[test]
fn uniquify_contract_and_knobs() {
    let m = UniquifyCmd.meta();
    assert_eq!(m.id, "uniquify");
    assert_eq!(m.requires, [Fact::Netlist]);
    assert_eq!(m.provides, [] as [Fact; 0]);
    assert_eq!(m.invalidates, LOST_BY_NEW_CELLS);
    assert_eq!(m.kind, CommandKind::Mutation);
    assert!(m.undoable);
    assert!(m.keeps_power_intent, "the copies keep the power intent");
    assert_eq!(m.knobs, ["synth.self_check_patterns", "run.self_check"]);
    assert_eq!(Uniquify::META.name, "uniquify");
}

#[test]
fn expand_contract_and_knobs() {
    let m = ExpandCmd.meta();
    assert_eq!(m.id, "expand");
    assert_eq!(m.requires, [Fact::Netlist]);
    assert_eq!(m.provides, [] as [Fact; 0]);
    assert_eq!(m.invalidates, LOST_BY_NEW_CELLS);
    assert_eq!(m.kind, CommandKind::Mutation);
    assert!(m.undoable);
    assert!(
        m.keeps_power_intent,
        "the flatten and the copies keep the power intent"
    );
    assert_eq!(m.knobs, ["run.self_check"]);
    // The diagnostics of the flatten (those of `design.flatten`) and the uniquify codes.
    for code in [
        "DB0023", "DB0024", "DB0029", "DB0030", "DB0032", "DB0033", "DB0043", "SYN1601", "SYN1602",
        "SYN1603", "SYN1604", "SYN1607",
    ] {
        assert!(m.diagnostics.contains(&code), "{code}");
    }
    assert!(crate::stage_meta("expand").is_some());
}

#[test]
fn scan_contract_and_knobs() {
    let m = ScanCmd.meta();
    assert_eq!(m.id, "scan");
    assert_eq!(m.requires, [Fact::Library, Fact::Netlist]);
    assert_eq!(m.provides, [] as [Fact; 0]);
    assert_eq!(m.invalidates, LOST_BY_NEW_CELLS);
    assert_eq!(m.kind, CommandKind::Mutation);
    assert!(m.undoable);
    assert_eq!(
        m.knobs,
        [
            "dft",
            "sat",
            "synth.dont_use",
            "synth.self_check_patterns",
            "run.self_check"
        ]
    );
    assert_eq!(sc_synth::Scan::META.name, "scan");
}

#[test]
fn ties_contract_and_knobs() {
    let m = InsertTiesCmd.meta();
    assert_eq!(m.id, "synth.insert_ties");
    assert_eq!(m.requires, [Fact::Library, Fact::Netlist]);
    assert_eq!(m.provides, [] as [Fact; 0]);
    assert_eq!(m.invalidates, LOST_BY_NEW_CELLS);
    assert_eq!(m.kind, CommandKind::Mutation);
    assert!(m.undoable);
    assert_eq!(
        m.knobs,
        [
            "tie",
            "synth.dont_use",
            "synth.self_check_patterns",
            "run.self_check"
        ]
    );
    assert_eq!(sc_synth::InsertTies::META.name, "insert_ties");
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
