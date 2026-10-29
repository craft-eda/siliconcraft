//! Streaming concatenation (IEEE 1800-2023 11.4.14) on the recorded exchanges of the worker.
//!
//! Each fixture is lowered and the Word IR is evaluated, then compared with a model written
//! from the words of the standard, not from the lowering: `streamed` cuts the stream into
//! blocks from the right and writes them in reverse order (11.4.14.2, page 292), and
//! `unstreamed` is the reverse operation (11.4.14.3, page 292), found from `streamed` alone
//! by following where each bit goes. `stream_oracle` is compared with the constant evaluation
//! of the pinned slang, which is a second, independent implementation.

#![allow(
    clippy::cast_possible_truncation,
    clippy::many_single_char_names,
    clippy::too_many_lines,
    reason = "test arithmetic on small widths"
)]

use std::collections::BTreeMap;

use super::eval::{Built, Dc, eval};
use super::{LowerOptions, lower};
use crate::exchange::model::Exchange;

fn recorded(name: &str) -> Exchange {
    let path = format!("{}/tests/exchange/{name}.json", env!("CARGO_MANIFEST_DIR"));
    let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    crate::exchange::read(&bytes).unwrap_or_else(|d| panic!("{name}: {d:?}"))
}

fn built(name: &str) -> Built {
    let ex = recorded(name);
    let l = lower(&ex, &LowerOptions::defaults(), None).unwrap_or_else(|d| panic!("{d:#?}"));
    Built {
        ir: l.ir,
        m: l.tops[0],
        reads: Vec::new(),
        diags: Vec::new(),
    }
}

fn run(b: &Built, ins: &[(&str, u128)]) -> BTreeMap<String, u128> {
    eval(b, ins, Dc::Zero)
}

fn mask(n: u32) -> u128 {
    if n >= 128 { u128::MAX } else { (1 << n) - 1 }
}

/// The stream `v` of `n` bits after `{<< block {...}}`: the bit string, left-most bit first, is
/// sliced into blocks of `block` bits starting with the right-most bit (the last, left-most
/// block keeps what remains), and the blocks are streamed right to left.
fn streamed(v: u128, n: u32, block: u32) -> u128 {
    let bits: Vec<bool> = (0..n).rev().map(|i| v >> i & 1 == 1).collect();
    let mut out = Vec::new();
    let mut end = bits.len();
    while end > 0 {
        let start = end.saturating_sub(block as usize);
        out.extend_from_slice(&bits[start..end]);
        end = start;
    }
    out.iter().fold(0, |acc, b| acc << 1 | u128::from(*b))
}

/// The bits `g` such that `streamed(g, n, block) == s`: unpacking is the reverse operation.
fn unstreamed(s: u128, n: u32, block: u32) -> u128 {
    (0..n).fold(0, |g, i| {
        // Bit `i` of the generic stream goes to bit `p` of the streamed one.
        let moved = streamed(1 << i, n, block);
        assert_eq!(moved.count_ones(), 1);
        let p = moved.trailing_zeros();
        g | (s >> p & 1) << i
    })
}

/// Some inputs: the corners and a few pseudo-random values.
fn values(n: u32) -> Vec<u128> {
    let mut v = vec![0, 1, mask(n), 1 << (n - 1), 0x5555_5555_5555_5555 & mask(n)];
    let mut x = 0x9e37_79b9_7f4a_7c15_u128 ^ u128::from(n);
    for _ in 0..40 {
        x = x
            .wrapping_mul(0x2545_f491_4f6c_dd1d_0000_0000_0000_0001)
            .wrapping_add(0x1405_7b7e_f767_814f);
        v.push((x >> 17) & mask(n));
    }
    v
}

#[test]
fn the_model_follows_the_examples_of_the_standard() {
    // Page 292: `{ << 4 { 6'b11_0101 }}` is 'b0101_11 and `{ >> 4 { 6'b11_0101 }}` is 'b1101_01.
    assert_eq!(streamed(0b11_0101, 6, 4), 0b01_0111);
    // `{ << { 8'b0011_0101 }}` is 'b1010_1100 (bit reverse).
    assert_eq!(streamed(0b0011_0101, 8, 1), 0b1010_1100);
    // `{ << 2 { { << { 4'b1101 }} }}` is 'b1110.
    assert_eq!(streamed(streamed(0b1101, 4, 1), 4, 2), 0b1110);
    // Unpacking undoes packing, whether or not the size divides the width.
    for n in 1..=12 {
        for block in 1..=n + 1 {
            for g in 0..1u128 << n {
                assert_eq!(unstreamed(streamed(g, n, block), n, block), g);
            }
        }
    }
}

#[test]
fn pack_right_and_left_with_each_slice_size() {
    let b = built("stream_pack");
    let (v6, v10) = (values(6), values(10));
    for (i, a) in values(16).into_iter().enumerate() {
        let (s6, s10) = (v6[i % v6.len()], v10[(i * 7) % v10.len()]);
        let o = run(&b, &[("a", a), ("s6", s6), ("s10", s10)]);
        assert_eq!(o["right"], a);
        assert_eq!(o["left1"], streamed(a, 16, 1), "a={a:#x}");
        assert_eq!(o["left4"], streamed(a, 16, 4), "a={a:#x}");
        assert_eq!(o["left8"], streamed(a, 16, 8), "a={a:#x}");
        assert_eq!(o["odd4"], streamed(s6, 6, 4), "s6={s6:#x}");
        assert_eq!(o["odd3"], streamed(s10, 10, 3), "s10={s10:#x}");
        assert_eq!(o["whole"], a);
    }
    // Every 6-bit and every 10-bit value, for the sizes that do not divide the width.
    for x in 0..1024u128 {
        let o = run(&b, &[("a", 0), ("s6", x & 0x3f), ("s10", x)]);
        assert_eq!(o["odd4"], streamed(x & 0x3f, 6, 4), "{x:#b}");
        assert_eq!(o["odd3"], streamed(x, 10, 3), "{x:#b}");
    }
    // One value by hand: a = 0xA5C3 = 1010_0101_1100_0011.
    let o = run(&b, &[("a", 0xa5c3), ("s6", 0b11_0101), ("s10", 0)]);
    assert_eq!(o["left1"], 0b1100_0011_1010_0101, "bit reverse");
    assert_eq!(o["left4"], 0x3c5a, "nibbles in reverse order");
    assert_eq!(o["left8"], 0xc3a5, "bytes in reverse order");
    assert_eq!(o["odd4"], 0b01_0111, "page 292");
}

#[test]
fn pack_operands_of_several_types_and_the_ways_to_give_the_slice_size() {
    let b = built("stream_operands");
    for a in values(8) {
        for bb in [0u128, 5, 15] {
            for c in [0u128, 1] {
                for n in [0u128, 0x5a, 0xff] {
                    for k in 0..3u128 {
                        for pa in [0u128, 0xa5c3, 0x1234] {
                            let o = run(
                                &b,
                                &[
                                    ("a", a),
                                    ("b", bb),
                                    ("c", c),
                                    ("n", n),
                                    ("k", k),
                                    ("pa", pa),
                                ],
                            );
                            let abc = a << 5 | bb << 1 | c;
                            let an = a << 8 | n;
                            assert_eq!(o["mix_right"], abc);
                            assert_eq!(o["mix_left"], streamed(abc, 13, 4));
                            assert_eq!(o["by_byte"], streamed(an, 16, 8));
                            assert_eq!(o["by_typedef"], streamed(an, 16, 8));
                            assert_eq!(o["by_param"], streamed(an, 16, 4), "SLICE = 4");
                            assert_eq!(o["by_expr"], streamed(an, 16, 2), "SLICE / 2");
                            assert_eq!(o["by_enum"], streamed(k << 8 | n, 10, 2));
                            assert_eq!(o["ignored"], a, "the slice size of >> is ignored");
                            assert_eq!(o["by_array"], streamed(pa, 16, 8));
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn pack_nested_streams() {
    let b = built("stream_nested");
    for x in values(4) {
        for y in values(8) {
            for z in values(4) {
                let o = run(&b, &[("x", x), ("y", y), ("z", z)]);
                assert_eq!(o["std"], 0b1110, "the example of the standard");
                assert_eq!(o["var2"], streamed(streamed(x, 4, 1), 4, 2));
                let inner = streamed(y, 8, 1) << 4 | z;
                assert_eq!(o["cat"], streamed(inner, 12, 4));
            }
        }
    }
}

#[test]
fn a_stream_is_widened_on_the_right_and_converted_to_its_target() {
    let b = built("stream_widen");
    for a in values(16) {
        let o = run(&b, &[("a", a), ("two", a ^ 0xffff)]);
        assert_eq!(o["pad_left"], streamed(a, 16, 4) << 4);
        assert_eq!(o["pad_right"], a << 4);
        assert_eq!(o["pad_signed"], a << 4);
        assert_eq!(o["pad_two"], a << 4);
        assert_eq!(o["pad_two_from"], streamed(a ^ 0xffff, 16, 8) << 8);
        assert_eq!(o["cast_type"], streamed(a, 16, 8));
    }
}

#[test]
fn unpack_into_one_or_several_operands() {
    let b = built("stream_unpack");
    let (vw, vt) = (values(20), values(10));
    for (i, v) in values(16).into_iter().enumerate() {
        let (wide, ten) = (vw[(i * 3) % vw.len()], vt[(i * 7) % vt.len()]);
        let o = run(&b, &[("v", v), ("wide", wide), ("ten", ten)]);
        assert_eq!(o["u_right"], v);
        assert_eq!(o["u_left1"], unstreamed(v, 16, 1), "v={v:#x}");
        assert_eq!(o["u_left4"], unstreamed(v, 16, 4), "v={v:#x}");
        assert_eq!(o["u_left8"], unstreamed(v, 16, 8), "v={v:#x}");
        // The 16 most significant bits are taken, the 4 right-most are dropped.
        assert_eq!(o["p"], wide >> 16, "wide={wide:#x}");
        assert_eq!(o["q"], wide >> 8 & 0xff);
        assert_eq!(o["r"], wide >> 4 & 0xf);
        assert_eq!(o["k"], unstreamed(v >> 8, 8, 1));
        assert_eq!(o["l"], v & 0xff);
        // `sel` is the declared range [11:4]: its Word output has 8 bits.
        let g = unstreamed(wide >> 8, 12, 4);
        assert_eq!(o["sel"], g >> 4, "wide={wide:#x}");
        assert_eq!(o["seq"], g & 0xf, "wide={wide:#x}");
    }
    // Every 10-bit source, for sizes that do not divide the width.
    for ten in 0..1024u128 {
        let o = run(&b, &[("v", 0), ("wide", 0), ("ten", ten)]);
        assert_eq!(o["u_odd"], unstreamed(ten, 10, 3), "ten={ten:#b}");
        let g = unstreamed(ten, 10, 4);
        assert_eq!(o["m"], g >> 6, "ten={ten:#b}");
        assert_eq!(o["n"], g & 0x3f, "ten={ten:#b}");
    }
    // A hand-checked value: ten = 10'b10_1011_0101. `{<<4{m, n}} = ten` cuts the stream from
    // the right into 01 (a short block on the left, bits 9 and 8 of the generic stream), 1101
    // and 1010 are read as the blocks ten[1:0], ten[5:2] and ten[9:6] in reverse order: the
    // generic stream m n is ten[1:0], ten[5:2], ten[9:6] = 01 1101 1010. So m = 0111 and
    // n = 01 1010.
    let o = run(&b, &[("v", 0), ("wide", 0), ("ten", 0x2b5)]);
    assert_eq!(o["m"], 0b0111, "ten[1:0] then ten[5:4]");
    assert_eq!(o["n"], 0b01_1010, "ten[3:2] then ten[9:6]");
}

#[test]
fn a_stream_on_both_sides() {
    let b = built("stream_stream");
    for a in values(16) {
        for bb in values(8) {
            let o = run(&b, &[("a", a), ("b", bb)]);
            let s = streamed(a, 16, 8);
            assert_eq!(o["hi"], s >> 8);
            assert_eq!(o["lo"], s & 0xff);
            // `{<<4{{<<{n0}}, {>>{n1, n2}}, n3}} = {b, b}`: the unpacked stream is {b, b};
            // the generic stream is the first item (the reversed n0), n1, n2 and n3.
            let g = unstreamed(bb << 8 | bb, 16, 4);
            assert_eq!(o["n3"], g & 0xf);
            assert_eq!(o["n2"], g >> 4 & 0xf);
            assert_eq!(o["n1"], g >> 8 & 0xf);
            assert_eq!(o["n0"], streamed(g >> 12, 4, 1));
        }
    }
}

/// The inputs of `stream_oracle` that carry the constants of its localparams.
const ORACLE_INPUTS: [(&str, u128); 10] = [
    ("i16", 0xa5c3),
    ("i13", 0x1b2d),
    ("i10", 0x2b5),
    ("i24", 0x9e_3c71),
    ("i7", 0x5a),
    ("a8", 0xd2),
    ("b4", 0x6),
    ("c1", 1),
    ("x4", 0xb),
    ("y5", 0x13),
];

#[test]
fn the_frontend_agrees_with_the_constant_evaluation_of_slang() {
    let b = built("stream_oracle");
    let o = run(&b, &ORACLE_INPUTS);
    let mut pairs = 0;
    for (name, want) in &o {
        let Some(rest) = name.strip_prefix("ref_") else {
            continue;
        };
        let got = o[&format!("dut_{rest}")];
        assert_eq!(
            *want, got,
            "{rest}: slang folds {want:#x}, the frontend gives {got:#x}"
        );
        pairs += 1;
    }
    assert_eq!(pairs, 19);
    // The constants are not trivial: slang's values differ from the plain inputs, so a stream
    // that was not reordered would be caught, and they are the values of the model.
    assert_eq!(o["ref_16_8"], 0xc3a5);
    assert_eq!(o["ref_16_4"], streamed(0xa5c3, 16, 4));
    assert_eq!(o["ref_13_5"], streamed(0x1b2d, 13, 5));
    assert_eq!(o["ref_10_3"], streamed(0x2b5, 10, 3));
    assert_eq!(o["ref_u10_4"], unstreamed(0x2b5, 10, 4));
    assert_eq!(o["ref_u13_5"], unstreamed(0x1b2d, 13, 5));
    assert_eq!(o["ref_n2"], streamed(streamed(0xb, 4, 1), 4, 2));
    assert_ne!(o["ref_16_8"], 0xa5c3);
    assert_ne!(o["ref_u10_4"], 0x2b5);
}
