//! Tests of `word.macc`: the builder, the verifier rules, the text form, the evaluator against
//! an integer sum, the key of the numbering, the stage rule and `WordIr::rewrite_op`.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::cast_possible_wrap,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "test code: a failed unwrap is the failure, and the oracle is integer arithmetic"
)]

use sc_api::diag::Diagnostic;
use sc_db::Db;
use sc_db::tables::DpRegionTable;

use crate::codes::{
    WRD0002, WRD0101, WRD0102, WRD0104, WRD0140, WRD0160, WRD0161, WRD0162, WRD0163, WRD0164,
    WRD0165, WRD0201,
};
use crate::eval::{Evaluator, Val};
use crate::verify::{Stage, VerifyOptions, check_stage, verify};
use crate::{Bits, Ext, MaccTerm, OpId, OpKind, OpSpec, ValueId, ValueKey, WModuleId, WordIr};

fn val(ir: &WordIr, op: OpId) -> ValueId {
    ValueId::new(ir.op_results(op).start)
}

fn input(ir: &mut WordIr, m: WModuleId, name: &str, width: u32) -> ValueId {
    let op = ir
        .add_op(m, OpSpec::Input { name, width }, None, None)
        .unwrap();
    val(ir, op)
}

fn verified(ir: &WordIr) -> Vec<Diagnostic> {
    verify(
        ir,
        &DpRegionTable::default(),
        &VerifyOptions::structural(1000),
    )
    .diags
}

fn codes(ds: &[Diagnostic]) -> Vec<String> {
    ds.iter().map(|d| d.code().as_str().to_owned()).collect()
}

fn parse(text: &str) -> Result<WordIr, Vec<Diagnostic>> {
    let mut db = Db::new();
    let mut t = db.begin();
    crate::parse(text, "t.wir", &mut t).map(|r| r.0)
}

fn term(sub: bool, a: ValueId, b: Option<ValueId>, ext: Ext, shift: u32) -> MaccTerm {
    MaccTerm {
        sub,
        a,
        b,
        ext,
        shift,
    }
}

// ---- the integer oracle -----------------------------------------------------------------------

/// A fault of the oracle, to show that the exhaustive comparison can fail.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
enum Fault {
    None,
    /// A subtracted term is added.
    SignDropped,
    /// `sext` is read as `zext` and the other way round.
    ExtSwapped,
    /// The shift is ignored.
    ShiftIgnored,
}

fn extend(v: u64, wa: u32, w: u32, ext: Ext, fault: Fault) -> i128 {
    let sext = (ext == Ext::Sext) != (fault == Fault::ExtSwapped);
    let narrow = wa < w;
    let signed = narrow && sext && (v >> (wa - 1)) & 1 == 1;
    if signed {
        i128::from(v) - (1i128 << wa)
    } else {
        i128::from(v)
    }
}

/// The sum of the terms modulo `2^w`, by the definition of the page.
/// A term of the oracle: sign, first factor and width, second factor, extension, shift.
type OTerm = (bool, (u64, u32), Option<(u64, u32)>, Ext, u32);

fn oracle(w: u32, terms: &[OTerm], f: Fault) -> u64 {
    let mut acc: i128 = 0;
    for (sub, (a, wa), b, ext, shift) in terms {
        let mut t = extend(*a, *wa, w, *ext, f);
        if let Some((b, wb)) = b {
            t *= extend(*b, *wb, w, *ext, f);
        }
        if f != Fault::ShiftIgnored {
            t <<= shift;
        }
        if *sub && f != Fault::SignDropped {
            t = -t;
        }
        acc += t;
    }
    (acc.rem_euclid(1i128 << w)) as u64
}

// ---- the module under test --------------------------------------------------------------------

/// A configuration: the three signs, the extension and the shifts of the first and last term.
#[derive(Copy, Clone, Debug)]
struct Config {
    signs: u32,
    ext: Ext,
    s1: u32,
    s3: u32,
}

/// `top` with `x` and `y` of `w` bits, `p` of `n` bits and the sum
/// `+-x << s1, +-y * p, +-p * p << s3` in `w` bits. The extension is written only when `n < w`.
fn module(w: u32, n: u32, c: Config) -> (WordIr, WModuleId, [ValueId; 3], OpId) {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let x = input(&mut ir, m, "x", w);
    let y = input(&mut ir, m, "y", w);
    let p = input(&mut ir, m, "p", n);
    let ext = if n < w { c.ext } else { Ext::None };
    let ext1 = Ext::None;
    let terms = [
        term(c.signs & 1 != 0, x, None, ext1, c.s1),
        term(c.signs & 2 != 0, y, Some(p), ext, 0),
        term(c.signs & 4 != 0, p, Some(p), ext, c.s3),
    ];
    let op = ir
        .add_op(
            m,
            OpSpec::Macc {
                terms: &terms,
                width: w,
            },
            None,
            None,
        )
        .unwrap();
    (ir, m, [x, y, p], op)
}

fn eval_value(ev: &Evaluator<'_>, free: &[(ValueId, Bits)], v: ValueId) -> Val {
    ev.eval(free)
        .unwrap()
        .into_iter()
        .find(|(x, _)| *x == v)
        .unwrap()
        .1
}

fn configs(w: u32) -> Vec<Config> {
    let mut shifts = vec![0, w - 1];
    if w > 2 {
        shifts.push(1);
    }
    let mut out = Vec::new();
    for signs in 0..8 {
        for ext in [Ext::Zext, Ext::Sext] {
            for &s1 in &shifts {
                for &s3 in &shifts {
                    out.push(Config { signs, ext, s1, s3 });
                }
            }
        }
    }
    out
}

fn oracle_of(w: u32, n: u32, c: Config, x: u64, y: u64, p: u64, f: Fault) -> u64 {
    let ext = if n < w { c.ext } else { Ext::None };
    oracle(
        w,
        &[
            (c.signs & 1 != 0, (x, w), None, Ext::None, c.s1),
            (c.signs & 2 != 0, (y, w), Some((p, n)), ext, 0),
            (c.signs & 4 != 0, (p, n), Some((p, n)), ext, c.s3),
        ],
        f,
    )
}

/// Whether the evaluator and the oracle agree on every input of widths `w`, for every config.
fn exhaustive_agrees(w: u32, f: Fault) -> bool {
    let n = (w / 2).max(1);
    for c in configs(w) {
        let (ir, m, [x, y, p], op) = module(w, n, c);
        assert_eq!(verified(&ir), vec![], "{c:?}");
        let ev = Evaluator::new(&ir, m).unwrap();
        let r = val(&ir, op);
        for xv in 0..1u64 << w {
            for yv in 0..1u64 << w {
                for pv in 0..1u64 << n {
                    let free = [
                        (x, Bits::from_u64(w, xv).unwrap()),
                        (y, Bits::from_u64(w, yv).unwrap()),
                        (p, Bits::from_u64(n, pv).unwrap()),
                    ];
                    let got = eval_value(&ev, &free, r);
                    let want = oracle_of(w, n, c, xv, yv, pv, f);
                    if !got.is_known() || u64::from(got.bits.words()[0]) != want {
                        return false;
                    }
                }
            }
        }
    }
    true
}

#[test]
fn the_evaluator_is_the_integer_sum_for_every_input_at_widths_1_to_4() {
    for w in 1..=4 {
        assert!(exhaustive_agrees(w, Fault::None), "width {w}");
    }
}

#[test]
fn the_oracle_with_a_fault_disagrees_so_the_comparison_can_fail() {
    for f in [Fault::SignDropped, Fault::ExtSwapped, Fault::ShiftIgnored] {
        assert!(!exhaustive_agrees(4, f), "{f:?} is not found");
    }
}

#[test]
fn the_evaluator_is_the_integer_sum_at_8_and_16_bits_on_random_inputs() {
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for w in [8u32, 16] {
        let n = w / 2;
        for c in configs(w).into_iter().step_by(7) {
            let (ir, m, [x, y, p], op) = module(w, n, c);
            let ev = Evaluator::new(&ir, m).unwrap();
            let r = val(&ir, op);
            for _ in 0..200 {
                let (xv, yv, pv) = (
                    next() & ((1 << w) - 1),
                    next() & ((1 << w) - 1),
                    next() & ((1 << n) - 1),
                );
                let free = [
                    (x, Bits::from_u64(w, xv).unwrap()),
                    (y, Bits::from_u64(w, yv).unwrap()),
                    (p, Bits::from_u64(n, pv).unwrap()),
                ];
                let got = eval_value(&ev, &free, r);
                assert_eq!(
                    u64::from(got.bits.words()[0]),
                    oracle_of(w, n, c, xv, yv, pv, Fault::None),
                    "w={w} {c:?} x={xv:#x} y={yv:#x} p={pv:#x}"
                );
            }
        }
    }
}

#[test]
fn a_constant_addend_and_a_constant_factor_are_terms_on_a_const() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 8);
    let k = ir
        .add_op(
            m,
            OpSpec::Const(&Bits::from_u64(8, 0xfd).unwrap()),
            None,
            None,
        )
        .unwrap();
    let k = val(&ir, k);
    let kn = ir
        .add_op(
            m,
            OpSpec::Const(&Bits::from_u64(4, 0xd).unwrap()),
            None,
            None,
        )
        .unwrap();
    let kn = val(&ir, kn);
    let terms = [
        term(false, a, Some(k), Ext::None, 0),
        term(true, kn, None, Ext::Sext, 1),
        term(false, k, None, Ext::None, 0),
    ];
    let op = ir
        .add_op(
            m,
            OpSpec::Macc {
                terms: &terms,
                width: 8,
            },
            None,
            None,
        )
        .unwrap();
    assert_eq!(verified(&ir), vec![]);
    let ev = Evaluator::new(&ir, m).unwrap();
    for av in 0..256u64 {
        let got = eval_value(&ev, &[(a, Bits::from_u64(8, av).unwrap())], val(&ir, op));
        // a * -3 - (sext(-3) << 1) + -3
        let want = (av as i64 * -3 - (-3i64 << 1) - 3).rem_euclid(256) as u32;
        assert_eq!(got.bits.words()[0], want, "a={av}");
    }
}

#[test]
fn an_operand_without_care_gives_the_care_prefix_of_the_page() {
    // x is free in its low bit only through `undef`: the sum is defined below the shift of the
    // term that reads it plus its defined prefix.
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 8);
    let u = ir
        .add_op(m, OpSpec::Undef { width: 8 }, None, None)
        .unwrap();
    let u = val(&ir, u);
    let terms = [
        term(false, a, None, Ext::None, 0),
        term(false, u, None, Ext::None, 3),
    ];
    let op = ir
        .add_op(
            m,
            OpSpec::Macc {
                terms: &terms,
                width: 8,
            },
            None,
            None,
        )
        .unwrap();
    let ev = Evaluator::new(&ir, m).unwrap();
    let got = eval_value(&ev, &[(a, Bits::from_u64(8, 0x55).unwrap())], val(&ir, op));
    assert_eq!(got.care.words()[0], 0b111, "the 3 bits below the shift");
    assert_eq!(got.bits.words()[0], 0x55 & 0b111);
}

// ---- the builder and the verifier ---------------------------------------------------------------

const TEXT: &str = "sc.word 1\nmodule \"top\" {\n  %0 = input \"a\" : i4\n  %1 = input \"b\" : i8\n  \
                    %2 = input \"c\" : i2\n  %3 = macc add %0 zext shl 2, sub %1 mul %1, \
                    add %2 mul %2 sext shl 1, sub %1 : i8\n  output \"o\" %3\n}\n";

#[test]
fn the_text_form_round_trips_exactly_and_the_terms_read_back() {
    let ir = parse(TEXT).unwrap();
    let db = Db::new();
    assert_eq!(crate::print(&ir, &db.snapshot().design), TEXT);
    let op = ir
        .ops_of(WModuleId::new(0))
        .into_iter()
        .find(|o| ir.op_kind(*o) == OpKind::Macc)
        .unwrap();
    let t = ir.macc_terms(op);
    assert_eq!(t.len(), 4);
    assert!(!t[0].sub && t[0].b.is_none() && t[0].ext == Ext::Zext && t[0].shift == 2);
    assert!(t[1].sub && t[1].b.is_some() && t[1].ext == Ext::None && t[1].shift == 0);
    assert!(!t[2].sub && t[2].b.is_some() && t[2].ext == Ext::Sext && t[2].shift == 1);
    assert!(t[3].sub && t[3].b.is_none());
}

fn with_term_text(widths: [u32; 2], terms: &str, result: u32) -> String {
    format!(
        "sc.word 1\nmodule \"top\" {{\n  %0 = input \"a\" : i{}\n  %1 = input \"b\" : i{}\n  \
         %2 = macc {terms} : i{result}\n  output \"o\" %2\n}}\n",
        widths[0], widths[1]
    )
}

#[test]
fn each_verifier_rule_has_its_code_and_the_good_form_has_none() {
    // (text, code); the same rule is raised by the verifier through the text reader.
    let cases: [(String, &str); 5] = [
        (with_term_text([4, 4], "add %0", 4), "WRD0160"),
        (with_term_text([8, 4], "add %0, add %1", 4), "WRD0161"),
        (with_term_text([2, 4], "add %0, add %1", 4), "WRD0162"),
        (with_term_text([4, 4], "add %0 zext, add %1", 4), "WRD0163"),
        (with_term_text([4, 4], "add %0, add %1 shl 4", 4), "WRD0164"),
    ];
    for (text, want) in &cases {
        let ds = parse(text).unwrap_err();
        assert_eq!(codes(&ds), vec![(*want).to_owned()], "{text}");
    }
    let good = with_term_text([2, 4], "add %0 zext, sub %1 shl 3", 4);
    assert!(parse(&good).is_ok());
    // An extension is allowed with one narrow factor of a product and one full-width factor.
    let mixed = with_term_text([2, 4], "add %0 mul %1 sext, add %1", 4);
    assert!(parse(&mixed).is_ok());
    // A wide factor beside a narrow one is still `WRD0161`; the extension rule does not hide it.
    let wide = with_term_text([8, 2], "add %0 mul %1 zext, add %1 zext", 4);
    assert_eq!(
        codes(&parse(&wide).unwrap_err()),
        vec!["WRD0161".to_owned()]
    );
}

#[test]
fn the_builder_gives_the_same_codes_and_changes_nothing_on_a_failure() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 4);
    let b = input(&mut ir, m, "b", 8);
    let c = input(&mut ir, m, "c", 2);
    let before = ir.op_count();
    let pool = ir.consts_words.len();
    let bad: [(Vec<MaccTerm>, u32, _); 6] = [
        (vec![term(false, a, None, Ext::None, 0)], 4, WRD0160),
        (
            vec![
                term(false, b, None, Ext::None, 0),
                term(false, a, None, Ext::None, 0),
            ],
            4,
            WRD0161,
        ),
        (
            vec![
                term(false, c, None, Ext::None, 0),
                term(false, a, None, Ext::None, 0),
            ],
            4,
            WRD0162,
        ),
        (
            vec![
                term(false, a, None, Ext::Zext, 0),
                term(false, a, None, Ext::None, 0),
            ],
            4,
            WRD0163,
        ),
        (
            vec![
                term(false, a, None, Ext::None, 4),
                term(false, a, None, Ext::None, 0),
            ],
            4,
            WRD0164,
        ),
        (
            vec![
                term(false, a, None, Ext::None, 0),
                term(false, a, None, Ext::None, 0),
            ],
            0,
            WRD0101,
        ),
    ];
    for (terms, width, code) in bad {
        let e = ir
            .add_op(
                m,
                OpSpec::Macc {
                    terms: &terms,
                    width,
                },
                None,
                None,
            )
            .unwrap_err();
        assert_eq!(*e.code(), code, "{}", e.message);
    }
    assert_eq!(ir.op_count(), before);
    assert_eq!(ir.consts_words.len(), pool);
}

#[test]
fn a_stored_attribute_or_operand_list_that_does_not_fit_the_terms_is_refused() {
    let (mut ir, _, _, op) = module(
        4,
        2,
        Config {
            signs: 0,
            ext: Ext::Zext,
            s1: 0,
            s3: 0,
        },
    );
    assert_eq!(verified(&ir), vec![]);
    let [start, count] = ir.op_attr(op);
    // A reserved flag bit.
    let good = *ir.consts_words.get(start);
    ir.consts_words.set(start, good | 0x10);
    assert_eq!(codes(&verified(&ir)), vec!["WRD0109"]);
    // Extension code 3.
    ir.consts_words.set(start, good | 0b1100);
    assert_eq!(codes(&verified(&ir)), vec!["WRD0109"]);
    // A product mark without its second operand.
    ir.consts_words.set(start, good | 0b10);
    assert_eq!(codes(&verified(&ir)), vec!["WRD0102"]);
    ir.consts_words.set(start, good);
    // An odd word count.
    ir.ops_attr.set(op.raw(), [start, count - 1]);
    assert_eq!(codes(&verified(&ir)), vec!["WRD0109"]);
    // A range past the pool.
    ir.ops_attr.set(op.raw(), [ir.consts_words.len(), 2]);
    assert_eq!(codes(&verified(&ir)), vec!["WRD0109"]);
    ir.ops_attr.set(op.raw(), [start, count]);
    assert_eq!(verified(&ir), vec![]);
}

#[test]
fn a_frozen_copy_holds_no_macc() {
    let (ir, _, _, _) = module(
        4,
        2,
        Config {
            signs: 1,
            ext: Ext::Sext,
            s1: 1,
            s3: 0,
        },
    );
    assert_eq!(verified(&ir), vec![]);
    let golden = ir.golden();
    assert_eq!(codes(&verified(&golden)), vec!["WRD0165"]);
    assert!(
        verified(&golden)[0].message.contains("frozen copy"),
        "{:?}",
        verified(&golden)
    );
    assert_eq!(WRD0165.as_str(), "WRD0165");
}

#[test]
fn only_the_elaborate_stage_refuses_a_macc() {
    let (ir, _, _, _) = module(
        4,
        2,
        Config {
            signs: 1,
            ext: Ext::Sext,
            s1: 1,
            s3: 0,
        },
    );
    let found = check_stage(&ir, Stage::Elaborate);
    assert_eq!(found.len(), 1);
    assert_eq!(*found[0].code(), WRD0140);
    assert!(found[0].message.contains("macc"), "{}", found[0].message);
    for st in [
        Stage::MemoryMap,
        Stage::Sroa,
        Stage::Expand,
        Stage::ExpandShiftx,
        Stage::RefineUndef,
    ] {
        assert_eq!(check_stage(&ir, st), vec![], "{st:?}");
    }
}

#[test]
fn a_macc_in_a_text_with_a_bad_form_is_a_syntax_error() {
    for bad in [
        "add %0 shl 0, add %1",
        "add %0 shl, add %1",
        "add %0 mul, add %1",
        "%0, add %1",
        "add %0 zext sext, add %1",
        "add %0 shl 1 zext, add %1",
        "add %0,",
        "mul %0, add %1",
    ] {
        let ds = parse(&with_term_text([4, 4], bad, 4)).unwrap_err();
        assert_eq!(codes(&ds), vec!["WRD0201".to_owned()], "{bad}");
        assert_eq!(*ds[0].code(), WRD0201);
    }
}

// ---- the key of the numbering -----------------------------------------------------------------

#[test]
fn the_key_has_the_terms_in_order_and_nothing_is_commuted() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 8);
    let b = input(&mut ir, m, "b", 8);
    let c = input(&mut ir, m, "c", 4);
    let mk = |ir: &mut WordIr, terms: &[MaccTerm]| {
        let op = ir
            .add_op(m, OpSpec::Macc { terms, width: 8 }, None, None)
            .unwrap();
        val(ir, op)
    };
    let base = [
        term(false, a, Some(b), Ext::None, 0),
        term(true, c, None, Ext::Zext, 1),
    ];
    let same = mk(&mut ir, &base);
    let equal = mk(&mut ir, &base);
    let sign = mk(
        &mut ir,
        &[
            term(false, a, Some(b), Ext::None, 0),
            term(false, c, None, Ext::Zext, 1),
        ],
    );
    let ext = mk(&mut ir, &[base[0], term(true, c, None, Ext::Sext, 1)]);
    let shift = mk(&mut ir, &[base[0], term(true, c, None, Ext::Zext, 2)]);
    let swapped = mk(&mut ir, &[base[1], base[0]]);
    let factors = mk(&mut ir, &[term(false, b, Some(a), Ext::None, 0), base[1]]);
    let add_op = ir
        .add_op(
            m,
            OpSpec::Nary {
                kind: OpKind::Add,
                args: &[a, b],
            },
            None,
            None,
        )
        .unwrap();
    let key = |v: ValueId| ValueKey::of(&ir, ir.value_op(v), &|x| x.raw()).unwrap();
    assert_eq!(key(same), key(equal));
    for other in [sign, ext, shift, swapped, factors] {
        assert_ne!(key(same), key(other));
    }
    // The key of a macc is not the key of an add of the same operands.
    assert_ne!(key(same), key(val(&ir, add_op)));
}

// ---- rewrite_op ---------------------------------------------------------------------------------

/// The old kinds that `rewrite_op` takes (the roots of an addend tree), as a spec over `a`, `b`
/// (8 bits) and `n` (4 bits).
fn old_spec<'a>(
    kind: &str,
    ops: (&'a [ValueId; 2], &'a [ValueId; 1], ValueId),
    two_terms: &'a [MaccTerm],
) -> OpSpec<'a> {
    let (pair, one, n) = ops;
    match kind {
        "add" => OpSpec::Nary {
            kind: OpKind::Add,
            args: pair,
        },
        "sub" => OpSpec::Nary {
            kind: OpKind::Sub,
            args: pair,
        },
        "mul" => OpSpec::Nary {
            kind: OpKind::Mul,
            args: pair,
        },
        "neg" => OpSpec::Nary {
            kind: OpKind::Neg,
            args: one,
        },
        "shl" => OpSpec::Nary {
            kind: OpKind::Shl,
            args: pair,
        },
        "zext" => OpSpec::Ext {
            kind: OpKind::Zext,
            a: n,
            width: 8,
        },
        "sext" => OpSpec::Ext {
            kind: OpKind::Sext,
            a: n,
            width: 8,
        },
        _ => OpSpec::Macc {
            terms: two_terms,
            width: 8,
        },
    }
}

#[test]
fn rewrite_op_keeps_the_op_id_the_result_and_the_readers_for_every_old_kind_it_takes() {
    for kind in ["add", "sub", "mul", "neg", "shl", "zext", "sext", "macc"] {
        let mut ir = WordIr::new();
        let m = ir.add_module("top").unwrap();
        let a = input(&mut ir, m, "a", 8);
        let b = input(&mut ir, m, "b", 8);
        let n = input(&mut ir, m, "n", 4);
        let two = [
            term(false, a, None, Ext::None, 0),
            term(false, b, None, Ext::None, 0),
        ];
        let (pair, one) = ([a, b], [a]);
        let old = ir
            .add_op(m, old_spec(kind, (&pair, &one, n), &two), None, None)
            .unwrap();
        let r = val(&ir, old);
        let reader = ir
            .add_op(
                m,
                OpSpec::Nary {
                    kind: OpKind::Neg,
                    args: &[r],
                },
                None,
                None,
            )
            .unwrap();
        ir.add_op(
            m,
            OpSpec::Output {
                name: "o",
                value: val(&ir, reader),
            },
            None,
            None,
        )
        .unwrap();
        let (ops, values) = (ir.op_count(), ir.value_count());
        let terms = [
            term(false, a, Some(b), Ext::None, 0),
            term(true, b, None, Ext::None, 1),
        ];
        ir.rewrite_op(
            old,
            OpSpec::Macc {
                terms: &terms,
                width: 8,
            },
        )
        .unwrap();
        assert_eq!(ir.op_kind(old), OpKind::Macc, "{kind}");
        assert_eq!(val(&ir, old), r);
        assert_eq!((ir.op_count(), ir.value_count()), (ops, values));
        assert_eq!(ir.op_args(reader), vec![r]);
        assert_eq!(ir.op_args(old), vec![a, b, b]);
        assert_eq!(ir.macc_terms(old), terms.to_vec());
        assert_eq!(verified(&ir), vec![], "{kind}");
        // The root keeps its place in the order.
        assert_eq!(
            ir.ops_of(m).iter().position(|o| *o == old),
            Some(3),
            "{kind}"
        );
    }
}

#[test]
fn rewrite_op_refuses_the_old_kinds_that_are_no_addend_roots() {
    for kind in [
        OpKind::And,
        OpKind::Or,
        OpKind::Xor,
        OpKind::Not,
        OpKind::ShrU,
        OpKind::DivU,
    ] {
        let mut ir = WordIr::new();
        let m = ir.add_module("top").unwrap();
        let a = input(&mut ir, m, "a", 8);
        let b = input(&mut ir, m, "b", 8);
        let args: &[ValueId] = if kind == OpKind::Not { &[a] } else { &[a, b] };
        let old = ir
            .add_op(m, OpSpec::Nary { kind, args }, None, None)
            .unwrap();
        let terms = [
            term(false, a, None, Ext::None, 0),
            term(false, b, None, Ext::None, 0),
        ];
        let e = ir
            .rewrite_op(
                old,
                OpSpec::Macc {
                    terms: &terms,
                    width: 8,
                },
            )
            .unwrap_err();
        assert_eq!(*e.code(), WRD0002, "{kind:?}: {}", e.message);
        assert_eq!(ir.op_kind(old), kind);
    }
}

#[test]
fn rewrite_op_evaluates_like_the_new_op_and_keeps_the_span() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 8);
    let b = input(&mut ir, m, "b", 8);
    let old = ir
        .add_op(
            m,
            OpSpec::Nary {
                kind: OpKind::Add,
                args: &[a, b],
            },
            None,
            Some(crate::SrcSpan {
                file: "f.sv",
                start: 3,
                end: 9,
            }),
        )
        .unwrap();
    let terms = [
        term(false, a, Some(b), Ext::None, 0),
        term(false, b, None, Ext::None, 2),
    ];
    ir.rewrite_op(
        old,
        OpSpec::Macc {
            terms: &terms,
            width: 8,
        },
    )
    .unwrap();
    let s = ir.op_span(old).unwrap();
    assert_eq!((s.file, s.start, s.end), ("f.sv", 3, 9));
    let ev = Evaluator::new(&ir, m).unwrap();
    let got = eval_value(
        &ev,
        &[
            (a, Bits::from_u64(8, 7).unwrap()),
            (b, Bits::from_u64(8, 9).unwrap()),
        ],
        val(&ir, old),
    );
    assert_eq!(got.bits.words()[0], 7 * 9 + (9 << 2));
}

#[test]
fn rewrite_op_refuses_what_it_must_and_changes_nothing() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 8);
    let b = input(&mut ir, m, "b", 8);
    let add = ir
        .add_op(
            m,
            OpSpec::Nary {
                kind: OpKind::Add,
                args: &[a, b],
            },
            None,
            None,
        )
        .unwrap();
    let r = val(&ir, add);
    let snapshot = |ir: &WordIr| {
        (
            ir.op_kind(add),
            ir.op_args(add),
            ir.op_attr(add),
            ir.op_count(),
            ir.value_count(),
            ir.consts_words.len(),
        )
    };
    let before = snapshot(&ir);
    // A result of another width.
    let wide = [
        term(false, a, None, Ext::Zext, 0),
        term(false, b, None, Ext::Zext, 0),
    ];
    let e = ir
        .rewrite_op(
            add,
            OpSpec::Macc {
                terms: &wide,
                width: 9,
            },
        )
        .unwrap_err();
    assert_eq!(*e.code(), WRD0101, "{}", e.message);
    // An input is no combinational op to rewrite.
    let e = ir
        .rewrite_op(
            ir.value_op(a),
            OpSpec::Nary {
                kind: OpKind::Not,
                args: &[b],
            },
        )
        .unwrap_err();
    assert_eq!(*e.code(), WRD0002, "{}", e.message);
    // A new kind that is no macc.
    let e = ir
        .rewrite_op(
            add,
            OpSpec::Nary {
                kind: OpKind::Sub,
                args: &[a, b],
            },
        )
        .unwrap_err();
    assert_eq!(*e.code(), WRD0002, "{}", e.message);
    // The op reading its own result.
    let selfread = [
        term(false, r, None, Ext::None, 0),
        term(false, b, None, Ext::None, 0),
    ];
    let e = ir
        .rewrite_op(
            add,
            OpSpec::Macc {
                terms: &selfread,
                width: 8,
            },
        )
        .unwrap_err();
    assert_eq!(*e.code(), WRD0104, "{}", e.message);
    // The rules of the macc are the same as for a new op.
    let bad = [
        term(false, a, None, Ext::None, 8),
        term(false, b, None, Ext::None, 0),
    ];
    let e = ir
        .rewrite_op(
            add,
            OpSpec::Macc {
                terms: &bad,
                width: 8,
            },
        )
        .unwrap_err();
    assert_eq!(*e.code(), WRD0164, "{}", e.message);
    assert_eq!(before, snapshot(&ir), "a failing call changes nothing");
}

#[test]
fn rewrite_op_refuses_a_killed_op_and_a_golden_copy() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 8);
    let b = input(&mut ir, m, "b", 8);
    let add = ir
        .add_op(
            m,
            OpSpec::Nary {
                kind: OpKind::Add,
                args: &[a, b],
            },
            None,
            None,
        )
        .unwrap();
    let two = [
        term(false, a, None, Ext::None, 0),
        term(false, b, None, Ext::None, 0),
    ];
    let before = (
        ir.op_kind(add),
        ir.op_args(add),
        ir.op_attr(add),
        ir.op_count(),
        ir.value_count(),
        ir.consts_words.len(),
    );
    let dead = ir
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
    ir.kill_op(dead).unwrap();
    let after_dead = (ir.op_count(), ir.value_count());
    assert!(
        ir.rewrite_op(
            dead,
            OpSpec::Macc {
                terms: &two,
                width: 8
            }
        )
        .is_err()
    );
    assert_eq!((ir.op_count(), ir.value_count()), after_dead);
    assert_eq!(
        before,
        (
            ir.op_kind(add),
            ir.op_args(add),
            ir.op_attr(add),
            ir.op_count() - 1,
            ir.value_count() - 1,
            ir.consts_words.len()
        )
    );
    // The golden copy is not editable.
    let mut g = ir.golden();
    assert!(
        g.rewrite_op(
            add,
            OpSpec::Macc {
                terms: &two,
                width: 8
            }
        )
        .is_err()
    );
}

#[test]
fn the_evaluators_refuse_a_macc_that_does_not_fit_its_terms_with_wrd0102() {
    let (good, m, _, op) = module(
        4,
        2,
        Config {
            signs: 0,
            ext: Ext::Zext,
            s1: 0,
            s3: 0,
        },
    );
    // The three terms of `module`: flags and shift of each.
    let cases: [(&str, Vec<u32>, &str); 3] = [
        ("one term", vec![0, 0], "1 terms"),
        ("an operand missing", vec![0, 0, 0, 0, 0, 0], "operands"),
        ("a shift at the width", vec![0, 4, 6, 0, 6, 0], "shift"),
    ];
    for (what, words, reason) in cases {
        let mut ir = good.clone();
        ir.set_macc_words_unchecked(op, &words);
        let e = Evaluator::new(&ir, m).unwrap_err();
        assert_eq!(*e.code(), WRD0102, "{what}");
        assert!(e.message.contains(reason), "{what}: {}", e.message);
        let e = crate::eval::ParallelEvaluator::new(&ir, m).unwrap_err();
        assert_eq!(*e.code(), WRD0102, "{what}");
    }
    assert!(good.macc_terms_checked(op).is_ok());
}

// ---- the care rule ------------------------------------------------------------------------------

/// `top` whose operands `x`, `y` (of `w` bits) and `p` (of `n` bits) are built bit by bit as
/// `mux(s, undef, v)` from the one-bit inputs `s` and `v` of each bit, so a pattern of
/// `{0, 1, x}` per bit is a pattern of the inputs: `s = 1` makes the bit free (`x`), else it is
/// `v`. Returns the module, the `(s, v)` inputs bit by bit (x, then y, then p, low bit first)
/// and the `macc`.
fn x_module(w: u32, n: u32, c: Config) -> (WordIr, WModuleId, Vec<(ValueId, ValueId)>, ValueId) {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let mut pins = Vec::new();
    let mut operand = |ir: &mut WordIr, width: u32| -> ValueId {
        let mut bits = Vec::new();
        for _ in 0..width {
            let s = input(ir, m, &format!("s{}", pins.len()), 1);
            let v = input(ir, m, &format!("v{}", pins.len()), 1);
            let u = ir
                .add_op(m, OpSpec::Undef { width: 1 }, None, None)
                .unwrap();
            let u = val(ir, u);
            let b = ir
                .add_op(m, OpSpec::Mux { sel: s, t: u, f: v }, None, None)
                .unwrap();
            bits.push(val(ir, b));
            pins.push((s, v));
        }
        if width == 1 {
            return bits[0];
        }
        bits.reverse();
        let cat = ir
            .add_op(
                m,
                OpSpec::Nary {
                    kind: OpKind::Concat,
                    args: &bits,
                },
                None,
                None,
            )
            .unwrap();
        val(ir, cat)
    };
    let x = operand(&mut ir, w);
    let y = operand(&mut ir, w);
    let p = operand(&mut ir, n);
    let ext = if n < w { c.ext } else { Ext::None };
    let terms = [
        term(c.signs & 1 != 0, x, None, Ext::None, c.s1),
        term(c.signs & 2 != 0, y, Some(p), ext, 0),
        term(c.signs & 4 != 0, p, Some(p), ext, c.s3),
    ];
    let op = ir
        .add_op(
            m,
            OpSpec::Macc {
                terms: &terms,
                width: w,
            },
            None,
            None,
        )
        .unwrap();
    let r = val(&ir, op);
    (ir, m, pins, r)
}

/// Every cared bit of the result of a `macc` is the bit that every completion of the free
/// input bits gives (the integer oracle), for every pattern of `{0, 1, x}` on the operand
/// bits; the word-parallel evaluator gives the same bits and care as the reference.
#[test]
fn a_cared_bit_of_a_macc_holds_for_every_completion_of_the_free_bits() {
    // The widths of `p` below `w` as well, so that a sign bit with free bits under it and
    // above it both occur.
    let shapes = [(1, 1), (2, 1), (2, 2), (3, 1), (3, 2), (3, 3)];
    for (w, n) in shapes {
        let nb = (2 * w + n) as usize;
        let step = if w == 3 { 23 } else { 1 };
        for c in configs(w).into_iter().step_by(step) {
            let (ir, m, pins, r) = x_module(w, n, c);
            assert_eq!(verified(&ir), vec![], "{c:?}");
            let ev = Evaluator::new(&ir, m).unwrap();
            let par = crate::eval::ParallelEvaluator::new(&ir, m).unwrap();
            let total = 3usize.pow(u32::try_from(nb).unwrap());
            let mut seen_partial = false;
            for base in (0..total).step_by(64) {
                let batch: Vec<usize> = (base..total.min(base + 64)).collect();
                let state = |k: usize, i: usize| (k / 3usize.pow(i as u32)) % 3;
                let mut planes: Vec<(ValueId, [u64; 1])> = Vec::new();
                for (i, (s, v)) in pins.iter().enumerate() {
                    let (mut ps, mut pv) = (0u64, 0u64);
                    for (l, k) in batch.iter().enumerate() {
                        ps |= u64::from(state(*k, i) == 2) << l;
                        pv |= u64::from(state(*k, i) == 1) << l;
                    }
                    planes.push((*s, [ps]));
                    planes.push((*v, [pv]));
                }
                let free: Vec<(ValueId, &[u64])> =
                    planes.iter().map(|(v, p)| (*v, &p[..])).collect();
                let got = par.eval(&free).unwrap();
                let lanes = got.get(r).unwrap();
                for (l, k) in batch.iter().enumerate() {
                    let given: Vec<(ValueId, Bits)> = pins
                        .iter()
                        .enumerate()
                        .flat_map(|(i, (s, v))| {
                            [
                                (*s, Bits::from_u64(1, u64::from(state(*k, i) == 2)).unwrap()),
                                (*v, Bits::from_u64(1, u64::from(state(*k, i) == 1)).unwrap()),
                            ]
                        })
                        .collect();
                    let want = eval_value(&ev, &given, r);
                    // The parallel evaluator gives the same bits and care in this lane.
                    for j in 0..w {
                        let care = lanes.care[j as usize] >> l & 1 == 1;
                        assert_eq!(care, want.care.bit(j), "care {c:?} k={k} bit {j}");
                        if care {
                            assert_eq!(lanes.bits[j as usize] >> l & 1 == 1, want.bits.bit(j));
                        }
                    }
                    // Every completion of the free bits agrees on every cared bit.
                    let free_bits: Vec<usize> = (0..nb).filter(|i| state(*k, *i) == 2).collect();
                    seen_partial |= !free_bits.is_empty() && want.care.words()[0] != 0;
                    if free_bits.is_empty() {
                        assert!(want.is_known(), "{c:?} k={k}");
                    }
                    for comp in 0..1u32 << free_bits.len() {
                        let bit = |i: usize| -> u64 {
                            match free_bits.iter().position(|f| *f == i) {
                                Some(pos) => u64::from(comp >> pos & 1),
                                None => u64::from(state(*k, i) == 1),
                            }
                        };
                        let take = |from: usize, width: u32| -> u64 {
                            (0..width as usize).fold(0, |a, i| a | bit(from + i) << i)
                        };
                        let (xv, yv) = (take(0, w), take(w as usize, w));
                        let pv = take(2 * w as usize, n);
                        let out = oracle_of(w, n, c, xv, yv, pv, Fault::None);
                        for j in 0..w {
                            if want.care.bit(j) {
                                assert_eq!(
                                    out >> j & 1 == 1,
                                    want.bits.bit(j),
                                    "{c:?} k={k} comp={comp} bit {j}"
                                );
                            }
                        }
                    }
                }
            }
            // The rule is not vacuous: some pattern with a free bit still has a cared bit.
            assert!(seen_partial || w == 1, "{c:?}: no partial care seen");
        }
    }
}

/// Two IRs that differ only in one flag or shift of one term are not equal by `content_eq`
/// or `structurally_equal`, also after the pool is rebuilt by `compacted`.
#[test]
fn two_maccs_that_differ_in_a_sign_an_extension_or_a_shift_are_not_equal() {
    let base = Config {
        signs: 0,
        ext: Ext::Zext,
        s1: 1,
        s3: 0,
    };
    let variants = [
        Config { signs: 4, ..base },
        Config {
            ext: Ext::Sext,
            ..base
        },
        Config { s1: 2, ..base },
        Config { s3: 1, ..base },
    ];
    let (a, _, _, _) = module(4, 2, base);
    assert!(a.content_eq(&a.clone()));
    for v in variants {
        let (b, _, _, _) = module(4, 2, v);
        assert!(!a.content_eq(&b), "{v:?}");
        assert!(!crate::text::structurally_equal(&a, &b), "{v:?}");
        let (ca, cb) = (a.compacted().unwrap(), b.compacted().unwrap());
        assert!(!ca.content_eq(&cb), "{v:?}");
        // Rebuilt through the text form the difference stays.
        let db = Db::new();
        let ta = crate::print(&a, &db.snapshot().design);
        let tb = crate::print(&b, &db.snapshot().design);
        assert_ne!(ta, tb, "{v:?}");
        assert!(!crate::text::structurally_equal(
            &parse(&ta).unwrap(),
            &parse(&tb).unwrap()
        ));
    }
    // The same terms at another place of the pool are equal.
    let (mut c, _, _, op) = module(4, 2, base);
    let words = c.macc_words(op);
    c.set_macc_words_unchecked(op, &words);
    assert!(a.content_eq(&c));
}
