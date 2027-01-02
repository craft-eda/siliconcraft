//! Divider, escapes and bus bits (I.2.8, I.2.9).

use sc_saif::names::{bus_bit, decode, normalised, segments};
use sc_saif::{BusBit, EntryKind};

use crate::{backward, ok};

#[test]
fn escaped_characters_stand_for_the_character() {
    // I.2.9: `abc` and `a\b\c` are one identifier.
    assert_eq!(decode("a\\b\\c"), "abc");
    assert_eq!(decode("mod\\/net"), "mod/net");
    assert_eq!(decode("clk\\#4"), "clk#4");
    assert_eq!(decode("clk\\(4\\)"), "clk(4)");
    assert_eq!(decode("\\1clk"), "1clk");
    assert_eq!(decode("a\\\\b"), "a\\b");
    assert_eq!(decode("é\\é"), "éé");
}

#[test]
fn segments_split_at_the_divider_that_no_backslash_escapes() {
    let s: Vec<&str> = segments("top/mod\\/net/x", '/').collect();
    assert_eq!(s, ["top", "mod\\/net", "x"]);
    let s: Vec<&str> = segments("top.u\\.0.x", '.').collect();
    assert_eq!(s, ["top", "u\\.0", "x"]);
    // A `.` is no divider of a `/` file.
    let s: Vec<&str> = segments("a.b/c", '/').collect();
    assert_eq!(s, ["a.b", "c"]);
    // An escaped backslash does not escape the divider after it.
    let s: Vec<&str> = segments("a\\\\/b", '/').collect();
    assert_eq!(s, ["a\\\\", "b"]);
    assert_eq!(segments("", '/').count(), 1);
}

#[test]
fn the_normalised_form_joins_with_slash_and_escapes_slash_and_backslash() {
    assert_eq!(normalised("top.u1.net", '.'), "top/u1/net");
    assert_eq!(normalised("top/u1/net", '/'), "top/u1/net");
    assert_eq!(normalised("a/mod\\/net", '/'), "a/mod\\/net");
    // The same identifier in a `.` file: its `/` is part of the name, so it is escaped.
    assert_eq!(normalised("a.mod/net", '.'), "a/mod\\/net");
    assert_eq!(normalised("a.m\\.d", '.'), "a/m.d");
    assert_eq!(normalised("x\\\\y", '/'), "x\\\\y");
    // Escaped and plain brackets have one normalised form.
    assert_eq!(normalised("data\\[3\\]", '.'), normalised("data[3]", '.'));
    assert_eq!(normalised("data\\[3\\]", '.'), "data[3]");
}

#[test]
fn bus_bits_in_both_forms() {
    let plain = bus_bit("clk[4]", '/').unwrap();
    assert_eq!(
        plain,
        BusBit {
            base: "clk".into(),
            index: 4,
            escaped: false
        }
    );
    let esc = bus_bit("name\\[3\\]", '/').unwrap();
    assert_eq!(
        esc,
        BusBit {
            base: "name".into(),
            index: 3,
            escaped: true
        }
    );
    // The bit is on the last segment only; the base is decoded.
    let deep = bus_bit("top/u\\[1\\]/q\\[12\\]", '/').unwrap();
    assert_eq!(
        (deep.base.as_str(), deep.index, deep.escaped),
        ("q", 12, true)
    );
    assert_eq!(bus_bit("top/a[2]/b", '/'), None);
    assert_eq!(bus_bit("a\\#b[7]", '/').unwrap().base, "a#b");
}

#[test]
fn things_that_look_like_a_bit_but_are_not() {
    for raw in [
        "a[x]",
        "a[]",
        "a[3]b",
        "a\\[3]",
        "a[3\\]",
        "a",
        "[3]x",
        "a[-1]",
        "a[2147483648]",
        "[3]",
        "",
    ] {
        assert_eq!(bus_bit(raw, '/'), None, "{raw:?}");
    }
    assert_eq!(
        bus_bit("a[2147483647]", '/').unwrap().index,
        i32::MAX as u32
    );
}

#[test]
fn an_escaped_backslash_before_a_bracket_does_not_escape_it() {
    // `a\\[3]` is `a`, a backslash, and the plain bit 3.
    let b = bus_bit("a\\\\[3]", '/').unwrap();
    assert_eq!((b.base.as_str(), b.index, b.escaped), ("a\\", 3, false));
}

#[test]
fn walk_gives_both_forms_of_every_name_in_file_order() {
    let (s, _) = ok(&backward(
        "(INSTANCE top
(NET (clk (T0 1)) (data\\[3\\] (T0 1)) (bus[2] (T0 1)))
(PORT (p (T0 1)))
(INSTANCE u\\/x (NET (mod\\/net (T0 1))) (INSTANCE leaf (NET (q (T0 1)))))
(INSTANCE u2 (NET (z (T0 1)))))",
    ));
    let mut seen: Vec<(
        EntryKind,
        String,
        String,
        String,
        usize,
        Option<(String, u32, bool)>,
    )> = Vec::new();
    s.walk_entries(|e| {
        seen.push((
            e.kind,
            e.file_name.to_owned(),
            e.normalised.to_owned(),
            e.scope.to_owned(),
            e.depth,
            e.bus_bit().map(|b| (b.base, b.index, b.escaped)),
        ));
    });
    let names: Vec<(&str, &str, usize)> = seen
        .iter()
        .map(|(_, f, n, _, d, _)| (f.as_str(), n.as_str(), *d))
        .collect();
    assert_eq!(
        names,
        [
            ("top/clk", "top/clk", 0),
            ("top/data\\[3\\]", "top/data[3]", 0),
            ("top/bus[2]", "top/bus[2]", 0),
            ("top/p", "top/p", 0),
            ("top/u\\/x/mod\\/net", "top/u\\/x/mod\\/net", 1),
            ("top/u\\/x/leaf/q", "top/u\\/x/leaf/q", 2),
            ("top/u2/z", "top/u2/z", 1),
        ]
    );
    assert_eq!(seen[3].0, EntryKind::Port);
    assert_eq!(seen[0].0, EntryKind::Net);
    assert_eq!(seen[4].3, "top/u\\/x");
    assert_eq!(seen[1].5, Some(("data".into(), 3, true)));
    assert_eq!(seen[2].5, Some(("bus".into(), 2, false)));
    assert_eq!(seen[0].5, None);
}

#[test]
fn walk_with_the_dot_divider_joins_instance_paths_that_hold_dividers() {
    let text = backward("(INSTANCE top (INSTANCE u1.u2 (NET (n (T0 1)))))")
        .replace("(DIVIDER /)", "(DIVIDER .)");
    let (s, _) = ok(&text);
    assert_eq!(s.header.divider, '.');
    let mut got = Vec::new();
    s.walk_entries(|e| got.push((e.file_name.to_owned(), e.normalised.to_owned())));
    assert_eq!(got, [("top.u1.u2.n".to_owned(), "top/u1/u2/n".to_owned())]);
}

#[test]
fn walk_of_a_file_without_instances_or_of_another_kind_calls_nothing() {
    let (s, _) = ok(&backward(""));
    let mut n = 0;
    s.walk_entries(|_| n += 1);
    assert_eq!(n, 0);
    let (s, _) = ok(&crate::rtl("(INSTANCE a (NET (x y)))"));
    s.walk_entries(|_| n += 1);
    assert_eq!(n, 0);
}

#[test]
fn walk_resets_the_scope_between_top_instances() {
    let (s, _) = ok(&backward(
        "(INSTANCE a (INSTANCE b (NET (n (T0 1))))) (INSTANCE c (NET (m (T0 1))))",
    ));
    let mut got = Vec::new();
    s.walk_entries(|e| got.push(e.file_name.to_owned()));
    assert_eq!(got, ["a/b/n", "c/m"]);
}

#[test]
fn bus_bit_agrees_with_the_owner() {
    for name in [
        "a[3]",
        "a[-1]",
        "a[03]",
        "a[+3]",
        "[3]",
        "a[ 3]",
        "a[1][3]",
        "a[]",
        "a[x]",
        "\u{e9}[3]",
        "a\\[3\\]",
        "\u{e9}\\[3\\]",
    ] {
        let plain = decode(name);
        let owner = craft_core::names::split_padded_bus_bit(&plain, ('[', ']'))
            .and_then(|(b, i)| Some((b, u32::try_from(i).ok()?)));
        let got = bus_bit(name, '/');
        assert_eq!(
            got.as_ref().map(|b| (b.base.as_str(), b.index)),
            owner,
            "{name}"
        );
    }
}

#[test]
fn bus_bit_of_a_multibyte_or_mixed_escape_name_is_safe() {
    // No panic on a multibyte character before the brackets.
    assert_eq!(bus_bit("\u{e9}[3\\]", '/'), None);
    // A plain `[` with an escaped `]` is no bus bit.
    assert_eq!(bus_bit("a[\\1\\2\\]", '/'), None);
    assert_eq!(bus_bit("a\\[3]", '/'), None);
    let b = bus_bit("\u{e9}\\[3\\]", '/').unwrap();
    assert_eq!((b.base.as_str(), b.index, b.escaped), ("\u{e9}", 3, true));
    let b = bus_bit("\u{e9}[3]", '/').unwrap();
    assert_eq!((b.base.as_str(), b.index, b.escaped), ("\u{e9}", 3, false));
}
