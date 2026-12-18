//! The one occurrence walk of `sc-db` against the readers that kept their own walk or their own
//! order: the checker's flat wires (`sc-equiv-model`) for the Word IR, and the module prefixes
//! (plain and checked) for the design. The fixtures are small deep trees (the corpus designs are
//! too heavy for a test): three levels, sharing at two levels, a dead instance row.
#![allow(clippy::unwrap_used, reason = "test code")]

use std::collections::BTreeMap;

use sc_db::hier::{PrefixError, SharedModule, module_prefixes, module_prefixes_checked};
use sc_db::occurrence::{occurrence_counts, occurrences, occurrences_once};
use sc_db::{Db, Design, MasterRef};
use sc_equiv::model::content::{group_by_content, occurrences_of};
use sc_equiv::model::ir::{Inst, InstTarget, Model, Module, ModuleId, net_inst_name};
use sc_equiv::model::wires::{Leaf, flat_wires};
use sc_equiv::word::{read_text, to_model};

fn text_of(l: &Leaf) -> String {
    let at = if l.path.is_root() {
        String::new()
    } else {
        format!("{}.", l.path.display())
    };
    format!("{at}{}[{}]", l.pin, l.bit)
}

/// Three levels with two instances of a module at each of the two upper levels: four pads
/// below the top, so a walk that drops an instance drops a wire.
const DEEP: &str = "sc.word 1
library \"PAD\" {
  %0 = input \"oe\" : i1
  %1 = output \"q\" %0 : i1
  inout \"pad\" : i4
}
module \"ring\" {
  %0 = input \"oe\" : i1
  %1 = inst \"PAD\" \"u_pad\" (%0) : i1
  output \"q\" %1
  inout \"io\" : i4
  attach \"io\" port \"io\" 0..4, pin \"u_pad\" \"pad\" 0..4
}
module \"mid\" {
  %0 = input \"oe\" : i1
  %1 = inst \"ring\" \"r0\" (%0) : i1
  %2 = inst \"ring\" \"r1\" (%0) : i1
  output \"q\" %1
  inout \"m\" : i4
  attach \"m\" port \"m\" 0..4, pin \"r0\" \"io\" 0..4, pin \"r1\" \"io\" 0..4
}
module \"top\" {
  %0 = input \"oe\" : i1
  %1 = inst \"mid\" \"m0\" (%0) : i1
  %2 = inst \"mid\" \"m1\" (%0) : i1
  output \"q\" %1
  inout \"p\" : i4
  attach \"p\" port \"p\" 0..4, pin \"m0\" \"m\" 0..4, pin \"m1\" \"m\" 0..4
}
";

/// `WordIr::flat_wires` (on the walk of `sc-db`) is the flat wires of the checker's own walk.
#[test]
fn the_word_walk_gives_the_wires_of_the_checkers_walk() {
    let ir = read_text(DEEP, "t.wir").unwrap().0;
    let flat = flat_wires(to_model(&ir, "top").unwrap().model()).unwrap();
    let mut ours: Vec<Vec<String>> = flat
        .iter()
        .map(|w| {
            let mut s: Vec<String> = w.iter().map(text_of).collect();
            s.sort();
            s
        })
        .collect();
    ours.sort();
    let top = ir
        .modules()
        .into_iter()
        .find(|m| ir.module_name(*m) == "top")
        .unwrap();
    let mut reference: Vec<Vec<String>> = ir
        .flat_wires(top)
        .into_iter()
        .map(|mut w| {
            w.sort();
            w
        })
        .collect();
    reference.sort();
    assert_eq!(ours, reference);
    // One wire for each bit, with the top port and the four pads below it.
    assert_eq!(flat.len(), 4);
    assert!(flat.iter().all(|w| w.len() == 5), "{flat:?}");
    // The walk itself: top, two mids, four rings.
    let walk = occurrences(&ir.hier(top));
    assert_eq!(walk.len(), 7);
}

/// The checker's own walk over its model lists the occurrences of the walk of `sc-db`: the same
/// paths and the same modules, in the same order.
#[test]
fn the_walk_agrees_with_the_db_walk() {
    let ir = read_text(DEEP, "t.wir").unwrap().0;
    let mapped = to_model(&ir, "top").unwrap();
    let ours = occurrences_of(mapped.model()).unwrap();
    let top = ir
        .modules()
        .into_iter()
        .find(|m| ir.module_name(*m) == "top")
        .unwrap();
    let walk = occurrences(&ir.hier(top));
    assert_eq!(walk.len(), 7);
    let theirs: Vec<(String, String)> = (0u32..)
        .zip(walk.modules())
        .map(|(o, &m)| {
            (
                walk.path(o).unwrap().display(),
                ir.module_name(m).to_owned(),
            )
        })
        .collect();
    let ours: Vec<(String, String)> = ours
        .iter()
        .map(|(p, m)| (p.display(), mapped.model().modules[m.index()].name.clone()))
        .collect();
    assert_eq!(ours, theirs);
    assert_eq!(ours[0].0, "");
    assert_eq!(ours[3].0, "m0.r1");
}

fn net_module(name: &str, insts: Vec<Inst>) -> Module {
    Module {
        name: name.to_owned(),
        ports: Vec::new(),
        sigs: Vec::new(),
        nodes: Vec::new(),
        regs: Vec::new(),
        latches: Vec::new(),
        clock_gates: Vec::new(),
        insts,
    }
}

fn net_inst(name: &str, m: u32) -> Inst {
    Inst {
        name: net_inst_name(name).unwrap(),
        target: InstTarget::Module(ModuleId(m)),
        conns: Vec::new(),
    }
}

fn net_model(modules: Vec<Module>, top: u32) -> Model {
    Model {
        modules,
        top: ModuleId(top),
        side_conditions: Vec::new(),
        wires: BTreeMap::new(),
    }
}

/// A netlist names an instance by a path (`u/v`, a flattened level). Its occurrence has the
/// path of the same leaf in the design of the tree `top / u / v`, and the Gold module is found
/// at that path.
#[test]
fn a_netlist_instance_named_by_a_path_is_the_occurrence_of_the_db_walk() {
    let d = design(&[("u", "top", "b"), ("v", "b", "a")], "");
    let walk = occurrences(&d.hier());
    // top, u, u/v.
    assert_eq!(walk.len(), 3);
    let leaf_path = walk.path(2).unwrap();
    assert_eq!(leaf_path.as_flat(), "u/v");
    // The netlist: the leaf under the top at `u/v`. Gold: the tree itself.
    let imp = net_model(
        vec![
            net_module("a", Vec::new()),
            net_module("top", vec![net_inst("u/v", 0)]),
        ],
        1,
    );
    let gold = net_model(
        vec![
            net_module("a", Vec::new()),
            net_module("b", vec![net_inst("v", 0)]),
            net_module("top", vec![net_inst("u", 1)]),
        ],
        2,
    );
    let ours = occurrences_of(&imp).unwrap();
    assert_eq!(ours[1].0, leaf_path);
    let groups = group_by_content(&imp, &gold, 1).unwrap();
    assert_eq!(groups.groups.len(), 2);
    assert_eq!(groups.groups[1].occurrences, vec![leaf_path]);
    // Gold's module at that path is the leaf `a`.
    assert_eq!(groups.groups[1].gold, ModuleId(0));
}

/// Modules `top`, `b`, `a`, `c` and the instances `(name, parent, master)` in ID order, one of
/// them deleted.
fn design(insts: &[(&str, &str, &str)], dead: &str) -> Design {
    let mut db = Db::new();
    let mut t = db.begin();
    let mut ids = BTreeMap::new();
    for n in ["top", "b", "a", "c", "b2", "a2", "c2"] {
        ids.insert(n, t.add_module(n));
    }
    t.set_top(Some(ids["top"])).unwrap();
    for &(name, parent, master) in insts {
        let i = t
            .add_inst(
                sc_db::ROOT_SCOPE,
                name,
                ids[parent],
                MasterRef::Module(ids[master]),
            )
            .unwrap();
        if name == dead {
            t.delete_inst(i).unwrap();
        }
    }
    let _ = t.commit("t");
    db.snapshot().design
}

/// A tree: no module is instantiated twice.
fn tree() -> Design {
    design(
        &[
            ("u1", "top", "b"),
            ("u2", "top", "b2"),
            ("gone", "top", "c"),
            ("x", "b", "a"),
            ("y", "b2", "a2"),
            ("z", "a", "c"),
            ("w", "a2", "c2"),
        ],
        "gone",
    )
}

/// Sharing at two levels: `a` is under `u2` and under `u1/x`, `c` under `u1/y` and `a`.
fn shared() -> Design {
    design(
        &[
            ("u1", "top", "b"),
            ("u2", "top", "a"),
            ("gone", "top", "c"),
            ("x", "b", "a"),
            ("y", "b", "c"),
            ("z", "a", "c"),
        ],
        "gone",
    )
}

#[test]
fn prefixes_are_the_paths_of_the_occurrence_table() {
    let d = tree();
    let prefix = module_prefixes(&d).unwrap();
    assert_eq!(
        module_prefixes_checked(&d, || Ok::<(), u32>(())).unwrap(),
        prefix
    );
    let walk = occurrences(&d.hier());
    assert_eq!(walk.cuts(), []);
    // top, u1, u1/x, u1/x/z, u2, u2/y, u2/y/w: the dead instance has no occurrence.
    assert_eq!(walk.len(), 7);
    for (o, m) in (0u32..).zip(walk.modules()) {
        let want = match walk.joined(o, "/") {
            p if p.is_empty() => String::new(),
            p => p,
        };
        assert_eq!(prefix[m.index()].as_deref(), Some(want.as_str()), "{o}");
    }
    let counts = occurrence_counts(&d.hier());
    assert!(counts.values().all(|&n| n == 1));
    assert_eq!(counts.len(), 7);
}

#[test]
fn shared_modules_are_reported_alike_by_the_table_and_both_variants() {
    let d = shared();
    let plain = module_prefixes(&d).unwrap_err();
    assert_eq!(
        module_prefixes_checked(&d, || Ok::<(), u32>(())),
        Err(PrefixError::Shared(plain.clone()))
    );
    // The first instance the once-walk leaves out, as the table names it.
    let tree = d.hier();
    let once = occurrences_once(&tree);
    let first = &once.cuts()[0];
    assert_eq!(
        plain,
        SharedModule {
            inst: once.path_of_cut(first).unwrap().as_flat().to_owned(),
            module: "c".to_owned(),
            // The instances of `c` beyond its first; the cut of `a` at `u2` is another module's.
            count: 1,
        }
    );
    assert_eq!(plain.inst, "u1/y");
    // The counts of the definition graph are those of the full table.
    let mut from_table: BTreeMap<_, u64> = BTreeMap::new();
    for &m in occurrences(&tree).modules() {
        *from_table.entry(m).or_default() += 1;
    }
    assert_eq!(occurrence_counts(&tree), from_table);
}

/// The one diagnostic of a module used twice: `DB0225`, with the module, the count of the
/// instances beyond the first, one such instance and advice that names a command.
#[test]
fn a_shared_module_is_the_one_diagnostic_db0225() {
    let d = shared();
    let shared = module_prefixes(&d).unwrap_err();
    let e = sc_db::hier::module_prefixes_or_diagnostic(&d).unwrap_err();
    assert_eq!(e, shared.diagnostic());
    assert_eq!(e.code().as_str(), "DB0225");
    assert_eq!(e.severity(), sc_api::diag::Severity::Error);
    assert_eq!(
        e.message,
        "module `c` is instantiated more than once (1 more, such as `u1/y`); run `design.flatten`, or `synthesize -from uniquify -to uniquify`, first"
    );
    // The power match reads the same helper: a SAIF, a waveform and a replay get this error.
    let p = sc_power::annotation::DesignNets::of(&d).err().unwrap();
    assert_eq!(p, e);
}

/// The advice of `DB0225` names commands that are registered, spelled as the user types them,
/// and the stage it names is one that `synthesize` takes.
#[test]
fn the_advice_of_db0225_names_registered_commands() {
    let build = sc_cmd_base::BuildId::from_parts("0.0.0", Some("0123456789abcdef"), false);
    let reg = sc_app::Registry::standard(&build).unwrap();
    let e = sc_db::hier::module_prefixes_or_diagnostic(&shared()).unwrap_err();
    let spans: Vec<&str> = e.message.split('`').skip(1).step_by(2).collect();
    let words: Vec<&str> = spans
        .iter()
        .filter_map(|s| s.split_whitespace().next())
        .collect();
    assert!(
        words.contains(&"design.flatten") && words.contains(&"synthesize"),
        "{words:?}"
    );
    for cmd in ["design.flatten", "synthesize"] {
        assert!(reg.command(cmd).is_some(), "{cmd} is not registered");
    }
    let advice = spans.iter().find(|s| s.starts_with("synthesize")).unwrap();
    assert_eq!(*advice, "synthesize -from uniquify -to uniquify");
}
