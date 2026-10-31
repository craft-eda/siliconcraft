#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::pedantic,
    reason = "tests"
)]

//! Initial values, ignored blocks and system tasks on the recorded worker output
//! (`tests/ast/init_*.json`, written by `cargo xtask equiv record` from `tests/rtl/init_*.sv`).

use std::path::PathBuf;

use sc_api::diag::Diagnostic;
use sc_equiv_model::ir::{Bit4, Bits4, Model, Module, Op, SigId};
use sc_equiv_model::rules::Rules;
use sc_equiv_model::verify::verify;
use sc_equiv_rtl::codes::{EQV0101, EQV0128, EQV0129, EQV0130, EQV0136, EQV0137};
use sc_equiv_rtl::json::read;
use sc_equiv_rtl::map::{MapOptions, map_noted};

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

fn map(name: &str) -> Result<(Model, Vec<Diagnostic>), Vec<Diagnostic>> {
    let (ast, _) = read(&bytes(name)).unwrap();
    map_noted(&ast, name, None, &Rules::exact(), &MapOptions::default())
}

fn ok(name: &str) -> (Model, Vec<Diagnostic>) {
    let (m, notes) = map(name).unwrap_or_else(|d| panic!("{name}: {d:?}"));
    verify(&m).unwrap_or_else(|d| panic!("{name}: {d:?}"));
    (m, notes)
}

fn top(m: &Model) -> &Module {
    &m.modules[m.top.index()]
}

fn port(m: &Module, name: &str) -> SigId {
    m.ports
        .iter()
        .find(|p| p.name.pieces[0].prefix == name)
        .unwrap_or_else(|| panic!("no port {name}"))
        .sig
}

/// The value of a signal made of constants, concatenations, slices and undriven nets; bit 0
/// first. A bit that comes from an input is `None`.
fn value(m: &Module, s: SigId) -> Vec<Option<Bit4>> {
    let Some(n) = m.nodes.iter().find(|n| n.out == s) else {
        return vec![None; m.sigs[s.index()].width as usize];
    };
    match &n.op {
        Op::Const(b) => b.bits().iter().map(|b| Some(*b)).collect(),
        Op::Undriven => vec![Some(Bit4::X); m.sigs[s.index()].width as usize],
        Op::Concat => n.args.iter().rev().flat_map(|a| value(m, *a)).collect(),
        Op::Slice { lo, width } => {
            value(m, n.args[0])[*lo as usize..(*lo + *width) as usize].to_vec()
        }
        op => panic!("not a constant: {op:?}"),
    }
}

fn known(bits: Vec<Bit4>) -> Vec<Option<Bit4>> {
    bits.into_iter().map(Some).collect()
}

fn num(w: u32, v: u64) -> Vec<Option<Bit4>> {
    known(Bits4::from_u64(w, v).bits().to_vec())
}

fn codes(notes: &[Diagnostic]) -> Vec<String> {
    notes.iter().map(|d| d.code().as_str().to_owned()).collect()
}

#[test]
fn register_initialiser_ignored_starts_x() {
    let (m, _) = ok("init_reg");
    let t = top(&m);
    assert_eq!(t.regs.len(), 2);
    let four = t
        .regs
        .iter()
        .find(|r| r.name.to_string().starts_with('a'))
        .unwrap();
    assert_eq!(four.init, None, "a four-state register starts at x");
    let two = t
        .regs
        .iter()
        .find(|r| r.name.to_string().starts_with('b'))
        .unwrap();
    assert_eq!(
        two.init,
        Some(Bits4::from_u64(4, 0)),
        "a two-state register starts at 0"
    );
}

#[test]
fn initialiser_taken_for_register_differs() {
    // The wrong rule would start the registers at their initialisers 5 and 6: this case gives
    // the right ones, so a mapping that takes the initialiser differs from the expected one.
    let (m, _) = ok("init_reg");
    let t = top(&m);
    let taken = [Bits4::from_u64(4, 5), Bits4::from_u64(4, 6)];
    assert!(
        t.regs
            .iter()
            .all(|r| r.init.as_ref().is_none_or(|i| !taken.contains(i)))
    );
}

#[test]
fn undriven_variable_reads_initialiser() {
    let (m, _) = ok("init_undriven");
    let t = top(&m);
    assert_eq!(value(t, port(t, "a")), num(4, 5));
    assert_eq!(value(t, port(t, "d")), num(4, 9));
}

#[test]
fn undriven_two_state_reads_0_table_6_7() {
    let (m, _) = ok("init_undriven");
    let t = top(&m);
    assert_eq!(value(t, port(t, "c")), num(4, 0));
}

#[test]
fn undriven_four_state_reads_x_table_6_7() {
    let (m, _) = ok("init_undriven");
    let t = top(&m);
    assert_eq!(value(t, port(t, "b")), known(vec![Bit4::X; 4]));
}

#[test]
fn struct_member_default_value_7_2_2() {
    // `s.f` is driven; `s.g` reads its initialiser 7, `s.h` has none and is x.
    let (m, _) = ok("init_struct");
    let t = top(&m);
    assert_eq!(value(t, port(t, "z")), num(4, 7));
    assert_eq!(value(t, port(t, "w")), known(vec![Bit4::X; 4]));
}

#[test]
fn undriven_net_reads_x() {
    let (m, _) = ok("init_net");
    let t = top(&m);
    let z = port(t, "z");
    assert_eq!(value(t, z), known(vec![Bit4::X]));
}

#[test]
fn static_variable_initialiser_is_eqv0137() {
    let d = map("init_static").expect_err("refused");
    assert_eq!(*d[0].code(), EQV0137, "{}", d[0].message);
    assert!(d[0].message.contains("`t`"), "{}", d[0].message);
}

#[test]
fn initial_block_ignored_with_eqv0128() {
    let (m, notes) = ok("init_blocks");
    assert_eq!(codes(&notes), ["EQV0128", "EQV0128"]);
    assert_eq!(*notes[0].code(), EQV0128);
    // The body is not mapped: the module holds only the port wiring.
    assert!(top(&m).regs.is_empty());
}

#[test]
fn assertion_ignored_with_eqv0129() {
    let (_, notes) = ok("init_assert");
    assert_eq!(codes(&notes), ["EQV0129", "EQV0129"]);
    assert_eq!(*notes[0].code(), EQV0129);
}

#[test]
fn delay_ignored_with_eqv0130() {
    let (_, notes) = ok("init_delay");
    assert_eq!(codes(&notes), ["EQV0130"]);
    assert_eq!(*notes[0].code(), EQV0130);
}

#[test]
fn display_ignored_with_eqv0136() {
    let (m, notes) = ok("init_display");
    assert_eq!(codes(&notes), ["EQV0136", "EQV0136"]);
    assert_eq!(*notes[0].code(), EQV0136);
    assert_eq!(top(&m).regs.len(), 1);
}

#[test]
fn system_function_with_a_used_value_is_refused() {
    let d = map("init_sysfunc").expect_err("refused");
    assert_eq!(*d[0].code(), EQV0101);
}

#[test]
fn automatic_variable_initialiser_is_not_eqv0137() {
    // The function itself is not mapped yet, so the case is refused, but not as a static
    // initialiser.
    let d = map("init_auto").expect_err("refused");
    assert_ne!(*d[0].code(), EQV0137, "{}", d[0].message);
}
