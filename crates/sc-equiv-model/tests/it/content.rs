//! Grouping of the modules of a netlist by content: the checker's own walk and digest.

#![allow(
    clippy::unwrap_used,
    reason = "test code: a failed unwrap is the failure"
)]

use std::collections::BTreeMap;

use sc_core::hier_name::HierPath;
use sc_equiv_model::codes::EQV0311;
use sc_equiv_model::content::{
    group_by_content, group_by_content_with_equal_digests as equal_digests, occurrences_of,
};
use sc_equiv_model::ir::{
    CellTarget, Conn, Dir, Inst, InstTarget, Model, Module, ModuleId, Port, SideCondition, Sig,
    SigId, net_inst_name,
};

fn leaf(name: &str, port: &str, width: u32) -> Module {
    Module {
        name: name.to_owned(),
        ports: vec![Port {
            name: sc_equiv_model::ir::DeclName::parse(port).unwrap(),
            dir: Dir::In,
            sig: SigId(0),
        }],
        sigs: vec![Sig { width, name: None }],
        nodes: Vec::new(),
        regs: Vec::new(),
        latches: Vec::new(),
        clock_gates: Vec::new(),
        insts: Vec::new(),
    }
}

fn inst(name: &str, m: u32) -> Inst {
    Inst {
        name: net_inst_name(name).unwrap(),
        target: InstTarget::Module(ModuleId(m)),
        conns: vec![Conn {
            port: "a".to_owned(),
            dir: Dir::In,
            sig: SigId(0),
        }],
    }
}

fn parent(name: &str, insts: Vec<Inst>) -> Module {
    let mut m = leaf(name, "a", 1);
    m.insts = insts;
    m
}

fn model(modules: Vec<Module>, top: u32) -> Model {
    Model {
        modules,
        top: ModuleId(top),
        side_conditions: Vec::new(),
        wires: BTreeMap::new(),
    }
}

fn paths(g: &sc_equiv_model::content::Group) -> Vec<String> {
    g.occurrences.iter().map(HierPath::display).collect()
}

/// Netlist: `top` holds `u0` and `u1` of two equal modules `l0` and `l1` (different names).
/// Gold: both are the module `l`.
fn pair() -> (Model, Model) {
    let imp = model(
        vec![
            leaf("l0", "a", 1),
            leaf("l1", "a", 1),
            parent("top", vec![inst("u0", 0), inst("u1", 1)]),
        ],
        2,
    );
    let gold = model(
        vec![
            leaf("l", "a", 1),
            parent("top", vec![inst("u0", 0), inst("u1", 0)]),
        ],
        1,
    );
    (imp, gold)
}

#[test]
fn equal_netlist_modules_form_one_group() {
    let (imp, gold) = pair();
    let g = group_by_content(&imp, &gold, 1).unwrap();
    assert_eq!(g.groups.len(), 2, "{:?}", g.groups);
    // The top first (depth first, instances in order), then the leaf group.
    assert_eq!(paths(&g.groups[0]), vec![""]);
    assert_eq!(g.groups[0].netlist_module, ModuleId(2));
    assert_eq!(g.groups[0].gold, ModuleId(1));
    assert_eq!(paths(&g.groups[1]), vec!["u0", "u1"]);
    assert_eq!(g.groups[1].netlist_module, ModuleId(0));
    assert_eq!(g.groups[1].gold, ModuleId(0));
}

#[test]
fn modules_that_differ_stay_apart() {
    let (mut imp, gold) = pair();
    imp.modules[1] = leaf("l1", "a", 2);
    let g = group_by_content(&imp, &gold, 1).unwrap();
    // The top and one group for each leaf content; both leaves have the one Gold module.
    assert_eq!(g.groups.len(), 3, "{:?}", g.groups);
    assert_eq!(paths(&g.groups[1]), vec!["u0"]);
    assert_eq!(paths(&g.groups[2]), vec!["u1"]);
}

#[test]
fn occurrences_with_different_gold_are_refused() {
    let (imp, mut gold) = pair();
    // Gold: u1 is a module of another content, so one netlist content has two Gold contents.
    gold.modules.insert(1, leaf("m", "a", 3));
    gold.modules[2].insts = vec![inst("u0", 0), inst("u1", 1)];
    gold.top = ModuleId(2);
    let err = group_by_content(&imp, &gold, 1).unwrap_err();
    assert_eq!(err.code().as_str(), "EQV0361", "{err:?}");
    assert_eq!(
        err.message,
        "the netlist module l0 is at u0 and at u1, but the Gold modules l and m there differ in content"
    );
}

#[test]
fn an_occurrence_without_a_gold_module_is_refused() {
    let (imp, mut gold) = pair();
    gold.modules[1].insts.pop();
    let err = group_by_content(&imp, &gold, 1).unwrap_err();
    assert_eq!(err.code().as_str(), "EQV0362", "{err:?}");
    assert!(err.message.contains("u1"), "{}", err.message);
}

#[test]
fn a_cycle_is_refused() {
    let imp = model(vec![parent("top", vec![inst("u", 0)])], 0);
    let err = occurrences_of(&imp).unwrap_err();
    assert_eq!(err.code().as_str(), "EQV0306", "{err:?}");
    assert_eq!(err.message, "the module hierarchy is recursive: top -> top");
    let err = group_by_content(&imp, &imp, 1).unwrap_err();
    assert_eq!(err.code().as_str(), "EQV0306", "{err:?}");
}

/// A chain of parents over shared leaves: the same groups at 1 and 8 threads.
#[test]
fn a_chain_of_parents_groups_alike_at_one_and_eight_threads() {
    // Netlist: leaves 0 and 1 (equal), parents 2 to 7, each over the one before.
    let mut imp = vec![leaf("l", "a", 1), leaf("l2", "a", 1)];
    let mut gold = vec![leaf("l", "a", 1)];
    for k in 0..6u32 {
        let (ic, gc) = if k == 0 { (0, 0) } else { (k + 1, k) };
        imp.push(parent(
            &format!("p{k}"),
            vec![inst("c0", ic), inst("c1", 1), inst("c2", 0)],
        ));
        gold.push(parent(
            &format!("p{k}"),
            vec![inst("c0", gc), inst("c1", 0), inst("c2", 0)],
        ));
    }
    let (imp, gold) = (model(imp, 7), model(gold, 6));
    let one = group_by_content(&imp, &gold, 1).unwrap();
    let eight = group_by_content(&imp, &gold, 8).unwrap();
    assert_eq!(one, eight);
    // Six parents, one group each, and the leaves in one group.
    assert_eq!(one.groups.len(), 7);
    assert_eq!(one.groups[6].occurrences.len(), 13);
}

/// A leaf with `rows` extra signals, so that a level is worth several chunks.
fn heavy(name: &str, width: u32, rows: usize) -> Module {
    let mut m = leaf(name, "a", width);
    m.sigs.extend((0..rows).map(|_| Sig {
        width: 1,
        name: None,
    }));
    m
}

/// A level of 200 modules and 200000 rows: the digests and the compares run on several
/// threads. Twenty are equal (a bucket past the small size, compared in rounds), the others
/// differ by a width.
#[test]
fn a_wide_level_gives_the_same_groups_on_every_thread_count() {
    let mut mods: Vec<Module> = (0..200u32)
        .map(|i| {
            let w = if i < 20 { 1 } else { i + 1 };
            heavy(&format!("l{i}"), w, 1000)
        })
        .collect();
    let insts: Vec<Inst> = (0..200).map(|i| inst(&format!("u{i}"), i)).collect();
    mods.push(parent("top", insts));
    let m = model(mods, 200);
    let serial = group_by_content(&m, &m, 1).unwrap();
    for threads in [2, 8] {
        assert_eq!(group_by_content(&m, &m, threads).unwrap(), serial);
        assert_eq!(equal_digests(&m, &m, threads).unwrap(), serial);
    }
    // The top and 181 contents; the first has twenty occurrences, the rest one.
    assert_eq!(serial.groups.len(), 182);
    assert_eq!(serial.groups[1].occurrences.len(), 20);
    assert_eq!(serial.groups[2].occurrences.len(), 1);
}

/// With every digest equal, only the full compare can keep contents apart.
#[test]
fn the_full_compare_keeps_modules_apart_when_every_digest_is_equal() {
    let (mut imp, gold) = pair();
    imp.modules[1] = leaf("l1", "a", 2);
    let g = equal_digests(&imp, &gold, 1).unwrap();
    assert_eq!(g.groups.len(), 3, "{:?}", g.groups);
    // And equal modules still form one group.
    let (imp, gold) = pair();
    assert_eq!(equal_digests(&imp, &gold, 1).unwrap().groups.len(), 2);
}

/// Two parents equal in their own rows, whose callees differ only two levels down.
#[test]
fn a_difference_two_levels_down_keeps_the_parents_apart() {
    let m = model(
        vec![
            leaf("x1", "a", 1),                                // 0
            parent("b0", vec![inst("c", 0)]),                  // 1
            parent("a0", vec![inst("c", 1)]),                  // 2
            leaf("x2", "a", 2),                                // 3
            parent("b1", vec![inst("c", 3)]),                  // 4
            parent("a1", vec![inst("c", 4)]),                  // 5
            parent("top", vec![inst("u0", 2), inst("u1", 5)]), // 6
        ],
        6,
    );
    for g in [group_by_content(&m, &m, 1), equal_digests(&m, &m, 1)] {
        let g = g.unwrap();
        // The top, then three modules under each of `u0` and `u1`: nothing merges.
        assert_eq!(g.groups.len(), 7, "{:?}", g.groups);
    }
}

fn with_cell(name: &str, cell: CellTarget) -> Module {
    let mut m = leaf(name, "a", 1);
    m.insts.push(Inst {
        name: net_inst_name("g").unwrap(),
        target: InstTarget::Cell(cell),
        conns: Vec::new(),
    });
    m
}

/// Two modules that differ only in the dependencies of their cell: the digest does not read
/// them (it is the same for both), so the full compare keeps them apart.
#[test]
fn a_difference_in_the_deps_of_a_cell_keeps_modules_apart() {
    let plain = CellTarget::new("AND2");
    let deps = CellTarget::new("AND2").with_dep("y", &["a"]);
    let m = model(
        vec![
            with_cell("m0", plain),
            with_cell("m1", deps),
            parent("top", vec![inst("u0", 0), inst("u1", 1)]),
        ],
        2,
    );
    for g in [group_by_content(&m, &m, 1), equal_digests(&m, &m, 1)] {
        assert_eq!(g.unwrap().groups.len(), 3);
    }
}

/// The Gold check holds when the digests collide: it is decided by the class of the Gold
/// modules, which come from the full compare.
#[test]
fn the_gold_check_holds_with_equal_digests() {
    let (imp, mut gold) = pair();
    gold.modules.insert(1, leaf("m", "a", 3));
    gold.modules[2].insts = vec![inst("u0", 0), inst("u1", 1)];
    gold.top = ModuleId(2);
    let err = equal_digests(&imp, &gold, 1).unwrap_err();
    assert_eq!(err.code().as_str(), "EQV0361", "{err:?}");
}

#[test]
fn ids_that_name_nothing_are_refused() {
    // An instance of a module the model does not have.
    let m = model(vec![parent("top", vec![inst("u", 9)])], 0);
    let err = group_by_content(&m, &m, 1).unwrap_err();
    assert_eq!(err.code().as_str(), "EQV0305", "{err:?}");
    assert_eq!(
        err.message,
        "module top: the instance u names id 9, but the model has 1 modules"
    );
    // A wire entry of a module that is not there.
    let mut w = model(vec![leaf("l", "a", 1)], 0);
    w.wires.insert(4, Vec::new());
    let err = group_by_content(&w, &w, 1).unwrap_err();
    assert_eq!(err.code().as_str(), "EQV0305", "{err:?}");
    assert_eq!(
        err.message,
        "a wire entry names id 4, but the model has 1 modules"
    );
    // A side condition of a module that is not there.
    let mut s = model(vec![leaf("l", "a", 1)], 0);
    s.side_conditions.push(SideCondition {
        module: ModuleId(3),
        sig: SigId(0),
        refusal: sc_api::diag::Diagnostic::new(EQV0311, "x"),
    });
    let err = group_by_content(&s, &s, 1).unwrap_err();
    assert_eq!(err.code().as_str(), "EQV0305", "{err:?}");
    assert_eq!(
        err.message,
        "a side condition names id 3, but the model has 1 modules"
    );
}

/// Side conditions are part of the content: equal rows with another condition are another
/// content.
#[test]
fn a_side_condition_is_content() {
    let cond = |m: u32, text: &str| SideCondition {
        module: ModuleId(m),
        sig: SigId(0),
        refusal: sc_api::diag::Diagnostic::new(EQV0311, text),
    };
    let mut m = model(
        vec![
            leaf("l0", "a", 1),
            leaf("l1", "a", 1),
            parent("top", vec![inst("u0", 0), inst("u1", 1)]),
        ],
        2,
    );
    m.side_conditions = vec![cond(0, "same"), cond(1, "same")];
    assert_eq!(group_by_content(&m, &m, 1).unwrap().groups.len(), 2);
    m.side_conditions = vec![cond(0, "same"), cond(1, "other")];
    assert_eq!(group_by_content(&m, &m, 1).unwrap().groups.len(), 3);
}
