#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::pedantic,
    reason = "tests"
)]

//! The designs that carried a two-state obligation before the don't care rule (`Model::x_obligations`)
//! now map with none: a conversion to a two-state type passes the x on, so the miter has no
//! obligation bad.

use std::path::PathBuf;

use sc_equiv_model::ir::{Model, Op};
use sc_equiv_model::miter::{BadKind, MiterSpec, build};
use sc_equiv_model::rules::Rules;
use sc_equiv_model::seq::ClockSpec;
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

/// The miter of `gold` with the clock `clk` and the reset `rst_n` it has, if any.
fn miter_for(gold: &Model) -> sc_equiv_model::miter::Miter {
    let top = &gold.modules[gold.top.index()];
    let has = |n: &str| top.ports.iter().any(|p| p.name.pieces[0].prefix == n);
    let clock = if has("clk") {
        ClockSpec::One {
            port: "clk".to_owned(),
            edge: sc_equiv_model::ir::Edge::Pos,
        }
    } else {
        ClockSpec::None
    };
    let resets = if has("rst_n") {
        vec![("rst_n".to_owned(), sc_equiv_model::ir::Level::Low)]
    } else {
        vec![]
    };
    miter_with(gold, clock, resets)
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
/// Designs that carried an x obligation before the don't care rule: the mapping now makes none
/// and no `TwoState` node (a conversion is the identity on both rails).
const FORMER_OBLIGATIONS: &[&str] = &[
    "hier_xr_div",
    "hier_xr_en",
    "hier_xr_ok",
    "hier_unconn",
    "hier_gap",
    "hier_gap_mid",
    "hier_defmix",
    "hier_defmix_x",
    "hier_undef",
    "comb_two_idx",
    "comb_two_if",
    "comb_def_x",
    "conv_x",
    "conv_sel_x",
];

#[test]
fn no_entry_point_makes_an_obligation_and_the_miter_has_no_obligation_bad() {
    for name in FORMER_OBLIGATIONS {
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
            assert!(m.x_obligations.is_empty(), "{name}: {:?}", m.x_obligations);
            assert!(m.refuse_open(1).is_ok(), "{name}");
            assert!(
                m.modules
                    .iter()
                    .all(|md| md.nodes.iter().all(|n| n.op != Op::TwoState)),
                "{name}: a conversion made a TwoState node"
            );
            let mi = miter_for(m);
            assert!(mi.obligations.is_empty(), "{name}");
            assert_eq!(mi.model.bads().len(), mi.outputs.len(), "{name}");
            assert!(
                mi.outputs.iter().all(|o| o.kind != BadKind::XObligation),
                "{name}"
            );
        }
        assert_eq!(models[0], models[1], "{name}");
        assert_eq!(models[0], models[2], "{name}");
        assert_eq!(models[0], models[3], "{name}");
    }
}
