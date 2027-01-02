//! `word.macc` against the plain ops it stands for: the reference evaluator of `craft-word` and the
//! mapping of `craft-word-model` (its encoding, bit-blasted and decided by SAT) agree with the
//! extension, multiplication, shift, addition and subtraction ops of the Word IR, whose meaning
//! is held by the other tests. The proofs by SAT cover sums of signed, extended and shifted
//! plain terms at 1 to 4, 8 and 16 bits, and also product terms at 1 to 4 bits. Product terms at
//! 8 and 16 bits are not proved here: the miter of two builds of one wide product does not
//! finish within the conflict budget of the test (the 8 bit case was tried and given up), so
//! their encoding is held by the random model evaluation of `craft-word-model` (`tests/it/to_model.rs`,
//! `macc_with_products_maps_to_the_page_at_8_and_16_bits`) and the evaluator by `craft-word`.
//! A fault in the reference (a dropped sign, a swapped extension, an ignored shift) is found.

#![allow(
    clippy::unwrap_used,
    reason = "test code: a failed unwrap is the failure"
)]

use std::collections::BTreeMap;
use std::fmt::Write;

use craft_kernel::Job;
use craft_sat::gates::add_and;
use craft_sat::{BatSolver, Budget, Lit, SatResult, SatSolver};
use craft_word::{Bits, Evaluator, OpKind, ValueId, WordIr};
use craft_word_model::model::aig::aig::Node as ANode;
use craft_word_model::model::aig::{Aig, Lit as ALit};
use craft_word_model::model::miter::{MiterSpec, build};
use craft_word_model::model::rules::Rules;
use craft_word_model::model::seq::ClockSpec;
use craft_word_model::{read_text, to_model};

/// What a text of the reference does differently from the page.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
enum Fault {
    None,
    SignDropped,
    ExtSwapped,
    ShiftIgnored,
}

#[derive(Copy, Clone, Debug)]
struct Cfg {
    w: u32,
    n: u32,
    signs: u32,
    sext: bool,
    s1: u32,
    s3: u32,
    /// Terms 2 and 3 are products (`y * p`, `p * p`), else plain (`y`, `p`). Products are used
    /// up to 4 bits only (see the module doc).
    product: bool,
}

/// The terms `+-x << s1, +-y * p, +-p * p << s3` as one `macc`.
fn macc_text(c: Cfg) -> String {
    let Cfg {
        w,
        n,
        signs,
        sext,
        s1,
        s3,
        product,
    } = c;
    let sub = |bit: u32| if signs >> bit & 1 == 1 { "sub" } else { "add" };
    let ext = match (n < w, sext) {
        (false, _) => "",
        (true, true) => " sext",
        (true, false) => " zext",
    };
    let sh = |s: u32| {
        if s == 0 {
            String::new()
        } else {
            format!(" shl {s}")
        }
    };
    format!(
        "sc.word 1\nmodule \"top\" {{\n  %x = input \"x\" : i{w}\n  %y = input \"y\" : i{w}\n  \
         %p = input \"p\" : i{n}\n  %r = macc {} %x{}, {} %y{m2}{e2}, {} %p{m3}{ext}{} : i{w}\n  \
         output \"o\" %r\n}}\n",
        sub(0),
        sh(s1),
        sub(1),
        sub(2),
        sh(s3),
        m2 = if product { " mul %p" } else { "" },
        e2 = if product { ext } else { "" },
        m3 = if product { " mul %p" } else { "" },
    )
}

/// The same sum as `zext`, `sext`, `mul`, `shl` by a constant, `neg`, `add` and `sub`.
fn expanded_text(c: Cfg, fault: Fault) -> String {
    let Cfg {
        w,
        n,
        signs,
        sext,
        s1,
        s3,
        product,
    } = c;
    let sext = sext != (fault == Fault::ExtSwapped);
    let mut t = format!(
        "sc.word 1\nmodule \"top\" {{\n  %x = input \"x\" : i{w}\n  %y = input \"y\" : i{w}\n  \
         %p = input \"p\" : i{n}\n"
    );
    let pe = if n < w {
        let k = if sext { "sext" } else { "zext" };
        writeln!(t, "  %pe = {k} %p : i{w}").unwrap();
        "%pe"
    } else {
        "%p"
    };
    let shifted = |t: &mut String, name: &str, from: &str, s: u32| -> String {
        if s == 0 || fault == Fault::ShiftIgnored {
            return from.to_owned();
        }
        writeln!(t, "  %k{name} = const 0x{s:x} : i{w}").unwrap();
        writeln!(t, "  %s{name} = shl {from}, %k{name} : i{w}").unwrap();
        format!("%s{name}")
    };
    let t1 = shifted(&mut t, "1", "%x", s1);
    let (m2, m3) = if product {
        writeln!(t, "  %m2 = mul %y, {pe} : i{w}").unwrap();
        writeln!(t, "  %m3 = mul {pe}, {pe} : i{w}").unwrap();
        ("%m2", "%m3")
    } else {
        ("%y", pe)
    };
    let t3 = shifted(&mut t, "3", m3, s3);
    let neg = |bit: u32| signs >> bit & 1 == 1 && fault != Fault::SignDropped;
    let first = if neg(0) {
        writeln!(t, "  %a0 = neg {t1} : i{w}").unwrap();
        "%a0".to_owned()
    } else {
        t1
    };
    let op2 = if neg(1) { "sub" } else { "add" };
    writeln!(t, "  %a1 = {op2} {first}, {m2} : i{w}").unwrap();
    let op3 = if neg(2) { "sub" } else { "add" };
    writeln!(t, "  %r = {op3} %a1, {t3} : i{w}").unwrap();
    writeln!(t, "  output \"o\" %r\n}}").unwrap();
    t
}

fn word(text: &str) -> WordIr {
    read_text(text, "t.wir")
        .unwrap_or_else(|d| panic!("{d:#?}\n{text}"))
        .0
}

fn configs(w: u32) -> Vec<Cfg> {
    let product = w <= 4;
    let n = (w / 2).max(1);
    let mut shifts = vec![0, w - 1];
    if w > 2 {
        shifts.push(1);
    }
    let mut out = Vec::new();
    for signs in 0..8 {
        for sext in [false, true] {
            for &s1 in &shifts {
                for &s3 in &shifts {
                    out.push(Cfg {
                        w,
                        n,
                        signs,
                        sext,
                        s1,
                        s3,
                        product,
                    });
                }
            }
        }
    }
    out
}

/// Whether the miter of the two texts is unsatisfiable: the two modules are equal on every input.
fn proved_equal(a: &str, b: &str) -> bool {
    let (ga, gb) = (
        to_model(&word(a), "top").unwrap(),
        to_model(&word(b), "top").unwrap(),
    );
    let spec = MiterSpec {
        clock: ClockSpec::None,
        resets: Vec::new(),
        reset_steps: 0,
        start_pairs: Vec::new(),
        constants: Vec::new(),
        ignored_outputs: Vec::new(),
        clock_pairs: None,
    };
    let miter = build(ga.model(), gb.model(), &spec, &Rules::exact()).unwrap();
    let aig: Aig = miter.model;
    let bads: Vec<ALit> = aig.bads().iter().map(|(_, l)| *l).collect();
    assert_ne!(bads.len(), 0);
    let mut s = BatSolver::new();
    let truth = Lit::pos(s.new_var());
    s.add_clause(&[truth]);
    let mut sat: BTreeMap<u32, Lit> = BTreeMap::new();
    let mut need: Vec<u32> = bads.iter().map(|l| l.var()).collect();
    let mut cone: Vec<u32> = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    while let Some(v) = need.pop() {
        if v == 0 || !seen.insert(v) {
            continue;
        }
        cone.push(v);
        if let Some(ANode::And(x, y)) = aig.node(v) {
            need.push(x.var());
            need.push(y.var());
        }
    }
    cone.sort_unstable();
    let lit_of = |sat: &BTreeMap<u32, Lit>, l: ALit| -> Lit {
        let base = if l.var() == 0 { !truth } else { sat[&l.var()] };
        if l.is_negated() { !base } else { base }
    };
    for v in &cone {
        let x = Lit::pos(s.new_var());
        sat.insert(*v, x);
        if let Some(ANode::And(p, q)) = aig.node(*v) {
            let (lp, lq) = (lit_of(&sat, p), lit_of(&sat, q));
            add_and(&mut s, x, lp, lq);
        }
    }
    let any: Vec<Lit> = bads.iter().map(|l| lit_of(&sat, *l)).collect();
    s.add_clause(&any);
    match s
        .solve(&[], Budget::conflicts(2_000_000), &Job::default())
        .unwrap()
    {
        SatResult::Unsat(_) => true,
        SatResult::Sat(_) => false,
        SatResult::Exhausted => panic!("the budget stopped the proof of {a}"),
    }
}

#[test]
fn the_encoding_is_proved_equal_to_the_plain_ops_with_products_to_4_bits_and_without_at_8_and_16() {
    for w in [1u32, 2, 3, 4, 8, 16] {
        // The 8 and 16 bit proofs take a few configurations each; the small widths all of them.
        let step = if w > 4 { 23 } else { 1 };
        for c in configs(w).into_iter().step_by(step) {
            assert!(
                proved_equal(&macc_text(c), &expanded_text(c, Fault::None)),
                "{c:?}"
            );
        }
    }
}

#[test]
fn a_fault_in_the_reference_is_found_by_the_proof() {
    for fault in [Fault::SignDropped, Fault::ExtSwapped, Fault::ShiftIgnored] {
        let found = configs(4)
            .into_iter()
            .any(|c| !proved_equal(&macc_text(c), &expanded_text(c, fault)));
        assert!(found, "{fault:?} is not found at 4 bits");
        let found = configs(8)
            .into_iter()
            .step_by(5)
            .any(|c| !proved_equal(&macc_text(c), &expanded_text(c, fault)));
        assert!(found, "{fault:?} is not found at 8 bits");
    }
}

fn eval_pair(ir: &WordIr, vals: &[(ValueId, Bits)]) -> Bits {
    let m = ir.modules()[0];
    let ev = Evaluator::new(ir, m).unwrap();
    let out = ev.eval(vals).unwrap();
    let o = ir
        .ops_of(m)
        .into_iter()
        .rfind(|o| ir.op_kind(*o) != OpKind::Output && ir.op_kind(*o) != OpKind::Input)
        .unwrap();
    let v = ValueId::new(ir.op_results(o).start);
    let got = &out.iter().find(|(x, _)| *x == v).unwrap().1;
    assert!(got.is_known());
    got.bits.clone()
}

fn inputs_of(ir: &WordIr) -> Vec<ValueId> {
    let m = ir.modules()[0];
    ir.ops_of(m)
        .into_iter()
        .filter(|o| ir.op_kind(*o) == OpKind::Input)
        .map(|o| ValueId::new(ir.op_results(o).start))
        .collect()
}

#[test]
fn the_evaluator_agrees_with_the_plain_ops_for_every_input_and_on_random_inputs() {
    let mut state = 0x2545_F491_4F6C_DD1Du64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for w in [1u32, 2, 3, 8, 16] {
        let step = if w > 3 { 17 } else { 3 };
        for c in configs(w).into_iter().step_by(step) {
            let (a, b) = (word(&macc_text(c)), word(&expanded_text(c, Fault::None)));
            let (ia, ib) = (inputs_of(&a), inputs_of(&b));
            let widths = [c.w, c.w, c.n];
            let patterns: Vec<[u64; 3]> = if w <= 3 {
                (0..1u64 << (2 * w + c.n))
                    .map(|k| [k & ((1 << w) - 1), (k >> w) & ((1 << w) - 1), k >> (2 * w)])
                    .collect()
            } else {
                (0..100)
                    .map(|_| [next(), next(), next()].map(|v| v >> 3))
                    .collect()
            };
            for p in patterns {
                let give = |ids: &[ValueId]| -> Vec<(ValueId, Bits)> {
                    ids.iter()
                        .zip(widths)
                        .zip(p)
                        .map(|((v, wd), x)| {
                            (*v, Bits::from_u64(wd, x & ((1u64 << wd) - 1)).unwrap())
                        })
                        .collect()
                };
                assert_eq!(
                    eval_pair(&a, &give(&ia)),
                    eval_pair(&b, &give(&ib)),
                    "{c:?} {p:?}"
                );
            }
        }
    }
}
