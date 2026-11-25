#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::pedantic,
    reason = "tests"
)]

//! The facts the mapping reads for the search (`map::facts`) on the recorded
//! `tests/ast/hier_facts.json` and `net_facts*.json`.

use std::path::PathBuf;

use sc_equiv_model::facts::{Fact, Facts};
use sc_equiv_model::ir::{Model, Module};
use sc_equiv_model::rules::Rules;
use sc_equiv_rtl::json::read;
use sc_equiv_rtl::map::{MapOptions, map_proposing};

fn mapped(case: &str) -> (Model, Facts) {
    let p = PathBuf::from(crate::manifest_dir()).join(format!("tests/ast/{case}.json"));
    let (ast, _) = read(&std::fs::read(p).unwrap()).unwrap();
    let (m, _, f) =
        map_proposing(&ast, case, None, &Rules::exact(), &MapOptions::default()).unwrap();
    (m, f)
}

fn module<'a>(m: &'a Model, name: &str) -> (usize, &'a Module) {
    m.modules
        .iter()
        .enumerate()
        .find(|(_, x)| x.name == name)
        .unwrap()
}

/// The fact as text: kind, bits as `reg.bit` (`~` inverted; a register without a name as
/// `r<index>`), cubes.
fn show(m: &Module, f: &Fact) -> String {
    let bits: Vec<String> = f
        .bits
        .iter()
        .map(|b| {
            let r = &m.regs[b.reg as usize];
            let name = if r.name.0.is_empty() {
                format!("r{}", b.reg)
            } else {
                r.name.to_string()
            };
            format!("{}{name}.{}", if b.inverted { "~" } else { "" }, b.bit)
        })
        .collect();
    let cubes: Vec<String> = f.allowed.iter().map(ToString::to_string).collect();
    format!(
        "{} [{}] {{{}}}",
        f.kind.name(),
        bits.join(" "),
        cubes.join(" ")
    )
}

#[test]
fn hier_facts_are_read_and_placed_on_register_bits() {
    let (m, f) = mapped("hier_facts");
    let (li, leaf) = module(&m, "hier_facts_leaf");
    let got: Vec<String> = f.modules[li].iter().map(|x| show(leaf, x)).collect();
    assert_eq!(got, vec!["enum [s[1:0].0 s[1:0].1] {2'b00 2'b01 2'b10}"]);
    assert_eq!(
        f.modules[li][0].source,
        "enum `leaf_e` of `s` bits 0..2 in `hier_facts_leaf` at hier_facts.sv:18:10"
    );
    let (ti, top) = module(&m, "hier_facts");
    // The enum member `st` of `p_q` lies in two registers (bit 0 is stored by a block of its
    // own); the case under `if (go)` gives none; the priority case on the input `sel_i` reaches
    // no register.
    let unnamed = |w: u32| {
        top.regs
            .iter()
            .position(|r| r.name.0.is_empty() && top.sigs[r.q.index()].width == w)
            .unwrap()
    };
    let (lo, hi) = (unnamed(1), unnamed(4));
    let st = format!("r{lo}.0 r{hi}.0 r{hi}.1");
    let got: Vec<String> = f.modules[ti].iter().map(|x| show(top, x)).collect();
    assert_eq!(
        got,
        vec![
            format!("enum [{st}] {{3'b001 3'b010 3'b100}}"),
            format!("case [{st}] {{3'b001 3'b010}}"),
            "onehot [e0_q.0 ~e1_q.0 e2_q.0] {3'b001 3'b010 3'b100}".to_owned(),
            // The labels 01 and 11 of `{sel_i[0], e2_q}`: without the input bit, `e2_q` is 1.
            "case [e2_q.0] {1'b1}".to_owned(),
        ]
    );
    let sources: Vec<&str> = f.modules[ti].iter().map(|x| x.source.as_str()).collect();
    assert_eq!(
        sources,
        vec![
            "enum `dbg_e` of `p_q` bits 0..3 in `hier_facts` at hier_facts.sv:40:15",
            "unique case without default in `hier_facts` at hier_facts.sv:65:5",
            "unique case (1'b1) in `hier_facts` at hier_facts.sv:69:5: 3 labels one-hot",
            "unique0 case without default in `hier_facts` at hier_facts.sv:80:5",
        ]
    );
    assert_eq!(f.unresolved, [0, 0, 1, 0]);
    assert_eq!(f.positions_dropped, 1);
}

#[test]
fn every_element_of_a_packed_array_of_enum_gets_a_fact() {
    let (m, f) = mapped("net_facts_arr");
    let (i, top) = module(&m, "net_facts_arr");
    let got: Vec<String> = f.modules[i].iter().map(|x| show(top, x)).collect();
    assert_eq!(got.len(), 2, "{got:?}");
    for g in &got {
        assert!(g.starts_with("enum [p_q"), "{g}");
        assert!(g.ends_with("{3'b000 3'b001 3'b010 3'b011 3'b100}"), "{g}");
    }
    assert_ne!(got[0], got[1]);
}

#[test]
fn an_enum_port_puts_its_fact_on_the_register_behind_a_hold_selection() {
    let (m, f) = mapped("net_facts_port");
    let (i, top) = module(&m, "net_facts_port");
    let got: Vec<String> = f.modules[i].iter().map(|x| show(top, x)).collect();
    // The data arm that is a register: `f_q` (the other arm, `f_d`, is a gate).
    assert_eq!(
        got,
        vec!["enum-port [f_q[2:0].0 f_q[2:0].1 f_q[2:0].2] {3'b000 3'b001 3'b010 3'b011 3'b100}"]
    );
    assert!(
        f.modules[i][0].source.starts_with(
            "enum `fmt_e` of port `f_i` bits 0..3 of instance `u_leaf` in `net_facts_port`"
        ),
        "{}",
        f.modules[i][0].source
    );
}

#[test]
fn a_cast_still_gives_the_enum_fact_of_the_type() {
    // The fact is a proposal: the cast can store 3, which the search finds.
    let (m, f) = mapped("net_facts_cast");
    let (i, top) = module(&m, "net_facts_cast");
    let got: Vec<String> = f.modules[i].iter().map(|x| show(top, x)).collect();
    assert_eq!(
        got,
        vec!["enum [s_q[1:0].0 s_q[1:0].1] {2'b00 2'b01 2'b10}"]
    );
}

#[test]
fn the_bits_of_a_port_fact_come_from_one_arm_of_a_selection() {
    let (m, f) = mapped("net_facts_mix");
    let (i, top) = module(&m, "net_facts_mix");
    let got: Vec<String> = f.modules[i].iter().map(|x| show(top, x)).collect();
    // Else arm: y_q bits 0 and 1. Then arm: only bit 1 is a register (x_q), bit 0 is a gate
    // and is left out. Never {x_q.1, y_q.0}.
    assert_eq!(got.len(), 2, "{got:?}");
    for g in &got {
        assert!(g.starts_with("enum-port ["), "{g}");
        let mixes = g.contains("x_q") && g.contains("y_q");
        assert!(!mixes, "bits of two arms in one fact: {g}");
    }
    assert!(
        got.iter()
            .any(|g| g.contains("y_q") && g.matches('.').count() >= 2)
    );
    assert!(got.iter().any(|g| g.contains("x_q")));
    // The left out position of the then arm is counted once for the fact.
    assert_eq!(f.positions_dropped, 1);
}

#[test]
fn a_nest_of_packed_arrays_without_enums_costs_a_few_visits() {
    let (_, f) = mapped("net_facts_deep");
    assert_eq!(f.modules.iter().map(Vec::len).sum::<usize>(), 0);
    assert!(f.walk_visits <= 8, "{}", f.walk_visits);
}
