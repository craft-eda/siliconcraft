//! Tests for the `knobs!` macro.
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;

use craft_api::command::{Stability, valid_id};
use craft_api::knob::{KnobClass, KnobType, KnobValue, KnobValues, Knobs, Provenance};

craft_api::knobs! {
    /// Demo knobs.
    pub struct DemoKnobs in "demo" {
        /// Target density.
        density: f64 = 0.7, range(0.0, 1.0), literature("Lu et al., TODAES 2015"), stable, semantic;
        /// Worker threads.
        threads: i64 = 0, range(0, 64), proposed, experimental, non_semantic;
        /// Mode.
        mode: String = "fast", one_of("fast", "exact"), measured("ispd2005"), stable, semantic;
        /// Faster, not deterministic.
        racy: bool = false, any, proposed, experimental, opt_out;
    }
}

craft_api::knobs! {
    /// Odd knobs.
    pub struct OddKnobs in "odd" {
        /// A bool with a range, which is unsupported.
        flag: bool = false, range(0, 1), proposed, experimental, semantic;
        /// Any float.
        wide: f64 = 0.0, any, proposed, experimental, semantic;
        /// Per-code levels.
        levels: BTreeMap<String, String> = BTreeMap::new(), one_of("deny", "warn"), proposed, experimental, semantic;
        /// Float with integer range.
        ratio: f64 = 0.5, range(0, 1), proposed, experimental, semantic;
        /// Any int.
        count: i64 = -3, any, proposed, stable, non_semantic;
    }
}

fn def(name: &str) -> craft_api::knob::KnobDef {
    DemoKnobs::defs()
        .into_iter()
        .find(|d| d.name == name)
        .unwrap()
}

#[test]
fn defs_in_order() {
    let names: Vec<String> = DemoKnobs::defs().into_iter().map(|d| d.name).collect();
    assert_eq!(
        names,
        ["demo.density", "demo.threads", "demo.mode", "demo.racy"]
    );
    assert!(names.iter().all(|n| valid_id(n)));
}

#[test]
fn density_def() {
    let d = def("demo.density");
    assert_eq!(d.ty, KnobType::Float { min: 0.0, max: 1.0 });
    assert_eq!(d.default, KnobValue::Float(0.7));
    assert_eq!(d.class, KnobClass::Semantic);
    assert_eq!(d.doc, "Target density.");
    assert_eq!(
        d.provenance,
        Provenance::Literature("Lu et al., TODAES 2015".into())
    );
    assert_eq!(d.stability, Stability::Stable);
}

#[test]
fn threads_def() {
    let d = def("demo.threads");
    assert_eq!(d.ty, KnobType::Int { min: 0, max: 64 });
    assert_eq!(d.default, KnobValue::Int(0));
    assert_eq!(d.class, KnobClass::NonSemantic);
    assert_eq!(d.provenance, Provenance::Proposed);
    assert_eq!(d.stability, Stability::Experimental);
}

#[test]
fn mode_is_choice() {
    let d = def("demo.mode");
    assert_eq!(
        d.ty,
        KnobType::Choice {
            values: vec!["fast".into(), "exact".into()]
        }
    );
    assert_eq!(d.default, KnobValue::Str("fast".into()));
    assert_eq!(d.provenance, Provenance::Measured("ispd2005".into()));
}

#[test]
fn racy_is_opt_out() {
    let d = def("demo.racy");
    assert_eq!(d.class, KnobClass::OptOut);
    assert_eq!(d.ty, KnobType::Bool);
    assert_eq!(d.default, KnobValue::Bool(false));
}

#[test]
fn map_knob_is_map() {
    let d = OddKnobs::defs()
        .into_iter()
        .find(|d| d.name == "odd.levels")
        .unwrap();
    assert_eq!(
        d.ty,
        KnobType::Map {
            values: vec!["deny".into(), "warn".into()]
        }
    );
    assert!(d.check(&d.default).is_ok());
    let k = OddKnobs::default();
    assert!(k.levels.is_empty());
}

#[test]
fn default_struct() {
    let k = DemoKnobs::default();
    assert!((k.density - 0.7).abs() < f64::EPSILON);
    assert_eq!(k.threads, 0);
    assert_eq!(k.mode, "fast");
    assert!(!k.racy);
}

#[test]
fn from_values_reads() {
    let mut v = KnobValues::new();
    for d in DemoKnobs::defs() {
        v.insert(d.name, d.default);
    }
    v.insert("demo.density".into(), KnobValue::Float(0.5));
    let k = DemoKnobs::from_values(&v).unwrap();
    assert!((k.density - 0.5).abs() < f64::EPSILON);
    assert_eq!(k.mode, "fast");
}

#[test]
fn from_values_missing() {
    let e = DemoKnobs::from_values(&KnobValues::new()).unwrap_err();
    assert_eq!(e.code(), craft_api::diag::API0003);
}

#[test]
fn from_values_wrong_type() {
    let mut v = KnobValues::new();
    for d in DemoKnobs::defs() {
        v.insert(d.name, d.default);
    }
    v.insert("demo.threads".into(), KnobValue::Str("x".into()));
    let e = DemoKnobs::from_values(&v).unwrap_err();
    assert_eq!(e.code(), craft_api::diag::API0003);
    assert!(e.message.contains("demo.threads"));
}

#[test]
fn defaults_pass_check() {
    for d in DemoKnobs::defs().into_iter().chain(OddKnobs::defs()) {
        if d.name == "odd.flag" {
            continue;
        }
        assert!(d.check(&d.default).is_ok(), "{}", d.name);
    }
}

#[test]
fn unsupported_pair_default_fails_check() {
    let d = OddKnobs::defs()
        .into_iter()
        .find(|d| d.name == "odd.flag")
        .unwrap();
    assert_eq!(d.ty, KnobType::Choice { values: vec![] });
    let e = d.check(&d.default).unwrap_err();
    assert_eq!(e.code(), craft_api::diag::API0004);
    assert!(e.message.contains("odd.flag"));
    assert!(e.message.contains("does not fit"));
}

#[test]
fn float_knob_accepts_exact_int_range() {
    let d = OddKnobs::defs()
        .into_iter()
        .find(|d| d.name == "odd.ratio")
        .unwrap();
    assert_eq!(d.ty, KnobType::Float { min: 0.0, max: 1.0 });
    assert!(d.check(&d.default).is_ok());
}

#[test]
fn any_float_is_finite() {
    let d = OddKnobs::defs()
        .into_iter()
        .find(|d| d.name == "odd.wide")
        .unwrap();
    assert_eq!(
        d.ty,
        KnobType::Float {
            min: f64::MIN,
            max: f64::MAX
        }
    );
    let json = serde_json::to_string(&d).unwrap();
    assert!(!json.contains("null"), "{json}");
}

#[test]
fn any_int_spans_i64() {
    let d = OddKnobs::defs()
        .into_iter()
        .find(|d| d.name == "odd.count")
        .unwrap();
    assert_eq!(
        d.ty,
        KnobType::Int {
            min: i64::MIN,
            max: i64::MAX
        }
    );
    assert_eq!(d.default, KnobValue::Int(-3));
}

craft_api::knobs! {
    /// List knobs.
    pub struct ListKnobs in "lst" {
        /// Patterns.
        patterns: Vec<String> = Vec::<String>::new(), any, proposed, experimental, semantic;
        /// A list with a choice constraint, which is unsupported.
        bad: Vec<String> = Vec::<String>::new(), one_of("a"), proposed, experimental, semantic;
    }
}

#[test]
fn list_knob_is_a_list_of_strings() {
    let defs = ListKnobs::defs();
    assert_eq!(defs[0].ty, KnobType::List);
    assert_eq!(defs[0].default, KnobValue::List(Vec::new()));
    assert!(defs[0].check(&defs[0].default).is_ok());
    // A constraint a list cannot have gives a type whose default fails, so the registry
    // refuses it.
    assert!(defs[1].check(&defs[1].default).is_err());
    let mut v = KnobValues::new();
    v.insert(
        "lst.patterns".into(),
        KnobValue::List(vec!["x*".into(), "y".into()]),
    );
    v.insert("lst.bad".into(), KnobValue::List(Vec::new()));
    let k = ListKnobs::from_values(&v).unwrap();
    assert_eq!(k.patterns, ["x*", "y"]);
    v.insert("lst.patterns".into(), KnobValue::Str("x".into()));
    assert_eq!(
        ListKnobs::from_values(&v).unwrap_err().code(),
        craft_api::diag::API0003
    );
}

craft_api::knobs! {
    /// Optional knobs.
    pub struct OptionalKnobs in "opt" {
        /// A gain that has no value until it is given.
        gain: Option<f64> = None::<f64>, range(1.0, 4.0), proposed, experimental, semantic;
        /// A plain float.
        plain: f64 = 2.0, range(1.0, 4.0), proposed, experimental, semantic;
    }
}

fn optional_values(gain: KnobValue) -> KnobValues {
    let mut v = KnobValues::new();
    for d in OptionalKnobs::defs() {
        v.insert(d.name, d.default);
    }
    v.insert("opt.gain".into(), gain);
    v
}

#[test]
fn an_optional_knob_is_unset_by_default_and_a_float_when_given() {
    let d = OptionalKnobs::defs();
    assert_eq!(d[0].default, KnobValue::Unset);
    assert_eq!(d[0].ty, KnobType::Float { min: 1.0, max: 4.0 });
    assert!(d[0].check(&d[0].default).is_ok());
    assert_eq!(OptionalKnobs::default().gain, None);
    let k = OptionalKnobs::from_values(&optional_values(KnobValue::Unset)).unwrap();
    assert_eq!(k.gain, None);
    let checked = d[0].check(&KnobValue::Float(2.5)).unwrap();
    let k = OptionalKnobs::from_values(&optional_values(checked)).unwrap();
    assert_eq!(k.gain, Some(2.5));
    assert_eq!(
        d[0].check(&KnobValue::Float(9.0)).unwrap_err().code(),
        craft_api::diag::API0004
    );
}

#[test]
fn only_an_optional_knob_accepts_no_value() {
    let d = OptionalKnobs::defs();
    assert_eq!(
        d[1].check(&KnobValue::Unset).unwrap_err().code(),
        craft_api::diag::API0004
    );
    // A required float read from no value is a wrong type, never a made-up number.
    let mut v = optional_values(KnobValue::Unset);
    v.insert("opt.plain".into(), KnobValue::Unset);
    assert_eq!(
        OptionalKnobs::from_values(&v).unwrap_err().code(),
        craft_api::diag::API0003
    );
}
