#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::pedantic,
    reason = "tests"
)]

//! The two-state obligations the mapping carries in the model (`Model::x_obligations`) on the
//! recorded worker output, and their lowering to bads of the miter.

use std::path::PathBuf;

use sc_equiv_model::aig::{Trace, eval};
use sc_equiv_model::ir::{Model, Op};
use sc_equiv_model::miter::{BadKind, MiterSpec, build};
use sc_equiv_model::rules::Rules;
use sc_equiv_model::seq::ClockSpec;
use sc_equiv_rtl::codes::{EQV0114, EQV0151};
use sc_equiv_rtl::json::read;
use sc_equiv_rtl::map::{MapOptions, map, map_noted, map_proposing, map_with};

fn ast(name: &str) -> sc_equiv_rtl::ast::Ast {
    let p = PathBuf::from(crate::manifest_dir())
        .join("tests/ast")
        .join(format!("{name}.json"));
    let mut v: serde_json::Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
    augment(&mut v);
    read(&serde_json::to_vec(&v).unwrap()).unwrap().0
}

/// What the worker would add to the recorded files (as the other mapping tests do).
fn augment(v: &mut serde_json::Value) {
    use serde_json::Value as J;
    match v {
        J::Object(o) => {
            match o.get("kind").and_then(J::as_str) {
                Some("PredefinedIntegerType") => {
                    let signed = o.get("name") != Some(&J::from("time"));
                    o.insert("isSigned".into(), J::Bool(signed));
                }
                Some("PackedStructType" | "PackedUnionType") => {
                    o.insert("isSigned".into(), J::Bool(false));
                }
                Some("Conversion") => {
                    o.insert("conversionKind".into(), J::from("Propagated"));
                }
                _ => {}
            }
            o.values_mut().for_each(augment);
        }
        J::Array(a) => a.iter_mut().for_each(augment),
        _ => {}
    }
}

fn mapped(name: &str) -> Model {
    map(&ast(name), name, None, &Rules::exact()).unwrap_or_else(|d| panic!("{name}: {d:?}"))
}

/// The miter of `gold` against the same model without obligations (an implementation's are
/// dropped by rule).
fn miter(gold: &Model) -> sc_equiv_model::miter::Miter {
    miter_with(gold, ClockSpec::None, vec![])
}

fn miter_with(
    gold: &Model,
    clock: ClockSpec,
    resets: Vec<(String, sc_equiv_model::ir::Level)>,
) -> sc_equiv_model::miter::Miter {
    let mut imp = gold.clone();
    imp.x_obligations.clear();
    let spec = MiterSpec {
        reset_steps: u32::from(!resets.is_empty()),
        clock,
        resets,
        start_pairs: vec![],
    };
    build(gold, &imp, &spec, &Rules::exact()).unwrap_or_else(|d| panic!("{d:?}"))
}

/// The bads of `aig` in step 0 with every input 0.
fn bads_step0(aig: &sc_equiv_model::aig::Aig) -> Vec<bool> {
    let t = Trace {
        init: vec![],
        steps: vec![vec![false; aig.num_inputs()]],
    };
    t.check_shape(aig).unwrap();
    let ev = eval(aig, &t);
    (0..aig.bads().len()).map(|i| ev.bad_at(i, 0)).collect()
}

#[test]
fn every_entry_point_carries_the_obligation_and_a_tool_without_a_search_refuses_it() {
    let name = "hier_xr_div";
    let a = ast(name);
    let rules = Rules::exact();
    let opts = MapOptions::default();
    let models = [
        map(&a, name, None, &rules).unwrap(),
        map_with(&a, name, None, &rules, &opts).unwrap(),
        map_noted(&a, name, None, &rules, &opts).unwrap().0,
        map_proposing(&a, name, None, &rules, &opts).unwrap().0,
    ];
    for m in &models {
        assert_eq!(m.x_obligations.len(), 1, "{:?}", m.x_obligations);
        assert_eq!(*m.x_obligations[0].refusal.code(), EQV0114);
        // The miter lowers it: one bad after the output bads, and no cover target for it.
        let mi = miter(m);
        assert_eq!(mi.obligations.len(), 1);
        assert_eq!(mi.model.bads().len(), mi.outputs.len() + 1);
        assert_eq!(mi.cover.bads().len(), mi.outputs.len());
        assert_eq!(mi.obligations[0].bad, mi.outputs.len());
        assert!(
            mi.obligations[0].label.starts_with("x:"),
            "{:?}",
            mi.obligations
        );
    }
    assert_eq!(models[0], models[1]);
    assert_eq!(models[0], models[2]);
    assert_eq!(models[0], models[3]);
    // `refuse_open` raises the old code with the source, the path and the place.
    let d = models[0].refuse_open(1).unwrap_err();
    assert_eq!(d.len(), 1);
    assert_eq!(*d[0].code(), EQV0114);
    assert!(
        d[0].message
            .contains("(the x source is a division or remainder whose divisor")
            && d[0].message.ends_with("hier_xr_div.sv:12:22"),
        "{}",
        d[0].message
    );
}

#[test]
fn a_design_the_reach_clears_has_no_obligation_and_no_bad() {
    let m = mapped("hier_xr_ok");
    assert!(m.x_obligations.is_empty());
    assert!(m.refuse_open(1).is_ok());
    let clock = ClockSpec::One {
        port: "clk".to_owned(),
        edge: sc_equiv_model::ir::Edge::Pos,
    };
    let mi = miter_with(
        &m,
        clock,
        vec![("rst_n".to_owned(), sc_equiv_model::ir::Level::Low)],
    );
    assert!(mi.obligations.is_empty());
    assert_eq!(mi.model.bads().len(), mi.outputs.len());
    assert!(mi.outputs.iter().all(|o| o.kind == BadKind::Output));
}

#[test]
fn an_undriven_net_into_a_conversion_goes_to_the_search_not_to_a_refusal() {
    // An undriven input of an instance is a modelled source: x on both rails of the model.
    for name in ["hier_unconn", "hier_gap_mid"] {
        let m = mapped(name);
        assert!(!m.x_obligations.is_empty(), "{name}");
        assert_eq!(*m.x_obligations[0].refusal.code(), EQV0114, "{name}");
    }
}

#[test]
fn the_store_obligation_is_the_operand_not_the_conversion() {
    let m = mapped("comb_two_idx");
    // One placement for each of the four elements `y[i]` can name.
    assert_eq!(m.x_obligations.len(), 4, "{:?}", m.x_obligations);
    let top = &m.modules[m.top.index()];
    for o in &m.x_obligations {
        assert_eq!(*o.refusal.code(), EQV0151);
        assert!(o.at.ends_with("comb_two_idx.sv:6:5"), "{}", o.at);
        let producer = top.nodes.iter().find(|n| n.out == o.sig);
        assert!(
            producer.is_none_or(|n| n.op != Op::TwoState),
            "the obligation is the output of a conversion: its x rail is 0 and the bad is \
             constant"
        );
        assert!(
            top.nodes
                .iter()
                .any(|n| n.op == Op::TwoState && n.args == vec![o.sig]),
            "the operand of the obligation is converted"
        );
    }
    // The index `2'bx0` is x in step 0: the compares with `2'b00` and `2'b10` are x, the ones
    // with `2'b01` and `2'b11` are 0 (bit 0 differs). The write the model makes (no element)
    // is exact only if this never happens, so exactly those two bads are 1.
    let mi = miter(&m);
    assert_eq!(mi.obligations.len(), 4);
    let bads = bads_step0(&mi.model);
    let on = mi.obligations.iter().filter(|ob| bads[ob.bad]).count();
    assert_eq!(on, 2, "{:?}", mi.model.bads());
    // The refusal of a tool without a search is the old one.
    let d = m.refuse_open(1).unwrap_err();
    assert_eq!(*d[0].code(), EQV0151);
    assert!(
        d[0].message.ends_with("comb_two_idx.sv:6:5"),
        "{}",
        d[0].message
    );
}
