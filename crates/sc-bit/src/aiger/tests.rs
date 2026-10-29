//! Tests of the AIGER reader, writer and conversions.
#![allow(
    clippy::many_single_char_names,
    reason = "literals and ids read best as a, b, c, m, n"
)]

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;

use proptest::prelude::*;
use sc_api::diag::{Diagnostic, Location};
use sc_core::id::{DpRegionId, LibCellId};
use sc_db::DpRegionTable;

use super::read::decode_varint;
use super::write::encode_varint;
use super::*;
use crate::*;

const AND_GATE: &str = "aag 3 2 0 1 1\n2\n4\n6\n6 2 4\n";
const TOGGLE: &str = "aag 1 0 1 2 0\n2 3\n2\n3\n";
const UNINIT: &str = "aag 1 0 1 0 0 1\n2 3 2\n2\n";
const JUSTICE: &str = "aag 1 0 1 0 0 0 0 1 0\n2 3\n1\n2\n";
const ENABLE_TOGGLE: &str = "aag 7 2 1 2 4\n2\n4\n6 8\n6\n7\n8 4 10\n10 13 15\n12 2 6\n14 3 7\n";
const HALF_ADDER: &str =
    "aag 7 2 0 2 3\n2\n4\n6\n12\n6 13 15\n12 2 4\n14 3 5\ni0 x\ni1 y\no0 s\no1 c\nc\nhalf adder\n";
const ONE_BIT_COUNTER: &str = "aag 5 1 1 0 3 1 1\n2\n4 10 0\n4\n3\n6 5 3\n8 4 2\n10 9 7\n";

const EXAMPLES: &[&str] = &[
    AND_GATE,
    TOGGLE,
    UNINIT,
    JUSTICE,
    ENABLE_TOGGLE,
    HALF_ADDER,
    ONE_BIT_COUNTER,
    "aag 0 0 0 0 0\n",
    "aag 0 0 0 1 0\n1\n",
];

fn ok(text: &str) -> Aig {
    read(text.as_bytes(), "t.aag").unwrap()
}

fn assert_spans(diags: &[Diagnostic], len: usize) {
    assert_ne!(diags.len(), 0);
    for d in diags {
        assert!(!d.locations.is_empty(), "no location: {}", d.message);
        for l in &d.locations {
            match l {
                Location::Span { file, start, end } => {
                    assert_eq!(file, "t.aig");
                    assert!(start <= end && *end as usize <= len, "{l:?} in {len}");
                }
                Location::Object { .. } => panic!("object location"),
            }
        }
    }
}

fn code_of(data: &[u8]) -> String {
    let d = read(data, "t.aig").unwrap_err();
    assert_spans(&d, data.len());
    d[0].code().as_str().to_owned()
}

fn chain_bytes(n: u32) -> Vec<u8> {
    let mut v = format!("aig {} 1 0 1 {n}\n{}\n", n + 1, 2 * (n + 1)).into_bytes();
    for k in 1..=n {
        encode_varint(&mut v, 2);
        encode_varint(&mut v, 2 * k - 2);
    }
    v
}

#[test]
fn spec_examples_read() {
    let and = ok(AND_GATE);
    assert_eq!(
        and,
        Aig {
            max_var: 3,
            inputs: vec![2, 4],
            outputs: vec![6],
            ands: vec![AigAnd {
                lhs: 6,
                rhs0: 2,
                rhs1: 4
            }],
            ..Aig::default()
        }
    );
    let toggle = ok(TOGGLE);
    assert_eq!(toggle.max_var, 1);
    assert_eq!(
        toggle.latches,
        vec![AigLatch {
            lit: 2,
            next: 3,
            reset: Reset::Zero
        }]
    );
    assert_eq!(toggle.outputs, vec![2, 3]);
    let uninit = ok(UNINIT);
    assert_eq!(uninit.latches[0].reset, Reset::Uninit);
    assert_eq!(uninit.bad, vec![2]);
    assert_eq!(uninit.outputs.len(), 0);
    let j = ok(JUSTICE);
    assert_eq!(j.justice, vec![vec![2]]);
    assert_eq!(j.latches.len(), 1);
    let c = ok(ONE_BIT_COUNTER);
    assert_eq!(c.constraints, vec![3]);
    assert_eq!(c.bad, vec![4]);
    assert_eq!(c.latches[0].next, 10);
    let h = ok(HALF_ADDER);
    assert_eq!(h.symbols.len(), 4);
    assert_eq!(h.symbols[0].name, "x");
    assert_eq!(h.symbols[2].kind, SymKind::Output);
    assert_eq!(h.comment.as_deref(), Some(&b"half adder\n"[..]));
    assert_eq!(ok("aag 0 0 0 1 0\n1\n").outputs, vec![1]);
}

#[test]
fn write_golden_bytes() {
    let a = ok(AND_GATE);
    assert_eq!(
        write(&a.reencode(), Format::Binary).unwrap(),
        b"aig 3 2 0 1 1\n6\n\x02\x02"
    );
    assert_eq!(write(&a, Format::Ascii).unwrap(), AND_GATE.as_bytes());
    assert_eq!(
        write(&ok(TOGGLE), Format::Ascii).unwrap(),
        TOGGLE.as_bytes()
    );
    assert_eq!(
        write(&ok(UNINIT), Format::Ascii).unwrap(),
        b"aag 1 0 1 0 0 1 0 0 0\n2 3 2\n2\n"
    );
    assert_eq!(
        write(&ok(JUSTICE), Format::Ascii).unwrap(),
        b"aag 1 0 1 0 0 0 0 1 0\n2 3\n1\n2\n"
    );
}

#[test]
fn varint_round_trip() {
    for x in [0, 1, 127, 128, 258, 16_383, 16_384, 16_387, u32::MAX] {
        let mut v = Vec::new();
        encode_varint(&mut v, x);
        assert!(v.len() <= 5);
        assert_eq!(decode_varint(&v, 0).unwrap(), (x, v.len()), "{x}");
    }
    let mut v = Vec::new();
    encode_varint(&mut v, 128);
    assert_eq!(v, [0x80, 0x01]);
    v.clear();
    encode_varint(&mut v, 16_387);
    assert_eq!(v, [0x83, 0x80, 0x01]);
    // Not canonical, too long, too large, cut short.
    assert!(decode_varint(&[0x80, 0x00], 0).is_err());
    assert!(decode_varint(&[0xff; 6], 0).is_err());
    assert!(decode_varint(&[0xff, 0xff, 0xff, 0xff, 0x1f], 0).is_err());
    assert_eq!(decode_varint(&[0x80], 0).unwrap_err().0.as_str(), "BIT0210");
}

#[test]
fn header_forms() {
    for n in 5..=9 {
        let h = format!("aag{}\n", " 0".repeat(n));
        assert!(read(h.as_bytes(), "t").is_ok(), "{h:?}");
    }
    assert_eq!(code_of(b"aag 0 0 0 0\n"), "BIT0201");
    assert_eq!(code_of(b"aag 0 0 0 0 0 0 0 0 0 0\n"), "BIT0201");
    assert_eq!(code_of(b"aaa 0 0 0 0 0\n"), "BIT0201");
    assert_eq!(code_of(b"aag  0 0 0 0 0\n"), "BIT0201");
    assert_eq!(code_of(b"aag 00 0 0 0 0\n"), "BIT0201");
    assert_eq!(code_of(b""), "BIT0201");
    assert_eq!(code_of(b"aag 0 0 0 0 0"), "BIT0210");
    let mut a = ok(UNINIT);
    let five = write(&ok(AND_GATE), Format::Ascii).unwrap();
    assert!(five.starts_with(b"aag 3 2 0 1 1\n"));
    let nine = write(&a, Format::Ascii).unwrap();
    assert!(nine.starts_with(b"aag 1 0 1 0 0 1 0 0 0\n"));
    a.bad.clear();
    assert!(
        write(&a, Format::Ascii)
            .unwrap()
            .starts_with(b"aag 1 0 1 0 0\n")
    );
}

#[test]
fn ascii_binary_agree() {
    for text in EXAMPLES {
        let a = ok(text);
        let r = a.reencode();
        assert!(r.is_binary_order(), "{text}");
        assert_eq!(read(&write(&r, Format::Binary).unwrap(), "t").unwrap(), r);
        assert_eq!(read(&write(&r, Format::Ascii).unwrap(), "t").unwrap(), r);
        assert_eq!(read(&write(&a, Format::Ascii).unwrap(), "t").unwrap(), a);
        assert_eq!(r.reencode(), r);
    }
}

#[test]
fn write_is_deterministic() {
    for text in EXAMPLES {
        let r = ok(text).reencode();
        for f in [Format::Ascii, Format::Binary] {
            assert_eq!(write(&r, f).unwrap(), write(&r, f).unwrap());
        }
    }
}

#[test]
fn reencode_orders_topologically() {
    let r = ok(ENABLE_TOGGLE).reencode();
    let and = |lhs, rhs0, rhs1| AigAnd { lhs, rhs0, rhs1 };
    assert_eq!(
        r.ands,
        vec![and(8, 6, 2), and(10, 7, 3), and(12, 11, 9), and(14, 12, 4)]
    );
    assert_eq!(r.latches[0].next, 14);
    assert_eq!(r.max_var, 7);
    assert!(r.is_binary_order());
    assert!(!ok(ENABLE_TOGGLE).is_binary_order());
    // Symbols and comment follow.
    let h = ok(HALF_ADDER).reencode();
    assert_eq!(h.symbols, ok(HALF_ADDER).symbols);
    assert_eq!(h.comment, ok(HALF_ADDER).comment);
}

#[test]
fn write_binary_requires_binary_order() {
    let d = write(&ok(ENABLE_TOGGLE), Format::Binary).unwrap_err();
    assert_eq!(d.code().as_str(), "BIT0301");
    assert!(write(&ok(ENABLE_TOGGLE).reencode(), Format::Binary).is_ok());
}

#[test]
fn write_rejects_unwritable_symbols() {
    let sym = |kind, pos, name: &str| Symbol {
        kind,
        pos,
        name: name.to_owned(),
    };
    for name in ["", "a\nb", "a\r"] {
        let mut a = ok(AND_GATE);
        a.symbols.push(sym(SymKind::Input, 0, name));
        let d = write(&a, Format::Ascii).unwrap_err();
        assert_eq!(d.code().as_str(), "BIT0304", "{name:?}");
    }
    // A position out of range, and two symbols for one position.
    let mut a = ok(AND_GATE);
    a.symbols.push(sym(SymKind::Input, 2, "x"));
    assert_eq!(
        write(&a, Format::Ascii).unwrap_err().code().as_str(),
        "BIT0304"
    );
    let mut a = ok(AND_GATE);
    a.symbols.push(sym(SymKind::Input, 0, "x"));
    a.symbols.push(sym(SymKind::Input, 0, "y"));
    let d = write(&a, Format::Ascii).unwrap_err();
    assert_eq!(d.code().as_str(), "BIT0304");
    assert!(d.message.contains("i0"), "{}", d.message);
    // Symbols written out of order come out in (kind, pos) order.
    let mut a = ok(AND_GATE);
    a.symbols.push(sym(SymKind::Output, 0, "o"));
    a.symbols.push(sym(SymKind::Input, 1, "b"));
    a.symbols.push(sym(SymKind::Input, 0, "a"));
    let w = write(&a, Format::Ascii).unwrap();
    assert!(
        w.ends_with(b"i0 a\ni1 b\no0 o\n"),
        "{:?}",
        String::from_utf8_lossy(&w)
    );
}

#[test]
fn max_var_overflow_is_bit0201() {
    assert_eq!(code_of(b"aag 4294967295 0 0 0 0\n"), "BIT0201");
    assert_eq!(code_of(b"aag 2147483648 0 0 0 0\n"), "BIT0201");
    assert_eq!(code_of(b"aag 4294967296 0 0 0 0\n"), "BIT0201");
}

#[test]
fn count_exceeds_input() {
    assert_eq!(code_of(b"aag 4 4 0 0 0\n"), "BIT0202");
    assert_eq!(code_of(b"aag 2147483647 0 0 2147483647 0\n2\n"), "BIT0202");
    assert_eq!(code_of(b"aig 4 0 0 0 4\n"), "BIT0202");
    // A justice section whose sizes exceed the rest.
    assert_eq!(code_of(b"aag 0 0 0 0 0 0 0 1 0\n4000000000\n"), "BIT0202");
}

#[test]
fn implicit_inputs_above_the_limit_are_bit0213() {
    let data = b"aig 2147483647 2147483647 0 0 0\n";
    let d = read(data, "t.aig").unwrap_err();
    assert_spans(&d, data.len());
    assert_eq!(d[0].code().as_str(), "BIT0213");
    // 8 per byte plus 1024 for this 32 byte file is 1280.
    assert!(d[0].message.contains("1280"), "{}", d[0].message);
    assert_eq!(code_of(b"aig 1185 1185 0 0 0\n"), "BIT0213");
    assert!(read(b"aig 1184 1184 0 0 0\n", "t").is_ok());
}

#[test]
fn input_over_4_gib_is_bit0214() {
    let d = super::read::check_len(1usize << 32, "t.aig").unwrap_err();
    assert_eq!(d.code().as_str(), "BIT0214");
    assert!(d.message.contains("4294967296"), "{}", d.message);
    assert!(super::read::check_len(u32::MAX as usize, "t.aig").is_ok());
}

#[test]
fn literal_too_large() {
    assert_eq!(code_of(b"aag 1 1 0 1 0\n2\n9\n"), "BIT0203");
    assert_eq!(code_of(b"aag 1 1 0 1 0\n3\n2\n"), "BIT0203");
    assert_eq!(code_of(b"aag 1 1 0 1 0\n0\n2\n"), "BIT0203");
    assert_eq!(code_of(b"aag 1 1 0 1 0\n2\n99999999999\n"), "BIT0203");
}

#[test]
fn defined_twice() {
    assert_eq!(code_of(b"aag 2 2 0 0 0\n2\n2\n"), "BIT0204");
    assert_eq!(code_of(b"aag 2 1 1 0 0\n2\n2 2\n"), "BIT0204");
    assert_eq!(code_of(b"aag 2 1 0 0 1\n2\n2 2 2\n"), "BIT0204");
}

#[test]
fn undefined_literal() {
    assert_eq!(code_of(b"aag 2 1 0 1 0\n2\n4\n"), "BIT0205");
    assert_eq!(code_of(b"aag 3 1 0 0 1\n2\n6 2 4\n"), "BIT0205");
    assert_eq!(code_of(b"aag 2 1 1 0 0\n2\n4 6\n"), "BIT0203");
}

fn first_error(data: &[u8]) -> (String, u32, u32, String) {
    let d = read(data, "t.aig").unwrap_err();
    assert_spans(&d, data.len());
    let Location::Span { start, end, .. } = d[0].locations[0] else {
        panic!("no span")
    };
    (
        d[0].code().as_str().to_owned(),
        start,
        end,
        d[0].message.clone(),
    )
}

#[test]
fn hostile_errors_name_exact_spans() {
    // The AND at offsets 16..21 is on the cycle.
    let (c, s, e, m) = first_error(b"aag 2 0 0 1 2\n4\n2 4 1\n4 2 1\n");
    assert_eq!((c.as_str(), s, e), ("BIT0206", 16, 21));
    assert!(m.contains("depends on itself"), "{m}");
    // The name starts after `i0 `.
    let (c, s, e, m) = first_error(b"aag 1 1 0 0 0\n2\ni0 \xff\n");
    assert_eq!((c.as_str(), s, e), ("BIT0211", 19, 20));
    assert!(m.contains("not UTF-8"), "{m}");
    // Six continuation bytes: the span is the five bytes of the varint.
    let (c, s, e, m) = first_error(b"aig 1 0 0 0 1\n\x80\x80\x80\x80\x80\x80");
    assert_eq!((c.as_str(), s, e), ("BIT0208", 14, 19));
    assert!(m.contains("first delta"), "{m}");
}

#[test]
fn and_cycle() {
    assert_eq!(code_of(b"aag 2 0 0 1 2\n4\n2 4 1\n4 2 1\n"), "BIT0206");
    assert_eq!(code_of(b"aag 1 0 0 1 1\n2\n2 2 1\n"), "BIT0206");
}

#[test]
fn bad_latch_reset() {
    assert_eq!(code_of(b"aag 1 0 1 0 0\n2 3 5\n"), "BIT0207");
    assert_eq!(code_of(b"aag 1 0 1 0 0\n2 3 x\n"), "BIT0207");
    assert_eq!(code_of(b"aig 1 0 1 0 0\n3 5\n"), "BIT0207");
    assert_eq!(
        read(b"aig 1 0 1 0 0\n3 2\n", "t").unwrap().latches[0].reset,
        Reset::Uninit
    );
}

#[test]
fn varint_overflow() {
    assert_eq!(
        code_of(b"aig 1 0 0 0 1\n\x80\x80\x80\x80\x80\x80"),
        "BIT0208"
    );
    // Not canonical: a zero upper word.
    assert_eq!(code_of(b"aig 1 0 0 0 1\n\x80\x00\x00"), "BIT0208");
    // delta0 = 0, and an operand below 0.
    assert_eq!(code_of(b"aig 1 0 0 0 1\n\x00\x00"), "BIT0208");
    assert_eq!(code_of(b"aig 1 0 0 0 1\n\x01\x05"), "BIT0208");
}

#[test]
fn binary_max_var_mismatch() {
    assert_eq!(code_of(b"aig 5 1 0 0 1\n\x02\x00"), "BIT0201");
}

#[test]
fn symbol_out_of_range() {
    assert_eq!(code_of(b"aag 1 1 0 0 0\n2\ni1 x\n"), "BIT0209");
    assert_eq!(code_of(b"aag 1 1 0 0 0\n2\ni0 x\ni0 y\n"), "BIT0209");
    assert_eq!(code_of(b"aag 1 1 0 0 0\n2\ni0\n"), "BIT0209");
    assert_eq!(code_of(b"aag 1 1 0 0 0\n2\ni0 \n"), "BIT0209");
    assert_eq!(code_of(b"aag 1 1 0 0 0\n2\nx0 a\n"), "BIT0209");
    assert_eq!(code_of(b"aag 1 1 0 0 0\n2\nb0 a\n"), "BIT0209");
    assert_eq!(code_of(b"aag 1 1 0 0 0\n2\ni00 a\n"), "BIT0209");
    assert_eq!(code_of(b"aag 1 1 0 0 0\n2\n\n"), "BIT0209");
}

#[test]
fn non_utf8_name() {
    assert_eq!(code_of(b"aag 1 1 0 0 0\n2\ni0 \xff\n"), "BIT0211");
}

#[test]
fn crlf_line_end() {
    assert_eq!(code_of(b"aag 0 0 0 0 0\r\n"), "BIT0212");
    assert_eq!(code_of(b"aag 1 1 0 0 0\n2\r\n"), "BIT0212");
    assert_eq!(code_of(b"aag 1 1 0 0 0\n2\ni0 a\r\n"), "BIT0212");
    assert_eq!(code_of(b"aag 1 1 0 1 0\n2 \n2\n"), "BIT0212");
    assert_eq!(code_of(b"aag 1 1 0 1 0\n02\n2\n"), "BIT0212");
    assert_eq!(code_of(b"aag 1 1 0 1 0\n2 3\n2\n"), "BIT0212");
}

#[test]
fn truncated_binary() {
    assert_eq!(code_of(b"aig 3 2 0 1 1\n6\n\x02"), "BIT0210");
    assert_eq!(code_of(b"aig 3 2 0 1 1\n6"), "BIT0210");
    assert_eq!(code_of(b"aag 1 1 0 0 0\n"), "BIT0202");
    assert_eq!(code_of(b"aag 1 1 0 1 0\n2\n2"), "BIT0210");
    assert_eq!(code_of(b"aag 1 1 0 1 0\n2\n"), "BIT0202");
    assert_eq!(code_of(b"aag 1 1 0 0 0\n2\ni0 a"), "BIT0210");
}

#[test]
fn comment_section_is_kept_verbatim() {
    let a = ok("aag 0 0 0 0 0\nc\nline one\nline two\n");
    assert_eq!(a.comment.as_deref(), Some(&b"line one\nline two\n"[..]));
    let w = write(&a, Format::Ascii).unwrap();
    assert_eq!(w, b"aag 0 0 0 0 0\nc\nline one\nline two\n");
    assert_eq!(ok("aag 0 0 0 0 0\nc\n").comment, Some(Vec::new()));
}

#[test]
fn comment_without_final_line_feed_is_bit0210() {
    let data = b"aag 0 0 0 0 0\nc\nno newline";
    let d = read(data, "t.aig").unwrap_err();
    assert_spans(&d, data.len());
    assert_eq!(d[0].code().as_str(), "BIT0210");
    assert!(d[0].message.contains("comment"), "{}", d[0].message);
}

#[test]
fn deep_and_chain_no_stack_overflow() {
    let n = 1_000_000;
    let data = chain_bytes(n);
    let a = read(&data, "t").unwrap();
    assert_eq!(a.ands.len(), n as usize);
    assert!(a.is_binary_order());
    let r = a.reencode();
    assert_eq!(r, a);
    let mut ir = BitIr::new();
    let (m, notes) = aig_to_module(&a, &mut ir, "chain").unwrap();
    assert_eq!(notes.len(), 1);
    assert_eq!(ir.nodes_of(m).len(), n as usize + 1);
    // The same chain in ASCII, with the ANDs in reverse order, checks the cycle search.
    let mut text = format!("aag {} 1 0 1 {n}\n2\n{}\n", n + 1, 2 * (n + 1));
    for k in (1..=n).rev() {
        writeln!(text, "{} {} 2", 2 * (k + 1), 2 * k).unwrap();
    }
    let b = read(text.as_bytes(), "t").unwrap();
    assert_eq!(b.reencode().ands.len(), n as usize);
}

fn mutate(seed: &[u8], edits: &[(u8, usize, u8)]) -> Vec<u8> {
    let mut v = seed.to_vec();
    for &(op, at, byte) in edits {
        let at = if v.is_empty() { 0 } else { at % v.len() };
        match op % 4 {
            0 if !v.is_empty() => v[at] = byte,
            1 => v.insert(at, byte),
            2 if !v.is_empty() => {
                v.remove(at);
            }
            _ => v.truncate(at),
        }
    }
    v
}

fn seeds() -> Vec<Vec<u8>> {
    let mut v: Vec<Vec<u8>> = crate::fuzz::SEEDS_AIGER
        .iter()
        .map(|s| s.to_vec())
        .collect();
    for t in EXAMPLES {
        v.push(write(&ok(t).reencode(), Format::Binary).unwrap());
    }
    v
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 512, .. ProptestConfig::default() })]

    #[test]
    fn random_bytes_never_panic(d in prop::collection::vec(any::<u8>(), 0..1024)) {
        crate::fuzz::aiger(&d);
    }

    #[test]
    fn mutated_examples_never_panic(
        which in 0usize..64,
        edits in prop::collection::vec((any::<u8>(), any::<usize>(), any::<u8>()), 0..6),
    ) {
        let s = seeds();
        crate::fuzz::aiger(&mutate(&s[which % s.len()], &edits));
    }
}

fn shuffled_symbols(text: &str, keys: &[usize]) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let first = lines
        .iter()
        .position(|l| l.len() > 1 && l.as_bytes()[0] == b'i' && l.as_bytes()[1].is_ascii_digit())
        .unwrap_or(lines.len());
    let end = lines.iter().position(|l| *l == "c").unwrap_or(lines.len());
    let mut mid: Vec<(usize, &str)> = lines[first..end]
        .iter()
        .enumerate()
        .map(|(i, l)| (keys[i % keys.len()], *l))
        .collect();
    mid.sort_by_key(|&(k, _)| k);
    let mut out: Vec<&str> = lines[..first].to_vec();
    out.extend(mid.iter().map(|&(_, l)| l));
    out.extend(&lines[end..]);
    out.join("\n") + "\n"
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 64, .. ProptestConfig::default() })]

    #[test]
    fn symbols_in_any_order_read_equal(keys in prop::collection::vec(any::<usize>(), 1..8)) {
        let text = "aag 3 2 0 2 1\n2\n4\n6\n2\n6 2 4\ni0 a\ni1 b\no0 x\no1 y\nc\nhi\n";
        let want = ok(text);
        let got = ok(&shuffled_symbols(text, &keys));
        prop_assert_eq!(got, want);
    }
}

// ---- conversion ----

fn names(ir: &BitIr, m: BModuleId, dir: BitPortDir) -> Vec<(String, u32)> {
    ir.ports_of(m)
        .into_iter()
        .filter(|p| *ir.ports.dir.get(p.raw()) == dir)
        .map(|p| {
            (
                ir.str(BStrId::new(*ir.ports.name.get(p.raw()))).to_owned(),
                *ir.ports.bit.get(p.raw()),
            )
        })
        .collect()
}

fn value(ir: &BitIr, memo: &mut HashMap<u32, bool>, ins: &HashMap<u32, bool>, l: Lit) -> bool {
    let n = l.node();
    let v = if n.raw() == 0 {
        false
    } else if let Some(&v) = memo.get(&n.raw()) {
        v
    } else {
        let v = match ir.node_kind(n) {
            NodeKind::Input => ins[&n.raw()],
            NodeKind::And => {
                let [a, b] = ir.fanins(n);
                value(ir, memo, ins, a) & value(ir, memo, ins, b)
            }
            NodeKind::Xor => {
                let [a, b] = ir.fanins(n);
                value(ir, memo, ins, a) ^ value(ir, memo, ins, b)
            }
            k => panic!("{k:?}"),
        };
        memo.insert(n.raw(), v);
        v
    };
    v ^ l.is_compl()
}

/// The outputs of a module for one assignment of its inputs, keyed by port name and bit.
fn eval(
    ir: &BitIr,
    m: BModuleId,
    assign: &BTreeMap<(String, u32), bool>,
) -> BTreeMap<(String, u32), bool> {
    let mut ins = HashMap::new();
    let mut outs = Vec::new();
    for p in ir.ports_of(m) {
        let key = (
            ir.str(BStrId::new(*ir.ports.name.get(p.raw()))).to_owned(),
            *ir.ports.bit.get(p.raw()),
        );
        let driver = Lit::from_raw(*ir.ports.driver.get(p.raw()));
        match ir.ports.dir.get(p.raw()) {
            BitPortDir::In => {
                ins.insert(driver.node().raw(), assign[&key]);
            }
            _ => outs.push((key, driver)),
        }
    }
    let mut memo = HashMap::new();
    outs.into_iter()
        .map(|(k, l)| (k, value(ir, &mut memo, &ins, l)))
        .collect()
}

fn assert_equivalent(a: (&BitIr, BModuleId), b: (&BitIr, BModuleId)) {
    let mut ins = names(a.0, a.1, BitPortDir::In);
    ins.sort();
    let mut other = names(b.0, b.1, BitPortDir::In);
    other.sort();
    assert_eq!(other, ins);
    let mut oa = names(a.0, a.1, BitPortDir::Out);
    let mut ob = names(b.0, b.1, BitPortDir::Out);
    oa.sort();
    ob.sort();
    assert_eq!(oa, ob);
    for bits in 0u32..(1 << ins.len()) {
        let assign: BTreeMap<_, _> = ins
            .iter()
            .enumerate()
            .map(|(i, k)| (k.clone(), bits >> i & 1 == 1))
            .collect();
        assert_eq!(
            eval(a.0, a.1, &assign),
            eval(b.0, b.1, &assign),
            "{assign:?}"
        );
    }
}

fn verified(ir: &BitIr) {
    let r = verify(ir, &DpRegionTable::default());
    assert!(r.is_ok(), "{:?}", r.diags);
}

const IN_NAMES: [&str; 4] = ["q", "b", "m", "a"];
const OUT_NAMES: [&str; 2] = ["r", "k"];

/// A random combinational module. Input names come in a random order with two bits each.
fn random_module(
    n_in: usize,
    name_order: &[usize],
    ops: &[(bool, usize, usize, bool, bool)],
    outs: &[(usize, bool)],
) -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let mut lits = vec![Lit::FALSE];
    let mut order: Vec<usize> = (0..4).collect();
    order.sort_by_key(|&i| name_order[i % name_order.len()]);
    'a: for &i in &order {
        for bit in 0..2 {
            if lits.len() > n_in {
                break 'a;
            }
            lits.push(ir.add_input(m, IN_NAMES[i], bit).unwrap());
        }
    }
    for &(is_xor, a, b, ca, cb) in ops {
        let x = Lit::from_raw(lits[a % lits.len()].raw() ^ u32::from(ca));
        let y = Lit::from_raw(lits[b % lits.len()].raw() ^ u32::from(cb));
        let l = if is_xor {
            ir.xor(m, x, y, None).unwrap()
        } else {
            ir.and(m, x, y, None).unwrap()
        };
        lits.push(l);
    }
    for (j, &(i, c)) in outs.iter().enumerate() {
        let l = Lit::from_raw(lits[i % lits.len()].raw() ^ u32::from(c));
        ir.add_output(m, OUT_NAMES[j % 2], u32::try_from(j / 2).unwrap(), l)
            .unwrap();
    }
    (ir, m)
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 64, .. ProptestConfig::default() })]

    #[test]
    fn bit_aig_round_trip(
        n_in in 1usize..=8,
        name_order in prop::collection::vec(any::<usize>(), 4),
        ops in prop::collection::vec((any::<bool>(), any::<usize>(), any::<usize>(), any::<bool>(), any::<bool>()), 0..24),
        outs in prop::collection::vec((any::<usize>(), any::<bool>()), 1..5),
        keys in prop::collection::vec(any::<usize>(), 1..8),
    ) {
        let (ir, m) = random_module(n_in, &name_order, &ops, &outs);
        verified(&ir);
        let aig = module_to_aig(&ir, m).unwrap();
        prop_assert!(aig.is_binary_order());
        let bytes = write(&aig, Format::Binary).unwrap();
        prop_assert_eq!(&read(&bytes, "t").unwrap(), &aig);
        let mut ir2 = BitIr::new();
        let (m2, notes) = aig_to_module(&read(&bytes, "t").unwrap(), &mut ir2, "top").unwrap();
        prop_assert_eq!(notes.len(), 0);
        verified(&ir2);
        assert_equivalent((&ir, m), (&ir2, m2));
        prop_assert_eq!(names(&ir, m, BitPortDir::In), names(&ir2, m2, BitPortDir::In));
        prop_assert_eq!(names(&ir, m, BitPortDir::Out), names(&ir2, m2, BitPortDir::Out));
        // The same through ASCII with the symbol lines in another order.
        let text = String::from_utf8(write(&aig, Format::Ascii).unwrap()).unwrap();
        let again = read(shuffled_symbols(&text, &keys).as_bytes(), "t").unwrap();
        prop_assert_eq!(&again, &aig);
        let mut ir3 = BitIr::new();
        let (m3, _) = aig_to_module(&again, &mut ir3, "top").unwrap();
        verified(&ir3);
        assert_equivalent((&ir, m), (&ir3, m3));
    }
}

#[test]
fn xor_exports_as_three_ands() {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let x = ir.xor(m, a, b, None).unwrap();
    ir.add_output(m, "y", 0, x).unwrap();
    ir.add_output(m, "z", 0, x.not()).unwrap();
    let aig = module_to_aig(&ir, m).unwrap();
    assert_eq!(aig.ands.len(), 3);
    assert_eq!(aig.inputs, vec![2, 4]);
    assert_eq!(aig.outputs.len(), 2);
    assert_eq!(aig.outputs[0] ^ 1, aig.outputs[1]);
    let sym: Vec<_> = aig.symbols.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(sym, ["a[0]", "b[0]", "y[0]", "z[0]"]);
    let mut ir2 = BitIr::new();
    let (m2, _) = aig_to_module(&aig, &mut ir2, "top").unwrap();
    assert_equivalent((&ir, m), (&ir2, m2));
    // A complemented stored operand of an xor converts too.
    let mut ir3 = BitIr::new();
    let m3 = ir3.add_module("top");
    let a3 = ir3.add_input(m3, "a", 0).unwrap();
    let b3 = ir3.add_input(m3, "b", 0).unwrap();
    let x3 = ir3.xor(m3, a3, b3, None).unwrap();
    ir3.add_output(m3, "y", 0, x3).unwrap();
    ir3.set_fanin(x3.node(), 0, a3.not()).unwrap();
    let aig3 = module_to_aig(&ir3, m3).unwrap();
    let mut ir4 = BitIr::new();
    let (m4, _) = aig_to_module(&aig3, &mut ir4, "top").unwrap();
    assert_equivalent((&ir3, m3), (&ir4, m4));
}

#[test]
fn sequential_module_not_convertible_is_bit0302() {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let clk = ir.add_input(m, "clk", 0).unwrap();
    let d = ir.add_input(m, "d", 0).unwrap();
    let spec = DffSpec {
        clk,
        d,
        en: None,
        async_ctrl: None,
        sync_ctrl: None,
    };
    let (_, q) = ir.dff(m, spec, "r", None).unwrap();
    ir.add_output(m, "q", 0, q).unwrap();
    assert_eq!(
        module_to_aig(&ir, m).unwrap_err().code().as_str(),
        "BIT0302"
    );
    for text in [TOGGLE, UNINIT, JUSTICE, ONE_BIT_COUNTER] {
        let mut ir = BitIr::new();
        let d = aig_to_module(&ok(text), &mut ir, "x").unwrap_err();
        assert_eq!(d.code().as_str(), "BIT0302", "{text}");
        assert_eq!(ir.modules().len(), 0);
    }
}

#[test]
fn missing_symbols_named_by_position_with_note() {
    let mut ir = BitIr::new();
    let (m, notes) = aig_to_module(&ok(AND_GATE), &mut ir, "g").unwrap();
    assert_eq!(
        names(&ir, m, BitPortDir::In),
        [("i0".to_owned(), 0), ("i1".to_owned(), 0)]
    );
    assert_eq!(names(&ir, m, BitPortDir::Out), [("o0".to_owned(), 0)]);
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].code().as_str(), "BIT0303");
    assert_eq!(notes[0].severity(), sc_api::diag::Severity::Note);
    assert_eq!(notes[0].payload["inputs"], 2);
    assert_eq!(notes[0].payload["outputs"], 1);
    verified(&ir);
    // Only one input has a symbol.
    let mut ir = BitIr::new();
    let a = ok("aag 3 2 0 1 1\n2\n4\n6\n6 2 4\ni1 b\no0 out[3]\n");
    let (m, notes) = aig_to_module(&a, &mut ir, "g").unwrap();
    assert_eq!(
        names(&ir, m, BitPortDir::In),
        [("i0".to_owned(), 0), ("b".to_owned(), 0)]
    );
    assert_eq!(names(&ir, m, BitPortDir::Out), [("out".to_owned(), 3)]);
    assert_eq!(notes[0].payload["inputs"], 1);
    assert_eq!(notes[0].payload["outputs"], 0);
    verified(&ir);
    // All named: no note.
    let mut ir = BitIr::new();
    let (_, notes) = aig_to_module(&ok(HALF_ADDER), &mut ir, "ha").unwrap();
    assert_eq!(notes.len(), 0);
}

#[test]
fn ports_follow_positions_unless_bits_would_descend() {
    let a = ok("aag 3 3 0 0 0\n2\n4\n6\ni0 b[0]\ni1 a[1]\ni2 a[0]\n");
    let mut ir = BitIr::new();
    let (m, _) = aig_to_module(&a, &mut ir, "p").unwrap();
    assert_eq!(
        names(&ir, m, BitPortDir::In),
        [
            ("b".to_owned(), 0),
            ("a".to_owned(), 0),
            ("a".to_owned(), 1)
        ]
    );
    verified(&ir);
    // A name without a bit is bit 0; a name with a leading zero in the bit keeps it.
    let a = ok("aag 2 2 0 0 0\n2\n4\ni0 plain\ni1 v[01]\n");
    let mut ir = BitIr::new();
    let (m, _) = aig_to_module(&a, &mut ir, "p").unwrap();
    assert_eq!(
        names(&ir, m, BitPortDir::In),
        [("plain".to_owned(), 0), ("v[01]".to_owned(), 0)]
    );
}

#[test]
fn many_unnamed_inputs_keep_their_positions() {
    let n = 13;
    let mut text = format!("aag {n} {n} 0 1 0\n");
    for k in 1..=n {
        writeln!(text, "{}", 2 * k).unwrap();
    }
    text.push_str("2\n");
    let mut ir = BitIr::new();
    let (m, notes) = aig_to_module(&ok(&text), &mut ir, "u").unwrap();
    let want: Vec<(String, u32)> = (0..n).map(|k| (format!("i{k}"), 0)).collect();
    assert_eq!(names(&ir, m, BitPortDir::In), want);
    assert_eq!(notes[0].payload["inputs"], 13);
    verified(&ir);
}

#[test]
fn fallback_names_do_not_collide_with_symbols() {
    // Input 0 has no symbol, input 1 is called `i0`.
    let a = ok("aag 2 2 0 0 0\n2\n4\ni1 i0\n");
    let mut ir = BitIr::new();
    let (m, notes) = aig_to_module(&a, &mut ir, "c").unwrap();
    assert_eq!(
        names(&ir, m, BitPortDir::In),
        [("i0_".to_owned(), 0), ("i0".to_owned(), 0)]
    );
    assert_eq!(notes[0].payload["inputs"], 1);
    verified(&ir);
}

#[test]
fn module_aig_module_keeps_port_order() {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let mut ins = Vec::new();
    for (n, b) in [("z", 0), ("z", 1), ("b", 0), ("y", 0), ("y", 1), ("y", 2)] {
        ins.push(ir.add_input(m, n, b).unwrap());
    }
    let x = ir.and(m, ins[0], ins[2], None).unwrap();
    ir.add_output(m, "r", 0, x).unwrap();
    ir.add_output(m, "k", 0, x.not()).unwrap();
    ir.add_output(m, "r", 1, ins[5]).unwrap();
    let aig = module_to_aig(&ir, m).unwrap();
    let mut ir2 = BitIr::new();
    let (m2, notes) = aig_to_module(&aig, &mut ir2, "top").unwrap();
    assert_eq!(notes.len(), 0);
    assert_eq!(
        names(&ir, m, BitPortDir::In),
        names(&ir2, m2, BitPortDir::In)
    );
    assert_eq!(
        names(&ir, m, BitPortDir::Out),
        names(&ir2, m2, BitPortDir::Out)
    );
}

fn refused_without_a_trace(a: &Aig, what: &str) {
    let mut ir = BitIr::new();
    let d = aig_to_module(a, &mut ir, "bad").unwrap_err();
    assert_eq!(d.code().as_str(), "BIT0302", "{what}");
    assert_eq!(ir.modules().len(), 0, "{what}");
    assert_eq!(ir.node_count(), 1, "{what}");
}

#[test]
fn aig_to_module_never_builds_wrong_logic() {
    let and = |lhs, rhs0, rhs1| AigAnd { lhs, rhs0, rhs1 };
    // An operand whose variable nobody defines.
    refused_without_a_trace(
        &Aig {
            max_var: 3,
            inputs: vec![2],
            outputs: vec![4],
            ands: vec![and(4, 6, 2)],
            ..Aig::default()
        },
        "undefined operand",
    );
    // A cycle among ANDs.
    refused_without_a_trace(
        &Aig {
            max_var: 2,
            outputs: vec![4],
            ands: vec![and(2, 4, 1), and(4, 2, 1)],
            ..Aig::default()
        },
        "cycle",
    );
    // An output whose variable is above I + A, in an AIG that looks like binary order.
    refused_without_a_trace(
        &Aig {
            max_var: 2,
            inputs: vec![2],
            outputs: vec![8],
            ands: vec![and(4, 2, 2)],
            ..Aig::default()
        },
        "variable above I + A",
    );
    // An AND that reads its own output.
    refused_without_a_trace(
        &Aig {
            max_var: 1,
            outputs: vec![2],
            ands: vec![and(2, 2, 1)],
            ..Aig::default()
        },
        "self loop",
    );
}

#[test]
fn duplicate_port_names_are_a_diagnostic() {
    let a = ok("aag 2 2 0 0 0\n2\n4\ni0 a[0]\ni1 a\n");
    let mut ir = BitIr::new();
    let d = aig_to_module(&a, &mut ir, "p").unwrap_err();
    assert_eq!(d.code().as_str(), "BIT0302");
    assert!(d.message.contains("a[0]"), "{}", d.message);
    assert_eq!(ir.modules().len(), 0);
    let a = ok("aag 2 1 0 2 1\n2\n4\n4\n4 2 2\no0 y\no1 y[0]\n");
    assert_eq!(
        aig_to_module(&a, &mut BitIr::new(), "p")
            .unwrap_err()
            .code()
            .as_str(),
        "BIT0302"
    );
}

#[test]
fn uncomplemented_xor_outputs_and_constants_convert() {
    let a = ok("aag 1 1 0 3 0\n2\n0\n1\n3\no0 f\no1 t\no2 n\n");
    let mut ir = BitIr::new();
    let (m, _) = aig_to_module(&a, &mut ir, "c").unwrap_or_else(|d| panic!("{d:?}"));
    verified(&ir);
    let back = module_to_aig(&ir, m).unwrap();
    assert_eq!(back.outputs.len(), 3);
}

#[test]
fn unused_input_ports_survive_a_round_trip() {
    let a = ok("aag 2 2 0 1 0\n2\n4\n2\ni0 a\ni1 unused\no0 o\n");
    let mut ir = BitIr::new();
    let (m, _) = aig_to_module(&a, &mut ir, "u").unwrap();
    let back = module_to_aig(&ir, m).unwrap();
    assert_eq!(back.inputs.len(), 2);
    assert!(back.symbols.iter().any(|s| s.name == "unused[0]"));
}

#[test]
fn write_refuses_a_comment_the_reader_would_refuse() {
    let mut a = ok(AND_GATE);
    a.comment = Some(b"no line feed".to_vec());
    let d = write(&a, Format::Ascii).unwrap_err();
    assert_eq!(d.code().as_str(), "BIT0305");
    assert!(d.message.contains("line feed"), "{}", d.message);
    a.comment = Some(b"fine\n".to_vec());
    assert!(write(&a, Format::Ascii).is_ok());
    a.comment = Some(Vec::new());
    assert!(write(&a, Format::Ascii).is_ok());
}

#[test]
fn duplicate_definitions_are_refused_before_anything_is_built() {
    let and = |lhs, rhs0, rhs1| AigAnd { lhs, rhs0, rhs1 };
    let cases = [
        (
            "repeated input",
            Aig {
                max_var: 1,
                inputs: vec![2, 2],
                outputs: vec![2],
                ..Aig::default()
            },
        ),
        (
            "an input and an AND of one variable",
            Aig {
                max_var: 1,
                inputs: vec![2],
                outputs: vec![2],
                ands: vec![and(2, 2, 2)],
                ..Aig::default()
            },
        ),
        (
            "two ANDs of one variable",
            Aig {
                max_var: 2,
                inputs: vec![2],
                outputs: vec![4],
                ands: vec![and(4, 2, 2), and(4, 2, 3)],
                ..Aig::default()
            },
        ),
        (
            "an odd input",
            Aig {
                max_var: 1,
                inputs: vec![3],
                outputs: vec![2],
                ..Aig::default()
            },
        ),
    ];
    for (what, a) in &cases {
        refused_without_a_trace(a, what);
    }
}

#[test]
fn every_written_row_shows_in_the_output() {
    let and = |lhs, rhs0, rhs1| AigAnd { lhs, rhs0, rhs1 };
    let sym = |kind, pos, name: &str| Symbol {
        kind,
        pos,
        name: name.to_owned(),
    };
    let aig = Aig {
        max_var: 5,
        inputs: vec![2],
        latches: vec![AigLatch {
            lit: 4,
            next: 10,
            reset: Reset::Uninit,
        }],
        outputs: vec![6],
        bad: vec![4],
        constraints: vec![3],
        justice: vec![vec![2], vec![4]],
        fairness: vec![2],
        ands: vec![and(6, 4, 2), and(8, 6, 2), and(10, 8, 4)],
        symbols: vec![
            sym(SymKind::Input, 0, "a"),
            sym(SymKind::Latch, 0, "q"),
            sym(SymKind::Output, 0, "y"),
            sym(SymKind::Bad, 0, "p"),
            sym(SymKind::Constraint, 0, "k"),
            sym(SymKind::Justice, 0, "j0n"),
            sym(SymKind::Justice, 1, "j1n"),
            sym(SymKind::Fairness, 0, "f"),
        ],
        comment: Some(b"note\n".to_vec()),
    };
    assert!(aig.is_binary_order());
    let ascii = write(&aig, Format::Ascii).unwrap();
    let binary = write(&aig, Format::Binary).unwrap();
    assert_eq!(read(&ascii, "t").unwrap(), aig);
    assert_eq!(read(&binary, "t").unwrap(), aig);
    let text = String::from_utf8(ascii.clone()).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    let fields: Vec<&str> = lines[0].split(' ').collect();
    let header = [5, 1, 1, 1, 3, 1, 1, 2, 1];
    let contains = |hay: &[u8], needle: &[u8]| hay.windows(needle.len()).any(|w| w == needle);
    for &(ctx, name) in WRITES {
        let shown = match name {
            "aag" => ascii.starts_with(b"aag "),
            "aig" => binary.starts_with(b"aig "),
            "M" | "I" | "L" | "O" | "A" | "B" | "C" | "J" | "F" => {
                let k = "MILOABCJF".find(name).unwrap();
                let bin: Vec<&[u8]> = binary.split(|&b| b == b' ').collect();
                fields[k + 1] == header[k].to_string()
                    && bin[k + 1].starts_with(header[k].to_string().as_bytes())
            }
            "input line" => lines[1] == "2",
            "latch line" | "latch reset" => lines[2] == "4 10 4" && contains(&binary, b"\n10 4\n"),
            "output" => lines[3] == "6",
            "bad" => lines[4] == "4",
            "constraint" => lines[5] == "3",
            "justice size" => lines[6] == "1" && lines[7] == "1",
            "justice literal" => lines[8] == "2" && lines[9] == "4",
            "fairness" => lines[10] == "2",
            "ASCII AND" => lines[11..14] == ["6 4 2", "8 6 2", "10 8 4"],
            "binary AND delta" => contains(&binary, b"\x02\x02\x02\x04\x02\x04"),
            "i" | "l" | "o" | "b" | "c" | "j" | "f" => {
                let sym = ["a", "q", "y", "p", "k", "j0n", "f"]["ilobcjf".find(name).unwrap()];
                let needle = format!("{name}0 {sym}\n");
                contains(&ascii, needle.as_bytes()) && contains(&binary, needle.as_bytes())
            }
            "comment section" => {
                ascii.ends_with(b"\nc\nnote\n") && binary.ends_with(b"\nc\nnote\n")
            }
            other => panic!("no check for the written row {ctx}: {other}"),
        };
        assert!(shown, "{ctx}: {name} does not show in the output");
        assert!(
            CONSTRUCTS
                .iter()
                .any(|c| c.context == ctx && c.name == name),
            "{ctx}: {name} is not a row"
        );
    }
}

// ---- optimisation jobs ----

/// A module with every kind of cut point and logic between them.
struct JobFixture {
    ir: BitIr,
    m: BModuleId,
    /// Inputs `a`, `b`, `c` and the flop output `q`.
    ins: [Lit; 4],
    /// `y = (a ^ b) & c` and `z = y ^ q`.
    outs: [Lit; 2],
    seq: SeqId,
    cell: CellId,
    inst: BInstId,
}

fn job_fixture() -> JobFixture {
    let mut ir = BitIr::new();
    let sub = ir.add_module("sub");
    let s_in = ir.add_input(sub, "x", 0).unwrap();
    ir.add_output(sub, "o", 0, s_in.not()).unwrap();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let c = ir.add_input(m, "c", 0).unwrap();
    let clk = ir.add_input(m, "clk", 0).unwrap();
    let (seq, q) = ir
        .dff(
            m,
            DffSpec {
                clk,
                d: Lit::FALSE,
                en: None,
                async_ctrl: None,
                sync_ctrl: None,
            },
            "q",
            None,
        )
        .unwrap();
    let x = ir.xor(m, a, b, None).unwrap();
    let y = ir.and(m, x, c, None).unwrap();
    let z = ir.xor(m, y, q, None).unwrap();
    ir.set_seq_data(seq, z).unwrap();
    let w = ir.and(m, z.not(), a, None).unwrap();
    let (cell, cout) = ir
        .fixed_cell(m, LibCellId::new(7), "u_cell", &[(0, y)], &[1], None)
        .unwrap();
    let (inst, iout) = ir.inst(m, sub, "u_sub", &[z]).unwrap();
    let t = ir.and(m, cout[0], iout[0], None).unwrap();
    ir.add_output(m, "w", 0, w).unwrap();
    ir.add_output(m, "y", 0, y).unwrap();
    ir.add_output(m, "t", 0, t).unwrap();
    JobFixture {
        ir,
        m,
        ins: [a, b, c, q],
        outs: [y, z],
        seq,
        cell,
        inst,
    }
}

fn job_of(f: &JobFixture, region: Option<DpRegionId>) -> JobSpec {
    JobSpec {
        module: f.m,
        region,
        inputs: f.ins.to_vec(),
        outputs: f.outs.to_vec(),
    }
}

#[test]
fn cut_points_listed() {
    let f = job_fixture();
    let ir = &f.ir;
    assert!(is_cut_point(ir, NodeId::new(0)), "the constant");
    for n in ir.nodes_of(f.m) {
        let want = match ir.node_kind(n) {
            NodeKind::And | NodeKind::Xor => false,
            NodeKind::Input
            | NodeKind::Dff
            | NodeKind::Latch
            | NodeKind::ClockGate
            | NodeKind::CellOut
            | NodeKind::InstOut => true,
            NodeKind::Const0 => unreachable!("node 0 belongs to no module"),
        };
        assert_eq!(is_cut_point(ir, n), want, "{n} is {:?}", ir.node_kind(n));
    }
    // One of each kind the fixture has: input, flop, fixed cell output, instance output.
    let kinds: Vec<NodeKind> = ir
        .nodes_of(f.m)
        .into_iter()
        .filter(|&n| is_cut_point(ir, n))
        .map(|n| ir.node_kind(n))
        .collect();
    for k in [
        NodeKind::Input,
        NodeKind::Dff,
        NodeKind::CellOut,
        NodeKind::InstOut,
    ] {
        assert!(kinds.contains(&k), "{k:?}");
    }
}

#[test]
fn export_job_shape_and_sidecar() {
    let f = job_fixture();
    let job = job_of(&f, Some(DpRegionId::new(3)));
    let (aig, side) = export_job(&f.ir, &job).unwrap();
    assert_eq!(aig.inputs, [2, 4, 6, 8]);
    assert_eq!(aig.outputs.len(), 2);
    // Two xors of three ANDs and one AND.
    assert_eq!(aig.ands.len(), 7);
    assert!(aig.is_binary_order());
    let join = |v: &[Lit]| {
        v.iter()
            .map(|l| l.raw().to_string())
            .collect::<Vec<_>>()
            .join(",")
    };
    let want = format!(
        "{{\"module\":\"top\",\"module_id\":{},\"region\":3,\"inputs\":[{}],\"outputs\":[{}]}}",
        f.m.raw(),
        join(&f.ins),
        join(&f.outs),
    );
    assert_eq!(String::from_utf8(side.clone()).unwrap(), want);
    assert_eq!(
        export_job(&f.ir, &job).unwrap(),
        (aig, side),
        "deterministic"
    );
    let none = export_job(&f.ir, &job_of(&f, None)).unwrap().1;
    assert!(String::from_utf8(none).unwrap().contains("\"region\":null"));
}

#[test]
fn export_job_refuses_unlisted_sources_and_repeats() {
    let f = job_fixture();
    // `c` is a source of the cone of `y` that is not an input of the job.
    let mut job = job_of(&f, None);
    job.inputs.remove(2);
    let d = export_job(&f.ir, &job).unwrap_err();
    assert_eq!(d.code().as_str(), "BIT0406");
    assert!(
        d.message.contains("not logic of the module"),
        "{}",
        d.message
    );
    // The same node twice, with opposite polarity.
    let mut job = job_of(&f, None);
    job.inputs[1] = job.inputs[0].not();
    let d = export_job(&f.ir, &job).unwrap_err();
    assert_eq!(d.code().as_str(), "BIT0406");
    assert!(d.message.contains("listed twice"), "{}", d.message);
    // The constant as an input.
    let mut job = job_of(&f, None);
    job.inputs[0] = Lit::TRUE;
    let d = export_job(&f.ir, &job).unwrap_err();
    assert_eq!(d.code().as_str(), "BIT0406");
    assert!(d.message.contains("the constant"), "{}", d.message);
    // A module that does not exist.
    let mut job = job_of(&f, None);
    job.module = BModuleId::new(99);
    assert_eq!(
        export_job(&f.ir, &job).unwrap_err().code().as_str(),
        "BIT0406"
    );
}

#[test]
fn splice_keeps_region_tag() {
    let mut f = job_fixture();
    let before = f.ir.node_count();
    let region = DpRegionId::new(2);
    let job = job_of(&f, Some(region));
    let (aig, _) = export_job(&f.ir, &job).unwrap();
    let stats = splice_job(&mut f.ir, &job, &aig).unwrap();
    assert_eq!(stats.added, 7);
    // The nodes of y (x: xor, y: and) and of z (xor): the old cone has 3 nodes.
    assert_eq!(stats.removed, 3);
    let fresh: Vec<NodeId> = (before..f.ir.node_count())
        .map(NodeId::new)
        .filter(|&n| f.ir.is_alive(n))
        .collect();
    assert_eq!(fresh.len(), 7);
    for n in fresh {
        assert_eq!(f.ir.node_dp_region(n), Some(region), "{n}");
    }
    for n in 0..before {
        assert_eq!(f.ir.node_dp_region(NodeId::new(n)), None, "old node {n}");
    }
    let mut table = DpRegionTable::default();
    for _ in 0..3 {
        table.name.push(sc_core::id::NameId::new(0));
        table.alive.push(true);
    }
    let r = verify(&f.ir, &table);
    assert!(r.is_ok(), "{:?}", r.diags);
}

#[test]
fn splice_shape_mismatch_is_bit0401() {
    let mut f = job_fixture();
    let job = job_of(&f, None);
    let (good, _) = export_job(&f.ir, &job).unwrap();
    let snapshot = f.ir.clone();
    let mut check = |aig: &Aig, text: &str| {
        let d = splice_job(&mut f.ir, &job, aig).unwrap_err();
        assert_eq!(d.code().as_str(), "BIT0401", "{text}");
        assert!(d.message.contains(text), "{}", d.message);
        assert!(f.ir.content_eq(&snapshot), "{text}: the module changed");
    };
    let mut a = good.clone();
    a.outputs.pop();
    check(
        &a,
        "the job has 4 inputs and 2 outputs, the AIG has 4 and 1",
    );
    let mut a = good.clone();
    a.inputs.push(10);
    check(&a, "the AIG has 5 and 2");
    let mut a = good.clone();
    a.latches.push(AigLatch {
        lit: 100,
        next: 0,
        reset: Reset::Zero,
    });
    check(&a, "latch");
    let mut a = good.clone();
    a.outputs[0] = 2 * a.max_var + 4;
    check(&a, "undefined variable");
    // Two ANDs that read each other.
    let mut a = good;
    a.ands = vec![
        AigAnd {
            lhs: 12,
            rhs0: 14,
            rhs1: 2,
        },
        AigAnd {
            lhs: 14,
            rhs0: 12,
            rhs1: 2,
        },
    ];
    a.max_var = 7;
    a.outputs = vec![12, 14];
    check(&a, "cycle");
}

#[test]
fn splice_accepts_an_aig_out_of_binary_order() {
    let mut f = job_fixture();
    let job = job_of(&f, None);
    let (aig, _) = export_job(&f.ir, &job).unwrap();
    let mut shuffled = aig.clone();
    shuffled.ands.reverse();
    assert!(!shuffled.is_binary_order());
    let stats = splice_job(&mut f.ir, &job, &shuffled).unwrap();
    assert_eq!(stats.added, 7);
    verified(&f.ir);
}

#[test]
fn splice_never_touches_seq_cells_insts() {
    let mut f = job_fixture();
    // Output 0 of the job is the flop's own literal, a cut point; output 1 is a real function.
    let job = JobSpec {
        module: f.m,
        region: None,
        inputs: f.ins.to_vec(),
        outputs: vec![f.ins[3], f.outs[1]],
    };
    let (aig, _) = export_job(&f.ir, &job).unwrap();
    // A returned AIG that hands back another function for the cut point is refused.
    let snapshot = f.ir.clone();
    let mut bad = aig.clone();
    bad.outputs[0] = 0;
    let diag = splice_job(&mut f.ir, &job, &bad).unwrap_err();
    assert_eq!(diag.code().as_str(), "BIT0401");
    assert!(diag.message.contains("cut point"), "{}", diag.message);
    assert!(diag.message.contains("output 0"), "{}", diag.message);
    assert!(f.ir.content_eq(&snapshot));
    // The complement of it is another function too.
    let mut bad = aig.clone();
    bad.outputs[0] ^= 1;
    assert_eq!(
        splice_job(&mut f.ir, &job, &bad)
            .unwrap_err()
            .code()
            .as_str(),
        "BIT0401"
    );
    assert!(f.ir.content_eq(&snapshot));
    let rows = |ir: &BitIr, f: &JobFixture| {
        (
            ir.seq_info(f.seq),
            ir.cell_inputs(f.cell),
            ir.inst_inputs(f.inst),
            ir.cells_of(f.m),
            ir.insts_of(f.m),
            ir.nodes_of(f.m)
                .into_iter()
                .filter(|&n| is_cut_point(ir, n))
                .collect::<Vec<_>>(),
        )
    };
    let before = rows(&f.ir, &f);
    let q_users = |ir: &BitIr| {
        ir.nodes_of(f.m)
            .into_iter()
            .filter(|&n| {
                matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor)
                    && ir.fanins(n).iter().any(|l| l.node() == f.ins[3].node())
            })
            .count()
    };
    assert_eq!(q_users(&f.ir), 1);
    splice_job(&mut f.ir, &job, &aig).unwrap();
    let after = rows(&f.ir, &f);
    assert_eq!(before.3, after.3, "cells");
    assert_eq!(before.4, after.4, "instances");
    assert_eq!(before.5, after.5, "cut point nodes");
    assert_eq!(before.0.kind, after.0.kind);
    assert_eq!(before.0.clk, after.0.clk);
    for n in &after.5 {
        assert!(f.ir.is_alive(*n), "{n}");
    }
    // The new logic still reads the flop (two of the three ANDs of the xor): it was not
    // rewired to the constant.
    assert_eq!(q_users(&f.ir), 2);
    // The flop data and the instance input moved to the new logic and only there.
    assert_ne!(after.0.data, before.0.data);
    assert_ne!(after.2, before.2);
    assert_eq!(
        after.1, before.1,
        "the cell reads y, which the job did not change"
    );
    verified(&f.ir);
}

fn port_driver(f: &JobFixture, name: &str) -> Lit {
    f.ir.ports_of(f.m)
        .into_iter()
        .map(|p| f.ir.port_info(p))
        .find(|i| f.ir.str(i.name) == name)
        .map(|i| Lit::from_raw(i.driver))
        .unwrap()
}

#[test]
fn input_that_reads_an_output_is_bit0406() {
    let mut f = job_fixture();
    // `w = !z & a` reads the output `z`; as a job input it would make a loop.
    let w = port_driver(&f, "w");
    let mut job = job_of(&f, None);
    job.inputs.push(w);
    let diag = export_job(&f.ir, &job).unwrap_err();
    assert_eq!(diag.code().as_str(), "BIT0406");
    assert!(
        diag.message.contains("would make a loop"),
        "{}",
        diag.message
    );
    // The splice refuses it before it changes anything, with an AIG of the right shape.
    let (good, _) = export_job(&f.ir, &job_of(&f, None)).unwrap();
    let mut aig = good;
    aig.inputs.push(2 * (aig.max_var + 1));
    aig.max_var += 1;
    let snapshot = f.ir.clone();
    let diag = splice_job(&mut f.ir, &job, &aig).unwrap_err();
    assert_eq!(diag.code().as_str(), "BIT0406");
    assert!(
        diag.message.contains("would make a loop"),
        "{}",
        diag.message
    );
    assert!(f.ir.content_eq(&snapshot));
}

#[test]
fn splice_checks_literals_before_reading_them() {
    let mut f = job_fixture();
    let (aig, _) = export_job(&f.ir, &job_of(&f, None)).unwrap();
    let snapshot = f.ir.clone();
    let far = Lit::new(NodeId::new(f.ir.node_count() + 5), false);
    let mut job = job_of(&f, None);
    job.outputs[0] = far;
    let diag = splice_job(&mut f.ir, &job, &aig).unwrap_err();
    assert_eq!(diag.code().as_str(), "BIT0406");
    assert!(diag.message.contains("not live"), "{}", diag.message);
    let mut job = job_of(&f, None);
    job.inputs[0] = far;
    let diag = splice_job(&mut f.ir, &job, &aig).unwrap_err();
    assert_eq!(diag.code().as_str(), "BIT0406");
    assert!(f.ir.content_eq(&snapshot));
    let mut job = job_of(&f, None);
    job.outputs[1] = far;
    assert_eq!(
        export_job(&f.ir, &job).unwrap_err().code().as_str(),
        "BIT0406"
    );
}
