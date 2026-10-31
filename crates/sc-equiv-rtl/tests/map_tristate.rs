#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::pedantic,
    reason = "tests"
)]

//! The tristate mapping on the recorded worker output (`tests/ast/tristate_*.json`, written by
//! `cargo xtask equiv record` from `tests/rtl/tristate_*.sv`).

use std::path::PathBuf;

use sc_api::diag::Diagnostic;
use sc_equiv_model::aig::{Aig, Init, Trace, eval};
use sc_equiv_model::ir::{Model, Module, Op};
use sc_equiv_model::miter::{MiterSpec, build};
use sc_equiv_model::rules::Rules;
use sc_equiv_model::seq::ClockSpec;
use sc_equiv_model::verify::verify;
use sc_equiv_rtl::codes::{EQV0112, EQV0134, EQV0138};
use sc_equiv_rtl::json::read;
use sc_equiv_rtl::map::expr::ExprCtx;
use sc_equiv_rtl::map::tristate::refuse_assignment_z;

type J = serde_json::Value;

/// What the worker with `isSigned` and `conversionKind` would add to a recorded file.
fn augment(v: &mut J) {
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

fn bytes(name: &str) -> Vec<u8> {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/ast")
        .join(format!("{name}.json"));
    let mut v: J = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
    augment(&mut v);
    serde_json::to_vec(&v).unwrap()
}

fn map(name: &str) -> Result<Model, Vec<Diagnostic>> {
    let (ast, _) = read(&bytes(name)).unwrap();
    sc_equiv_rtl::map::map(&ast, name, None, &Rules::exact())
}

fn ok(name: &str) -> Model {
    let m = map(name).unwrap_or_else(|d| panic!("{name}: {d:?}"));
    verify(&m).unwrap_or_else(|d| panic!("{name}: {d:?}"));
    m
}

fn err(name: &str) -> Vec<Diagnostic> {
    map(name).expect_err(name)
}

fn top(m: &Model) -> &Module {
    &m.modules[m.top.index()]
}

fn none() -> MiterSpec {
    MiterSpec {
        clock: ClockSpec::None,
        resets: vec![],
    }
}

fn bads(a: &Aig) -> Vec<String> {
    a.bads().iter().map(|(n, _)| n.clone()).collect()
}

/// The names of the bads that fire in step 0 with exactly the inputs in `set` at 1.
fn fired(a: &Aig, set: &[&str]) -> Vec<String> {
    let init = a
        .latches()
        .iter()
        .map(|l| matches!(l.init, Init::One))
        .collect();
    let row = a.inputs().map(|(n, _)| set.contains(&n)).collect();
    let ev = eval(
        a,
        &Trace {
            init,
            steps: vec![row],
        },
    );
    a.bads()
        .iter()
        .enumerate()
        .filter(|(i, _)| ev.bad_at(*i, 0))
        .map(|(_, (n, _))| n.clone())
        .collect()
}

/// A context whose nets, ports and variables each have a signal, as the hierarchy mapping
/// declares them.
fn ctx_of(ast: &sc_equiv_rtl::ast::Ast) -> ExprCtx<'_> {
    let mut ctx = ExprCtx::new(ast, empty());
    for (i, n) in ast.nodes().iter().enumerate() {
        if matches!(n.kind.as_str(), "Net" | "Variable") {
            let s = ctx.new_sig(4).unwrap();
            ctx.symbols
                .insert(sc_equiv_rtl::ast::NodeId(u32::try_from(i).unwrap()), s);
        }
    }
    ctx
}

fn empty() -> Module {
    Module {
        name: "t".to_owned(),
        ports: Vec::new(),
        sigs: Vec::new(),
        nodes: Vec::new(),
        regs: Vec::new(),
        latches: Vec::new(),
        clock_gates: Vec::new(),
        insts: Vec::new(),
    }
}

fn tristates(m: &Model) -> usize {
    top(m)
        .nodes
        .iter()
        .filter(|n| matches!(n.op, Op::Tristate { .. }))
        .count()
}

fn resolves(m: &Model) -> Vec<usize> {
    top(m)
        .nodes
        .iter()
        .filter(|n| n.op == Op::Resolve)
        .map(|n| n.args.len())
        .collect()
}

#[test]
fn conditional_z_is_tristate() {
    let m = ok("tristate_basic");
    // The enable is the port `en`, the value the port `a`.
    let t = top(&m)
        .nodes
        .iter()
        .find_map(|n| match n.op {
            Op::Tristate { en, d } => Some((en, d, n.out)),
            _ => None,
        })
        .expect("a tristate driver");
    let port = |name: &str| {
        top(&m)
            .ports
            .iter()
            .find(|p| p.name.pieces[0].prefix == name)
            .unwrap()
            .sig
    };
    assert_eq!(t.0, port("en"));
    assert_eq!(t.1, port("a"));
    // The net is the join of its one piece, which is the driver.
    let join = top(&m).nodes.iter().find(|n| n.out == port("bus")).unwrap();
    assert_eq!(join.op, Op::Concat);
    assert_eq!(join.args, vec![t.2]);
    assert_eq!(tristates(&m), 1);
    assert!(resolves(&m).is_empty());
}

#[test]
fn two_continuous_drivers_resolve() {
    let m = ok("tristate_two");
    assert_eq!(tristates(&m), 2);
    assert_eq!(resolves(&m), vec![2]);
    // Both drivers off: not driven; one on: its value; both on: the model resolves them.
    let mm = build(&m, &m, &none(), &Rules::exact()).unwrap();
    assert!(bads(&mm.model).contains(&"bus[0].en".to_owned()));
    assert!(fired(&mm.model, &["ea", "eb"]).is_empty());
}

#[test]
fn bits_concatenations_and_arms() {
    let m = ok("tristate_bits");
    // y[0], y[3:1], the two parts of c, n (merged enables) and f: six drivers.
    assert_eq!(tristates(&m), 6);
    assert!(resolves(&m).is_empty());
}

#[test]
fn output_logic_copy_has_net_enable() {
    let m = ok("tristate_basic");
    let mm = build(&m, &m, &none(), &Rules::exact()).unwrap();
    let names = bads(&mm.model);
    for p in ["bus", "rd"] {
        for i in 0..4 {
            assert!(
                names.contains(&format!("{p}[{i}].en")),
                "{p}[{i}] {names:?}"
            );
        }
    }
    assert!(fired(&mm.model, &[]).is_empty());
}

#[test]
fn enable_polarity_swapped_differs() {
    let a = ok("tristate_basic");
    let b = ok("tristate_swapped");
    let mm = build(&a, &b, &none(), &Rules::exact()).unwrap();
    for set in [vec!["en"], vec![]] {
        let f = fired(&mm.model, &set);
        assert!(f.contains(&"bus[0].en".to_owned()), "{set:?}: {f:?}");
        assert!(f.contains(&"rd[0].en".to_owned()), "{set:?}: {f:?}");
    }
}

#[test]
fn z_through_port_connection() {
    let m = ok("tristate_port");
    // The driver is in the callee; the copy in the second callee keeps its drive, so the
    // parent's `rd` compares the enable.
    let mm = build(&m, &m, &none(), &Rules::exact()).unwrap();
    let names = bads(&mm.model);
    assert!(names.contains(&"bus[0].en".to_owned()), "{names:?}");
    assert!(names.contains(&"rd[0].en".to_owned()), "{names:?}");
    assert!(fired(&mm.model, &["en"]).is_empty());
}

#[test]
fn procedural_z_to_variable_is_eqv0138() {
    // The statement kinds of a procedural block are read by the procedural mapping, so the
    // assignment is taken from the recorded file as the walk of a block would find it.
    let (ast, _) = read(&bytes("tristate_proc")).unwrap();
    let a = ast
        .nodes()
        .iter()
        .find(|n| n.kind == "Assignment")
        .expect("the assignment of the block");
    let mut ctx = ctx_of(&ast);
    let d = refuse_assignment_z(&mut ctx, a).unwrap_err();
    assert_eq!(*d[0].code(), EQV0138, "{}", d[0].message);
    assert!(
        d[0].message.contains("procedural assignment"),
        "{}",
        d[0].message
    );
}

#[test]
fn procedural_value_without_z_is_accepted() {
    let (ast, _) = read(&bytes("tristate_two")).unwrap();
    let a = ast.nodes().iter().find(|n| n.kind == "Assignment").unwrap();
    // `ea ? a : 'z` carries a z; a plain copy does not.
    let mut ctx = ctx_of(&ast);
    assert!(refuse_assignment_z(&mut ctx, a).is_err());
    let (ast, _) = read(&bytes("hier_ports")).unwrap();
    let mut ctx = ctx_of(&ast);
    for a in ast.nodes().iter().filter(|n| n.kind == "Assignment") {
        refuse_assignment_z(&mut ctx, a).unwrap();
    }
}

#[test]
fn wand_is_eqv0134() {
    let d = err("tristate_wand");
    assert_eq!(*d[0].code(), EQV0134);
    assert!(d[0].message.contains("`wand`"), "{}", d[0].message);
}

#[test]
fn tri0_is_eqv0134() {
    let d = err("tristate_tri0");
    assert_eq!(*d[0].code(), EQV0134);
    assert!(d[0].message.contains("`tri0`"), "{}", d[0].message);
}

#[test]
fn strength_is_eqv0134() {
    let d = err("tristate_strength");
    assert_eq!(*d[0].code(), EQV0134);
    assert!(d[0].message.contains("strength"), "{}", d[0].message);
}

#[test]
fn plain_and_tristate_driver_is_eqv0333_from_the_model() {
    let m = ok("tristate_plain");
    assert_eq!(resolves(&m), vec![2]);
    let e = build(&m, &m, &none(), &Rules::exact()).unwrap_err();
    assert!(e.iter().all(|d| d.code().as_str() == "EQV0333"), "{e:?}");
}

#[test]
fn two_plain_drivers_stay_eqv0112() {
    let d = err("hier_overlap");
    assert_eq!(*d[0].code(), EQV0112);
}

#[test]
fn data_from_an_undriven_net_through_a_port_is_eqv0311() {
    // The corpus case `tristate_var_plain`: `q` copies the undriven wire `b` through an
    // instance, and `q` is the data of a driver. The hierarchy mapping makes an undriven net a
    // never enabled driver, so the model sees a net with a drive as the data of a driver.
    let m = ok("tristate_var_plain");
    let e = build(&m, &m, &none(), &Rules::exact()).unwrap_err();
    assert!(e.iter().all(|d| d.code().as_str() == "EQV0311"), "{e:?}");
}
