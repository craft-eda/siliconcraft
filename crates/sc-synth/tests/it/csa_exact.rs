//! `csa_merge` joins an exact extension into the outer sum (`exact_extensions`): the function of
//! each shape is kept, exhaustively at widths 1 to 4, by SAT at 8 and 16 (the product at 16 on
//! sampled patterns: the miter of two multipliers is out of reach), and the join happens exactly
//! where the integer value of the inner tree provably fits.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "test code: the shapes are valid and name their operands a, b, c, k, n"
)]

use craft_word::{OpKind, ValueId, WordIr};
use sc_synth::{CsaCfg, CsaFault, csa_merge};

use crate::common::word_oracle::{B, exhaustive, proved_equal, try_sampled};

const WIDTHS: [u32; 6] = [1, 2, 3, 4, 8, 16];

fn bitlen(x: u32) -> u32 {
    32 - x.leading_zeros()
}

/// `zext(zext(a) * zext(b)) << 2 + c + zext(ci)`: the small FMA, a product of `k` bit factors at
/// `2k` bits, the sum at `2k + 2` bits.
fn fma(k: u32) -> WordIr {
    let mut b = B::new();
    let (a, x) = (b.input("a", k), b.input("b", k));
    let c = b.input("c", 2 * k + 2);
    let ci = b.input("ci", 1);
    let (za, zx) = (b.ext(OpKind::Zext, a, 2 * k), b.ext(OpKind::Zext, x, 2 * k));
    let p = b.n2(OpKind::Mul, za, zx);
    let zp = b.ext(OpKind::Zext, p, 2 * k + 2);
    let two = b.k(2 * k + 2, 2);
    let sh = b.n2(OpKind::Shl, zp, two);
    let s = b.n2(OpKind::Add, sh, c);
    let zc = b.ext(OpKind::Zext, ci, 2 * k + 2);
    let y = b.n2(OpKind::Add, s, zc);
    b.out("y", y);
    b.ir
}

/// The count of `k` bits added in `bitlen(k)` bits, zero-extended into a sum with `c`.
fn popcount(k: u32) -> WordIr {
    let mut b = B::new();
    let n = bitlen(k) + 1;
    let bits: Vec<ValueId> = (0..k).map(|i| b.input(&format!("b{i}"), 1)).collect();
    let c = b.input("c", n + 3);
    let mut acc = b.ext(OpKind::Zext, bits[0], n);
    for x in &bits[1..] {
        let z = b.ext(OpKind::Zext, *x, n);
        acc = b.n2(OpKind::Add, acc, z);
    }
    let z = b.ext(OpKind::Zext, acc, n + 3);
    let y = b.n2(OpKind::Add, z, c);
    b.out("y", y);
    b.ir
}

/// `sext(sext(a) + sext(b) - 1) + c`: the sum of two `k` bit values and the constant -1 in
/// `k + 1` bits lies in `-2^k - 1 .. 2^k - 2`, which does not fit for `-2^k - 1`; with `+ 1`
/// the range is `-2^k + 1 .. 2^k - 1` and fits. The signed exact case uses `+ 1`.
fn signed(k: u32, constant: u64) -> WordIr {
    let mut b = B::new();
    let n = k + 1;
    let (a, x) = (b.input("a", k), b.input("b", k));
    let c = b.input("c", n + 3);
    let (sa, sx) = (b.ext(OpKind::Sext, a, n), b.ext(OpKind::Sext, x, n));
    let one = b.k(n, constant);
    let s = b.n2(OpKind::Add, sa, sx);
    let s = b.n2(OpKind::Add, s, one);
    let z = b.ext(OpKind::Sext, s, n + 3);
    let y = b.n2(OpKind::Add, z, c);
    b.out("y", y);
    b.ir
}

fn merged(ir: &WordIr) -> (WordIr, u64) {
    let (m, ev) = csa_merge(ir, &CsaCfg::default()).unwrap();
    (m, ev.joined)
}

fn same(name: &str, w: u32, before: &WordIr, after: &WordIr, sat: bool) {
    if w <= 4 {
        exhaustive(before, after);
    } else if sat {
        proved_equal(before, after);
    } else if let Err(e) = try_sampled(before, after, 3000) {
        panic!("{name} at {w}: {e}");
    }
}

/// Each shape keeps its function when its extension joins, and the extension does join.
#[test]
fn a_joined_extension_keeps_the_function() {
    for w in WIDTHS {
        let ir = fma(w);
        let (m, joined) = merged(&ir);
        assert_eq!(joined, 1, "fma at {w}");
        same("fma", w, &ir, &m, w <= 8);
        let ir = popcount(w);
        let (m, joined) = merged(&ir);
        assert_eq!(joined, u64::from(w > 1), "popcount at {w}");
        same("popcount", w, &ir, &m, true);
        let ir = signed(w, 1);
        let (m, joined) = merged(&ir);
        assert_eq!(joined, 1, "signed at {w}");
        same("signed", w, &ir, &m, true);
    }
}

/// A sum whose range does not fit stays an operand and keeps its function: the constant -1 makes
/// the signed range reach `-2^k - 1`.
#[test]
fn a_sum_that_does_not_fit_is_not_joined() {
    for w in WIDTHS {
        let ir = signed(w, (1u64 << (w + 1)) - 1);
        let (m, joined) = merged(&ir);
        assert_eq!(joined, 0, "signed at {w}");
        same("signed", w, &ir, &m, true);
    }
}

/// The faults of the bound join what must stay: each is a different function at a small width.
#[test]
fn the_faults_of_the_bound_change_the_function() {
    // `zext(a - b)` joins with the lower bound ignored, and the function differs.
    let mut b = B::new();
    let (x, y) = (b.input("a", 3), b.input("b", 3));
    let c = b.input("c", 7);
    let d = b.input("d", 7);
    let (zx, zy) = (b.ext(OpKind::Zext, x, 5), b.ext(OpKind::Zext, y, 5));
    let s = b.n2(OpKind::Sub, zx, zy);
    let z = b.ext(OpKind::Zext, s, 7);
    let t = b.n2(OpKind::Add, z, c);
    let o = b.n2(OpKind::Add, t, d);
    b.out("y", o);
    let ir = b.ir;
    assert_eq!(merged(&ir).1, 0);
    let cfg = CsaCfg {
        fault: Some(CsaFault::LowerBoundIgnored),
        ..CsaCfg::default()
    };
    let (m, ev) = csa_merge(&ir, &cfg).unwrap();
    assert_eq!(ev.joined, 1);
    assert!(
        crate::common::word_oracle::try_exhaustive(&ir, &m).is_err(),
        "the faulted join must change the function"
    );
}

/// The pattern set off: nothing joins, and the other forms are as before.
#[test]
fn exact_extensions_off_joins_nothing() {
    for w in [2u32, 4] {
        let ir = fma(w);
        let cfg = CsaCfg {
            exact: false,
            ..CsaCfg::default()
        };
        let (m, ev) = csa_merge(&ir, &cfg).unwrap();
        assert_eq!(ev.joined, 0);
        exhaustive(&ir, &m);
    }
}
