//! The rule for the library cells that the check leaves out, on models: what a Liberty cell is,
//! which instances are left out in a hierarchy, and that an instance that does not fit stays.
#![allow(
    clippy::unwrap_used,
    reason = "test code: a failed unwrap is the failure"
)]

use crate::rules::seq::{B, model};
use sc_equiv_model::aig::Side;
use sc_equiv_model::cells::{CellLib, from_liberty};
use sc_equiv_model::ir::{
    CellTarget, Conn, Dir, Inert, Inst, InstTarget, Model, Module, ModuleId, SigId, net_inst_name,
};
use sc_equiv_model::left_out::LeftOut;
use sc_equiv_model::miter::{MiterSpec, build};
use sc_equiv_model::rules::Rules;
use sc_equiv_model::seq::ClockSpec;

fn library(cells: &str) -> CellLib {
    let src = format!(
        "library (l) {{ type (two) {{ base_type : array; data_type : bit; bit_width : 2; \
         bit_from : 1; bit_to : 0; }} {cells} }}"
    );
    let (lib, _) = sc_liberty::read(src.as_bytes(), "t.lib").unwrap();
    from_liberty(&lib).unwrap()
}

#[test]
fn the_pins_and_the_state_of_a_liberty_cell_give_its_kind() {
    use Inert::{Inputs, Supply};
    let rows = [
        ("", Some(Supply)),
        ("pg_pin (V) { pg_type : primary_power; }", Some(Supply)),
        ("pin (A) { direction : input; }", Some(Inputs)),
        (
            "pin (A) { direction : input; } bus (D) { bus_type : two; direction : input; \
             pin (D[0]) { capacitance : 1; } }",
            Some(Inputs),
        ),
        ("pin (A) { direction : output; }", None),
        ("pin (A) { direction : inout; }", None),
        ("pin (A) { direction : internal; }", None),
        ("pin (A) { capacitance : 1; }", None),
        (
            "pin (A) { direction : input; } pin (B) { capacitance : 1; }",
            None,
        ),
        (
            "pin (A) { direction : input; } pin (Y) { direction : output; }",
            None,
        ),
        ("pin (A) { direction : input; function : \"0\"; }", None),
        ("pin (A) { direction : input; three_state : \"0\"; }", None),
        ("bus (D) { bus_type : two; }", None),
        (
            "bus (D) { bus_type : two; pin (D[0]) { direction : input; } }",
            None,
        ),
        (
            "bus (D) { bus_type : two; direction : input; pin (D[0]) { direction : output; } }",
            None,
        ),
        ("bus (D) { bus_type : two; direction : output; }", None),
        (
            "pin (A) { direction : input; } ff (Q, QN) { clocked_on : \"A\"; next_state : \"A\"; }",
            None,
        ),
        (
            "pin (A) { direction : input; } latch (Q, QN) { enable : \"A\"; data_in : \"A\"; }",
            None,
        ),
        (
            "pin (A) { direction : input; } statetable (\"A\", \"Q\") { table : \"L : - : L\"; }",
            None,
        ),
        (
            "pin (A) { direction : input; } ff_bank (Q, QN, 2) { }",
            None,
        ),
        (
            "pin (A) { direction : input; } latch_bank (Q, QN, 2) { }",
            None,
        ),
        ("pin (A) { direction : input; } memory () { }", None),
        ("latch_bank (Q, QN, 2) { }", None),
    ];
    for (body, want) in rows {
        let lib = library(&format!("cell (C) {{ {body} }}"));
        assert_eq!(lib.inert("C"), want, "{body}");
        // A design that is no netlist has a cell with inputs only on purpose.
        let supply = want.filter(|i| *i == Supply);
        assert_eq!(lib.target("C").inert, supply, "{body}");
        assert_eq!(lib.inert("D"), None);
    }
}

#[test]
fn a_supply_cell_never_replaces_a_liberty_cell() {
    let names = ["C", "TAP"].map(str::to_owned);
    let lib = library("cell (C) { pin (Y) { direction : output; } }").with_supply_cells(names);
    assert_eq!(
        (lib.inert("C"), lib.inert("TAP")),
        (None, Some(Inert::Supply))
    );
    assert_eq!(lib.get("C").unwrap().pins.len(), 1);
    assert_eq!(lib.get("TAP").unwrap().pins, []);
}

fn cell(name: &str, master: &str, inert: Option<Inert>, conns: &[(&str, Dir, SigId)]) -> Inst {
    let mut target = CellTarget::new(master);
    target.inert = inert;
    Inst {
        name: net_inst_name(name).unwrap(),
        target: InstTarget::Cell(target),
        conns: { conns.iter() }
            .map(|(port, dir, sig)| Conn {
                port: (*port).to_owned(),
                dir: *dir,
                sig: *sig,
            })
            .collect(),
    }
}

fn sub(name: &str, id: u32) -> Inst {
    Inst {
        name: net_inst_name(name).unwrap(),
        target: InstTarget::Module(ModuleId(id)),
        conns: vec![],
    }
}

/// A top `y = a` with the instances `insts`, over the net `a`.
fn top(insts: impl Fn(SigId) -> Vec<Inst>, others: Vec<Module>) -> Model {
    let mut b = B::new("top");
    let a = b.input("a", 1);
    b.output("y", a);
    b.0.insts = insts(a);
    let mut modules = vec![b.0];
    modules.extend(others);
    model(modules)
}

/// A module that holds one cell `d` with inputs only, on a net without a driver of its own.
fn holder() -> Module {
    let mut b = B::new("holder");
    let x = b.konst(sc_equiv_model::ir::Bits4::from_u64(1, 0));
    b.0.insts = vec![diode("d", x)];
    b.0
}

fn diode(name: &str, net: SigId) -> Inst {
    cell(name, "DIODE", Some(Inert::Inputs), &[("D", Dir::In, net)])
}

fn rows(gold: &Model, imp: &Model) -> Vec<(Side, Inert, String, u64)> {
    { LeftOut::of(gold, imp).cells().into_iter() }
        .map(|c| (c.side, c.kind, c.cell.to_string(), c.count))
        .collect()
}

/// The codes and messages of the miter, empty when it is built.
fn built(gold: &Model, imp: &Model) -> Vec<String> {
    let spec = MiterSpec {
        clock: ClockSpec::None,
        resets: vec![],
        reset_steps: 1,
        start_pairs: vec![],
        constants: vec![],
        ignored_outputs: vec![],
        clock_pairs: None,
    };
    match build(gold, imp, &spec, &Rules::exact()) {
        Ok(m) => {
            assert_eq!(m.held.cells, LeftOut::of(gold, imp).cells());
            vec![]
        }
        Err(ds) => { ds.iter() }
            .map(|d| format!("{}: {}", d.code().as_str(), d.message))
            .collect(),
    }
}

const ONE: (Side, Inert, &str) = (Side::Impl, Inert::Inputs, "DIODE");

fn count(n: u64) -> Vec<(Side, Inert, String, u64)> {
    vec![(ONE.0, ONE.1, ONE.2.to_owned(), n)]
}

#[test]
fn an_instance_of_a_hierarchy_is_left_out_by_its_path() {
    let plain = top(|_| vec![], vec![]);
    // Two instances of the module that holds the cell: two cells.
    let two = top(|_| vec![sub("u", 1), sub("v", 1)], vec![holder()]);
    assert_eq!(rows(&plain, &two), count(2));
    assert_eq!(built(&plain, &two), Vec::<String>::new());
    // Gold has `u/d`, below a module or in a flat design: that one stays, `v/d` does not.
    let nested = top(|_| vec![sub("u", 1)], vec![holder()]);
    assert_eq!(rows(&nested, &two), count(1));
    let flat = top(|a| vec![diode("u/d", a)], vec![]);
    assert_eq!(rows(&flat, &two), count(1));
    assert_eq!(rows(&nested, &flat), []);
    // An instance of gold is never left out for its inputs.
    let found = built(&nested, &plain);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].starts_with("EQV0325: the cell instance `u/d` is in gold"));
}

#[test]
fn a_module_of_gold_with_the_name_keeps_the_cell() {
    let gold = top(|_| vec![sub("u", 1)], vec![B::new("empty").0]);
    let imp = top(|a| vec![diode("u", a)], vec![]);
    assert_eq!(rows(&gold, &imp), []);
    let found = built(&gold, &imp);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].starts_with("EQV0325: the cell instance `u` is in impl"));
}

#[test]
fn an_instance_that_does_not_fit_its_kind_stays() {
    let plain = top(|_| vec![], vec![]);
    let input = top(
        |a| vec![cell("u", "TAP", Some(Inert::Supply), &[("A", Dir::In, a)])],
        vec![],
    );
    let mut b = B::new("top");
    let a = b.input("a", 1);
    b.output("y", a);
    let z = b.sig(1);
    let inst = cell("u", "D", Some(Inert::Inputs), &[("Z", Dir::Out, z)]);
    b.0.insts.push(inst);
    let output = model(vec![b.0]);
    let unknown = top(|a| vec![cell("u", "D", None, &[("A", Dir::In, a)])], vec![]);
    let open = top(|_| vec![cell("u", "D", None, &[])], vec![]);
    for imp in [&input, &output, &unknown, &open] {
        assert_eq!(rows(&plain, imp), []);
        let found = built(&plain, imp);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].starts_with("EQV0325: the cell instance `u` is in impl"));
    }
}

#[test]
fn a_cell_without_a_signal_is_left_out_of_both_sides() {
    let tap = |n: &str| cell(n, "TAP", Some(Inert::Supply), &[]);
    let gold = top(|_| vec![tap("a"), tap("b")], vec![]);
    let imp = top(|_| vec![tap("b"), tap("c"), tap("d")], vec![]);
    let row = |side, n| (side, Inert::Supply, "TAP".to_owned(), n);
    assert_eq!(rows(&gold, &imp), [row(Side::Gold, 2), row(Side::Impl, 3)]);
    assert_eq!(built(&gold, &imp), Vec::<String>::new());
}

#[test]
fn two_cells_under_one_path_stay() {
    let gold = top(|_| vec![], vec![]);
    let imp = top(|a| vec![diode("u/d", a), sub("u", 1)], vec![holder()]);
    assert_eq!(rows(&gold, &imp), []);
    assert!(built(&gold, &imp).iter().any(|m| m.starts_with("EQV0328")));
}

#[test]
fn a_model_that_the_verifier_refuses_leaves_nothing_out() {
    let plain = top(|_| vec![], vec![]);
    let mut own = B::new("own").0;
    own.insts = vec![sub("again", 1)];
    let imp = top(|a| vec![diode("d", a), sub("u", 1)], vec![own]);
    assert_eq!(rows(&plain, &imp), []);
    assert!(built(&plain, &imp).iter().any(|m| m.starts_with("EQV0306")));
}

/// A design with two cells under the path `u/x`: `flat` in the top and `below` in the module `u`,
/// the module after the cell when `flat_first`. The pins read the net `a` or the constant 0.
fn two_under_one_path(flat: &Pins, below: &Pins, flat_first: bool) -> Model {
    let inst = |name: &str, pins: &Pins, sig: SigId| {
        let conns: Vec<_> = pins.2.iter().map(|p| (*p, Dir::In, sig)).collect();
        cell(name, pins.0, pins.1, &conns)
    };
    let mut held = B::new("held");
    let x = held.konst(sc_equiv_model::ir::Bits4::from_u64(1, 0));
    held.0.insts = vec![inst("x", below, x)];
    let insts = |a| {
        let mut v = vec![inst("u/x", flat, a), sub("u", 1)];
        if !flat_first {
            v.reverse();
        }
        v
    };
    top(insts, vec![held.0])
}

/// A library cell, its kind and the inputs that an instance connects.
type Pins = (&'static str, Option<Inert>, &'static [&'static str]);

#[test]
fn two_kept_cells_under_one_path_are_one_eqv0328() {
    // The first pair hides the wrong cell `B` behind the name of `A`, which connects nothing.
    let pairs: [[Pins; 2]; 4] = [
        [("B", None, &["P", "Q"]), ("A", None, &[])],
        [("A", None, &["P"]), ("A", None, &["Q"])],
        [("A", None, &["P", "Q"]), ("A", None, &["P", "Q"])],
        [("A", None, &[]), ("A", None, &[])],
    ];
    let one = top(
        |a| {
            vec![cell(
                "u/x",
                "A",
                None,
                &[("P", Dir::In, a), ("Q", Dir::In, a)],
            )]
        },
        vec![],
    );
    let plain = top(|_| vec![], vec![]);
    for [first, second] in &pairs {
        for (flat, below) in [(first, second), (second, first)] {
            for flat_first in [true, false] {
                let two = two_under_one_path(flat, below, flat_first);
                let at = format!("{flat:?} {below:?} {flat_first}");
                for other in [&one, &plain] {
                    for (side, found) in
                        [("impl", built(other, &two)), ("gold", built(&two, other))]
                    {
                        let want = format!(
                            "EQV0328: {side}: two cell instances have the name `u/x`, so neither \
                             can be paired by name"
                        );
                        assert_eq!(found, [want], "{at}");
                    }
                }
            }
        }
    }
}

#[test]
fn a_left_out_cell_under_the_path_does_not_hide_the_kept_one() {
    let tap: Pins = ("TAP", Some(Inert::Supply), &[]);
    let right: Pins = ("A", None, &["P"]);
    let wrong: Pins = ("B", None, &["P"]);
    let one = top(
        |a| vec![cell("u/x", "A", None, &[("P", Dir::In, a)])],
        vec![],
    );
    let plain = top(|_| vec![], vec![]);
    for flat_first in [true, false] {
        for tap_is_flat in [true, false] {
            let with = |kept: &Pins| {
                let (flat, below) = if tap_is_flat {
                    (&tap, kept)
                } else {
                    (kept, &tap)
                };
                two_under_one_path(flat, below, flat_first)
            };
            assert_eq!(built(&one, &with(&right)), Vec::<String>::new());
            assert_eq!(built(&with(&right), &one), Vec::<String>::new());
            for (gold, imp) in [(&one, &with(&wrong)), (&with(&wrong), &one)] {
                let found = built(gold, imp);
                assert_eq!(found.len(), 1, "{found:?}");
                assert!(found[0].starts_with("EQV0327: the cell instance `u/x`"));
            }
            let found = built(&plain, &with(&right));
            assert_eq!(found.len(), 1, "{found:?}");
            assert!(found[0].starts_with("EQV0325: the cell instance `u/x` is in impl"));
        }
    }
}
