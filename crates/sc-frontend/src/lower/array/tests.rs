//! Tests of the lowering of unpacked arrays and structs.
//!
//! Each test builds an exchange, lowers it with `lower` and evaluates the module with the test
//! interpreter (exhaustively at small widths), or checks the diagnostics.

#![allow(
    clippy::too_many_lines,
    clippy::many_single_char_names,
    clippy::type_complexity,
    reason = "one test per rule, with operands a, b and c"
)]

use std::collections::BTreeMap;

use sc_api::diag::{Diagnostic, Severity};
use sc_db::Design;
use sc_word::{OpKind, VerifyOptions};

use crate::codes::{RTL0212, RTL0222, RTL0240, RTL0244, RTL0250};
use crate::exchange::build::{ExBuilder, ModBuilder, span};
use crate::exchange::model::{Edge, Exchange, Expr, PartDir, Stmt, VarKind};
use crate::lower::eval::{Built, Dc, OPTS, Storage, eval, eval_state};
use crate::lower::{LowerOptions, Lowered, lower};

fn lowered(ex: &Exchange) -> Lowered {
    lowered_with(ex, &OPTS)
}

fn lowered_with(ex: &Exchange, opts: &LowerOptions) -> Lowered {
    let l = lower(ex, opts, None).unwrap_or_else(|d| panic!("lowering failed: {d:#?}"));
    let r = sc_word::verify(
        &l.ir,
        &Design::new().dp_regions,
        &VerifyOptions::structural(0),
    );
    assert!(r.diags.is_empty(), "{:?}", r.diags);
    l
}

fn errors(ex: &Exchange) -> Vec<Diagnostic> {
    match lower(ex, &OPTS, None) {
        Ok(_) => panic!("lowering worked"),
        Err(d) => d,
    }
}

fn built(l: &Lowered) -> Built {
    Built {
        ir: l.ir.clone(),
        m: l.tops[0],
        reads: Vec::new(),
        diags: Vec::new(),
    }
}

/// The inputs of the top module, each 0 unless `ins` gives it a value.
fn full_inputs(l: &Lowered, ins: &[(String, u128)]) -> Vec<(String, u128)> {
    l.ir.ops_of(l.tops[0])
        .into_iter()
        .filter(|o| l.ir.op_kind(*o) == OpKind::Input)
        .map(|o| {
            let name = l.ir.str(sc_word::StrId::new(l.ir.op_attr(o)[0])).to_owned();
            let v = ins.iter().find(|(n, _)| *n == name).map_or(0, |(_, v)| *v);
            (name, v)
        })
        .collect()
}

fn run_dc(l: &Lowered, ins: &[(String, u128)], dc: Dc) -> BTreeMap<String, u128> {
    let full = full_inputs(l, ins);
    let refs: Vec<(&str, u128)> = full.iter().map(|(n, v)| (n.as_str(), *v)).collect();
    eval(&built(l), &refs, dc)
}

fn run_state(
    l: &Lowered,
    ins: &[(String, u128)],
    state: &Storage,
) -> (BTreeMap<String, u128>, Storage) {
    let full = full_inputs(l, ins);
    let refs: Vec<(&str, u128)> = full.iter().map(|(n, v)| (n.as_str(), *v)).collect();
    eval_state(&built(l), &refs, Dc::Zero, state)
}

fn regs(l: &Lowered) -> Vec<u32> {
    l.ir.ops_of(l.tops[0])
        .into_iter()
        .filter(|o| l.ir.op_kind(*o) == OpKind::Reg)
        .map(sc_word::OpId::raw)
        .collect()
}

fn of<'d>(diags: &'d [Diagnostic], code: &sc_api::diag::Code) -> Vec<&'d Diagnostic> {
    diags.iter().filter(|d| d.code() == *code).collect()
}

fn inp(name: &str, v: u128) -> (String, u128) {
    (name.to_owned(), v)
}

/// The indices of the dimension `[left:right]`, from the left bound to the right bound.
fn indices(left: i32, right: i32) -> Vec<i32> {
    if left <= right {
        (left..=right).collect()
    } else {
        (right..=left).rev().collect()
    }
}

/// `arr[index]` of an unpacked array variable.
fn elem(m: &mut ModBuilder<'_>, arr: u32, index: u32, bounds: (i32, i32), ew: u32, ty: u32) -> u32 {
    let base = m.refv(arr);
    m.expr(Expr::Index {
        base,
        index,
        left: bounds.0,
        right: bounds.1,
        elem: ew,
        ty,
        span: span(),
    })
}

/// A constant `k` as an index.
fn kidx(m: &mut ModBuilder<'_>, k: i32) -> u32 {
    let t = m.bits(32, true, false);
    let v = u32::from_ne_bytes(k.to_ne_bytes());
    m.konst(t, &format!("{v:x}"))
}

/// The value that the test gives element `k`.
fn data(k: i32) -> u128 {
    (u128::from(k.rem_euclid(251).unsigned_abs()) * 37 + 5) & 0xff
}

#[test]
fn array_read_const_index() {
    // y<k> = a[k] for every index of the dimension, in three directions and offsets.
    for (left, right) in [(0, 3), (3, 0), (2, 5), (-1, 2)] {
        let mut b = ExBuilder::new();
        let t8 = b.bits(8, false, false);
        let at = b.array(t8, left, right);
        let mut m = b.module("t");
        let a = m.input("a", at);
        for k in indices(left, right) {
            let y = m.output(&format!("y{k}"), t8);
            let i = kidx(&mut m, k);
            let e = elem(&mut m, a, i, (left, right), 8, t8);
            let l = m.refv(y);
            m.assign(l, e);
        }
        m.done();
        let l = lowered(&b.finish(&[0]));
        assert_eq!(l.diags, Vec::new());
        assert_eq!(
            built(&l).count(OpKind::Mux),
            0,
            "a constant index is a wire"
        );
        let ins: Vec<(String, u128)> = indices(left, right)
            .iter()
            .map(|k| (format!("a[{k}]"), data(*k)))
            .collect();
        let out = run_dc(&l, &ins, Dc::Zero);
        for k in indices(left, right) {
            assert_eq!(out[&format!("y{k}")], data(k), "[{left}:{right}] index {k}");
        }
    }
}

#[test]
fn array_read_two_dimensions() {
    // b[1][2] and b[0][1] of `logic [7:0] b [0:1][0:2]`.
    let mut b = ExBuilder::new();
    let t8 = b.bits(8, false, false);
    let row = b.array(t8, 0, 2);
    let two = b.array(row, 0, 1);
    let mut m = b.module("t");
    let a = m.input("b", two);
    for (n, (i, j)) in [(1, 2), (0, 1)].into_iter().enumerate() {
        let y = m.output(&format!("y{n}"), t8);
        let ki = kidx(&mut m, i);
        let r = elem(&mut m, a, ki, (0, 1), 24, row);
        let kj = kidx(&mut m, j);
        let e = m.expr(Expr::Index {
            base: r,
            index: kj,
            left: 0,
            right: 2,
            elem: 8,
            ty: t8,
            span: span(),
        });
        let l = m.refv(y);
        m.assign(l, e);
    }
    m.done();
    let l = lowered(&b.finish(&[0]));
    let ins: Vec<(String, u128)> = (0..2)
        .flat_map(|i| (0..3).map(move |j| (format!("b[{i}][{j}]"), data(i * 3 + j))))
        .collect();
    let out = run_dc(&l, &ins, Dc::Zero);
    assert_eq!(out["y0"], data(5));
    assert_eq!(out["y1"], data(1));
}

/// `assign y = a[i]` with `a` an input array of 4 elements.
fn dynamic_read(four: bool, bounds: (i32, i32), idx: (u32, bool)) -> Exchange {
    let mut b = ExBuilder::new();
    let te = b.bits(8, false, four);
    let at = b.array(te, bounds.0, bounds.1);
    let ti = b.bits(idx.0, idx.1, false);
    let mut m = b.module("t");
    let a = m.input("a", at);
    let i = m.input("i", ti);
    let y = m.output("y", te);
    let ri = m.refv(i);
    let e = elem(&mut m, a, ri, bounds, 8, te);
    let l = m.refv(y);
    m.assign(l, e);
    m.done();
    b.finish(&[0])
}

#[test]
fn array_read_dynamic_is_decoded() {
    // (bounds, index width, signed): an index that always hits, one that sticks out above, one
    // that sticks out on both sides, and an offset dimension.
    let cases = [
        ((0, 3), (2, false)),
        ((0, 3), (3, false)),
        ((3, 0), (3, false)),
        ((2, 5), (4, false)),
        ((-2, 1), (3, true)),
        ((1, -2), (3, true)),
    ];
    for four in [false, true] {
        for (bounds, (iw, signed)) in cases {
            let ex = dynamic_read(four, bounds, (iw, signed));
            let l = lowered(&ex);
            let b = built(&l);
            // Eight bits over four elements: 8 * 2 = 16 ANDs saved against 4 * 1 of decode.
            assert!(b.count(OpKind::Or) >= 1, "the decoded form of 4 elements");
            assert!(b.count(OpKind::Mux) <= 1, "no select tree");
            assert_eq!(
                b.count(OpKind::ShrU) + b.count(OpKind::Shl) + b.count(OpKind::ShrS),
                0,
                "no shifter: {bounds:?}"
            );
            let ins: Vec<(String, u128)> = indices(bounds.0, bounds.1)
                .iter()
                .map(|k| (format!("a[{k}]"), data(*k)))
                .collect();
            let (lo, hi) = (bounds.0.min(bounds.1), bounds.0.max(bounds.1));
            let mut saw_invalid = false;
            for raw in 0..(1u128 << iw) {
                let idx: i32 = if signed && raw >> (iw - 1) == 1 {
                    i32::try_from(raw).unwrap() - (1 << iw)
                } else {
                    i32::try_from(raw).unwrap()
                };
                let mut with_i = ins.clone();
                with_i.push(inp("i", raw));
                for dc in [Dc::Zero, Dc::Ones] {
                    let y = run_dc(&l, &with_i, dc)["y"];
                    if (lo..=hi).contains(&idx) {
                        assert_eq!(y, data(idx), "{bounds:?} four={four} index {idx}");
                    } else {
                        saw_invalid = true;
                        let want = if four && dc == Dc::Ones { 0xff } else { 0 };
                        assert_eq!(
                            y, want,
                            "{bounds:?} four={four} invalid index {idx} {dc:?}: 0 for two-state, dontcare for four-state"
                        );
                    }
                }
            }
            assert_eq!(saw_invalid, (iw, signed) != (2, false), "{bounds:?}");
            let dontcares = b.count(OpKind::DontCare);
            assert_eq!(dontcares > 0, four && saw_invalid, "{bounds:?} four={four}");
        }
    }
}

#[test]
fn array_read_out_of_range_constant_by_type() {
    // a[7] and a[-1] of a 4-element array: 0 for a two-state element, dontcare for four-state.
    for four in [false, true] {
        let mut b = ExBuilder::new();
        let te = b.bits(8, false, four);
        let at = b.array(te, 0, 3);
        let mut m = b.module("t");
        let a = m.input("a", at);
        for (n, k) in [7, -1].into_iter().enumerate() {
            let y = m.output(&format!("y{n}"), te);
            let i = kidx(&mut m, k);
            let e = elem(&mut m, a, i, (0, 3), 8, te);
            let l = m.refv(y);
            m.assign(l, e);
        }
        m.done();
        let l = lowered(&b.finish(&[0]));
        for dc in [Dc::Zero, Dc::Ones] {
            let out = run_dc(&l, &[], dc);
            let want = if four && dc == Dc::Ones { 0xff } else { 0 };
            assert_eq!((out["y0"], out["y1"]), (want, want), "four={four} {dc:?}");
        }
    }
}

/// `arr[msb:lsb]` of an unpacked array variable `arr` with the dimension `bounds`; the type of
/// the slice is the array of `elem_ty` with the bounds of the slice.
fn slice_of(
    m: &mut ModBuilder<'_>,
    arr: u32,
    (msb, lsb): (i32, i32),
    bounds: (i32, i32),
    (ew, slice_ty): (u32, u32),
) -> u32 {
    let base = m.refv(arr);
    m.expr(Expr::Range {
        base,
        msb: i64::from(msb),
        lsb: i64::from(lsb),
        left: bounds.0,
        right: bounds.1,
        elem: ew,
        ty: slice_ty,
        span: span(),
    })
}

#[test]
fn slice_read_const_bounds() {
    // o = a[i:j] for every slice inside the dimension, in four dimensions: ascending,
    // descending, offset and negative. The first leaf of the slice is the left bound `i`
    // (IEEE 1800-2023 7.4.5, page 156), and the result is a constant slice of the array.
    for (left, right) in [(0, 5), (5, 0), (2, 7), (-1, 4), (4, -1)] {
        let all = indices(left, right);
        for (x, i) in all.iter().enumerate() {
            for j in &all[x..] {
                let mut b = ExBuilder::new();
                let t8 = b.bits(8, false, false);
                let at = b.array(t8, left, right);
                let st = b.array(t8, *i, *j);
                let mut m = b.module("t");
                let a = m.input("a", at);
                let o = m.output("o", st);
                let e = slice_of(&mut m, a, (*i, *j), (left, right), (8, st));
                let l = m.refv(o);
                m.assign(l, e);
                m.done();
                let l = lowered(&b.finish(&[0]));
                assert_eq!(l.diags, Vec::new());
                assert_eq!(built(&l).count(OpKind::Mux), 0);
                let ins: Vec<(String, u128)> =
                    all.iter().map(|k| (format!("a[{k}]"), data(*k))).collect();
                let out = run_dc(&l, &ins, Dc::Zero);
                let slice = indices(*i, *j);
                assert_eq!(out.len(), slice.len());
                for k in slice {
                    assert_eq!(
                        out[&format!("o[{k}]")],
                        data(k),
                        "a[{left}:{right}] slice [{i}:{j}] element {k}"
                    );
                }
            }
        }
    }
}

#[test]
fn slice_read_elements_outside_read_the_default() {
    // An element of a slice outside the dimension is an invalid index and reads 0 for a
    // two-state element and dontcare for a four-state one (Table 7-1); the others are read.
    // The dimension and the slice go the same way, up and down, and stick out at either end
    // or wholly.
    for four in [false, true] {
        for ((left, right), (msb, lsb)) in [
            ((0, 3), (2, 5)),
            ((0, 3), (-2, 1)),
            ((3, 0), (5, 2)),
            ((3, 0), (1, -2)),
            ((0, 3), (6, 7)),
            ((3, 0), (-1, -3)),
            ((0, 3), (-1, 4)),
        ] {
            let mut b = ExBuilder::new();
            let te = b.bits(8, false, four);
            let at = b.array(te, left, right);
            let st = b.array(te, msb, lsb);
            let mut m = b.module("t");
            let a = m.input("a", at);
            let o = m.output("o", st);
            let e = slice_of(&mut m, a, (msb, lsb), (left, right), (8, st));
            let l = m.refv(o);
            m.assign(l, e);
            m.done();
            let l = lowered(&b.finish(&[0]));
            let ins: Vec<(String, u128)> = indices(left, right)
                .iter()
                .map(|k| (format!("a[{k}]"), data(*k)))
                .collect();
            for dc in [Dc::Zero, Dc::Ones] {
                let out = run_dc(&l, &ins, dc);
                for k in indices(msb, lsb) {
                    let want = if indices(left, right).contains(&k) {
                        data(k)
                    } else if four && dc == Dc::Ones {
                        0xff
                    } else {
                        0
                    };
                    assert_eq!(
                        out[&format!("o[{k}]")],
                        want,
                        "four={four} a[{left}:{right}] slice [{msb}:{lsb}] element {k} {dc:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn slice_write_const_bounds() {
    // assign mem[i:j] = src; the leaves of the source go to the elements of the slice in order,
    // left to right (7.6, page 160); the other elements are not driven and read 0.
    for (left, right) in [(0, 3), (3, 0), (1, 4)] {
        let all = indices(left, right);
        for (x, i) in all.iter().enumerate() {
            for j in &all[x..] {
                let mut b = ExBuilder::new();
                let t8 = b.bits(8, false, false);
                let at = b.array(t8, left, right);
                let slice_ty = b.array(t8, *i, *j);
                let mut m = b.module("t");
                let src = m.input("src", slice_ty);
                let mem = m.output("mem", at);
                let target = slice_of(&mut m, mem, (*i, *j), (left, right), (8, slice_ty));
                let r = m.refv(src);
                m.assign(target, r);
                m.done();
                let l = lowered(&b.finish(&[0]));
                // Only the elements outside the slice are undriven (RTL0203).
                assert!(
                    l.diags.iter().all(|d| d.code() == crate::codes::RTL0203),
                    "{:#?}",
                    l.diags
                );
                let slice = indices(*i, *j);
                let ins: Vec<(String, u128)> = slice
                    .iter()
                    .map(|k| (format!("src[{k}]"), data(*k) ^ 0x5a))
                    .collect();
                let out = run_dc(&l, &ins, Dc::Zero);
                for k in &all {
                    let want = if slice.contains(k) {
                        data(*k) ^ 0x5a
                    } else {
                        0
                    };
                    assert_eq!(
                        out[&format!("mem[{k}]")],
                        want,
                        "mem[{left}:{right}] slice [{i}:{j}] element {k}"
                    );
                }
            }
        }
    }
}

#[test]
fn slice_write_that_sticks_out_drives_the_elements_inside() {
    // assign mem[i:j] = src over a dimension that the slice sticks out of, at the high end,
    // at the low end and in a descending dimension: the elements inside get their leaves of
    // the source, and the note RTL0259 gives the indices that are driven as written, in the
    // direction of the dimension (IEEE 1800-2023 7.4.5; our reading by analogy with 11.5.1).
    for ((left, right), (msb, lsb), (l, r)) in [
        ((0, 3), (2, 5), (2, 3)),
        ((0, 3), (-1, 1), (0, 1)),
        ((3, 0), (5, 2), (3, 2)),
        ((3, 0), (1, -2), (1, 0)),
    ] {
        let mut b = ExBuilder::new();
        let t8 = b.bits(8, false, false);
        let at = b.array(t8, left, right);
        let st = b.array(t8, msb, lsb);
        let mut m = b.module("t");
        let src = m.input("src", st);
        let mem = m.output("mem", at);
        let target = slice_of(&mut m, mem, (msb, lsb), (left, right), (8, st));
        let rs = m.refv(src);
        m.assign(target, rs);
        m.done();
        let low = lowered(&b.finish(&[0]));
        let notes = of(&low.diags, &crate::codes::RTL0259);
        assert_eq!(notes.len(), 1, "{:#?}", low.diags);
        assert_eq!(of(&low.diags, &crate::codes::RTL0254).len(), 0);
        assert!(
            notes[0]
                .message
                .contains(&format!("it drives [{l}:{r}] of the select only")),
            "{}",
            notes[0].message
        );
        assert_eq!(notes[0].payload["left"], l);
        assert_eq!(notes[0].payload["right"], r);
        let ins: Vec<(String, u128)> = indices(msb, lsb)
            .iter()
            .map(|k| (format!("src[{k}]"), 0x40 + u128::from(k.unsigned_abs())))
            .collect();
        let out = run_dc(&low, &ins, Dc::Zero);
        let inside = indices(l, r);
        for k in indices(left, right) {
            let want = if inside.contains(&k) {
                0x40 + u128::from(k.unsigned_abs())
            } else {
                0
            };
            assert_eq!(
                out[&format!("mem[{k}]")],
                want,
                "mem[{left}:{right}] slice [{msb}:{lsb}] element {k}"
            );
        }
    }
}

#[test]
fn slice_of_a_row_picked_by_a_computed_index() {
    // y = g[s][1:2] over g [0:1][0:2]: the row is a mux tree, the slice a constant slice of it.
    let mut b = ExBuilder::new();
    let (t1, t8) = (b.bits(1, false, false), b.bits(8, false, false));
    let row = b.array(t8, 0, 2);
    let grid = b.array(row, 0, 1);
    let pair = b.array(t8, 1, 2);
    let mut m = b.module("t");
    let g = m.input("g", grid);
    let sel = m.input("s", t1);
    let y = m.output("y", pair);
    let gb = m.refv(g);
    let rs = m.refv(sel);
    let picked = m.expr(Expr::Index {
        base: gb,
        index: rs,
        left: 0,
        right: 1,
        elem: 0,
        ty: row,
        span: span(),
    });
    let e = m.expr(Expr::Range {
        base: picked,
        msb: 1,
        lsb: 2,
        left: 0,
        right: 2,
        elem: 8,
        ty: pair,
        span: span(),
    });
    let l = m.refv(y);
    m.assign(l, e);
    m.done();
    let l = lowered(&b.finish(&[0]));
    let mut ins: Vec<(String, u128)> = Vec::new();
    for r in 0..2 {
        for c in 0..3 {
            ins.push((format!("g[{r}][{c}]"), data(r * 3 + c)));
        }
    }
    for s in 0..2i32 {
        let mut with = ins.clone();
        with.push(inp("s", u128::from(s.unsigned_abs())));
        let out = run_dc(&l, &with, Dc::Zero);
        assert_eq!(out["y[1]"], data(s * 3 + 1), "s={s}");
        assert_eq!(out["y[2]"], data(s * 3 + 2), "s={s}");
    }
}

#[test]
fn slice_write_below_a_computed_index_that_sticks_out_is_clipped_per_element() {
    // g = gin; g[s][msb:lsb] = v; over `g [0:1][row]`, with the slice sticking out at the high
    // end, at the low end and in a descending row ([5:2] over [3:0]): the elements inside of
    // the row that `s` picks get their leaves of `v`, and the note RTL0260 says that only
    // those are written.
    for ((rl, rr), (msb, lsb), inside) in [
        ((0, 2), (1, 3), vec![1, 2]),
        ((0, 2), (-1, 1), vec![0, 1]),
        ((3, 0), (5, 2), vec![3, 2]),
        ((3, 0), (1, -2), vec![1, 0]),
    ] {
        let mut b = ExBuilder::new();
        let (t1, t8) = (b.bits(1, false, false), b.bits(8, false, false));
        let row = b.array(t8, rl, rr);
        let grid = b.array(row, 0, 1);
        let sl = b.array(t8, msb, lsb);
        let mut m = b.module("t");
        let gin = m.input("gin", grid);
        let v = m.input("v", sl);
        let sel = m.input("s", t1);
        let g = m.output("g", grid);
        let (lg, rgin) = (m.refv(g), m.refv(gin));
        let init = m.stmt_assign(lg, rgin, false);
        let (gb, rs) = (m.refv(g), m.refv(sel));
        let picked = m.expr(Expr::Index {
            base: gb,
            index: rs,
            left: 0,
            right: 1,
            elem: 0,
            ty: row,
            span: span(),
        });
        let target = m.expr(Expr::Range {
            base: picked,
            msb: i64::from(msb),
            lsb: i64::from(lsb),
            left: rl,
            right: rr,
            elem: 8,
            ty: sl,
            span: span(),
        });
        let rv = m.refv(v);
        let write = m.stmt_assign(target, rv, false);
        let body = m.stmt_block(&[init, write]);
        m.proc_comb(body);
        m.done();
        let l = lowered(&b.finish(&[0]));
        let notes = of(&l.diags, &crate::codes::RTL0260);
        assert_eq!(notes.len(), 1, "{:#?}", l.diags);
        assert_eq!(of(&l.diags, &crate::codes::RTL0244).len(), 0);
        assert_eq!(of(&l.diags, &crate::codes::RTL0240).len(), 0);
        assert!(
            notes[0].message.contains("elements outside it"),
            "{}",
            notes[0].message
        );
        let mut ins: Vec<(String, u128)> = Vec::new();
        for r in 0..2 {
            for c in indices(rl, rr) {
                ins.push((format!("gin[{r}][{c}]"), data(r * 4 + c)));
            }
        }
        for k in indices(msb, lsb) {
            ins.push((format!("v[{k}]"), 0xa0 + u128::from(k.unsigned_abs())));
        }
        for s in 0..2i32 {
            let mut with = ins.clone();
            with.push(inp("s", u128::from(s.unsigned_abs())));
            let out = run_dc(&l, &with, Dc::Zero);
            for r in 0..2i32 {
                for c in indices(rl, rr) {
                    let want = if r == s && inside.contains(&c) {
                        0xa0 + u128::from(c.unsigned_abs())
                    } else {
                        data(r * 4 + c)
                    };
                    assert_eq!(
                        out[&format!("g[{r}][{c}]")],
                        want,
                        "slice [{msb}:{lsb}] over [{rl}:{rr}] s={s} g[{r}][{c}]"
                    );
                }
            }
        }
    }
}

#[test]
fn slice_write_in_a_procedure_with_constant_bounds_that_sticks_out() {
    // always_comb mem[msb:lsb] = src; over mem [left:right]: the elements inside are written
    // and the note is RTL0260 with one write, not the packed note RTL0244.
    for ((left, right), (msb, lsb), inside) in [
        ((0, 3), (2, 5), vec![2, 3]),
        ((0, 3), (-1, 1), vec![0, 1]),
        ((3, 0), (5, 2), vec![3, 2]),
    ] {
        let mut b = ExBuilder::new();
        let t8 = b.bits(8, false, false);
        let at = b.array(t8, left, right);
        let st = b.array(t8, msb, lsb);
        let mut m = b.module("t");
        let src = m.input("src", st);
        let mem = m.output("mem", at);
        let target = slice_of(&mut m, mem, (msb, lsb), (left, right), (8, st));
        let rs = m.refv(src);
        let write = m.stmt_assign(target, rs, false);
        m.proc_comb(write);
        m.done();
        let l = lowered(&b.finish(&[0]));
        let notes = of(&l.diags, &crate::codes::RTL0260);
        assert_eq!(notes.len(), 1, "{:#?}", l.diags);
        assert_eq!(of(&l.diags, &crate::codes::RTL0244).len(), 0);
        assert!(
            notes[0]
                .message
                .starts_with("1 write to `mem` has elements outside it"),
            "{}",
            notes[0].message
        );
        assert_eq!(notes[0].payload["count"], 1);
        let ins: Vec<(String, u128)> = indices(msb, lsb)
            .iter()
            .map(|k| (format!("src[{k}]"), 0x40 + u128::from(k.unsigned_abs())))
            .collect();
        let out = run_dc(&l, &ins, Dc::Zero);
        for k in indices(left, right) {
            let want = if inside.contains(&k) {
                0x40 + u128::from(k.unsigned_abs())
            } else {
                0
            };
            assert_eq!(
                out[&format!("mem[{k}]")],
                want,
                "[{left}:{right}] slice [{msb}:{lsb}] {k}"
            );
        }
    }
}

/// A register file: `always_ff @(posedge clk) if (we) mem[wa] <= wd;` over `mem [0:3]` of 8 bits
/// with a read port `q = mem[ra]`. `wa` and `ra` have `iw` bits.
fn register_file(iw: u32) -> Exchange {
    register_file_in(iw, (0, 3))
}

/// [`register_file`] over `mem [left:right]` of four elements.
fn register_file_in(iw: u32, bounds: (i32, i32)) -> Exchange {
    let mut b = ExBuilder::new();
    let (t1, t8, ti) = (
        b.bits(1, false, false),
        b.bits(8, false, false),
        b.bits(iw, false, false),
    );
    let at = b.array(t8, bounds.0, bounds.1);
    let mut m = b.module("t");
    let clk = m.input("clk", t1);
    let we = m.input("we", t1);
    let wa = m.input("wa", ti);
    let wd = m.input("wd", t8);
    let ra = m.input("ra", ti);
    let q = m.output("q", t8);
    let mem = m.var("mem", VarKind::Variable, at);
    let (rwa, rwd) = (m.refv(wa), m.refv(wd));
    let target = elem(&mut m, mem, rwa, bounds, 8, t8);
    let write = m.stmt_assign(target, rwd, true);
    let rwe = m.refv(we);
    let body = m.stmt_if(rwe, write, None);
    let rclk = m.refv(clk);
    m.proc_ff(Edge::Pos, rclk, body);
    let rra = m.refv(ra);
    let read = elem(&mut m, mem, rra, bounds, 8, t8);
    let l = m.refv(q);
    m.assign(l, read);
    m.done();
    b.finish(&[0])
}

#[test]
fn array_write_dynamic_per_element() {
    let l = lowered(&register_file(2));
    assert_eq!(l.diags, Vec::new());
    let r = regs(&l);
    assert_eq!(r.len(), 4, "one register per element");
    for id in &r {
        let w = l.ir.value_width(sc_word::ValueId::new(
            l.ir.op_results(sc_word::OpId::new(*id)).start,
        ));
        assert_eq!(w, 8);
    }
    let old: Vec<u128> = vec![0x11, 0x22, 0x33, 0x44];
    let mut state = Storage::new();
    for (id, v) in r.iter().zip(&old) {
        state.insert(*id, *v);
    }
    for we in 0..2u128 {
        for wa in 0..4u128 {
            for wd in [0u128, 0xa5, 0xff] {
                for ra in 0..4usize {
                    let ins = [
                        inp("we", we),
                        inp("wa", wa),
                        inp("wd", wd),
                        inp("ra", ra as u128),
                    ];
                    let (out, next) = run_state(&l, &ins, &state);
                    assert_eq!(out["q"], old[ra], "the read port shows the state");
                    for (k, id) in r.iter().enumerate() {
                        let want = if we == 1 && wa == k as u128 {
                            wd
                        } else {
                            old[k]
                        };
                        assert_eq!(next[id], want, "we={we} wa={wa} wd={wd:#x} element {k}");
                    }
                }
            }
        }
    }
}

#[test]
fn array_invalid_write_no_effect() {
    // A 3-bit index over 4 elements: the indices 4 to 7 write nothing (IEEE 1800-2023 7.4.5).
    let l = lowered(&register_file(3));
    let r = regs(&l);
    assert_eq!(r.len(), 4);
    let old: Vec<u128> = vec![0x11, 0x22, 0x33, 0x44];
    let mut state = Storage::new();
    for (id, v) in r.iter().zip(&old) {
        state.insert(*id, *v);
    }
    for wa in 0..8u128 {
        let ins = [inp("we", 1), inp("wa", wa), inp("wd", 0xee)];
        let (_, next) = run_state(&l, &ins, &state);
        for (k, id) in r.iter().enumerate() {
            let want = if wa == k as u128 { 0xee } else { old[k] };
            assert_eq!(next[id], want, "wa={wa} element {k}");
        }
    }
}

#[test]
fn the_write_decode_compares_the_low_bits_and_tests_the_high_bits_once() {
    // A 32-bit write index over 4 elements: the position has 34 bits. Each element is hit by
    // a 2-bit compare of the low bits and one shared test that the other 32 bits are 0.
    let l = lowered(&register_file(32));
    assert_eq!(l.diags, Vec::new());
    let mut widths: Vec<u32> = Vec::new();
    for o in 0..l.ir.op_count() {
        let op = sc_word::OpId::new(o);
        if l.ir.op_kind(op) == sc_word::OpKind::Icmp {
            let a = l.ir.op_args(op)[0];
            widths.push(l.ir.value_width(a));
        }
    }
    // The read side compares its own 2 low bits and has one range compare of the window; the
    // write side has one test of the high bits. Before, each of the 4 elements had a wide one.
    let wide = widths.iter().filter(|w| **w > 2).count();
    assert_eq!(wide, 2, "{widths:?}");
    let r = regs(&l);
    let old: Vec<u128> = vec![0x11, 0x22, 0x33, 0x44];
    let mut state = Storage::new();
    for (id, v) in r.iter().zip(&old) {
        state.insert(*id, *v);
    }
    // An index in range, and indices whose low two bits name an element but whose high bits
    // are set write nothing.
    for wa in [0u128, 1, 2, 3, 4, 7, 0x1_0000, 0x8000_0001, 0xffff_ffff] {
        let ins = [inp("we", 1), inp("wa", wa), inp("wd", 0xee)];
        let (_, next) = run_state(&l, &ins, &state);
        for (k, id) in r.iter().enumerate() {
            let want = if wa == k as u128 { 0xee } else { old[k] };
            assert_eq!(next[id], want, "wa={wa:#x} element {k}");
        }
    }
}

#[test]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    reason = "test indices are small"
)]
fn the_write_decode_of_an_array_not_declared_from_zero_is_the_decode_of_its_read() {
    // `mem [3:0]`, `mem [5:2]` (descending, left not 0) and `mem [2:5]` (ascending, left not 0):
    // the low bits of the write position are built from the index as the read builds them, so
    // there are two subtractions of the low width (read and write) and none other, and every
    // index writes the element it names and no other.
    for (bounds, iw) in [
        ((3, 0), 3),
        ((5, 2), 3),
        ((2, 5), 3),
        ((5, 2), 32),
        ((2, 5), 32),
    ] {
        let l = lowered(&register_file_in(iw, bounds));
        assert_eq!(l.diags, Vec::new(), "{bounds:?}");
        let low_subs = (0..l.ir.op_count())
            .map(sc_word::OpId::new)
            .filter(|o| l.ir.op_kind(*o) == sc_word::OpKind::Sub)
            .filter(|o| {
                l.ir.value_width(sc_word::ValueId::new(l.ir.op_results(*o).start)) == 2
            })
            .count();
        assert_eq!(low_subs, 2, "{bounds:?} iw={iw}");
        let r = regs(&l);
        let old: Vec<u128> = vec![0x11, 0x22, 0x33, 0x44];
        let mut state = Storage::new();
        for (id, v) in r.iter().zip(&old) {
            state.insert(*id, *v);
        }
        let probe: Vec<u128> = if iw == 3 {
            (0..8).collect()
        } else {
            vec![0, 1, 2, 3, 4, 5, 6, 7, 0x1_0005, 0x8000_0002, 0xffff_ffff]
        };
        for wa in probe {
            for ra in 0..4u128 {
                let ins = [inp("we", 1), inp("wa", wa), inp("wd", 0xee), inp("ra", ra)];
                let (out, next) = run_state(&l, &ins, &state);
                for (p, id) in r.iter().enumerate() {
                    // The element at position p has the index left - p (descending) or
                    // left + p (ascending).
                    let index = if bounds.0 >= bounds.1 {
                        i128::from(bounds.0) - p as i128
                    } else {
                        i128::from(bounds.0) + p as i128
                    };
                    let want = if wa as i128 == index { 0xee } else { old[p] };
                    assert_eq!(next[id], want, "{bounds:?} wa={wa:#x} position {p}");
                }
                let rpos = if bounds.0 >= bounds.1 {
                    i128::from(bounds.0) - ra as i128
                } else {
                    ra as i128 - i128::from(bounds.0)
                };
                if (0..4).contains(&rpos) {
                    assert_eq!(out["q"], old[rpos as usize], "{bounds:?} read {ra}");
                }
            }
        }
    }
}

#[test]
fn a_signed_write_index_with_a_negative_value_writes_nothing() {
    // A 5-bit signed index over 6 elements (not a power of two): the numbers 6 and 7 and every
    // negative number write nothing.
    let mut b = ExBuilder::new();
    let (t1, t8, ti) = (
        b.bits(1, false, false),
        b.bits(8, false, false),
        b.bits(5, true, false),
    );
    let at = b.array(t8, 0, 5);
    let mut m = b.module("t");
    let clk = m.input("clk", t1);
    let wa = m.input("wa", ti);
    let wd = m.input("wd", t8);
    let mem = m.var("mem", VarKind::Variable, at);
    let (rwa, rwd) = (m.refv(wa), m.refv(wd));
    let target = elem(&mut m, mem, rwa, (0, 5), 8, t8);
    let write = m.stmt_assign(target, rwd, true);
    let rclk = m.refv(clk);
    m.proc_ff(Edge::Pos, rclk, write);
    m.done();
    let l = lowered(&b.finish(&[0]));
    let r = regs(&l);
    assert_eq!(r.len(), 6);
    let old: Vec<u128> = vec![1, 2, 3, 4, 5, 6];
    let mut state = Storage::new();
    for (id, v) in r.iter().zip(&old) {
        state.insert(*id, *v);
    }
    for wa in 0..32u128 {
        let ins = [inp("wa", wa), inp("wd", 0xee)];
        let (_, next) = run_state(&l, &ins, &state);
        for (k, id) in r.iter().enumerate() {
            let want = if wa == k as u128 { 0xee } else { old[k] };
            assert_eq!(next[id], want, "wa={wa} element {k}");
        }
    }
}

#[test]
fn array_constant_write_outside_is_a_note() {
    // mem[1] <= wd; mem[7] <= wd;  The second write is wholly outside and does nothing.
    let mut b = ExBuilder::new();
    let (t1, t8) = (b.bits(1, false, false), b.bits(8, false, false));
    let at = b.array(t8, 0, 3);
    let mut m = b.module("t");
    let clk = m.input("clk", t1);
    let wd = m.input("wd", t8);
    let q = m.output("q", t8);
    let mem = m.var("mem", VarKind::Variable, at);
    let mut items = Vec::new();
    for k in [1, 7] {
        let (i, v) = (kidx(&mut m, k), m.refv(wd));
        let target = elem(&mut m, mem, i, (0, 3), 8, t8);
        items.push(m.stmt_assign(target, v, true));
    }
    let body = m.stmt_block(&items);
    let rclk = m.refv(clk);
    m.proc_ff(Edge::Pos, rclk, body);
    let i = kidx(&mut m, 1);
    let read = elem(&mut m, mem, i, (0, 3), 8, t8);
    let l = m.refv(q);
    m.assign(l, read);
    m.done();
    let l = lowered(&b.finish(&[0]));
    let notes = of(&l.diags, &RTL0240);
    assert_eq!(notes.len(), 1, "{:#?}", l.diags);
    assert_eq!(notes[0].severity(), Severity::Note);
    assert!(notes[0].message.contains("`mem`"), "{}", notes[0].message);
    // The procedure drives element 1 only: the write outside drives no bit (IEEE 1800-2023
    // 11.5.3, its longest static prefix is itself), so no other element is a register.
    let r = regs(&l);
    assert_eq!(r.len(), 1);
    let mut state = Storage::new();
    state.insert(r[0], 0x20);
    let (out, next) = run_state(&l, &[inp("wd", 0xab)], &state);
    assert_eq!(next[&r[0]], 0xab);
    assert_eq!(out["q"], 0x20);
}

#[test]
fn array_write_two_dimensions_dynamic() {
    // mem[i][j] <= wd over `mem [0:1][0:2]`: the combination (i, j) is one register.
    let mut b = ExBuilder::new();
    let (t1, t2, t8) = (
        b.bits(1, false, false),
        b.bits(2, false, false),
        b.bits(8, false, false),
    );
    let row = b.array(t8, 0, 2);
    let two = b.array(row, 0, 1);
    let mut m = b.module("t");
    let clk = m.input("clk", t1);
    let wi = m.input("i", t1);
    let wj = m.input("j", t2);
    let wd = m.input("wd", t8);
    let mem = m.var("mem", VarKind::Variable, two);
    let q = m.output("q", t8);
    let (ri, rj, rwd) = (m.refv(wi), m.refv(wj), m.refv(wd));
    let r = elem(&mut m, mem, ri, (0, 1), 24, row);
    let target = m.expr(Expr::Index {
        base: r,
        index: rj,
        left: 0,
        right: 2,
        elem: 8,
        ty: t8,
        span: span(),
    });
    let body = m.stmt_assign(target, rwd, true);
    let rclk = m.refv(clk);
    m.proc_ff(Edge::Pos, rclk, body);
    let k0 = kidx(&mut m, 0);
    let read = elem(&mut m, mem, k0, (0, 1), 24, row);
    let k1 = kidx(&mut m, 1);
    let read = m.expr(Expr::Index {
        base: read,
        index: k1,
        left: 0,
        right: 2,
        elem: 8,
        ty: t8,
        span: span(),
    });
    let l = m.refv(q);
    m.assign(l, read);
    m.done();
    let l = lowered(&b.finish(&[0]));
    let r = regs(&l);
    assert_eq!(r.len(), 6);
    let mut state = Storage::new();
    for (k, id) in r.iter().enumerate() {
        state.insert(*id, 0x10 + k as u128);
    }
    for i in 0..2u128 {
        for j in 0..4u128 {
            let ins = [inp("i", i), inp("j", j), inp("wd", 0xcd)];
            let (out, next) = run_state(&l, &ins, &state);
            assert_eq!(out["q"], 0x11);
            for (k, id) in r.iter().enumerate() {
                let hit = j < 3 && (i * 3 + j) as usize == k;
                let want = if hit { 0xcd } else { 0x10 + k as u128 };
                assert_eq!(next[id], want, "i={i} j={j} element {k}");
            }
        }
    }
}

#[test]
fn array_size_warning_rtl0212() {
    let opts = LowerOptions {
        array_warn_bits: 64,
        unroll_limit: 65536,
        array_marks: false,
        array_min_rows: 16,
    };
    let module = |n: i32| {
        let mut b = ExBuilder::new();
        let t8 = b.bits(8, false, false);
        let at = b.array(t8, 0, n - 1);
        let mut m = b.module("t");
        m.var("mem", VarKind::Variable, at);
        m.done();
        b.finish(&[0])
    };
    let l = lowered_with(&module(9), &opts);
    let w = of(&l.diags, &RTL0212);
    assert_eq!(w.len(), 1, "{:#?}", l.diags);
    assert_eq!(w[0].severity(), Severity::Warning);
    assert_eq!(
        w[0].message,
        "`mem` is an array of 72 bits, above `frontend.array_warn_bits` (64)"
    );
    assert_eq!(
        w[0].payload,
        serde_json::json!({ "variable": "mem", "bits": 72, "limit": 64 })
    );
    // 8 x 8 = 64 bits is not above the knob.
    let l = lowered_with(&module(8), &opts);
    assert!(of(&l.diags, &RTL0212).is_empty(), "{:#?}", l.diags);
    // A struct array counts its storage, and a struct of fields only is no array.
    let mut b = ExBuilder::new();
    let (t4, t8) = (b.bits(4, false, false), b.bits(8, false, false));
    let st = b.struct_type(&[("a", t4), ("b", t8)]);
    let sa = b.array(st, 0, 5);
    let mut m = b.module("t");
    m.var("s", VarKind::Variable, sa);
    m.var("t", VarKind::Variable, st);
    m.done();
    let l = lowered_with(&b.finish(&[0]), &opts);
    let w = of(&l.diags, &RTL0212);
    assert_eq!(w.len(), 1, "{:#?}", l.diags);
    assert!(w[0].message.starts_with("`s` is an array of 72 bits"));
}

#[test]
fn huge_array_is_rtl0222() {
    // logic [31:0] a [0:2147483646]: 2147483647 elements, found from the declared range in
    // 64 bits before anything is allocated.
    let mut b = ExBuilder::new();
    let t32 = b.bits(32, false, true);
    let at = b.array(t32, 0, 2_147_483_646);
    let mut m = b.module("t");
    m.var("a", VarKind::Variable, at);
    m.done();
    let d = errors(&b.finish(&[0]));
    let errs: Vec<&Diagnostic> = d
        .iter()
        .filter(|d| d.severity() == Severity::Error)
        .collect();
    assert_eq!(errs.len(), 1, "{d:#?}");
    assert_eq!(errs[0].code(), RTL0222);
    assert_eq!(
        errs[0].message,
        "`a` has 68719476704 bits of storage, more than the 16777216 bits of one Word IR value"
    );
    assert!(
        of(&d, &RTL0212).is_empty(),
        "no size warning for an array that fails"
    );
}

#[test]
fn pattern_assigns_elements() {
    // assign a = '{x, y, z, w}: the first item is the left bound.
    for (left, right) in [(0, 3), (3, 0)] {
        let mut b = ExBuilder::new();
        let t8 = b.bits(8, false, false);
        let at = b.array(t8, left, right);
        let mut m = b.module("t");
        let ins: Vec<u32> = ["x", "y", "z", "w"]
            .iter()
            .map(|n| m.input(n, t8))
            .collect();
        let a = m.output("a", at);
        let items: Vec<u32> = ins.iter().map(|v| m.refv(*v)).collect();
        let p = m.expr(Expr::Pattern {
            items,
            ty: at,
            span: span(),
        });
        let l = m.refv(a);
        m.assign(l, p);
        m.done();
        let l = lowered(&b.finish(&[0]));
        let vals = [0x11u128, 0x22, 0x33, 0x44];
        let given: Vec<(String, u128)> = ["x", "y", "z", "w"]
            .iter()
            .zip(vals)
            .map(|(n, v)| inp(n, v))
            .collect();
        let out = run_dc(&l, &given, Dc::Zero);
        for (pos, k) in indices(left, right).iter().enumerate() {
            assert_eq!(
                out[&format!("a[{k}]")],
                vals[pos],
                "[{left}:{right}] element {k}"
            );
        }
    }
    // A struct pattern gives the fields in order; an array of arrays nests.
    let mut b = ExBuilder::new();
    let (t4, t8) = (b.bits(4, false, false), b.bits(8, false, false));
    let st = b.struct_type(&[("p", t4), ("q", t8)]);
    let row = b.array(t4, 0, 1);
    let two = b.array(row, 0, 1);
    let mut m = b.module("t");
    let (x, y) = (m.input("x", t4), m.input("y", t8));
    let s = m.output("s", st);
    let (rx, ry) = (m.refv(x), m.refv(y));
    let p = m.expr(Expr::Pattern {
        items: vec![rx, ry],
        ty: st,
        span: span(),
    });
    let l = m.refv(s);
    m.assign(l, p);
    // o = '{'{c0, c1}, '{c2, c3}} with four distinct inputs, so that a swapped row or column
    // is seen.
    let o = m.output("o", two);
    let cs: Vec<u32> = (0..4).map(|k| m.input(&format!("c{k}"), t4)).collect();
    let mut rows = Vec::new();
    for pair in cs.chunks(2) {
        let items: Vec<u32> = pair.iter().map(|v| m.refv(*v)).collect();
        rows.push(m.expr(Expr::Pattern {
            items,
            ty: row,
            span: span(),
        }));
    }
    let p = m.expr(Expr::Pattern {
        items: rows,
        ty: two,
        span: span(),
    });
    let l = m.refv(o);
    m.assign(l, p);
    m.done();
    let l = lowered(&b.finish(&[0]));
    let given = [
        inp("x", 0x9),
        inp("y", 0x5a),
        inp("c0", 0x1),
        inp("c1", 0x2),
        inp("c2", 0x4),
        inp("c3", 0x8),
    ];
    let out = run_dc(&l, &given, Dc::Zero);
    assert_eq!((out["s.p"], out["s.q"]), (0x9, 0x5a));
    for i in 0..2usize {
        for j in 0..2usize {
            assert_eq!(
                out[&format!("o[{i}][{j}]")],
                1 << (2 * i + j),
                "row {i} column {j}"
            );
        }
    }
}

#[test]
fn array_assigns_whole() {
    // assign b = a; over a 2 x 3 array and over a struct.
    let mut b = ExBuilder::new();
    let (t4, t8) = (b.bits(4, false, false), b.bits(8, false, false));
    let row = b.array(t8, 0, 2);
    let two = b.array(row, 0, 1);
    let st = b.struct_type(&[("p", t4), ("q", t8)]);
    let mut m = b.module("t");
    let a = m.input("a", two);
    let o = m.output("o", two);
    let s = m.input("s", st);
    let u = m.output("u", st);
    for (dst, src) in [(o, a), (u, s)] {
        let (l, r) = (m.refv(dst), m.refv(src));
        m.assign(l, r);
    }
    m.done();
    let l = lowered(&b.finish(&[0]));
    let mut ins: Vec<(String, u128)> = (0..2)
        .flat_map(|i| (0..3).map(move |j| (format!("a[{i}][{j}]"), data(i * 3 + j))))
        .collect();
    ins.push(inp("s.p", 0xc));
    ins.push(inp("s.q", 0x77));
    let out = run_dc(&l, &ins, Dc::Zero);
    for i in 0..2 {
        for j in 0..3 {
            assert_eq!(out[&format!("o[{i}][{j}]")], data(i * 3 + j));
        }
    }
    assert_eq!((out["u.p"], out["u.q"]), (0xc, 0x77));
}

#[test]
fn struct_array_fields() {
    // s is `struct { logic [3:0] a; logic [7:0] b; } s [0:1]`.
    let mut b = ExBuilder::new();
    let (t1, t4, t8) = (
        b.bits(1, false, false),
        b.bits(4, false, true),
        b.bits(8, false, true),
    );
    let st = b.struct_type(&[("a", t4), ("b", t8)]);
    let sa = b.array(st, 0, 1);
    let mut m = b.module("t");
    let s = m.input("s", sa);
    let i = m.input("i", t1);
    let o = m.output("o", sa);
    let y1 = m.output("y1", t8);
    let y2 = m.output("y2", t4);
    let field = |m: &mut ModBuilder<'_>, arr: u32, idx: u32, f: u32, ty: u32| {
        let e = elem(m, arr, idx, (0, 1), 12, st);
        m.expr(Expr::Field {
            base: e,
            index: f,
            ty,
            span: span(),
        })
    };
    // y1 = s[1].b; y2 = s[i].a
    let k1 = kidx(&mut m, 1);
    let e = field(&mut m, s, k1, 1, t8);
    let l = m.refv(y1);
    m.assign(l, e);
    let ri = m.refv(i);
    let e = field(&mut m, s, ri, 0, t4);
    let l = m.refv(y2);
    m.assign(l, e);
    // o[k].a = s[1 - k].b[3:0]; o[k].b = s[k].a zero-extended is not needed: use s[k].b.
    for k in 0..2 {
        let ko = kidx(&mut m, k);
        let kr = kidx(&mut m, 1 - k);
        let src = field(&mut m, s, kr, 0, t4);
        let dst = field(&mut m, o, ko, 0, t4);
        m.assign(dst, src);
        let ko = kidx(&mut m, k);
        let kr = kidx(&mut m, k);
        let src = field(&mut m, s, kr, 1, t8);
        let dst = field(&mut m, o, ko, 1, t8);
        m.assign(dst, src);
    }
    m.done();
    let l = lowered(&b.finish(&[0]));
    assert_eq!(l.diags, Vec::new());
    let base: Vec<(String, u128)> = vec![
        inp("s[0].a", 0x3),
        inp("s[0].b", 0xa1),
        inp("s[1].a", 0xc),
        inp("s[1].b", 0x5e),
    ];
    for iv in 0..2u128 {
        let mut ins = base.clone();
        ins.push(inp("i", iv));
        let out = run_dc(&l, &ins, Dc::Zero);
        assert_eq!(out["y1"], 0x5e);
        assert_eq!(out["y2"], if iv == 0 { 0x3 } else { 0xc });
        assert_eq!(out["o[0].a"], 0xc);
        assert_eq!(out["o[1].a"], 0x3);
        assert_eq!(out["o[0].b"], 0xa1);
        assert_eq!(out["o[1].b"], 0x5e);
    }
}

#[test]
fn foreach_writes_elements_and_a_dynamic_read_sees_them() {
    // always_comb foreach (mem[i]) mem[i] = a ^ i;   assign y = mem[sel];
    let mut b = ExBuilder::new();
    let (t2, t8) = (b.bits(2, false, false), b.bits(8, false, false));
    let at = b.array(t8, 0, 3);
    let mut m = b.module("t");
    let a = m.input("a", t8);
    let sel = m.input("sel", t2);
    let y = m.output("y", t8);
    let mem = m.var("mem", VarKind::Variable, at);
    let i = m.var("i", VarKind::Local, t8);
    let (ra, ri) = (m.refv(a), m.refv(i));
    let v = m.binary(crate::exchange::model::BinOp::Xor, ra, ri);
    let ki = m.refv(i);
    let target = elem(&mut m, mem, ki, (0, 3), 8, t8);
    let body = m.stmt_assign(target, v, false);
    let array = m.refv(mem);
    let fe = m.stmt(Stmt::Foreach {
        array,
        vars: vec![Some(i)],
        body,
        span: span(),
    });
    m.proc_comb(fe);
    let rsel = m.refv(sel);
    let read = elem(&mut m, mem, rsel, (0, 3), 8, t8);
    let l = m.refv(y);
    m.assign(l, read);
    m.done();
    let l = lowered(&b.finish(&[0]));
    for a in [0u128, 0x35, 0xff] {
        for s in 0..4u128 {
            let out = run_dc(&l, &[inp("a", a), inp("sel", s)], Dc::Zero);
            assert_eq!(out["y"], a ^ s, "a={a:#x} sel={s}");
        }
    }
}

/// `always_comb begin c = 0; c[start +: n] = d; end` over a packed vector `c` of `w` bits whose
/// dimension is `[left:right]` with elements of `elem` bits.
fn clipped_write(
    (left, right, elem): (i32, i32, u32),
    (start, n): (u32, u32),
    (w, dw): (u32, u32),
) -> Exchange {
    let mut b = ExBuilder::new();
    let (tw, td) = (b.bits(w, false, false), b.bits(dw, false, false));
    let mut m = b.module("t");
    let d = m.input("d", td);
    let c = m.output("c", tw);
    let zero = m.konst(tw, "0");
    let lc = m.refv(c);
    let s0 = m.stmt_assign(lc, zero, false);
    let (base, st, rd) = (
        m.refv(c),
        kidx(&mut m, i32::try_from(start).unwrap()),
        m.refv(d),
    );
    let part = m.expr(Expr::Part {
        base,
        start: st,
        width: n,
        dir: PartDir::Up,
        left,
        right,
        elem,
        ty: td,
        span: span(),
    });
    let s1 = m.stmt_assign(part, rd, false);
    let body = m.stmt_block(&[s0, s1]);
    m.proc_comb(body);
    m.done();
    b.finish(&[0])
}

#[test]
fn clipped_write_on_an_ascending_dimension() {
    // logic [0:7] c; c[6 +: 4] = d: the indices 6 and 7 are inside, 8 and 9 are not
    // (IEEE 1800-2023 11.5.1). The first index of an ascending dimension is the most significant
    // bit, so d[3] goes to index 6 (bit 1) and d[2] to index 7 (bit 0).
    let l = lowered(&clipped_write((0, 7, 1), (6, 4), (8, 4)));
    let notes = of(&l.diags, &RTL0244);
    assert_eq!(notes.len(), 1, "{:#?}", l.diags);
    assert!(notes[0].message.contains("`c`"));
    for d in 0..16u128 {
        let out = run_dc(&l, &[inp("d", d)], Dc::Zero);
        assert_eq!(out["c"], (d >> 2) & 3, "d={d:#x}");
    }
}

#[test]
fn clipped_write_with_wide_elements() {
    // logic [3:0][3:0] p; p[3 +: 2] = d: element 3 (bits 15:12) is inside, element 4 is not; the
    // value of a descending dimension has its highest index first, so d[3:0] goes to element 3.
    let l = lowered(&clipped_write((3, 0, 4), (3, 2), (16, 8)));
    assert_eq!(of(&l.diags, &RTL0244).len(), 1, "{:#?}", l.diags);
    for d in [0u128, 0x5a, 0xa5, 0xff, 0x0f, 0xf0] {
        let out = run_dc(&l, &[inp("d", d)], Dc::Zero);
        assert_eq!(out["c"], (d & 0xf) << 12, "d={d:#x}");
    }
    // logic [0:3][3:0] q; q[2 +: 3] = d: elements 2 and 3 are inside, element 4 is not. The
    // first index of an ascending dimension is the most significant element.
    let l = lowered(&clipped_write((0, 3, 4), (2, 3), (16, 12)));
    assert_eq!(of(&l.diags, &RTL0244).len(), 1, "{:#?}", l.diags);
    for d in [0u128, 0x5a3, 0xa5c, 0xfff, 0x00f, 0xf00] {
        let out = run_dc(&l, &[inp("d", d)], Dc::Zero);
        assert_eq!(
            out["c"],
            (((d >> 8) & 0xf) << 4) | ((d >> 4) & 0xf),
            "d={d:#x}"
        );
    }
}

#[test]
fn struct_array_dynamic_field_write() {
    // always_ff @(posedge clk) s[i].b <= wd;   over `struct { logic [3:0] a; logic [7:0] b; } s [0:1]`
    let mut b = ExBuilder::new();
    let (t1, t4, t8) = (
        b.bits(1, false, false),
        b.bits(4, false, false),
        b.bits(8, false, false),
    );
    let st = b.struct_type(&[("a", t4), ("b", t8)]);
    let sa = b.array(st, 0, 1);
    let mut m = b.module("t");
    let clk = m.input("clk", t1);
    let i = m.input("i", t1);
    let wd = m.input("wd", t8);
    let s = m.var("s", VarKind::Variable, sa);
    let (ri, rwd) = (m.refv(i), m.refv(wd));
    let e = elem(&mut m, s, ri, (0, 1), 12, st);
    let target = m.expr(Expr::Field {
        base: e,
        index: 1,
        ty: t8,
        span: span(),
    });
    let body = m.stmt_assign(target, rwd, true);
    let rclk = m.refv(clk);
    m.proc_ff(Edge::Pos, rclk, body);
    m.done();
    let l = lowered(&b.finish(&[0]));
    // The leaves s[0].a, s[0].b, s[1].a, s[1].b: the a leaves hold, a b leaf loads on its index.
    let r = regs(&l);
    assert_eq!(r.len(), 4);
    let mut state = Storage::new();
    for (k, id) in r.iter().enumerate() {
        state.insert(*id, 1 + k as u128);
    }
    for iv in 0..2u128 {
        let (_, next) = run_state(&l, &[inp("i", iv), inp("wd", 0x77)], &state);
        for (k, id) in r.iter().enumerate() {
            let hit = k == 1 + 2 * iv as usize;
            assert_eq!(
                next[id],
                if hit { 0x77 } else { 1 + k as u128 },
                "i={iv} leaf {k}"
            );
        }
    }
}

#[test]
fn array_read_in_a_procedure() {
    // always_comb y = a[i];   with an input array and a computed index.
    let mut b = ExBuilder::new();
    let (t2, t8) = (b.bits(2, false, false), b.bits(8, false, false));
    let at = b.array(t8, 0, 3);
    let mut m = b.module("t");
    let a = m.input("a", at);
    let i = m.input("i", t2);
    let y = m.output("y", t8);
    let ri = m.refv(i);
    let e = elem(&mut m, a, ri, (0, 3), 8, t8);
    let l = m.refv(y);
    let s = m.stmt_assign(l, e, false);
    m.proc_comb(s);
    m.done();
    let l = lowered(&b.finish(&[0]));
    let ins: Vec<(String, u128)> = (0..4).map(|k| (format!("a[{k}]"), data(k))).collect();
    for k in 0..4i32 {
        let mut with_i = ins.clone();
        with_i.push(inp("i", u128::from(k.unsigned_abs())));
        assert_eq!(run_dc(&l, &with_i, Dc::Zero)["y"], data(k));
    }
}

#[test]
fn continuous_write_with_a_computed_element_index_is_rtl0229() {
    // assign a[i] = x;   A continuous driver writes fixed bits.
    let mut b = ExBuilder::new();
    let (t2, t8) = (b.bits(2, false, false), b.bits(8, false, false));
    let at = b.array(t8, 0, 3);
    let mut m = b.module("t");
    let x = m.input("x", t8);
    let i = m.input("i", t2);
    let a = m.output("a", at);
    let ri = m.refv(i);
    let target = elem(&mut m, a, ri, (0, 3), 8, t8);
    let rx = m.refv(x);
    m.assign(target, rx);
    m.done();
    let d = errors(&b.finish(&[0]));
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), crate::codes::RTL0229);
    assert_eq!(
        d[0].message,
        "the assignment writes `a` at a computed index; the index of a continuous target must be constant"
    );
}

/// A module `sub` with an array port and a struct port in and out:
/// `o[0] = a[1]; o[1] = a[0]; u.p = s.q; u.q = s.p;` and a top that connects its own variables.
fn port_modules() -> Exchange {
    let mut b = ExBuilder::new();
    let t2 = b.bits(2, false, false);
    let at = b.array(t2, 0, 1);
    let st = b.struct_type(&[("p", t2), ("q", t2)]);
    let mut sub = b.module("sub");
    let a = sub.input("a", at);
    let s = sub.input("s", st);
    let o = sub.output("o", at);
    let u = sub.output("u", st);
    for (dst, k) in [(0, 1), (1, 0)] {
        let (kd, ks) = (kidx(&mut sub, dst), kidx(&mut sub, k));
        let l = elem(&mut sub, o, kd, (0, 1), 2, t2);
        let r = elem(&mut sub, a, ks, (0, 1), 2, t2);
        sub.assign(l, r);
    }
    for (dst, src) in [(0, 1), (1, 0)] {
        let (ru, rs) = (sub.refv(u), sub.refv(s));
        let l = sub.expr(Expr::Field {
            base: ru,
            index: dst,
            ty: t2,
            span: span(),
        });
        let r = sub.expr(Expr::Field {
            base: rs,
            index: src,
            ty: t2,
            span: span(),
        });
        sub.assign(l, r);
    }
    let msub = sub.done();
    let mut top = b.module("top");
    let vars = [
        top.input("pa", at),
        top.input("ps", st),
        top.output("po", at),
        top.output("pu", st),
    ];
    let conns: Vec<Option<u32>> = vars.iter().map(|v| Some(top.refv(*v))).collect();
    top.inst("u0", msub, &conns);
    top.done();
    b.finish(&[1])
}

#[test]
fn unpacked_ports_connect_leaf_by_leaf() {
    let l = lowered(&port_modules());
    assert_eq!(l.diags, Vec::new());
    for a0 in 0..4u128 {
        for a1 in 0..4u128 {
            for p in 0..4u128 {
                for q in 0..4u128 {
                    let ins = [
                        inp("pa[0]", a0),
                        inp("pa[1]", a1),
                        inp("ps.p", p),
                        inp("ps.q", q),
                    ];
                    let out = run_dc(&l, &ins, Dc::Zero);
                    assert_eq!((out["po[0]"], out["po[1]"]), (a1, a0), "array");
                    assert_eq!((out["pu.p"], out["pu.q"]), (q, p), "struct");
                }
            }
        }
    }
}

#[test]
fn computed_write_drives_only_its_static_prefix() {
    // struct { logic [3:0] arr [0:1]; logic [3:0] other; } s;
    // always_comb begin s.arr = '{0, 0}; s.arr[i] = x; end   assign s.other = y;
    let mut b = ExBuilder::new();
    let (t1, t4) = (b.bits(1, false, false), b.bits(4, false, false));
    let arr = b.array(t4, 0, 1);
    let st = b.struct_type(&[("arr", arr), ("other", t4)]);
    let mut m = b.module("t");
    let (i, x, y) = (m.input("i", t1), m.input("x", t4), m.input("y", t4));
    let s = m.var("s", VarKind::Variable, st);
    let outs: Vec<u32> = (0..3).map(|k| m.output(&format!("q{k}"), t4)).collect();
    let field = |m: &mut ModBuilder<'_>, idx: u32, ty: u32| {
        let base = m.refv(s);
        m.expr(Expr::Field {
            base,
            index: idx,
            ty,
            span: span(),
        })
    };
    let (z0, z1) = (m.konst(t4, "0"), m.konst(t4, "0"));
    let zeros = m.expr(Expr::Pattern {
        items: vec![z0, z1],
        ty: arr,
        span: span(),
    });
    let target = field(&mut m, 0, arr);
    let s0 = m.stmt_assign(target, zeros, false);
    let (ri, rx) = (m.refv(i), m.refv(x));
    let a = field(&mut m, 0, arr);
    let target = m.expr(Expr::Index {
        base: a,
        index: ri,
        left: 0,
        right: 1,
        elem: 4,
        ty: t4,
        span: span(),
    });
    let s1 = m.stmt_assign(target, rx, false);
    let body = m.stmt_block(&[s0, s1]);
    m.proc_comb(body);
    let target = field(&mut m, 1, t4);
    let ry = m.refv(y);
    m.assign(target, ry);
    for (k, q) in outs.iter().enumerate() {
        let src = if k < 2 {
            let a = field(&mut m, 0, arr);
            let ik = kidx(&mut m, i32::try_from(k).unwrap());
            m.expr(Expr::Index {
                base: a,
                index: ik,
                left: 0,
                right: 1,
                elem: 4,
                ty: t4,
                span: span(),
            })
        } else {
            field(&mut m, 1, t4)
        };
        let l = m.refv(*q);
        m.assign(l, src);
    }
    m.done();
    let l = lowered(&b.finish(&[0]));
    assert!(
        of(&l.diags, &crate::codes::RTL0204).is_empty(),
        "{:#?}",
        l.diags
    );
    for iv in 0..2u128 {
        let out = run_dc(&l, &[inp("i", iv), inp("x", 0xb), inp("y", 0x6)], Dc::Zero);
        assert_eq!(out["q0"], if iv == 0 { 0xb } else { 0 });
        assert_eq!(out["q1"], if iv == 1 { 0xb } else { 0 });
        assert_eq!(out["q2"], 0x6);
    }
}

#[test]
fn computed_writes_to_two_rows_do_not_conflict() {
    // always_ff m[1][i] <= x;   always_ff m[0][j] <= y;   over `m [0:1][0:2]`.
    let mut b = ExBuilder::new();
    let (t1, t2, t8) = (
        b.bits(1, false, false),
        b.bits(2, false, false),
        b.bits(8, false, false),
    );
    let row = b.array(t8, 0, 2);
    let two = b.array(row, 0, 1);
    let mut m = b.module("t");
    let clk = m.input("clk", t1);
    let (i, j) = (m.input("i", t2), m.input("j", t2));
    let (x, y) = (m.input("x", t8), m.input("y", t8));
    let mem = m.var("m", VarKind::Variable, two);
    for (r, idx, val) in [(1, i, x), (0, j, y)] {
        let kr = kidx(&mut m, r);
        let row_e = elem(&mut m, mem, kr, (0, 1), 24, row);
        let (ri, rv) = (m.refv(idx), m.refv(val));
        let target = m.expr(Expr::Index {
            base: row_e,
            index: ri,
            left: 0,
            right: 2,
            elem: 8,
            ty: t8,
            span: span(),
        });
        let body = m.stmt_assign(target, rv, true);
        let rclk = m.refv(clk);
        m.proc_ff(Edge::Pos, rclk, body);
    }
    m.done();
    let l = lowered(&b.finish(&[0]));
    let r = regs(&l);
    assert_eq!(r.len(), 6);
    let mut state = Storage::new();
    for (k, id) in r.iter().enumerate() {
        state.insert(*id, 0x10 + k as u128);
    }
    for iv in 0..4u128 {
        for jv in 0..4u128 {
            let ins = [inp("i", iv), inp("j", jv), inp("x", 0xaa), inp("y", 0xbb)];
            let (_, next) = run_state(&l, &ins, &state);
            for (k, id) in r.iter().enumerate() {
                // The first process drives row 1, so its registers come first.
                let (row, col) = (1 - k / 3, (k % 3) as u128);
                let want = if row == 1 && iv == col {
                    0xaa
                } else if row == 0 && jv == col {
                    0xbb
                } else {
                    0x10 + k as u128
                };
                assert_eq!(next[id], want, "i={iv} j={jv} element {k}");
            }
        }
    }
}

#[test]
fn computed_write_alone_still_latches() {
    // always_comb mem[i] = d;   The other elements keep their value: a latch each.
    let mut b = ExBuilder::new();
    let (t1, t8) = (b.bits(1, false, false), b.bits(8, false, false));
    let at = b.array(t8, 0, 1);
    let mut m = b.module("t");
    let (i, d) = (m.input("i", t1), m.input("d", t8));
    let mem = m.var("mem", VarKind::Variable, at);
    let q = m.output("q", t8);
    let (ri, rd) = (m.refv(i), m.refv(d));
    let target = elem(&mut m, mem, ri, (0, 1), 8, t8);
    let s = m.stmt_assign(target, rd, false);
    m.proc_comb(s);
    let k0 = kidx(&mut m, 0);
    let r = elem(&mut m, mem, k0, (0, 1), 8, t8);
    let l = m.refv(q);
    m.assign(l, r);
    m.done();
    let l = lowered(&b.finish(&[0]));
    let w = of(&l.diags, &crate::codes::RTL0204);
    assert_eq!(w.len(), 1, "{:#?}", l.diags);
    assert!(w[0].message.contains("`mem`"), "{}", w[0].message);
    assert_eq!(built(&l).count(OpKind::Latch), 2);
}

#[test]
fn bit_with_a_computed_index_inside_an_element_with_a_computed_index() {
    // always_ff mem[i][j] <= d;  and  mem[i][j +: 2] <= e;  over `logic [3:0] mem [0:1]`.
    for part in [false, true] {
        let mut b = ExBuilder::new();
        let (t1, t2, t3, t4) = (
            b.bits(1, false, false),
            b.bits(2, false, false),
            b.bits(3, false, false),
            b.bits(4, false, false),
        );
        let at = b.array(t4, 0, 1);
        let mut m = b.module("t");
        let clk = m.input("clk", t1);
        let (i, j) = (m.input("i", t1), m.input("j", t3));
        let d = m.input("d", t2);
        let mem = m.var("mem", VarKind::Variable, at);
        let ri = m.refv(i);
        let element = elem(&mut m, mem, ri, (0, 1), 4, t4);
        let (rj, rd) = (m.refv(j), m.refv(d));
        let (target, value) = if part {
            let p = m.expr(Expr::Part {
                base: element,
                start: rj,
                width: 2,
                dir: PartDir::Up,
                left: 3,
                right: 0,
                elem: 1,
                ty: t2,
                span: span(),
            });
            (p, rd)
        } else {
            let bit = m.expr(Expr::Index {
                base: element,
                index: rj,
                left: 3,
                right: 0,
                elem: 1,
                ty: t1,
                span: span(),
            });
            let one = m.expr(Expr::Range {
                base: rd,
                msb: 0,
                lsb: 0,
                left: 1,
                right: 0,
                elem: 1,
                ty: t1,
                span: span(),
            });
            (bit, one)
        };
        let body = m.stmt_assign(target, value, true);
        let rclk = m.refv(clk);
        m.proc_ff(Edge::Pos, rclk, body);
        m.done();
        let l = lowered(&b.finish(&[0]));
        // Each bit of an element has its own select, so each is a register: bit `b` of
        // element `e` is register `4 * e + b`.
        let r = regs(&l);
        assert_eq!(r.len(), 8);
        let old = [0b0101u128, 0b1010];
        let mut state = Storage::new();
        for (k, id) in r.iter().enumerate() {
            state.insert(*id, (old[k / 4] >> (k % 4)) & 1);
        }
        for iv in 0..2u128 {
            for jv in 0..8u128 {
                for dv in 0..4u128 {
                    let ins = [inp("i", iv), inp("j", jv), inp("d", dv)];
                    let (_, next) = run_state(&l, &ins, &state);
                    for e in 0..2usize {
                        let mut want = old[e];
                        if e as u128 == iv {
                            let n = if part { 2 } else { 1 };
                            for t in 0..n {
                                let idx = jv + t;
                                // Only the bits inside the element are written; the value
                                // bit `t` goes to index `j + t`.
                                if idx < 4 {
                                    want = (want & !(1 << idx)) | (((dv >> t) & 1) << idx);
                                }
                            }
                        }
                        let got: u128 = (0..4).map(|b| next[&r[4 * e + b]] << b).sum();
                        assert_eq!(got, want, "part={part} i={iv} j={jv} d={dv} element {e}");
                    }
                }
            }
        }
    }
}

#[test]
fn async_reset_of_an_array_with_a_constant_pattern() {
    // always_ff @(posedge clk or negedge rst_n)
    //   if (!rst_n) mem <= '{default: '0}; else mem[wa] <= wd;
    let mut b = ExBuilder::new();
    let (t1, t2, t8) = (
        b.bits(1, false, false),
        b.bits(2, false, false),
        b.bits(8, false, false),
    );
    let at = b.array(t8, 0, 3);
    let mut m = b.module("t");
    let clk = m.input("clk", t1);
    let rst_n = m.input("rst_n", t1);
    let (wa, wd) = (m.input("wa", t2), m.input("wd", t8));
    let mem = m.var("mem", VarKind::Variable, at);
    let q = m.output("q", t8);
    let items: Vec<u32> = (0..4).map(|_| m.konst(t8, "0")).collect();
    let zero = m.expr(Expr::Pattern {
        items,
        ty: at,
        span: span(),
    });
    let whole = m.refv(mem);
    let reset = m.stmt_assign(whole, zero, true);
    let (rwa, rwd) = (m.refv(wa), m.refv(wd));
    let target = elem(&mut m, mem, rwa, (0, 3), 8, t8);
    let next = m.stmt_assign(target, rwd, true);
    let rr = m.refv(rst_n);
    let cond = m.unary(crate::exchange::model::UnaryOp::Lnot, rr);
    let body = m.stmt_if(cond, reset, Some(next));
    let (ck, rs) = (m.refv(clk), m.refv(rst_n));
    m.proc_events(
        crate::exchange::model::ProcKind::AlwaysFf,
        &[(Edge::Pos, ck), (Edge::Neg, rs)],
        body,
    );
    let k1 = kidx(&mut m, 1);
    let r = elem(&mut m, mem, k1, (0, 3), 8, t8);
    let l = m.refv(q);
    m.assign(l, r);
    m.done();
    let l = lowered(&b.finish(&[0]));
    assert_eq!(l.diags, Vec::new());
    let r = regs(&l);
    assert_eq!(r.len(), 4);
    let mut state = Storage::new();
    for (k, id) in r.iter().enumerate() {
        state.insert(*id, 0x20 + k as u128);
    }
    // Reset is asynchronous: the output shows 0 at once and the edge keeps 0.
    let (out, next) = run_state(
        &l,
        &[inp("rst_n", 0), inp("wa", 2), inp("wd", 0x55)],
        &state,
    );
    assert_eq!(out["q"], 0);
    assert!(r.iter().all(|id| next[id] == 0));
    for wa in 0..4u128 {
        let (out, next) = run_state(
            &l,
            &[inp("rst_n", 1), inp("wa", wa), inp("wd", 0x55)],
            &state,
        );
        assert_eq!(out["q"], 0x21);
        for (k, id) in r.iter().enumerate() {
            let want = if wa as usize == k {
                0x55
            } else {
                0x20 + k as u128
            };
            assert_eq!(next[id], want, "wa={wa} element {k}");
        }
    }
}

#[test]
fn computed_bit_of_an_element_outside_the_array_drives_nothing() {
    // assign m[7][i] = a;  over `logic [3:0] m [0:3]`: the constant element index is outside,
    // so the write does nothing for any `i` (IEEE 1800-2023 7.4.5); `m` stays undriven and is
    // no driver of the procedure that writes it.
    let mut b = ExBuilder::new();
    let (t1, t2, t4) = (
        b.bits(1, false, false),
        b.bits(2, false, false),
        b.bits(4, false, false),
    );
    let at = b.array(t4, 0, 3);
    let mut m = b.module("t");
    let (i, a) = (m.input("i", t2), m.input("a", t1));
    let mem = m.var("m", VarKind::Variable, at);
    let k7 = kidx(&mut m, 7);
    let element = elem(&mut m, mem, k7, (0, 3), 4, t4);
    let ri = m.refv(i);
    let target = m.expr(Expr::Index {
        base: element,
        index: ri,
        left: 3,
        right: 0,
        elem: 1,
        ty: t1,
        span: span(),
    });
    let ra = m.refv(a);
    m.assign(target, ra);
    m.done();
    let l = lowered(&b.finish(&[0]));
    let d = of(&l.diags, &crate::codes::RTL0253);
    assert_eq!(d.len(), 1, "{:#?}", l.diags);
    assert_eq!(
        d[0].message,
        "the assignment writes `m` wholly outside its bits, so it drives nothing (IEEE 1800-2023 7.4.5, 11.5.1)"
    );
}

#[test]
fn constant_index_outside_the_inner_dimension_in_a_continuous_target() {
    // assign m[i][5] = x;  over `m [0:1][0:2]`: the constant index is outside the inner
    // dimension, so the write does nothing for any `i` (IEEE 1800-2023 7.4.5), the note
    // RTL0253, and not the error of the computed index (RTL0229): the outside index is found
    // first.
    let mut b = ExBuilder::new();
    let (t1, t8) = (b.bits(1, false, false), b.bits(8, false, false));
    let row = b.array(t8, 0, 2);
    let two = b.array(row, 0, 1);
    let mut m = b.module("t");
    let (i, x) = (m.input("i", t1), m.input("x", t8));
    let o = m.output("m", two);
    let ri = m.refv(i);
    let row_e = elem(&mut m, o, ri, (0, 1), 24, row);
    let k5 = kidx(&mut m, 5);
    let target = m.expr(Expr::Index {
        base: row_e,
        index: k5,
        left: 0,
        right: 2,
        elem: 8,
        ty: t8,
        span: span(),
    });
    let rx = m.refv(x);
    m.assign(target, rx);
    m.done();
    let l = lowered(&b.finish(&[0]));
    let d: Vec<_> = l
        .diags
        .iter()
        .filter(|d| d.code() == crate::codes::RTL0253)
        .collect();
    assert_eq!(d.len(), 1, "{:#?}", l.diags);
    assert_eq!(
        d[0].message,
        "the assignment writes `m` wholly outside its bits, so it drives nothing (IEEE 1800-2023 7.4.5, 11.5.1)"
    );
}

#[test]
fn computed_bit_of_a_constant_prefix_is_clipped_to_its_element() {
    // always_ff m[1][j] <= d;  always_ff m[0] <= y0;  always_ff m[2] <= y2;  over
    // `logic [7:0] m [0:2]`, and the same for `ps.f[j] <= d` with a struct { f; g }.
    for in_struct in [false, true] {
        let mut b = ExBuilder::new();
        let (t1, t4, t8) = (
            b.bits(1, false, false),
            b.bits(4, false, false),
            b.bits(8, false, false),
        );
        let at = b.array(t8, 0, 2);
        let st = b.struct_type(&[("f", t8), ("g", t8)]);
        let mut m = b.module("t");
        let clk = m.input("clk", t1);
        let (j, d) = (m.input("j", t4), m.input("d", t1));
        let (y0, y2) = (m.input("y0", t8), m.input("y2", t8));
        let var = m.var("v", VarKind::Variable, if in_struct { st } else { at });
        // The byte that the bit write lands in, and the bytes next to it.
        let byte = |m: &mut ModBuilder<'_>, which: i32| {
            if in_struct {
                let base = m.refv(var);
                m.expr(Expr::Field {
                    base,
                    index: u32::try_from(which).unwrap(),
                    ty: t8,
                    span: span(),
                })
            } else {
                let k = kidx(m, which);
                elem(m, var, k, (0, 2), 8, t8)
            }
        };
        let (own, before, after) = if in_struct { (0, 1, 1) } else { (1, 0, 2) };
        let target_byte = byte(&mut m, own);
        let (rj, rd) = (m.refv(j), m.refv(d));
        let target = m.expr(Expr::Index {
            base: target_byte,
            index: rj,
            left: 7,
            right: 0,
            elem: 1,
            ty: t1,
            span: span(),
        });
        let body = m.stmt_assign(target, rd, true);
        let rclk = m.refv(clk);
        m.proc_ff(Edge::Pos, rclk, body);
        let others: Vec<(i32, u32)> = if in_struct {
            vec![(before, y0)]
        } else {
            vec![(before, y0), (after, y2)]
        };
        for (k, src) in others {
            let target = byte(&mut m, k);
            let rv = m.refv(src);
            let body = m.stmt_assign(target, rv, true);
            let rclk = m.refv(clk);
            m.proc_ff(Edge::Pos, rclk, body);
        }
        m.done();
        let l = lowered(&b.finish(&[0]));
        let r = regs(&l);
        let neighbours = if in_struct { 1 } else { 2 };
        // Eight one-bit registers for the bits of the byte, then one register per neighbour.
        assert_eq!(r.len(), 8 + neighbours, "in_struct={in_struct}");
        let old = 0b1010_0110u128;
        let mut state = Storage::new();
        for (b, id) in r.iter().take(8).enumerate() {
            state.insert(*id, (old >> b) & 1);
        }
        for id in &r[8..] {
            state.insert(*id, 0x3c);
        }
        for jv in 0..16u128 {
            for dv in 0..2u128 {
                let ins = [inp("j", jv), inp("d", dv), inp("y0", 0x81), inp("y2", 0x42)];
                let (_, next) = run_state(&l, &ins, &state);
                for b in 0..8usize {
                    let want = if jv == b as u128 { dv } else { (old >> b) & 1 };
                    assert_eq!(next[&r[b]], want, "in_struct={in_struct} j={jv} bit {b}");
                }
                // The neighbours load their own values: a bit select that sticks out does not
                // reach them.
                assert_eq!(next[&r[8]], 0x81);
                if !in_struct {
                    assert_eq!(next[&r[9]], 0x42);
                }
            }
        }
    }
}

#[test]
fn computed_bit_that_sticks_out_does_not_reach_the_next_element() {
    // always_comb begin v = '{0, 0, 0}; v[1][j] = d; end   over `logic [7:0] v [0:2]`; the
    // neighbours must stay 0 for every j, in or out of range.
    let mut b = ExBuilder::new();
    let (t1, t4, t8) = (
        b.bits(1, false, false),
        b.bits(4, false, false),
        b.bits(8, false, false),
    );
    let at = b.array(t8, 0, 2);
    let mut m = b.module("t");
    let (j, d) = (m.input("j", t4), m.input("d", t1));
    let v = m.var("v", VarKind::Variable, at);
    let outs: Vec<u32> = (0..3).map(|k| m.output(&format!("o{k}"), t8)).collect();
    let items: Vec<u32> = (0..3).map(|_| m.konst(t8, "0")).collect();
    let zero = m.expr(Expr::Pattern {
        items,
        ty: at,
        span: span(),
    });
    let whole = m.refv(v);
    let s0 = m.stmt_assign(whole, zero, false);
    let k1 = kidx(&mut m, 1);
    let byte = elem(&mut m, v, k1, (0, 2), 8, t8);
    let (rj, rd) = (m.refv(j), m.refv(d));
    let target = m.expr(Expr::Index {
        base: byte,
        index: rj,
        left: 7,
        right: 0,
        elem: 1,
        ty: t1,
        span: span(),
    });
    let s1 = m.stmt_assign(target, rd, false);
    let body = m.stmt_block(&[s0, s1]);
    m.proc_comb(body);
    for (k, o) in outs.iter().enumerate() {
        let kk = kidx(&mut m, i32::try_from(k).unwrap());
        let r = elem(&mut m, v, kk, (0, 2), 8, t8);
        let l = m.refv(*o);
        m.assign(l, r);
    }
    m.done();
    let l = lowered(&b.finish(&[0]));
    for jv in 0..16u128 {
        for dv in 0..2u128 {
            let out = run_dc(&l, &[inp("j", jv), inp("d", dv)], Dc::Zero);
            let mid = if jv < 8 { dv << jv } else { 0 };
            assert_eq!(
                (out["o0"], out["o1"], out["o2"]),
                (0, mid, 0),
                "j={jv} d={dv}"
            );
        }
    }
}

/// `assign y = ROM[i]` where `ROM` is a constant table (the `pattern` of an unpacked
/// parameter, IEEE 1800-2023 6.20.2) of `vals`, first item at the left bound.
fn rom_read(vals: &[u8], bounds: (i32, i32), four: bool, idx: Option<(u32, bool)>) -> Exchange {
    let mut b = ExBuilder::new();
    let te = b.bits(8, false, four);
    let at = b.array(te, bounds.0, bounds.1);
    let (iw, isigned) = idx.unwrap_or((32, true));
    let ti = b.bits(iw, isigned, false);
    let mut m = b.module("t");
    let i = m.input("i", ti);
    let y = m.output("y", te);
    let items: Vec<u32> = vals
        .iter()
        .map(|v| m.konst(te, &format!("{v:x}")))
        .collect();
    let rom = m.expr(Expr::Pattern {
        items,
        ty: at,
        span: span(),
    });
    let index = if idx.is_some() {
        m.refv(i)
    } else {
        kidx(&mut m, bounds.0)
    };
    let e = m.expr(Expr::Index {
        base: rom,
        index,
        left: bounds.0,
        right: bounds.1,
        elem: 8,
        ty: te,
        span: span(),
    });
    let l = m.refv(y);
    m.assign(l, e);
    m.done();
    b.finish(&[0])
}

#[test]
fn constant_table_read_with_a_computed_index_is_decoded() {
    let vals = [0x11u8, 0xa2, 0x33, 0xc4, 0x55];
    for four in [false, true] {
        for bounds in [(0, 4), (4, 0), (2, 6)] {
            let l = lowered(&rom_read(&vals, bounds, four, Some((3, false))));
            let b = built(&l);
            assert!(b.count(OpKind::Or) >= 1, "the decoded form over 5 elements");
            let ks = indices(bounds.0, bounds.1);
            for raw in 0..8i32 {
                for dc in [Dc::Zero, Dc::Ones] {
                    let y = run_dc(&l, &[inp("i", u128::try_from(raw).unwrap())], dc)["y"];
                    if let Some(p) = ks.iter().position(|k| *k == raw) {
                        assert_eq!(y, u128::from(vals[p]), "{bounds:?} index {raw}");
                    } else {
                        // IEEE 1800-2023 7.4.5: an out of range read is the default of the
                        // type, 0 for two-state and dontcare for four-state.
                        let want = if four && dc == Dc::Ones { 0xff } else { 0 };
                        assert_eq!(y, want, "{bounds:?} four={four} invalid index {raw}");
                    }
                }
            }
        }
    }
}

#[test]
fn constant_table_read_with_a_constant_index_is_the_element() {
    let vals = [0x11u8, 0xa2, 0x33];
    let l = lowered(&rom_read(&vals, (0, 2), false, None));
    let b = built(&l);
    assert_eq!(b.count(OpKind::Mux), 0, "no mux for a constant index");
    assert_eq!(run_dc(&l, &[], Dc::Zero)["y"], 0x11);
    assert!(of(&l.diags, &RTL0250).is_empty(), "{:#?}", l.diags);
}

#[test]
fn constant_table_size_warning_rtl0250() {
    let opts = LowerOptions {
        array_warn_bits: 32,
        unroll_limit: 65536,
        array_marks: false,
        array_min_rows: 16,
    };
    // 5 x 8 = 40 bits with a computed index.
    let ex = rom_read(&[1, 2, 3, 4, 5], (0, 4), false, Some((3, false)));
    let l = lowered_with(&ex, &opts);
    let w = of(&l.diags, &RTL0250);
    assert_eq!(w.len(), 1, "{:#?}", l.diags);
    assert_eq!(w[0].severity(), Severity::Warning);
    assert_eq!(
        w[0].message,
        "a constant table of 40 bits is read with a computed index, above `frontend.array_warn_bits` (32)"
    );
    assert_eq!(w[0].payload, serde_json::json!({ "bits": 40, "limit": 32 }));
    // At the limit, and with a constant index, there is no warning.
    let at = LowerOptions {
        array_warn_bits: 40,
        unroll_limit: 65536,
        array_marks: false,
        array_min_rows: 16,
    };
    let l = lowered_with(&ex, &at);
    assert!(of(&l.diags, &RTL0250).is_empty(), "{:#?}", l.diags);
    let ex = rom_read(&[1, 2, 3, 4, 5], (0, 4), false, None);
    let l = lowered_with(&ex, &opts);
    assert!(of(&l.diags, &RTL0250).is_empty(), "{:#?}", l.diags);
}

#[test]
fn recorded_constant_tables_read_their_elements_and_defaults() {
    // The worker's `rom_param_shapes`: an array of structs, a 2-D table, an x element, a
    // descending range and a signed element, each read with a computed index. An index outside
    // the range reads the default of the element type (IEEE 1800-2023 7.4.5): dontcare, so 0
    // or all ones by the evaluation mode, for these four-state elements.
    let path =
        std::path::Path::new(crate::manifest_dir()).join("tests/exchange/rom_param_shapes.json");
    let ex = crate::exchange::read(&std::fs::read(path).unwrap()).unwrap();
    let l = lowered(&ex);
    let run = |ins: &[(&str, u128)], dc: Dc| {
        let given: Vec<(String, u128)> = ins.iter().map(|(n, v)| inp(n, *v)).collect();
        run_dc(&l, &given, dc)
    };
    for dc in [Dc::Zero, Dc::Ones] {
        let ones = dc == Dc::Ones;
        let dflt = |w: u32| if ones { (1u128 << w) - 1 } else { 0 };
        for (si, a, b) in [
            (0u128, 0x10u128, 1u128),
            (1, 0x20, 2),
            (2, 0x30, 3),
            (3, dflt(8), dflt(4)),
        ] {
            let o = run(&[("si", si)], dc);
            assert_eq!((o["sa"], o["sb"]), (a, b), "ST[{si}] {dc:?}");
        }
        for (i, j) in [
            (0u128, 0u128),
            (0, 1),
            (0, 2),
            (1, 0),
            (1, 1),
            (1, 2),
            (0, 3),
            (1, 3),
        ] {
            let want = if j == 3 { dflt(4) } else { 1 + 3 * i + j };
            assert_eq!(
                run(&[("i", i), ("j", j)], dc)["t2"],
                want,
                "T2[{i}][{j}] {dc:?}"
            );
        }
        // 4'b1x01: the x bit is the evaluation mode.
        for (xi, want) in [
            (0u128, 1u128),
            (1, if ones { 0xd } else { 0x9 }),
            (2, 3),
            (3, dflt(4)),
        ] {
            assert_eq!(run(&[("xi", xi)], dc)["xv"], want, "X[{xi}] {dc:?}");
        }
        // D[3:0] = '{40, 30, 20, 10}: the first item is the left bound 3.
        for di in 0..8u128 {
            let want = if di < 4 { (di + 1) * 0x10 } else { dflt(8) };
            assert_eq!(run(&[("di", di)], dc)["dv"], want, "D[{di}] {dc:?}");
        }
        // Signed elements -1, 2, -3, 4 extend to 12 bits.
        for (gi, want) in [(0u128, 0xfffu128), (1, 2), (2, 0xffd), (3, 4)] {
            assert_eq!(run(&[("gi", gi)], dc)["gv"], want, "SG[{gi}] {dc:?}");
        }
    }
}

#[test]
fn constant_struct_table_with_an_array_member_warns() {
    // S.a[i] with S = '{'{1, 2, 3}, 9}: 3 x 8 + 8 = 32 bits.
    let opts = LowerOptions {
        array_warn_bits: 16,
        unroll_limit: 65536,
        array_marks: false,
        array_min_rows: 16,
    };
    let mut b = ExBuilder::new();
    let t8 = b.bits(8, false, false);
    let ti = b.bits(2, false, false);
    let at = b.array(t8, 0, 2);
    let st = b.struct_type(&[("a", at), ("b", t8)]);
    let mut m = b.module("t");
    let i = m.input("i", ti);
    let y = m.output("y", t8);
    let items: Vec<u32> = [1u8, 2, 3]
        .iter()
        .map(|v| m.konst(t8, &format!("{v:x}")))
        .collect();
    let inner = m.expr(Expr::Pattern {
        items,
        ty: at,
        span: span(),
    });
    let nine = m.konst(t8, "9");
    let s = m.expr(Expr::Pattern {
        items: vec![inner, nine],
        ty: st,
        span: span(),
    });
    let f = m.expr(Expr::Field {
        base: s,
        index: 0,
        ty: at,
        span: span(),
    });
    let ri = m.refv(i);
    let e = m.expr(Expr::Index {
        base: f,
        index: ri,
        left: 0,
        right: 2,
        elem: 8,
        ty: t8,
        span: span(),
    });
    let l = m.refv(y);
    m.assign(l, e);
    m.done();
    let l = lowered_with(&b.finish(&[0]), &opts);
    let w = of(&l.diags, &RTL0250);
    assert_eq!(w.len(), 1, "{:#?}", l.diags);
    assert_eq!(w[0].payload, serde_json::json!({ "bits": 32, "limit": 16 }));
    for (iv, want) in [(0u128, 1u128), (1, 2), (2, 3), (3, 0)] {
        assert_eq!(run_dc(&l, &[inp("i", iv)], Dc::Zero)["y"], want, "i={iv}");
    }
}

/// `always_ff @(posedge clk) <lhs> <= d;` over `logic [3:0] mem [0:1]` and `logic [7:0] x`,
/// with `i` (1 bit), `j` (3 bits) and `d` (as wide as the left side) inputs; `lhs` builds the
/// left side from `mem`, `x`, `i` and `j`.
fn ff_target(
    width: u32,
    lhs: impl FnOnce(&mut ModBuilder<'_>, (u32, u32), (u32, u32)) -> u32,
) -> Exchange {
    let mut b = ExBuilder::new();
    let (t1, t3, t4, t8) = (
        b.bits(1, false, false),
        b.bits(3, false, false),
        b.bits(4, false, false),
        b.bits(8, false, false),
    );
    let td = b.bits(width, false, false);
    let at = b.array(t4, 0, 1);
    let mut m = b.module("t");
    let clk = m.input("clk", t1);
    let (i, j) = (m.input("i", t1), m.input("j", t3));
    let d = m.input("d", td);
    let mem = m.var("mem", VarKind::Variable, at);
    let x = m.var("x", VarKind::Variable, t8);
    let target = lhs(&mut m, (mem, x), (i, j));
    let rd = m.refv(d);
    let body = m.stmt_assign(target, rd, true);
    let rclk = m.refv(clk);
    m.proc_ff(Edge::Pos, rclk, body);
    m.done();
    b.finish(&[0])
}

/// The index `k` as a constant select of a 2-bit value `base` (an indexed part select).
fn bit_of(m: &mut ModBuilder<'_>, base: u32, k: i32, t1: u32) -> u32 {
    let k = kidx(m, k);
    m.expr(Expr::Index {
        base,
        index: k,
        left: 1,
        right: 0,
        elem: 1,
        ty: t1,
        span: span(),
    })
}

#[test]
fn select_above_a_computed_part_in_an_element_clips_at_the_part_and_the_element() {
    // mem[i][j +: 2][c] <= d;  over `logic [3:0] mem [0:1]`, for c = 0, 1 and 2. The part is the
    // elements j and j + 1 of the element picked by i, `c` picks one of them (element j + c),
    // and a bit past the element is not written (IEEE 1800-2023 11.5.1); c = 2 is outside the
    // part, so nothing is written and nothing is driven.
    for c in 0..3 {
        let ex = ff_target(1, |m, (mem, _), (i, j)| {
            let (t1, t2, t4) = (
                m.bits(1, false, false),
                m.bits(2, false, false),
                m.bits(4, false, false),
            );
            let ri = m.refv(i);
            let element = elem(m, mem, ri, (0, 1), 4, t4);
            let rj = m.refv(j);
            let p = m.expr(Expr::Part {
                base: element,
                start: rj,
                width: 2,
                dir: PartDir::Up,
                left: 3,
                right: 0,
                elem: 1,
                ty: t2,
                span: span(),
            });
            bit_of(m, p, c, t1)
        });
        let l = lowered(&ex);
        let r = regs(&l);
        if c == 2 {
            // The index is outside the part: the write does nothing, so nothing is driven.
            assert!(r.is_empty(), "{r:?}");
            continue;
        }
        // Each bit of an element has its own select: bit `b` of element `e` is register
        // `4 * e + b`.
        assert_eq!(r.len(), 8, "c={c}");
        let old = [0b0101u128, 0b1010];
        let mut state = Storage::new();
        for (k, id) in r.iter().enumerate() {
            state.insert(*id, (old[k / 4] >> (k % 4)) & 1);
        }
        for iv in 0..2u128 {
            for jv in 0..8u128 {
                for dv in 0..2u128 {
                    let ins = [inp("i", iv), inp("j", jv), inp("d", dv)];
                    let (_, next) = run_state(&l, &ins, &state);
                    for e in 0..2usize {
                        let mut want = old[e];
                        let idx = jv + u128::from(c.unsigned_abs());
                        if e as u128 == iv && idx < 4 {
                            want = (want & !(1 << idx)) | (dv << idx);
                        }
                        let got: u128 = (0..4).map(|b| next[&r[4 * e + b]] << b).sum();
                        assert_eq!(got, want, "c={c} i={iv} j={jv} d={dv} element {e}");
                    }
                }
            }
        }
    }
}

#[test]
fn select_above_a_computed_part_of_a_vector_writes_the_bit_it_names() {
    // x[j +: 4][1] <= d;  over `logic [7:0] x`: the bit j + 1, when it is inside x.
    let ex = ff_target(1, |m, (_, x), (_, j)| {
        let (t1, t4) = (m.bits(1, false, false), m.bits(4, false, false));
        let (rx, rj) = (m.refv(x), m.refv(j));
        let p = m.expr(Expr::Part {
            base: rx,
            start: rj,
            width: 4,
            dir: PartDir::Up,
            left: 7,
            right: 0,
            elem: 1,
            ty: t4,
            span: span(),
        });
        let k1 = kidx(m, 1);
        m.expr(Expr::Index {
            base: p,
            index: k1,
            left: 3,
            right: 0,
            elem: 1,
            ty: t1,
            span: span(),
        })
    });
    let l = lowered(&ex);
    let r = regs(&l);
    assert_eq!(r.len(), 8);
    let old = 0b1001_0110u128;
    let mut state = Storage::new();
    for (k, id) in r.iter().enumerate() {
        state.insert(*id, (old >> k) & 1);
    }
    for jv in 0..8u128 {
        for dv in 0..2u128 {
            let (_, next) = run_state(&l, &[inp("j", jv), inp("d", dv)], &state);
            let mut want = old;
            if jv + 1 < 8 {
                want = (want & !(1 << (jv + 1))) | (dv << (jv + 1));
            }
            let got: u128 = (0..8).map(|b| next[&r[b]] << b).sum();
            assert_eq!(got, want, "j={jv} d={dv}");
        }
    }
}

#[test]
fn constant_select_sticking_out_of_an_element_is_rtl0257() {
    // mem[i][5:2] <= d;  over elements of `logic [3:0]`.
    let ex = ff_target(4, |m, (mem, _), (i, _)| {
        let t4 = m.bits(4, false, false);
        let ri = m.refv(i);
        let element = elem(m, mem, ri, (0, 1), 4, t4);
        m.expr(Expr::Range {
            base: element,
            msb: 5,
            lsb: 2,
            left: 3,
            right: 0,
            elem: 1,
            ty: t4,
            span: span(),
        })
    });
    let d = errors(&ex);
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), crate::codes::RTL0257);
    assert_eq!(
        d[0].message,
        "a select of an element with a computed index must be inside the element"
    );
}

/// The types of the table of `table_member_read`.
struct InitTypes {
    t4: u32,
    t4f: u32,
    inner: u32,
    st: u32,
    at: u32,
}

/// An array of two structs with the members `a` (two-state, initial value 5), `b` (four-state,
/// initial value `4'b010x`), `c` (two-state), `d` (four-state) and `n`, a struct whose member
/// `p` has the initial value 9 and whose member `q` has none (IEEE 1800-2023 7.2.2).
fn init_types(b: &mut ExBuilder) -> InitTypes {
    let (t4, t4f) = (b.bits(4, false, false), b.bits(4, false, true));
    let inner = b.struct_type_init(&[("p", t4, Some(("9", "0", "0"))), ("q", t4, None)]);
    let st = b.struct_type_init(&[
        ("a", t4, Some(("5", "0", "0"))),
        ("b", t4f, Some(("4", "1", "0"))),
        ("c", t4, None),
        ("d", t4f, None),
        ("n", inner, None),
    ]);
    let at = b.array(st, 0, 1);
    InitTypes {
        t4,
        t4f,
        inner,
        st,
        at,
    }
}

/// `assign <out> = TABLE[i].<path>` where element `k` of TABLE holds `k + 1`, `k + 2`, `k + 3`,
/// `k + 4`, and `k + 6`, `k + 7` in `n`; `path` is the member, or the member of `n`.
fn table_member_read(m: &mut ModBuilder<'_>, t: &InitTypes, i: u32, out: u32, path: &[u32]) {
    let mut elems = Vec::new();
    for k in 0..2u32 {
        let mut c = |ty: u32, n: u32| m.konst(ty, &format!("{:x}", k + n));
        let (a, b, cc, d) = (c(t.t4, 1), c(t.t4f, 2), c(t.t4, 3), c(t.t4f, 4));
        let (p, q) = (c(t.t4, 6), c(t.t4, 7));
        let n = m.expr(Expr::Pattern {
            items: vec![p, q],
            ty: t.inner,
            span: span(),
        });
        elems.push(m.expr(Expr::Pattern {
            items: vec![a, b, cc, d, n],
            ty: t.st,
            span: span(),
        }));
    }
    let tab = m.expr(Expr::Pattern {
        items: elems,
        ty: t.at,
        span: span(),
    });
    let ri = m.refv(i);
    let mut e = m.expr(Expr::Index {
        base: tab,
        index: ri,
        left: 0,
        right: 1,
        elem: 24,
        ty: t.st,
        span: span(),
    });
    for (depth, f) in path.iter().enumerate() {
        let ty = match (depth, path.len()) {
            (0, 2) => t.inner,
            (0, _) if *f == 1 || *f == 3 => t.t4f,
            _ => t.t4,
        };
        e = m.expr(Expr::Field {
            base: e,
            index: *f,
            ty,
            span: span(),
        });
    }
    let l = m.refv(out);
    m.assign(l, e);
}

#[test]
fn invalid_index_reads_the_initial_values_of_struct_members() {
    // IEEE 1800-2023 Table 7-1, page 157: a struct read with an invalid index has the value of
    // the initial assignment (7.2.2, page 148) for a member that has one, and the value of
    // Table 7-1 for its type for the others: 0 for a two-state member and x for a four-state
    // one (here dontcare, so 0 or all ones by the evaluation mode). A member that is a struct
    // applies the rule to its own members.
    let mut b = ExBuilder::new();
    let t = init_types(&mut b);
    let t2 = b.bits(2, false, false);
    let mut m = b.module("t");
    let i = m.input("i", t2);
    let names = ["ya", "yb", "yc", "yd", "yp", "yq"];
    let tys = [t.t4, t.t4f, t.t4, t.t4f, t.t4, t.t4];
    let paths: [&[u32]; 6] = [&[0], &[1], &[2], &[3], &[4, 0], &[4, 1]];
    for ((n, ty), path) in names.iter().zip(tys).zip(paths) {
        let o = m.output(n, ty);
        table_member_read(&mut m, &t, i, o, path);
    }
    m.done();
    let l = lowered(&b.finish(&[0]));
    for dc in [Dc::Zero, Dc::Ones] {
        let ones = dc == Dc::Ones;
        // Valid indices read the elements.
        for k in 0..2u128 {
            let o = run_dc(&l, &[inp("i", k)], dc);
            let got: Vec<u128> = names.iter().map(|n| o[*n]).collect();
            let want: Vec<u128> = [1, 2, 3, 4, 6, 7].iter().map(|n| n + k).collect();
            assert_eq!(got, want, "valid index {k} {dc:?}");
        }
        // Invalid indices: a = 5, b = 4'b010x, c = 0, d = x, n.p = 9, n.q = 0.
        for k in 2..4u128 {
            let o = run_dc(&l, &[inp("i", k)], dc);
            let got: Vec<u128> = names.iter().map(|n| o[*n]).collect();
            let want = [
                5,
                if ones { 5 } else { 4 },
                0,
                if ones { 15 } else { 0 },
                9,
                0,
            ];
            assert_eq!(got, want, "invalid index {k} {dc:?}");
        }
    }
}

#[test]
fn a_member_initial_value_with_z_bits_is_rtl0201() {
    // A z bit has no value in the Word IR, so an invalid read that would produce one is an
    // error, as a constant with z bits is anywhere else.
    let mut b = ExBuilder::new();
    let t4f = b.bits(4, false, true);
    let st = b.struct_type_init(&[("a", t4f, Some(("0", "0", "2")))]);
    let at = b.array(st, 0, 1);
    let t2 = b.bits(2, false, false);
    let mut m = b.module("t");
    let i = m.input("i", t2);
    let y = m.output("y", t4f);
    let mut elems = Vec::new();
    for v in ["1", "2"] {
        let a = m.konst(t4f, v);
        elems.push(m.expr(Expr::Pattern {
            items: vec![a],
            ty: st,
            span: span(),
        }));
    }
    let tab = m.expr(Expr::Pattern {
        items: elems,
        ty: at,
        span: span(),
    });
    let ri = m.refv(i);
    let el = m.expr(Expr::Index {
        base: tab,
        index: ri,
        left: 0,
        right: 1,
        elem: 4,
        ty: st,
        span: span(),
    });
    let f = m.expr(Expr::Field {
        base: el,
        index: 0,
        ty: t4f,
        span: span(),
    });
    let l = m.refv(y);
    m.assign(l, f);
    m.done();
    let d = errors(&b.finish(&[0]));
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code().as_str(), "RTL0201");
}

#[test]
fn the_decoded_read_is_taken_where_it_has_fewer_ands() {
    // The tree is 3 (n - 1) ANDs a bit, the decoded form 2 n - 1 a bit plus the decode, which
    // is built once: 4 for 4 entries, 12 for 8, 48 for 32, 3 for 3. So w (n - 2) > decode.
    use crate::lower::select_build::{decode_nodes as dn, decoded_is_smaller as d};
    assert_eq!((dn(2, 4), dn(3, 8), dn(5, 32), dn(2, 3)), (4, 12, 48, 3));
    assert!(!d(4, 2) && d(4, 3));
    assert!(!d(8, 2) && d(8, 3));
    assert!(!d(32, 1) && d(32, 2));
    assert!(!d(3, 3) && d(3, 4));
    // Two entries: a mux is cheaper at any width.
    assert!(!d(2, 1000));
}

/// Reads of `n` elements of 8 bits by an index of one bit more than the position needs, so that
/// invalid indices exist, for every value of the index, both state kinds.
#[test]
fn a_decoded_read_is_right_for_every_index_at_any_count() {
    for n in [3i32, 4, 5, 8, 24, 31, 32] {
        let l = 32 - u32::try_from(n - 1).unwrap().leading_zeros();
        let iw = l + 1;
        for four in [false, true] {
            let ex = dynamic_read(four, (0, n - 1), (iw, false));
            let l = lowered(&ex);
            let b = built(&l);
            assert!(b.count(OpKind::Or) >= 1, "n = {n}: decoded at 8 bits");
            let ins: Vec<(String, u128)> = (0..n).map(|k| (format!("a[{k}]"), data(k))).collect();
            for raw in 0..(1u128 << iw) {
                let mut with_i = ins.clone();
                with_i.push(inp("i", raw));
                for dc in [Dc::Zero, Dc::Ones] {
                    let y = run_dc(&l, &with_i, dc)["y"];
                    if raw < u128::try_from(n).unwrap() {
                        assert_eq!(y, data(i32::try_from(raw).unwrap()), "n = {n} index {raw}");
                    } else {
                        let want = if four && dc == Dc::Ones { 0xff } else { 0 };
                        assert_eq!(y, want, "n = {n} invalid index {raw} four={four} {dc:?}");
                    }
                }
            }
        }
    }
}

/// With `array_marks` the decoded read is one `onehot_mux` over the hits of its rows, marked as
/// the read of an array, with the same value for every index, in both state kinds and with
/// both choices for the free bits.
#[test]
fn a_marked_decoded_read_is_one_onehot_op_and_is_right_for_every_index() {
    let opts = LowerOptions {
        array_marks: true,
        ..LowerOptions::defaults()
    };
    for n in [16i32, 24] {
        let l = 32 - u32::try_from(n - 1).unwrap().leading_zeros();
        let iw = l + 1;
        for four in [false, true] {
            let ex = dynamic_read(four, (0, n - 1), (iw, false));
            let low = lower(&ex, &opts, None).unwrap_or_else(|d| panic!("{d:#?}"));
            let b = built(&low);
            assert_eq!(b.count(OpKind::OnehotMux), 1, "n = {n}");
            assert_eq!(b.count(OpKind::Or), 0, "n = {n}");
            let op = low
                .ir
                .ops_of(low.tops[0])
                .into_iter()
                .find(|o| low.ir.op_kind(*o) == OpKind::OnehotMux)
                .unwrap();
            assert!(low.ir.is_array_read(op));
            // The decoded hits of every value of the position are proved one-hot (n = 16, a
            // position of 4 bits); with positions left over the verifier assumes the select
            // one-hot and says so, once.
            let r = sc_word::verify(
                &low.ir,
                &Design::new().dp_regions,
                &VerifyOptions::structural(0),
            );
            let notes: Vec<_> = r
                .diags
                .iter()
                .filter(|d| d.code().as_str() == "WRD0110")
                .collect();
            assert_eq!(notes.len(), usize::from(n != 16), "{:?}", r.diags);
            for note in &notes {
                assert!(
                    note.message.starts_with("the select of wop#")
                        && note.message.ends_with(" is assumed one-hot"),
                    "{}",
                    note.message
                );
            }
            let ins: Vec<(String, u128)> = (0..n).map(|k| (format!("a[{k}]"), data(k))).collect();
            for raw in 0..(1u128 << iw) {
                let mut with_i = ins.clone();
                with_i.push(inp("i", raw));
                for dc in [Dc::Zero, Dc::Ones] {
                    let y = run_dc(&low, &with_i, dc)["y"];
                    let want = if raw < u128::try_from(n).unwrap() {
                        data(i32::try_from(raw).unwrap())
                    } else if four && dc == Dc::Ones {
                        0xff
                    } else {
                        0
                    };
                    assert_eq!(y, want, "n = {n} four={four} {dc:?} index {raw}");
                }
            }
        }
    }
}

/// A read below `array_min_rows` keeps its old form exactly: the same Word IR as with the marks
/// off, and no `onehot_mux`. At the threshold it is marked.
#[test]
fn a_read_below_the_row_threshold_is_not_marked_and_keeps_its_form() {
    let on = |min: u64| LowerOptions {
        array_marks: true,
        array_min_rows: min,
        ..LowerOptions::defaults()
    };
    let off = LowerOptions {
        array_marks: false,
        ..LowerOptions::defaults()
    };
    let text = |l: &Lowered| sc_word::print(&l.ir, &Design::new());
    for n in [15i32, 16, 24] {
        let l = 32 - u32::try_from(n - 1).unwrap().leading_zeros();
        let ex = dynamic_read(false, (0, n - 1), (l + 1, false));
        let plain = lower(&ex, &off, None).unwrap_or_else(|d| panic!("{d:#?}"));
        for (min, marked) in [(16u64, n >= 16), (24, n >= 24), (2, true)] {
            let low = lower(&ex, &on(min), None).unwrap_or_else(|d| panic!("{d:#?}"));
            let ones = built(&low).count(OpKind::OnehotMux);
            assert_eq!(ones, usize::from(marked), "n = {n} min = {min}");
            if !marked {
                assert_eq!(text(&low), text(&plain), "n = {n} min = {min}");
            }
        }
    }
}

/// A read of a constant table is not the read of an array: no mark, the OR of ANDs.
#[test]
fn a_constant_table_is_not_marked_as_an_array_read() {
    let opts = LowerOptions {
        array_marks: true,
        ..LowerOptions::defaults()
    };
    let vals: Vec<u8> = (0..20).map(|k| 0x10 + k).collect();
    let ex = rom_read(&vals, (0, 19), false, Some((5, false)));
    let low = lower(&ex, &opts, None).unwrap_or_else(|d| panic!("{d:#?}"));
    let b = built(&low);
    assert_eq!(
        b.count(OpKind::OnehotMux),
        0,
        "{}",
        sc_word::print(&low.ir, &Design::new())
    );
    assert!(b.count(OpKind::Or) >= 1);
}

#[test]
fn a_decoded_read_of_a_struct_element_and_of_a_row_is_right() {
    // `struct { logic [3:0] a; logic [7:0] b; } s [0:5]`, read whole by a computed index, and
    // `logic [7:0] m [0:5][0:3]` read as `m[i][j]`, for every index.
    let mut b = ExBuilder::new();
    let (t4, t8, t3) = (
        b.bits(4, false, true),
        b.bits(8, false, true),
        b.bits(3, false, false),
    );
    let t2 = b.bits(2, false, false);
    let st = b.struct_type(&[("a", t4), ("b", t8)]);
    let sa = b.array(st, 0, 5);
    let row = b.array(t8, 0, 3);
    let mm = b.array(row, 0, 5);
    let mut m = b.module("t");
    let s = m.input("s", sa);
    let mat = m.input("m", mm);
    let i = m.input("i", t3);
    let j = m.input("j", t2);
    let y = m.output("y", st);
    let z = m.output("z", t8);
    let ri = m.refv(i);
    let e = elem(&mut m, s, ri, (0, 5), 12, st);
    let l = m.refv(y);
    m.assign(l, e);
    let ri = m.refv(i);
    let r = elem(&mut m, mat, ri, (0, 5), 32, row);
    let rj = m.refv(j);
    let e = m.expr(Expr::Index {
        base: r,
        index: rj,
        left: 0,
        right: 3,
        elem: 8,
        ty: t8,
        span: span(),
    });
    let l = m.refv(z);
    m.assign(l, e);
    m.done();
    let l = lowered(&b.finish(&[0]));
    assert_eq!(l.diags, Vec::new());
    let mut ins: Vec<(String, u128)> = Vec::new();
    for k in 0..6 {
        ins.push((format!("s[{k}].a"), u128::try_from(k).unwrap() + 1));
        ins.push((format!("s[{k}].b"), data(k)));
        for q in 0..4 {
            ins.push((format!("m[{k}][{q}]"), data(k * 4 + q)));
        }
    }
    for iv in 0..8u128 {
        for jv in 0..4u128 {
            let mut with = ins.clone();
            with.push(inp("i", iv));
            with.push(inp("j", jv));
            let out = run_dc(&l, &with, Dc::Zero);
            if iv < 6 {
                let k = i32::try_from(iv).unwrap();
                assert_eq!((out["y.a"], out["y.b"]), (iv + 1, data(k)), "struct {iv}");
                assert_eq!(
                    out["z"],
                    data(k * 4 + i32::try_from(jv).unwrap()),
                    "row {iv} {jv}"
                );
            } else {
                assert_eq!(
                    (out["y.a"], out["y.b"], out["z"]),
                    (0, 0, 0),
                    "invalid {iv}"
                );
            }
        }
    }
}

#[test]
fn a_narrow_element_keeps_the_mux_tree() {
    // One-bit elements over four: 1 * 2 > 4 is false, so the tree stays.
    let mut b = ExBuilder::new();
    let te = b.bits(1, false, false);
    let at = b.array(te, 0, 3);
    let ti = b.bits(2, false, false);
    let mut m = b.module("t");
    let a = m.input("a", at);
    let i = m.input("i", ti);
    let y = m.output("y", te);
    let ri = m.refv(i);
    let e = elem(&mut m, a, ri, (0, 3), 1, te);
    let l = m.refv(y);
    m.assign(l, e);
    m.done();
    let l = lowered(&b.finish(&[0]));
    let bl = built(&l);
    assert!(bl.count(OpKind::Mux) >= 3);
    assert_eq!(bl.count(OpKind::Or), 0);
}
