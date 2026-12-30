//! Tests of the model IR: declared names, the verifier, the blaster dispatch and the rules.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "test code: a failed unwrap is the failure, and the builders use short names"
)]

use std::collections::BTreeMap;

use sc_api::diag::Diagnostic;
use sc_equiv_model::aig::AigBuilder;
use sc_equiv_model::blast::{self, Encoding, OpClass, Refusal, XLit};
use sc_equiv_model::codes::{
    EQV0301, EQV0302, EQV0303, EQV0304, EQV0305, EQV0306, EQV0307, EQV0308, EQV0309, EQV0310,
};
use sc_equiv_model::ir::net_inst_name;
use sc_equiv_model::ir::{
    Base, Bit4, Bits4, ClockGate, Conn, DeclName, Dir, Edge, Inst, InstTarget, Latch, Level, Model,
    Module, ModuleId, NamePiece, Node, Op, Port, Reg, RegName, SelectForm, Selector, Sig, SigId,
};
use sc_equiv_model::rules::Rules;
use sc_equiv_model::verify::verify;

fn dn(s: &str) -> DeclName {
    DeclName::parse(s).unwrap()
}

fn rn(s: &str) -> RegName {
    RegName::parse(s).unwrap()
}

fn bits(n: &DeclName, w: u64) -> Vec<String> {
    (0..w).map(|i| n.bit(i)).collect()
}

fn rbits(n: &RegName, w: u64) -> Vec<String> {
    (0..w).map(|i| n.bit(i)).collect()
}

// ---- declared names -------------------------------------------------------------------------

#[test]
fn decl_name_bit_descending() {
    let n = dn("q[7:0]");
    assert_eq!(n.width(), Some(8));
    assert_eq!(n.bit(0), "q[0]");
    assert_eq!(n.bit(7), "q[7]");
    // A one-bit variable has no selector and is its own label.
    assert_eq!(dn("q").width(), Some(1));
    assert_eq!(dn("q").bit(0), "q");
    // A single index names one bit.
    assert_eq!(dn("mem[3]").bit(0), "mem[3]");
}

#[test]
fn decl_name_bit_ascending() {
    let n = dn("q[0:7]");
    assert_eq!(n.bit(0), "q[7]");
    assert_eq!(n.bit(7), "q[0]");
}

#[test]
fn decl_name_bit_offset_range() {
    // Format page table: `logic [7:0] q` bits 7 to 4 is `q[7:4]`.
    assert_eq!(bits(&dn("q[7:4]"), 4), ["q[4]", "q[5]", "q[6]", "q[7]"]);
    // `logic [0:7] q`, the lowest four bits: bit 0 is `q[7]`.
    assert_eq!(bits(&dn("q[4:7]"), 4), ["q[7]", "q[6]", "q[5]", "q[4]"]);
    // `logic [0:7] q`, the highest four bits.
    assert_eq!(bits(&dn("q[0:3]"), 4), ["q[3]", "q[2]", "q[1]", "q[0]"]);
    // `logic [11:4] q`: all eight bits.
    assert_eq!(
        bits(&dn("q[11:4]"), 8),
        [
            "q[4]", "q[5]", "q[6]", "q[7]", "q[8]", "q[9]", "q[10]", "q[11]"
        ]
    );
    // Negative indexes.
    assert_eq!(bits(&dn("q[-3:-5]"), 3), ["q[-5]", "q[-4]", "q[-3]"]);
}

#[test]
fn decl_name_multi_piece_multi_selector() {
    // Pieces before the last carry single indexes and are kept as written.
    let n = dn("g[1].h[0].c[3:2]");
    assert_eq!(n.pieces.len(), 3);
    assert_eq!(n.pieces[0].prefix, "g");
    assert_eq!(n.pieces[0].selectors, [Selector::Index(1)]);
    assert_eq!(n.pieces[2].selectors, [Selector::Range { msb: 3, lsb: 2 }]);
    assert_eq!(bits(&n, 2), ["g[1].h[0].c[2]", "g[1].h[0].c[3]"]);
    // Several selectors on the last piece: an unpacked array of vectors.
    let n = dn("bus[2].mem[3][7:0]");
    assert_eq!(n.width(), Some(8));
    assert_eq!(n.bit(0), "bus[2].mem[3][0]");
    assert_eq!(n.bit(7), "bus[2].mem[3][7]");
    // Hierarchy of struct members.
    assert_eq!(dn("s.f[3:0]").bit(3), "s.f[3]");
}

#[test]
fn reg_name_list_bit_order() {
    // Format page table rows.
    assert_eq!(rbits(&rn("s.g,s.f[3:2]"), 3), ["s.f[2]", "s.f[3]", "s.g"]);
    assert_eq!(
        rbits(&rn("m[1][1:0],m[0][7:6]"), 4),
        ["m[0][6]", "m[0][7]", "m[1][0]", "m[1][1]"]
    );
    let n = rn("ents[0].valid,ents[0].tag[3:0]");
    assert_eq!(n.width(), Some(5));
    assert_eq!(
        rbits(&n, 5),
        [
            "ents[0].tag[0]",
            "ents[0].tag[1]",
            "ents[0].tag[2]",
            "ents[0].tag[3]",
            "ents[0].valid"
        ]
    );
    // The first item holds the most significant bits.
    assert_eq!(n.try_bit(4).as_deref(), Some("ents[0].valid"));
    assert_eq!(n.try_bit(5), None);
    assert_eq!(n.to_string(), "ents[0].valid,ents[0].tag[3:0]");
    assert_eq!(rn("q").bit(0), "q");
}

/// The register name the RTL mapping gives a packed struct register: one item per member,
/// each under the head piece with the range of the whole vector (`dcsr_q[31:0].cause[8:6]`).
fn struct_reg(head: &str, range: (i64, i64), members: &[(&str, Option<(i64, i64)>)]) -> RegName {
    let piece = |prefix: &str, selectors: Vec<Selector>| NamePiece {
        prefix: prefix.to_owned(),
        selectors,
        written: None,
    };
    let r = |(msb, lsb): (i64, i64)| Selector::Range { msb, lsb };
    RegName(
        members
            .iter()
            .map(|(m, sel)| {
                DeclName::from_pieces(vec![
                    piece(head, vec![r(range)]),
                    piece(m, sel.map(r).into_iter().collect()),
                ])
            })
            .collect(),
    )
}

#[test]
fn flat_bit_of_a_packed_struct_register() {
    // The low bits of `Dcsr_t` of cv32e40p: `cause[8:6]`, `zero0`, `mprven`, `nmip`, `step`,
    // `prv[1:0]`.
    let n = struct_reg(
        "dcsr_q",
        (8, 0),
        &[
            ("cause", Some((8, 6))),
            ("zero0", None),
            ("mprven", None),
            ("nmip", None),
            ("step", None),
            ("prv", Some((1, 0))),
        ],
    );
    assert_eq!(n.width(), Some(9));
    assert_eq!(n.bit(2), "dcsr_q[8:0].step");
    assert_eq!(n.flat_bit(2).as_deref(), Some("dcsr_q[2]"));
    assert_eq!(n.bit(6), "dcsr_q[8:0].cause[6]");
    assert_eq!(n.flat_bit(6).as_deref(), Some("dcsr_q[6]"));
    assert_eq!(n.flat_bit(0).as_deref(), Some("dcsr_q[0]"));
    assert_eq!(n.flat_bit(9), None);
    // An ascending range counts from its second index.
    let up = struct_reg("s", (0, 2), &[("a", None), ("b", Some((1, 0)))]);
    assert_eq!(up.flat_bit(0).as_deref(), Some("s[2]"));
    assert_eq!(up.flat_bit(2).as_deref(), Some("s[0]"));
    // A struct of one member is one item and still takes the struct path.
    let one = struct_reg("t", (3, 0), &[("a", Some((3, 0)))]);
    assert_eq!(one.flat_bit(1).as_deref(), Some("t[1]"));
    // A variable of a generate block.
    let mut inner = struct_reg("s_q", (2, 0), &[("a", None), ("b", Some((1, 0)))]);
    for d in &mut inner.0 {
        let mut pieces = rn("gen_b").0.remove(0).pieces;
        pieces.append(&mut d.pieces);
        *d = DeclName::from_pieces(pieces);
    }
    assert_eq!(inner.flat_bit(1).as_deref(), Some("gen_b.s_q[1]"));
    assert_eq!(inner.flat_bit(2).as_deref(), Some("gen_b.s_q[2]"));
    // A head range that is not the whole register, a plain vector, members under an element.
    assert_eq!(struct_reg("s", (2, 0), &[("a", None)]).flat_bit(0), None);
    assert_eq!(rn("q[3:0]").flat_bit(1), None);
    assert_eq!(rn("ents[0].valid,ents[0].tag[3:0]").flat_bit(0), None);
}

/// The names of all bits at once are those of one bit at a time, for each form of a name.
#[test]
fn the_names_of_all_bits_are_the_names_of_each_bit() {
    let rows = |n: u32| -> String {
        let item = |k: u32| format!("mem[{k}][2:0]");
        (0..n).rev().map(item).collect::<Vec<_>>().join(",")
    };
    let member = |n: i64| -> RegName {
        let fields = [("a", None), ("b", Some((1, 0))), ("c", None)];
        struct_reg("s", (3 + n, n), &fields)
    };
    let mut names = vec![member(0), member(1), rn(&rows(5))];
    let texts = [
        "q",
        "q[3:0]",
        "q[0:3]",
        "q[1][3:0]",
        "mem_q[2:0][3:0]",
        "a,b[1:0],c[3]",
        "u.q[1:0],u.p[2]",
    ];
    names.extend(texts.into_iter().map(rn));
    let whole = names.clone();
    // Runs of a variable, which keep the names of their bits in the vector.
    for n in &whole {
        let w = n.width().unwrap();
        for lo in 0..w {
            names.extend((lo + 1..=w).map(|hi| n.part(lo, hi)));
        }
    }
    let (mut flat, mut open) = (0, 0);
    for n in &names {
        let w = n.width().unwrap();
        let bits: Vec<String> = (0..w).map(|i| n.bit(i)).collect();
        assert_eq!(n.bit_names(), Some(bits), "{n}");
        let vector: Vec<Option<String>> = (0..w).map(|i| n.flat_bit(i)).collect();
        flat += vector.iter().flatten().count();
        open += vector.iter().filter(|v| v.is_none()).count();
        assert_eq!(n.flat_names(), vector, "{n}");
    }
    assert!(flat > 100 && open > 100, "{flat} {open}");
}

/// A register of two or more packed ranges: synthesis names its flops by the one flat bit of
/// the vector (`mem_q_reg[822]`), the golden model by one index per range (`mem_q[1][381]`).
#[test]
fn flat_bit_of_a_register_of_packed_ranges() {
    let n = rn("mem_q[7:0][440:0]");
    assert_eq!(n.width(), Some(8 * 441));
    // The rightmost range is the least significant: bit 822 is element 1, bit 381 of it.
    assert_eq!(n.bit(822), "mem_q[1][381]");
    assert_eq!(n.flat_bit(822).as_deref(), Some("mem_q[822]"));
    assert_eq!(n.bit(0), "mem_q[0][0]");
    assert_eq!(n.flat_bit(0).as_deref(), Some("mem_q[0]"));
    assert_eq!(n.bit(8 * 441 - 1), "mem_q[7][440]");
    assert_eq!(n.flat_bit(8 * 441 - 1).as_deref(), Some("mem_q[3527]"));
    assert_eq!(n.flat_bit(8 * 441), None);
    // A leading `[0:0]` range.
    let n = rn("issue_q[0:0][471:0]");
    assert_eq!(n.bit(300), "issue_q[0][300]");
    assert_eq!(n.flat_bit(300).as_deref(), Some("issue_q[300]"));
    // Ascending ranges: bit 0 is the last position of each range, the flop index still counts
    // from the least significant end.
    let n = rn("a[0:3][0:4]");
    assert_eq!(n.bit(0), "a[3][4]");
    assert_eq!(n.flat_bit(0).as_deref(), Some("a[0]"));
    assert_eq!(n.bit(7), "a[2][2]");
    assert_eq!(n.flat_bit(7).as_deref(), Some("a[7]"));
    // Mixed directions.
    let n = rn("a[3:0][0:4]");
    assert_eq!(n.bit(6), "a[1][3]");
    assert_eq!(n.flat_bit(6).as_deref(), Some("a[6]"));
    // Leading unpacked element indexes stay.
    let n = rn("btb_q[3][1][33:0][1:0]");
    assert_eq!(n.flat_bit(5).as_deref(), Some("btb_q[3][1][5]"));
    // A path in front of the last piece stays.
    assert_eq!(
        rn("u.mem_q[1:0][3:0]").flat_bit(5).as_deref(),
        Some("u.mem_q[5]")
    );
    // Not an alias: one range, an index in the last place, a range before an index, a list.
    assert_eq!(rn("q[7:0]").flat_bit(1), None);
    assert_eq!(rn("btb_q[3][1][33]").flat_bit(0), None);
    assert_eq!(rn("a[1:0][3]").flat_bit(0), None);
    assert_eq!(rn("a[1:0][3:0],b[1:0][3:0]").flat_bit(0), None);
}

/// One element of an unpacked array with one packed range: synthesis drops the element index
/// (`out_pipe_result_q_reg[63]`), the golden model keeps it (`out_pipe_result_q[1][63]`).
#[test]
fn flat_bit_of_one_element_of_an_unpacked_array() {
    let n = rn("out_pipe_result_q[1][63:0]");
    assert_eq!(n.bit(63), "out_pipe_result_q[1][63]");
    assert_eq!(n.flat_bit(63).as_deref(), Some("out_pipe_result_q[63]"));
    assert_eq!(n.flat_bit(0).as_deref(), Some("out_pipe_result_q[0]"));
    assert_eq!(n.flat_bit(64), None);
    // Several leading elements, a path, an ascending range.
    assert_eq!(rn("u.q[2][1][7:0]").flat_bit(3).as_deref(), Some("u.q[3]"));
    assert_eq!(rn("a[0][0:3]").bit(0), "a[0][3]");
    assert_eq!(rn("a[0][0:3]").flat_bit(0).as_deref(), Some("a[3]"));
    // A single struct member that ends in an index and a range keeps the struct name.
    let one = RegName(vec![DeclName::from_pieces(vec![
        NamePiece {
            prefix: "s".to_owned(),
            selectors: vec![Selector::Range { msb: 3, lsb: 0 }],
            written: None,
        },
        NamePiece {
            prefix: "a".to_owned(),
            selectors: vec![Selector::Index(1), Selector::Range { msb: 3, lsb: 0 }],
            written: None,
        },
    ])]);
    assert_eq!(one.width(), Some(4));
    assert_eq!(one.flat_bit(2).as_deref(), Some("s[2]"));
    // No alias: a plain range, a scalar element.
    assert_eq!(rn("q[63:0]").flat_bit(1), None);
    assert_eq!(rn("q[1]").flat_bit(0), None);
}

/// The bits of a run of one element, named one by one by the mapping, join into one range item
/// that the element alias reads; directions and breaks are kept.
#[test]
fn single_bit_items_of_one_range_join_into_a_range_item() {
    let items = |names: &[&str]| names.iter().map(|n| dn(n)).collect::<Vec<_>>();
    let join = |names: &[&str]| RegName(DeclName::join_runs(items(names)));
    let down = join(&["q[1][3]", "q[1][2]", "q[1][1]", "q[1][0]"]);
    assert_eq!(down.to_string(), "q[1][3:0]");
    assert_eq!(down.flat_bit(2).as_deref(), Some("q[2]"));
    let up = join(&["q[1][0]", "q[1][1]", "q[1][2]"]);
    assert_eq!(up.to_string(), "q[1][0:2]");
    assert_eq!(up.bit(0), "q[1][2]");
    assert_eq!(up.flat_bit(0).as_deref(), Some("q[2]"));
    // A change of direction, another element or another name starts a new item.
    assert_eq!(
        join(&["q[1][1]", "q[1][0]", "q[1][1]"]).to_string(),
        "q[1][1:0],q[1][1]"
    );
    assert_eq!(join(&["q[1][1]", "q[2][0]"]).to_string(), "q[1][1],q[2][0]");
    assert_eq!(join(&["q[1][1]", "r[1][0]"]).to_string(), "q[1][1],r[1][0]");
    assert_eq!(join(&["q[1][3]", "q[1][1]"]).to_string(), "q[1][3],q[1][1]");
    // The labels of the bits stay.
    let w = join(&["u.s.c[3]", "u.s.c[2]"]);
    assert_eq!(w.to_string(), "u.s.c[3:2]");
    assert_eq!(w.bit(1), "u.s.c[3]");
    // A list that is not a run has no alias, as before.
    assert_eq!(join(&["q[1][3]", "q[1][1]"]).flat_bit(0), None);
}

/// A part of a variable names its bits by the vector index of the whole variable, whatever
/// element the run is, whatever the direction of the ranges, and with a gap of unwritten bits.
#[test]
fn a_part_of_a_variable_has_the_vector_names_of_the_whole() {
    let q = rn("q[2:0][3:0]");
    // The highest element: bits 11 to 8, not 3 to 0.
    let hi = q.part(8, 12);
    assert_eq!(hi.to_string(), "q[2][3:0]");
    assert_eq!(hi.bit(3), "q[2][3]");
    assert_eq!(hi.flat_bit(3).as_deref(), Some("q[11]"));
    assert_eq!(hi.flat_bit(0).as_deref(), Some("q[8]"));
    // Two elements: each item keeps its own names.
    let lo = q.part(0, 8);
    assert_eq!(lo.to_string(), "q[1][3:0],q[0][3:0]");
    assert_eq!(lo.flat_bit(7).as_deref(), Some("q[7]"));
    assert_eq!(lo.flat_bit(4).as_deref(), Some("q[4]"));
    assert_eq!(lo.flat_bit(0).as_deref(), Some("q[0]"));
    // A run inside an element, and one that straddles two.
    assert_eq!(q.part(5, 7).flat_bit(1).as_deref(), Some("q[6]"));
    let mid = q.part(2, 6);
    assert_eq!(mid.flat_bit(3).as_deref(), Some("q[5]"));
    assert_eq!(mid.flat_bit(0).as_deref(), Some("q[2]"));
    // An ascending outer range: element 1 is the least significant.
    let up = rn("r[0:1][1:0]");
    assert_eq!(up.part(0, 2).to_string(), "r[1][1:0]");
    assert_eq!(up.part(0, 2).flat_bit(1).as_deref(), Some("r[1]"));
    assert_eq!(up.part(2, 4).to_string(), "r[0][1:0]");
    assert_eq!(up.part(2, 4).flat_bit(1).as_deref(), Some("r[3]"));
    // A bit outside the width gives no name at all.
    assert_eq!(q.part(10, 13), RegName(Vec::new()));
}

/// A run of the members of a packed struct keeps the names of the members and the vector names of
/// the bits: a register that is one member of a variable whose other members are combinational.
#[test]
fn part_of_a_packed_struct_names_its_members_and_its_vector_bits() {
    let n = struct_reg(
        "f",
        (6, 0),
        &[("start", None), ("evt", Some((3, 0))), ("sw", Some((1, 0)))],
    );
    let start = n.part(6, 7);
    assert_eq!(start.to_string(), "f[6:0].start");
    assert_eq!(start.bit(0), "f[6:0].start");
    assert_eq!(start.flat_bit(0).as_deref(), Some("f[6]"));
    // A run over the end of a member is one item for each member.
    let run = n.part(1, 5);
    assert_eq!(run.to_string(), "f[6:0].evt[2:0],f[6:0].sw[1]");
    assert_eq!(run.bit(0), "f[6:0].sw[1]");
    assert_eq!(run.flat_bit(0).as_deref(), Some("f[1]"));
    assert_eq!(run.bit(3), "f[6:0].evt[2]");
    assert_eq!(run.flat_bit(3).as_deref(), Some("f[4]"));
    assert_eq!(n.part(6, 8), RegName(Vec::new()));
}

#[test]
fn decl_name_escaped_round_trip() {
    // `a\,b[3:0]` is one item with the identifier `a\,b` and one selector.
    let n = dn("a\\,b[1:0]");
    assert_eq!(n.pieces.len(), 1);
    assert_eq!(n.pieces[0].prefix, "a\\,b");
    assert_eq!(bits(&n, 2), ["a\\,b[0]", "a\\,b[1]"]);
    // `foo\[3\]` is a one-bit item whose identifier is `foo[3]`.
    let n = dn("foo\\[3\\]");
    assert_eq!(n.width(), Some(1));
    assert_eq!(n.bit(0), "foo\\[3\\]");
    for text in [
        "a\\,b[1:0]",
        "foo\\[3\\]",
        "blk\\.c[3:0]",
        "a\\\\b",
        "a\\",
        "genblk3[1].c[3:0]",
        "$b0_274.c[3:0]",
        "c$redefined1[3:0]",
        "x[-3:-5][0:7]",
    ] {
        let parsed = dn(text);
        assert_eq!(parsed.to_string(), text, "display of {text}");
        assert_eq!(DeclName::parse(&parsed.to_string()).unwrap(), parsed);
    }
    // An escaped comma does not split a list; an unescaped one does.
    let list = rn("a\\,b[1:0],c");
    assert_eq!(list.0.len(), 2);
    assert_eq!(list.to_string(), "a\\,b[1:0],c");
    assert_eq!(dn("blk\\.c[3:0]").pieces.len(), 1);
    // A trailing backslash that quotes nothing belongs to the identifier.
    assert_eq!(dn("a\\").pieces[0].prefix, "a\\");
    // A piece is written back as read; the labels of the last piece are computed from the
    // numbers (`007` is 7).
    assert_eq!(dn("q[007:0]").to_string(), "q[007:0]");
    assert_eq!(dn("q[007:0]").bit(7), "q[7]");
}

#[test]
fn decl_name_2d_bit_order() {
    // `logic [3:0][7:0] m`: bit 0 is m[0][0], bit 8 is m[1][0], the last bit is m[3][7].
    let n = dn("m[3:0][7:0]");
    assert_eq!(n.width(), Some(32));
    assert_eq!(n.bit(0), "m[0][0]");
    assert_eq!(n.bit(7), "m[0][7]");
    assert_eq!(n.bit(8), "m[1][0]");
    assert_eq!(n.bit(31), "m[3][7]");
    // Ascending dimensions: the first selector still changes slowest, from its first index.
    let n = dn("m[0:1][3:0]");
    assert_eq!(n.bit(0), "m[1][0]");
    assert_eq!(n.bit(3), "m[1][3]");
    assert_eq!(n.bit(4), "m[0][0]");
    assert_eq!(n.bit(7), "m[0][3]");
    // Mixed directions.
    let n = dn("m[0:1][0:3]");
    assert_eq!(n.bit(0), "m[1][3]");
    assert_eq!(n.bit(7), "m[0][0]");
}

#[test]
fn decl_name_refusals_name_the_position() {
    let err = |s: &str| DeclName::parse(s).unwrap_err();
    assert_eq!(err("").message, "empty name");
    let e = err("a..b");
    assert_eq!((e.pos, e.message.as_str()), (2, "empty identifier"));
    assert_eq!(err(".a").pos, 0);
    assert_eq!(err("a.").message, "empty identifier");
    assert_eq!(err("q[3").message, "expected `]` or `:`");
    assert_eq!(err("q[x]").message, "expected a decimal number");
    assert_eq!(err("q[3:]").message, "expected a decimal number");
    assert_eq!(err("q[]").message, "expected a decimal number");
    assert_eq!(err("q[3:2:1]").message, "expected `]`");
    assert_eq!(err("q[3]x").message, "unexpected `x`");
    assert_eq!(err("q]").message, "unexpected `]`");
    assert_eq!(
        err("q[9223372036854775808]").message,
        "number does not fit a signed 64-bit integer"
    );
    assert!(
        err("a[1:0].b")
            .message
            .contains("not the last piece of its item")
    );
    assert_eq!(
        err("a,b").message,
        "a comma list is a register name, not one item"
    );
    assert_eq!(
        RegName::parse("a,").unwrap_err().message,
        "empty identifier"
    );
    assert_eq!(RegName::parse("").unwrap_err().message, "empty name");
    assert_eq!(RegName::parse(",a").unwrap_err().pos, 0);
    // i64 extremes fit.
    let n = dn("q[9223372036854775807:9223372036854775806]");
    assert_eq!(n.bit(0), "q[9223372036854775806]");
    // A width that overflows 64 bits has no bit names.
    let wide = dn("q[9223372036854775807:-9223372036854775808][1:0]");
    assert_eq!(wide.width(), None);
    assert_eq!(wide.try_bit(0), None);
}

#[test]
#[should_panic(expected = "outside the Some(8) bits of `q[7:0]`")]
fn decl_name_bit_out_of_range_panics_with_the_name() {
    let _ = dn("q[7:0]").bit(8);
}

// ---- model building -------------------------------------------------------------------------

struct B(Module);

impl B {
    fn new(name: &str) -> B {
        B(Module {
            name: name.to_owned(),
            ports: vec![],
            sigs: vec![],
            nodes: vec![],
            regs: vec![],
            latches: vec![],
            clock_gates: vec![],
            insts: vec![],
        })
    }
    fn sig(&mut self, width: u32) -> SigId {
        self.0.sigs.push(Sig { width, name: None });
        SigId(u32::try_from(self.0.sigs.len() - 1).unwrap())
    }
    fn input(&mut self, name: &str, width: u32) -> SigId {
        let sig = self.sig(width);
        self.0.ports.push(Port {
            name: dn(name),
            dir: Dir::In,
            sig,
        });
        sig
    }
    fn output(&mut self, name: &str, sig: SigId) {
        self.0.ports.push(Port {
            name: dn(name),
            dir: Dir::Out,
            sig,
        });
    }
    fn node(&mut self, op: Op, args: &[SigId], out: SigId) {
        self.0.nodes.push(Node {
            op,
            args: args.to_vec(),
            out,
        });
    }
    fn reg(&mut self, clk: SigId, d: SigId, q: SigId) {
        self.0.regs.push(Reg {
            name: RegName(vec![]),
            clk,
            edge: Edge::Pos,
            d,
            en: None,
            sync_rst: None,
            async_rst: None,
            init: None,
            q,
        });
    }
}

fn model(modules: Vec<Module>) -> Model {
    Model {
        modules,
        top: ModuleId(0),
        wires: std::collections::BTreeMap::new(),
    }
}

fn single(d: &[Diagnostic]) -> &Diagnostic {
    assert_eq!(d.len(), 1, "{d:#?}");
    &d[0]
}

fn err(m: &Model) -> Vec<Diagnostic> {
    verify(m).unwrap_err()
}

#[test]
fn verify_accepts_a_good_model() {
    let mut b = B::new("top");
    let clk = b.input("clk", 1);
    let a = b.input("a", 8);
    let c = b.input("c", 8);
    let sum = b.sig(8);
    let q = b.sig(8);
    b.node(Op::Add, &[a, c], sum);
    b.reg(clk, sum, q);
    b.output("q", q);
    assert_eq!(verify(&model(vec![b.0])), Ok(()));
}

#[test]
fn verify_width_mismatch_is_eqv0301() {
    let mut b = B::new("top");
    let a = b.input("a", 8);
    let c = b.input("c", 4);
    let y = b.sig(8);
    b.node(Op::And, &[a, c], y);
    b.output("y", y);
    let d = err(&model(vec![b.0]));
    let d = single(&d);
    assert_eq!(d.code(), &EQV0301);
    assert_eq!(
        d.message,
        "module `top`: node 0 (And) has operand widths 8 and 4, which must be equal"
    );
}

#[test]
fn verify_result_and_register_widths_are_eqv0301() {
    let mut b = B::new("top");
    let a = b.input("a", 8);
    let y = b.sig(7);
    b.node(Op::Not, &[a], y);
    let clk = b.input("clk", 1);
    let q = b.sig(8);
    b.reg(clk, y, q);
    b.output("q", q);
    let d = err(&model(vec![b.0]));
    assert_eq!(d.len(), 2, "{d:#?}");
    assert_eq!(d[0].code(), &EQV0301);
    assert_eq!(
        d[0].message,
        "module `top`: node 0 (Not) has result width 7, but the op gives 8"
    );
    assert_eq!(d[1].code(), &EQV0301);
    assert_eq!(
        d[1].message,
        "module `top`: register 0 data has width 7, but it must be 8"
    );
}

#[test]
fn verify_op_shapes_are_checked() {
    let cases: Vec<(Op, Vec<u32>, u32, &str)> = vec![
        (
            Op::Concat,
            vec![3, 4],
            8,
            "has result width 8, but the op gives 7",
        ),
        (
            Op::Repl(3),
            vec![2],
            5,
            "has result width 5, but the op gives 6",
        ),
        (
            Op::Slice { lo: 6, width: 4 },
            vec![8],
            4,
            "reads bits 6 +: 4 of an operand of width 8",
        ),
        (
            Op::Ext {
                signed: true,
                width: 4,
            },
            vec![8],
            4,
            "extends an operand of width 8 to the smaller width 4",
        ),
        (
            Op::Mux {
                form: SelectForm::Cond,
            },
            vec![1, 8, 4],
            8,
            "has branch widths 8 and 4, which must be equal",
        ),
        (
            Op::RedXor,
            vec![8],
            2,
            "has result width 2, but the op gives 1",
        ),
        (
            Op::Eq,
            vec![8, 4],
            1,
            "has operand widths 8 and 4, which must be equal",
        ),
        (
            Op::Shl,
            vec![8, 3],
            7,
            "has result width 7, but the op gives 8",
        ),
        (
            Op::Const(Bits4::from_u64(4, 5)),
            vec![],
            8,
            "has result width 8, but the op gives 4",
        ),
    ];
    for (op, widths, out_w, want) in cases {
        let mut b = B::new("top");
        let args: Vec<SigId> = widths
            .iter()
            .enumerate()
            .map(|(i, w)| b.input(&format!("i{i}"), *w))
            .collect();
        let y = b.sig(out_w);
        b.node(op.clone(), &args, y);
        b.output("y", y);
        let d = err(&model(vec![b.0]));
        let d = single(&d);
        assert_eq!(d.code(), &EQV0301, "{op:?}");
        assert!(d.message.contains(want), "{op:?}: {}", d.message);
    }
}

#[test]
fn verify_operand_count_is_eqv0307() {
    let mut b = B::new("top");
    let a = b.input("a", 8);
    let y = b.sig(8);
    b.node(Op::Add, &[a, a, a], y);
    let z = b.sig(1);
    b.node(Op::Concat, &[], z);
    b.output("y", y);
    b.output("z", z);
    let d = err(&model(vec![b.0]));
    assert_eq!(d.len(), 2, "{d:#?}");
    assert_eq!(d[0].code(), &EQV0307);
    assert_eq!(
        d[0].message,
        "module `top`: node 0 (Add) has 3 operands, but the op takes 2"
    );
    assert_eq!(d[1].code(), &EQV0307);
    assert_eq!(
        d[1].message,
        "module `top`: node 1 (Concat) has 0 operands, but the op takes at least 1"
    );
}

#[test]
fn verify_two_drivers_is_eqv0302() {
    let mut b = B::new("top");
    let a = b.input("a", 1);
    let c = b.input("c", 1);
    b.node(Op::Not, &[c], a);
    b.output("y", a);
    let d = err(&model(vec![b.0]));
    let d = single(&d);
    assert_eq!(d.code(), &EQV0302);
    assert_eq!(
        d.message,
        "module `top`: sig 0 has 2 drivers: input port `a`, node 0 (Not)"
    );
}

#[test]
fn verify_loop_is_eqv0303() {
    let mut b = B::new("top");
    let x = b.sig(1);
    let y = b.sig(1);
    b.node(Op::Not, &[y], x);
    b.node(Op::Not, &[x], y);
    b.output("o", x);
    let d = err(&model(vec![b.0]));
    let d = single(&d);
    assert_eq!(d.code(), &EQV0303);
    assert_eq!(
        d.message,
        "module `top`: combinational loop through bits sig 0[0], sig 1[0]"
    );
    // A node that reads its own result is a loop too.
    let mut b = B::new("top");
    let x = b.sig(1);
    b.node(Op::Not, &[x], x);
    b.output("o", x);
    let d = err(&model(vec![b.0]));
    let d = single(&d);
    assert_eq!(d.code(), &EQV0303);
    assert_eq!(
        d.message,
        "module `top`: combinational loop through bits sig 0[0]"
    );
}

#[test]
fn verify_loop_through_a_register_is_no_loop() {
    let mut b = B::new("top");
    let clk = b.input("clk", 1);
    let q = b.sig(1);
    let n = b.sig(1);
    b.node(Op::Not, &[q], n);
    b.reg(clk, n, q);
    b.output("q", q);
    assert_eq!(verify(&model(vec![b.0])), Ok(()));
}

#[test]
fn verify_undriven_is_eqv0304() {
    let mut b = B::new("top");
    let floating = b.sig(1);
    let y = b.sig(1);
    b.node(Op::Not, &[floating], y);
    b.output("y", y);
    let dangling = b.sig(1);
    b.output("z", dangling);
    let d = err(&model(vec![b.0]));
    assert_eq!(d.len(), 2, "{d:#?}");
    assert_eq!(d[0].code(), &EQV0304);
    assert_eq!(
        d[0].message,
        "module `top`: sig 0 has no driver, but node 0 (Not) operand 0 reads it"
    );
    assert_eq!(d[1].code(), &EQV0304);
    assert_eq!(
        d[1].message,
        "module `top`: sig 2 has no driver, but output port `z` reads it"
    );
}

#[test]
fn clock_gate_has_test_enable() {
    let gate = |te_width| {
        let mut b = B::new("top");
        let clk = b.input("clk", 1);
        let en = b.input("en", 1);
        let te = b.input("te", te_width);
        let gclk = b.sig(1);
        b.0.clock_gates.push(ClockGate { clk, en, te, gclk });
        b.output("gclk", gclk);
        model(vec![b.0])
    };
    assert_eq!(verify(&gate(1)), Ok(()));
    let d = err(&gate(2));
    let d = single(&d);
    assert_eq!(d.code(), &EQV0301);
    assert_eq!(
        d.message,
        "module `top`: clock gate 0 test enable has width 2, but it must be 1"
    );
    // The test enable is read, so an undriven one is refused.
    let mut b = B::new("top");
    let clk = b.input("clk", 1);
    let en = b.input("en", 1);
    let te = b.sig(1);
    let gclk = b.sig(1);
    b.0.clock_gates.push(ClockGate { clk, en, te, gclk });
    b.output("gclk", gclk);
    let d = err(&model(vec![b.0]));
    let d = single(&d);
    assert_eq!(d.code(), &EQV0304);
    assert_eq!(
        d.message,
        "module `top`: sig 2 has no driver, but clock gate 0 test enable reads it"
    );
}

#[test]
fn verify_register_fields_and_names() {
    let mut b = B::new("top");
    let clk = b.input("clk", 1);
    let d_in = b.input("d", 4);
    let rst = b.input("rst", 1);
    let q = b.sig(4);
    b.0.sigs[q.index()].name = Some(dn("q[3:0]"));
    let arv = b.sig(4);
    b.node(Op::Const(Bits4::repeat(Bit4::X, 4)), &[], arv);
    b.0.regs.push(Reg {
        name: rn("r[3:0]"),
        clk,
        edge: Edge::Pos,
        d: d_in,
        en: None,
        sync_rst: Some((rst, Bits4::from_u64(4, 0))),
        async_rst: Some((rst, Level::Low, arv)),
        init: Some(Bits4::from_u64(4, 9)),
        q,
    });
    b.output("q", q);
    assert_eq!(verify(&model(vec![b.0.clone()])), Ok(()));
    // Wrong reset value width, wrong initial width, wrong name width.
    b.0.regs[0].sync_rst = Some((rst, Bits4::from_u64(3, 0)));
    b.0.regs[0].init = Some(Bits4::from_u64(5, 0));
    b.0.regs[0].name = rn("r[4:0]");
    let d = err(&model(vec![b.0]));
    let msgs: Vec<&str> = d.iter().map(|x| x.message.as_str()).collect();
    assert_eq!(
        msgs,
        [
            "module `top`: register `r[4:0]` has width 4, but its declared name holds 5 bits",
            "module `top`: register `r[4:0]` synchronous reset value has width 3, but it must be 4",
            "module `top`: register `r[4:0]` initial value has width 5, but it must be 4",
        ]
    );
    assert_eq!(d[0].code(), &EQV0310);
    assert_eq!(d[1].code(), &EQV0301);
    assert_eq!(d[2].code(), &EQV0301);
}

#[test]
fn verify_ids_that_name_nothing_are_eqv0305() {
    let mut b = B::new("top");
    let a = b.input("a", 1);
    let y = b.sig(1);
    b.node(Op::Not, &[a], y);
    b.node(Op::Not, &[SigId(9)], y);
    b.output("y", y);
    b.0.insts.push(Inst {
        name: net_inst_name("u").unwrap(),
        target: InstTarget::Module(ModuleId(4)),
        conns: vec![],
    });
    let mut m = model(vec![b.0]);
    m.top = ModuleId(3);
    let d = err(&m);
    let msgs: Vec<&str> = d.iter().map(|x| x.message.as_str()).collect();
    assert_eq!(
        msgs,
        [
            "the top module is 3, but the model has 1 modules",
            "module `top`: node 1 (Not) operand 0 names sig 9, but the module has 2 sigs",
            "module `top`: instance `u` names module 4, but the model has 1 modules",
        ]
    );
    assert!(d.iter().all(|x| *x.code() == EQV0305));
}

fn leaf(registered: bool) -> Module {
    // out = not in, or the register of it.
    let mut b = B::new("leaf");
    let clk = b.input("clk", 1);
    let i = b.input("in", 1);
    let n = b.sig(1);
    b.node(Op::Not, &[i], n);
    if registered {
        let q = b.sig(1);
        b.reg(clk, n, q);
        b.output("out", q);
    } else {
        b.output("out", n);
    }
    b.0
}

fn top_with_feedback(callee: Module) -> Model {
    let mut b = B::new("top");
    let clk = b.input("clk", 1);
    let fb = b.sig(1);
    let out = b.sig(1);
    b.0.insts.push(Inst {
        name: net_inst_name("u0").unwrap(),
        target: InstTarget::Module(ModuleId(1)),
        conns: vec![
            Conn {
                port: "clk".to_owned(),
                dir: Dir::In,
                sig: clk,
            },
            Conn {
                port: "in".to_owned(),
                dir: Dir::In,
                sig: fb,
            },
            Conn {
                port: "out".to_owned(),
                dir: Dir::Out,
                sig: out,
            },
        ],
    });
    b.node(Op::Not, &[out], fb);
    b.output("fb", fb);
    model(vec![b.0, callee])
}

#[test]
fn verify_loop_through_an_instance_follows_the_callee() {
    // A combinational callee closes the loop; a registered one does not.
    let d = err(&top_with_feedback(leaf(false)));
    let d = single(&d);
    assert_eq!(d.code(), &EQV0303);
    assert_eq!(
        d.message,
        "module `top`: combinational loop through bits sig 1[0], sig 2[0]"
    );
    assert_eq!(verify(&top_with_feedback(leaf(true))), Ok(()));
}

#[test]
fn verify_cell_instance_depends_on_all_inputs() {
    let mut m = top_with_feedback(leaf(true));
    m.modules[0].insts[0].target = InstTarget::Cell(sc_equiv_model::ir::CellTarget::new("buf"));
    m.modules.pop();
    let d = err(&m);
    let d = single(&d);
    assert_eq!(d.code(), &EQV0303);
}

#[test]
fn verify_instance_connections_are_eqv0308_and_eqv0301() {
    let mut m = top_with_feedback(leaf(true));
    m.modules[0].insts[0].conns.remove(0); // clk unbound
    m.modules[0].insts[0].conns.push(Conn {
        port: "nope".to_owned(),
        dir: Dir::In,
        sig: SigId(1),
    });
    m.modules[0].insts[0].conns[0].dir = Dir::Out; // `in` bound as an output
    let d = err(&m);
    let msgs: Vec<&str> = d.iter().map(|x| x.message.as_str()).collect();
    assert!(
        msgs.contains(
            &"module `top`: instance `u0` binds port `nope`, which module `leaf` does not have"
        ),
        "{msgs:#?}"
    );
    assert!(
        msgs.contains(
            &"module `top`: instance `u0` binds port `in` as Out, but module `leaf` declares it In"
        ),
        "{msgs:#?}"
    );
    assert!(
        msgs.contains(&"module `top`: instance `u0` leaves port `clk` of module `leaf` unbound"),
        "{msgs:#?}"
    );
    assert_eq!(
        d.iter().filter(|x| *x.code() == EQV0308).count(),
        3,
        "{d:#?}"
    );
    assert!(
        d.iter()
            .all(|x| [EQV0308, EQV0302, EQV0303].contains(x.code())),
        "{d:#?}"
    );
    // A width difference is EQV0301.
    let mut m = top_with_feedback(leaf(true));
    m.modules[0].sigs[1].width = 2;
    m.modules[0].insts[0].conns[1].sig = SigId(1);
    let d = err(&m);
    assert!(
        d.iter().any(|x| *x.code() == EQV0301
            && x.message
                == "module `top`: instance `u0` port `in` is bound to a signal of width 2, but module `leaf` declares width 1"),
        "{d:#?}"
    );
}

#[test]
fn verify_recursive_hierarchy_is_eqv0306() {
    let mut a = B::new("a");
    let x = a.input("x", 1);
    a.output("y", x);
    a.0.insts.push(Inst {
        name: net_inst_name("ub").unwrap(),
        target: InstTarget::Module(ModuleId(1)),
        conns: vec![],
    });
    let mut b = B::new("b");
    let x = b.input("x", 1);
    b.output("y", x);
    b.0.insts.push(Inst {
        name: net_inst_name("ua").unwrap(),
        target: InstTarget::Module(ModuleId(0)),
        conns: vec![],
    });
    let d = err(&model(vec![a.0, b.0]));
    let d = single(&d);
    assert_eq!(d.code(), &EQV0306);
    assert_eq!(d.message, "module hierarchy is recursive: a -> b -> a");
}

#[test]
fn verify_is_deterministic() {
    let m = top_with_feedback(leaf(false));
    assert_eq!(verify(&m), verify(&m));
}

// ---- IR values ------------------------------------------------------------------------------

#[test]
fn bits4_keeps_four_values_and_prints_msb_first() {
    let b = Bits4::new(vec![Bit4::Zero, Bit4::One, Bit4::X, Bit4::Z]);
    assert_eq!(b.width(), 4);
    assert_eq!(b.to_string(), "4'bzx10");
    assert!(!b.is_two_valued());
    assert!(
        Bits4::from_u64(70, u64::MAX).bits()[64..]
            .iter()
            .all(|x| *x == Bit4::Zero)
    );
    assert_eq!(Bits4::from_u64(4, 0b1010).to_string(), "4'b1010");
    assert!(Bits4::from_u64(4, 5).is_two_valued());
}

// ---- blaster dispatch and rules -------------------------------------------------------------

#[test]
fn op_classes_route_to_the_blasters() {
    assert_eq!(OpClass::of(&Op::And), OpClass::Logic);
    assert_eq!(OpClass::of(&Op::Free), OpClass::Logic);
    assert_eq!(
        OpClass::of(&Op::Mux {
            form: SelectForm::If
        }),
        OpClass::Logic
    );
    assert_eq!(OpClass::of(&Op::Add), OpClass::Arith);
    assert_eq!(OpClass::of(&Op::Shl), OpClass::Logic);
    assert_eq!(OpClass::of(&Op::AShr), OpClass::Logic);
    assert_eq!(OpClass::of(&Op::Lt { signed: true }), OpClass::Arith);
    assert_eq!(OpClass::of(&Op::Eq), OpClass::Logic);
    let t = Op::Tristate {
        en: SigId(0),
        d: SigId(1),
    };
    assert_eq!(OpClass::of(&t), OpClass::Tristate);
}

fn one_node(
    op: Op,
    args: &[SigId],
    inputs: &[(SigId, u32)],
) -> (Module, BTreeMap<SigId, Vec<XLit>>) {
    let mut aig = AigBuilder::new();
    let mut b = B::new("m");
    let mut map = BTreeMap::new();
    for (s, w) in inputs {
        let id = b.sig(*w);
        assert_eq!(id, *s);
        map.insert(
            *s,
            (0..*w)
                .map(|k| XLit::defined(aig.input(format!("s{}b{k}", s.0))))
                .collect(),
        );
    }
    let out = b.sig(1);
    b.node(op, args, out);
    (b.0, map)
}

#[test]
fn comb_blasts_a_tristate_driver_with_a_drive() {
    let (m, inputs) = one_node(
        Op::Tristate {
            en: SigId(0),
            d: SigId(1),
        },
        &[],
        &[(SigId(0), 1), (SigId(1), 1)],
    );
    let mut aig = AigBuilder::new();
    let (b, z) = blast::comb_with_z(
        &m,
        Encoding::Two,
        &Rules::exact(),
        &mut aig,
        &inputs,
        &BTreeMap::new(),
    )
    .unwrap();
    assert_eq!(b.drives.len(), 1);
    assert_eq!(z[&SigId(2)], vec![true]);
}

#[test]
fn comb_refuses_a_missing_input_and_a_loop() {
    let (m, mut inputs) = one_node(Op::Not, &[SigId(0)], &[(SigId(0), 1)]);
    inputs.clear();
    let mut aig = AigBuilder::new();
    let r = blast::comb(
        &m,
        Encoding::Dual,
        &Rules::exact(),
        &mut aig,
        &inputs,
        false,
    );
    assert_eq!(
        r,
        Err(Refusal::internal("comb", "sig 0 has no value for node 0"))
    );
    let mut b = B::new("m");
    let x = b.sig(1);
    let y = b.sig(1);
    b.node(Op::Not, &[y], x);
    b.node(Op::Not, &[x], y);
    let r = blast::comb(
        &b.0,
        Encoding::Two,
        &Rules::exact(),
        &mut aig,
        &BTreeMap::new(),
        false,
    );
    assert_eq!(
        r,
        Err(Refusal::internal(
            "comb",
            "2 nodes are in a combinational loop"
        ))
    );
}

#[test]
fn comb_of_no_nodes_returns_the_inputs() {
    let b = B::new("m");
    let mut inputs = BTreeMap::new();
    let mut aig = AigBuilder::new();
    inputs.insert(SigId(0), vec![XLit::defined(aig.input("a"))]);
    let r = blast::comb(
        &b.0,
        Encoding::Two,
        &Rules::exact(),
        &mut aig,
        &inputs,
        false,
    )
    .unwrap();
    assert_eq!(r.sigs, inputs);
}

#[cfg(feature = "mutation-controls")]
#[test]
fn rules_mutated_carries_its_mutation() {
    use sc_equiv_model::rules::Mutation;
    let r = Rules::mutated(Mutation::IfOnXTakesElse);
    assert_eq!(r.mutation(), Some(Mutation::IfOnXTakesElse));
    assert_ne!(r, Rules::mutated(Mutation::CaseOnXNoMatch));
    assert_eq!(Rules::exact().mutation(), None);
}

// ---- fix round 1 ------------------------------------------------------------------------------

#[test]
fn decl_name_leading_pieces_keep_their_text() {
    // The label keeps a leading piece as written: no number normalisation.
    let n = dn("g[007].c[1:0]");
    assert_eq!(n.to_string(), "g[007].c[1:0]");
    assert_eq!(bits(&n, 2), ["g[007].c[0]", "g[007].c[1]"]);
    // A canonical piece needs no stored text.
    assert_eq!(dn("g[7].c").pieces[0].written, None);
    assert_ne!(dn("g[007].c"), dn("g[7].c"));
}

#[test]
fn selector_length_is_none_when_it_does_not_fit_64_bits() {
    let full = Selector::Range {
        msb: i64::MAX,
        lsb: i64::MIN,
    };
    assert_eq!(full.len(), None);
    assert_eq!(Selector::Range { msb: 7, lsb: 0 }.len(), Some(8));
    assert_eq!(Selector::Index(5).len(), Some(1));
    let n = dn("q[9223372036854775807:-9223372036854775808]");
    assert_eq!(n.width(), None);
    assert_eq!(n.try_bit(0), None);
    // One index fewer fits.
    let n = dn("q[9223372036854775806:-9223372036854775808]");
    assert_eq!(n.width(), Some(u64::MAX));
}

#[test]
fn verify_duplicate_port_names_are_eqv0309() {
    let mut b = B::new("callee");
    b.input("a", 1);
    b.input("a", 1);
    let d = err(&model(vec![b.0]));
    let d = single(&d);
    assert_eq!(d.code(), &EQV0309);
    assert_eq!(
        d.message,
        "module `callee`: port 1 repeats the name `a` of port 0"
    );
    // An input and an output share the namespace.
    let mut b = B::new("top");
    let i = b.input("i", 1);
    b.output("i", i);
    let d = err(&model(vec![b.0]));
    let d = single(&d);
    assert_eq!(d.code(), &EQV0309);
    assert_eq!(
        d.message,
        "module `top`: port 1 repeats the name `i` of port 0"
    );
}

#[test]
fn verify_loop_through_a_gated_clock() {
    let mut b = B::new("top");
    let x = b.sig(1);
    let g = b.sig(1);
    let en = b.input("en", 1);
    let te = b.input("te", 1);
    b.0.clock_gates.push(ClockGate {
        clk: x,
        en,
        te,
        gclk: g,
    });
    b.node(Op::Not, &[g], x);
    b.output("g", g);
    let d = err(&model(vec![b.0]));
    let d = single(&d);
    assert_eq!(d.code(), &EQV0303);
    assert_eq!(
        d.message,
        "module `top`: combinational loop through bits sig 0[0], sig 1[0]"
    );
}

fn tristate_module(floating_en: bool, floating_d: bool) -> Module {
    let mut b = B::new("top");
    let en = if floating_en {
        b.sig(1)
    } else {
        b.input("en", 1)
    };
    let d = if floating_d {
        b.sig(1)
    } else {
        b.input("d", 1)
    };
    let o = b.sig(1);
    b.node(Op::Tristate { en, d }, &[], o);
    b.output("o", o);
    b.0
}

#[test]
fn verify_tristate_reads_its_enable_and_data() {
    assert_eq!(verify(&model(vec![tristate_module(false, false)])), Ok(()));
    let d = err(&model(vec![tristate_module(true, false)]));
    let d = single(&d);
    assert_eq!(d.code(), &EQV0304);
    assert_eq!(
        d.message,
        "module `top`: sig 0 has no driver, but node 0 (Tristate) enable reads it"
    );
    let d = err(&model(vec![tristate_module(false, true)]));
    let d = single(&d);
    assert_eq!(d.code(), &EQV0304);
    assert_eq!(
        d.message,
        "module `top`: sig 1 has no driver, but node 0 (Tristate) data reads it"
    );
}

#[test]
fn verify_loop_through_a_tristate() {
    // Through the data operand.
    let mut b = B::new("top");
    let en = b.input("en", 1);
    let o = b.sig(1);
    let n = b.sig(1);
    b.node(Op::Tristate { en, d: n }, &[], o);
    b.node(Op::Not, &[o], n);
    b.output("o", o);
    let d = err(&model(vec![b.0]));
    let d = single(&d);
    assert_eq!(d.code(), &EQV0303);
    assert_eq!(
        d.message,
        "module `top`: combinational loop through bits sig 1[0], sig 2[0]"
    );
    // Through the enable.
    let mut b = B::new("top");
    let dd = b.input("d", 1);
    let o = b.sig(1);
    let n = b.sig(1);
    b.node(Op::Tristate { en: n, d: dd }, &[], o);
    b.node(Op::Not, &[o], n);
    b.output("o", o);
    let d = err(&model(vec![b.0]));
    let d = single(&d);
    assert_eq!(d.code(), &EQV0303);
    assert_eq!(
        d.message,
        "module `top`: combinational loop through bits sig 1[0], sig 2[0]"
    );
}

#[test]
fn verify_register_controls_are_read() {
    let build = |which: u8| {
        let mut b = B::new("top");
        let clk = b.input("clk", 1);
        let d = b.input("d", 1);
        let q = b.sig(1);
        let floating = b.sig(1);
        b.reg(clk, d, q);
        let zero = b.sig(1);
        b.node(Op::Const(Bits4::from_u64(1, 0)), &[], zero);
        let r = &mut b.0.regs[0];
        match which {
            0 => r.en = Some(floating),
            1 => r.sync_rst = Some((floating, Bits4::from_u64(1, 0))),
            2 => r.async_rst = Some((floating, Level::High, zero)),
            _ => {}
        }
        b.output("q", q);
        model(vec![b.0])
    };
    assert_eq!(verify(&build(3)), Ok(()));
    for (which, what) in [
        (0, "enable"),
        (1, "synchronous reset"),
        (2, "asynchronous reset"),
    ] {
        let d = err(&build(which));
        let d = single(&d);
        assert_eq!(d.code(), &EQV0304);
        assert_eq!(
            d.message,
            format!("module `top`: sig 3 has no driver, but register 0 {what} reads it")
        );
    }
}

#[test]
fn verify_loop_of_three_signals_is_found_whole() {
    // s0 <- s1 <- s2 <- s0: the low-link value of the middle signal must reach the root.
    let mut b = B::new("top");
    let s0 = b.sig(1);
    let s1 = b.sig(1);
    let s2 = b.sig(1);
    b.node(Op::Not, &[s1], s0);
    b.node(Op::Not, &[s2], s1);
    b.node(Op::Not, &[s0], s2);
    b.output("o", s0);
    let d = err(&model(vec![b.0]));
    let d = single(&d);
    assert_eq!(d.code(), &EQV0303);
    assert_eq!(
        d.message,
        "module `top`: combinational loop through bits sig 0[0], sig 1[0], sig 2[0]"
    );
}

#[test]
fn verify_zero_widths_in_ops_names_and_latches() {
    let msgs = |m: &Model| -> Vec<(String, String)> {
        err(m)
            .iter()
            .map(|x| (x.code().as_str().to_owned(), x.message.clone()))
            .collect()
    };
    // A dynamic slice of 0 bits.
    let mut b = B::new("top");
    let v = b.input("v", 4);
    let i = b.input("i", 2);
    let y = b.sig(1);
    b.node(
        Op::DynSlice {
            width: 0,
            base: Base::Up,
        },
        &[v, i],
        y,
    );
    b.output("y", y);
    let m = msgs(&model(vec![b.0]));
    assert!(
        m.contains(&(
            "EQV0301".to_owned(),
            "module `top`: node 0 (DynSlice) reads 0 bits".to_owned()
        )),
        "{m:#?}"
    );
    // A replication 0 times.
    let mut b = B::new("top");
    let v = b.input("v", 4);
    let y = b.sig(1);
    b.node(Op::Repl(0), &[v], y);
    b.output("y", y);
    let m = msgs(&model(vec![b.0]));
    assert!(
        m.contains(&(
            "EQV0301".to_owned(),
            "module `top`: node 0 (Repl) replicates 0 times".to_owned()
        )),
        "{m:#?}"
    );
    // A declared name of another width, and one that holds more than 2^64 bits.
    let mut b = B::new("top");
    let a = b.input("a", 2);
    b.0.sigs[a.index()].name = Some(dn("q[3:0]"));
    b.output("o", a);
    let m = msgs(&model(vec![b.0.clone()]));
    assert_eq!(
        m,
        [(
            "EQV0310".to_owned(),
            "module `top`: sig 0 has width 2, but its declared name `q[3:0]` holds 4 bits"
                .to_owned()
        )]
    );
    b.0.sigs[a.index()].name = Some(dn("q[9223372036854775807:-9223372036854775808]"));
    let m = msgs(&model(vec![b.0]));
    assert_eq!(
        m,
        [(
            "EQV0310".to_owned(),
            "module `top`: sig 0 has width 2, but its declared name \
             `q[9223372036854775807:-9223372036854775808]` holds more than 2^64 bits"
                .to_owned()
        )]
    );
    // A latch whose data is wider than its output, and whose name has the wrong width.
    let mut b = B::new("top");
    let en = b.input("en", 1);
    let d = b.input("d", 2);
    let q = b.sig(1);
    b.0.latches.push(Latch {
        name: rn("l[1:0]"),
        en,
        en_level: Level::High,
        d,
        q,
    });
    b.output("q", q);
    let m = msgs(&model(vec![b.0]));
    assert_eq!(
        m,
        [
            (
                "EQV0310".to_owned(),
                "module `top`: latch `l[1:0]` has width 1, but its declared name holds 2 bits"
                    .to_owned()
            ),
            (
                "EQV0301".to_owned(),
                "module `top`: latch `l[1:0]` data has width 2, but it must be 1".to_owned()
            ),
        ]
    );
}
