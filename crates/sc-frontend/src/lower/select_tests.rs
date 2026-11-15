//! A select above a select with a computed index (IEEE 1800-2023 11.5.1, 7.4), read and written.
//!
//! The recorded fixtures `sel_nested_read` and `sel_nested_write` are lowered and the Word IR is
//! evaluated, and every output is compared with a model written from the words of the standard,
//! not from the lowering: a select picks the elements of a value that its indices name, an
//! index outside the dimension reads x and writes nothing, and the selects of a left side are
//! followed bit by bit from the variable (`pick` on the positions of the bits). The exchange
//! builder makes the forms that slang does not accept (a select after an indexed part select,
//! `a[s +: 8][3:0]`), which the exchange can carry.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::many_single_char_names,
    clippy::too_many_lines,
    clippy::type_complexity,
    reason = "test arithmetic on small widths"
)]

use std::collections::BTreeMap;

use sc_word::OpKind;

use super::eval::{Built, Dc, OPTS, eval};
use super::{Lowered, lower};
use crate::exchange::build::{ExBuilder, ModBuilder, span};
use crate::exchange::model::{Exchange, Expr, PartDir, Type, VarKind};

// ----- the model -----

/// A dimension `[left:right]`.
#[derive(Clone, Copy)]
struct Dim(i32, i32);

impl Dim {
    /// The position of the element with index `idx` from the lowest one, or `None` when the
    /// index is outside the dimension (a descending dimension has the right bound lowest, an
    /// ascending one the left bound).
    fn pos(self, idx: i128) -> Option<usize> {
        let (lo, hi) = (
            i128::from(self.0.min(self.1)),
            i128::from(self.0.max(self.1)),
        );
        if idx < lo || idx > hi {
            return None;
        }
        let p = if self.0 >= self.1 {
            idx - i128::from(self.1)
        } else {
            i128::from(self.1) - idx
        };
        Some(p as usize)
    }

    fn descending(self) -> bool {
        self.0 >= self.1
    }
}

/// The indices that `[s +: w]` (`up`) or `[s -: w]` names, the leftmost first (11.5.1): a
/// descending dimension has the base at the lowest or highest index, an ascending one has the
/// first (leftmost) index at the base for `+:` and at the end for `-:`.
fn part(dim: Dim, up: bool, s: i128, w: i128) -> Vec<i128> {
    match (dim.descending(), up) {
        (true, true) => (s..s + w).rev().collect(),
        (true, false) => (s - w + 1..=s).rev().collect(),
        (false, true) => (s..s + w).collect(),
        (false, false) => (s - w + 1..=s).collect(),
    }
}

/// The indices of the range `[a:b]`, the leftmost first.
fn range(a: i128, b: i128) -> Vec<i128> {
    if a >= b {
        (b..=a).rev().collect()
    } else {
        (a..=b).collect()
    }
}

/// The bits of `v` that the indices `idxs` (leftmost first) name in a value with elements of
/// `elem` bits along `dim`, lowest bit first: an element outside the dimension has no bits
/// (`None`).
fn pick<T: Clone>(v: &[Option<T>], dim: Dim, elem: usize, idxs: &[i128]) -> Vec<Option<T>> {
    let mut out = Vec::with_capacity(idxs.len() * elem);
    for idx in idxs.iter().rev() {
        match dim.pos(*idx) {
            Some(p) => {
                assert!(
                    (p + 1) * elem <= v.len(),
                    "the model's dimension is too big"
                );
                out.extend_from_slice(&v[p * elem..(p + 1) * elem]);
            }
            None => out.extend(std::iter::repeat_n(None, elem)),
        }
    }
    out
}

type Bits = Vec<Option<bool>>;

fn bits_of(v: u128, w: usize) -> Bits {
    (0..w).map(|i| Some(v >> i & 1 == 1)).collect()
}

/// The positions `0..w` of the bits of a variable, to follow a left side.
fn positions(w: usize) -> Vec<Option<usize>> {
    (0..w).map(Some).collect()
}

/// `v` with the bits at `at` replaced by the bits of `data` (lowest first); a bit with no
/// position is not written.
fn written(v: u128, at: &[Option<usize>], data: u128) -> u128 {
    let mut out = v;
    for (j, p) in at.iter().enumerate() {
        if let Some(p) = p {
            out = out & !(1u128 << p) | (data >> j & 1) << p;
        }
    }
    out
}

fn mask(w: usize) -> u128 {
    if w >= 128 { u128::MAX } else { (1 << w) - 1 }
}

/// A pseudo-random sequence.
struct Rng(u128);

impl Rng {
    fn next(&mut self, w: usize) -> u128 {
        self.0 = self
            .0
            .wrapping_mul(0x2545_f491_4f6c_dd1d_0000_0000_0000_0001)
            .wrapping_add(0x1405_7b7e_f767_814f);
        (self.0 >> 29) & mask(w)
    }
}

// ----- the harness -----

fn recorded(name: &str) -> Lowered {
    let path = format!("{}/tests/exchange/{name}.json", crate::manifest_dir());
    let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let ex = crate::exchange::read(&bytes).unwrap_or_else(|d| panic!("{name}: {d:?}"));
    lowered(&ex)
}

fn lowered(ex: &Exchange) -> Lowered {
    let l = lower(ex, &OPTS, None).unwrap_or_else(|d| panic!("lowering failed: {d:#?}"));
    let r = sc_word::verify(
        &l.ir,
        &sc_db::Design::new().dp_regions,
        &sc_word::VerifyOptions::structural(0),
    );
    assert!(r.diags.is_empty(), "{:?}", r.diags);
    l
}

/// The outputs of the top module for the inputs `ins` (0 for an input that is not given), with
/// the don't-care bits read as 0 and as 1: a bit that differs is a don't care.
fn run(l: &Lowered, ins: &[(&str, u128)]) -> BTreeMap<String, (u128, u128)> {
    let b = Built {
        ir: l.ir.clone(),
        m: l.tops[0],
        reads: Vec::new(),
        diags: Vec::new(),
    };
    let full: Vec<(String, u128)> =
        l.ir.ops_of(l.tops[0])
            .into_iter()
            .filter(|o| l.ir.op_kind(*o) == OpKind::Input)
            .map(|o| {
                let name = l.ir.str(sc_word::StrId::new(l.ir.op_attr(o)[0])).to_owned();
                let v = ins.iter().find(|(n, _)| *n == name).map_or(0, |(_, v)| *v);
                (name, v)
            })
            .collect();
    let refs: Vec<(&str, u128)> = full.iter().map(|(n, v)| (n.as_str(), *v)).collect();
    let zero = eval(&b, &refs, Dc::Zero);
    let ones = eval(&b, &refs, Dc::Ones);
    zero.into_iter()
        .map(|(k, z)| {
            let o = ones[&k];
            (k, (z, o))
        })
        .collect()
}

/// Whether output `name` has `want` (`None` is a don't care bit) in every bit.
fn same(out: &BTreeMap<String, (u128, u128)>, name: &str, want: &[Option<bool>]) -> bool {
    let (z, o) = out[name];
    want.iter().enumerate().all(|(i, w)| match w {
        Some(b) => (z >> i & 1 == 1) == *b && (o >> i & 1 == 1) == *b,
        None => (z >> i & 1) != (o >> i & 1),
    })
}

fn show(v: &[Option<bool>]) -> String {
    v.iter()
        .rev()
        .map(|b| match b {
            Some(true) => '1',
            Some(false) => '0',
            None => 'x',
        })
        .collect()
}

fn got(out: &BTreeMap<String, (u128, u128)>, name: &str, w: usize) -> String {
    let (z, o) = out[name];
    (0..w)
        .rev()
        .map(|i| match (z >> i & 1, o >> i & 1) {
            (1, 1) => '1',
            (0, 0) => '0',
            _ => 'x',
        })
        .collect()
}

fn check(out: &BTreeMap<String, (u128, u128)>, name: &str, want: &[Option<bool>], ctx: &str) {
    assert!(
        same(out, name, want),
        "{name} ({ctx}): got {}, want {}",
        got(out, name, want.len()),
        show(want)
    );
}

/// The starts of 64 and 70 bits that a naive sum or a narrow offset would get wrong, next to
/// small ones.
const WIDE: [u128; 16] = [
    0,
    1,
    4,
    5,
    7,
    8,
    (1 << 32) - 4,
    1 << 32,
    (1 << 32) + 1,
    (1 << 32) + 4,
    1 << 63,
    (1 << 63) + 5,
    u64::MAX as u128 - 3,
    u64::MAX as u128,
    (1 << 64) + 1,
    (1 << 69) + 4,
];

// ----- the recorded fixtures -----

/// The model values of the arrays of the fixtures.
struct Vars {
    m: u128,
    n: u128,
    q: u128,
    t: u128,
}

impl Vars {
    fn random(rng: &mut Rng) -> Vars {
        Vars {
            m: rng.next(32),
            n: rng.next(32),
            q: rng.next(15),
            t: rng.next(64),
        }
    }
}

/// `v[idx0][idx1]`... with the dimensions `dims` (each with the bits of its elements).
fn walk<T: Clone>(v: &[Option<T>], steps: &[(Dim, usize, Vec<i128>)]) -> Vec<Option<T>> {
    let mut cur = v.to_vec();
    for (dim, elem, idxs) in steps {
        cur = pick(&cur, *dim, *elem, idxs);
    }
    cur
}

fn signed5(s: i32) -> u128 {
    (s as u128) & 0x1f
}

/// The indices `(k, j, b, s)` of the narrow sweeps. Every start `s` of the signed 5-bit range
/// (all 32 values) goes with a few rows and columns at the edges of the dimensions (the row
/// and column that are the last inside, the first outside, and the extremes), and every row,
/// column and bit goes with the starts at the edges of the parts (before the part, at its first
/// and last bit, and past its end).
fn grid() -> Vec<(i128, i128, i128, i128)> {
    let mut out = Vec::new();
    // Starts at the edges of the 5-bit range and around the 8-bit and 4-bit windows.
    for s in [-16, -5, -1, 0, 1, 4, 5, 8, 9, 15] {
        out.push((0, 0, 0, s));
        out.push((3, 5, 0, s));
        out.push((1, 7, 1, s));
    }
    // Every row (3 is outside `q`), every element and bit choice once, at fewer starts.
    for (k, j) in [(0, 4), (1, 7), (2, 5), (3, 0)] {
        for s in [-4, -1, 0, 4, 9] {
            out.push((k, j, k & 1, s));
        }
    }
    out
}

#[test]
fn reads_of_a_select_above_a_computed_select_follow_the_standard() {
    let l = recorded("sel_nested_read");
    let mut rng = Rng(7);
    let (md, nd) = (Dim(3, 0), Dim(0, 3));
    for round in 0..2 {
        let v = Vars::random(&mut rng);
        let (m, n, q, t) = (
            bits_of(v.m, 32),
            bits_of(v.n, 32),
            bits_of(v.q, 15),
            bits_of(v.t, 64),
        );
        // `r` and `u` of the fixture.
        let m3lo = walk(&m, &[(md, 8, vec![3]), (Dim(7, 0), 1, range(3, 0))]);
        let n1 = walk(&n, &[(nd, 8, vec![1]), (Dim(0, 7), 1, range(0, 3))]);
        let m1 = walk(&m, &[(md, 8, vec![1])]);
        let r: Bits = [m1.clone(), n1, m3lo].concat();
        let urow = |x: i128| -> Bits {
            // u[x] = {n[x], m[x], 8'(q[x])} is assigned in three cases by the fixture.
            match x {
                0 => walk(&m, &[(md, 8, range(2, 0))]),
                1 => [
                    walk(&m, &[(md, 8, vec![0])]),
                    walk(&m, &[(md, 8, vec![1])]),
                    walk(&m, &[(md, 8, vec![3])]),
                ]
                .concat(),
                _ => [
                    walk(&n, &[(nd, 8, vec![3])]),
                    walk(&n, &[(nd, 8, vec![2])]),
                    walk(&n, &[(nd, 8, vec![0])]),
                ]
                .concat(),
            }
        };
        for (k, j, b, s) in grid() {
            let ins = [
                ("m", v.m),
                ("n", v.n),
                ("q", v.q),
                ("t", v.t),
                ("s", signed5(s as i32)),
                ("k", k as u128),
                ("j", j as u128),
                ("b", b as u128),
            ];
            let o = run(&l, &ins);
            let ctx = format!("round {round} k={k} j={j} b={b} s={s}");
            let outer = |a: &Bits, d: Dim, e: usize| pick(a, d, e, &[k]);
            let mk = outer(&m, md, 8);
            let nk = outer(&n, nd, 8);
            let qk = pick(&q, Dim(2, 0), 5, &[k]);
            check(
                &o,
                "up",
                &pick(&mk, Dim(7, 0), 1, &part(Dim(7, 0), true, s, 4)),
                &ctx,
            );
            check(
                &o,
                "dn",
                &pick(&mk, Dim(7, 0), 1, &part(Dim(7, 0), false, s, 4)),
                &ctx,
            );
            check(&o, "bit_", &pick(&mk, Dim(7, 0), 1, &[j]), &ctx);
            check(
                &o,
                "asc_up",
                &pick(&nk, Dim(0, 7), 1, &part(Dim(0, 7), true, s, 4)),
                &ctx,
            );
            check(
                &o,
                "asc_dn",
                &pick(&nk, Dim(0, 7), 1, &part(Dim(0, 7), false, s, 4)),
                &ctx,
            );
            check(&o, "asc_bit", &pick(&nk, Dim(0, 7), 1, &[j]), &ctx);
            check(
                &o,
                "rows3",
                &pick(&qk, Dim(4, 0), 1, &part(Dim(4, 0), true, s, 3)),
                &ctx,
            );
            check(&o, "odd_bit", &pick(&qk, Dim(4, 0), 1, &[j]), &ctx);
            let tk = walk(&t, &[(Dim(1, 0), 32, vec![b]), (Dim(3, 0), 8, vec![k])]);
            check(
                &o,
                "t3",
                &pick(&tk, Dim(7, 0), 1, &part(Dim(7, 0), true, s, 2)),
                &ctx,
            );
            check(&o, "rng", &pick(&mk, Dim(7, 0), 1, &range(5, 3)), &ctx);
            let rarr = &r[0..12];
            let rb = pick(rarr, Dim(1, 0), 6, &[b]);
            check(
                &o,
                "mem",
                &pick(&rb, Dim(5, 0), 1, &part(Dim(5, 0), true, s, 2)),
                &ctx,
            );
            // An unpacked array: an invalid index reads x.
            let row: Bits = if (0..3).contains(&k) {
                urow(k)
            } else {
                vec![None; 24]
            };
            let e = pick(&row, Dim(2, 0), 8, &[j]);
            check(
                &o,
                "unp",
                &pick(&e, Dim(7, 0), 1, &part(Dim(7, 0), true, s, 2)),
                &ctx,
            );
        }
        // Starts of 64 and 70 bits, signed and unsigned.
        for k in 0..4i128 {
            let mk = pick(&m, md, 8, &[k]);
            for w in WIDE {
                let signed = w as u64 as i64;
                let ins = [
                    ("m", v.m),
                    ("k", k as u128),
                    ("s64", w & u128::from(u64::MAX)),
                    ("ss64", w & u128::from(u64::MAX)),
                    ("s70", w & mask(70)),
                ];
                let o = run(&l, &ins);
                let ctx = format!("round {round} k={k} w={w:#x}");
                let up = |s: i128| pick(&mk, Dim(7, 0), 1, &part(Dim(7, 0), true, s, 4));
                check(&o, "wide_u", &up((w & u128::from(u64::MAX)) as i128), &ctx);
                check(&o, "wide_s", &up(i128::from(signed)), &ctx);
                check(&o, "wide_70", &up((w & mask(70)) as i128), &ctx);
            }
        }
    }
}

#[test]
fn writes_of_a_select_above_a_computed_select_follow_the_standard() {
    let l = recorded("sel_nested_write");
    let mut rng = Rng(11);
    let (md, nd) = (Dim(3, 0), Dim(0, 3));
    for round in 0..1 {
        let v = Vars::random(&mut rng);
        let d = rng.next(4);
        let pm = positions(32);
        let pn = positions(32);
        let pq = positions(15);
        let pt = positions(64);
        // The initial value of `r` and of `unp` as the fixture builds them.
        let (m, n) = (bits_of(v.m, 32), bits_of(v.n, 32));
        let m3lo = walk(&m, &[(md, 8, vec![3]), (Dim(7, 0), 1, range(3, 0))]);
        let n1 = walk(&n, &[(nd, 8, vec![1]), (Dim(0, 7), 1, range(0, 3))]);
        let m1 = walk(&m, &[(md, 8, vec![1])]);
        let r0: u128 = to_u(&[m1, n1, m3lo].concat());
        for (k, j, b, s) in grid() {
            let ins = [
                ("m", v.m),
                ("n", v.n),
                ("q", v.q),
                ("t", v.t),
                ("s", signed5(s as i32)),
                ("k", k as u128),
                ("j", j as u128),
                ("b", b as u128),
                ("d4", d),
                ("d3", d & 7),
                ("d2", d & 3),
                ("d1", d & 1),
            ];
            let o = run(&l, &ins);
            let ctx = format!("round {round} k={k} j={j} b={b} s={s} d={d:#x}");
            let up = |dim: Dim, w, u| part(dim, u, s, w);
            let at = |p: &[Option<usize>], steps: &[(Dim, usize, Vec<i128>)]| walk(p, steps);
            let var = |name: &str, init: u128, w: usize, pos: Vec<Option<usize>>, data: u128| {
                let want = bits_of(written(init, &pos, data), w);
                check(&o, name, &want, &ctx);
            };
            let elem = |dim: Dim, e: usize, i: i128| (dim, e, vec![i]);
            let prt = |dim: Dim, w: i128, u: bool| (dim, 1usize, up(dim, w, u));
            var(
                "up",
                v.m,
                32,
                at(&pm, &[elem(md, 8, k), prt(Dim(7, 0), 4, true)]),
                d,
            );
            var(
                "dn",
                v.m,
                32,
                at(&pm, &[elem(md, 8, k), prt(Dim(7, 0), 4, false)]),
                d,
            );
            var(
                "bit_",
                v.m,
                32,
                at(&pm, &[elem(md, 8, k), (Dim(7, 0), 1, vec![j])]),
                d & 1,
            );
            var(
                "asc_up",
                v.n,
                32,
                at(&pn, &[elem(nd, 8, k), prt(Dim(0, 7), 4, true)]),
                d,
            );
            var(
                "asc_dn",
                v.n,
                32,
                at(&pn, &[elem(nd, 8, k), prt(Dim(0, 7), 4, false)]),
                d,
            );
            var(
                "asc_bit",
                v.n,
                32,
                at(&pn, &[elem(nd, 8, k), (Dim(0, 7), 1, vec![j])]),
                d & 1,
            );
            var(
                "rows3",
                v.q,
                15,
                at(&pq, &[elem(Dim(2, 0), 5, k), prt(Dim(4, 0), 3, true)]),
                d & 7,
            );
            var(
                "odd_bit",
                v.q,
                15,
                at(&pq, &[elem(Dim(2, 0), 5, k), (Dim(4, 0), 1, vec![j])]),
                d & 1,
            );
            var(
                "t3",
                v.t,
                64,
                at(
                    &pt,
                    &[
                        elem(Dim(1, 0), 32, b),
                        elem(Dim(3, 0), 8, k),
                        prt(Dim(7, 0), 2, true),
                    ],
                ),
                d & 3,
            );
            var(
                "rng",
                v.m,
                32,
                at(&pm, &[elem(md, 8, k), (Dim(7, 0), 1, range(5, 3))]),
                d & 7,
            );
            // `r.arr` is the low 12 bits of `r`.
            let parr = positions(12);
            var(
                "mem",
                r0,
                16,
                at(&parr, &[elem(Dim(1, 0), 6, b), prt(Dim(5, 0), 2, true)]),
                d & 3,
            );
            // `unp[x]` is {n[x], m[x], 8'(q[x])}.
            for x in 0..3i128 {
                let init = to_u(&unp_row(
                    &bits_of(v.m, 32),
                    &bits_of(v.n, 32),
                    &bits_of(v.q, 15),
                    x,
                ));
                let pos = if x == k {
                    at(
                        &positions(24),
                        &[elem(Dim(2, 0), 8, j), prt(Dim(7, 0), 2, true)],
                    )
                } else {
                    vec![None; 2]
                };
                var(&format!("unp[{x}]"), init, 24, pos, d & 3);
            }
        }
        // Starts of 64 and 70 bits, signed and unsigned.
        for k in [0, 3i128] {
            for w in WIDE.into_iter().step_by(3).chain([WIDE[7], WIDE[13]]) {
                let signed = w as u64 as i64;
                let ins = [
                    ("m", v.m),
                    ("k", k as u128),
                    ("d4", d),
                    ("s64", w & u128::from(u64::MAX)),
                    ("ss64", w & u128::from(u64::MAX)),
                    ("s70", w & mask(70)),
                ];
                let o = run(&l, &ins);
                let ctx = format!("round {round} k={k} w={w:#x}");
                let pos = |s: i128| {
                    walk(
                        &pm,
                        &[
                            (md, 8, vec![k]),
                            (Dim(7, 0), 1, part(Dim(7, 0), true, s, 4)),
                        ],
                    )
                };
                for (name, s) in [
                    ("wide_u", (w & u128::from(u64::MAX)) as i128),
                    ("wide_s", i128::from(signed)),
                    ("wide_70", (w & mask(70)) as i128),
                ] {
                    let want = bits_of(written(v.m, &pos(s), d), 32);
                    check(&o, name, &want, &ctx);
                }
            }
        }
    }
}

/// The value of known bits.
fn to_u(b: &[Option<bool>]) -> u128 {
    b.iter()
        .enumerate()
        .fold(0, |v, (i, x)| v | u128::from(x.expect("a known bit")) << i)
}

/// `{n[x], m[x], 8'(q[x])}` of the write fixture.
fn unp_row(m: &Bits, n: &Bits, q: &Bits, x: i128) -> Bits {
    let nx = pick(n, Dim(0, 3), 8, &[x]);
    let mx = pick(m, Dim(3, 0), 8, &[x]);
    let mut qx = pick(q, Dim(2, 0), 5, &[x]);
    qx.resize(8, Some(false));
    [qx, mx, nx].concat()
}

// ----- the forms that only the exchange can carry -----

/// What the select above the computed one is.
#[derive(Clone, Copy)]
enum Outer {
    /// `[hi:lo]` with constant bounds.
    Range(i32, i32),
    /// `[i]` with the 4-bit input `i`.
    Index,
    /// `.m`, a member of 4 bits at bit 2 of the inner part.
    Member,
}

/// `x[s +: 8][outer]` or `x[s -: 8][outer]` of the 16-bit `x` with the bounds `bounds` and the
/// start `s` of `sw` bits (signed or not). A read assigns it to the output `y`; a write is
/// `v = x; v[s +: 8][outer] = d;` with `y = v`, the data `d` (4 bits) or `d1` (1 bit).
fn nested(
    bounds: (i32, i32),
    (up, sw, signed): (bool, u32, bool),
    outer: Outer,
    write: bool,
) -> Exchange {
    let mut b = ExBuilder::new();
    let (t1, t4, t8, t16) = (
        b.bits(1, false, true),
        b.bits(4, false, true),
        b.bits(8, false, true),
        b.bits(16, false, true),
    );
    let ts = b.bits(sw, signed, false);
    let ti = b.bits(4, false, false);
    let mut m = b.module("t");
    let x = m.input("x", t16);
    let s = m.input("s", ts);
    let i = m.input("i", ti);
    let d = m.input("d", t4);
    let d1 = m.input("d1", t1);
    let (data, ty) = match outer {
        Outer::Range(..) | Outer::Member => (d, t4),
        Outer::Index => (d1, t1),
    };
    let y = m.output("y", if write { t16 } else { ty });
    let make = |m: &mut ModBuilder<'_>, base: u32| {
        let rs = m.refv(s);
        let inner = m.expr(Expr::Part {
            base,
            start: rs,
            width: 8,
            dir: if up { PartDir::Up } else { PartDir::Down },
            left: bounds.0,
            right: bounds.1,
            elem: 1,
            ty: t8,
            span: span(),
        });
        match outer {
            Outer::Range(hi, lo) => m.expr(Expr::Range {
                base: inner,
                msb: i64::from(hi),
                lsb: i64::from(lo),
                left: 7,
                right: 0,
                elem: 1,
                ty,
                span: span(),
            }),
            Outer::Member => m.expr(Expr::Member {
                base: inner,
                lo: 2,
                width: 4,
                ty,
                span: span(),
            }),
            Outer::Index => {
                let ri = m.refv(i);
                m.expr(Expr::Index {
                    base: inner,
                    index: ri,
                    left: 7,
                    right: 0,
                    elem: 1,
                    ty,
                    span: span(),
                })
            }
        }
    };
    if write {
        let v = m.var("v", VarKind::Variable, t16);
        let (rx, lv) = (m.refv(x), m.refv(v));
        let init = m.stmt_assign(lv, rx, false);
        let base = m.refv(v);
        let target = make(&mut m, base);
        let rd = m.refv(data);
        let store = m.stmt_assign(target, rd, false);
        let body = m.stmt_block(&[init, store]);
        m.proc_comb(body);
        let (rv, ly) = (m.refv(v), m.refv(y));
        m.assign(ly, rv);
    } else {
        let base = m.refv(x);
        let sel = make(&mut m, base);
        let ly = m.refv(y);
        m.assign(ly, sel);
    }
    m.done();
    b.finish(&[0])
}

/// The model of `x[s +- 8][outer]` as the positions of the bits it names, lowest first.
fn nested_positions(
    bounds: (i32, i32),
    (up, s): (bool, i128),
    outer: Outer,
    i: i128,
) -> Vec<Option<usize>> {
    let dim = Dim(bounds.0, bounds.1);
    let inner = pick(&positions(16), dim, 1, &part(dim, up, s, 8));
    match outer {
        Outer::Range(hi, lo) => pick(&inner, Dim(7, 0), 1, &range(i128::from(hi), i128::from(lo))),
        Outer::Index => pick(&inner, Dim(7, 0), 1, &[i]),
        Outer::Member => inner[2..6].to_vec(),
    }
}

#[test]
fn a_select_above_an_indexed_part_select_reads_and_writes_by_composition() {
    let mut rng = Rng(3);
    let forms = [
        // `a[s +: 8][3:0]`, `a[s -: 8][i]` and their ascending twins.
        ((15, 0), true, Outer::Range(3, 0)),
        ((15, 0), false, Outer::Index),
        ((0, 15), true, Outer::Range(3, 0)),
        ((0, 15), false, Outer::Index),
        ((15, 0), true, Outer::Index),
        ((0, 15), false, Outer::Range(5, 2)),
        // A constant range that sticks out of the inner part at the top, at the bottom, and
        // wholly (a write reaches only the bits inside).
        ((15, 0), true, Outer::Range(9, 6)),
        ((0, 15), true, Outer::Range(2, -1)),
        ((15, 0), false, Outer::Range(12, 9)),
        // A member above an indexed part select: the member arm of the steps.
        ((15, 0), true, Outer::Member),
        ((0, 15), false, Outer::Member),
    ];
    for (bounds, up, outer) in forms {
        // A signed start of 6 bits, an unsigned one of 5 bits, and starts of 64 and 70 bits.
        for (sw, signed) in [
            (6u32, true),
            (5, false),
            (64, false),
            (64, true),
            (70, false),
        ] {
            let read = lowered(&nested(bounds, (up, sw, signed), outer, false));
            let wr = lowered(&nested(bounds, (up, sw, signed), outer, true));
            let (min, max) = if signed {
                (-(1i128 << (sw - 1)), (1i128 << (sw - 1)) - 1)
            } else {
                (0, (1i128 << sw) - 1)
            };
            let starts: Vec<i128> = if sw <= 6 {
                (min..=max).collect()
            } else {
                // The wide starts, their negatives, and a few beside them.
                WIDE.iter()
                    .flat_map(|w| {
                        let w = (w & mask(sw as usize)) as i128;
                        let w = if signed && w > max {
                            w - (1i128 << sw)
                        } else {
                            w
                        };
                        [w, -w, w - 9, w + 9]
                    })
                    .filter(|s| (min..=max).contains(s))
                    .collect()
            };
            for s in starts {
                let raw = (s as u128) & mask(sw as usize);
                for i in 0..16i128 {
                    if !matches!(outer, Outer::Index) && i > 0 {
                        break;
                    }
                    let x = rng.next(16);
                    let d = rng.next(4);
                    let ins = [
                        ("x", x),
                        ("s", raw),
                        ("i", i as u128),
                        ("d", d),
                        ("d1", d & 1),
                    ];
                    let at = nested_positions(bounds, (up, s), outer, i);
                    let ctx =
                        format!("{bounds:?} up={up} sw={sw} signed={signed} s={s} i={i} x={x:#x}");
                    let o = run(&read, &ins);
                    let want: Bits = at.iter().map(|p| p.map(|p| x >> p & 1 == 1)).collect();
                    check(&o, "y", &want, &ctx);
                    let o = run(&wr, &ins);
                    let data = if matches!(outer, Outer::Index) {
                        d & 1
                    } else {
                        d
                    };
                    let want = bits_of(written(x, &at, data), 16);
                    check(&o, "y", &want, &ctx);
                }
            }
        }
    }
}

#[test]
fn a_start_wider_than_the_evaluator_lowers_and_verifies() {
    // The test interpreter holds 128 bits, and the offset of a start of 128 or 200 bits has
    // more (`max(width, 32) + 26` plus the bits of the sum): the lowering must still verify,
    // every constant it compares with being sign extended to that width.
    for (bounds, up, outer) in [
        ((15, 0), true, Outer::Range(3, 0)),
        ((0, 15), false, Outer::Index),
    ] {
        for (sw, signed) in [(128u32, false), (128, true), (200, false), (200, true)] {
            for write in [false, true] {
                let l = lowered(&nested(bounds, (up, sw, signed), outer, write));
                let widest =
                    l.ir.ops_of(l.tops[0])
                        .into_iter()
                        .flat_map(|o| l.ir.op_results(o))
                        .map(|v| l.ir.value_width(sc_word::ValueId::new(v)))
                        .max()
                        .unwrap();
                if write {
                    assert!(widest >= sw + 26 + 2, "{widest} bits for a start of {sw}");
                }
            }
        }
    }
}

/// The bits of `f` of the row `k` of an array of the struct `{a[3:0], f[5:0]}` (`f` is in the
/// low bits of a packed struct), as a view of values or positions.
fn member_f<T: Clone>(v: &[Option<T>], dim: Dim, k: i128) -> Vec<Option<T>> {
    pick(v, dim, 10, &[k])[0..6].to_vec()
}

#[test]
fn a_member_above_a_computed_select_reads_and_writes_by_the_standard() {
    let l = recorded("sel_nested_member");
    let mut rng = Rng(5);
    let (dd, da) = (Dim(2, 0), Dim(0, 2));
    for _ in 0..2 {
        let (ps, pa) = (rng.next(30), rng.next(30));
        let (d6, d2) = (rng.next(6), rng.next(2));
        for (k, _, _, s) in grid() {
            let ins = [
                ("ps_in", ps),
                ("pa_in", pa),
                ("k", k as u128),
                ("s", signed5(s as i32)),
                ("d6", d6),
                ("d2", d2 & 3),
            ];
            let o = run(&l, &ins);
            let ctx = format!("k={k} s={s} ps={ps:#x} pa={pa:#x} d6={d6:#x} d2={d2}");
            let (vs, va) = (bits_of(ps, 30), bits_of(pa, 30));
            let f_d = member_f(&vs, dd, k);
            let f_a = member_f(&va, da, k);
            let sub =
                |f: &[Option<bool>], up: bool| pick(f, Dim(5, 0), 1, &part(Dim(5, 0), up, s, 2));
            check(&o, "rf", &f_d, &ctx);
            check(&o, "rfu", &sub(&f_d, true), &ctx);
            check(&o, "rfd", &sub(&f_d, false), &ctx);
            check(&o, "raf", &f_a, &ctx);
            check(&o, "rau", &sub(&f_a, true), &ctx);
            // Writes: the positions of the bits of `f`, then of the part of it.
            let (pd, pas) = (positions(30), positions(30));
            let (at_d, at_a) = (member_f(&pd, dd, k), member_f(&pas, da, k));
            let sub_p =
                |f: &[Option<usize>], up: bool| pick(f, Dim(5, 0), 1, &part(Dim(5, 0), up, s, 2));
            let w =
                |init: u128, at: &[Option<usize>], data: u128| bits_of(written(init, at, data), 30);
            check(&o, "wf", &w(ps, &at_d, d6), &ctx);
            check(&o, "wu", &w(ps, &sub_p(&at_d, true), d2 & 3), &ctx);
            check(&o, "wd", &w(ps, &sub_p(&at_d, false), d2 & 3), &ctx);
            check(&o, "waf", &w(pa, &at_a, d6), &ctx);
            check(&o, "wau", &w(pa, &sub_p(&at_a, true), d2 & 3), &ctx);
        }
    }
}

/// `x[a:b][outer]` of the 16-bit `x` with the bounds `bounds`, the inner range constant (inside
/// `x`, partly outside it or wholly outside it). A read assigns it to the output `y`; a write
/// is `v = x; v[a:b][outer] = d;` with `y = v`.
fn const_inner(bounds: (i32, i32), (a, b): (i32, i32), outer: Outer, write: bool) -> Exchange {
    let mut bd = ExBuilder::new();
    let w = (a - b).unsigned_abs() + 1;
    let (t1, t4, t16, tw) = (
        bd.bits(1, false, true),
        bd.bits(4, false, true),
        bd.bits(16, false, true),
        bd.bits(w, false, true),
    );
    let ti = bd.bits(4, false, false);
    let mut m = bd.module("t");
    let x = m.input("x", t16);
    let i = m.input("i", ti);
    let d = m.input("d", t4);
    let d1 = m.input("d1", t1);
    let (data, ty) = match outer {
        Outer::Range(..) | Outer::Member => (d, t4),
        Outer::Index => (d1, t1),
    };
    let y = m.output("y", if write { t16 } else { ty });
    let make = |m: &mut ModBuilder<'_>, base: u32| {
        let inner = m.expr(Expr::Range {
            base,
            msb: i64::from(a),
            lsb: i64::from(b),
            left: bounds.0,
            right: bounds.1,
            elem: 1,
            ty: tw,
            span: span(),
        });
        let (left, right) = (i32::try_from(w).unwrap() - 1, 0);
        match outer {
            Outer::Range(hi, lo) => m.expr(Expr::Range {
                base: inner,
                msb: i64::from(hi),
                lsb: i64::from(lo),
                left,
                right,
                elem: 1,
                ty,
                span: span(),
            }),
            Outer::Index => {
                let ri = m.refv(i);
                m.expr(Expr::Index {
                    base: inner,
                    index: ri,
                    left,
                    right,
                    elem: 1,
                    ty,
                    span: span(),
                })
            }
            Outer::Member => unreachable!("no member of a range in these forms"),
        }
    };
    if write {
        let v = m.var("v", VarKind::Variable, t16);
        let (rx, lv) = (m.refv(x), m.refv(v));
        let init = m.stmt_assign(lv, rx, false);
        let base = m.refv(v);
        let target = make(&mut m, base);
        let rd = m.refv(data);
        let store = m.stmt_assign(target, rd, false);
        let body = m.stmt_block(&[init, store]);
        m.proc_comb(body);
        let (rv, ly) = (m.refv(v), m.refv(y));
        m.assign(ly, rv);
    } else {
        let base = m.refv(x);
        let sel = make(&mut m, base);
        let ly = m.refv(y);
        m.assign(ly, sel);
    }
    m.done();
    bd.finish(&[0])
}

#[test]
fn a_constant_range_below_a_select_is_clipped_bit_by_bit_like_a_computed_one() {
    // IEEE 1800-2023 11.5.1, page 296: a part select that is partly out of range reads x for
    // the bits out of range and, written, affects only the bits in range; one wholly out of
    // range reads x and has no effect. A select of that range selects bits of it, so the bits of
    // the range that are out of range are not written, whether the select above is computed
    // or constant, and a bit selected past the range is not written either.
    let mut rng = Rng(9);
    let desc: [(i32, i32); 7] = [
        (11, 4),  // inside
        (18, 13), // partly out at the top
        (2, -3),  // partly out at the bottom
        (22, 19), // wholly out above
        (-1, -4), // wholly out below
        (15, 12), // inside, at the top edge
        (16, 15), // one bit out at the top
    ];
    for bounds in [(15, 0), (0, 15)] {
        for (a, b) in desc {
            // An ascending dimension writes the range from the low index to the high one.
            let (a, b) = if bounds.0 < bounds.1 { (b, a) } else { (a, b) };
            let w = (a - b).unsigned_abs() + 1;
            let outers = [Outer::Index, Outer::Range(3, 0), Outer::Range(5, 2)];
            for outer in outers {
                let read = lowered(&const_inner(bounds, (a, b), outer, false));
                let wr = lowered(&const_inner(bounds, (a, b), outer, true));
                let dim = Dim(bounds.0, bounds.1);
                let inner = pick(&positions(16), dim, 1, &range(i128::from(a), i128::from(b)));
                let top = Dim(i32::try_from(w).unwrap() - 1, 0);
                for i in 0..16i128 {
                    let at = match outer {
                        Outer::Index => pick(&inner, top, 1, &[i]),
                        Outer::Range(hi, lo) => {
                            if i > 0 {
                                break;
                            }
                            pick(&inner, top, 1, &range(i128::from(hi), i128::from(lo)))
                        }
                        Outer::Member => unreachable!(),
                    };
                    let (x, d) = (rng.next(16), rng.next(4));
                    let ins = [("x", x), ("i", i as u128), ("d", d), ("d1", d & 1)];
                    let ctx = format!("{bounds:?} [{a}:{b}] i={i} x={x:#x}");
                    let want: Bits = at.iter().map(|p| p.map(|p| x >> p & 1 == 1)).collect();
                    check(&run(&read, &ins), "y", &want, &ctx);
                    let data = if matches!(outer, Outer::Index) {
                        d & 1
                    } else {
                        d
                    };
                    let want = bits_of(written(x, &at, data), 16);
                    check(&run(&wr, &ins), "y", &want, &format!("write {ctx}"));
                }
            }
        }
    }
}

#[test]
fn a_selected_slice_of_an_unpacked_array_that_sticks_out_is_rtl0263() {
    // u[0:3][k] = d;  over `logic [7:0] u [0:2]`: the slice has the element 3, which is
    // outside the dimension; 7.4.5 gives no meaning to selecting from it, so it is an error and
    // not a write that does nothing.
    let mut b = ExBuilder::new();
    let (t2, t8) = (b.bits(2, false, false), b.bits(8, false, false));
    let at = b.array(t8, 0, 2);
    let slice_ty = b.array(t8, 0, 3);
    let mut m = b.module("t");
    let (k, d) = (m.input("k", t2), m.input("d", t8));
    let u = m.var("u", VarKind::Variable, at);
    let base = m.refv(u);
    let sl = m.expr(Expr::Range {
        base,
        msb: 0,
        lsb: 3,
        left: 0,
        right: 2,
        elem: 8,
        ty: slice_ty,
        span: span(),
    });
    let rk = m.refv(k);
    let target = m.expr(Expr::Index {
        base: sl,
        index: rk,
        left: 0,
        right: 3,
        elem: 8,
        ty: t8,
        span: span(),
    });
    let rd = m.refv(d);
    let store = m.stmt_assign(target, rd, false);
    m.proc_comb(store);
    m.done();
    let ex = b.finish(&[0]);
    let errs = lower(&ex, &OPTS, None).unwrap_err();
    let first = errs
        .iter()
        .find(|e| e.severity() == sc_api::diag::Severity::Error)
        .expect("an error");
    assert_eq!(first.code(), crate::codes::RTL0263, "{first:?}");
    assert_eq!(
        first.message,
        "a slice of an unpacked array that sticks out of its dimension is selected again, which the standard does not define"
    );
}

// ----- the rows of a packed array under other selects -----

/// The index input of an element select.
#[derive(Clone, Copy)]
enum Ix {
    /// `k`, 2 bits unsigned.
    K,
    /// `ks`, 3 bits signed.
    Ks,
}

#[derive(Clone, Copy)]
enum Kind {
    /// `[a:b]` with constant bounds.
    Slice(i64, i64),
    /// `[ix]`.
    Idx(Ix),
    /// `[s +: w]` with the 5-bit signed `s`.
    Part(u32),
    /// `.f`: `w` bits at bit `lo` of the value.
    Member(u32),
}

/// One select of a chain: of a value with the dimension `dim`, elements of `elem` bits, giving
/// `out` bits.
#[derive(Clone, Copy)]
struct Layer {
    kind: Kind,
    dim: (i32, i32),
    elem: u32,
    out: u32,
}

const fn layer(kind: Kind, dim: (i32, i32), elem: u32, out: u32) -> Layer {
    Layer {
        kind,
        dim,
        elem,
        out,
    }
}

/// The chain `layers` (the first is applied to the variable) on a variable of `base_w` bits. A
/// read assigns it to `y`; a write is `v = x; v<chain> = d;` with `y = v`.
fn layered(base_w: u32, layers: &[Layer], write: bool) -> Exchange {
    let mut b = ExBuilder::new();
    let out_w = layers.last().unwrap().out;
    let tb = b.bits(base_w, false, true);
    let tout = b.bits(out_w, false, true);
    let (tk, tks, ts) = (
        b.bits(2, false, false),
        b.bits(3, true, false),
        b.bits(5, true, false),
    );
    let tys: Vec<u32> = layers.iter().map(|l| b.bits(l.out, false, true)).collect();
    let mut m = b.module("t");
    let x = m.input("x", tb);
    let k = m.input("k", tk);
    let ks = m.input("ks", tks);
    let s = m.input("s", ts);
    let d = m.input("d", tout);
    let y = m.output("y", if write { tb } else { tout });
    let make = |m: &mut ModBuilder<'_>, base: u32| {
        let mut cur = base;
        for (l, ty) in layers.iter().zip(&tys) {
            let (left, right) = l.dim;
            let ty = *ty;
            cur = match l.kind {
                Kind::Slice(a, c) => m.expr(Expr::Range {
                    base: cur,
                    msb: a,
                    lsb: c,
                    left,
                    right,
                    elem: l.elem,
                    ty,
                    span: span(),
                }),
                Kind::Idx(ix) => {
                    let index = m.refv(if matches!(ix, Ix::K) { k } else { ks });
                    m.expr(Expr::Index {
                        base: cur,
                        index,
                        left,
                        right,
                        elem: l.elem,
                        ty,
                        span: span(),
                    })
                }
                Kind::Part(w) => {
                    let start = m.refv(s);
                    m.expr(Expr::Part {
                        base: cur,
                        start,
                        width: w,
                        dir: PartDir::Up,
                        left,
                        right,
                        elem: l.elem,
                        ty,
                        span: span(),
                    })
                }
                Kind::Member(lo) => m.expr(Expr::Member {
                    base: cur,
                    lo,
                    width: l.out,
                    ty,
                    span: span(),
                }),
            };
        }
        cur
    };
    if write {
        let v = m.var("v", VarKind::Variable, tb);
        let (rx, lv) = (m.refv(x), m.refv(v));
        let init = m.stmt_assign(lv, rx, false);
        let base = m.refv(v);
        let target = make(&mut m, base);
        let rd = m.refv(d);
        let store = m.stmt_assign(target, rd, false);
        let body = m.stmt_block(&[init, store]);
        m.proc_comb(body);
        let (rv, ly) = (m.refv(v), m.refv(y));
        m.assign(ly, rv);
    } else {
        let base = m.refv(x);
        let sel = make(&mut m, base);
        let ly = m.refv(y);
        m.assign(ly, sel);
    }
    m.done();
    b.finish(&[0])
}

/// The positions of the variable bits that the chain names, lowest first, from the words of the
/// standard: an index outside its dimension names no bits.
fn layered_positions(
    base_w: usize,
    layers: &[Layer],
    (k, ks, s): (i128, i128, i128),
) -> Vec<Option<usize>> {
    let mut cur = positions(base_w);
    for l in layers {
        let dim = Dim(l.dim.0, l.dim.1);
        let el = l.elem as usize;
        cur = match l.kind {
            Kind::Slice(a, c) => pick(&cur, dim, el, &range(i128::from(a), i128::from(c))),
            Kind::Idx(Ix::K) => pick(&cur, dim, el, &[k]),
            Kind::Idx(Ix::Ks) => pick(&cur, dim, el, &[ks]),
            Kind::Part(w) => pick(&cur, dim, el, &part(dim, true, s, i128::from(w))),
            Kind::Member(lo) => cur[lo as usize..(lo + l.out) as usize].to_vec(),
        };
    }
    cur
}

#[test]
fn rows_of_a_packed_array_under_other_selects_follow_the_standard() {
    // 11.5.1, page 296: a select that is partly out of range reads x for those bits and,
    // written, affects only the bits in range; an index out of range, also a negative one, names
    // nothing. `q: logic [3:0][7:0]`, `m: logic [3:0][7:0]`, `w: struct packed {a[3:0];
    // b[5:0]} [2:0]`, `n: logic [0:3][0:7]`.
    use Ix::{K, Ks};
    use Kind::{Idx, Member, Part, Slice};
    let d4 = (3, 0);
    let cases: Vec<(&str, u32, Vec<Layer>)> = vec![
        // A constant slice that sticks out below the row: `q[4:2][k][1:0]`, `.f`, `[s +: 2]`.
        (
            "q[4:2][k][1:0]",
            32,
            vec![
                layer(Slice(4, 2), d4, 8, 24),
                layer(Idx(K), (2, 0), 8, 8),
                layer(Slice(1, 0), (7, 0), 1, 2),
            ],
        ),
        (
            "q[4:2][k].f",
            32,
            vec![
                layer(Slice(4, 2), d4, 8, 24),
                layer(Idx(K), (2, 0), 8, 8),
                layer(Member(2), (0, 0), 1, 4),
            ],
        ),
        (
            "q[4:2][k][s+:2]",
            32,
            vec![
                layer(Slice(4, 2), d4, 8, 24),
                layer(Idx(K), (2, 0), 8, 8),
                layer(Part(2), (7, 0), 1, 2),
            ],
        ),
        (
            "q[1:-1][ks][3:0]",
            32,
            vec![
                layer(Slice(1, -1), d4, 8, 24),
                layer(Idx(Ks), (2, 0), 8, 8),
                layer(Slice(3, 0), (7, 0), 1, 4),
            ],
        ),
        // A range above the row that sticks out of the row.
        (
            "m[k][9:6]",
            32,
            vec![layer(Idx(K), d4, 8, 8), layer(Slice(9, 6), (7, 0), 1, 4)],
        ),
        (
            "m[k][-1:-2]",
            32,
            vec![layer(Idx(K), d4, 8, 8), layer(Slice(-1, -2), (7, 0), 1, 2)],
        ),
        (
            "n[k][6:9]",
            32,
            vec![
                layer(Idx(K), (0, 3), 8, 8),
                layer(Slice(6, 9), (0, 7), 1, 4),
            ],
        ),
        // A signed index, negative and too big.
        (
            "m[ks][3:0]",
            32,
            vec![layer(Idx(Ks), d4, 8, 8), layer(Slice(3, 0), (7, 0), 1, 4)],
        ),
        (
            "m[ks][s+:4]",
            32,
            vec![layer(Idx(Ks), d4, 8, 8), layer(Part(4), (7, 0), 1, 4)],
        ),
        // Negative indices are inside: `r: logic [1:-2][7:0]`, so the sign of `ks` matters.
        (
            "r[ks][3:0]",
            32,
            vec![
                layer(Idx(Ks), (1, -2), 8, 8),
                layer(Slice(3, 0), (7, 0), 1, 4),
            ],
        ),
        (
            "m[ks][k]",
            32,
            vec![layer(Idx(Ks), d4, 8, 8), layer(Idx(K), (7, 0), 1, 1)],
        ),
        // A member of a row at a non-zero offset, the members of different widths.
        (
            "w[k].a",
            30,
            vec![
                layer(Idx(K), (2, 0), 10, 10),
                layer(Member(6), (0, 0), 1, 4),
            ],
        ),
        (
            "w[k].b",
            30,
            vec![
                layer(Idx(K), (2, 0), 10, 10),
                layer(Member(0), (0, 0), 1, 6),
            ],
        ),
        (
            "w[ks].a[s+:2]",
            30,
            vec![
                layer(Idx(Ks), (2, 0), 10, 10),
                layer(Member(6), (0, 0), 1, 4),
                layer(Part(2), (3, 0), 1, 2),
            ],
        ),
    ];
    let mut rng = Rng(21);
    for (name, base_w, layers) in &cases {
        let read = lowered(&layered(*base_w, layers, false));
        let wr = lowered(&layered(*base_w, layers, true));
        let out_w = layers.last().unwrap().out as usize;
        for k in 0..4i128 {
            for ks in -4..4i128 {
                for s in [-12, -3, -2, -1, 0, 1, 2, 5, 6, 7, 8, 9, 12i128] {
                    let (x, d) = (rng.next(*base_w as usize), rng.next(out_w));
                    let ins = [
                        ("x", x),
                        ("k", k as u128),
                        ("ks", (ks as u128) & 7),
                        ("s", (s as u128) & 31),
                        ("d", d),
                    ];
                    let at = layered_positions(*base_w as usize, layers, (k, ks, s));
                    let ctx = format!("{name} k={k} ks={ks} s={s} x={x:#x} d={d:#x}");
                    let want: Bits = at.iter().map(|p| p.map(|p| x >> p & 1 == 1)).collect();
                    check(&run(&read, &ins), "y", &want, &ctx);
                    let want = bits_of(written(x, &at, d), *base_w as usize);
                    check(&run(&wr, &ins), "y", &want, &format!("write {ctx}"));
                }
            }
        }
    }
}

/// The cases of a computed element select of a packed array that is the whole left side, or
/// under another such select (`c[k][ks]`). `m: logic [3:0][7:0]`, `n: logic [0:3][0:7]`,
/// `r: logic [1:-2][7:0]`, `w: struct packed {a[3:0]; b[5:0]} [2:0]`,
/// `c: logic [3:0][3:0][2:0]`, and `q: logic [3:0][7:0]` under a slice that sticks out.
fn whole_rows() -> Vec<(&'static str, u32, Vec<Layer>)> {
    use Ix::{K, Ks};
    use Kind::{Idx, Slice};
    let d4 = (3, 0);
    vec![
        ("m[k]", 32, vec![layer(Idx(K), d4, 8, 8)]),
        ("m[ks]", 32, vec![layer(Idx(Ks), d4, 8, 8)]),
        ("n[k]", 32, vec![layer(Idx(K), (0, 3), 8, 8)]),
        ("n[ks]", 32, vec![layer(Idx(Ks), (0, 3), 8, 8)]),
        ("r[ks]", 32, vec![layer(Idx(Ks), (1, -2), 8, 8)]),
        ("w[k]", 30, vec![layer(Idx(K), (2, 0), 10, 10)]),
        (
            "c[k][ks]",
            48,
            vec![layer(Idx(K), d4, 12, 12), layer(Idx(Ks), d4, 3, 3)],
        ),
        (
            "c[ks][k]",
            48,
            vec![layer(Idx(Ks), d4, 12, 12), layer(Idx(K), d4, 3, 3)],
        ),
        (
            "q[4:2][k]",
            32,
            vec![layer(Slice(4, 2), d4, 8, 24), layer(Idx(K), (2, 0), 8, 8)],
        ),
    ]
}

#[test]
fn a_computed_element_select_as_the_whole_left_side_follows_the_standard() {
    // 7.4.5, 11.5.1: the write changes the element that the index names and nothing else; an
    // index outside the dimension, also a negative one, writes nothing.
    let mut rng = Rng(23);
    for (name, base_w, layers) in &whole_rows() {
        let read = lowered(&layered(*base_w, layers, false));
        let wr = lowered(&layered(*base_w, layers, true));
        let out_w = layers.last().unwrap().out as usize;
        for k in 0..4i128 {
            for ks in -4..4i128 {
                for _ in 0..3 {
                    let (x, d) = (rng.next(*base_w as usize), rng.next(out_w));
                    let ins = [
                        ("x", x),
                        ("k", k as u128),
                        ("ks", (ks as u128) & 7),
                        ("d", d),
                    ];
                    let at = layered_positions(*base_w as usize, layers, (k, ks, 0));
                    let ctx = format!("{name} k={k} ks={ks} x={x:#x} d={d:#x}");
                    let want: Bits = at.iter().map(|p| p.map(|p| x >> p & 1 == 1)).collect();
                    check(&run(&read, &ins), "y", &want, &ctx);
                    let want = bits_of(written(x, &at, d), *base_w as usize);
                    check(&run(&wr, &ins), "y", &want, &format!("write {ctx}"));
                }
            }
        }
    }
}

/// The number of ops of each kind in the top module of `l`.
fn op_kinds(l: &Lowered) -> BTreeMap<String, usize> {
    let mut out = BTreeMap::new();
    for o in l.ir.ops_of(l.tops[0]) {
        *out.entry(format!("{:?}", l.ir.op_kind(o))).or_insert(0) += 1;
    }
    out
}

#[test]
fn a_computed_element_write_of_a_packed_array_costs_the_rows_times_the_bits() {
    // `mem[ks] = d` with `logic [7:0][11:0] mem`: one compare of the position per row and one
    // guarded write of the 12 bits per row, as for an unpacked array, not every bit of the
    // value at every bit offset of the variable (8 x 12 x 12 muxes, 8 x 12 + 11 compares).
    use Kind::Idx;
    let (rows, w) = (8u32, 12u32);
    let layers = vec![layer(Idx(Ix::Ks), (7, 0), w, w)];
    let l = lowered(&layered(rows * w, &layers, true));
    let kinds = op_kinds(&l);
    let icmp = kinds.get("Icmp").copied().unwrap_or(0);
    let mux = kinds.get("Mux").copied().unwrap_or(0);
    let total: usize = kinds.values().sum();
    // One compare of the low bits of the position per row and one shared test of its high bits.
    assert_eq!(
        icmp,
        rows as usize + 1,
        "one compare per row and one test of the high bits: {kinds:?}"
    );
    assert_eq!(mux, rows as usize, "one mux per row: {kinds:?}");
    assert!(
        total <= 8 * (rows * w) as usize,
        "{total} ops above the order of rows x bits: {kinds:?}"
    );
}

// ----- starts that are affine in a value -----

/// How the start is made from `i`.
#[derive(Clone, Copy)]
enum StartOp {
    /// `c*i + d`.
    Lin,
    /// `{hi, i, lo}` with the constants `hi` and `lo` of the given widths (a width 0 leaves the
    /// constant out); `sw` is the width of the whole.
    Cat { hi: (u32, u128), lo: (u32, u128) },
    /// `(i << c) + d`.
    Shl,
    /// `-i + d`.
    Neg,
    /// `i[n-1:0] * c + d`: the low `n` bits of `i`, an unsigned value.
    Low(u32),
}

/// `v[s +: k]` (`up`) or `v[s -: k]` of single bits, `v` with the dimension `dim`, `i` of `iw`
/// bits (signed when `isg`) and the start `s` (`op`) computed in `sw` bits (signed when `ss`),
/// as slang gives it: `i` converted to the type of the start, then the ops in that type, which
/// wrap.
#[derive(Clone, Copy)]
struct Aff {
    name: &'static str,
    op: StartOp,
    dim: (i32, i32),
    iw: u32,
    isg: bool,
    sw: u32,
    ss: bool,
    c: i128,
    d: i128,
    k: u32,
    up: bool,
}

impl Aff {
    fn width(&self) -> u32 {
        self.dim.0.abs_diff(self.dim.1) + 1
    }

    /// The start for the bits `iv` of `i`, from the words of the standard: `i` extended by its
    /// own sign (a part select of it is unsigned), the arithmetic in `sw` bits, read signed when
    /// the start is.
    fn start(&self, iv: u128) -> i128 {
        let x = if self.isg {
            sx(iv, self.iw)
        } else {
            iv as i128
        };
        let v = match self.op {
            StartOp::Lin => self.c.wrapping_mul(x).wrapping_add(self.d),
            StartOp::Cat { hi, lo } => ((hi.1 << (self.iw + lo.0)) | (iv << lo.0) | lo.1) as i128,
            StartOp::Shl => (x << self.c).wrapping_add(self.d),
            StartOp::Neg => x.wrapping_neg().wrapping_add(self.d),
            StartOp::Low(n) => self
                .c
                .wrapping_mul((iv & mask(n as usize)) as i128)
                .wrapping_add(self.d),
        };
        let raw = v as u128 & mask(self.sw as usize);
        if self.ss {
            sx(raw, self.sw)
        } else {
            raw as i128
        }
    }
}

/// `v` of `w` bits as a signed number.
fn sx(v: u128, w: u32) -> i128 {
    if v >> (w - 1) & 1 == 1 {
        (v | !mask(w as usize)) as i128
    } else {
        v as i128
    }
}

/// The bits of `v` in hex, two's complement in `w` bits.
fn hex(v: i128, w: u32) -> String {
    format!("{:x}", v as u128 & mask(w as usize))
}

fn affine_ex(a: &Aff, write: bool) -> Exchange {
    use crate::exchange::model::{BinOp, ConvKind};
    let mut b = ExBuilder::new();
    let tv = b.bits(a.width(), false, true);
    let tk = b.bits(a.k, false, true);
    let ti = b.bits(a.iw, a.isg, false);
    let ts = b.bits(a.sw, a.ss, false);
    let (thi, tlo) = match a.op {
        StartOp::Cat { hi, lo } => (
            b.bits(hi.0.max(1), false, false),
            b.bits(lo.0.max(1), false, false),
        ),
        _ => (ts, ts),
    };
    let tlow = match a.op {
        StartOp::Low(n) => b.bits(n, false, false),
        _ => ts,
    };
    let mut m = b.module("t");
    let x = m.input("x", tv);
    let i = m.input("i", ti);
    let d = m.input("d", tk);
    let y = m.output("y", if write { tv } else { tk });
    let make = |m: &mut ModBuilder<'_>, base: u32| {
        let mut ri = m.refv(i);
        if let StartOp::Low(n) = a.op {
            ri = m.expr(Expr::Range {
                base: ri,
                msb: i64::from(n) - 1,
                lsb: 0,
                left: a.iw as i32 - 1,
                right: 0,
                elem: 1,
                ty: tlow,
                span: span(),
            });
        }
        // A conversion that keeps the width is `keep` in the exchange.
        let from_w = match a.op {
            StartOp::Low(n) => n,
            _ => a.iw,
        };
        let conv = |m: &mut ModBuilder<'_>, e: u32| {
            m.expr(Expr::Conv {
                kind: if from_w == a.sw {
                    ConvKind::Keep
                } else {
                    ConvKind::Resize
                },
                a: e,
                ty: ts,
                span: span(),
            })
        };
        let kc = m.konst(ts, &hex(a.c, a.sw));
        let kd = m.konst(ts, &hex(a.d, a.sw));
        let start = match a.op {
            StartOp::Cat { hi, lo } => {
                let mut items = Vec::new();
                if hi.0 > 0 {
                    items.push(m.konst(thi, &format!("{:x}", hi.1)));
                }
                items.push(ri);
                if lo.0 > 0 {
                    items.push(m.konst(tlo, &format!("{:x}", lo.1)));
                }
                m.expr(Expr::Concat {
                    items,
                    ty: ts,
                    span: span(),
                })
            }
            StartOp::Lin | StartOp::Low(_) => {
                let ii = conv(m, ri);
                let mul = m.binary(BinOp::Mul, ii, kc);
                m.binary(BinOp::Add, mul, kd)
            }
            StartOp::Shl => {
                let ii = conv(m, ri);
                let sh = m.binary(BinOp::Shl, ii, kc);
                m.binary(BinOp::Add, sh, kd)
            }
            StartOp::Neg => {
                let ii = conv(m, ri);
                let n = m.unary(crate::exchange::model::UnaryOp::Neg, ii);
                m.binary(BinOp::Add, n, kd)
            }
        };
        m.expr(Expr::Part {
            base,
            start,
            width: a.k,
            dir: if a.up { PartDir::Up } else { PartDir::Down },
            left: a.dim.0,
            right: a.dim.1,
            elem: 1,
            ty: tk,
            span: span(),
        })
    };
    if write {
        let v = m.var("v", VarKind::Variable, tv);
        let (rx, lv) = (m.refv(x), m.refv(v));
        let init = m.stmt_assign(lv, rx, false);
        let base = m.refv(v);
        let target = make(&mut m, base);
        let rd = m.refv(d);
        let store = m.stmt_assign(target, rd, false);
        let body = m.stmt_block(&[init, store]);
        m.proc_comb(body);
        let (rv, ly) = (m.refv(v), m.refv(y));
        m.assign(ly, rv);
    } else {
        let base = m.refv(x);
        let sel = make(&mut m, base);
        let ly = m.refv(y);
        m.assign(ly, sel);
    }
    m.done();
    b.finish(&[0])
}

/// The cases of a start affine in `i`: aligned and in range, misaligned and partly out of
/// range at either end, negative starts, windows that overlap (stride below the width), `-:`,
/// an ascending range, bounds that do not start at 0, a signed `i` with a negative stride, and
/// starts in 4 and 6 bits that wrap.
fn affine_cases() -> Vec<Aff> {
    let base = Aff {
        name: "",
        op: StartOp::Lin,
        dim: (63, 0),
        iw: 3,
        isg: false,
        sw: 32,
        ss: false,
        c: 8,
        d: 0,
        k: 8,
        up: true,
    };
    vec![
        Aff {
            name: "v[8*i +: 8]",
            ..base
        },
        Aff {
            name: "v[8*i +: 8] i of 4 bits",
            iw: 4,
            ..base
        },
        Aff {
            name: "v[8*i + 3 +: 8]",
            d: 3,
            ..base
        },
        Aff {
            name: "v[8*i - 4 +: 8] signed",
            d: -4,
            ss: true,
            ..base
        },
        Aff {
            name: "v[6*i +: 8]",
            c: 6,
            iw: 4,
            ..base
        },
        Aff {
            name: "v[3*i + 1 -: 2]",
            c: 3,
            d: 1,
            k: 2,
            up: false,
            iw: 5,
            ss: true,
            ..base
        },
        Aff {
            name: "v[0:63][8*i +: 8]",
            dim: (0, 63),
            ..base
        },
        Aff {
            name: "v[0:63][10*i + 5 -: 4]",
            dim: (0, 63),
            c: 10,
            d: 5,
            k: 4,
            up: false,
            ..base
        },
        Aff {
            name: "v[66:3][8*i + 1 +: 8]",
            dim: (66, 3),
            d: 1,
            iw: 4,
            ..base
        },
        Aff {
            name: "v[-8*i + 16 +: 8] signed i",
            isg: true,
            ss: true,
            c: -8,
            d: 16,
            iw: 4,
            ..base
        },
        Aff {
            name: "v[8*i + 2 +: 8] in 4 bits",
            sw: 4,
            d: 2,
            ..base
        },
        Aff {
            name: "v[16*i +: 3] in 6 signed bits",
            sw: 6,
            ss: true,
            c: 16,
            k: 3,
            iw: 2,
            ..base
        },
        Aff {
            name: "v[{i, 3'b000} +: 8]",
            op: StartOp::Cat {
                hi: (0, 0),
                lo: (3, 0),
            },
            iw: 4,
            sw: 7,
            ..base
        },
        Aff {
            name: "v[{2'b01, i, 2'b00} +: 4]",
            op: StartOp::Cat {
                hi: (2, 1),
                lo: (2, 0),
            },
            iw: 3,
            sw: 7,
            k: 4,
            dim: (95, 0),
            ..base
        },
        Aff {
            name: "v[i << 3 +: 8]",
            op: StartOp::Shl,
            c: 3,
            ..base
        },
        Aff {
            name: "v[(i << 3) + 1 +: 8] in 4 bits",
            op: StartOp::Shl,
            c: 3,
            d: 1,
            sw: 4,
            ..base
        },
        Aff {
            name: "v[-i + 40 +: 8]",
            op: StartOp::Neg,
            d: 40,
            iw: 6,
            ss: true,
            ..base
        },
        Aff {
            name: "v[-i +: 8] in 4 signed bits, signed i",
            op: StartOp::Neg,
            d: 0,
            iw: 4,
            isg: true,
            sw: 4,
            ss: true,
            dim: (15, 0),
            ..base
        },
        Aff {
            name: "v[i[2:0]*8 +: 8]",
            op: StartOp::Low(3),
            iw: 5,
            ..base
        },
    ]
}

#[test]
fn a_start_affine_in_a_value_reads_and_writes_by_the_standard() {
    // 11.5.1: `v[s +: k]` names the indices from `s` up (`-:` down); a bit outside the
    // dimension reads x and is not written, so a part partly out of range writes only the bits
    // in range and one wholly out of range writes nothing; 11.4.1, 11.6.1: the start is
    // computed in its own width and sign.
    let mut rng = Rng(31);
    for a in &affine_cases() {
        let read = lowered(&affine_ex(a, false));
        let wr = lowered(&affine_ex(a, true));
        let dim = Dim(a.dim.0, a.dim.1);
        let vw = a.width() as usize;
        for iv in 0..1u128 << a.iw {
            let s = a.start(iv);
            let idxs = part(dim, a.up, s, i128::from(a.k));
            for _ in 0..2 {
                let (x, d) = (rng.next(vw), rng.next(a.k as usize));
                let ins = [("x", x), ("i", iv), ("d", d)];
                let ctx = format!("{} i={iv} s={s} x={x:#x} d={d:#x}", a.name);
                let want = pick(&bits_of(x, vw), dim, 1, &idxs);
                check(&run(&read, &ins), "y", &want, &ctx);
                let at = pick(&positions(vw), dim, 1, &idxs);
                let want = bits_of(written(x, &at, d), vw);
                check(&run(&wr, &ins), "y", &want, &format!("write {ctx}"));
            }
        }
    }
}

/// `v[8*i +: 8]` of `logic [127:0] v` with a 4-bit `i`.
const STRIDED: Aff = Aff {
    name: "v[8*i +: 8]",
    op: StartOp::Lin,
    dim: (127, 0),
    iw: 4,
    isg: false,
    sw: 32,
    ss: false,
    c: 8,
    d: 0,
    k: 8,
    up: true,
};

#[test]
fn a_strided_part_write_costs_one_row_per_start() {
    // `v[8*i +: 8] = d`: one compare of `i` and one guarded write of 8 bits per start that `i`
    // can name (16), not every bit of the value at every bit offset of the variable (135
    // compares and 128 x 8 muxes).
    let kinds = op_kinds(&lowered(&affine_ex(&STRIDED, true)));
    let icmp = kinds.get("Icmp").copied().unwrap_or(0);
    let mux = kinds.get("Mux").copied().unwrap_or(0);
    let total: usize = kinds.values().sum();
    assert_eq!(icmp, 16, "one compare per start: {kinds:?}");
    assert_eq!(mux, 16, "one mux per start: {kinds:?}");
    assert!(total <= 4 * 128, "{total} ops: {kinds:?}");
}

#[test]
fn a_strided_part_read_is_a_mux_tree_on_the_index() {
    // `y = v[8*i +: 8]`: a tree of 15 muxes of 8 bits on the bits of `i`, not a shift of the
    // 135 bits of the padded value.
    let kinds = op_kinds(&lowered(&affine_ex(&STRIDED, false)));
    assert_eq!(kinds.get("ShrU"), None, "no shift: {kinds:?}");
    assert_eq!(kinds.get("Mux").copied(), Some(15), "{kinds:?}");
}

/// The conditional operator on unpacked arrays (IEEE 1800-2023 11.4.11) selects the whole
/// array, element by element: a one-dimensional array, a nested one and an array of structs.
#[test]
fn a_conditional_on_unpacked_arrays_selects_every_element() {
    let l = recorded("cond_unpacked");
    for c in [0u128, 1] {
        let (a0, a1, b0, b1) = (0xa5u128, 0x3cu128, 0x5au128, 0xc3u128);
        let out = run(
            &l,
            &[("c", c), ("a0", a0), ("a1", a1), ("b0", b0), ("b1", b1)],
        );
        let (x0, x1) = if c == 1 { (a0, a1) } else { (b0, b1) };
        let got = |n: &str| {
            let (z, o) = out[n];
            assert_eq!(z, o, "{n} has a don't care bit");
            z
        };
        // The array `o`: its elements are the elements of the selected arm.
        assert_eq!(got("o0"), x0, "c = {c}");
        assert_eq!(got("o1"), x1, "c = {c}");
        // The nested array: the first and the last element of the selected arm.
        assert_eq!(got("n00"), x0 & 0xf, "c = {c}");
        assert_eq!(got("n11"), x1 >> 4, "c = {c}");
        // The array of structs: the `valid` field of the selected arm.
        assert_eq!(got("v"), x1 & 1, "c = {c}");
    }
}

/// Arms of different unpacked types stay an error: the check of the exchange refuses an arm
/// whose type is not the type of the result (`RTL0106`).
#[test]
fn a_conditional_on_unpacked_arrays_of_different_types_is_rtl0106() {
    let path = format!(
        "{}/tests/exchange/cond_unpacked.json",
        crate::manifest_dir()
    );
    let mut ex = crate::exchange::read(&std::fs::read(&path).unwrap()).unwrap();
    let m = &mut ex.modules[0];
    let (cond_ty, b) = m
        .exprs
        .iter()
        .find_map(|e| match e {
            Expr::Cond { b, ty, .. } => Some((*ty, *b)),
            _ => None,
        })
        .unwrap();
    // Another unpacked type than the one of the result: the nested array.
    let other = ex
        .types
        .iter()
        .enumerate()
        .rev()
        .find(|(i, t)| matches!(t, Type::Array { .. }) && *i as u32 != cond_ty)
        .unwrap()
        .0 as u32;
    let m = &mut ex.modules[0];
    match &mut m.exprs[b as usize] {
        Expr::Ref { ty, .. } => *ty = other,
        e => panic!("the arm is {e:?}"),
    }
    let e = crate::exchange::read(&crate::exchange::write(&ex)).unwrap_err();
    assert_eq!(e.code().as_str(), "RTL0106");
    assert!(
        e.message
            .ends_with("operand `b` does not have the unpacked type of the result"),
        "{}",
        e.message
    );
}
