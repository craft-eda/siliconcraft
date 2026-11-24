//! The facts of the RTL mapping as candidates of the search (`sc_equiv::facts`): their place
//! on the latches of every instance, and the proof they make possible.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::many_single_char_names,
    reason = "test code"
)]

use std::time::Duration;

use crate::common::{NET_FACTS, ast, sky130_lib};
use sc_equiv::aig::NameTable;
use sc_equiv::aig::aig::{Aig, Lit, Node};
use sc_equiv::facts::expand;
use sc_equiv::model::facts::Facts;
use sc_equiv::model::ir::{Edge, Level, Model};
use sc_equiv::model::miter::{Miter, MiterSpec, build};
use sc_equiv::model::rules::Rules;
use sc_equiv::model::seq::ClockSpec;
use sc_equiv::rtl::map::{MapOptions, map_proposing};
use sc_equiv::search::SearchBudget;
use sc_equiv::search::candidate::Candidate;
use sc_equiv::search::cover::{CoverParams, Simulation};
use sc_equiv::search::induct::{StepCheck, induct_covered};
use sc_equiv::search::prune::Reduced;
use sc_equiv::search::regpair::seeds_with;
use sc_equiv::search::signature::SimScope;

fn gold(case: &str) -> (Model, Facts) {
    let (a, _) = sc_equiv::rtl::json::read(&ast(case)).unwrap();
    let (m, _, f) = map_proposing(&a, case, None, &Rules::exact(), &MapOptions::default())
        .unwrap_or_else(|d| panic!("{d:?}"));
    (m, f)
}

fn miter(g: &Model, i: &Model, clk: &str, rst: (&str, Level)) -> Miter {
    let spec = MiterSpec {
        clock: ClockSpec::One {
            port: clk.to_owned(),
            edge: Edge::Pos,
        },
        resets: vec![(rst.0.to_owned(), rst.1)],
        reset_steps: 1,
        start_pairs: vec![],
        constants: vec![],
        ignored_outputs: vec![],
    };
    build(g, i, &spec, &Rules::exact()).unwrap_or_else(|d| panic!("{d:?}"))
}

/// A literal by the name of its latch, `!` for the complement.
fn name(aig: &Aig, names: &NameTable, l: Lit) -> String {
    let Some(Node::Latch(id)) = aig.node(l.var()) else {
        panic!("not a latch: {l:?}");
    };
    // A register without a declared name (a part of a variable) by its latch name.
    let n = names.get(id).map_or_else(
        || aig.latches()[id.index()].name.clone(),
        |(_, n)| n.to_owned(),
    );
    format!("{}{n}", if l.is_negated() { "!" } else { "" })
}

fn show(red: &Reduced, c: &Candidate) -> String {
    let n = |l: Lit| name(&red.aig, &red.names, l);
    match *c {
        Candidate::Const(l, v) => format!("{} == {}", n(l), u8::from(v)),
        Candidate::Or2(a, b) => format!("{} | {}", n(a), n(b)),
        Candidate::Or3(a, b, x) => format!("{} | {} | {}", n(a), n(b), n(x)),
        other => panic!("unexpected {other:?}"),
    }
}

/// The facts land on the latches of each instance, after the registers of the top and with
/// the inversion of a label; a fact that no latch holds gives nothing.
#[test]
fn facts_land_on_the_latches_of_every_instance() {
    let (g, f) = gold("hier_facts");
    let m = miter(&g, &g, "clk", ("rst", Level::High));
    let red = Reduced::new(&m.model, &m.rails, &m.names, m.first.unwrap());
    let e = expand(&m, &f, &red);
    let got: Vec<String> = e.candidates.iter().map(|c| show(&red, c)).collect();
    // The top first (model order of the modules), then the leaf in `u0` and `u1`.
    let want = [
        // enum dbg_e of p_q.st, one-hot over st[0] (the register `reg5` of its own block)
        // and st[2:1] (`reg1`): the registers of parts of a variable have no declared name.
        "!reg1[0] | !reg5",
        "!reg1[1] | !reg5",
        "!reg1[0] | !reg1[1]",
        "reg1[0] | reg1[1] | reg5",
        // the unique case on p_q.st without HALT.
        "reg1[1] == 0",
        "reg1[0] | reg5",
        // the unique case (1'b1) on e0_q, ~e1_q, e2_q: exactly one.
        "!e0_q | e1_q",
        "!e0_q | !e2_q",
        "e1_q | !e2_q",
        "e0_q | !e1_q | e2_q",
        // the unique0 case on {sel_i[0], e2_q}.
        "e2_q == 1",
        "!u0.s[0] | !u0.s[1]",
        "!u1.s[0] | !u1.s[1]",
    ];
    assert_eq!(got, want);
    assert_eq!(e.too_wide, 0);
    assert_eq!(e.clauses_without_lits, 0);
    let rows: Vec<(String, u64, u64)> = e
        .facts
        .iter()
        .map(|r| (r.source.clone(), r.instances, r.proposed))
        .collect();
    assert_eq!(rows.len(), 5, "{rows:?}");
    assert_eq!(rows[4].1, 2, "the leaf has two instances: {rows:?}");
    assert_eq!(rows[4].2, 2, "{rows:?}");
}

fn budget() -> SearchBudget {
    SearchBudget {
        conflicts: None,
        work: u64::MAX,
        backstop: Duration::from_secs(60),
        rounds: 64,
    }
}

/// `net_facts` against a netlist that reads the output from the high state bit: the paired
/// loop proves the output with the enum fact and not without it, and keeps the fact.
#[test]
fn the_enum_fact_is_what_proves_the_state_output() {
    let (g, f) = gold("net_facts");
    let bytes = std::fs::read(sky130_lib()).unwrap();
    let (lib, _) = sc_liberty::read(&bytes, "hd.lib").unwrap();
    let cells = sc_equiv::model::cells::from_liberty(&lib).unwrap();
    let (nl, _) = sc_verilog::read(NET_FACTS.as_bytes(), "impl.v").unwrap();
    let deps = sc_equiv_net::CellDeps::from_liberty(&lib);
    let imp = sc_equiv_net::map_netlist_with(&nl, "net_facts", &cells, &deps, &Rules::exact())
        .unwrap_or_else(|d| panic!("{d:?}"));
    let m = miter(&g, &imp, "clk_i", ("rst_ni", Level::Low));
    let red = Reduced::new(&m.model, &m.rails, &m.names, m.first.unwrap());
    let e = expand(&m, &f, &red);
    let got: Vec<String> = e.candidates.iter().map(|c| show(&red, c)).collect();
    assert_eq!(got, ["!s_q[0] | !s_q[1]"]);
    let prove = |rtl: &[Candidate]| {
        let s = seeds_with(
            &red.aig,
            &red.names,
            &red.rails,
            (4, 16, 7),
            SimScope::Cones,
            rtl,
        );
        let mut paired = s.candidates;
        paired.truncate(s.paired);
        let cover = CoverParams::new(Simulation {
            rounds: 4,
            steps: 16,
            seed: 7,
        });
        let staged = induct_covered(
            &red.aig,
            &red.rails,
            red.first,
            paired,
            Vec::new(),
            &budget(),
            StepCheck::Each {
                conflicts: 1000,
                lanes: true,
            },
            &cover,
            None,
        );
        (s.rtl, staged.last)
    };
    let (n, with) = prove(&e.candidates);
    assert_eq!(n, 1);
    assert_eq!(with.proves.len(), red.aig.bads().len(), "{with:?}");
    assert!(with.lemmas.contains(&e.candidates[0]), "{:?}", with.lemmas);
    let (n, without) = prove(&[]);
    assert_eq!(n, 0);
    assert!(
        without.proves.len() < red.aig.bads().len(),
        "the control proves everything without the fact: {without:?}"
    );
}
