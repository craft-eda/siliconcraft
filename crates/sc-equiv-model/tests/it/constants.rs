//! Held inputs of the miter (`MiterSpec::constants`, `MiterSpec::ignored_outputs`): hand-built
//! models of a flop and of the same flop with a scan multiplexer. No search runs here (see
//! `sc-equiv/tests/it/scan_signoff.rs`); the tests read the graph of the miter.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::err_expect,
    clippy::many_single_char_names,
    clippy::assert_is_empty,
    clippy::too_many_lines,
    reason = "test code: a failed unwrap is the failure, and the builders use short names"
)]
use crate::miter::{bads_at, input_index};
use crate::rules::seq::{B, model};

use sc_api::diag::Diagnostic;
use sc_equiv_model::ir::{Level, Model, Op, SelectForm};
use sc_equiv_model::miter::{Held, HeldInput, HeldOn, Miter, MiterSpec, build};
use sc_equiv_model::rules::Rules;
use sc_equiv_model::seq::ClockSpec;

fn clk() -> ClockSpec {
    ClockSpec::One {
        port: "clk".to_owned(),
        edge: sc_equiv_model::ir::Edge::Pos,
    }
}

fn spec(constants: &[(&str, bool)], ignored: &[&str]) -> MiterSpec {
    MiterSpec {
        clock: clk(),
        resets: vec![],
        reset_steps: 1,
        start_pairs: vec![],
        constants: constants
            .iter()
            .map(|(n, v)| ((*n).to_owned(), *v))
            .collect(),
        ignored_outputs: ignored.iter().map(|n| (*n).to_owned()).collect(),
        clock_pairs: None,
    }
}

fn run(g: &Model, i: &Model, s: &MiterSpec) -> Result<Miter, Vec<(String, String)>> {
    build(g, i, s, &Rules::exact()).map_err(|d: Vec<Diagnostic>| {
        d.into_iter()
            .map(|d| (d.code().as_str().to_owned(), d.message))
            .collect()
    })
}

fn refused(g: &Model, i: &Model, s: &MiterSpec) -> Vec<(String, String)> {
    run(g, i, s).err().expect("the miter must be refused")
}

/// The flop `q <= d`.
fn flop() -> Model {
    let mut b = B::new("top");
    let c = b.input("clk", 1);
    let d = b.input("d", 1);
    let (_, q) = b.reg(c, d, 1);
    b.output("q", q);
    model(vec![b.0])
}

/// The flop with a scan multiplexer: `q <= se ? si : d`, and the extra output `so` reads `q`.
fn scan_flop() -> Model {
    let mut b = B::new("top");
    let c = b.input("clk", 1);
    let d = b.input("d", 1);
    let se = b.input("se", 1);
    let si = b.input("si", 1);
    let next = b.node(
        Op::Mux {
            form: SelectForm::Cond,
        },
        &[se, si, d],
        1,
    );
    let (_, q) = b.reg(c, next, 1);
    b.output("q", q);
    b.output("so", q);
    model(vec![b.0])
}

fn input_names(m: &Miter) -> Vec<String> {
    m.model.inputs().map(|(n, _)| n.to_owned()).collect()
}

#[test]
fn a_scan_flop_builds_with_the_scan_enable_held_0() {
    let m = run(&flop(), &scan_flop(), &spec(&[("se", false)], &["so"])).unwrap();
    assert_eq!(
        m.held,
        Held {
            constants: vec![HeldInput {
                port: "se".to_owned(),
                value: false,
                on: HeldOn::ImplOnly,
            }],
            ignored_outputs: vec!["so".to_owned()],
            free_impl_inputs: vec!["si".to_owned()],
            cells: vec![],
        }
    );
    // The held port is no input of the graph; the free scan in is one, and no bad reads it.
    let names = input_names(&m);
    assert!(!names.iter().any(|n| n == "se"), "{names:?}");
    assert!(names.iter().any(|n| n == "si"), "{names:?}");
    // Only the output `q` is compared.
    assert_eq!(m.outputs.len(), 1);
    assert_eq!(m.outputs[0].port, "q");
    // The scan data never reaches a bad: the bads are 0 on a run that toggles it.
    let steps: Vec<Vec<(&str, bool)>> = (0..6)
        .map(|k| vec![("d", k % 2 == 0), ("si", k % 3 == 0)])
        .collect();
    let rows: Vec<&[(&str, bool)]> = steps.iter().map(Vec::as_slice).collect();
    assert!(
        bads_at(&m.model, &rows)
            .iter()
            .all(|row| row.iter().all(|b| !b))
    );
}

#[test]
fn an_impl_only_input_without_a_constant_is_an_error() {
    // `se` is held, `si` is not, and with `se` free the scan data reaches the output: the free
    // `se` and `si` are both read. The message names the port.
    let d = refused(&flop(), &scan_flop(), &spec(&[], &["so"]));
    let codes: Vec<&str> = d.iter().map(|x| x.0.as_str()).collect();
    assert_eq!(codes, vec!["EQV0360", "EQV0360"], "{d:?}");
    assert!(
        d.iter().any(|x| x
            .1
            .contains("input port `se` is only in the implementation")),
        "{d:?}"
    );
    assert!(
        d.iter().any(|x| x
            .1
            .contains("input port `si` is only in the implementation")),
        "{d:?}"
    );
    // Holding the scan data instead of the enable leaves `se` free and read.
    let d = refused(&flop(), &scan_flop(), &spec(&[("si", false)], &["so"]));
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(d[0].0, "EQV0360");
    assert_eq!(
        d[0].1,
        "the input port `se` is only in the implementation and a compared output depends on \
         it; hold it in `equiv.constants`"
    );
}

#[test]
fn without_a_request_an_impl_only_input_is_still_eqv0323() {
    // No constants and no ignored outputs: the rule of the pairing is unchanged.
    let d = refused(&flop(), &scan_flop(), &spec(&[], &[]));
    assert!(d.iter().all(|x| x.0 == "EQV0323"), "{d:?}");
    assert!(
        d.iter()
            .any(|x| x.1.contains("input port `se` is in impl only")),
        "{d:?}"
    );
    assert!(
        d.iter()
            .any(|x| x.1.contains("output port `so` is in impl only")),
        "{d:?}"
    );
}

#[test]
fn an_impl_only_output_that_is_not_ignored_is_eqv0323() {
    let d = refused(&flop(), &scan_flop(), &spec(&[("se", false)], &[]));
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(d[0].0, "EQV0323");
    assert!(d[0].1.contains("output port `so` is in impl only"), "{d:?}");
}

/// `y = a & t` against `y = a` (impl reads no `t`, but has the port).
fn t_pair() -> (Model, Model) {
    let mut g = B::new("top");
    let a = g.input("a", 1);
    let t = g.input("t", 1);
    let y = g.node(Op::And, &[a, t], 1);
    g.output("y", y);
    let mut i = B::new("top");
    let a = i.input("a", 1);
    let _t = i.input("t", 1);
    i.output("y", a);
    (model(vec![g.0]), model(vec![i.0]))
}

fn fires(m: &Miter, step: &[(&str, bool)]) -> bool {
    bads_at(&m.model, &[step]).iter().flatten().any(|b| *b)
}

#[test]
fn a_constant_on_a_shared_port_holds_on_both_sides() {
    let (g, i) = t_pair();
    let none = MiterSpec {
        clock: ClockSpec::None,
        ..spec(&[], &[])
    };
    // Free `t`: gold is `a & t`, impl is `a`, they differ at a = 1, t = 0.
    let free = run(&g, &i, &none).unwrap();
    assert!(input_index(&free.model, "t") < free.model.num_inputs());
    assert!(fires(&free, &[("a", true), ("t", false)]));
    // `t` held at 1 on both sides: gold reads 1 too, so the pair is equal at every input.
    let one = MiterSpec {
        constants: vec![("t".to_owned(), true)],
        ..none.clone()
    };
    let m = run(&g, &i, &one).unwrap();
    assert_eq!(
        m.held.constants,
        vec![HeldInput {
            port: "t".to_owned(),
            value: true,
            on: HeldOn::Both,
        }]
    );
    assert!(!input_names(&m).iter().any(|n| n == "t"));
    for a in [false, true] {
        assert!(!fires(&m, &[("a", a)]), "a = {a}");
    }
    // `t` held at 0 on both sides: gold is 0, impl is `a`, so the difference is there.
    let zero = MiterSpec {
        constants: vec![("t".to_owned(), false)],
        ..none
    };
    let m = run(&g, &i, &zero).unwrap();
    assert!(fires(&m, &[("a", true)]));
    assert!(!fires(&m, &[("a", false)]));
}

#[test]
fn a_constant_on_a_gold_only_input_holds_gold() {
    let (g, _) = t_pair();
    let mut i = B::new("top");
    let a = i.input("a", 1);
    i.output("y", a);
    let i = model(vec![i.0]);
    let s = MiterSpec {
        clock: ClockSpec::None,
        constants: vec![("t".to_owned(), true)],
        ..spec(&[], &[])
    };
    let m = run(&g, &i, &s).unwrap();
    assert_eq!(m.held.constants[0].on, HeldOn::GoldOnly);
    assert!(!fires(&m, &[("a", true)]));
    // Without the constant the port of gold only is the old error.
    let d = refused(
        &g,
        &i,
        &MiterSpec {
            constants: vec![],
            ..s
        },
    );
    assert!(d[0].1.contains("input port `t` is in gold only"), "{d:?}");
}

#[test]
fn bad_constants_have_their_own_codes() {
    let g = flop();
    let one = |c: &[(&str, bool)]| refused(&g, &g, &spec(c, &[]));
    let d = one(&[("nope", true)]);
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(d[0].0, "EQV0357");
    assert!(
        d[0].1.contains("`nope` is an input of neither top"),
        "{d:?}"
    );
    // An output name is no input.
    assert_eq!(one(&[("q", false)])[0].0, "EQV0357");
    let d = one(&[("clk", false)]);
    assert_eq!(d[0].0, "EQV0356");
    assert!(d[0].1.contains("`clk` is the clock or a reset"), "{d:?}");
    let d = one(&[("d", false), ("d", true)]);
    assert_eq!(d[0].0, "EQV0355");
    assert!(
        d[0].1.contains("`d` is named twice in `equiv.constants`"),
        "{d:?}"
    );
    // A reset port.
    let mut s = spec(&[("d", false)], &[]);
    s.resets = vec![("d".to_owned(), Level::Low)];
    let d = refused(&g, &g, &s);
    assert!(d.iter().any(|x| x.0 == "EQV0356"), "{d:?}");
    // A wider port.
    let wide = |w: u32| {
        let mut b = B::new("top");
        let c = b.input("clk", 1);
        let d = b.input("d", w);
        let (_, q) = b.reg(c, d, w);
        b.output("q", q);
        model(vec![b.0])
    };
    let d = refused(&wide(2), &wide(2), &spec(&[("d", false)], &[]));
    assert_eq!(d[0].0, "EQV0358");
    assert!(d[0].1.contains("`d` has 2 bits in gold"), "{d:?}");
}

#[test]
fn an_ignored_output_must_be_an_output_of_impl_only() {
    let g = flop();
    // `q` is an output of both: naming it would hide a difference.
    let d = refused(&g, &g, &spec(&[], &["q"]));
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(d[0].0, "EQV0359");
    assert!(
        d[0].1
            .contains("`q` is not an output of impl only: gold has it too")
    );
    let d = refused(&g, &g, &spec(&[], &["zz"]));
    assert_eq!(d[0].0, "EQV0359");
    assert!(d[0].1.contains("impl has no such output"), "{d:?}");
    let d = refused(
        &flop(),
        &scan_flop(),
        &spec(&[("se", false)], &["so", "so"]),
    );
    let e = d.iter().find(|x| x.0 == "EQV0355").unwrap();
    assert_eq!(
        e.1, "the port `so` is named twice in `equiv.ignore_outputs`",
        "{d:?}"
    );
}

#[test]
fn held_inputs_and_notes_are_in_name_order() {
    let m = run(
        &flop(),
        &scan_flop(),
        &spec(&[("si", true), ("se", false)], &["so"]),
    )
    .unwrap();
    let ports: Vec<&str> = m.held.constants.iter().map(|c| c.port.as_str()).collect();
    assert_eq!(ports, vec!["se", "si"]);
    assert!(m.held.free_impl_inputs.is_empty());
}
