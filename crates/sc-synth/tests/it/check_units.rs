//! Check units: the outputs of a module split by the cost of their cones (`map::units`).

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests")]

use craft_api::diag::Diagnostic;
use craft_bit::{Lit, NodeKind};
use craft_core::id::InstId;
use craft_db::{Design, MasterRef};
use craft_kernel::Job;
use craft_word::{OpSpec, WordIr};
use sc_check::{CheckOpts, comb_cut};
use sc_synth::codes::SYN0543;
use sc_synth::{
    Checked, LowerOpts, MapOpts, check_golden_units, check_netlist_units, lower, map_design,
};

use crate::check::{design_ir, hier_ir, mapped, opts};
use crate::common::fixture::{cell, libs, match_lib, new_db};

fn check_units(golden: &WordIr, d: &Design, unit_cost: u64) -> Result<Checked, Vec<Diagnostic>> {
    check_units_with(golden, d, unit_cost, &opts(200_000))
}

fn check_units_with(
    golden: &WordIr,
    d: &Design,
    unit_cost: u64,
    o: &CheckOpts,
) -> Result<Checked, Vec<Diagnostic>> {
    check_golden_units(
        &golden.golden(),
        d,
        (libs(), match_lib()),
        &LowerOpts::for_golden(sc_synth::lower::prove::TreeProof::default()),
        None,
        (o, unit_cost),
        &Job::default(),
        &|_, _| {},
    )
}

/// The code and the text of each diagnostic up to its counterexample: a unit lists the inputs
/// of its own cones, so the assignment differs with the split, the verdict and the output
/// do not.
fn verdicts(errs: &[Diagnostic]) -> Vec<(String, String)> {
    errs.iter()
        .map(|e| {
            let head = e.message.split("; counterexample").next().unwrap_or("");
            (e.code().as_str().to_owned(), head.to_owned())
        })
        .collect()
}

/// The first two-input gate gets the cell of its dual function.
fn edited(ir: &WordIr) -> craft_db::Db {
    let mut db = mapped(ir);
    let mut t = db.begin();
    let d = t.design();
    let other = |n: &str| match n {
        "sky130_fd_sc_hd__and2_1" => Some("or2_1"),
        "sky130_fd_sc_hd__or2_1" => Some("and2_1"),
        "sky130_fd_sc_hd__nand2_1" => Some("nor2_1"),
        "sky130_fd_sc_hd__nor2_1" => Some("nand2_1"),
        "sky130_fd_sc_hd__nand3_1" => Some("nor3_1"),
        "sky130_fd_sc_hd__nor3_1" => Some("nand3_1"),
        _ => None,
    };
    let (inst, new) = (0..d.insts.len())
        .find_map(|i| {
            let MasterRef::LibCell(c) = *d.insts.master.get(i) else {
                return None;
            };
            let to = other(&libs().master(c).name)?;
            Some((InstId::new(i), cell(to)))
        })
        .expect("a gate with a dual");
    t.set_master(inst, MasterRef::LibCell(new)).unwrap();
    let _ = t.commit("edit");
    db
}

#[test]
fn a_module_that_fits_the_target_is_one_unit_and_a_small_target_splits_it() {
    let ir = design_ir(false);
    let db = mapped(&ir);
    let snap = db.snapshot();
    let whole = check_units(&ir, &snap.design, u64::MAX).unwrap();
    assert_eq!(whole.units, 1);
    assert_eq!(whole.duplicated, 0);
    let split = check_units(&ir, &snap.design, 1).unwrap();
    assert!(split.units > 1, "{split:?}");
    assert!(
        split.largest_unit < whole.largest_unit,
        "{split:?} {whole:?}"
    );
    // The same outputs and registers are covered, whatever the units.
    assert_eq!(split.outputs, whole.outputs);
    assert_eq!(split.registers, whole.registers);
}

/// Soundness: a netlist that differs is refused in a split unit exactly as in a whole module.
#[test]
fn a_difference_is_found_in_a_split_unit_as_in_a_whole_module() {
    let ir = design_ir(false);
    let db = edited(&ir);
    let snap = db.snapshot();
    let whole = check_units(&ir, &snap.design, u64::MAX).unwrap_err();
    let split = check_units(&ir, &snap.design, 1).unwrap_err();
    assert_eq!(whole[0].code().as_str(), "CHK0001", "{whole:?}");
    assert!(
        whole[0]
            .message
            .starts_with("synth.check: module top: output `q["),
        "{}",
        whole[0].message
    );
    assert!(whole[0].message.contains("differs; counterexample: "));
    assert_eq!(verdicts(&whole), verdicts(&split));
    // The counterexample of the unit is a real one: it names inputs.
    assert!(split[0].message.contains("counterexample: "), "{split:?}");
}

#[test]
fn the_units_of_a_hierarchy_give_the_report_of_the_whole_modules_at_any_thread_count() {
    let db = mapped(&hier_ir(true, true));
    let snap = db.snapshot();
    let golden = hier_ir(false, false);
    let whole = verdicts(&check_units(&golden, &snap.design, u64::MAX).unwrap_err());
    assert!(whole.iter().all(|v| v.0 == "CHK0001"), "{whole:?}");
    assert!(
        whole
            .iter()
            .any(|v| v.1.contains("module leaf: output `y[")),
        "{whole:?}"
    );
    let run = || verdicts(&check_units(&golden, &snap.design, 1).unwrap_err());
    let split = run();
    assert_eq!(whole, split);
    assert_eq!(craft_kernel::pool(1).unwrap().install(run), split);
    assert_eq!(craft_kernel::pool(4).unwrap().install(run), split);
}

/// An output that no unit decides is open, not a failure: the same warnings and the same
/// count as for a whole module.
#[test]
fn an_undecided_unit_leaves_the_outputs_open() {
    let ir = design_ir(false);
    let db = mapped(&ir);
    let snap = db.snapshot();
    let whole = check_units_with(&ir, &snap.design, u64::MAX, &opts(0)).unwrap();
    let split = check_units_with(&ir, &snap.design, 1, &opts(0)).unwrap();
    assert_eq!(*split.notes.last().unwrap().code(), SYN0543, "{split:?}");
    assert_eq!(verdicts(&whole.notes), verdicts(&split.notes));
    assert_eq!(
        (whole.unproved, whole.outputs),
        (split.unproved, split.outputs)
    );
    assert!(split.unproved > 1, "{split:?}");
    assert!(
        split.notes[..split.notes.len() - 1]
            .iter()
            .all(|w| w.code().as_str() == "CHK0002")
    );
}

/// The escalation allowance of a module is divided over its units, so a share that is too
/// small for the call leaves the outputs of the unit open (`CHK0002`), where the whole module
/// with the same allowance decides them.
#[test]
fn a_too_small_share_of_the_allowance_gives_chk0002() {
    let ir = design_ir(false);
    let db = mapped(&ir);
    let snap = db.snapshot();
    let whole = |allowance: u64| {
        let o = CheckOpts {
            escalation: allowance,
            ..opts(0)
        };
        check_units_with(&ir, &snap.design, u64::MAX, &o).is_ok_and(|c| c.unproved == 0)
    };
    // An allowance at the edge of what decides the whole module (no conflict in the first pass,
    // so every output needs the escalation): a search that doubles, then halves, which finds
    // the least such value when deciding is monotone in the allowance and an edge otherwise.
    let mut hi = 1u64;
    while !whole(hi) {
        hi *= 2;
        assert!(hi <= 1 << 20, "the whole module is never decided");
    }
    let (mut lo, mut hi) = (hi / 2, hi);
    while lo + 1 < hi {
        let mid = lo + (hi - lo) / 2;
        if whole(mid) {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    // At that allowance the share of each unit is too little.
    let o = CheckOpts {
        escalation: hi,
        ..opts(0)
    };
    let decided =
        check_units_with(&ir, &snap.design, u64::MAX, &o).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(decided.unproved, 0, "{decided:?}");
    let split = check_units_with(&ir, &snap.design, 1, &o).unwrap();
    assert_eq!(*split.notes.last().unwrap().code(), SYN0543, "{split:?}");
    assert!(
        split.notes[..split.notes.len() - 1]
            .iter()
            .all(|w| w.code().as_str() == "CHK0002"),
        "{split:?}"
    );
}

/// A unit that fails with an error (not a verdict) fails the module, whatever the split:
/// a gate of `leaf` that reads a node of `top` is `CHK0106` in the unit that holds its cone.
#[test]
fn a_unit_error_fails_the_module() {
    let ir = hier_ir(false, false);
    let mut l = lower(&ir, libs(), match_lib(), &LowerOpts::default()).unwrap();
    let mut db = new_db();
    let mut t = db.begin();
    map_design(&l.bit, match_lib(), libs(), &MapOpts::default(), &mut t).unwrap();
    let _ = t.commit("map");
    let snap = db.snapshot();
    let run = |bit: &craft_bit::BitIr, unit_cost: u64| {
        check_netlist_units(
            bit,
            &snap.design,
            None,
            (&opts(200_000), unit_cost),
            &Job::default(),
            &|_, _| {},
        )
    };
    run(&l.bit, 1).unwrap_or_else(|d| panic!("{d:#?}"));
    let mods = l.bit.modules();
    let find = |name: &str| {
        *mods
            .iter()
            .find(|&&m| l.bit.module_name(m) == name)
            .unwrap()
    };
    let (leaf, top) = (find("leaf"), find("top"));
    // A gate of `leaf` that reads a gate which has moved to `top` (not a port driver).
    let roots: Vec<_> = comb_cut(&l.bit, leaf)
        .outputs
        .iter()
        .map(|o| o.1.node())
        .collect();
    let moved = l
        .bit
        .nodes_of(leaf)
        .into_iter()
        .filter(|&n| l.bit.node_kind(n) == NodeKind::And)
        .flat_map(|g| l.bit.fanins(g).map(Lit::node))
        .find(|&h| l.bit.node_kind(h) == NodeKind::And && !roots.contains(&h))
        .expect("a gate that reads a gate");
    let bad = craft_bit::fuzz::with_node_module(&l.bit, moved, top);
    l.bit = bad;
    for unit_cost in [u64::MAX, 1] {
        let errs = run(&l.bit, unit_cost).unwrap_err();
        assert_eq!(errs[0].code().as_str(), "CHK0106", "{unit_cost}: {errs:?}");
    }
}

/// A module with no output pair (here one input that nothing reads) is one empty unit that
/// the check passes through like any other.
#[test]
fn a_module_with_no_output_pair_is_one_empty_unit() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    ir.add_op(
        m,
        OpSpec::Input {
            name: "a",
            width: 1,
        },
        None,
        None,
    )
    .unwrap();
    let db = mapped(&ir);
    let snap = db.snapshot();
    let c = check_units(&ir, &snap.design, 1).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!((c.modules, c.outputs, c.units), (1, 0, 1), "{c:?}");
}
