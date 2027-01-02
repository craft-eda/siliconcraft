//! Tests of the copy of modules into another Word IR: the copy equals its source in every field
//! that a value stores, two values become one, and a name that is taken is an error.

#![allow(
    clippy::many_single_char_names,
    reason = "test code: the names are those of the text form, a module `m`, a value `a`"
)]

use std::collections::BTreeMap;

use craft_core::id::DpRegionId;
use craft_db::{Db, Design};
use craft_irtext::harness::runner;
use proptest::collection::vec;
use proptest::option;
use proptest::prelude::*;

use crate::attach::{MEMBER_DRIVE, MEMBER_PIN};
use crate::ids::NONE;
use crate::ir::PORT_VECTOR;
use crate::text::roundtrip_tests::{Plan, all_ops, plan};
use crate::units::{COLUMNS, column_name};
use crate::{
    ImportError, Member, MemberOf, NameClash, OpId, OpKind, OpSpec, PartModule, Probes, Stand,
    StrId, Take, Ty, ValueId, VerifyOptions, WModuleId, WordIr, link, parse, print, verify,
};

fn read(text: &str) -> (WordIr, Db) {
    let mut db = Db::new();
    let mut t = db.begin();
    let (ir, _) = parse(text, "t.wir", &mut t).unwrap_or_else(|d| panic!("{d:#?}\n{text}"));
    let _ = t.commit("parse");
    (ir, db)
}

fn all(ir: &WordIr) -> BTreeMap<WModuleId, Take> {
    ir.modules().into_iter().map(|m| (m, Take::Copy)).collect()
}

/// Imports every module of `from` into `to`, with the region tags of `from`.
fn join(to: &mut WordIr, from: &WordIr) -> BTreeMap<WModuleId, WModuleId> {
    to.import(from, &all(from), |r| r).unwrap()
}

/// The copy of every module of `from` in a new value.
fn copy(from: &WordIr) -> WordIr {
    let mut to = WordIr::new();
    join(&mut to, from);
    to
}

fn text(ir: &WordIr) -> String {
    print(ir, &Design::new())
}

/// The modules of a text without regions, without its header.
fn body(text: &str) -> &str {
    assert!(!text.contains("dp_region"));
    text.strip_prefix("sc.word 1\n").unwrap()
}

fn op_named(ir: &WordIr, kind: OpKind, k: usize) -> OpId {
    let mut of = (0..ir.op_count())
        .map(OpId::new)
        .filter(|o| ir.op_kind(*o) == kind);
    of.nth(k).unwrap()
}

/// A value whose rows are killed, whose strings and constants no other value has, and which has
/// ports, wires and instances: every ID of a copy beside it is shifted.
fn shifted() -> WordIr {
    let (mut ir, _) = read(
        "sc.word 1\nmodule \"~pad\" {\n  %0 = input \"~i\" : i3\n  output \"~o\" %0\n  \
         inout \"~io\" : i2\n  attach \"~io\" port \"~io\" 0..2\n}\n\
         module \"~up\" {\n  %0 = input \"~j\" : i3\n  %1 = inst \"~pad\" \"~u\" (%0) : i3\n  \
         %2 = const 0x5 : i3\n  %3 = xor %1, %2 : i3\n  output \"~p\" %3\n  \
         inout \"~a\" : i2\n  attach \"~a\" port \"~a\" 0..2, pin \"~u\" \"~io\" 0..2\n}\n",
    );
    let m = ir.modules()[1];
    for _ in 0..3 {
        let op = ir.add_op(m, OpSpec::Undef { width: 9 }, None, None);
        ir.kill_op(op.unwrap()).unwrap();
    }
    ir
}

// ----- the copy equals the source -----

#[test]
fn a_copy_of_every_example_prints_the_same() {
    for s in crate::fuzz::seeds() {
        let (ir, db) = read(s);
        let to = copy(&ir);
        assert!(ir.content_eq(&to), "{s}");
        assert_eq!(&print(&to, &db.snapshot().design), s);
        // The golden copy of a value is a source like the value itself.
        assert!(copy(&ir.golden()).content_eq(&ir), "{s}");
    }
}

/// Beside other modules the copy prints the same lines, and a copy back from there is the
/// source again.
#[test]
fn a_copy_beside_other_modules_prints_the_same_lines() {
    let pad = shifted();
    let mut n = 0;
    for s in crate::fuzz::seeds() {
        let (ir, _) = read(s);
        let mut to = pad.clone();
        let map = join(&mut to, &ir);
        if !s.contains("dp_region") {
            assert_eq!(text(&to), format!("{}{}", text(&pad), body(s)));
            n += 1;
        }
        let back: BTreeMap<_, _> = map.values().map(|m| (*m, Take::Copy)).collect();
        let mut again = WordIr::new();
        again.import(&to, &back, |r| r).unwrap();
        assert!(again.content_eq(&ir), "{s}");
    }
    assert!(n >= 20, "{n} examples without a region");
}

#[test]
fn every_op_kind_at_every_boundary_width_is_copied() {
    runner(96, 0x0628_0007)
        .run(&plan(), |p| {
            let mut ir = WordIr::new();
            all_ops(&mut ir, &p);
            prop_assert!(copy(&ir).content_eq(&ir));
            let mut to = shifted();
            let map = join(&mut to, &ir);
            let back = map.values().map(|m| (*m, Take::Copy)).collect();
            let mut again = WordIr::new();
            again.import(&to, &back, |r| r).unwrap();
            prop_assert!(again.content_eq(&ir));
            Ok(())
        })
        .unwrap();
}

/// A value with every op kind, a cell with a load and a driver pin, wires and a module that
/// nothing calls.
fn full() -> WordIr {
    let mut ir = WordIr::new();
    all_ops(
        &mut ir,
        &Plan {
            width: 33,
            name: "n".into(),
            words: vec![0xdead_beef, 1],
            start: 3,
            len: 4,
        },
    );
    let input = |ir: &mut WordIr, m, name: &str, width| {
        let op = ir.add_op(m, OpSpec::Input { name, width }, None, None);
        ValueId::new(ir.op_results(op.unwrap()).start)
    };
    let cell = ir.add_library_module("pad").unwrap();
    let a = input(&mut ir, cell, "a", 2);
    let o = OpSpec::LibraryOutput {
        name: "y",
        width: 2,
        deps: &[a],
    };
    ir.add_op(cell, o, None, None).unwrap();
    ir.add_inout(cell, "io", 2).unwrap();
    let m = ir.add_module("wires").unwrap();
    let one = input(&mut ir, m, "one", 1);
    let out = OpSpec::Output {
        name: "one_o",
        value: one,
    };
    ir.add_op(m, out, None, None).unwrap();
    for name in ["p", "q", "r"] {
        ir.add_inout(m, name, if name == "r" { 1 } else { 2 })
            .unwrap();
    }
    let u = ir.add_op(m, OpSpec::Undef { width: 2 }, None, None);
    let u = ValueId::new(ir.op_results(u.unwrap()).start);
    let inst = OpSpec::Inst {
        callee: cell,
        name: "u_pad",
        args: &[u],
    };
    let inst = ir.add_op(m, inst, None, None).unwrap();
    let on = |of| Member { of, lo: 0, hi: 2 };
    let (p, q) = (MemberOf::Port { port: 0 }, MemberOf::Port { port: 1 });
    let io = on(MemberOf::Pin { inst, pin: 0 });
    let load = on(MemberOf::Load { inst, pin: 0 });
    let drive = on(MemberOf::Drive { inst, result: 0 });
    ir.add_attach(m, "p", &[on(p), io, load]).unwrap();
    ir.add_attach(m, "q", &[on(q), drive]).unwrap();
    ir.add_module("alone").unwrap();
    ir
}

/// The edit of a stored field, and the columns that it is about.
type Edit = (&'static str, fn(&mut WordIr));

/// One edit per thing that a row says, each in the raw columns. The name before the colon is
/// the column.
#[allow(clippy::too_many_lines, reason = "one edit per field")]
fn edits() -> Vec<Edit> {
    fn attr(ir: &mut WordIr, kind: OpKind, k: usize, word: usize, f: impl Fn(u32) -> u32) {
        let op = op_named(ir, kind, k).raw();
        let mut a = *ir.ops_attr.get(op);
        a[word] = f(a[word]);
        ir.ops_attr.set(op, a);
    }
    fn name(ir: &mut WordIr, kind: OpKind, word: usize) {
        let s = ir.intern("another");
        attr(ir, kind, 0, word, |_| s);
    }
    fn other(ir: &mut WordIr) -> u32 {
        ir.intern("another")
    }
    vec![
        ("args_value: an operand", |ir| {
            let at = ir.ops_args.get(op_named(ir, OpKind::Sub, 0).raw())[0];
            let b = *ir.args_value.get(at + 1);
            ir.args_value.set(at, b);
        }),
        ("consts_words: a constant", |ir| {
            let [at, _] = ir.op_attr(op_named(ir, OpKind::Const, 0));
            let w = *ir.consts_words.get(at);
            ir.consts_words.set(at, w ^ 1);
        }),
        ("consts_words: a term", |ir| {
            let [at, _] = ir.op_attr(op_named(ir, OpKind::Macc, 0));
            let w = *ir.consts_words.get(at);
            ir.consts_words.set(at, w ^ 1);
        }),
        ("modules_library: the flag", |ir| {
            let m = ir.modules_library.len() - 1;
            ir.modules_library.set(m, true);
        }),
        ("modules_name: a name", |ir| {
            let (m, s) = (ir.modules_name.len() - 1, other(ir));
            ir.modules_name.set(m, s);
        }),
        ("ops_args: the count", |ir| {
            let op = op_named(ir, OpKind::Xor, 1).raw();
            let [at, n] = *ir.ops_args.get(op);
            ir.ops_args.set(op, [at, n - 1]);
        }),
        ("ops_attr: the name of an input", |ir| {
            name(ir, OpKind::Input, 0);
        }),
        ("ops_attr: the name of an output", |ir| {
            name(ir, OpKind::Output, 0);
        }),
        ("ops_attr: the name of a register", |ir| {
            name(ir, OpKind::Reg, 1);
        }),
        ("ops_attr: the name of a latch", |ir| {
            name(ir, OpKind::Latch, 1);
        }),
        ("ops_attr: the name of a clock gate", |ir| {
            name(ir, OpKind::ClockGate, 1);
        }),
        ("ops_attr: the name of a memory", |ir| {
            name(ir, OpKind::Memory, 1);
        }),
        ("ops_attr: the name of an instance", |ir| {
            name(ir, OpKind::Inst, 1);
        }),
        ("ops_attr: the callee", |ir| {
            attr(ir, OpKind::Inst, 0, 0, |c| c + 1);
        }),
        ("ops_attr: the vector mark of an input", |ir| {
            attr(ir, OpKind::Input, 0, 1, |w| w | PORT_VECTOR);
        }),
        ("ops_attr: the vector mark of an output", |ir| {
            attr(ir, OpKind::Output, 0, 1, |w| w | PORT_VECTOR);
        }),
        ("ops_attr: keep of a register", |ir| {
            let op = op_named(ir, OpKind::Reg, 0);
            ir.set_op_keep(op, true).unwrap();
        }),
        ("ops_attr: keep of a latch", |ir| {
            let op = op_named(ir, OpKind::Latch, 0);
            ir.set_op_keep(op, true).unwrap();
        }),
        ("ops_attr: keep of a memory", |ir| {
            let op = op_named(ir, OpKind::Memory, 0);
            ir.set_op_keep(op, true).unwrap();
        }),
        ("ops_attr: the reset kind", |ir| {
            attr(ir, OpKind::Reg, 0, 0, |w| w ^ crate::ir::REG_ASYNC);
        }),
        ("ops_attr: the mark of an array read", |ir| {
            let op = op_named(ir, OpKind::OnehotMux, 0);
            ir.set_array_read(op).unwrap();
        }),
        ("ops_attr: a predicate", |ir| {
            attr(ir, OpKind::Icmp, 0, 0, |w| w + 1);
        }),
        ("ops_attr: the low bit of an extract", |ir| {
            attr(ir, OpKind::Extract, 0, 0, |w| w - 1);
        }),
        ("ops_attr: a count", |ir| {
            attr(ir, OpKind::Replicate, 0, 0, |w| w + 1);
        }),
        ("ops_attr: a priority", |ir| {
            attr(ir, OpKind::WritePort, 1, 0, |w| w + 1);
        }),
        ("ops_kind: a kind", |ir| {
            let op = op_named(ir, OpKind::Sub, 0).raw();
            ir.ops_kind.set(op, OpKind::Mul);
        }),
        ("ops_dp_region: a tag", |ir| {
            let op = op_named(ir, OpKind::Sub, 0).raw();
            ir.ops_dp_region.set(op, Some(DpRegionId::new(7)));
        }),
        ("ops_anchor: an anchor", |ir| {
            let op = op_named(ir, OpKind::Undef, 0).raw();
            ir.ops_anchor.set(op, [41, 5]);
        }),
        ("ops_span: the start", |ir| {
            let op = op_named(ir, OpKind::Macc, 0).raw();
            let [a, b] = *ir.ops_span.get(op);
            ir.ops_span.set(op, [a + 1, b]);
        }),
        ("ops_span: the end", |ir| {
            let op = op_named(ir, OpKind::Macc, 0).raw();
            let [a, b] = *ir.ops_span.get(op);
            ir.ops_span.set(op, [a, b + 1]);
        }),
        ("ops_span_file: a file", |ir| {
            let (op, s) = (op_named(ir, OpKind::Macc, 0).raw(), other(ir));
            ir.ops_span_file.set(op, s);
        }),
        ("ops_span_file: no file", |ir| {
            let op = op_named(ir, OpKind::Macc, 0).raw();
            ir.ops_span_file.set(op, NONE);
        }),
        ("strings: a text", |ir| {
            let [_, s] = ir.op_attr(op_named(ir, OpKind::Latch, 0));
            ir.strings.set(s, "changed".into());
        }),
        ("values_width: a width", |ir| {
            let v = ir.op_results(op_named(ir, OpKind::Undef, 0)).start;
            ir.values_width.set(v, 5);
        }),
        ("values_elem: an element", |ir| {
            let v = ir.op_results(op_named(ir, OpKind::ArrayCreate, 0)).start;
            assert_eq!(ir.value_ty(ValueId::new(v)), Ty::array(1, 33).unwrap());
            ir.values_elem.set(v, 11);
        }),
        ("wires.inout_name: a name", |ir| {
            let s = other(ir);
            ir.wires.inout_name.set(1, s);
        }),
        ("wires.inout_width: a width", |ir| {
            ir.wires.inout_width.set(1, 9);
        }),
        ("wires.inout_width: the vector mark", |ir| {
            let m = WModuleId::new(ir.modules_name.len() - 2);
            ir.set_inout_vector(m, 2).unwrap();
        }),
        ("wires.entry_name: a name", |ir| {
            let s = other(ir);
            ir.wires.entry_name.set(0, s);
        }),
        ("wires.entry_members: the count", |ir| {
            let [at, n] = *ir.wires.entry_members.get(0);
            ir.wires.entry_members.set(0, [at, n - 1]);
        }),
        ("wires.member_a: the port", |ir| {
            ir.wires.member_a.set(0, [0, 1]);
        }),
        ("wires.member_a: a load as a pin", |ir| {
            let [_, inst] = *ir.wires.member_a.get(2);
            ir.wires.member_a.set(2, [MEMBER_PIN, inst]);
        }),
        ("wires.member_a: a pin as a driver", |ir| {
            let [_, inst] = *ir.wires.member_a.get(1);
            ir.wires.member_a.set(1, [MEMBER_DRIVE, inst]);
        }),
        ("wires.member_b: the pin", |ir| {
            ir.wires.member_b.set(1, [1, 0]);
        }),
        ("wires.member_b: the low bit", |ir| {
            ir.wires.member_b.set(4, [0, 1]);
        }),
        ("wires.member_hi: the end", |ir| {
            ir.wires.member_hi.set(4, 1);
        }),
    ]
}

/// A change of any stored field of the source is a change of the copy, and the same change: a
/// copy that drops a field, or takes it from elsewhere, fails here with the name of the field.
#[test]
fn a_change_of_any_field_reaches_the_copy() {
    let base = full();
    let first = copy(&base);
    assert!(first.content_eq(&base));
    let mut seen: Vec<&str> = Vec::new();
    for (what, edit) in edits() {
        let mut changed = base.clone();
        edit(&mut changed);
        let to = copy(&changed);
        assert!(to.content_eq(&changed), "{what}: the copy differs");
        assert!(!to.content_eq(&first), "{what}: the edit changes nothing");
        seen.push(what.split(':').next().unwrap());
    }
    // The columns that say which row belongs where: the copy makes them anew, and that it makes
    // them right is the equality with the source above.
    let places = [
        "modules_alive",
        "ops_alive",
        "ops_module",
        "ops_results",
        "values_op",
        "wires.inout_module",
        "wires.entry_module",
    ];
    for c in 0..=u16::try_from(COLUMNS.len()).unwrap() {
        let name = column_name(craft_db::unit(c, 0));
        assert_ne!(
            seen.contains(&name),
            places.contains(&name),
            "column {name}: one of an edit and a place"
        );
    }
}

/// Killed ops and dead modules are not copied, and what they left in the pools does not shift a
/// name, a constant or an operand.
#[test]
fn killed_rows_are_left_out() {
    let (clean, _) = read(
        "sc.word 1\nmodule \"m\" {\n  %0 = input \"a\" : i8\n  %1 = const 0x2a : i8\n  \
         %2 = add %0, %1 : i8\n  output \"y\" %2\n}\n",
    );
    let mut ir = WordIr::new();
    let dead = ir.add_module("dead").unwrap();
    let old = crate::Bits::from_words(8, &[9]).unwrap();
    ir.add_op(dead, OpSpec::Const(&old), None, None).unwrap();
    let m = join(&mut ir, &clean)[&WModuleId::new(0)];
    let k = ir.add_op(m, OpSpec::Const(&old), None, None).unwrap();
    ir.kill_op(k).unwrap();
    ir.modules_alive.set(dead.raw(), false);
    assert!(copy(&ir).content_eq(&clean));
}

// ----- two values become one -----

const LEAF: &str = "library \"sub\" {\n  %0 = input \"a\" : i8\n  %1 = output \"y\" %0 : i8\n  \
                    inout \"io\" : i1\n}\n";
const TOP: &str = "module \"top\" {\n  %0 = input \"x\" : i8\n  %1 = inst \"sub\" \"u0\" (%0) : i8\n  \
                   %2 = inst \"sub\" \"u1\" (%1) : i8\n  output \"z\" %2\n  inout \"pad\" : i1\n  \
                   attach \"pad\" port \"pad\" 0..1, pin \"u0\" \"io\" 0..1\n}\n";
const SUB: &str = "module \"low\" {\n  %0 = input \"b\" : i8\n  %1 = not %0 : i8\n  output \"c\" %1\n}\n\
                   module \"sub\" {\n  %0 = input \"a\" : i8\n  %1 = inst \"low\" \"u\" (%0) : i8\n  \
                   output \"y\" %1\n  inout \"io\" : i1\n  attach \"io\" port \"io\" 0..1\n}\n";

fn by_name(ir: &WordIr, name: &str) -> WModuleId {
    let mut found = ir
        .modules()
        .into_iter()
        .filter(|m| ir.module_name(*m) == name);
    found.next().unwrap()
}

fn no_errors(ir: &WordIr) {
    let r = verify(ir, &Design::new().dp_regions, &VerifyOptions::structural(0));
    assert!(r.diags.is_empty(), "{:?}", r.diags);
}

/// The half with the real module first, then the half that held its place with a library module:
/// the result is the text of the whole design.
#[test]
fn a_placeholder_is_replaced_by_the_module_it_stands_for() {
    let (mut ir, _) = read(&format!("sc.word 1\n{SUB}"));
    let (half, _) = read(&format!("sc.word 1\n{LEAF}{TOP}"));
    let (sub, place) = (by_name(&ir, "sub"), by_name(&half, "sub"));
    let modules = BTreeMap::from([(place, Take::Use(sub)), (by_name(&half, "top"), Take::Copy)]);
    let map = ir.import(&half, &modules, |r| r).unwrap();
    assert_eq!(map[&place], sub);
    assert_eq!(map[&by_name(&half, "top")], by_name(&ir, "top"));
    assert_eq!(text(&ir), format!("sc.word 1\n{SUB}{TOP}"));
    no_errors(&ir);
}

/// A module whose ports are not those of the one it is to stand for, one difference each.
#[test]
fn a_module_with_other_ports_cannot_stand_for_another() {
    let (half, _) = read(&format!("sc.word 1\n{LEAF}{TOP}"));
    let place = by_name(&half, "sub");
    let cases = [
        (
            "input \"a\"",
            "input \"A\"",
            "input port 0 is \"A\" of 8 bits and not \"a\" of 8 bits",
        ),
        (
            "output \"y\"",
            "output \"Y\"",
            "output port 0 is \"Y\" of 8 bits and not \"y\"",
        ),
        (
            "i8",
            "i9",
            "input port 0 is \"a\" of 9 bits and not \"a\" of 8 bits",
        ),
        (
            "\"io\" : i1",
            "\"io\" : i2",
            "inout port 0 is \"io\" of 2 bits and not \"io\" of 1 bits",
        ),
        (
            "  inout \"io\" : i1\n",
            "",
            "inout port 0 is none and not \"io\" of 1 bits",
        ),
        (
            "}\n",
            "  inout \"more\" : i1\n}\n",
            "inout port 1 is \"more\" of 1 bits and not none",
        ),
    ];
    for (from, to, want) in cases {
        let (mut ir, _) = read(&format!("sc.word 1\n{}", LEAF.replace(from, to)));
        let before = ir.clone();
        let sub = by_name(&ir, "sub");
        let e = ir.import(&half, &BTreeMap::from([(place, Take::Use(sub))]), |r| r);
        let Err(ImportError::Invalid(d)) = e else {
            panic!("{to}: {e:?}");
        };
        assert_eq!(d.code().as_str(), "WRD0167");
        assert!(d.message.contains(want), "{}", d.message);
        assert!(ir.content_eq(&before));
    }
}

#[test]
fn region_tags_go_through_the_map_of_the_caller() {
    let (ir, _) = read(
        "sc.word 1\ndp_region #0 \"a\"\ndp_region #1 \"b\"\nmodule \"m\" {\n  \
         %0 = input \"a\" : i8\n  %1 = not %0 : i8 #0\n  %2 = neg %1 : i8 #1\n  output \"y\" %2\n}\n",
    );
    let mut to = WordIr::new();
    to.import(&ir, &all(&ir), |r| DpRegionId::new(r.raw() + 5))
        .unwrap();
    let tags: Vec<_> = (0..4).map(|o| to.op_dp_region(OpId::new(o))).collect();
    let tag = |r| Some(DpRegionId::new(r));
    assert_eq!(tags, [None, tag(5), tag(6), None]);
}

// ----- what an import refuses -----

fn clash(name: &str, module: u32, with: Option<u32>) -> NameClash {
    NameClash {
        name: name.to_owned(),
        module: WModuleId::new(module),
        with: with.map(WModuleId::new),
    }
}

/// Every name that is taken is reported, and nothing is added, not even a string.
#[test]
fn a_name_that_is_taken_is_an_error_and_nothing_changes() {
    let (mut ir, _) = read(&format!("sc.word 1\n{SUB}"));
    let (half, _) = read(&format!(
        "sc.word 1\nmodule \"new\" {{\n}}\n{LEAF}{TOP}module \"low\" {{\n}}\n"
    ));
    let before = ir.clone();
    let Err(ImportError::Names(got)) = ir.import(&half, &all(&half), |r| r) else {
        panic!("the import worked");
    };
    assert_eq!(got, [clash("sub", 1, Some(1)), clash("low", 3, Some(0))]);
    assert!(ir.content_eq(&before));
    assert_eq!(ir.changed_units(&before), Vec::<u32>::new());
    // A name that only a port, an instance or a dead module has is free.
    let (other, _) = read("sc.word 1\nmodule \"a\" {\n}\nmodule \"u\" {\n}\n");
    join(&mut ir, &other);
    ir.modules_alive.set(3, false);
    let (again, _) = read("sc.word 1\nmodule \"u\" {\n}\n");
    join(&mut ir, &again);
    // The same value twice is a clash of every module.
    let Err(ImportError::Names(got)) = ir.import(&again, &all(&again), |r| r) else {
        panic!("the second import worked");
    };
    assert_eq!(got, [clash("u", 0, Some(4))]);
}

/// A string pool may have a string twice, as a checkpoint gives it: the name of a module is its
/// text and not its row.
#[test]
fn a_name_is_taken_by_its_text() {
    let mut ir = WordIr::new();
    ir.intern("m");
    let again = ir.strings.push("m".into());
    let m = ir.add_module("x").unwrap();
    ir.modules_name.set(m.raw(), again);
    let mut from = WordIr::new();
    from.add_module("m").unwrap();
    let Err(ImportError::Names(got)) = ir.import(&from, &all(&from), |r| r) else {
        panic!("the import worked");
    };
    assert_eq!(got, [clash("m", 0, Some(0))]);
}

/// Two modules of the source with one name, which no reader makes.
#[test]
fn two_modules_of_the_source_with_one_name_are_an_error() {
    let mut from = WordIr::new();
    for name in ["m", "n", "m", "m"] {
        from.add_module(name).unwrap();
    }
    let mut ir = WordIr::new();
    let Err(ImportError::Names(got)) = ir.import(&from, &all(&from), |r| r) else {
        panic!("the import worked");
    };
    assert_eq!(got, [clash("m", 2, None), clash("m", 3, None)]);
    assert_eq!(ir.modules(), []);
}

/// The source, the modules, the code and a part of the message.
type Case<'a> = (&'a WordIr, &'a [(WModuleId, Take)], &'a str, &'a str);

#[test]
fn a_call_that_does_not_fit_changes_nothing() {
    let (half, _) = read(&format!("sc.word 1\n{LEAF}{TOP}"));
    let (sub, top) = (by_name(&half, "sub"), by_name(&half, "top"));
    let gone = WModuleId::new(9);
    let mut dead_arg = half.clone();
    dead_arg
        .ops_alive
        .set(op_named(&half, OpKind::Inst, 0).raw(), false);
    // The second instance reads the first, which is also on a wire.
    let mut dead_pin = dead_arg.clone();
    let at = dead_pin
        .ops_args
        .get(op_named(&half, OpKind::Inst, 1).raw())[0];
    dead_pin
        .args_value
        .set(at, half.op_results(OpId::new(2)).start);
    let cases: [Case<'_>; 6] = [
        (
            &half,
            &[(gone, Take::Copy)],
            "WRD0103",
            "the source has no live module wmod#9",
        ),
        (
            &half,
            &[(sub, Take::Use(gone))],
            "WRD0103",
            "wmod#9, which is to stand for module \"sub\"",
        ),
        (
            &half,
            &[(top, Take::Copy)],
            "WRD0166",
            "instance \"u0\" of module \"top\" calls wmod#0, which the import neither copies nor replaces",
        ),
        (
            &dead_arg,
            &[(sub, Take::Copy), (top, Take::Copy)],
            "WRD0103",
            "reads wval#",
        ),
        (
            &dead_pin,
            &[(sub, Take::Copy), (top, Take::Copy)],
            "WRD0103",
            "attach entry \"pad\"",
        ),
        (
            &half,
            &[(sub, Take::Use(WModuleId::new(0)))],
            "WRD0167",
            "input port 0 is none",
        ),
    ];
    for (from, modules, code, want) in cases {
        let (mut ir, _) = read("sc.word 1\nmodule \"x\" {\n}\n");
        let before = ir.clone();
        let modules = modules.iter().copied().collect();
        let Err(ImportError::Invalid(d)) = ir.import(from, &modules, |r| r) else {
            panic!("{want}: the import worked");
        };
        assert_eq!(d.code().as_str(), code, "{}", d.message);
        assert!(d.message.contains(want), "{}", d.message);
        assert!(ir.content_eq(&before) && ir.changed_units(&before).is_empty());
    }
    let mut golden = WordIr::new().golden();
    let e = golden.import(&half, &all(&half), |r| r);
    assert!(matches!(e, Err(ImportError::Invalid(d)) if d.code().as_str() == "WRD0003"));
}

// ----- a design in two halves -----

/// A module of a generated design: the widths of its ports and the numbers that make its body.
#[derive(Clone, Debug)]
struct Spec {
    ins: Vec<u32>,
    outs: Vec<u32>,
    inout: Option<u32>,
    half: bool,
    picks: Vec<u32>,
}

fn spec() -> impl Strategy<Value = Spec> {
    (
        vec(1u32..70, 1..4),
        vec(1u32..70, 0..3),
        option::of(1u32..4),
        any::<bool>(),
        vec(any::<u32>(), 1..12),
    )
        .prop_map(|(ins, outs, inout, half, picks)| Spec {
            ins,
            outs,
            inout,
            half,
            picks,
        })
}

fn value_of(ir: &mut WordIr, m: WModuleId, spec: OpSpec<'_>) -> ValueId {
    let op = ir.add_op(m, spec, None, None).unwrap();
    ValueId::new(ir.op_results(op).start)
}

/// `v` cut or extended to `width` bits.
fn fit(ir: &mut WordIr, m: WModuleId, v: ValueId, width: u32) -> ValueId {
    let kind = OpKind::Zext;
    match ir.value_width(v) {
        w if w < width => value_of(ir, m, OpSpec::Ext { kind, a: v, width }),
        w if w > width => value_of(
            ir,
            m,
            OpSpec::Extract {
                a: v,
                low: w - width,
                width,
            },
        ),
        _ => v,
    }
}

/// The library module that holds the place of module `k`.
fn place(ir: &mut WordIr, k: usize, s: &Spec) -> WModuleId {
    let m = ir.add_library_module(&format!("m{k}")).unwrap();
    let mut deps = Vec::new();
    for (i, w) in s.ins.iter().enumerate() {
        let (name, width) = (&format!("i{i}"), *w);
        deps.push(value_of(ir, m, OpSpec::Input { name, width }));
    }
    for (i, w) in s.outs.iter().enumerate() {
        let (name, width, deps) = (&format!("o{i}"), *w, &deps[..]);
        value_of(ir, m, OpSpec::LibraryOutput { name, width, deps });
    }
    if let Some(w) = s.inout {
        ir.add_inout(m, "io", w).unwrap();
    }
    m
}

/// Module `k` with its body: constants, registers and instances of the modules `callees`.
/// `junk` adds ops that are killed again.
fn body_of(ir: &mut WordIr, k: usize, s: &Spec, callees: &[(WModuleId, Spec)], junk: bool) {
    let callees: Vec<Called> = callees.iter().map(|(m, s)| Called::whole(*m, s)).collect();
    body_with(ir, k, s, &callees, junk);
}

/// A module that a body calls, with the places of its ports.
#[derive(Clone, Debug)]
struct Called {
    module: WModuleId,
    spec: Spec,
    /// For each input of the module, the input of the spec that it is.
    ins: Vec<u32>,
    /// For each output of the module, the output of the spec that it is.
    outs: Vec<u32>,
    /// The outputs of the spec that a body reads.
    read: Vec<u32>,
}

impl Called {
    fn whole(module: WModuleId, s: &Spec) -> Called {
        let all = |n: usize| (0..u32::try_from(n).unwrap()).collect::<Vec<_>>();
        Called {
            module,
            spec: s.clone(),
            ins: all(s.ins.len()),
            outs: all(s.outs.len()),
            read: all(s.outs.len()),
        }
    }
}

/// As [`body_of`], with modules whose ports have any order.
fn body_with(ir: &mut WordIr, k: usize, s: &Spec, callees: &[Called], junk: bool) {
    let m = ir.add_module(&format!("m{k}")).unwrap();
    let mut vals = Vec::new();
    for (i, w) in s.ins.iter().enumerate() {
        let (name, width) = (&format!("i{i}"), *w);
        vals.push(value_of(ir, m, OpSpec::Input { name, width }));
    }
    let mut pins: Vec<(OpId, u32)> = Vec::new();
    for (i, p) in s.picks.iter().enumerate() {
        if junk {
            let dead = ir.add_op(m, OpSpec::Undef { width: p % 9 + 1 }, None, None);
            ir.kill_op(dead.unwrap()).unwrap();
        }
        let a = vals[*p as usize % vals.len()];
        if p % 3 == 0 || callees.is_empty() {
            let clk = fit(ir, m, vals[0], 1);
            let name = format!("r{i}[{}:0]", ir.value_width(a) - 1);
            let name = if ir.value_width(a) == 1 {
                format!("r{i}")
            } else {
                name
            };
            let (name, en, reset) = (&name, None, None);
            let op = ir.add_op(
                m,
                OpSpec::Reg {
                    name,
                    clk,
                    d: a,
                    en,
                    reset,
                },
                None,
                None,
            );
            ir.set_op_keep(op.clone().unwrap(), p % 2 == 0).unwrap();
            vals.push(ValueId::new(ir.op_results(op.unwrap()).start));
            let bits = crate::Bits::from_words(32, &[*p]).unwrap();
            vals.push(value_of(ir, m, OpSpec::Const(&bits)));
            continue;
        }
        let sub = &callees[*p as usize % callees.len()];
        let c = &sub.spec;
        let args: Vec<ValueId> = c
            .ins
            .iter()
            .enumerate()
            .map(|(j, w)| {
                let v = vals[(*p as usize / 7 + j) % vals.len()];
                fit(ir, m, v, *w)
            })
            .collect();
        let args: Vec<ValueId> = sub.ins.iter().map(|at| args[*at as usize]).collect();
        let (callee, name, args) = (sub.module, &format!("u{i}"), &args[..]);
        let span = crate::SrcSpan {
            file: if s.half { "a.sv" } else { "b.vhd" },
            start: *p % 1000,
            end: *p % 1000 + 3,
        };
        let inst = OpSpec::Inst { callee, name, args };
        let inst = ir.add_op(m, inst, None, Some(span)).unwrap();
        let results = ir.op_results(inst).start;
        for out in &sub.read {
            let at = (0..).zip(&sub.outs).find(|(_, o)| *o == out).unwrap().0;
            vals.push(ValueId::new(results + at));
        }
        pins.extend(c.inout.map(|w| (inst, w)));
    }
    for (i, w) in s.outs.iter().enumerate() {
        let value = fit(ir, m, vals[vals.len() - 1 - i % vals.len()], *w);
        let name = &format!("o{i}");
        ir.add_op(m, OpSpec::Output { name, value }, None, None)
            .unwrap();
    }
    if let Some(w) = s.inout {
        ir.add_inout(m, "io", w).unwrap();
        let mut members = vec![Member {
            of: MemberOf::Port { port: 0 },
            lo: 0,
            hi: 1,
        }];
        members.extend(pins.iter().map(|(inst, w)| Member {
            of: MemberOf::Pin {
                inst: *inst,
                pin: 0,
            },
            lo: w - 1,
            hi: *w,
        }));
        ir.add_attach(m, "io", &members).unwrap();
    }
}

/// A generated design is cut into two halves, each with library modules for the modules of the
/// other, and killed ops. Put together from the halves, callees first, it is the design again.
#[test]
fn a_design_cut_into_halves_is_put_together_again() {
    runner(256, 0x0628_0011)
        .run(&vec(spec(), 1..14), |specs| {
            let mut whole = WordIr::new();
            let mut in_whole: Vec<(WModuleId, Spec)> = Vec::new();
            // Per half: the value and, per module of the design, its module there.
            let mut halves = [WordIr::new(), WordIr::new()];
            let mut of_half: [Vec<(WModuleId, Spec)>; 2] = [Vec::new(), Vec::new()];
            for (k, s) in specs.iter().enumerate() {
                body_of(&mut whole, k, s, &in_whole, false);
                in_whole.push((by_name(&whole, &format!("m{k}")), s.clone()));
                for (h, ir) in halves.iter_mut().enumerate() {
                    let m = if h == usize::from(s.half) {
                        body_of(ir, k, s, &of_half[h], true);
                        by_name(ir, &format!("m{k}"))
                    } else {
                        place(ir, k, s)
                    };
                    of_half[h].push((m, s.clone()));
                }
            }
            let mut joined = WordIr::new();
            // Per half: what stands for each of its modules so far.
            let mut stands: [BTreeMap<WModuleId, Take>; 2] = Default::default();
            let mut k = 0;
            while k < specs.len() {
                // The run of modules of one half, in one call.
                let h = usize::from(specs[k].half);
                let run = specs[k..].iter().take_while(|s| usize::from(s.half) == h);
                let end = k + run.count();
                let mut modules = stands[h].clone();
                modules.extend(of_half[h][k..end].iter().map(|(m, _)| (*m, Take::Copy)));
                let map = joined.import(&halves[h], &modules, |r| r).unwrap();
                for j in k..end {
                    let here = map[&of_half[h][j].0];
                    for g in 0..2 {
                        stands[g].insert(of_half[g][j].0, Take::Use(here));
                    }
                }
                k = end;
            }
            prop_assert_eq!(text(&joined), text(&whole));
            prop_assert!(joined.content_eq(&whole));
            Ok(())
        })
        .unwrap();
}

// ----- a link -----

/// The numbers from 0 to `n` in an order that `seed` makes.
fn shuffled(n: usize, seed: u32) -> Vec<u32> {
    let mut all: Vec<u32> = (0..u32::try_from(n).unwrap()).collect();
    all.sort_by_key(|k| {
        (
            k.wrapping_add(1)
                .wrapping_mul(seed | 1)
                .wrapping_mul(0x9e37_79b9),
            *k,
        )
    });
    all
}

/// A generated design is cut into three parts at random. Each part has placeholders for the
/// modules of the others, with other port names, another order of the ports and without some
/// outputs. The link of the parts is the design.
#[test]
fn parts_that_call_each_other_are_linked_to_the_design() {
    let moved = std::cell::Cell::new(0);
    let specs = vec((spec(), 0usize..3, any::<u32>()), 1..14);
    runner(256, 0x0628_0012)
        .run(&specs, |specs| {
            let mut whole = WordIr::new();
            let mut parts = [WordIr::new(), WordIr::new(), WordIr::new()];
            // Per part, the modules of the design as the bodies of the part call them, in the
            // whole design and in the part.
            let mut in_whole: [Vec<Called>; 3] = Default::default();
            let mut in_part: [Vec<Called>; 3] = Default::default();
            let mut copy = Vec::new();
            let mut stands = BTreeMap::new();
            for (k, (s, home, seed)) in specs.iter().enumerate() {
                body_with(&mut whole, k, s, &in_whole[*home], false);
                body_with(&mut parts[*home], k, s, &in_part[*home], true);
                let name = format!("m{k}");
                let there = by_name(&whole, &name);
                copy.push((*home, by_name(&parts[*home], &name)));
                for (h, ir) in parts.iter_mut().enumerate() {
                    if h == *home {
                        in_whole[h].push(Called::whole(there, s));
                        in_part[h].push(Called::whole(copy[k].1, s));
                        continue;
                    }
                    let seed = seed.rotate_left(u32::try_from(h).unwrap() * 7);
                    let inputs = shuffled(s.ins.len(), seed);
                    let mut outputs = shuffled(s.outs.len(), seed);
                    outputs.truncate(s.outs.len() - seed as usize % (s.outs.len() + 1));
                    let pick =
                        |all: &[u32], by: &[u32]| by.iter().map(|k| all[*k as usize]).collect();
                    let view = Spec {
                        ins: pick(&s.ins, &inputs),
                        outs: pick(&s.outs, &outputs),
                        ..s.clone()
                    };
                    let module = place(ir, k, &view);
                    let mut read = outputs.clone();
                    read.sort_unstable();
                    in_whole[h].push(Called {
                        read: read.clone(),
                        ..Called::whole(there, s)
                    });
                    in_part[h].push(Called {
                        module,
                        spec: s.clone(),
                        ins: inputs.clone(),
                        outs: outputs.clone(),
                        read,
                    });
                    if !inputs.is_sorted() || !outputs.is_sorted() {
                        moved.set(moved.get() + 1);
                    }
                    stands.insert(
                        (h, module),
                        Stand {
                            by: copy[k],
                            inputs,
                            outputs,
                            inouts: s.inout.iter().map(|_| 0).collect(),
                        },
                    );
                }
            }
            let parts: Vec<&WordIr> = parts.iter().collect();
            let (linked, modules) = link(&parts, &copy, &stands, |_, r| r).unwrap();
            prop_assert_eq!(text(&linked), text(&whole));
            prop_assert!(linked.content_eq(&whole));
            for (of, stand) in &stands {
                prop_assert_eq!(modules[of], modules[&stand.by]);
            }
            prop_assert_eq!(modules.len(), copy.len() + stands.len());
            Ok(())
        })
        .unwrap();
    assert!(
        moved.get() > 500,
        "{moved:?} placeholders with another order"
    );
}

const REAL: &str = "sc.word 1\nlibrary \"sub\" {\n  %0 = input \"a\" : i2\n  %1 = input \"b\" : i2\n  \
                    %2 = output \"x\" %0 : i2\n  %3 = output \"y\" %1 : i2\n  \
                    %4 = output \"z\" %1 : i2\n}\n";
const HELD: &str = "sc.word 1\nlibrary \"SUB\" {\n  %0 = input \"B\" : i2\n  %1 = input \"A\" : i2\n  \
                    %2 = output \"Y\" %0, %1 : i2\n  %3 = output \"X\" %0, %1 : i2\n}\n";

/// A part that calls `SUB`, whose output `X` drives a wire that its input `B` loads.
fn on_a_wire() -> WordIr {
    let (mut ir, _) = read(HELD);
    let m = ir.add_module("top").unwrap();
    let (name, width) = ("i", 2);
    let i = value_of(&mut ir, m, OpSpec::Input { name, width });
    let hole = value_of(&mut ir, m, OpSpec::Undef { width });
    let (callee, name, args) = (by_name(&ir, "SUB"), "u", &[hole, i][..]);
    let inst = OpSpec::Inst { callee, name, args };
    let inst = ir.add_op(m, inst, None, None).unwrap();
    let value = ValueId::new(ir.op_results(inst).start);
    let name = "o";
    ir.add_op(m, OpSpec::Output { name, value }, None, None)
        .unwrap();
    ir.add_inout(m, "w", 2).unwrap();
    let on = |of| Member { of, lo: 0, hi: 2 };
    let members = [
        on(MemberOf::Port { port: 0 }),
        on(MemberOf::Drive { inst, result: 1 }),
        on(MemberOf::Load { inst, pin: 0 }),
    ];
    ir.add_attach(m, "w", &members).unwrap();
    ir
}

fn stand(by: PartModule, inputs: &[u32], outputs: &[u32]) -> Stand {
    Stand {
        by,
        inputs: inputs.to_vec(),
        outputs: outputs.to_vec(),
        inouts: Vec::new(),
    }
}

/// The operands, the results and the wire members go to the ports that the caller gives, and an
/// output that the placeholder does not have is a result too.
#[test]
fn the_ports_of_an_instance_and_its_wires_move_together() {
    let half = on_a_wire();
    no_errors(&half);
    let (real, _) = read(REAL);
    let (top, held) = (by_name(&half, "top"), by_name(&half, "SUB"));
    let sub = (1, by_name(&real, "sub"));
    // The second list moves the outputs and leaves the inputs, so the two maps are not equal.
    for (inputs, args, pin) in [([1, 0], "%0, %1", "b"), ([0, 1], "%1, %0", "a")] {
        let stands = BTreeMap::from([((0, held), stand(sub, &inputs, &[1, 0]))]);
        let (ir, modules) = link(&[&half, &real], &[sub, (0, top)], &stands, |_, r| r).unwrap();
        no_errors(&ir);
        assert_eq!(modules[&(0, held)], modules[&sub]);
        let want = format!(
            "module \"top\" {{\n  %0 = input \"i\" : i2\n  %1 = undef : i2\n  \
             %2, %3, %4 = inst \"sub\" \"u\" ({args}) : i2, i2, i2\n  output \"o\" %3\n  \
             inout \"w\" : i2\n  attach \"w\" port \"w\" 0..2, drive \"u\" \"x\" 0..2, \
             load \"u\" \"{pin}\" 0..2\n}}\n"
        );
        assert_eq!(text(&ir), format!("{REAL}{want}"));
    }
}

/// The modules to copy, what stands for the others, the code and a part of the message.
type LinkCase<'a> = (
    &'a [PartModule],
    &'a [(PartModule, Stand)],
    &'a str,
    &'a str,
);

#[test]
#[allow(clippy::too_many_lines, reason = "one table of cases")]
fn a_link_that_does_not_fit_is_an_error() {
    let half = on_a_wire();
    let (real, _) = read(&format!(
        "{REAL}library \"pad\" {{\n  inout \"p\" : i1\n}}\n"
    ));
    let (wide, _) = read(&REAL.replace("\"b\" : i2", "\"b\" : i3"));
    let top = (0, by_name(&half, "top"));
    let held = (0, by_name(&half, "SUB"));
    let sub = (1, by_name(&real, "sub"));
    let pad = (1, by_name(&real, "pad"));
    let broad = (2, by_name(&wide, "sub"));
    let gone = (1, WModuleId::new(9));
    let far = (7, WModuleId::new(0));
    let parts = [&half, &real, &wide];
    let good = stand(sub, &[1, 0], &[1, 0]);
    let cases: [LinkCase<'_>; 16] = [
        (&[gone], &[], "WRD0103", "part 1 has no live module wmod#9"),
        (&[far], &[], "WRD0103", "part 7 has no live module"),
        (
            &[sub],
            &[(held, stand(gone, &[], &[]))],
            "WRD0103",
            "part 1 has",
        ),
        (&[sub, broad], &[], "WRD0112", "have the name \"sub\""),
        (
            &[sub, sub],
            &[],
            "WRD0168",
            "\"sub\" of part 1 has two places",
        ),
        (
            &[sub, held],
            &[(held, good.clone())],
            "WRD0168",
            "\"SUB\" of part 0 has two",
        ),
        (
            &[sub, top],
            &[],
            "WRD0168",
            "instance \"u\" of module \"top\" calls wmod#0",
        ),
        (
            &[top],
            &[(held, good.clone())],
            "WRD0168",
            "the link does not copy it",
        ),
        (
            &[sub],
            &[(held, stand(sub, &[1], &[1, 0]))],
            "WRD0168",
            "1 input ports are given and not 2",
        ),
        (
            &[sub],
            &[(held, stand(sub, &[1, 0], &[1]))],
            "WRD0168",
            "1 output ports are given and not 2",
        ),
        (
            &[sub],
            &[(held, stand(sub, &[1, 2], &[1, 0]))],
            "WRD0168",
            "no input port 2 for \"A\"",
        ),
        (
            &[sub],
            &[(held, stand(sub, &[1, 1], &[1, 0]))],
            "WRD0168",
            "input port \"b\" is given twice",
        ),
        (
            &[sub],
            &[(held, stand(sub, &[1, 0], &[2, 2]))],
            "WRD0168",
            "output port \"z\" is given twice",
        ),
        (
            &[broad],
            &[(held, stand(broad, &[1, 0], &[1, 0]))],
            "WRD0168",
            "input port \"b\" has 3 bits and \"B\" 2",
        ),
        (
            &[sub],
            &[(pad, stand(sub, &[], &[]))],
            "WRD0168",
            "nothing is given for its input \"a\"",
        ),
        (
            &[pad],
            &[(held, stand(pad, &[], &[]))],
            "WRD0168",
            "0 input ports are given and not 2",
        ),
    ];
    for (copy, stands, code, want) in cases {
        let stands = stands.iter().cloned().collect();
        let d = link(&parts, copy, &stands, |_, r| r).unwrap_err();
        assert_eq!(d.code().as_str(), code, "{}", d.message);
        assert!(d.message.contains(want), "{want}: {}", d.message);
    }
    // Every pad of the callee has one of the cell that stands for it.
    let (wide, _) =
        read("sc.word 1\nlibrary \"pad\" {\n  inout \"p\" : i2\n  inout \"q\" : i1\n}\n");
    let of = (1, by_name(&wide, "pad"));
    let by = (0, pad.1);
    for (inouts, want) in [
        (&[][..], "0 `inout` ports are given and not 2"),
        (&[0, 0], "`inout` port \"p\" has 1 bits and \"p\" 2"),
        (&[1, 0], "it has no `inout` port 1 for \"p\""),
    ] {
        let inouts = inouts.to_vec();
        let pads = Stand {
            inouts,
            ..stand(by, &[], &[])
        };
        let stands = BTreeMap::from([(of, pads)]);
        let d = link(&[&real, &wide], &[by], &stands, |_, r| r).unwrap_err();
        assert_eq!(d.code().as_str(), "WRD0168");
        assert!(d.message.ends_with(want), "{want}: {}", d.message);
    }
}

/// A wire on a pad is on the pad of the same name of the cell that stands for the callee, and a
/// pad that only this cell has is on no wire.
#[test]
fn the_pads_of_an_instance_move_with_its_wires() {
    let pads = "library \"PAD\" {\n  inout \"p\" : i1\n  inout \"q\" : i1\n  inout \"r\" : i1\n}\n";
    let (real, _) = read(&format!("sc.word 1\n{pads}"));
    let half = |cell: &str| {
        format!(
            "{cell}module \"top\" {{\n  inst \"PAD\" \"u\" ()\n  inout \"w\" : i1\n  \
             inout \"v\" : i1\n  attach \"w\" port \"w\" 0..1, pin \"u\" \"r\" 0..1\n  \
             attach \"v\" port \"v\" 0..1, pin \"u\" \"p\" 0..1\n}}\n"
        )
    };
    let few = half("library \"PAD\" {\n  inout \"r\" : i1\n  inout \"p\" : i1\n}\n");
    let (few, _) = read(&format!("sc.word 1\n{few}"));
    let by = (1, by_name(&real, "PAD"));
    let inouts = vec![2, 0];
    let cell = Stand {
        inouts,
        ..stand(by, &[], &[])
    };
    let stands = BTreeMap::from([((0, by_name(&few, "PAD")), cell)]);
    let top = (0, by_name(&few, "top"));
    let (ir, _) = link(&[&few, &real], &[by, top], &stands, |_, r| r).unwrap();
    no_errors(&ir);
    assert_eq!(text(&ir), format!("sc.word 1\n{}", half(pads)));
}

#[test]
fn a_link_gives_each_part_its_region_tags() {
    let (ir, _) = read(
        "sc.word 1\ndp_region #0 \"a\"\nmodule \"m\" {\n  %0 = input \"a\" : i8\n  \
         %1 = not %0 : i8 #0\n  output \"y\" %1\n}\n",
    );
    let (other, _) = read(
        "sc.word 1\ndp_region #0 \"b\"\nmodule \"n\" {\n  %0 = input \"a\" : i8\n  \
         %1 = neg %0 : i8 #0\n  output \"y\" %1\n}\n",
    );
    let m = WModuleId::new(0);
    let tag = |p, r: DpRegionId| DpRegionId::new(r.raw() + 3 + u32::try_from(p).unwrap());
    let (out, _) = link(&[&ir, &other], &[(1, m), (0, m)], &BTreeMap::new(), tag).unwrap();
    let tags: Vec<_> = (0..6).map(|o| out.op_dp_region(OpId::new(o))).collect();
    let tag = |r| Some(DpRegionId::new(r));
    assert_eq!(tags, [None, tag(4), None, None, tag(3), None]);
}

/// A chain of modules that goes from one part to the other at each level needs no stack.
#[test]
fn a_deep_chain_between_two_parts_is_linked() {
    let n = 50_000;
    let mut parts = [WordIr::new(), WordIr::new()];
    let mut copy: Vec<PartModule> = Vec::new();
    let mut stands = BTreeMap::new();
    for k in 0..n {
        let (h, name) = (k % 2, format!("m{k}"));
        let m = parts[h].add_module(&name).unwrap();
        if let Some(below) = copy.last() {
            let callee = parts[h].add_library_module(&format!("m{}", k - 1)).unwrap();
            let (name, args) = ("u", &[][..]);
            let inst = OpSpec::Inst { callee, name, args };
            parts[h].add_op(m, inst, None, None).unwrap();
            stands.insert((h, callee), stand(*below, &[], &[]));
        }
        copy.push((h, m));
    }
    let (ir, _) = link(&[&parts[0], &parts[1]], &copy, &stands, |_, r| r).unwrap();
    assert_eq!(ir.modules().len(), n);
    for o in 0..ir.op_count() {
        assert_eq!(ir.op_attr(OpId::new(o))[0], o);
        assert_eq!(ir.op_module(OpId::new(o)).raw(), o + 1);
    }
}

// ----- size -----

/// A chain of `n` ops in one module and a chain of `n` modules, each of which calls the next:
/// neither needs a stack.
#[test]
fn a_deep_value_is_copied() {
    let n = 100_000;
    let mut ir = WordIr::new();
    let m = ir.add_module("ops").unwrap();
    let i = OpSpec::Input {
        name: "a",
        width: 1,
    };
    let mut op = ir.add_op(m, i, None, None).unwrap();
    for _ in 0..n {
        let v = ValueId::new(ir.op_results(op).start);
        let not = OpSpec::Nary {
            kind: OpKind::Not,
            args: &[v],
        };
        op = ir.add_op(m, not, None, None).unwrap();
    }
    let mut callee = ir.add_module("m0").unwrap();
    for k in 1..n {
        let m = ir.add_module(&format!("m{k}")).unwrap();
        let inst = OpSpec::Inst {
            callee,
            name: "u",
            args: &[],
        };
        ir.add_op(m, inst, None, None).unwrap();
        callee = m;
    }
    assert!(copy(&ir).content_eq(&ir));
}

/// The work follows the modules that are copied, not the source: one call per module of a value
/// reads as many rows as one call for all, and no lookup searches.
#[test]
fn the_work_is_that_of_the_copied_modules() {
    let work = |modules: u32, single: bool| {
        let mut ir = WordIr::new();
        for k in 0..modules {
            let m = ir.add_module(&format!("m{k}")).unwrap();
            let i = OpSpec::Input {
                name: "a",
                width: 1,
            };
            let mut op = ir.add_op(m, i, None, None).unwrap();
            for _ in 0..50 {
                let v = ValueId::new(ir.op_results(op).start);
                let not = OpSpec::Nary {
                    kind: OpKind::Not,
                    args: &[v],
                };
                op = ir.add_op(m, not, None, None).unwrap();
            }
        }
        ir.set_probes(Probes::counting());
        let mut to = WordIr::new();
        if single {
            for m in ir.modules() {
                to.import(&ir, &BTreeMap::from([(m, Take::Copy)]), |r| r)
                    .unwrap();
            }
        } else {
            join(&mut to, &ir);
        }
        assert!(to.content_eq(&ir));
        let p = ir.probes();
        assert_eq!(p.sparse.get(), 0);
        // `content_eq` reads two columns of each row through the probe, once.
        p.rows.get()
    };
    let (one, all) = (work(200, true), work(200, false));
    assert_eq!(one, all);
    assert_eq!(work(400, true), 2 * one);
}

/// The strings of the copy are those that its rows name.
#[test]
fn names_are_interned_by_text() {
    let mut ir = shifted();
    let (leaf, _) = read(&format!("sc.word 1\n{LEAF}"));
    let before = ir.strings.len();
    join(&mut ir, &leaf);
    // "sub", "a", "y" and "io".
    assert_eq!(ir.strings.len(), before + 4);
    let m = by_name(&ir, "sub");
    let names: Vec<&str> = ir
        .ops_of(m)
        .into_iter()
        .map(|o| ir.str(StrId::new(ir.op_attr(o)[0])))
        .collect();
    assert_eq!(names, ["a", "y"]);
}
