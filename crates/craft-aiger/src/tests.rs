//! Tests of the AIGER reader and writer.
#![allow(
    clippy::many_single_char_names,
    reason = "literals and ids read best as a, b, c, m, n"
)]

use std::fmt::Write as _;

use craft_api::diag::{Diagnostic, Location};
use proptest::prelude::*;

use crate::read::decode_varint;
use crate::write::encode_varint;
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
                    assert!(
                        start <= end && craft_api::diag::text_index(*end) <= len,
                        "{l:?} in {len}"
                    );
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

fn first_error(data: &[u8]) -> (String, u64, u64, String) {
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
fn carriage_return_inside_symbol_name_is_bit0212() {
    for input in [
        &b"aag 1 1 0 0 0\n2\ni0 a\rb\n"[..],
        &b"aag 1 1 0 0 0\n2\ni0 \rb\n"[..],
    ] {
        let diags = read(input, "test.aag").unwrap_err();
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].code().as_str(), "BIT0212", "{:?}", diags[0]);
        assert!(
            diags[0].message.contains("carriage return"),
            "{}",
            diags[0].message
        );
    }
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
fn a_last_line_c_without_a_line_feed_is_an_empty_comment() {
    // mockturtle ends its files so
    let a = ok("aag 0 0 0 0 0\nc");
    assert_eq!(a.comment, Some(Vec::new()));
    let a = ok("aag 1 1 0 1 0\n2\n2\nc");
    assert_eq!(a.comment, Some(Vec::new()));
    // only the line `c` itself: any other last line without a line feed is cut short
    assert_eq!(code_of(b"aag 1 1 0 1 0\n2\n2\ncc"), "BIT0210");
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
    // The same chain in ASCII, with the ANDs in reverse order, checks the cycle search.
    let mut text = format!("aag {} 1 0 1 {n}\n2\n{}\n", n + 1, 2 * (n + 1));
    for k in (1..=n).rev() {
        writeln!(text, "{} {} 2", 2 * (k + 1), 2 * k).unwrap();
    }
    let b = read(text.as_bytes(), "t").unwrap();
    assert_eq!(b.reencode().ands.len(), n as usize);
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

#[test]
fn binary_gate_deltas_of_two_and_three_bytes_are_read() {
    // 64 inputs: the gate 130 = 2 & 0 has the delta 130 - 2 = 128, coded 0x80 0x01, then the
    // delta 2 - 0 = 2.
    let mut f = b"aig 65 64 0 0 1\n".to_vec();
    f.extend([0x80, 0x01, 0x02]);
    let a = read(&f, "t.aig").unwrap();
    assert_eq!(
        a.ands,
        [AigAnd {
            lhs: 130,
            rhs0: 2,
            rhs1: 0
        }]
    );
    // The delta 16384 = 1 << 14 is the smallest of three bytes: `80 80 01`, with a middle byte
    // of zero payload. A chain of 8192 gates `x & x` (delta 2, delta 0) comes first, so that
    // the last gate 16388 = 4 & 2 has a lower operand 16384 below it.
    let mut f = b"aig 8194 1 0 0 8193\n".to_vec();
    for _ in 0..8192 {
        f.extend([0x02, 0x00]);
    }
    f.extend([0x80, 0x80, 0x01, 0x02]);
    let a = read(&f, "t.aig").unwrap();
    assert_eq!(a.ands.len(), 8193);
    assert_eq!(
        a.ands[8192],
        AigAnd {
            lhs: 16_388,
            rhs0: 4,
            rhs1: 2
        }
    );
}

#[test]
fn binary_file_with_many_inputs_and_no_gate_is_read() {
    let a = read(b"aig 100 100 0 1 0\n200\n", "t.aig").unwrap();
    assert_eq!((a.inputs.len(), a.outputs.len()), (100, 1));
}

/// The levels are the gates on the longest path to an output or a next-state literal.
#[test]
fn levels_are_the_gates_on_the_longest_path() {
    assert_eq!(ok(AND_GATE).levels(), 1);
    assert_eq!(ok(TOGGLE).levels(), 0);
    assert_eq!(ok("aag 0 0 0 0 0\n").levels(), 0);
    // Gates 12 and 14 are level 1, 10 is level 2, 8 (the next state of the latch) level 3.
    assert_eq!(ok(ENABLE_TOGGLE).levels(), 3);
    // The half adder: both outputs are one gate (the sum is an AND of two ANDs: level 2).
    assert_eq!(ok(HALF_ADDER).levels(), 2);
}
