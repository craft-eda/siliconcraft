//! The check of the pass `uniquify` (`UniquifyRefinement`) on its own: each fault of the pass
//! breaks the result in one way, and the check alone (no runner) must name that rule. A check that
//! returned no mismatch would fail every test here.
#![allow(clippy::unwrap_used, reason = "tests")]

use craft_db::MasterRef;
use craft_pass::{Check, Mismatch, Pass};
use sc_libbuild::netlist_text::NetlistText;
use sc_synth::{Uniquify, UniquifyFault, UniquifyRefinement, with_subject};

const DESIGN: &str = "module leaf (a, y);\n  input a;\n  output y;\n  sky130_fd_sc_hd__inv_1 g0 (.A(a), .Y(y));\nendmodule\nmodule top (a, b, x, y);\n  input a, b;\n  output x, y;\n  leaf u0 (.a(a), .y(x));\n  leaf u1 (.a(b), .y(y));\nendmodule\n";

fn netlist() -> NetlistText {
    let manifest = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let libs = format!("{manifest}/../sc-synth/tests/libs");
    let text = format!(
        "sc.netlist 1\nliberty {libs}/ties.lib\ntech_lef {libs}/ties.tlef\ncell_lef {libs}/buf_1.lef\ncell_lef {libs}/inv_1.lef\ncell_lef {libs}/conb_1.lef\n{DESIGN}"
    );
    NetlistText::read(&text, "t.sn", std::path::Path::new(".")).unwrap()
}

/// Runs the pass with `fault` (the pass alone, not the runner), lets `edit` change the result,
/// and gives what the check says.
fn mismatches(fault: Option<UniquifyFault>, edit: impl FnOnce(&mut craft_db::Db)) -> Vec<Mismatch> {
    let mut net = netlist();
    with_subject(net.db_mut(), |subject| {
        let before = subject.clone();
        let mut pass = Uniquify {
            fault,
            ..Uniquify::default()
        };
        let mut env = sc_synth::host::host_env("pass.netlist");
        pass.run(subject, &mut env).unwrap();
        edit(subject.db_mut());
        UniquifyRefinement
            .check(&before, subject, &(), &env, 8)
            .unwrap()
    })
}

fn whats(found: &[Mismatch]) -> Vec<(&str, &str)> {
    found
        .iter()
        .map(|m| (m.what.as_str(), m.unit.as_str()))
        .collect()
}

/// Disconnects the first pin of instance `inst` of module `module`.
fn cut_pin(db: &mut craft_db::Db, module: &str, inst: &str) {
    let d = db.snapshot().design;
    let m = (0..d.modules.len())
        .find(|&m| craft_core::names::NameLookup::name(&d, *d.modules.name.get(m)) == module)
        .unwrap();
    let i = (0..d.insts.len())
        .find(|&i| {
            *d.insts.alive.get(i) && d.insts.parent.get(i).raw() == m && d.inst_name(i) == inst
        })
        .unwrap();
    let pin = d.pins_of(craft_core::id::InstId::new(i))[0];
    let mut t = db.begin();
    t.connect(pin, None).unwrap();
    let _ = t.commit("edit");
}

#[test]
fn a_correct_result_has_no_mismatch() {
    assert_eq!(whats(&mismatches(None, |_| {})), []);
}

#[test]
fn copies_without_a_link_are_a_copy_link_mismatch() {
    let found = mismatches(Some(UniquifyFault::CopyNotLinked), |_| {});
    assert!(
        whats(&found).contains(&("copy link", "leaf_1")),
        "{found:?}"
    );
}

#[test]
fn a_copy_that_differs_from_its_origin_is_a_structure_mismatch() {
    let found = mismatches(Some(UniquifyFault::CopyDiffers), |_| {});
    let m = found
        .iter()
        .find(|m| m.what == "structure" && m.unit == "leaf_1")
        .unwrap_or_else(|| panic!("{found:?}"));
    assert!(m.after.contains("g0"), "{m:?}");
}

#[test]
fn a_module_with_two_instances_left_is_an_instances_mismatch() {
    let found = mismatches(Some(UniquifyFault::InstanceNotCopied), |_| {});
    assert!(whats(&found).contains(&("instances", "leaf")), "{found:?}");
}

#[test]
fn a_dropped_module_instance_is_an_instance_tree_mismatch() {
    let found = mismatches(Some(UniquifyFault::InstanceDropped), |_| {});
    let m = found
        .iter()
        .find(|m| m.what == "instance tree")
        .unwrap_or_else(|| panic!("{found:?}"));
    assert_eq!(m.unit, "u1");
}

/// A module that existed before is held to the structure it had: a rewired pin of a parent, a
/// pin dropped from a module that was not copied and an edit of the origin all differ from the
/// input.
#[test]
fn a_module_of_the_input_that_changed_is_a_structure_mismatch() {
    let found = mismatches(None, |db| cut_pin(db, "top", "u1"));
    assert!(whats(&found).contains(&("structure", "top")), "{found:?}");
    let found = mismatches(None, |db| cut_pin(db, "leaf", "g0"));
    assert!(whats(&found).contains(&("structure", "leaf")), "{found:?}");
}

#[test]
fn a_master_of_a_parent_that_points_elsewhere_is_a_structure_mismatch() {
    let found = mismatches(None, |db| {
        let d = db.snapshot().design;
        let lib = (0..d.insts.len())
            .find(|&i| {
                *d.insts.alive.get(i) && matches!(*d.insts.master.get(i), MasterRef::LibCell(_))
            })
            .unwrap();
        let other = (0..d.insts.len())
            .find(|&i| {
                *d.insts.alive.get(i) && matches!(*d.insts.master.get(i), MasterRef::Module(_))
            })
            .unwrap();
        // Make `top/u0` an instance of the cell of `leaf/g0`.
        let master = *d.insts.master.get(lib);
        let mut t = db.begin();
        t.set_master(craft_core::id::InstId::new(other), master)
            .unwrap();
        let _ = t.commit("edit");
    });
    assert!(
        whats(&found).iter().any(|(w, _)| *w == "structure"),
        "{found:?}"
    );
}
