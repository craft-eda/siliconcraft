//! Tests of the array type and its ops: the builder, the verifier, the evaluator, the text
//! form, the checkpoint and the stage rules.

#![allow(
    clippy::many_single_char_names,
    clippy::unwrap_used,
    reason = "test code: operands are named a, b, i, v and a failed unwrap is the failure"
)]

use craft_api::diag::Diagnostic;
use craft_db::Db;
use craft_db::tables::DpRegionTable;

use crate::codes::{WRD0101, WRD0102, WRD0141, WRD0142, WRD0143, WRD0206, WRD0208};
use crate::eval::{Evaluator, Val, eval_comb, refines};
use crate::verify::{Stage, VerifyOptions, check_stage, check_undef_single_use, verify};
use crate::{Bits, OpId, OpKind, OpSpec, Pred, Reset, ResetKind, Ty, ValueId, WModuleId, WordIr};

fn val(ir: &WordIr, op: OpId) -> ValueId {
    ValueId::new(ir.op_results(op).start)
}

fn input(ir: &mut WordIr, m: WModuleId, name: &str, width: u32) -> ValueId {
    let op = ir
        .add_op(m, OpSpec::Input { name, width }, None, None)
        .unwrap();
    val(ir, op)
}

fn make(ir: &mut WordIr, m: WModuleId, spec: OpSpec<'_>) -> ValueId {
    let op = ir.add_op(m, spec, None, None).unwrap();
    val(ir, op)
}

fn output(ir: &mut WordIr, m: WModuleId, name: &str, value: ValueId) {
    ir.add_op(m, OpSpec::Output { name, value }, None, None)
        .unwrap();
}

fn err(ir: &mut WordIr, m: WModuleId, spec: OpSpec<'_>) -> Diagnostic {
    ir.add_op(m, spec, None, None).unwrap_err()
}

fn verified(ir: &WordIr) -> Vec<Diagnostic> {
    verify(
        ir,
        &DpRegionTable::default(),
        &VerifyOptions::structural(1000),
    )
    .diags
}

fn bits(width: u32, v: u64) -> Bits {
    Bits::from_u64(width, v).unwrap()
}

/// The text of a design with a module `top` built by `f`, and its parse.
fn parse_text(text: &str) -> Result<WordIr, Vec<Diagnostic>> {
    let mut db = Db::new();
    let mut t = db.begin();
    crate::parse(text, "t.wir", &mut t).map(|(ir, _)| ir)
}

// ----- types -----

#[test]
fn the_stored_type_round_trips_and_its_limits_hold() {
    assert_eq!(Ty::from_stored(8, 0), Some(Ty::Int(8)));
    assert_eq!(Ty::from_stored(8, 4), Some(Ty::Array { len: 2, elem: 4 }));
    assert_eq!(Ty::from_stored(8, 3), None, "the element width must divide");
    assert_eq!(Ty::from_stored(0, 0), None);
    assert_eq!(Ty::from_stored(crate::MAX_WIDTH + 1, 0), None);
    assert_eq!(Ty::array(0, 4), None);
    assert_eq!(Ty::array(4, 0), None);
    assert_eq!(Ty::array(1 << 24, 1).map(Ty::bits), Some(1 << 24));
    assert_eq!(Ty::array((1 << 24) + 1, 1), None);
    assert_eq!(
        Ty::array(u32::MAX, u32::MAX),
        None,
        "the product does not wrap"
    );
    for t in [Ty::Int(5), Ty::Array { len: 3, elem: 7 }] {
        let (w, e) = t.stored();
        assert_eq!(Ty::from_stored(w, e), Some(t));
    }
    assert_eq!(Ty::Array { len: 4, elem: 8 }.to_string(), "!array<4 x i8>");
    assert_eq!(Ty::Int(8).to_string(), "i8");
}

// ----- the builder -----

#[test]
fn the_builder_checks_the_types_of_each_array_op() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 8);
    let b = input(&mut ir, m, "b", 8);
    let c = input(&mut ir, m, "c", 4);
    let i = input(&mut ir, m, "i", 3);
    let arr = make(&mut ir, m, OpSpec::ArrayCreate { args: &[a, b] });
    assert_eq!(ir.value_ty(arr), Ty::Array { len: 2, elem: 8 });
    assert_eq!(ir.value_width(arr), 16);

    // array_create: at least one element, one width, no array element.
    let d = err(&mut ir, m, OpSpec::ArrayCreate { args: &[] });
    assert_eq!(d.code(), WRD0102);
    assert!(d.message.contains("at least 1"), "{}", d.message);
    let d = err(&mut ir, m, OpSpec::ArrayCreate { args: &[a, c] });
    assert_eq!(d.code(), WRD0101);
    assert!(d.message.contains("element widths differ"), "{}", d.message);
    let d = err(&mut ir, m, OpSpec::ArrayCreate { args: &[arr] });
    assert_eq!(d.code(), WRD0142);
    assert!(
        d.message.contains("an element is an array"),
        "{}",
        d.message
    );

    // array_get: an array and an integer index; the result is an element.
    let g = make(&mut ir, m, OpSpec::ArrayGet { a: arr, i });
    assert_eq!(ir.value_ty(g), Ty::Int(8));
    for spec in [
        OpSpec::ArrayGet { a, i },
        OpSpec::ArrayGet { a: arr, i: arr },
    ] {
        let d = err(&mut ir, m, spec);
        assert_eq!(d.code(), WRD0101);
        assert!(
            d.message.contains("array and an integer index"),
            "{}",
            d.message
        );
    }

    // array_inject: the element has the element width.
    let n = make(&mut ir, m, OpSpec::ArrayInject { a: arr, i, v: a });
    assert_eq!(ir.value_ty(n), ir.value_ty(arr));
    let d = err(&mut ir, m, OpSpec::ArrayInject { a: arr, i, v: c });
    assert_eq!(d.code(), WRD0101);
    assert!(d.message.contains("word.array_inject"), "{}", d.message);

    // bitcast: the same number of bits.
    let flat = make(
        &mut ir,
        m,
        OpSpec::Bitcast {
            a: arr,
            to: Ty::Int(16),
        },
    );
    assert_eq!(ir.value_ty(flat), Ty::Int(16));
    let back = make(
        &mut ir,
        m,
        OpSpec::Bitcast {
            a: flat,
            to: Ty::array(4, 4).unwrap(),
        },
    );
    assert_eq!(ir.value_ty(back), Ty::Array { len: 4, elem: 4 });
    let d = err(
        &mut ir,
        m,
        OpSpec::Bitcast {
            a: arr,
            to: Ty::Int(15),
        },
    );
    assert_eq!(d.code(), WRD0101);
    assert!(d.message.contains("16 bits"), "{}", d.message);
}

#[test]
fn freeze_constants_and_integer_only_ops_in_the_builder() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 8);
    let b = input(&mut ir, m, "b", 8);
    let arr = make(&mut ir, m, OpSpec::ArrayCreate { args: &[a, b] });
    // freeze keeps the type, of an integer and of an array.
    let f = make(&mut ir, m, OpSpec::Freeze { a: arr });
    assert_eq!(ir.value_ty(f), ir.value_ty(arr));
    let f = make(&mut ir, m, OpSpec::Freeze { a });
    assert_eq!(ir.value_ty(f), Ty::Int(8));

    // A constant of array type.
    let k = make(
        &mut ir,
        m,
        OpSpec::ConstArray {
            bits: &bits(16, 0x1234),
            elem: 8,
        },
    );
    assert_eq!(ir.value_ty(k), Ty::Array { len: 2, elem: 8 });
    let d = err(
        &mut ir,
        m,
        OpSpec::ConstArray {
            bits: &bits(16, 0),
            elem: 5,
        },
    );
    assert_eq!(d.code(), WRD0143);
    // An integer constant is not an array: one element width of the whole width is.
    let one = make(
        &mut ir,
        m,
        OpSpec::ConstArray {
            bits: &bits(16, 0),
            elem: 16,
        },
    );
    assert_eq!(ir.value_ty(one), Ty::Array { len: 1, elem: 16 });

    // Every other op reads integers only, and an array is no port.
    let d = err(
        &mut ir,
        m,
        OpSpec::Nary {
            kind: OpKind::Not,
            args: &[arr],
        },
    );
    assert_eq!(d.code(), WRD0142);
    assert!(d.message.contains("integers only"), "{}", d.message);
    let d = err(
        &mut ir,
        m,
        OpSpec::Output {
            name: "o",
            value: arr,
        },
    );
    assert_eq!(d.code(), WRD0142);
    let d = err(
        &mut ir,
        m,
        OpSpec::Icmp {
            pred: Pred::Eq,
            a: arr,
            b: arr,
        },
    );
    assert_eq!(d.code(), WRD0142);
    let d = err(
        &mut ir,
        m,
        OpSpec::Extract {
            a: arr,
            low: 0,
            width: 4,
        },
    );
    assert_eq!(d.code(), WRD0142);
}

#[test]
fn mux_and_reg_take_arrays_of_one_type() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let s = input(&mut ir, m, "s", 1);
    let a = input(&mut ir, m, "a", 8);
    let b = input(&mut ir, m, "b", 8);
    let two_by_8 = make(&mut ir, m, OpSpec::ArrayCreate { args: &[a, b] });
    let other = make(&mut ir, m, OpSpec::ArrayCreate { args: &[b, a] });
    let flat = make(
        &mut ir,
        m,
        OpSpec::Nary {
            kind: OpKind::Concat,
            args: &[a, b],
        },
    );
    let four_by_4 = make(
        &mut ir,
        m,
        OpSpec::Bitcast {
            a: flat,
            to: Ty::array(4, 4).unwrap(),
        },
    );
    let mux = make(
        &mut ir,
        m,
        OpSpec::Mux {
            sel: s,
            t: two_by_8,
            f: other,
        },
    );
    assert_eq!(ir.value_ty(mux), Ty::Array { len: 2, elem: 8 });
    // The same 16 bits in another type is not the same type.
    let d = err(
        &mut ir,
        m,
        OpSpec::Mux {
            sel: s,
            t: two_by_8,
            f: four_by_4,
        },
    );
    assert_eq!(d.code(), WRD0101);
    assert!(d.message.contains("data have types"), "{}", d.message);
    let d = err(
        &mut ir,
        m,
        OpSpec::Mux {
            sel: s,
            t: two_by_8,
            f: flat,
        },
    );
    assert_eq!(d.code(), WRD0101);
}

#[test]
fn reg_takes_an_array_and_a_reset_value_of_its_type() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let s = input(&mut ir, m, "s", 1);
    let a = input(&mut ir, m, "a", 8);
    let b = input(&mut ir, m, "b", 8);
    let mux = make(&mut ir, m, OpSpec::ArrayCreate { args: &[a, b] });
    let flat = make(
        &mut ir,
        m,
        OpSpec::Nary {
            kind: OpKind::Concat,
            args: &[a, b],
        },
    );
    let k = make(
        &mut ir,
        m,
        OpSpec::ConstArray {
            bits: &bits(16, 7),
            elem: 8,
        },
    );
    let reg = make(
        &mut ir,
        m,
        OpSpec::Reg {
            name: "q[15:0]",
            clk,
            d: mux,
            en: None,
            reset: Some(Reset {
                kind: ResetKind::Async,
                signal: s,
                value: k,
            }),
        },
    );
    assert_eq!(ir.value_ty(reg), Ty::Array { len: 2, elem: 8 });
    // The reset value has the type of the data.
    let wrong = make(
        &mut ir,
        m,
        OpSpec::ConstArray {
            bits: &bits(16, 7),
            elem: 4,
        },
    );
    let d = err(
        &mut ir,
        m,
        OpSpec::Reg {
            name: "r[15:0]",
            clk,
            d: mux,
            en: None,
            reset: Some(Reset {
                kind: ResetKind::Sync,
                signal: s,
                value: wrong,
            }),
        },
    );
    assert_eq!(d.code(), WRD0101);
    assert!(d.message.contains("reset value has type"), "{}", d.message);
    // The data of a register of 16 bits as an integer is not the array type either.
    let int_reg = make(
        &mut ir,
        m,
        OpSpec::Reg {
            name: "w[15:0]",
            clk,
            d: flat,
            en: None,
            reset: None,
        },
    );
    assert_eq!(ir.value_ty(int_reg), Ty::Int(16));
}

#[test]
fn set_arg_and_replace_uses_compare_types() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let s = input(&mut ir, m, "s", 1);
    let a = input(&mut ir, m, "a", 8);
    let b = input(&mut ir, m, "b", 8);
    let two_by_8 = make(&mut ir, m, OpSpec::ArrayCreate { args: &[a, b] });
    let other = make(&mut ir, m, OpSpec::ArrayCreate { args: &[b, a] });
    let flat = make(
        &mut ir,
        m,
        OpSpec::Nary {
            kind: OpKind::Concat,
            args: &[a, b],
        },
    );
    let four_by_4 = make(
        &mut ir,
        m,
        OpSpec::Bitcast {
            a: flat,
            to: Ty::array(4, 4).unwrap(),
        },
    );
    let mux = make(
        &mut ir,
        m,
        OpSpec::Mux {
            sel: s,
            t: two_by_8,
            f: other,
        },
    );
    // set_arg and replace_uses compare types, not only widths.
    let mux_op = ir.value_op(mux);
    let d = ir.set_arg(mux_op, 1, flat).unwrap_err();
    assert_eq!(d.code(), WRD0101);
    assert!(d.message.contains("type"), "{}", d.message);
    let d = ir.replace_uses(two_by_8, four_by_4).unwrap_err();
    assert_eq!(d.code(), WRD0101);
    let d = ir
        .replace_uses_map(&[(two_by_8, flat)].into_iter().collect())
        .unwrap_err();
    assert_eq!(d.code(), WRD0101);
    ir.replace_uses(two_by_8, other).unwrap();
}

// ----- the verifier -----

/// A module that holds every array op and a reader of each array.
fn all_array_ops() -> (WordIr, WModuleId) {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 4);
    let b = input(&mut ir, m, "b", 4);
    let i = input(&mut ir, m, "i", 2);
    let arr = make(&mut ir, m, OpSpec::ArrayCreate { args: &[a, b] });
    let inj = make(&mut ir, m, OpSpec::ArrayInject { a: arr, i, v: a });
    let g = make(&mut ir, m, OpSpec::ArrayGet { a: inj, i });
    let flat = make(
        &mut ir,
        m,
        OpSpec::Bitcast {
            a: inj,
            to: Ty::Int(8),
        },
    );
    let f = make(&mut ir, m, OpSpec::Freeze { a: g });
    output(&mut ir, m, "g", g);
    output(&mut ir, m, "flat", flat);
    output(&mut ir, m, "f", f);
    (ir, m)
}

#[test]
fn a_built_module_passes_the_verifier() {
    let (ir, _) = all_array_ops();
    assert_eq!(verified(&ir), Vec::<Diagnostic>::new());
}

/// Breaks the result type of `op` in the columns, as a damaged file would, and returns the
/// diagnostics of the verifier.
fn broken(mut ir: WordIr, op: OpId, width: u32, elem: u32) -> Vec<Diagnostic> {
    let v = val(&ir, op);
    ir.values_width.set(v.raw(), width);
    ir.values_elem.set(v.raw(), elem);
    verified(&ir)
}

#[test]
fn the_verifier_checks_each_array_rule() {
    let (ir, _) = all_array_ops();
    let find = |kind: OpKind| {
        (0..ir.op_count())
            .map(OpId::new)
            .find(|o| ir.op_kind(*o) == kind)
            .unwrap()
    };
    let msgs = |d: &[Diagnostic]| {
        d.iter()
            .map(|d| format!("{} {}", d.code().as_str(), d.message))
            .collect::<Vec<_>>()
            .join("\n")
    };
    // array_create: the element width is the operand width.
    let d = broken(ir.clone(), find(OpKind::ArrayCreate), 8, 2);
    assert!(
        msgs(&d).contains("WRD0101 word.array_create: element widths"),
        "{}",
        msgs(&d)
    );
    // array_get: the result is an element, not an array.
    let d = broken(ir.clone(), find(OpKind::ArrayGet), 4, 4);
    assert!(
        msgs(&d).contains(
            "WRD0142 word.array_get: the result is an array, and this op makes integers only"
        ),
        "{}",
        msgs(&d)
    );
    // array_get: the result width is the element width.
    let d = broken(ir.clone(), find(OpKind::ArrayGet), 8, 0);
    assert!(msgs(&d).contains("word.array_get"), "{}", msgs(&d));
    // array_inject: the result has the type of the array.
    let d = broken(ir.clone(), find(OpKind::ArrayInject), 8, 2);
    assert!(
        msgs(&d).contains("WRD0101 word.array_inject"),
        "{}",
        msgs(&d)
    );
    // bitcast: the same bits.
    let d = broken(ir.clone(), find(OpKind::Bitcast), 7, 0);
    assert!(
        msgs(&d).contains("WRD0101 word.bitcast: the operand has 8 bits, the result 7"),
        "{}",
        msgs(&d)
    );
    // freeze: the same type.
    let d = broken(ir.clone(), find(OpKind::Freeze), 4, 2);
    assert!(msgs(&d).contains("WRD0101 word.freeze"), "{}", msgs(&d));
    // An element width that does not divide the width.
    let d = broken(ir.clone(), find(OpKind::Bitcast), 8, 3);
    assert!(msgs(&d).contains("does not divide"), "{}", msgs(&d));
    // An integer op that makes an array, and one that reads one.
    let mut c = ir.clone();
    let m = c.modules()[0];
    let a = ValueId::new(0);
    let not = c
        .add_op(
            m,
            OpSpec::Nary {
                kind: OpKind::Not,
                args: &[a],
            },
            None,
            None,
        )
        .unwrap();
    let d = broken(c.clone(), not, 4, 2);
    assert!(
        msgs(&d).contains("the result is an array, and this op makes integers only"),
        "{}",
        msgs(&d)
    );
    // An operand that is an array: point the `not` at the array value.
    let arr = val(&c, find(OpKind::ArrayCreate));
    let [start, _] = *c.ops_args.get(not.raw());
    c.args_value.set(start, arr.raw());
    let d = verified(&c);
    assert!(
        msgs(&d).contains("an operand is an array, and this op reads integers only"),
        "{}",
        msgs(&d)
    );
}

// ----- the evaluator -----

fn eval_one(ir: &WordIr, m: WModuleId, free: &[(ValueId, Bits)], v: ValueId) -> Val {
    let all = eval_comb(ir, m, free).unwrap();
    all.into_iter().find(|(x, _)| *x == v).unwrap().1
}

fn bits_of(v: &Val) -> u64 {
    u64::from(v.bits.words()[0]) | v.bits.words().get(1).map_or(0, |w| u64::from(*w) << 32)
}

fn known(v: &Val) -> bool {
    v.is_known()
}

#[test]
fn array_ops_follow_the_semantics_for_every_index() {
    // An array of 3 elements of 2 bits, so that indexes 3 to 7 are past the end and a power of
    // two bound does not hide the count; the index has 3 bits.
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let x = input(&mut ir, m, "x", 6);
    let i = input(&mut ir, m, "i", 3);
    let e = input(&mut ir, m, "e", 2);
    let arr = make(
        &mut ir,
        m,
        OpSpec::Bitcast {
            a: x,
            to: Ty::array(3, 2).unwrap(),
        },
    );
    let get = make(&mut ir, m, OpSpec::ArrayGet { a: arr, i });
    let inj = make(&mut ir, m, OpSpec::ArrayInject { a: arr, i, v: e });
    let back = make(
        &mut ir,
        m,
        OpSpec::Bitcast {
            a: inj,
            to: Ty::Int(6),
        },
    );
    for xv in 0..64u64 {
        for iv in 0..8u64 {
            for ev in 0..4u64 {
                let free = [(x, bits(6, xv)), (i, bits(3, iv)), (e, bits(2, ev))];
                let g = eval_one(&ir, m, &free, get);
                let n = eval_one(&ir, m, &free, back);
                let elem = |k: u64| (xv >> (2 * k)) & 3;
                if iv < 3 {
                    assert!(known(&g), "x={xv} i={iv}");
                    assert_eq!(bits_of(&g), elem(iv), "get x={xv:#x} i={iv}");
                    let want = (xv & !(3 << (2 * iv))) | (ev << (2 * iv));
                    assert!(known(&n));
                    assert_eq!(bits_of(&n), want, "inject x={xv:#x} i={iv} e={ev}");
                } else {
                    // Past the end: get is a free value, inject changes nothing.
                    assert_eq!(g.care.words()[0], 0, "get past the end x={xv} i={iv}");
                    assert!(known(&n));
                    assert_eq!(bits_of(&n), xv, "inject past the end x={xv} i={iv}");
                }
            }
        }
    }
}

#[test]
fn an_index_that_is_not_defined_gives_an_unknown_element() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let x = input(&mut ir, m, "x", 4);
    let z = input(&mut ir, m, "z", 2);
    let e = input(&mut ir, m, "e", 2);
    let arr = make(
        &mut ir,
        m,
        OpSpec::Bitcast {
            a: x,
            to: Ty::array(2, 2).unwrap(),
        },
    );
    // The quotient by zero is free: an index with no defined bit.
    let free = make(
        &mut ir,
        m,
        OpSpec::Nary {
            kind: OpKind::DivU,
            args: &[z, z],
        },
    );
    let free1 = make(
        &mut ir,
        m,
        OpSpec::Extract {
            a: free,
            low: 0,
            width: 1,
        },
    );
    let get = make(&mut ir, m, OpSpec::ArrayGet { a: arr, i: free1 });
    let inj = make(
        &mut ir,
        m,
        OpSpec::ArrayInject {
            a: arr,
            i: free1,
            v: e,
        },
    );
    let back = make(
        &mut ir,
        m,
        OpSpec::Bitcast {
            a: inj,
            to: Ty::Int(4),
        },
    );
    // A defined array and element that agree: the injected array is defined where both are.
    let free_in = [(x, bits(4, 0b0110)), (z, bits(2, 0)), (e, bits(2, 0b10))];
    let g = eval_one(&ir, m, &free_in, get);
    assert_eq!(g.care.words()[0], 0, "an unknown index reads no element");
    let n = eval_one(&ir, m, &free_in, back);
    // Element 0 is 0b10 and element 1 is 0b01: the injected 0b10 equals element 0 only.
    assert_eq!(n.care.words()[0], 0b0011);
    assert_eq!(n.bits.words()[0], 0b0010);
    // The result refines no defined value on the bits it leaves open.
    assert!(refines(&n, &n));
    let defined = Val::known(bits(4, 0b0110));
    assert!(
        !refines(&defined, &n),
        "an unknown bit does not refine a defined one"
    );
}

#[test]
fn create_places_element_zero_in_the_low_bits_and_a_constant_array_reads_the_same() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 4);
    let b = input(&mut ir, m, "b", 4);
    let c = input(&mut ir, m, "c", 4);
    let arr = make(&mut ir, m, OpSpec::ArrayCreate { args: &[a, b, c] });
    let flat = make(
        &mut ir,
        m,
        OpSpec::Bitcast {
            a: arr,
            to: Ty::Int(12),
        },
    );
    let k = make(
        &mut ir,
        m,
        OpSpec::ConstArray {
            bits: &bits(12, 0xcba),
            elem: 4,
        },
    );
    let kflat = make(
        &mut ir,
        m,
        OpSpec::Bitcast {
            a: k,
            to: Ty::Int(12),
        },
    );
    let free = [(a, bits(4, 0xa)), (b, bits(4, 0xb)), (c, bits(4, 0xc))];
    assert_eq!(bits_of(&eval_one(&ir, m, &free, flat)), 0xcba);
    assert_eq!(bits_of(&eval_one(&ir, m, &free, kflat)), 0xcba);
}

#[test]
fn freeze_and_mux_and_reg_of_arrays_keep_bits_and_care() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let s = input(&mut ir, m, "s", 1);
    let x = input(&mut ir, m, "x", 4);
    let y = input(&mut ir, m, "y", 4);
    let ax = make(
        &mut ir,
        m,
        OpSpec::Bitcast {
            a: x,
            to: Ty::array(2, 2).unwrap(),
        },
    );
    let ay = make(
        &mut ir,
        m,
        OpSpec::Bitcast {
            a: y,
            to: Ty::array(2, 2).unwrap(),
        },
    );
    let mux = make(
        &mut ir,
        m,
        OpSpec::Mux {
            sel: s,
            t: ax,
            f: ay,
        },
    );
    let fr = make(&mut ir, m, OpSpec::Freeze { a: mux });
    let flat = make(
        &mut ir,
        m,
        OpSpec::Bitcast {
            a: fr,
            to: Ty::Int(4),
        },
    );
    let reg = make(
        &mut ir,
        m,
        OpSpec::Reg {
            name: "q[3:0]",
            clk,
            d: fr,
            en: None,
            reset: None,
        },
    );
    let q = make(
        &mut ir,
        m,
        OpSpec::Bitcast {
            a: reg,
            to: Ty::Int(4),
        },
    );
    let free = [
        (clk, bits(1, 0)),
        (s, bits(1, 1)),
        (x, bits(4, 0b1001)),
        (y, bits(4, 0b0110)),
        (reg, bits(4, 0b0011)),
    ];
    assert_eq!(bits_of(&eval_one(&ir, m, &free, flat)), 0b1001);
    assert_eq!(bits_of(&eval_one(&ir, m, &free, q)), 0b0011);
    let all = eval_comb(&ir, m, &free).unwrap();
    let vals: Vec<(ValueId, Val)> = all;
    let next = crate::reg_next(&ir, ir.value_op(reg), &vals).unwrap();
    assert_eq!(next.bits.words()[0], 0b1001);
    // The select is the other value: the data follow it.
    let free = [
        (clk, bits(1, 0)),
        (s, bits(1, 0)),
        (x, bits(4, 0b1001)),
        (y, bits(4, 0b0110)),
        (reg, bits(4, 0)),
    ];
    assert_eq!(bits_of(&eval_one(&ir, m, &free, flat)), 0b0110);
    // An array of free bits stays free through freeze (the care mask cannot say that two
    // readers see one value).
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let u = make(&mut ir, m, OpSpec::Undef { width: 4 });
    let au = make(
        &mut ir,
        m,
        OpSpec::Bitcast {
            a: u,
            to: Ty::array(4, 1).unwrap(),
        },
    );
    let fu = make(&mut ir, m, OpSpec::Freeze { a: au });
    let v = eval_one(&ir, m, &[], fu);
    assert_eq!(v.care.words()[0], 0);
}

#[test]
fn the_evaluator_takes_a_module_of_arrays_prepared_once() {
    let (ir, m) = all_array_ops();
    let ev = Evaluator::new(&ir, m).unwrap();
    let sources: Vec<ValueId> = (0..3).map(ValueId::new).collect();
    let free = vec![
        (sources[0], bits(4, 0x3)),
        (sources[1], bits(4, 0x9)),
        (sources[2], bits(2, 1)),
    ];
    let out = ev.eval(&free).unwrap();
    // inject element 1 := a (3): array [3, 3]; flat 0x33; get 3.
    let flat = out
        .iter()
        .find(|(v, _)| ir.op_kind(ir.value_op(*v)) == OpKind::Bitcast)
        .unwrap();
    assert_eq!(bits_of(&flat.1), 0x33);
}

// ----- the text form -----

const ARRAYS: &str = r#"sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "i" : i2
  %2 = array_create %0, %0, %0 : !array<3 x i4>
  %3 = array_get %2, %1 : i4
  %4 = array_inject %2, %1, %0 : !array<3 x i4>
  %5 = bitcast %4 : i12
  %6 = const 0xfff : !array<3 x i4>
  %7 = freeze %6 : !array<3 x i4>
  %8 = array_get %7, %1 : i4
  %9 = const 0x5 : !array<1 x i4>
  %10 = array_get %9, %1 : i4
  output "g" %3
  output "flat" %5
  output "k" %8
  output "one" %10
}
"#;

#[test]
fn the_text_form_of_arrays_round_trips() {
    let ir = parse_text(ARRAYS).unwrap();
    let db = Db::new();
    let again = crate::print(&ir, &db.snapshot().design);
    assert_eq!(again, ARRAYS);
    let ty = |n: u32| ir.value_ty(ValueId::new(n));
    assert_eq!(ty(2), Ty::Array { len: 3, elem: 4 });
    assert_eq!(ty(5), Ty::Int(12));
    assert_eq!(ty(6), Ty::Array { len: 3, elem: 4 });
    assert_eq!(ty(9), Ty::Array { len: 1, elem: 4 });
    assert_eq!(verified(&ir), Vec::<Diagnostic>::new());
}

#[test]
fn the_reader_refuses_a_bad_array_type_without_building_it() {
    let head = "sc.word 1\nmodule \"top\" {\n";
    let line = |ty: &str| format!("{head}  %0 = input \"a\" : i4\n  %1 = bitcast %0 : {ty}\n}}\n");
    // Sizes: no element, no width, more than the limit, and numbers that would overflow a
    // product or an allocation if they were used before they were checked.
    for (ty, want) in [
        ("!array<0 x i4>", WRD0208),
        ("!array<4 x i0>", WRD0206),
        ("!array<16777217 x i1>", WRD0208),
        ("!array<4294967295 x i1>", WRD0208),
        ("!array<4294967295 x i4294967295>", WRD0206),
        ("!array<4096 x i8192>", WRD0208),
    ] {
        let d = parse_text(&line(ty)).unwrap_err();
        assert!(!d.is_empty(), "{ty}");
        assert!(
            d.iter().all(|d| d.code() == want),
            "{ty}: {:?}",
            d.iter().map(|d| d.code().as_str()).collect::<Vec<_>>()
        );
    }
    // The syntax: each piece of the type is required, and the layout is the canonical one.
    for ty in [
        "!array",
        "!array<4>",
        "!array<4 i8>",
        "!array<4 x 8>",
        "!array<4 x i8",
        "!arrays<4 x i8>",
        "!<4 x i8>",
        "array<4 x i4>",
        "!array<4 x !array<2 x i4>>",
        "!array< 4 x i4>",
        "!array<4 x i4 >",
        "!array<4  x i4>",
        "! array<4 x i4>",
        "!array <4 x i4>",
        "!array<04 x i4>",
        "!array<4 x i04>",
    ] {
        let d = parse_text(&line(ty)).unwrap_err();
        assert!(!d.is_empty(), "{ty}");
        assert!(
            d.iter().all(|d| d.code().as_str() == "WRD0201"),
            "{ty}: {d:?}"
        );
    }
    // The largest accepted array is read without a large allocation per element.
    let big = format!("{head}  %0 = const 0x0 : !array<16777216 x i1>\n}}\n");
    assert!(parse_text(&big).is_ok());
    // A type of the right form on an op that reads integers only is the verifier's error.
    let d = parse_text(&format!(
        "{head}  %0 = input \"a\" : i4\n  %1 = bitcast %0 : !array<4 x i1>\n  %2 = not %1 : !array<4 x i1>\n}}\n"
    ))
    .unwrap_err();
    assert!(d.iter().any(|d| d.code() == WRD0142), "{d:?}");
    // A port of array type is refused.
    let d = parse_text(&format!("{head}  %0 = input \"a\" : !array<4 x i1>\n}}\n")).unwrap_err();
    assert!(d.iter().any(|d| d.code() == WRD0142), "{d:?}");
    // inout ports have integer types.
    let d = parse_text(&format!("{head}  inout \"p\" : !array<4 x i1>\n}}\n")).unwrap_err();
    assert_eq!(d.len(), 1, "{d:?}");
}

#[test]
fn a_constant_of_array_type_must_fit_all_its_bits() {
    let src = "sc.word 1\nmodule \"top\" {\n  %0 = const 0x100 : !array<2 x i4>\n}\n";
    let d = parse_text(src).unwrap_err();
    assert!(d.iter().any(|d| d.code().as_str() == "WRD0115"), "{d:?}");
}

#[test]
fn array_ops_with_the_wrong_operand_count_are_wrd0102() {
    let head = "sc.word 1\nmodule \"top\" {\n  %0 = input \"a\" : i4\n  %1 = bitcast %0 : !array<2 x i2>\n";
    for (op, ty) in [
        ("array_get %1", "i2"),
        ("array_get %1, %0, %0", "i2"),
        ("array_inject %1, %0", "!array<2 x i2>"),
        ("freeze %0, %0", "i4"),
        ("bitcast %0, %0", "i4"),
    ] {
        let d = parse_text(&format!("{head}  %2 = {op} : {ty}\n}}\n")).unwrap_err();
        assert!(d.iter().any(|d| d.code() == WRD0102), "{op}: {d:?}");
    }
}

// ----- the checkpoint -----

#[test]
fn arrays_survive_the_checkpoint() {
    use crate::tests::{db_with, registry, write_db};
    use craft_db::checkpoint::read_owned;
    use std::sync::Arc;
    let ir = parse_text(ARRAYS).unwrap();
    let db = db_with(vec![Arc::new(ir.clone())], 0);
    let dir = tempfile::tempdir().unwrap();
    let w = write_db(&db, &dir.path().join("a"));
    let (back, _) = read_owned(&w.file, &registry()).unwrap();
    let snap = back.snapshot();
    let got = snap.design.ext::<WordIr>(&crate::WORD).unwrap();
    assert!(ir.content_eq(got));
    assert_eq!(got.value_ty(ValueId::new(2)), Ty::Array { len: 3, elem: 4 });
}

// ----- the stage rules -----

fn stage_codes(ir: &WordIr, stage: Stage) -> Vec<(String, String)> {
    check_stage(ir, stage)
        .into_iter()
        .map(|d| (d.code().as_str().to_owned(), d.message))
        .collect()
}

#[test]
fn the_rules_of_each_stage() {
    // Legal after sroa: an array that only an array_get reads, made by array_create, a
    // constant or a bitcast.
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 4);
    let i = input(&mut ir, m, "i", 2);
    let c = make(&mut ir, m, OpSpec::ArrayCreate { args: &[a, a] });
    let k = make(
        &mut ir,
        m,
        OpSpec::ConstArray {
            bits: &bits(8, 0x12),
            elem: 4,
        },
    );
    let f = make(
        &mut ir,
        m,
        OpSpec::Bitcast {
            a,
            to: Ty::array(2, 2).unwrap(),
        },
    );
    for arr in [c, k, f] {
        let g = make(&mut ir, m, OpSpec::ArrayGet { a: arr, i });
        output(&mut ir, m, &format!("o{}", arr.raw()), g);
    }
    assert_eq!(stage_codes(&ir, Stage::Sroa), vec![]);
    // Illegal after the expand passes: every array op and type.
    let at_expand = stage_codes(&ir, Stage::Expand);
    assert_eq!(at_expand.len(), 6, "{at_expand:?}");
    assert!(at_expand.iter().all(|(c, _)| c == "WRD0140"));
    assert!(
        at_expand
            .iter()
            .any(|(_, m)| m.contains("word.array_create") && m.contains("array op"))
    );
    assert!(
        at_expand
            .iter()
            .any(|(_, m)| m.contains("word.const") && m.contains("array type"))
    );
    assert!(at_expand.iter().any(|(_, m)| m.contains("word.bitcast")));
}

#[test]
fn each_rule_of_the_sroa_stage_and_the_others() {
    // Each rule of sroa on its own.
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let a = input(&mut ir, m, "a", 4);
    let i = input(&mut ir, m, "i", 2);
    let arr = make(&mut ir, m, OpSpec::ArrayCreate { args: &[a, a] });
    // array_inject
    let inj = make(&mut ir, m, OpSpec::ArrayInject { a: arr, i, v: a });
    let g = make(&mut ir, m, OpSpec::ArrayGet { a: inj, i });
    output(&mut ir, m, "g", g);
    let r = stage_codes(&ir, Stage::Sroa);
    assert!(
        r.iter()
            .any(|(_, m)| m.contains("word.array_inject") && m.contains("not legal")),
        "{r:?}"
    );
    // reg of array type
    let reg = make(
        &mut ir,
        m,
        OpSpec::Reg {
            name: "q[7:0]",
            clk,
            d: arr,
            en: None,
            reset: None,
        },
    );
    let g2 = make(&mut ir, m, OpSpec::ArrayGet { a: reg, i });
    output(&mut ir, m, "g2", g2);
    let r = stage_codes(&ir, Stage::Sroa);
    assert!(
        r.iter()
            .any(|(_, m)| m.contains("word.reg") && m.contains("array type")),
        "{r:?}"
    );
    // an array that is read by something else than an array_get
    let flat = make(
        &mut ir,
        m,
        OpSpec::Bitcast {
            a: arr,
            to: Ty::Int(8),
        },
    );
    output(&mut ir, m, "flat", flat);
    let r = stage_codes(&ir, Stage::Sroa);
    assert!(
        r.iter()
            .any(|(_, m)| m.contains("word.array_create")
                && m.contains("other than the array operand")),
        "{r:?}"
    );
    // an array that is made by another op: a mux
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let s = input(&mut ir, m, "s", 1);
    let a = input(&mut ir, m, "a", 4);
    let i = input(&mut ir, m, "i", 2);
    let x = make(&mut ir, m, OpSpec::ArrayCreate { args: &[a, a] });
    let mux = make(&mut ir, m, OpSpec::Mux { sel: s, t: x, f: x });
    let g = make(&mut ir, m, OpSpec::ArrayGet { a: mux, i });
    output(&mut ir, m, "g", g);
    let r = stage_codes(&ir, Stage::Sroa);
    assert!(
        r.iter()
            .any(|(_, m)| m.contains("word.mux") && m.contains("made by")),
        "{r:?}"
    );
    // The stage rule of an integer module: nothing.
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 4);
    let b = make(&mut ir, m, OpSpec::Bitcast { a, to: Ty::Int(4) });
    output(&mut ir, m, "b", b);
    assert_eq!(stage_codes(&ir, Stage::Sroa), vec![]);
    assert_eq!(
        stage_codes(&ir, Stage::Expand),
        vec![],
        "a bitcast of integers is legal"
    );
    assert_eq!(stage_codes(&ir, Stage::RefineUndef), vec![]);
    // refine_undef: no undef, no freeze.
    let u = make(&mut ir, m, OpSpec::Undef { width: 4 });
    let f = make(&mut ir, m, OpSpec::Freeze { a: u });
    output(&mut ir, m, "f", f);
    let r = stage_codes(&ir, Stage::RefineUndef);
    assert_eq!(r.len(), 2, "{r:?}");
    assert!(
        r.iter()
            .any(|(_, m)| m.contains("word.undef") && m.contains("refine_undef"))
    );
    assert!(r.iter().any(|(_, m)| m.contains("word.freeze")));
    // A killed op is not checked.
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let u = make(&mut ir, m, OpSpec::Undef { width: 4 });
    let f = make(&mut ir, m, OpSpec::Freeze { a: u });
    assert_eq!(stage_codes(&ir, Stage::RefineUndef).len(), 2);
    ir.kill_ops(&[ir.value_op(f), ir.value_op(u)]).unwrap();
    assert_eq!(stage_codes(&ir, Stage::RefineUndef), vec![]);
}

#[test]
fn a_undef_is_read_by_exactly_one_operand() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 4);
    let u = make(&mut ir, m, OpSpec::Undef { width: 4 });
    // No use.
    let r = check_undef_single_use(&ir);
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].code(), WRD0141);
    assert!(r[0].message.contains("0 uses"), "{}", r[0].message);
    // One use.
    let x = make(
        &mut ir,
        m,
        OpSpec::Nary {
            kind: OpKind::Xor,
            args: &[a, u],
        },
    );
    output(&mut ir, m, "x", x);
    assert_eq!(check_undef_single_use(&ir), vec![]);
    // Two uses, also by one op: the same operand twice is two uses.
    let y = make(
        &mut ir,
        m,
        OpSpec::Nary {
            kind: OpKind::And,
            args: &[u, a],
        },
    );
    output(&mut ir, m, "y", y);
    let r = check_undef_single_use(&ir);
    assert_eq!(r.len(), 1);
    assert!(r[0].message.contains("2 uses"), "{}", r[0].message);
    let z = make(&mut ir, m, OpSpec::Undef { width: 4 });
    let w = make(
        &mut ir,
        m,
        OpSpec::Nary {
            kind: OpKind::Add,
            args: &[z, z],
        },
    );
    output(&mut ir, m, "w", w);
    assert_eq!(check_undef_single_use(&ir).len(), 2);
}

#[test]
fn a_type_that_does_not_fit_its_op_is_a_verifier_error() {
    let head = "sc.word 1\nmodule \"top\" {\n  %0 = input \"a\" : i4\n  %1 = input \"c\" : i1\n";
    let codes = |tail: &str| -> Vec<String> {
        parse_text(&format!("{head}{tail}}}\n"))
            .unwrap_err()
            .iter()
            .map(|d| d.code().as_str().to_owned())
            .collect()
    };
    // A mux whose result is an array of one element and whose data are integers.
    assert_eq!(
        codes("  %2 = mux %1, %0, %0 : !array<1 x i4>\n"),
        ["WRD0101"]
    );
    // An array of one bit as the select of a mux, and as the clock, enable and reset of a reg.
    let arr = "  %2 = bitcast %1 : !array<1 x i1>\n";
    assert_eq!(
        codes(&format!("{arr}  %3 = mux %2, %0, %0 : i4\n")),
        ["WRD0142"]
    );
    for tail in [
        "  %3 = reg \"q[3:0]\" %2, %0 : i4\n",
        "  %3 = reg \"q[3:0]\" %1, %0 en %2 : i4\n",
        "  %3 = reg \"q[3:0]\" %1, %0 rst sync %2, %0 : i4\n",
    ] {
        assert_eq!(codes(&format!("{arr}{tail}")), ["WRD0142"], "{tail}");
    }
    // The builder refuses the same.
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 4);
    let c = input(&mut ir, m, "c", 1);
    let one = make(
        &mut ir,
        m,
        OpSpec::Bitcast {
            a: c,
            to: Ty::array(1, 1).unwrap(),
        },
    );
    assert_eq!(
        err(
            &mut ir,
            m,
            OpSpec::Mux {
                sel: one,
                t: a,
                f: a
            }
        )
        .code(),
        WRD0142
    );
    for (clk, en) in [(one, None), (c, Some(one))] {
        let d = err(
            &mut ir,
            m,
            OpSpec::Reg {
                name: "q[3:0]",
                clk,
                d: a,
                en,
                reset: None,
            },
        );
        assert_eq!(d.code(), WRD0142);
    }
    let d = err(
        &mut ir,
        m,
        OpSpec::Reg {
            name: "q[3:0]",
            clk: c,
            d: a,
            en: None,
            reset: Some(Reset {
                kind: ResetKind::Sync,
                signal: one,
                value: a,
            }),
        },
    );
    assert_eq!(d.code(), WRD0142);
    // A type built by hand with no element, or with a product that wraps, is not a type.
    for to in [
        Ty::Array { len: 0, elem: 4 },
        Ty::Array {
            len: 1 << 20,
            elem: 1 << 20,
        },
    ] {
        assert_eq!(err(&mut ir, m, OpSpec::Bitcast { a, to }).code(), WRD0143);
    }
}

#[test]
fn a_later_stage_also_refuses_what_an_earlier_stage_refuses() {
    let (ir, _) = all_array_ops();
    let expand = stage_codes(&ir, Stage::Expand);
    assert!(expand.len() > 3, "{expand:?}");
    // `refine_undef` comes after the expand passes: every refusal of the expand stage stays, and
    // `freeze` is refused besides.
    let refine = stage_codes(&ir, Stage::RefineUndef);
    for e in &expand {
        assert!(
            refine
                .iter()
                .any(|r| r.1.replace("refine_undef", "expand") == e.1),
            "{e:?} is not refused after refine_undef: {refine:?}"
        );
    }
    assert!(
        refine.iter().any(|r| r.1.contains("word.freeze")),
        "{refine:?}"
    );
}

#[test]
fn numbering_keys_a_value_by_its_array_type() {
    use crate::ValueKey;
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let zero = bits(8, 0);
    let int0 = make(&mut ir, m, OpSpec::Const(&zero));
    let a24 = make(
        &mut ir,
        m,
        OpSpec::ConstArray {
            bits: &zero,
            elem: 4,
        },
    );
    let a42 = make(
        &mut ir,
        m,
        OpSpec::ConstArray {
            bits: &zero,
            elem: 2,
        },
    );
    let a24_again = make(
        &mut ir,
        m,
        OpSpec::ConstArray {
            bits: &zero,
            elem: 4,
        },
    );
    let s = input(&mut ir, m, "s", 1);
    let mux24 = make(
        &mut ir,
        m,
        OpSpec::Mux {
            sel: s,
            t: a24,
            f: a24,
        },
    );
    let mux42 = make(
        &mut ir,
        m,
        OpSpec::Mux {
            sel: s,
            t: a42,
            f: a42,
        },
    );
    let key = |v: ValueId| ValueKey::of(&ir, ir.value_op(v), &|x| x.raw());
    let keys: Vec<_> = [int0, a24, a42].into_iter().map(key).collect();
    assert!(keys.iter().all(Option::is_some));
    assert_ne!(keys[0], keys[1]);
    assert_ne!(keys[1], keys[2]);
    assert_ne!(keys[0], keys[2]);
    assert_eq!(
        key(a24),
        key(a24_again),
        "equal constants of one type are one key"
    );
    // A mux of other operands of another element width: the numbers of the operands are equal.
    let same_numbers = |ir: &WordIr, v: ValueId| ValueKey::of(ir, ir.value_op(v), &|_| 7);
    assert_ne!(same_numbers(&ir, mux24), same_numbers(&ir, mux42));
}

#[test]
fn array_get_folds_collects_overwritten_base_arrays() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let (a, b, v, dyn_i) = (
        input(&mut ir, m, "a", 4),
        input(&mut ir, m, "b", 4),
        input(&mut ir, m, "v", 4),
        input(&mut ir, m, "dyn_i", 1),
    );
    let k0 = make(&mut ir, m, OpSpec::Const(&bits(1, 0)));
    let flat = make(
        &mut ir,
        m,
        OpSpec::Nary {
            kind: OpKind::Concat,
            args: &[b, a],
        },
    );
    let base_cast = make(
        &mut ir,
        m,
        OpSpec::Bitcast {
            a: flat,
            to: Ty::array(2, 4).unwrap(),
        },
    );
    let base_create = make(&mut ir, m, OpSpec::ArrayCreate { args: &[a, b] });
    let inj_dyn = make(
        &mut ir,
        m,
        OpSpec::ArrayInject {
            a: base_create,
            i: dyn_i,
            v,
        },
    );
    let base_const = make(
        &mut ir,
        m,
        OpSpec::ConstArray {
            bits: &bits(8, 0x21),
            elem: 4,
        },
    );
    let inj = |ir: &mut WordIr, arr: ValueId, val: ValueId| {
        make(
            ir,
            m,
            OpSpec::ArrayInject {
                a: arr,
                i: k0,
                v: val,
            },
        )
    };
    let get = |ir: &mut WordIr, arr: ValueId| make(ir, m, OpSpec::ArrayGet { a: arr, i: k0 });
    let inj_cast = inj(&mut ir, base_cast, v);
    let inj_hit = inj(&mut ir, inj_dyn, a);
    let inj_const = inj(&mut ir, base_const, v);
    let (get_cast, get_create, get_const) = (
        get(&mut ir, inj_cast),
        get(&mut ir, inj_hit),
        get(&mut ir, inj_const),
    );
    output(&mut ir, m, "o_cast", get_cast);
    output(&mut ir, m, "o_create", get_create);
    output(&mut ir, m, "o_const", get_const);

    let folds = crate::fold::array_get_folds(&ir, m, None);
    assert_eq!(folds.replace.get(&get_cast), Some(&v));
    assert_eq!(folds.replace.get(&get_create), Some(&a));
    assert_eq!(folds.replace.get(&get_const), Some(&v));
    for expected in [base_cast, base_create, inj_dyn, base_const] {
        assert!(folds.candidates.contains(&ir.value_op(expected)));
    }
    assert!(!folds.candidates.contains(&ir.value_op(k0)));

    ir.replace_uses_map(&folds.replace).unwrap();
    ir.kill_unread_among(m, folds.candidates).unwrap();
    for gone in [
        base_cast,
        inj_cast,
        base_create,
        inj_dyn,
        inj_hit,
        base_const,
        inj_const,
    ] {
        assert!(!ir.is_alive(ir.value_op(gone)), "{gone} should be dead");
    }
    assert!(ir.is_alive(ir.value_op(k0)));
}

#[test]
fn array_get_folds_keeps_shared_base_arrays_alive() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 4);
    let b = input(&mut ir, m, "b", 4);
    let v = input(&mut ir, m, "v", 4);
    let k0 = make(&mut ir, m, OpSpec::Const(&bits(1, 0)));

    let shared_create = make(&mut ir, m, OpSpec::ArrayCreate { args: &[a, b] });
    let inj_shared = make(
        &mut ir,
        m,
        OpSpec::ArrayInject {
            a: shared_create,
            i: k0,
            v,
        },
    );
    let get_shared = make(
        &mut ir,
        m,
        OpSpec::ArrayGet {
            a: inj_shared,
            i: k0,
        },
    );
    let live_cast = make(
        &mut ir,
        m,
        OpSpec::Bitcast {
            a: shared_create,
            to: Ty::Int(8),
        },
    );
    output(&mut ir, m, "o_shared", get_shared);
    output(&mut ir, m, "o_live", live_cast);

    let folds = crate::fold::array_get_folds(&ir, m, None);
    assert_eq!(folds.replace.get(&get_shared), Some(&v));
    assert!(folds.candidates.contains(&ir.value_op(shared_create)));
    ir.replace_uses_map(&folds.replace).unwrap();
    ir.kill_unread_among(m, folds.candidates).unwrap();
    assert!(!ir.is_alive(ir.value_op(inj_shared)));
    assert!(ir.is_alive(ir.value_op(shared_create)));
    assert!(ir.is_alive(ir.value_op(k0)));
}

#[test]
fn array_get_folds_cleans_up_dead_undef_operands_below_killed_arrays() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 4);
    let v = input(&mut ir, m, "v", 4);
    let k0 = make(&mut ir, m, OpSpec::Const(&bits(1, 0)));
    let k1 = make(&mut ir, m, OpSpec::Const(&bits(1, 1)));

    let u0 = make(&mut ir, m, OpSpec::Undef { width: 4 });
    let arr0 = make(&mut ir, m, OpSpec::ArrayCreate { args: &[u0, a] });
    let get0 = make(&mut ir, m, OpSpec::ArrayGet { a: arr0, i: k1 });
    output(&mut ir, m, "o0", get0);

    let u1 = make(&mut ir, m, OpSpec::Undef { width: 4 });
    let arr1 = make(&mut ir, m, OpSpec::ArrayCreate { args: &[u1, a] });
    let inj1 = make(&mut ir, m, OpSpec::ArrayInject { a: arr1, i: k0, v });
    let get1 = make(&mut ir, m, OpSpec::ArrayGet { a: inj1, i: k0 });
    output(&mut ir, m, "o1", get1);

    let folds = crate::fold::array_get_folds(&ir, m, None);
    ir.replace_uses_map(&folds.replace).unwrap();
    ir.kill_unread_among(m, folds.candidates).unwrap();
    assert!(!ir.is_alive(ir.value_op(u0)));
    assert!(!ir.is_alive(ir.value_op(u1)));
    assert_eq!(check_undef_single_use(&ir), vec![]);
}
