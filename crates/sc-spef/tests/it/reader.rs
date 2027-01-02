#![allow(
    clippy::many_single_char_names,
    clippy::naive_bytecount,
    clippy::unwrap_used,
    reason = "short names in the mutation helpers; test helpers unwrap"
)]

use std::fmt::Write as _;

use craft_api::diag::{Diagnostic, Location, Severity};
use sc_spef::{
    CONSTRUCTS, INVENTORY, Spef, SpefCap, SpefConn, SpefDir, SpefHeader, SpefNet, SpefNode,
    SpefPartner, SpefText, WRITES, read, read_each, write_spef_string,
};

const HEAD: &str = "*SPEF \"ieee 1481-1999\"\n*DESIGN \"top\"\n*DATE \"d\"\n*VENDOR \"v\"\n\
    *PROGRAM \"p\"\n*VERSION \"1\"\n*DESIGN_FLOW \"NAME_SCOPE LOCAL\" \"PIN_CAP NONE\"\n\
    *DIVIDER /\n*DELIMITER :\n*BUS_DELIMITER []\n*T_UNIT 1 PS\n*C_UNIT 1 FF\n*R_UNIT 1 KOHM\n\
    *L_UNIT 1 HENRY\n";

fn ok(text: &str) -> (Spef, Vec<Diagnostic>) {
    let r = read(text.as_bytes(), "t.spef").unwrap_or_else(|d| panic!("{d:#?}\n{text}"));
    assert_eq!(
        by_parts(text.as_bytes()),
        format!("{:?}", Ok::<_, ()>(&r)),
        "{text}"
    );
    r
}

fn errs(text: &str) -> Vec<Diagnostic> {
    let e = read(text.as_bytes(), "t.spef").unwrap_err();
    assert_eq!(
        by_parts(text.as_bytes()),
        format!("{:?}", Err::<(), _>(&e)),
        "{text}"
    );
    e
}

/// [`read_each`] of `text` as the model and notes or the errors, shown as [`read`] gives
/// them, with the bytes it let go checked.
pub(crate) fn by_parts(text: &[u8]) -> String {
    let done = std::sync::Mutex::new(Vec::new());
    let r = read_each(
        SpefText::Bytes(text),
        "t.spef",
        |_| |n| n,
        |r| done.lock().unwrap().push(r),
    );
    // No byte of the header is let go, and a byte of the nets at most three times: once for each
    // time it is read, unless the file is read whole after an error.
    let mut done = done.into_inner().unwrap();
    if let Some(first) = done.iter().map(|r| r.start).min() {
        assert!(text[first..].starts_with(b"*D_NET"), "{done:?}");
        let mut times = vec![0u8; text.len() - first];
        for r in done.drain(..) {
            for t in &mut times[r.start - first..r.end - first] {
                *t += 1;
            }
        }
        assert!(times.iter().all(|&t| t <= 3), "{times:?}");
    }
    let r = r.map(|(r, notes)| {
        let spef = Spef {
            header: r.header,
            nets: r.nets,
            bus_delimiter: r.bus_delimiter,
        };
        (spef, notes)
    });
    match &r {
        Ok(r) => format!("{:?}", Ok::<_, ()>(r)),
        Err(e) => format!("{:?}", Err::<(), _>(e)),
    }
}

/// The line of the first byte of the first location of `d` (counted from 1).
fn line_of(text: &str, d: &Diagnostic) -> usize {
    let Some(Location::Span { start, .. }) = d.locations.first() else {
        panic!("no span: {d:?}");
    };
    1 + text.as_bytes()[..craft_api::diag::text_index(*start)]
        .iter()
        .filter(|&&b| b == b'\n')
        .count()
}

/// Asserts that the first error has `code` on `line` and that its message names the line.
fn fails(text: &str, code: &str, line: usize) {
    let d = errs(text);
    assert_eq!(d[0].code().as_str(), code, "{d:#?}");
    assert_eq!(line_of(text, &d[0]), line, "{d:#?}");
    assert!(
        d[0].message.starts_with(&format!("line {line}: ")),
        "{}",
        d[0].message
    );
}

fn with_head(body: &str) -> String {
    format!("{HEAD}{body}")
}

fn pin(inst: &str, pin: &str) -> SpefNode {
    SpefNode::Pin {
        inst: inst.to_owned(),
        pin: pin.to_owned(),
    }
}

fn model() -> Spef {
    let conn_pin = |inst: &str, p: &str| SpefConn::Pin {
        inst: inst.to_owned(),
        pin: p.to_owned(),
        dir: SpefDir::Both,
        xy: Some((0.5, -2.0)),
        cell: Some("sky130_fd_sc_hd__buf_1".to_owned()),
    };
    let n1 = SpefNet {
        name: "n1".to_owned(),
        bit: None,
        escaped: false,
        conns: vec![
            SpefConn::Port {
                name: "a".to_owned(),
                dir: SpefDir::Input,
                xy: Some((1.5, 0.0)),
            },
            conn_pin("u0/u 1", "A[0]"),
        ],
        caps: vec![
            SpefCap {
                a: SpefNode::Internal(1),
                b: None,
                ff: 1.25,
            },
            SpefCap {
                a: pin("u0/u 1", "A[0]"),
                b: Some(SpefPartner::Node {
                    net: "bus.x[1]".to_owned(),
                    bit: Some(3),
                    n: 2,
                }),
                ff: 0.75,
            },
            SpefCap {
                a: SpefNode::Port("a".to_owned()),
                b: Some(SpefPartner::Pin {
                    inst: "u2".to_owned(),
                    pin: "Z".to_owned(),
                }),
                ff: 0.125,
            },
        ],
        res: vec![(SpefNode::Port("a".to_owned()), SpefNode::Internal(1), 0.5)],
    };
    let n2 = SpefNet {
        name: "bus.x[1]".to_owned(),
        bit: Some(3),
        escaped: false,
        conns: vec![conn_pin("u2", "Z")],
        caps: vec![SpefCap {
            a: SpefNode::Internal(2),
            b: Some(SpefPartner::Node {
                net: "n1".to_owned(),
                bit: None,
                n: 1,
            }),
            ff: 0.25,
        }],
        res: vec![],
    };
    Spef {
        header: SpefHeader {
            design: "top".to_owned(),
            name_map: false,
            ports: vec![
                ("a".to_owned(), SpefDir::Input),
                ("p q".to_owned(), SpefDir::Output),
            ],
        },
        nets: vec![n1, n2],
        bus_delimiter: Some(('[', ']')),
    }
}

#[test]
fn round_trip_of_written_files() {
    for name_map in [false, true] {
        let mut want = model();
        want.header.name_map = name_map;
        let text = write_spef_string(&want.header, &want.nets).unwrap();
        let (got, notes) = ok(&text);
        assert_eq!(got, want, "{text}");
        assert!(notes.is_empty(), "{notes:?}");
        // Writing what was read gives the same text.
        assert_eq!(write_spef_string(&got.header, &got.nets).unwrap(), text);
    }
}

#[test]
fn name_map_and_escapes_resolve() {
    let text = with_head(
        "*NAME_MAP\n*1 top/n\\[0\\]\n*2 u\\ 1/g\n*3 \"cell\\.x\"\n*4 bus[7]\n\
         *PORTS\np\\.q O\n\
         *D_NET *1 1\n*CONN\n*P p\\.q O\n*I *2:A\\[1\\] I *D *3\n*CAP\n1 *1:5 1\n\
         2 *2:A\\[1\\] *4:2 0.5\n*END\n\
         *D_NET *4 1\n*CONN\n*I *2:Z O *D *3\n*CAP\n1 *4:2 1\n*END\n",
    );
    let (s, _) = ok(&text);
    assert_eq!(s.header.ports, vec![("p.q".to_owned(), SpefDir::Output)]);
    let n = &s.nets[0];
    // The name map entry has its brackets escaped, so they are part of the name; the bus
    // bit of the second net is split from the unescaped brackets.
    assert_eq!(
        (n.name.as_str(), n.bit, n.escaped),
        ("top/n[0]", None, true)
    );
    assert_eq!(
        (s.nets[1].name.as_str(), s.nets[1].bit, s.nets[1].escaped),
        ("bus", Some(7), false)
    );
    assert_eq!(
        n.conns[1],
        SpefConn::Pin {
            inst: "u 1/g".to_owned(),
            pin: "A[1]".to_owned(),
            dir: SpefDir::Input,
            xy: None,
            cell: Some("cell.x".to_owned()),
        }
    );
    // `*1:5` is a node of this net, `*4:2` a node of the other net.
    assert_eq!(n.caps[0].a, SpefNode::Internal(5));
    assert_eq!(
        n.caps[1].b,
        Some(SpefPartner::Node {
            net: "bus".to_owned(),
            bit: Some(7),
            n: 2
        })
    );
}

/// A net whose name ends in an escaped closing bus delimiter keeps that in the model: the scalar
/// `a[1]` that the file wrote `a\[1\]` against the bit `a[1]`. An escape before the end, any
/// other escaped last character (a backslash, `z`, `_`, the divider) and a bit say nothing; a
/// bit with a leading zero or `-0` is a scalar name.
#[test]
fn the_model_says_which_net_names_end_in_an_escape() {
    let net = |name: &str| format!("*D_NET {name} 1\n*CONN\n*CAP\n1 {name}:1 1\n*END\n");
    let names = [
        "a\\[1\\]",
        "a[1]",
        "b\\[1\\]x",
        "c\\[2\\][3]",
        "d\\\\",
        "e",
        "x\\z",
        "x\\_",
        "x\\/",
        "f[03]",
        "g[-0]",
    ];
    let (s, _) = ok(&with_head(
        &names.iter().map(|n| net(n)).collect::<String>(),
    ));
    let got: Vec<(&str, Option<i32>, bool)> = s
        .nets
        .iter()
        .map(|n| (n.name.as_str(), n.bit, n.escaped))
        .collect();
    assert_eq!(
        got,
        [
            ("a[1]", None, true),
            ("a", Some(1), false),
            ("b[1]x", None, false),
            ("c[2]", Some(3), false),
            ("d\\", None, false),
            ("e", None, false),
            ("xz", None, false),
            ("x_", None, false),
            ("x/", None, false),
            ("f[03]", None, false),
            ("g[-0]", None, false),
        ]
    );
}

/// The round trip of the fuzz target holds for names that end in an escape: the written text
/// reads as the same model, the flag included, under `[ ]` and `< >`.
#[test]
fn names_that_end_in_an_escape_round_trip() {
    for bus in ["[]", "<>"] {
        for name in [
            "x\\z", "x\\_", "x\\/", "a\\[1\\]", "a\\<1\\>", "f[03]", "a[1]",
        ] {
            let text = HEAD.replace("*BUS_DELIMITER []", &format!("*BUS_DELIMITER {bus}"))
                + &format!("*D_NET {name} 1\n*CONN\n*CAP\n1 {name}:1 1\n*END\n");
            let _ = ok(&text);
            sc_spef::fuzz::spef(text.as_bytes());
        }
    }
}

#[test]
fn the_divider_is_written_as_a_slash_and_escaped_dividers_stay() {
    let text = HEAD.replace("*DIVIDER /", "*DIVIDER .")
        + "*D_NET a.b\\.c 1\n*CONN\n*I u.v:A I *D c\n*CAP\n1 u.v:A 1\n*END\n";
    let (s, _) = ok(&text);
    assert_eq!(s.nets[0].name, "a/b.c");
    assert!(matches!(&s.nets[0].conns[0], SpefConn::Pin { inst, .. } if inst == "u/v"));
}

#[test]
fn units_are_converted() {
    let text = HEAD
        .replace("*C_UNIT 1 FF", "*C_UNIT 1 PF")
        .replace("*R_UNIT 1 KOHM", "*R_UNIT 1 OHM")
        + "*D_NET n 1\n*CONN\n*P a I\n*CAP\n1 a 1\n2 a n:1 0.001\n*RES\n1 a n:1 1\n2 a n:1 250\n*END\n";
    let (s, _) = ok(&text);
    let n = &s.nets[0];
    assert_eq!(n.caps[0].ff, 1000.0);
    assert_eq!(n.caps[1].ff, 1.0);
    assert_eq!(n.res[0].2, 0.001);
    assert_eq!(n.res[1].2, 0.25);
    // A scale other than 1 multiplies.
    let text = HEAD
        .replace("*C_UNIT 1 FF", "*C_UNIT 0.5 FF")
        .replace("*R_UNIT 1 KOHM", "*R_UNIT 2 KOHM")
        + "*D_NET n 1\n*CONN\n*P a I\n*CAP\n1 a 3\n*RES\n1 a n:1 4\n*END\n";
    let (s, _) = ok(&text);
    assert_eq!((s.nets[0].caps[0].ff, s.nets[0].res[0].2), (1.5, 8.0));
}

#[test]
fn ignored_constructs_give_one_note_each() {
    let text = with_head(
        "*POWER_NETS vdd\n*GROUND_NETS vss\n*PORTS\na I *C 1 2 *L 3 *S 1 2 *D buf\n\
         *PHYSICAL_PORTS\nx:p I *C 1 2\n*DEFINE u1 u2 \"ent\"\n*PDEFINE u1 \"ent\"\n\
         *D_NET n 1 *V 95\n*CONN\n*P a I *L 1 *S 1 2 3 4 *D inv\n*I u:A I *L 2 *S 1 2 *C 1 2 *D c\n\
         *I u:B I *L 7 *D c\n*N n:1 *C 1 2\n*CAP\n1 a 1\n*INDUC\n1 a n:1 0.1\n*END\n",
    );
    let (s, notes) = ok(&text);
    assert_eq!(s.nets.len(), 1);
    assert!(notes.iter().all(|d| d.code().as_str() == "SPF0120"));
    assert!(notes.iter().all(|d| d.severity() == Severity::Note));
    let seen: Vec<String> = notes
        .iter()
        .map(|d| {
            let m = &d.message;
            let a = m.find('`').unwrap();
            let b = m[a + 1..].find('`').unwrap() + a + 1;
            let c = m[b + 1..].find('`').unwrap() + b + 1;
            let e = m[c + 1..].find('`').unwrap() + c + 1;
            format!("{}: {}", &m[c + 1..e], &m[a + 1..b])
        })
        .collect();
    let mut want: Vec<String> = CONSTRUCTS
        .iter()
        .filter(|c| c.support == craft_api::coverage::Support::Ignored)
        .map(|c| format!("{}: {}", c.context, c.name))
        .collect();
    let mut got = seen.clone();
    want.sort();
    got.sort();
    assert_eq!(got, want);
    // The notes come in the order of their first line.
    let lines: Vec<usize> = notes.iter().map(|d| line_of(&text, d)).collect();
    assert!(lines.windows(2).all(|w| w[0] <= w[1]), "{lines:?}");
    // A construct seen twice is folded with its count.
    assert!(
        notes
            .iter()
            .any(|d| d.message.contains("`*L` in `*I`") && d.message.contains("(2 times)")),
        "{notes:#?}"
    );
}

// ----- one test per error code, with its line -----

const NET: &str = "*D_NET n 1\n*CONN\n*P a I\n*I u:A I *D c\n*CAP\n1 n:1 1\n*END\n";

#[test]
fn spf0101_not_utf8() {
    let mut data = HEAD.as_bytes().to_vec();
    data.extend(b"*D_NET \xff 1\n");
    let d = read(&data, "t.spef").unwrap_err();
    assert_eq!(d[0].code().as_str(), "SPF0101");
    assert!(d[0].message.starts_with("line 15: "), "{}", d[0].message);
}

#[test]
fn spf0102_unclosed_comment_and_string() {
    fails(&with_head("/* a\nb\n"), "SPF0102", 15);
    fails(&with_head("*D_NET \"n\n 1\n"), "SPF0102", 15);
    fails("*SPEF \"x\n", "SPF0102", 1);
}

#[test]
fn spf0103_unexpected_tokens() {
    // A name where a quoted string belongs.
    fails("*SPEF ieee\n", "SPF0103", 1);
    // A word between sections.
    fails(&with_head("hello\n"), "SPF0103", 15);
    // A keyword of another section in the net.
    fails(&with_head("*D_NET n 1\n*CONN\n*PORTS\n"), "SPF0103", 17);
    // `*N` without `*C`.
    fails(
        &with_head("*D_NET n 1\n*CONN\n*N n:1 5\n*END\n"),
        "SPF0103",
        17,
    );
    // A keyword where a name is expected.
    fails(&with_head("*D_NET *END 1\n"), "SPF0103", 15);
    // A name instead of a cell after `*D`.
    fails(
        &with_head("*D_NET n 1\n*CONN\n*I u:A I *D \"x\"\n"),
        "SPF0103",
        17,
    );
    // A definition that ends in a keyword.
    fails(&with_head("*DEFINE u *D_NET\n"), "SPF0103", 15);
}

#[test]
fn spf0104_end_of_file() {
    fails(&with_head("*D_NET n 1\n*CONN\n*P a I\n"), "SPF0104", 18);
    fails(&with_head("*D_NET n 1\n*CAP\n1 n:1\n"), "SPF0104", 18);
    // The `*R_NET` is an error of its own; the end of the file comes after it.
    let text = with_head("*R_NET n 1\n*DRIVER u:Z\n");
    let d = errs(&text);
    assert_eq!(d[0].code().as_str(), "SPF0118");
    assert_eq!(d[1].code().as_str(), "SPF0104");
    assert_eq!(line_of(&text, &d[1]), 17);
    fails(&with_head("*DEFINE u1\n"), "SPF0104", 16);
}

#[test]
fn spf0105_header_item_missing() {
    for (cut, name) in [
        ("*DESIGN \"top\"\n", "*DESIGN"),
        ("*DIVIDER /\n", "*DIVIDER"),
        ("*DELIMITER :\n", "*DELIMITER"),
        ("*BUS_DELIMITER []\n", "*BUS_DELIMITER"),
        ("*T_UNIT 1 PS\n", "*T_UNIT"),
        ("*C_UNIT 1 FF\n", "*C_UNIT"),
        ("*R_UNIT 1 KOHM\n", "*R_UNIT"),
    ] {
        let text = HEAD.replace(cut, "") + "*D_NET n 1\n*END\n";
        let d = errs(&text);
        assert_eq!(d[0].code().as_str(), "SPF0105", "{name}");
        assert!(d[0].message.contains(name), "{}", d[0].message);
        assert_eq!(line_of(&text, &d[0]), 14, "{name}");
    }
    // A file with a header only is checked at its end.
    fails("*SPEF \"x\"\n", "SPF0105", 2);
}

#[test]
fn spf0106_units() {
    fails(&HEAD.replace("1 FF", "1 AF"), "SPF0106", 12);
    fails(&HEAD.replace("1 FF", "0 FF"), "SPF0106", 12);
    fails(&HEAD.replace("1 PS", "1 FF"), "SPF0106", 11);
    fails(&HEAD.replace("1 HENRY", "1 PF"), "SPF0106", 14);
    fails(&HEAD.replace("1 KOHM", "1 \"OHM\""), "SPF0106", 13);
}

#[test]
fn spf0107_delimiters() {
    fails(&HEAD.replace("*DIVIDER /", "*DIVIDER ;"), "SPF0107", 8);
    fails(&HEAD.replace("*DELIMITER :", "*DELIMITER /"), "SPF0107", 9);
    fails(&HEAD.replace("[]", "[}"), "SPF0107", 10);
    fails(
        &HEAD.replace("*BUS_DELIMITER []", "*BUS_DELIMITER ["),
        "SPF0107",
        10,
    );
    fails(&HEAD.replace("*DIVIDER /", "*DIVIDER ab"), "SPF0107", 8);
}

#[test]
fn the_model_keeps_the_bus_delimiter_of_the_header() {
    for (text, want) in [
        ("[]", Some(('[', ']'))),
        ("< >", Some(('<', '>'))),
        ("{}", Some(('{', '}'))),
        (":", None),
        (".", None),
    ] {
        let (s, _) = ok(&HEAD.replace("*BUS_DELIMITER []", &format!("*BUS_DELIMITER {text}")));
        assert_eq!(s.bus_delimiter, want, "{text}");
    }
}

#[test]
fn spf0108_name_map_index_without_entry() {
    let text = with_head("*NAME_MAP\n*1 n\n*D_NET *2 1\n*END\n");
    fails(&text, "SPF0108", 17);
    // An index that does not fit 64 bits is an error, not a panic or an allocation.
    let text = with_head("*NAME_MAP\n*99999999999999999999999999 n\n");
    fails(&text, "SPF0108", 16);
    let text = with_head("*NAME_MAP\n*1 n\n*D_NET n 1\n*CONN\n*I *7:A I *D c\n*END\n");
    fails(&text, "SPF0108", 19);
}

#[test]
fn spf0109_name_map_index_twice() {
    fails(&with_head("*NAME_MAP\n*1 a\n*2 b\n*1 c\n"), "SPF0109", 18);
}

#[test]
fn spf0110_numbers() {
    for (body, line) in [
        ("*D_NET n abc\n", 15),
        ("*D_NET n 1e999\n", 15),
        ("*D_NET n 0x10\n", 15),
        ("*D_NET n 1\n*CAP\nx a 1\n", 17),
        ("*D_NET n 1\n*CONN\n*P a I *C 1 nan\n", 17),
        ("*D_NET n 1 *V 9.5\n", 15),
        ("*D_NET n 1\n*CAP\n1 a 1e308\n", 17),
    ] {
        let text = with_head(body);
        let mut t = text.clone();
        if body.contains("1e308") {
            t = t.replace("*C_UNIT 1 FF", "*C_UNIT 1 PF");
        }
        fails(&t, "SPF0110", line);
    }
}

#[test]
fn spf0111_direction() {
    fails(&with_head("*PORTS\na X\n"), "SPF0111", 16);
    fails(&with_head("*D_NET n 1\n*CONN\n*P a i\n"), "SPF0111", 17);
}

#[test]
fn spf0112_names_that_cannot_be_read() {
    // An `*I` without a pin delimiter.
    fails(
        &with_head("*D_NET n 1\n*CONN\n*I u I *D c\n*END\n"),
        "SPF0112",
        17,
    );
    // An empty part.
    fails(
        &with_head("*D_NET n 1\n*CONN\n*I :A I *D c\n*END\n"),
        "SPF0112",
        17,
    );
    // A node number above 32 bits.
    fails(
        &with_head("*D_NET n 1\n*CAP\n1 n:99999999999 1\n*END\n"),
        "SPF0112",
        17,
    );
}

#[test]
fn spf0113_triples() {
    fails(&with_head("*D_NET n 1:2:3\n"), "SPF0113", 15);
    fails(
        &with_head("*D_NET n 1\n*CAP\n1 a 1:2:3\n*END\n"),
        "SPF0113",
        17,
    );
}

#[test]
fn spf0114_net_twice() {
    let text = with_head(&format!("{NET}*D_NET n 2\n*END\n"));
    fails(&text, "SPF0114", 22);
    // Two spellings of one net: through the name map and escaped.
    let text = with_head("*NAME_MAP\n*1 a\\[0\\]\n*D_NET *1 1\n*END\n*D_NET a\\[0\\] 1\n*END\n");
    fails(&text, "SPF0114", 19);
}

#[test]
fn spf0115_node_of_another_net() {
    let text = with_head("*D_NET n 1\n*CAP\n1 m:1 1\n*END\n*D_NET m 1\n*END\n");
    fails(&text, "SPF0115", 17);
    let text = with_head("*D_NET n 1\n*RES\n1 n:1 m:1 1\n*END\n*D_NET m 1\n*END\n");
    fails(&text, "SPF0115", 17);
    // As the second node it is a coupling partner.
    let text = with_head("*D_NET n 1\n*CAP\n1 n:1 m:1 1\n*END\n*D_NET m 1\n*END\n");
    let (s, _) = ok(&text);
    assert!(matches!(
        &s.nets[0].caps[0].b,
        Some(SpefPartner::Node { net, n: 1, .. }) if net == "m"
    ));
}

#[test]
fn a_pin_without_cell_reads_and_round_trips() {
    let text = with_head("*D_NET n 1\n*CONN\n*I u1:A I\n*I u2:B O *D c\n*END\n");
    let (s, notes) = ok(&text);
    assert!(notes.is_empty(), "{notes:?}");
    assert!(matches!(
        &s.nets[0].conns[0],
        SpefConn::Pin { cell: None, .. }
    ));
    assert!(matches!(&s.nets[0].conns[1], SpefConn::Pin { cell: Some(c), .. } if c == "c"));
    let out = write_spef_string(&s.header, &s.nets).unwrap();
    assert!(out.contains("*I u1:A I\n*I u2:B O *D c\n"), "{out}");
    assert_eq!(ok(&out).0, s);
}

#[test]
fn names_that_start_like_a_comment_round_trip() {
    for name_map in [false, true] {
        for inst in ["//x", "/*x", "/x"] {
            let mut want = model();
            want.header.name_map = name_map;
            want.nets[0].name = format!("{inst}n");
            want.nets[0].conns[1] = SpefConn::Pin {
                inst: inst.to_owned(),
                pin: "A".to_owned(),
                dir: SpefDir::Input,
                xy: None,
                cell: None,
            };
            want.nets[0].caps[1].a = pin(inst, "A");
            want.nets[1].caps[0].b = Some(SpefPartner::Node {
                net: format!("{inst}n"),
                bit: None,
                n: 1,
            });
            let text = write_spef_string(&want.header, &want.nets).unwrap();
            let (got, _) = ok(&text);
            assert_eq!(got, want, "{inst} {name_map}\n{text}");
        }
    }
}

#[test]
fn spf0117_too_many_errors() {
    let mut body = String::from("*PORTS\n");
    for i in 0..150 {
        let _ = writeln!(body, "p{i} X");
    }
    let text = with_head(&body);
    let d = errs(&text);
    assert_eq!(d.len(), sc_spef::MAX_ERRORS + 1);
    assert_eq!(d.last().unwrap().code().as_str(), "SPF0117");
    assert_eq!(d[0].code().as_str(), "SPF0111");
    assert_eq!(line_of(&text, &d[0]), 16);
    assert_eq!(line_of(&text, d.last().unwrap()), 16 + sc_spef::MAX_ERRORS);
}

#[test]
fn spf0118_unsupported_net_kinds_are_skipped_to_their_end() {
    for (body, line) in [
        (
            "*R_NET n 1\n*DRIVER u:Z\n*CELL c\n*C2_R1_C1 1 2 3\n*LOADS\n*RC u:A 1\n*END\n",
            15,
        ),
        ("*D_PNET n 1\n*CONN\n*P a I\n*END\n", 15),
        ("*R_PNET n 1\n*END\n", 15),
    ] {
        // A second error after the skipped section shows that the reader went on.
        let text = with_head(&format!("{body}*PORTS\na X\n"));
        let d = errs(&text);
        assert_eq!(d[0].code().as_str(), "SPF0118");
        assert_eq!(line_of(&text, &d[0]), line);
        assert_eq!(d[1].code().as_str(), "SPF0111");
        assert_eq!(d.len(), 2, "{d:#?}");
    }
}

#[test]
fn spf0119_header_item_twice() {
    fails(
        &HEAD.replace("*L_UNIT 1 HENRY\n", "*L_UNIT 1 HENRY\n*DATE \"x\"\n"),
        "SPF0119",
        15,
    );
    fails(
        &HEAD.replace("*DIVIDER /\n", "*DIVIDER /\n*DIVIDER /\n"),
        "SPF0119",
        9,
    );
}

#[test]
fn spf0121_unknown_keyword() {
    fails(&with_head("*FOO\n"), "SPF0121", 15);
    fails(&with_head("*D_NET n 1\n*BAR\n"), "SPF0121", 16);
}

// ----- table, inventory and writer -----

#[test]
fn inventory_and_table_match() {
    let mut rows = Vec::new();
    for line in INVENTORY.lines() {
        if line.starts_with('#') || line.starts_with("name\t") || line.is_empty() {
            continue;
        }
        let f: Vec<&str> = line.split('\t').collect();
        assert_eq!(f.len(), 5, "{line}");
        assert!(f[3].contains("Spef"), "{line}");
        assert!(sc_spef::VERSIONS.contains(&f[2]), "{line}");
        rows.push((f[1], f[0]));
    }
    let mut table: Vec<(&str, &str)> = CONSTRUCTS.iter().map(|c| (c.context, c.name)).collect();
    let mut rows_sorted = rows.clone();
    table.sort_unstable();
    rows_sorted.sort_unstable();
    assert_eq!(table, rows_sorted);
    rows_sorted.dedup();
    assert_eq!(rows_sorted.len(), rows.len(), "an inventory row twice");
}

#[test]
fn every_keyword_of_the_lexer_has_a_row() {
    // The tokens of SpefLex.ll that start with `*`.
    for k in [
        "*BUS_DELIMITER",
        "*C2_R1_C1",
        "*C",
        "*CAP",
        "*CELL",
        "*CONN",
        "*C_UNIT",
        "*SPEF",
        "*DATE",
        "*DEFINE",
        "*DELIMITER",
        "*DESIGN",
        "*DESIGN_FLOW",
        "*DIVIDER",
        "*DRIVER",
        "*D_NET",
        "*D_PNET",
        "*D",
        "*END",
        "*GROUND_NETS",
        "*INDUC",
        "*I",
        "*K",
        "*L",
        "*LOADS",
        "*L_UNIT",
        "*NAME_MAP",
        "*N",
        "*PDEFINE",
        "*PHYSICAL_PORTS",
        "*PORTS",
        "*POWER_NETS",
        "*PROGRAM",
        "*P",
        "*Q",
        "*RC",
        "*RES",
        "*R_NET",
        "*R_PNET",
        "*R_UNIT",
        "*S",
        "*T_UNIT",
        "*VENDOR",
        "*VERSION",
        "*V",
    ] {
        assert!(CONSTRUCTS.iter().any(|c| c.name == k), "no row for {k}");
    }
}

#[test]
fn written_constructs_are_supported_rows() {
    for (ctx, name) in WRITES {
        let row = CONSTRUCTS
            .iter()
            .find(|c| c.context == *ctx && c.name == *name)
            .unwrap_or_else(|| panic!("no row for {ctx}: {name}"));
        assert_eq!(row.support, craft_api::coverage::Support::Supported);
    }
    let keywords: Vec<&str> = WRITES.iter().map(|(_, n)| *n).collect();
    for (_, k) in sc_spef::WRITTEN {
        assert!(keywords.contains(k), "{k}");
    }
}

#[test]
fn error_rows_are_rejected() {
    for c in CONSTRUCTS
        .iter()
        .filter(|c| c.support == craft_api::coverage::Support::Error)
    {
        let body = match c.name {
            "*R_NET" | "*D_PNET" | "*R_PNET" => format!("{} n 1\n*END\n", c.name),
            "triple value" => "*D_NET n 1:2:3\n*END\n".to_owned(),
            n => format!("*D_NET n 1\n{n}\n*END\n"),
        };
        let d = errs(&with_head(&body));
        let want = match c.name {
            "*R_NET" | "*D_PNET" | "*R_PNET" => "SPF0118",
            "triple value" => "SPF0113",
            // A keyword of the reduced net inside a `*D_NET`.
            _ => "SPF0103",
        };
        assert_eq!(d[0].code().as_str(), want, "{}", c.name);
        assert_eq!(d[0].severity(), Severity::Error);
    }
}

// ----- property: the reader never panics -----

mod props {
    use super::*;
    use proptest::prelude::*;
    use proptest::test_runner::{Config, RngSeed, TestRunner};

    fn base() -> Vec<String> {
        let mut m = model();
        let a = write_spef_string(&m.header, &m.nets).unwrap();
        m.header.name_map = true;
        let b = write_spef_string(&m.header, &m.nets).unwrap();
        vec![
            a,
            b,
            with_head(&format!("{NET}*PORTS\na I\n")),
            with_head("*R_NET n 1\n*DRIVER u:Z\n*END\n"),
        ]
    }

    #[derive(Debug, Clone)]
    enum Edit {
        Flip(usize, u8),
        Cut(usize),
        Insert(usize, Vec<u8>),
        Delete(usize, usize),
        Dup(usize, usize),
    }

    fn apply(mut d: Vec<u8>, e: &Edit) -> Vec<u8> {
        let n = d.len().max(1);
        match e {
            Edit::Flip(i, b) => {
                let i = i % n;
                if i < d.len() {
                    d[i] = *b;
                }
            }
            Edit::Cut(i) => d.truncate(i % (n + 1)),
            Edit::Insert(i, v) => {
                let i = (i % (n + 1)).min(d.len());
                d.splice(i..i, v.iter().copied());
            }
            Edit::Delete(i, l) => {
                let i = (i % n).min(d.len());
                let end = (i + l % 16).min(d.len());
                d.drain(i..end);
            }
            Edit::Dup(i, l) => {
                let i = (i % n).min(d.len());
                let end = (i + l % 32).min(d.len());
                let part = d[i..end].to_vec();
                d.splice(i..i, part);
            }
        }
        d
    }

    fn edit() -> impl Strategy<Value = Edit> {
        prop_oneof![
            (any::<usize>(), any::<u8>()).prop_map(|(i, b)| Edit::Flip(i, b)),
            any::<usize>().prop_map(Edit::Cut),
            (
                any::<usize>(),
                proptest::collection::vec(
                    prop_oneof![
                        Just(b'*'),
                        Just(b'\\'),
                        Just(b'"'),
                        Just(b':'),
                        Just(b'/'),
                        Just(b'['),
                        Just(b'\n'),
                        any::<u8>()
                    ],
                    0..6
                )
            )
                .prop_map(|(i, v)| Edit::Insert(i, v)),
            (any::<usize>(), any::<usize>()).prop_map(|(i, l)| Edit::Delete(i, l)),
            (any::<usize>(), any::<usize>()).prop_map(|(i, l)| Edit::Dup(i, l)),
        ]
    }

    #[test]
    fn bad_input_never_panics() {
        let bases = base();
        let mut runner = TestRunner::new(Config {
            cases: 5000,
            rng_seed: RngSeed::Fixed(0x5be7_0001),
            failure_persistence: None,
            ..Config::default()
        });
        runner
            .run(
                &(0..bases.len(), proptest::collection::vec(edit(), 1..6)),
                |(b, edits)| {
                    let mut d = bases[b].clone().into_bytes();
                    for e in &edits {
                        d = apply(d, e);
                    }
                    let whole = read(&d, "p.spef");
                    let shown_whole = match &whole {
                        Ok(r) => format!("{:?}", Ok::<_, ()>(r)),
                        Err(e) => format!("{:?}", Err::<(), _>(e)),
                    };
                    prop_assert_eq!(by_parts(&d).replace("t.spef", "p.spef"), shown_whole);
                    match whole {
                        Ok(_) => {}
                        Err(diags) => {
                            prop_assert!(!diags.is_empty());
                            prop_assert!(diags.len() <= sc_spef::MAX_ERRORS + 1);
                            for x in &diags {
                                prop_assert!(!x.locations.is_empty());
                            }
                        }
                    }
                    // What reads, writes and reads back equal (or the writer refuses).
                    let shown = String::from_utf8_lossy(&d).into_owned();
                    let r = std::panic::catch_unwind(|| sc_spef::fuzz::spef(&d));
                    prop_assert!(r.is_ok(), "the round trip failed on:\n{shown}");
                    Ok(())
                },
            )
            .unwrap();
    }
}

#[test]
fn a_coupling_capacitor_may_name_the_other_net_first() {
    // OpenRCX writes `<node of m> <node of n>` in the section of n.
    let text = with_head("*D_NET n 1\n*CAP\n1 m:1 n:2 1\n*END\n*D_NET m 1\n*END\n");
    let (s, _) = ok(&text);
    let cap = &s.nets[0].caps[0];
    assert_eq!(cap.a, SpefNode::Internal(2));
    assert!(matches!(&cap.b, Some(SpefPartner::Node { net, n: 1, .. }) if net == "m"));
    // The node of this net may be a pin too.
    let text = with_head("*D_NET n 1\n*CAP\n1 m:1 u:A 1\n*END\n*D_NET m 1\n*END\n");
    let (s, _) = ok(&text);
    assert!(matches!(&s.nets[0].caps[0].a, SpefNode::Pin { inst, .. } if inst == "u"));
    // Both nodes of other nets stay an error.
    let text = with_head("*D_NET n 1\n*CAP\n1 m:1 m:2 1\n*END\n*D_NET m 1\n*END\n");
    fails(&text, "SPF0115", 17);
}

/// Without `*CONN` the reader cannot tell which pin is on the net, so the first node stays `a`
/// and the second is the partner; with a `*CONN` that lists neither node it is the same; with
/// both nodes on the net the first is `a` and the second is the partner.
#[test]
fn a_coupling_capacitor_without_a_side_on_its_net_keeps_the_file_order() {
    let pin = |i: &str, p: &str| SpefNode::Pin {
        inst: i.to_owned(),
        pin: p.to_owned(),
    };
    let partner = |i: &str, p: &str| {
        Some(SpefPartner::Pin {
            inst: i.to_owned(),
            pin: p.to_owned(),
        })
    };
    // No `*CONN`.
    let (s, _) = ok(&with_head("*D_NET n 1\n*CAP\n1 w:A u:Y 1\n*END\n"));
    let c = &s.nets[0].caps[0];
    assert_eq!(
        (c.a.clone(), c.b.clone()),
        (pin("w", "A"), partner("u", "Y"))
    );
    // A `*CONN` that lists neither node.
    let (s, _) = ok(&with_head(
        "*D_NET n 1\n*CONN\n*I v:Z O\n*CAP\n1 w:A u:Y 1\n*END\n",
    ));
    let c = &s.nets[0].caps[0];
    assert_eq!(
        (c.a.clone(), c.b.clone()),
        (pin("w", "A"), partner("u", "Y"))
    );
    // Both nodes on the net.
    let (s, _) = ok(&with_head(
        "*D_NET n 1\n*CONN\n*I w:A I\n*I u:Y O\n*CAP\n1 u:Y w:A 1\n*END\n",
    ));
    let c = &s.nets[0].caps[0];
    assert_eq!(
        (c.a.clone(), c.b.clone()),
        (pin("u", "Y"), partner("w", "A"))
    );
}

/// `OpenRCX` writes each coupling capacitor in both nets with the same node order, so in one of
/// the two nets a pin, a port or an internal node of the other net comes first. The capacitor
/// belongs to the net whose `*D_NET` holds it: its node is `a`, the other node is the partner.
#[test]
fn a_coupling_capacitor_keeps_the_node_of_its_net_whatever_the_order() {
    let text = with_head(
        "*D_NET n 1\n*CONN\n*P q O\n*I u:Y O\n*CAP\n\
         1 u:Y n:1 0.25\n2 w:A n:1 0.5\n3 outp n:1 0.75\n4 m:1 n:1 1\n\
         5 w:A u:Y 1.25\n6 outp q 1.5\n7 q outp 1.75\n*END\n\
         *D_NET m 1\n*END\n",
    );
    let (s, notes) = ok(&text);
    assert!(notes.iter().all(|d| d.severity() != Severity::Error));
    let node = |n: u32| SpefPartner::Node {
        net: "n".to_owned(),
        bit: None,
        n,
    };
    let pin_w = SpefPartner::Pin {
        inst: "w".to_owned(),
        pin: "A".to_owned(),
    };
    let got: Vec<(SpefNode, Option<SpefPartner>, f64)> = s.nets[0]
        .caps
        .iter()
        .map(|c| (c.a.clone(), c.b.clone(), c.ff))
        .collect();
    let want = vec![
        (
            SpefNode::Pin {
                inst: "u".to_owned(),
                pin: "Y".to_owned(),
            },
            Some(node(1)),
            0.25,
        ),
        (SpefNode::Internal(1), Some(pin_w.clone()), 0.5),
        (
            SpefNode::Internal(1),
            Some(SpefPartner::Port("outp".to_owned())),
            0.75,
        ),
        (
            SpefNode::Internal(1),
            Some(SpefPartner::Node {
                net: "m".to_owned(),
                bit: None,
                n: 1,
            }),
            1.0,
        ),
        (
            SpefNode::Pin {
                inst: "u".to_owned(),
                pin: "Y".to_owned(),
            },
            Some(pin_w),
            1.25,
        ),
        (
            SpefNode::Port("q".to_owned()),
            Some(SpefPartner::Port("outp".to_owned())),
            1.5,
        ),
        (
            SpefNode::Port("q".to_owned()),
            Some(SpefPartner::Port("outp".to_owned())),
            1.75,
        ),
    ];
    assert_eq!(got, want);
}
