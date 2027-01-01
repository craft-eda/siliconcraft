//! Why this file is Rust: `expand_booth` against the evaluator on every input pattern of every
//! factor width from 1 to 9, both extensions and five result widths, which no text case can
//! sweep; and one wide product on seeded patterns.
//!
//! Each shape is a `macc` with one product term (added at shift 0, or subtracted at a shift),
//! or a lone `mul` of the extended factors, so the look-through of a `sext` or `zext` op, a
//! factor of the full width (read as a two's complement number) and a factor narrower than the
//! result (read with the extension of the term) all run. The pass runs with
//! `min_saved_stages = 0`, so every product is rewritten, and the output before and after is
//! compared by `ParallelEvaluator` on 64 patterns at a time.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    reason = "tests; a, b are factors, w a width"
)]

use sc_synth::{BoothCfg, BoothFault, expand_booth};
use sc_word::{Ext, MaccTerm, OpKind, OpSpec, ParallelEvaluator, ValueId, WordIr};

use crate::common::word_oracle::B;

/// How the product is written.
#[derive(Clone, Copy, Debug)]
enum Form {
    /// A `macc` of one product term: subtracted, at a shift.
    Term { sub: bool, shift: u32 },
    /// A lone `mul` of the factors extended by ops.
    Lone,
}

fn cfg() -> BoothCfg {
    BoothCfg {
        rows: true,
        min_saved_stages: 0,
        fault: None,
    }
}

/// A factor of `n` bits for a result of `w` bits: the input, cut to `w` bits when wider.
fn cut(b: &mut B, v: ValueId, n: u32, w: u32) -> ValueId {
    if n > w { b.extract(v, 0, w) } else { v }
}

/// The module: inputs `a` (`n` bits), `b` (`k` bits) and the extra inputs, output `y`.
fn build(n: u32, k: u32, ext: Ext, w: u32, form: Form) -> (WordIr, Vec<(ValueId, u32)>) {
    let mut b = B::new();
    let a = b.input("a", n);
    let c = b.input("b", k);
    let (fa, fb) = (cut(&mut b, a, n, w), cut(&mut b, c, k, w));
    let (na, nb) = (n.min(w), k.min(w));
    let y = match form {
        Form::Term { sub, shift } => {
            let ext = if na < w || nb < w { ext } else { Ext::None };
            let terms = [MaccTerm {
                sub,
                a: fa,
                b: Some(fb),
                ext,
                shift,
            }];
            b.op(OpSpec::Macc {
                terms: &terms,
                width: w,
            })
        }
        Form::Lone => {
            let kind = if ext == Ext::Sext {
                OpKind::Sext
            } else {
                OpKind::Zext
            };
            let xa = if na < w { b.ext(kind, fa, w) } else { fa };
            let xb = if nb < w { b.ext(kind, fb, w) } else { fb };
            b.n2(OpKind::Mul, xa, xb)
        }
    };
    b.out("y", y);
    (b.ir, vec![(a, n), (c, k)])
}

/// The value the output port `y` reads.
fn output(ir: &WordIr) -> ValueId {
    let m = ir.modules()[0];
    let op = ir
        .ops_of(m)
        .into_iter()
        .find(|o| ir.op_kind(*o) == OpKind::Output)
        .unwrap();
    ir.op_args(op)[0]
}

/// The planes of the inputs for 64 patterns: bit `i` of input `j` in lane `l` is the bit of
/// `pattern(l)` at the position of that input.
fn planes(ins: &[(ValueId, u32)], pattern: impl Fn(usize) -> Vec<u64>) -> Vec<Vec<u64>> {
    let rows: Vec<Vec<u64>> = (0..64).map(pattern).collect();
    ins.iter()
        .enumerate()
        .map(|(j, (_, n))| {
            (0..*n)
                .map(|i| {
                    let mut p = 0u64;
                    for (l, row) in rows.iter().enumerate() {
                        let word = row[j] >> i.min(63);
                        if i < 64 && word & 1 == 1 {
                            p |= 1 << l;
                        }
                    }
                    p
                })
                .collect()
        })
        .collect()
}

/// The output `y` of the module of `ev` on the planes.
fn eval(
    ev: &ParallelEvaluator<'_>,
    y: ValueId,
    ins: &[(ValueId, u32)],
    planes: &[Vec<u64>],
) -> (Vec<u64>, Vec<u64>) {
    let free: Vec<(ValueId, &[u64])> = ins
        .iter()
        .zip(planes)
        .map(|((v, _), p)| (*v, p.as_slice()))
        .collect();
    let vals = ev.eval(&free).unwrap();
    let y = vals.get(y).unwrap();
    (y.bits.to_vec(), y.care.to_vec())
}

/// The pass on the module of the shape, the old and the new output on every pattern.
fn exhaustive(n: u32, k: u32, ext: Ext, w: u32, form: Form) {
    let what = format!("{n} x {k} {ext:?} at {w}, {form:?}");
    if let Some(base) = first_difference((n, k, ext, w, form), cfg()) {
        panic!("{what}: the patterns from {base} differ");
    }
}

/// The first batch of patterns on which the module of the shape and its rewrite by `cfg`
/// differ, over every pattern.
fn first_difference(
    (n, k, ext, w, form): (u32, u32, Ext, u32, Form),
    cfg: BoothCfg,
) -> Option<u64> {
    let (ir, ins) = build(n, k, ext, w, form);
    let (out, counts) = expand_booth(&ir, &cfg).unwrap();
    let what = format!("{n} x {k} {ext:?} at {w}, {form:?}");
    assert_eq!(counts.rewritten, 1, "{what}: {counts:?}");
    assert!(
        out.ops_of(out.modules()[0])
            .iter()
            .all(|o| out.op_kind(*o) != OpKind::Mul),
        "{what}: a mul is left"
    );
    let (ea, ya) = (
        ParallelEvaluator::new(&ir, ir.modules()[0]).unwrap(),
        output(&ir),
    );
    let (eb, yb) = (
        ParallelEvaluator::new(&out, out.modules()[0]).unwrap(),
        output(&out),
    );
    let total = 1u64 << (n + k);
    let mut base = 0u64;
    while base < total {
        let p = planes(&ins, |l| {
            let q = (base + l as u64) % total;
            vec![q & ((1 << n) - 1), q >> n]
        });
        if eval(&ea, ya, &ins, &p) != eval(&eb, yb, &ins, &p) {
            return Some(base);
        }
        base += 64;
    }
    None
}

/// The sweep can fail: each fault of the rows (all but the tag, which no function shows) makes
/// some small shape differ.
#[test]
fn each_fault_of_the_rows_is_a_difference_of_the_sweep() {
    for fault in BoothFault::ALL
        .iter()
        .filter(|f| **f != BoothFault::DropTag)
    {
        let faulty = BoothCfg {
            fault: Some(*fault),
            ..cfg()
        };
        let mut found = false;
        'shapes: for n in 2..=5 {
            for k in 2..=5 {
                for ext in [Ext::Zext, Ext::Sext] {
                    for form in [
                        Form::Term {
                            sub: false,
                            shift: 0,
                        },
                        Form::Lone,
                    ] {
                        if first_difference((n, k, ext, n + k + 1, form), faulty).is_some() {
                            found = true;
                            break 'shapes;
                        }
                    }
                }
            }
        }
        assert!(found, "{fault:?} changes no function of the sweep");
    }
}

/// Every factor width from 1 to 9 with the extension `ext`, at the result widths 1, `n`,
/// `n + k - 1`, `n + k` and `n + k + 3`.
fn sweep(ext: Ext) {
    for n in 1..=9 {
        for k in 1..=9 {
            let mut widths = vec![1, n, n + k - 1, n + k, n + k + 3];
            widths.sort_unstable();
            widths.dedup();
            {
                for w in &widths {
                    let shift = (*w - 1).min(3);
                    for form in [
                        Form::Term {
                            sub: false,
                            shift: 0,
                        },
                        Form::Term { sub: true, shift },
                        Form::Lone,
                    ] {
                        exhaustive(n, k, ext, *w, form);
                    }
                }
            }
        }
    }
}

#[test]
fn booth_rows_keep_an_unsigned_product_on_every_pattern() {
    sweep(Ext::Zext);
}

#[test]
fn booth_rows_keep_a_signed_product_on_every_pattern() {
    sweep(Ext::Sext);
}

/// A signed 33 x 33 product subtracted from a 64-bit addend on 2000 seeded patterns.
#[test]
fn a_wide_signed_product_with_an_addend_keeps_its_value() {
    let mut b = B::new();
    let a = b.input("a", 33);
    let c = b.input("b", 33);
    let d = b.input("c", 64);
    let terms = [
        MaccTerm {
            sub: false,
            a: d,
            b: None,
            ext: Ext::None,
            shift: 0,
        },
        MaccTerm {
            sub: true,
            a,
            b: Some(c),
            ext: Ext::Sext,
            shift: 1,
        },
    ];
    let y = b.op(OpSpec::Macc {
        terms: &terms,
        width: 64,
    });
    b.out("y", y);
    let ins = vec![(a, 33), (c, 33), (d, 64)];
    let ir = b.ir;
    let (out, counts) = expand_booth(&ir, &cfg()).unwrap();
    assert_eq!(counts.rewritten, 1, "{counts:?}");
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let mut rows: Vec<Vec<u64>> = Vec::new();
    for _ in 0..2000 {
        let mask = (1u64 << 33) - 1;
        rows.push(vec![next() & mask, next() & mask, next()]);
    }
    let (ea, ya) = (
        ParallelEvaluator::new(&ir, ir.modules()[0]).unwrap(),
        output(&ir),
    );
    let (eb, yb) = (
        ParallelEvaluator::new(&out, out.modules()[0]).unwrap(),
        output(&out),
    );
    for chunk in rows.chunks(64) {
        let p = planes(&ins, |l| chunk[l % chunk.len()].clone());
        assert_eq!(eval(&ea, ya, &ins, &p), eval(&eb, yb, &ins, &p));
    }
}

/// With the knob off the pass changes nothing, and a product by a constant is no candidate.
#[test]
fn rows_off_and_a_constant_factor_leave_the_product() {
    let (ir, _) = build(8, 8, Ext::Zext, 16, Form::Lone);
    let (out, counts) = expand_booth(&ir, &BoothCfg::default()).unwrap();
    assert_eq!(counts, sc_synth::BoothCounts::default());
    assert!(
        out.ops_of(out.modules()[0])
            .iter()
            .any(|o| out.op_kind(*o) == OpKind::Mul)
    );
    let mut b = B::new();
    let a = b.input("a", 8);
    let k = b.k(8, 0x5b);
    let y = b.n2(OpKind::Mul, a, k);
    b.out("y", y);
    let (_, counts) = expand_booth(&b.ir, &cfg()).unwrap();
    assert_eq!((counts.rewritten, counts.constant), (0, 1), "{counts:?}");
}

/// The choice: a 3 x 3 product saves no stage and stays; a signed 8 x 8 product with an addend
/// saves one and is rewritten with the default of one stage.
#[test]
fn the_choice_takes_a_product_that_saves_a_stage() {
    let one = BoothCfg {
        rows: true,
        min_saved_stages: 1,
        fault: None,
    };
    let (ir, _) = build(3, 3, Ext::Zext, 6, Form::Lone);
    let (_, counts) = expand_booth(&ir, &one).unwrap();
    assert_eq!((counts.rewritten, counts.rejected), (0, 1), "{counts:?}");
    let mut b = B::new();
    let a = b.input("a", 8);
    let c = b.input("b", 8);
    let d = b.input("c", 4);
    let terms = [
        MaccTerm {
            sub: false,
            a: d,
            b: None,
            ext: Ext::Zext,
            shift: 0,
        },
        MaccTerm {
            sub: false,
            a,
            b: Some(c),
            ext: Ext::Sext,
            shift: 0,
        },
    ];
    let y = b.op(OpSpec::Macc {
        terms: &terms,
        width: 16,
    });
    b.out("y", y);
    let (_, counts) = expand_booth(&b.ir, &one).unwrap();
    assert_eq!((counts.rewritten, counts.rejected), (1, 0), "{counts:?}");
}
