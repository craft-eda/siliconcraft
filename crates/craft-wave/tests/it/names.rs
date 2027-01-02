use craft_wave::Wave;
use craft_wave::names::{BusBit, bus_bit, normalised};

use crate::common::{data, var};

#[test]
fn bits_have_file_and_normalised_names() {
    let w = Wave::open(data("basic.vcd")).unwrap();
    let mut rows = Vec::new();
    w.walk_bits(&(0..w.vars().len()).collect::<Vec<_>>(), |b| {
        rows.push((
            b.file.to_owned(),
            b.normalised.to_owned(),
            b.base.to_owned(),
            b.index,
            b.var,
            b.position,
        ));
    });
    let row = |f: &str, n: &str, b: &str, i: Option<u32>, v: usize, p: u32| {
        (f.to_owned(), n.to_owned(), b.to_owned(), i, v, p)
    };
    assert_eq!(
        rows,
        [
            row("top.clk", "top/clk", "top/clk", None, 0, 0),
            row("top.a", "top/a", "top/a", None, 1, 0),
            row("top.bus[0]", "top/bus[0]", "top/bus", Some(0), 2, 0),
            row("top.bus[1]", "top/bus[1]", "top/bus", Some(1), 2, 1),
            row("top.bus[2]", "top/bus[2]", "top/bus", Some(2), 2, 2),
            row("top.bus[3]", "top/bus[3]", "top/bus", Some(3), 2, 3),
            // The escaped identifier of the file: its backslash is gone in the normalised
            // form, its bit is a bus bit.
            row("top.\\esc[1]", "top/esc[1]", "top/esc", Some(1), 3, 0),
            row("top.sub.y", "top/sub/y", "top/sub/y", None, 4, 0),
        ]
    );
}

#[test]
fn descending_and_ascending_ranges_number_bits_from_the_range() {
    let vcd = "$timescale 1 ps $end\n$scope module t $end\n$var wire 3 ! d [5:3] $end\n\
               $var wire 3 \" u [3:5] $end\n$upscope $end\n$enddefinitions $end\n#0\nb000 !\nb000 \"\n";
    let f = crate::common::Temp::new("ranges.vcd", vcd.as_bytes());
    let w = Wave::open(&f.0).unwrap();
    let mut idx = Vec::new();
    w.walk_bits(&[0, 1], |b| idx.push((b.file.to_owned(), b.position)));
    // Position 0 is the least significant bit, which is the last bit of the range.
    assert_eq!(
        idx,
        [
            ("t.d[3]".to_owned(), 0),
            ("t.d[4]".to_owned(), 1),
            ("t.d[5]".to_owned(), 2),
            ("t.u[5]".to_owned(), 0),
            ("t.u[4]".to_owned(), 1),
            ("t.u[3]".to_owned(), 2),
        ]
    );
}

#[test]
fn slash_and_backslash_in_names_are_escaped_in_the_normalised_form() {
    let vcd = "$timescale 1 ps $end\n$scope module t $end\n$var wire 1 ! \\a/b $end\n\
               $upscope $end\n$enddefinitions $end\n#0\n0!\n";
    let f = crate::common::Temp::new("slash.vcd", vcd.as_bytes());
    let w = Wave::open(&f.0).unwrap();
    let mut rows = Vec::new();
    w.walk_bits(&[0], |b| {
        rows.push((b.file.to_owned(), b.normalised.to_owned()))
    });
    assert_eq!(rows, [("t.\\a/b".to_owned(), "t/a\\/b".to_owned())]);
}

#[test]
fn scopes_are_selected_with_their_children() {
    let w = Wave::open(data("basic.vcd")).unwrap();
    assert_eq!(w.select_scope("").unwrap().len(), 8);
    assert_eq!(w.select_scope("top").unwrap().len(), 8);
    assert_eq!(w.select_scope("top/sub").unwrap().len(), 4);
    assert_eq!(w.select_scope("top/sub").unwrap()[0], var(&w, "top.sub.y"));
    let e = w.select_scope("top/nothing").unwrap_err();
    assert_eq!(e.code().as_str(), "WAV0117");
    assert!(e.message.contains("top/nothing"));
    // A prefix of a name is not a scope.
    assert_eq!(w.select_scope("to").unwrap_err().code().as_str(), "WAV0117");
}

/// Names of a VCD and the same net in SAIF. The expected strings are those of `sc-saif`
/// (`names::normalised` and `names::bus_bit` of its tests `escaped_characters_stand_for_the_character`,
/// `bus_bits_in_both_forms` and `things_that_look_like_a_bit_but_are_not`): the normalised
/// form, the base of the bus bit, its index and whether the file wrote the bracket as part of
/// an escaped identifier.
#[allow(clippy::type_complexity)]
const SHARED: &[(&str, &str, &str, Option<(&str, u32, bool)>)] = &[
    // VCD name, SAIF name, normalised, bus bit (base, index, escaped)
    ("clk", "clk", "clk", None),
    (
        "\\data[3] ",
        "data\\[3\\]",
        "data[3]",
        Some(("data", 3, true)),
    ),
    (
        "\\data[3]",
        "data\\[3\\]",
        "data[3]",
        Some(("data", 3, true)),
    ),
    ("bus[2]", "bus[2]", "bus[2]", Some(("bus", 2, false))),
    (
        "\\mem[3][0]",
        "mem\\[3\\]\\[0\\]",
        "mem[3][0]",
        Some(("mem[3]", 0, true)),
    ),
    (
        "mem[3][0]",
        "mem[3][0]",
        "mem[3][0]",
        Some(("mem[3]", 0, false)),
    ),
    ("\\a/b", "a\\/b", "a\\/b", None),
    ("\\a\\b", "a\\\\b", "a\\\\b", None),
    ("\\q[12]", "q\\[12\\]", "q[12]", Some(("q", 12, true))),
    ("a[x]", "a[x]", "a[x]", None),
    ("a[]", "a[]", "a[]", None),
    ("a[3]b", "a[3]b", "a[3]b", None),
    ("a[-1]", "a[-1]", "a[-1]", None),
    ("a[4294967296]", "a[4294967296]", "a[4294967296]", None),
    (
        "a[2147483647]",
        "a[2147483647]",
        "a[2147483647]",
        Some(("a", i32::MAX as u32, false)),
    ),
    ("a[2147483648]", "a[2147483648]", "a[2147483648]", None),
    ("[3]", "[3]", "[3]", None),
    ("a[03]", "a[03]", "a[03]", Some(("a", 3, false))),
];

#[test]
fn names_have_the_forms_and_the_bus_bits_of_sc_saif() {
    for &(vcd, _saif, norm, bus) in SHARED {
        assert_eq!(normalised(vcd.trim_end()), norm, "{vcd}");
        let got = bus_bit(vcd.trim_end());
        let want = bus.map(|(b, i, e)| BusBit {
            base: b.to_owned(),
            index: i,
            escaped: e,
        });
        assert_eq!(got, want, "{vcd}");
    }
}

#[test]
fn bits_of_flat_netlist_names_match_the_saif_forms() {
    // A flattened netlist: split bits with escaped names, names with two trailing indices and
    // buses with a range. One variable per `$var`; nothing is merged.
    let vcd = "$timescale 1 ps $end\n$scope module top $end\n\
               $var wire 1 ! \\q[0]  $end\n$var wire 1 \" \\q[1]  $end\n\
               $var wire 1 # \\mem[3][0]  $end\n$var wire 2 $ mem[3] [1:0] $end\n\
               $var wire 1 % w [5] $end\n$var wire 1 & plain $end\n\
               $upscope $end\n$enddefinitions $end\n#0\n0!\n0\"\n0#\nb00 $\n0%\n0&\n";
    let f = crate::common::Temp::new("flat.vcd", vcd.as_bytes());
    let w = Wave::open(&f.0).unwrap();
    let mut rows = Vec::new();
    w.walk_bits(&(0..w.vars().len()).collect::<Vec<_>>(), |b| {
        rows.push((
            b.file.to_owned(),
            b.normalised.to_owned(),
            b.base.to_owned(),
            b.index,
            b.escaped,
        ));
    });
    let r = |f: &str, n: &str, b: &str, i: Option<u32>, e: bool| {
        (f.to_owned(), n.to_owned(), b.to_owned(), i, e)
    };
    assert_eq!(
        rows,
        [
            r("top.\\q[0]", "top/q[0]", "top/q", Some(0), true),
            r("top.\\q[1]", "top/q[1]", "top/q", Some(1), true),
            r(
                "top.\\mem[3][0]",
                "top/mem[3][0]",
                "top/mem[3]",
                Some(0),
                true
            ),
            r(
                "top.mem[3][0]",
                "top/mem[3][0]",
                "top/mem[3]",
                Some(0),
                false
            ),
            r(
                "top.mem[3][1]",
                "top/mem[3][1]",
                "top/mem[3]",
                Some(1),
                false
            ),
            r("top.w[5]", "top/w[5]", "top/w", Some(5), false),
            r("top.plain", "top/plain", "top/plain", None, false),
        ]
    );
}

#[test]
fn a_negative_or_huge_range_index_has_no_bus_bit_index_but_keeps_its_name() {
    let vcd = "$timescale 1 ps $end\n$scope module t $end\n$var wire 2 ! n [-1:-2] $end\n\
               $var wire 1 \" h [4294967296] $end\n$upscope $end\n$enddefinitions $end\n#0\nb00 !\n0\"\n";
    let f = crate::common::Temp::new("neg.vcd", vcd.as_bytes());
    let w = Wave::open(&f.0).unwrap();
    let mut rows = Vec::new();
    w.walk_bits(&[0, 1], |b| rows.push((b.file.to_owned(), b.index)));
    assert_eq!(
        rows,
        [
            ("t.n[-2]".to_owned(), None),
            ("t.n[-1]".to_owned(), None),
            ("t.h[4294967296]".to_owned(), None),
        ]
    );
}

#[test]
fn bus_bit_has_the_expected_reading() {
    // A literal table: a padded index reads as its number, and there is no bit for `[3]`, a
    // sign, a space, an empty or non-digit index, or an index above `i32::MAX`.
    let table: [(&str, Option<(&str, u32)>); 14] = [
        ("a[3]", Some(("a", 3))),
        ("a[03]", Some(("a", 3))),
        ("a[00]", Some(("a", 0))),
        ("a[1][3]", Some(("a[1]", 3))),
        ("\u{e9}[3]", Some(("\u{e9}", 3))),
        ("a[2147483647]", Some(("a", 2_147_483_647))),
        ("a[2147483648]", None),
        ("a[-1]", None),
        ("a[+3]", None),
        ("[3]", None),
        ("a[ 3]", None),
        ("a[]", None),
        ("a[x]", None),
        ("a[3]b", None),
    ];
    for (name, want) in table {
        let got = craft_wave::names::bus_bit(name);
        assert_eq!(
            got.as_ref().map(|b| (b.base.as_str(), b.index)),
            want,
            "{name}"
        );
    }
}
