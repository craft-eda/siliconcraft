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
use sc_equiv_rtl::codes::{
    EQV0101, EQV0111, EQV0128, EQV0129, EQV0130, EQV0136, EQV0137, EQV0170, EQV0171, EQV0172,
    EQV0173, EQV0174, EQV0190, EQV0191,
};
use sc_equiv_rtl::json::read;
use sc_equiv_rtl::map::expr::ExprCtx;
use sc_equiv_rtl::map::init;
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
    let p = PathBuf::from(crate::manifest_dir())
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
    assert_eq!(
        four.init, None,
        "a four-state register has no initial value: it starts free"
    );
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
fn labeled_assertion_ignored_with_eqv0129() {
    let (_, notes) = ok("init_assert_label");
    assert_eq!(codes(&notes), ["EQV0129"]);
    assert!(notes[0].message.contains("line 5"), "{}", notes[0].message);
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
    // The function itself is not mapped yet; the static check alone passes the automatic one.
    let (ast, _) = read(&bytes("init_auto")).unwrap();
    let sub = ast.nodes().iter().find(|n| n.kind == "Subroutine").unwrap();
    init::refuse_static_initialiser(&ast, sub)
        .expect("an automatic variable is no static initialiser");
    let (ast, _) = read(&bytes("init_static")).unwrap();
    let sub = ast.nodes().iter().find(|n| n.kind == "Subroutine").unwrap();
    let d = init::refuse_static_initialiser(&ast, sub).unwrap_err();
    assert_eq!(*d[0].code(), EQV0137);
}

#[test]
fn a_system_task_that_is_not_ignored_is_eqv0170() {
    let d = map("init_cast").expect_err("refused");
    assert_eq!(*d[0].code(), EQV0170, "{}", d[0].message);
    assert!(d[0].message.contains("$cast"), "{}", d[0].message);
    // One position: the one the mapping appends, not a second one in the text.
    assert!(
        d[0].message.matches(".sv:").count() == 1 && !d[0].message.contains("line "),
        "{}",
        d[0].message
    );
}

#[test]
fn an_ignored_task_with_an_increment_argument_is_eqv0171() {
    let d = map("init_display_effect").expect_err("refused");
    assert_eq!(*d[0].code(), EQV0171, "{}", d[0].message);
}

#[test]
fn an_ignored_task_with_a_user_call_argument_is_eqv0171() {
    // The user function is not mapped yet, so the check runs on the call alone.
    let (ast, _) = read(&bytes("init_display_call")).unwrap();
    let call = ast
        .nodes()
        .iter()
        .find(|n| {
            n.kind == "Call"
                && n.name.is_empty()
                && n.get("subroutine")
                    .is_some_and(|v| matches!(v, sc_equiv_rtl::ast::Value::Str(_)))
        })
        .unwrap();
    let (m, _) = ok("init_display");
    let mut ctx = ExprCtx::new(&ast, top(&m).clone());
    let d = init::note_system_task(&mut ctx, call).unwrap_err();
    assert_eq!(*d[0].code(), EQV0171, "{}", d[0].message);
}

#[test]
fn display_still_maps_the_other_statements() {
    let (m, notes) = ok("init_display");
    assert_eq!(codes(&notes), ["EQV0136", "EQV0136"]);
    let t = top(&m);
    assert_eq!(t.regs.len(), 1);
    // The combinational `y = d` is mapped: `y` is the input `d` itself.
    assert_eq!(value(t, port(t, "y")), vec![None; 4]);
}

#[test]
fn a_mixed_state_unpacked_struct_is_eqv0172() {
    let d = map("init_struct_mixed").expect_err("refused");
    assert_eq!(*d[0].code(), EQV0172, "{}", d[0].message);
}

#[test]
fn an_unpacked_struct_port_is_a_port_for_each_member() {
    let (m, _) = ok("init_struct_port");
    let mut names: Vec<String> = top(&m).ports.iter().map(|p| p.name.to_string()).collect();
    names.sort();
    assert_eq!(names, ["a.f[3:0]", "a.g[3:0]", "y[3:0]"]);
}

#[test]
fn an_unpacked_struct_register_is_eqv0111() {
    let d = map("init_struct_reg").expect_err("refused");
    assert_eq!(*d[0].code(), EQV0111, "{}", d[0].message);
}

#[test]
fn an_assertion_action_with_an_assignment_is_eqv0173() {
    let d = map("init_assert_action").expect_err("refused");
    assert_eq!(*d[0].code(), EQV0173, "{}", d[0].message);
}

#[test]
fn an_assertion_action_with_ignored_tasks_is_noted() {
    let (_, notes) = ok("init_assert_action_ok");
    assert_eq!(codes(&notes), ["EQV0129"]);
}

#[test]
fn a_statement_delay_is_ignored_with_eqv0130() {
    let (m, notes) = ok("init_delay_stmt");
    assert_eq!(codes(&notes), ["EQV0130"]);
    assert_eq!(top(&m).regs.len(), 1);
}

#[test]
fn an_intra_assignment_delay_is_ignored_with_eqv0130() {
    let (m, notes) = ok("init_delay_intra");
    assert_eq!(codes(&notes), ["EQV0130"]);
    assert_eq!(top(&m).regs.len(), 1);
}

#[test]
fn a_net_declaration_delay_is_ignored_with_eqv0130() {
    let (_, notes) = ok("init_delay_net");
    assert_eq!(codes(&notes), ["EQV0130"]);
}

#[test]
fn an_intra_assignment_event_control_is_eqv0174() {
    let d = map("init_event_intra").expect_err("refused");
    assert_eq!(*d[0].code(), EQV0174, "{}", d[0].message);
}

#[test]
fn an_ignored_task_with_an_assignment_argument_is_eqv0171() {
    let d = map("init_display_assign").expect_err("refused");
    assert_eq!(*d[0].code(), EQV0171, "{}", d[0].message);
}

#[test]
fn an_unread_variable_with_a_non_constant_initial_value_is_dropped_with_a_note() {
    let (m, notes) = ok("init_nonconst_unread");
    let n: Vec<_> = notes.iter().filter(|d| *d.code() == EQV0190).collect();
    assert_eq!(n.len(), 1, "{notes:?}");
    assert!(n[0].message.contains("unused"), "{n:?}");
    // The output is ~a: no output depends on the dropped variable.
    let y = port(top(&m), "y");
    assert_eq!(top(&m).sigs[y.index()].width, 4);
}

#[test]
fn a_read_variable_with_a_non_constant_initial_value_is_eqv0191() {
    let d = map("init_nonconst_read").expect_err("refused");
    assert_eq!(*d[0].code(), EQV0191, "{d:?}");
    assert!(d[0].message.contains("`v`"), "{d:?}");
}

/// The JSON pointer of the variable `name`.
fn variable_path(v: &J, name: &str, at: String) -> Option<String> {
    match v {
        J::Object(o) => {
            if o.get("kind") == Some(&J::from("Variable")) && o.get("name") == Some(&J::from(name))
            {
                return Some(at);
            }
            o.iter()
                .find_map(|(k, x)| variable_path(x, name, format!("{at}/{k}")))
        }
        J::Array(a) => a
            .iter()
            .enumerate()
            .find_map(|(i, x)| variable_path(x, name, format!("{at}/{i}"))),
        _ => None,
    }
}

/// Moves the initialiser of the variable `from` to the variable `to`.
fn move_initialiser(v: &mut J, from: &str, to: &str) {
    let (f, t) = (
        variable_path(v, from, String::new()).unwrap(),
        variable_path(v, to, String::new()).unwrap(),
    );
    let init = v
        .pointer_mut(&f)
        .unwrap()
        .as_object_mut()
        .unwrap()
        .remove("initializer")
        .unwrap();
    v.pointer_mut(&t)
        .unwrap()
        .as_object_mut()
        .unwrap()
        .insert("initializer".into(), init);
}

#[test]
fn a_variable_read_only_by_an_output_port_is_eqv0191() {
    let mut v: J = serde_json::from_slice(&bytes("init_nonconst_rd_port")).unwrap();
    move_initialiser(&mut v, "unused", "y");
    let (ast, _) = read(&serde_json::to_vec(&v).unwrap()).unwrap();
    let d = map_noted(
        &ast,
        "init_nonconst_rd_port",
        None,
        &Rules::exact(),
        &MapOptions::default(),
    )
    .expect_err("the output reads the initial value");
    assert_eq!(*d[0].code(), EQV0191, "{d:?}");
    assert!(d[0].message.contains("`y`"), "{d:?}");
}

#[test]
fn a_variable_read_by_a_register_or_instance_input_is_eqv0191() {
    for case in [
        "init_nonconst_rd_reg",
        "init_nonconst_rd_en",
        "init_nonconst_rd_inst",
    ] {
        let d = map(case).expect_err(case);
        assert_eq!(*d[0].code(), EQV0191, "{case}: {d:?}");
    }
}

#[test]
fn a_driven_register_ignores_a_non_constant_initial_value() {
    let (_, notes) = ok("init_nonconst_driven");
    assert!(
        notes
            .iter()
            .all(|d| *d.code() != EQV0190 && *d.code() != EQV0191),
        "{notes:?}"
    );
}

#[test]
fn a_partly_driven_variable_is_decided_as_an_undriven_one() {
    let d = map("init_nonconst_partial").expect_err("refused");
    assert_eq!(*d[0].code(), EQV0191, "{d:?}");
}

/// The read notes of a recorded file, as `(code, kind)` pairs.
fn read_notes(name: &str) -> Vec<(String, String)> {
    let (_, notes) = read(&bytes(name)).unwrap();
    notes
        .iter()
        .map(|d| {
            let kind = d.message.split('`').nth(1).unwrap_or_default().to_owned();
            (d.code().as_str().to_owned(), kind)
        })
        .collect()
}

#[test]
fn assertion_expressions_are_dropped_with_their_assertion() {
    let notes = read_notes("init_assert_prop");
    assert!(
        !notes.iter().any(|(c, _)| c == "EQV0108"),
        "a refused kind is noted: {notes:?}"
    );
    for kind in [
        "AssertionExprKind::Simple",
        "AssertionExprKind::Binary",
        "AssertionExprKind::Clocking",
        "AssertionExprKind::DisableIff",
    ] {
        assert!(
            notes.contains(&("EQV0109".to_owned(), kind.to_owned())),
            "{kind} is not read and dropped: {notes:?}"
        );
    }
}

#[test]
fn attributes_and_type_operands_are_dropped_and_the_design_maps() {
    let notes = read_notes("read_attr_datatype");
    assert!(
        !notes.iter().any(|(c, _)| c == "EQV0108"),
        "a refused kind is noted: {notes:?}"
    );
    for kind in ["SymbolKind::Attribute", "ExpressionKind::DataType"] {
        assert!(
            notes.contains(&("EQV0109".to_owned(), kind.to_owned())),
            "{kind} is not read and dropped: {notes:?}"
        );
    }
    let (m, _) = ok("read_attr_datatype");
    let t = top(&m);
    assert_eq!(t.sigs[port(t, "y").index()].width, 4);
}

#[test]
fn package_and_void_type_are_not_refused() {
    for name in ["subprog_pkg", "subprog_task"] {
        let notes = read_notes(name);
        assert!(
            !notes.iter().any(|(c, _)| c == "EQV0108"),
            "{name}: a refused kind is noted: {notes:?}"
        );
    }
    let notes = read_notes("subprog_pkg");
    assert!(notes.contains(&("EQV0109".to_owned(), "SymbolKind::Package".to_owned())));
    let notes = read_notes("subprog_task");
    assert!(notes.contains(&("EQV0109".to_owned(), "SymbolKind::VoidType".to_owned())));
}
