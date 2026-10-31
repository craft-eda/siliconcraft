//! Library clock gates through the Word IR on both sides, with the bounded search: the enable
//! and the test enable of a gate are checked, not assumed.
#![allow(
    clippy::unwrap_used,
    reason = "test code: a failed unwrap is the failure"
)]

use std::time::Duration;

use sc_equiv::model::cells::{CellInfo, CellLib, GatePins};
use sc_equiv::model::ir::{Dir, Edge, Model};
use sc_equiv::model::miter::{MiterSpec, build};
use sc_equiv::model::rules::Rules;
use sc_equiv::model::seq::ClockSpec;
use sc_equiv::search::SearchBudget;
use sc_equiv::search::bmc::{BmcResult, bmc};
use sc_equiv::word::{read_text, to_model_with};

fn lib() -> CellLib {
    let pin = |n: &str, d: Dir| (n.to_owned(), d);
    CellLib::from_cells(vec![CellInfo {
        name: "ICG".to_owned(),
        pins: vec![
            pin("CLK", Dir::In),
            pin("EN", Dir::In),
            pin("TE", Dir::In),
            pin("GCLK", Dir::Out),
        ],
        clock_gate: Some(GatePins {
            clock: "CLK".to_owned(),
            enable: "EN".to_owned(),
            test: Some("TE".to_owned()),
            out: "GCLK".to_owned(),
        }),
    }])
}

/// A top with the gate `g0` and a register `q` that it clocks. `te` is the signal on the `TE`
/// pin: an input (`"%2"`) or a constant (`"%6"`).
fn side(te: &str, en: &str) -> Model {
    let text = format!(
        "sc.word 1\nlibrary \"ICG\" {{\n  %0 = input \"CLK\" : i1\n  %1 = input \"EN\" : i1\n  \
         %2 = input \"TE\" : i1\n  %3 = output \"GCLK\" %0 : i1\n}}\n\
         module \"top\" {{\n  %0 = input \"clk\" : i1\n  %1 = input \"en\" : i1\n  \
         %2 = input \"te\" : i1\n  %3 = input \"d\" : i1\n  %6 = const 0x0 : i1\n  \
         %7 = not %1 : i1\n  %4 = inst \"ICG\" \"g0\" (%0, {en}, {te}) : i1\n  \
         %5 = reg \"q\" %4, %3 : i1\n  output \"q\" %5\n}}\n"
    );
    let ir = read_text(&text, "t.wir").unwrap().0;
    to_model_with(&ir, "top", &lib())
        .unwrap_or_else(|d| panic!("{d:?}"))
        .model()
        .clone()
}

/// The bads of the miter that a trace of at most four steps reaches.
fn reached(g: &Model, i: &Model) -> Vec<String> {
    let spec = MiterSpec {
        clock: ClockSpec::One {
            port: "clk".to_owned(),
            edge: Edge::Pos,
        },
        resets: vec![],
    };
    let m = build(g, i, &spec, &Rules::exact()).unwrap_or_else(|d| panic!("{d:?}"));
    let budget = SearchBudget {
        conflicts: None,
        time: Duration::from_secs(30),
        rounds: 4,
    };
    let mut out = Vec::new();
    for (t, (name, _)) in m.model.bads().iter().enumerate() {
        if let BmcResult::Trace(_) = bmc(&m.model, u32::try_from(t).unwrap(), 4, &budget) {
            out.push(name.clone());
        }
    }
    out
}

#[test]
fn same_gate_is_equivalent() {
    let g = side("%2", "%1");
    assert_eq!(reached(&g, &g), Vec::<String>::new());
}

#[test]
fn te_ignored_differs() {
    // Impl ties the test enable to 0: the register could still agree (the enable is the same),
    // but the pin differs from gold's, so the gate input bad fires on the test pin.
    let g = side("%2", "%1");
    let i = side("%6", "%1");
    let r = reached(&g, &i);
    assert!(r.iter().any(|n| n.starts_with("inst:g0.TE")), "{r:?}");
    assert!(!r.iter().any(|n| n.starts_with("inst:g0.EN")), "{r:?}");
}

#[test]
fn enable_changed_differs() {
    let g = side("%2", "%1");
    let i = side("%2", "%7");
    let r = reached(&g, &i);
    assert!(r.iter().any(|n| n.starts_with("inst:g0.EN")), "{r:?}");
    assert!(r.contains(&"q".to_owned()), "{r:?}");
}
