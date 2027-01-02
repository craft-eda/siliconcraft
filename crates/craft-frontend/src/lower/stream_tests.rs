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

use craft_api::diag::{Diagnostic, Location};

use super::eval::{Built, Dc, eval};
use super::{LowerOptions, lower};
use crate::exchange::model::Exchange;

fn recorded(name: &str) -> Exchange {
    let path = format!("{}/tests/exchange/{name}.json", crate::manifest_dir());
    let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    crate::exchange::read(&bytes).unwrap_or_else(|d| panic!("{name}: {d:?}"))
}

pub(super) fn built(name: &str) -> Built {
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

/// The inputs of `stream_oracle` and its copies, which carry the constants of their localparams.
const ORACLE_SETS: [(&str, [u128; 10]); 3] = [
    (
        "stream_oracle",
        [
            0xa5c3, 0x1b2d, 0x2b5, 0x9e_3c71, 0x5a, 0xd2, 0x6, 1, 0xb, 0x13,
        ],
    ),
    (
        "stream_oracle_b",
        [
            0x0f35, 0x0aaa, 0x0a1, 0x12_3456, 0x01, 0x80, 0x9, 0, 0x1, 0x0a,
        ],
    ),
    (
        "stream_oracle_c",
        [
            0xfffe, 0x1555, 0x3fe, 0xfe_dcba, 0x7f, 0x01, 0xf, 1, 0x8, 0x1f,
        ],
    ),
];
const ORACLE_NAMES: [&str; 10] = [
    "i16", "i13", "i10", "i24", "i7", "a8", "b4", "c1", "x4", "y5",
];

#[test]
fn the_frontend_agrees_with_the_constant_evaluation_of_slang() {
    for (case, vals) in ORACLE_SETS {
        let b = built(case);
        let ins: Vec<(&str, u128)> = ORACLE_NAMES.iter().copied().zip(vals).collect();
        let o = run(&b, &ins);
        let [i16_, i13, i10, i24, i7, a8, b4, c1, x4, y5] = vals;
        let mut pairs = 0;
        for (name, want) in &o {
            let Some(rest) = name.strip_prefix("ref_") else {
                continue;
            };
            let got = o[&format!("dut_{rest}")];
            assert_eq!(
                *want, got,
                "{case} {rest}: slang folds {want:#x}, the frontend gives {got:#x}"
            );
            pairs += 1;
        }
        assert_eq!(pairs, 19, "{case}");
        // Both are also the model of the standard, so a stream that was not reordered, or one
        // that was reordered in the same wrong way by both, is caught.
        let abc = a8 << 5 | b4 << 1 | c1;
        let rev2 = |g: u128| streamed(g, 2, 1);
        let g_un = unstreamed(i10, 10, 4);
        let want: [(&str, u128); 19] = [
            ("16_1", streamed(i16_, 16, 1)),
            ("16_3", streamed(i16_, 16, 3)),
            ("16_4", streamed(i16_, 16, 4)),
            ("16_8", streamed(i16_, 16, 8)),
            ("13_4", streamed(i13, 13, 4)),
            ("13_5", streamed(i13, 13, 5)),
            ("10_3", streamed(i10, 10, 3)),
            ("24_8", streamed(i24, 24, 8)),
            ("7_2", streamed(i7, 7, 2)),
            ("m4", streamed(abc, 13, 4)),
            ("m3", streamed(abc, 13, 3)),
            ("n2", streamed(streamed(x4, 4, 1), 4, 2)),
            ("n3", streamed(streamed(i7, 7, 2) << 5 | y5, 12, 3)),
            ("u16_1", unstreamed(i16_, 16, 1)),
            ("u16_4", unstreamed(i16_, 16, 4)),
            ("u10_4", g_un),
            ("u13_5", unstreamed(i13, 13, 5)),
            ("um3", unstreamed(i10, 10, 3)),
            ("un", rev2(g_un >> 8) << 8 | g_un & 0xff),
        ];
        for (name, w) in want {
            assert_eq!(o[&format!("ref_{name}")], w, "{case} {name} (slang)");
            assert_eq!(o[&format!("dut_{name}")], w, "{case} {name} (frontend)");
        }
    }
}

#[test]
fn streams_at_ports_and_arguments() {
    let b = built("stream_ports");
    let (va, vb) = (values(16), values(8));
    for (i, a) in va.into_iter().enumerate() {
        let bb = vb[i % vb.len()];
        let o = run(&b, &[("a", a), ("b", bb)]);
        // An output port or argument that a stream receives unpacks the value of the port.
        assert_eq!(o["y_left"], unstreamed(bb, 8, 4), "b={bb:#x}");
        assert_eq!(o["y_right"], bb);
        let g = unstreamed(bb, 8, 3);
        assert_eq!(o["p"], g >> 4, "b={bb:#x}");
        assert_eq!(o["q"], g & 0xf, "b={bb:#x}");
        assert_eq!(o["z"], unstreamed(bb, 8, 2), "b={bb:#x}");
        // An input port or argument that a stream feeds is the pack, widened on the right.
        assert_eq!(o["in_left"], streamed(a, 16, 4), "a={a:#x}");
        assert_eq!(o["in_wide"], streamed(bb, 8, 4) << 8, "b={bb:#x}");
        assert_eq!(o["in_fn"], streamed(a, 16, 8), "a={a:#x}");
        // A stream in an expression, after a cast.
        assert_eq!(o["plus"], (streamed(a, 16, 8) + 1) & 0xffff, "a={a:#x}");
        assert_eq!(o["shifted"], streamed(a, 16, 1) >> 3, "a={a:#x}");
    }
    // By hand: b = 8'hB4 = 1011_0100, `.o({<<4{y_left}})` swaps the nibbles: y_left = 8'h4B.
    let o = run(&b, &[("a", 0), ("b", 0xb4)]);
    assert_eq!(o["y_left"], 0x4b);
}

#[test]
fn a_stream_target_with_computed_selects() {
    let b = built("stream_select");
    for a in (0..1024u128).step_by(5) {
        for s in 0..8u128 {
            for k in 0..4u128 {
                let x = (a * 0x0123_4567 + 0x89ab) & 0xffff_ffff;
                let (s61, s62) = (s + 2, s + 3);
                let o = run(
                    &b,
                    &[
                        ("a", a),
                        ("s", s),
                        ("k", k),
                        ("x", x),
                        ("s61", s61),
                        ("s62", s62),
                    ],
                );
                let low4 = a & 0xf;
                // Runs of 8 bits of a 32-bit window: the offsets of the runs reach 24 bits.
                assert_eq!(o["v"], unstreamed(x, 32, 8) << s, "x={x:#x} s={s}");
                // Starts of 61 and 62 bits.
                assert_eq!(
                    o["v61"],
                    unstreamed(low4, 4, 1) << s61,
                    "a={a:#x} s61={s61}"
                );
                assert_eq!(
                    o["v62"],
                    unstreamed(a >> 4 & 0xf, 4, 1) << s62,
                    "a={a:#x} s62={s62}"
                );
                // `{<<{w[s+:4]}} = a[3:0]`: the window holds the bit reverse.
                assert_eq!(o["w"], unstreamed(low4, 4, 1) << s, "a={a:#x} s={s}");
                // `{>>{w_whole[s+:4]}} = a[3:0]`: the window holds a[3:0].
                assert_eq!(o["w_whole"], low4 << s, "a={a:#x} s={s}");
                // `{<<{w_down[s-:4]}} = a[7:4]` for a window inside the vector: bits s-3 to s.
                if s >= 3 {
                    let hi4 = a >> 4 & 0xf;
                    assert_eq!(
                        o["w_down"],
                        unstreamed(hi4, 4, 1) << (s - 3),
                        "a={a:#x} s={s}"
                    );
                }
                // Two selects in one stream, cut in 2-bit blocks; the windows do not overlap
                // for s up to 5.
                if s <= 5 {
                    let g = unstreamed(a & 0xff, 8, 2);
                    assert_eq!(
                        o["w_four"],
                        (g >> 4) << s | (g & 0xf) << 9,
                        "a={a:#x} s={s}"
                    );
                }
                // An element with a computed index: only element k gets the bit reverse.
                for e in 0..4u128 {
                    let want = if e == k {
                        unstreamed(a & 0xff, 8, 1)
                    } else {
                        0
                    };
                    assert_eq!(o[&format!("m[{e}]")], want, "a={a:#x} k={k} m[{e}]");
                }
            }
        }
    }
}

/// IEEE 1800-2023 6.11.2: an x or z bit of a constant is 0 in an operand of a two-state type,
/// also where the left side has a four-state type (a concatenation of both kinds) or none (a
/// stream, 11.4.14.3). An operand of a four-state type keeps the x, a don't care.
#[test]
fn a_two_state_operand_of_a_left_side_takes_0_for_an_x_bit_of_a_constant() {
    let b = built("two_state_concat");
    let (zeros, ones) = (
        eval(&b, &[("clk", 0), ("s", 0b10)], Dc::Zero),
        eval(&b, &[("clk", 0), ("s", 0b10)], Dc::Ones),
    );
    for (name, low, high) in [
        ("a2", 0b1000, 0b1000),
        ("a4", 0b0010, 0b1011),
        ("b2", 0b0010, 0b0010),
        ("b4", 0b1000, 0b1100),
        ("r", 0b1010_0100, 0b1010_0100),
        ("p", 0b1000_0010, 0b1000_0010),
        ("f2", 0b1001, 0b1001),
        ("f4", 0b0010, 0b1011),
        ("g2", 0b0101, 0b0101),
        ("g4", 0b0010, 0b1110),
        ("t2", 0, 0),
        ("t4", 0xff, 0xff),
    ] {
        assert_eq!((zeros[name], ones[name]), (low, high), "{name}");
    }
    let ex = recorded("two_state_concat");
    let l = lower(&ex, &LowerOptions::defaults(), None).unwrap();
    let src = std::fs::read_to_string(format!(
        "{}/tests/rtl/two_state_concat.sv",
        crate::manifest_dir()
    ))
    .unwrap();
    let line = |d: &Diagnostic| match &d.locations[0] {
        Location::Span { start, .. } => src[..*start as usize].lines().count(),
        other @ Location::Object { .. } => panic!("{other:?}"),
    };
    let warned: Vec<usize> = l
        .diags
        .iter()
        .filter(|d| *d.code() == crate::codes::UNKNOWN_TWO_STATE)
        .map(line)
        .collect();
    assert_eq!(warned, [22, 24, 25, 26, 27, 33]);
}
