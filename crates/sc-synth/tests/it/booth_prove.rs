//! Why this file is Rust: the proof of the golden side for the products of `legalize_booth`
//! (`booth_prove.rs`) is a library step with no text form: it reads two Word IRs and the claims
//! of a run.
//!
//! Every shape of the sweep of `legalize_booth.rs` that the pass rewrites is proved; each fault
//! of the pass fails the step of the proof it breaks ((a) to (d)); a claim that does not read
//! the term fails the factors; the golden side with a fault leaves every product a product
//! (`SYN1734`), and its lowering is then the AND rows, which the rows of a correct netlist side
//! match by function and never differ from.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "tests; a, b are the factors, w the width"
)]

use std::collections::BTreeSet;

use craft_bit::{BitIr, name_key};
use craft_db::LibSet;
use craft_kernel::Job;
use craft_sat::{BatSolver, Budget};
use craft_word::{Ext, MaccTerm, OpKind, OpSpec, WordIr};
use sc_check::{CheckOpts, OutStatus, check_comb, comb_cut, pair};
use sc_synth::booth_prove::{Step, golden_booth, prove_booth};
use sc_synth::{
    BoothCfg, BoothFault, BoothMode, BoothRecord, LowerOpts, MatchLib,
    legalize_booth_with_evidence, lower,
};

use crate::common::word_oracle::B;

fn always(fault: Option<BoothFault>) -> BoothCfg {
    BoothCfg {
        mode: BoothMode::Always,
        fault,
        ..BoothCfg::default()
    }
}

/// `y = c + (+/-) (a * b) << shift` modulo `2^w` with `a` of `n` and `b` of `k` bits read with
/// `ext`; with `lone` a lone `mul` of the extended factors.
fn product(n: u32, k: u32, ext: Ext, w: u32, (sub, shift, lone): (bool, u32, bool)) -> WordIr {
    let mut b = B::new();
    let x = b.input("a", n);
    let z = b.input("b", k);
    // A factor wider than the result is cut to it.
    let (x, n) = if n > w {
        (b.extract(x, 0, w), w)
    } else {
        (x, n)
    };
    let (z, k) = if k > w {
        (b.extract(z, 0, w), w)
    } else {
        (z, k)
    };
    let y = if lone {
        let kind = if ext == Ext::Sext {
            OpKind::Sext
        } else {
            OpKind::Zext
        };
        let xa = if n < w { b.ext(kind, x, w) } else { x };
        let xb = if k < w { b.ext(kind, z, w) } else { z };
        b.n2(OpKind::Mul, xa, xb)
    } else {
        let c = b.input("c", w);
        let ext = if n < w || k < w { ext } else { Ext::None };
        let terms = [
            MaccTerm {
                sub: false,
                a: c,
                b: None,
                ext: Ext::None,
                shift: 0,
            },
            MaccTerm {
                sub,
                a: x,
                b: Some(z),
                ext,
                shift,
            },
        ];
        b.op(OpSpec::Macc {
            terms: &terms,
            width: w,
        })
    };
    b.out("y", y);
    b.ir
}

/// The verdicts of the proof of the pass run with `fault` on `ir`.
fn verdicts(ir: &WordIr, fault: Option<BoothFault>) -> Vec<Result<(), (Step, String)>> {
    let (after, counts, ev) = legalize_booth_with_evidence(ir, &always(fault)).unwrap();
    assert_eq!(counts.rewritten as usize, ev.products.len());
    prove_booth(ir, &after, &ev)
}

/// Every product the pass rewrites is proved: factor widths 1 to 7, both extensions, result
/// widths from 1 to the full product and beyond, a subtracted product at a shift and a lone
/// `mul` (the look-through of a `sext` or `zext` op).
#[test]
fn every_rewritten_product_is_proved() {
    let mut seen = 0;
    for n in 1..=7 {
        for k in 1..=7 {
            for ext in [Ext::Zext, Ext::Sext] {
                let mut widths = vec![1, n, n + k - 1, n + k, n + k + 3];
                widths.sort_unstable();
                widths.dedup();
                for w in widths {
                    for form in [
                        (false, 0, false),
                        (true, (w - 1).min(3), false),
                        (false, 0, true),
                    ] {
                        let ir = product(n, k, ext, w, form);
                        for v in verdicts(&ir, None) {
                            seen += 1;
                            assert!(v.is_ok(), "{n} x {k} {ext:?} at {w} {form:?}: {v:?}");
                        }
                    }
                }
            }
        }
    }
    assert!(seen > 500, "{seen}");
}

/// Each fault of the pass that changes the function fails the step of the proof it breaks.
#[test]
fn each_fault_fails_its_step() {
    let want = [
        (BoothFault::TwoAsOne, Step::Digits),
        (BoothFault::WindowShifted, Step::Digits),
        (BoothFault::NegDropped, Step::Rows),
        (BoothFault::SignPositive, Step::Rows),
        (BoothFault::CarryInUnmasked, Step::Rows),
        (BoothFault::TopDigitDropped, Step::Recoding),
        (BoothFault::KeepOld, Step::Placement),
    ];
    // A signed 8 x 8 product with an addend in 20 bits and a subtracted one at a shift.
    for form in [(false, 0, false), (true, 2, false)] {
        let ir = product(8, 8, Ext::Sext, 20, form);
        assert!(verdicts(&ir, None).iter().all(Result::is_ok));
        for (fault, step) in want {
            let v = verdicts(&ir, Some(fault));
            assert_eq!(v.len(), 1, "{fault:?}");
            match &v[0] {
                Err((s, why)) => assert_eq!(*s, step, "{fault:?}: {why}"),
                Ok(()) => panic!("{fault:?} is proved"),
            }
        }
    }
    // The tag is no function: its fault is proved.
    let ir = product(8, 8, Ext::Sext, 20, (false, 0, false));
    assert!(
        verdicts(&ir, Some(BoothFault::DropTag))
            .iter()
            .all(Result::is_ok)
    );
}

/// A claim that does not read the term, or a square, fails the factors.
#[test]
fn a_claim_that_does_not_read_the_term_is_not_proved() {
    let ir = product(8, 8, Ext::Sext, 20, (false, 0, false));
    let (after, _, ev) = legalize_booth_with_evidence(&ir, &always(None)).unwrap();
    let mut wrong = ev.clone();
    wrong.products[0].x.signed = !wrong.products[0].x.signed;
    let v = prove_booth(&ir, &after, &wrong);
    assert!(matches!(&v[0], Err((Step::Factors, _))), "{v:?}");
    // A square: one value times itself.
    let mut b = B::new();
    let x = b.input("a", 6);
    let y = b.op(OpSpec::Macc {
        terms: &[MaccTerm {
            sub: false,
            a: x,
            b: Some(x),
            ext: Ext::Zext,
            shift: 0,
        }],
        width: 12,
    });
    b.out("y", y);
    let v = verdicts(&b.ir, None);
    assert!(
        matches!(&v[0], Err((Step::Factors, why)) if why.contains("itself")),
        "{v:?}"
    );
}

fn record() -> BoothRecord {
    BoothRecord::of_cfg(&always(None))
}

fn lowered(ir: &WordIr) -> BitIr {
    let libs = LibSet {
        corner: String::new(),
        libs: Vec::new(),
    };
    lower(ir, &libs, &MatchLib::cellless(), &LowerOpts::default())
        .unwrap_or_else(|d| panic!("{d:#?}"))
        .bit
}

/// The statuses of the outputs of two Bit IRs of the module `top`.
fn statuses(a: &BitIr, b: &BitIr) -> Vec<OutStatus> {
    let top = |bit: &BitIr| {
        bit.modules()
            .into_iter()
            .find(|m| bit.module_name(*m) == "top")
            .unwrap()
    };
    let (ma, mb) = (top(a), top(b));
    let (ka, kb) = (name_key(a, ma), name_key(b, mb));
    let pairs = pair(&comb_cut(a, ma), &comb_cut(b, mb), &ka, &kb).unwrap();
    let opts = CheckOpts {
        sim_words: 4,
        budget: Budget::conflicts(200_000),
        escalation: 0,
        members: 1,
        local: false,
        seed: 5,
    };
    check_comb(
        (a, ma),
        (b, mb),
        &pairs,
        &opts,
        &mut BatSolver::new(),
        &Job::default(),
    )
    .unwrap()
    .outputs
    .into_iter()
    .map(|o| o.1)
    .collect()
}

/// The golden side proves and keeps the rows of a correct run; with a fault of the pass on the
/// golden side only, every product is left a product (`SYN1734`), and its AND rows against the
/// rows of the correct netlist side are equal or open, never different.
#[test]
fn a_fault_on_the_golden_side_leaves_the_product_and_never_differs() {
    let ir = product(6, 6, Ext::Sext, 14, (false, 0, false));
    let clean = golden_booth(&ir, &record(), &BTreeSet::new(), None).unwrap();
    assert_eq!((clean.proved, clean.excluded), (1, 0));
    assert!(clean.notes.is_empty(), "{:?}", clean.notes);
    let (good, _) = clean.rewritten.unwrap();
    let netlist_side = lowered(&good);
    for fault in BoothFault::ALL
        .iter()
        .copied()
        .filter(|f| *f != BoothFault::DropTag)
    {
        let g = golden_booth(&ir, &record(), &BTreeSet::new(), Some(fault)).unwrap();
        assert_eq!((g.proved, g.excluded), (0, 1), "{fault:?}");
        assert!(g.rewritten.is_none(), "{fault:?}");
        assert_eq!(g.notes.len(), 1, "{fault:?}");
        assert_eq!(g.notes[0].code().as_str(), "SYN1734", "{fault:?}");
        let golden_side = lowered(&ir);
        let s = statuses(&golden_side, &netlist_side);
        assert_eq!(s.len(), 14, "one status for each bit of y");
        assert!(
            s.iter().all(|o| !matches!(o, OutStatus::Differs(_))),
            "{fault:?}: {s:?}"
        );
    }
    // A record of a run that changed nothing runs nothing here.
    let off = BoothRecord::of_cfg(&BoothCfg {
        mode: BoothMode::Never,
        ..BoothCfg::default()
    });
    let g = golden_booth(&ir, &off, &BTreeSet::new(), None).unwrap();
    assert!(g.rewritten.is_none() && g.proved == 0);
}

/// An op outside the rewritten products that the run changed fails (d) for every product of its
/// module. Mutation: without `changed_outside` in `prove_booth` the product is proved.
#[test]
fn a_change_outside_the_products_is_not_proved() {
    let mut b = B::new();
    let x = b.input("a", 8);
    let z = b.input("b", 8);
    let c = b.input("c", 16);
    let y = b.op(OpSpec::Macc {
        terms: &[MaccTerm {
            sub: false,
            a: x,
            b: Some(z),
            ext: Ext::Sext,
            shift: 0,
        }],
        width: 16,
    });
    b.out("y", y);
    let d = b.n2(OpKind::Sub, c, c);
    b.out("d", d);
    let ir = b.ir;
    let (mut after, _, ev) = legalize_booth_with_evidence(&ir, &always(None)).unwrap();
    assert!(prove_booth(&ir, &after, &ev).iter().all(Result::is_ok));
    let m = after.modules()[0];
    let sub = after
        .ops_of(m)
        .into_iter()
        .find(|o| after.op_kind(*o) == OpKind::Sub)
        .unwrap();
    // `c - c` becomes `c + c`.
    let c = after.op_args(sub)[0];
    let plain = MaccTerm {
        sub: false,
        a: c,
        b: None,
        ext: Ext::None,
        shift: 0,
    };
    after
        .rewrite_op(
            sub,
            OpSpec::Macc {
                terms: &[plain, plain],
                width: 16,
            },
        )
        .unwrap();
    let v = prove_booth(&ir, &after, &ev);
    assert!(
        matches!(&v[0], Err((Step::Placement, why)) if why.contains("outside")),
        "{v:?}"
    );
}
