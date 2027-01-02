//! Tests of the toolkit.

use craft_api::diag::Code;
use proptest::prelude::*;

use crate::cursor::Cursor;
use crate::lex::{Dialect, Tok, check_layout, lex};
use crate::print::{hex, hex_words, quote};

const SYN: Code = Code::error("TST0001");
const HDR: Code = Code::error("TST0002");

fn plain() -> Dialect {
    Dialect {
        syntax: SYN,
        tilde: false,
        arrow: false,
        angle: false,
    }
}

fn full() -> Dialect {
    Dialect {
        syntax: SYN,
        tilde: true,
        arrow: true,
        angle: true,
    }
}

fn kinds(src: &str, d: &Dialect) -> Vec<Tok> {
    lex(src, d)
        .unwrap_or_else(|e| panic!("{}", e.msg))
        .into_iter()
        .map(|t| t.tok)
        .collect()
}

fn lex_error(src: &str, d: &Dialect) -> (String, String, u32, u32) {
    let e = lex(src, d).unwrap_err();
    (e.code.as_str().to_owned(), e.msg, e.span.start, e.span.end)
}

#[test]
fn tokens_of_every_class() {
    let t = kinds("a %b.1 #3 \"s\" 42 0xff = , : ( ) { } ..\n", &plain());
    assert_eq!(
        t,
        [
            Tok::Ident,
            Tok::Value,
            Tok::Region(3),
            Tok::Str("s".into()),
            Tok::Dec(42),
            Tok::Hex,
            Tok::Eq,
            Tok::Comma,
            Tok::Colon,
            Tok::LParen,
            Tok::RParen,
            Tok::LBrace,
            Tok::RBrace,
            Tok::DotDot,
            Tok::Newline,
            Tok::Eof
        ]
    );
}

#[test]
fn tilde_and_arrow_belong_to_a_dialect() {
    assert_eq!(
        kinds("~%1 -> x\n", &full()),
        [
            Tok::Tilde,
            Tok::Value,
            Tok::Arrow,
            Tok::Ident,
            Tok::Newline,
            Tok::Eof
        ]
    );
    let (code, msg, s, e) = lex_error("~%1\n", &plain());
    assert_eq!(
        (code.as_str(), msg.as_str(), s, e),
        ("TST0001", "unexpected character", 0, 1)
    );
    let (code, msg, s, e) = lex_error("a -> b\n", &plain());
    assert_eq!(
        (code.as_str(), msg.as_str(), s, e),
        ("TST0001", "unexpected character", 2, 3)
    );
    // A lone minus is not an arrow even where arrows exist.
    let (_, msg, s, e) = lex_error("a - b\n", &full());
    assert_eq!((msg.as_str(), s, e), ("unexpected character", 2, 3));
}

#[test]
fn angle_brackets_belong_to_a_dialect() {
    assert_eq!(
        kinds("!array<4 x i8>\n", &full()),
        [
            Tok::Bang,
            Tok::Ident,
            Tok::Lt,
            Tok::Dec(4),
            Tok::Ident,
            Tok::Ident,
            Tok::Gt,
            Tok::Newline,
            Tok::Eof
        ]
    );
    for src in ["!a\n", "<a\n", "a>\n"] {
        let (code, msg, _, _) = lex_error(src, &plain());
        assert_eq!(
            (code.as_str(), msg.as_str()),
            ("TST0001", "unexpected character")
        );
    }
    // The layout: no space after `!` and `<`, none before `<` and `>`, one elsewhere.
    for (src, ok) in [
        ("a : !array<4 x i8>\n", true),
        ("a : ! array<4 x i8>\n", false),
        ("a : !array <4 x i8>\n", false),
        ("a : !array< 4 x i8>\n", false),
        ("a : !array<4 x i8 >\n", false),
        ("a : !array<4  x i8>\n", false),
    ] {
        let toks = lex(src, &full()).unwrap();
        assert_eq!(check_layout(&toks, &full()).is_ok(), ok, "{src}");
    }
}

#[test]
fn lexical_errors_carry_the_dialect_code_and_a_span() {
    let cases: &[(&str, &str, u32, u32)] = &[
        ("%\n", "a value name is missing after `%`", 0, 1),
        ("#\n", "a region number is missing or too big", 0, 1),
        (
            "#99999999999\n",
            "a region number is missing or too big",
            0,
            12,
        ),
        ("#01\n", "a number has no leading zeros", 0, 3),
        ("007\n", "a number has no leading zeros", 0, 3),
        ("99999999999\n", "a number is too big", 0, 11),
        ("0x\n", "a constant has no hex digits", 0, 2),
        ("\"abc\n", "unterminated string", 0, 1),
        (
            "\"a\tb\"\n",
            "a control character must be written as `\\xHH`",
            2,
            3,
        ),
        ("\"\\q\"\n", "unknown escape in a string", 1, 3),
        (
            "\"\\x0A\"\n",
            "`\\x` is for control characters other than newline: two lower-case hex digits",
            1,
            5,
        ),
        ("\u{e9}\n", "unexpected character", 0, 2),
    ];
    for (src, msg, s, e) in cases {
        let got = lex_error(src, &plain());
        assert_eq!(
            got,
            ("TST0001".to_owned(), (*msg).to_owned(), *s, *e),
            "{src:?}"
        );
    }
}

#[test]
fn quote_and_lex_are_inverses() {
    for s in [
        "",
        "plain",
        "a\"b",
        "a\\b",
        "line\nbreak",
        "ctl\u{1}\u{7f}",
        "\u{e9}\u{1f600}",
        "\\\\\"",
    ] {
        let mut text = String::new();
        quote(s, &mut text);
        let toks = lex(&text, &plain()).unwrap();
        assert_eq!(toks[0].tok, Tok::Str(s.to_owned()), "{text}");
    }
    let mut out = String::new();
    quote("a\"\\\n\u{1}\u{7f}z", &mut out);
    assert_eq!(out, "\"a\\\"\\\\\\n\\x01\\x7fz\"");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn any_string_round_trips(s in "\\PC{0,24}|[\\x00-\\x7f]{0,24}") {
        let mut text = String::new();
        quote(&s, &mut text);
        let toks = lex(&text, &plain()).unwrap();
        prop_assert_eq!(&toks[0].tok, &Tok::Str(s));
    }

    #[test]
    fn hex_words_inverts_hex(words in prop::collection::vec(any::<u32>(), 0..6)) {
        let text = hex(&words);
        let mut back = hex_words(&text[2..]);
        let mut want = words.clone();
        while want.last() == Some(&0) { want.pop(); }
        while back.last() == Some(&0) { back.pop(); }
        prop_assert_eq!(back, want);
    }

    #[test]
    fn lexer_never_panics(d in prop::collection::vec(any::<u8>(), 0..512)) {
        let s = String::from_utf8_lossy(&d);
        if let Ok(t) = lex(&s, &full()) {
            let _ = check_layout(&t, &full());
        }
    }
}

#[test]
fn hex_is_canonical() {
    assert_eq!(hex(&[]), "0x0");
    assert_eq!(hex(&[0, 0]), "0x0");
    assert_eq!(hex(&[0x2a]), "0x2a");
    assert_eq!(hex(&[1, 0xab]), "0xab00000001");
    assert_eq!(hex_words("ab00000001"), [1, 0xab]);
}

fn layout(src: &str) -> Result<(), String> {
    let d = full();
    let t = lex(src, &d).unwrap();
    check_layout(&t, &d).map_err(|e| format!("{}@{}", e.msg, e.span.start))
}

#[test]
fn layout_rules() {
    assert_eq!(layout("x {\n  a ~%1, (b)\n}\n"), Ok(()));
    assert_eq!(
        layout("x  {\n}\n"),
        Err("expected 1 spaces before this token, found 2@3".into())
    );
    assert_eq!(
        layout("x {\n a\n}\n"),
        Err("expected 2 spaces before this token, found 1@5".into())
    );
    assert_eq!(
        layout("x {\n  a ~ %1\n}\n"),
        Err("expected 0 spaces before this token, found 1@10".into())
    );
    assert_eq!(
        layout("x {\n  a ,b\n}\n"),
        Err("expected 0 spaces before this token, found 1@8".into())
    );
    assert_eq!(
        layout("x {\n  }\n"),
        Err("expected 0 spaces before this token, found 2@6".into())
    );
}

fn header(src: &str, magic: &str, version: u32) -> Result<(), (String, String)> {
    let d = plain();
    let t = lex(src, &d).unwrap();
    Cursor::new(src, &t, SYN)
        .header(magic, version, &HDR)
        .map_err(|e| (e.code.as_str().to_owned(), e.msg))
}

#[test]
fn header_messages() {
    assert_eq!(header("sc.x 1\n", "sc.x", 1), Ok(()));
    let bad = |m: &str| ("TST0002".to_owned(), m.to_owned());
    assert_eq!(
        header("sc.y 1\n", "sc.x", 1),
        Err(bad("the text must start with `sc.x 1`"))
    );
    assert_eq!(
        header("sc.x 2\n", "sc.x", 1),
        Err(bad("the version 2 is not supported, only 1"))
    );
    assert_eq!(
        header("sc.x\n", "sc.x", 1),
        Err(bad("the version is missing after `sc.x`"))
    );
    // A syntax error after a good header keeps the dialect code.
    assert_eq!(
        header("sc.x 1 2\n", "sc.x", 1),
        Err((
            "TST0001".to_owned(),
            "expected the end of the line".to_owned()
        ))
    );
    assert_eq!(
        header("sc.x 1", "sc.x", 1),
        Err((
            "TST0001".to_owned(),
            "the text must end with a newline".to_owned()
        ))
    );
}

#[test]
fn region_and_loc_attributes() {
    let src = "#2 loc \"f.sv\" 3..9\n";
    let t = lex(src, &plain()).unwrap();
    let mut c = Cursor::new(src, &t, SYN);
    assert_eq!(c.region_tag().map(|r| r.0), Some(2));
    let l = c.loc().unwrap().unwrap();
    assert_eq!((l.file.as_str(), l.start, l.end), ("f.sv", 3, 9));
    assert!(c.loc().unwrap().is_none());
    c.end_of_line().unwrap();

    let src = "loc \"f\" 3 9\n";
    let t = lex(src, &plain()).unwrap();
    let e = Cursor::new(src, &t, SYN).loc().unwrap_err();
    assert_eq!(e.msg, "expected `..`");
}

#[test]
fn values_and_lists() {
    let src = "%a, %b, %c\n";
    let t = lex(src, &plain()).unwrap();
    let mut c = Cursor::new(src, &t, SYN);
    let v = c.values().unwrap();
    assert_eq!(
        v.iter().map(|n| n.name).collect::<Vec<_>>(),
        ["a", "b", "c"]
    );
    let mut c = Cursor::new(src, &t, SYN);
    let e = c.values_n(4).unwrap_err();
    assert_eq!(e.msg, "expected `,`");
    let src = "x\n";
    let t = lex(src, &plain()).unwrap();
    let e = Cursor::new(src, &t, SYN).value().unwrap_err();
    assert_eq!(e.msg, "expected a value such as `%0`");
}

#[cfg(feature = "testing")]
mod harness {
    use craft_api::diag::Diagnostic;

    use crate::harness::{assert_canonical, check_spans, mutate, runner};
    use crate::span::{Span, error_at};

    use super::SYN;

    #[test]
    fn mutate_applies_each_edit_kind() {
        let seed = b"abcdef";
        assert_eq!(mutate(seed, &[(0, 1, 0, 0)], &[]), b"accdef");
        assert_eq!(mutate(seed, &[(1, 1, 2, 0)], &[]), b"adef");
        assert_eq!(mutate(seed, &[(2, 4, 0, 0)], &[]), b"abcd");
        assert_eq!(mutate(seed, &[(3, 8, 1, 0)], &["X", "YZ"]), b"abYZcdef");
        assert_eq!(mutate(b"", &[(0, 5, 0, 0), (3, 5, 0, 0)], &["X"]), b"XX");
        assert_eq!(mutate(seed, &[(4, 0, 0, 0)], &[]), seed);
    }

    #[test]
    #[should_panic(expected = "not canonical")]
    fn assert_canonical_fails_on_a_change() {
        assert_canonical(&["a\n"], str::to_uppercase);
    }

    #[test]
    fn assert_canonical_accepts_identity() {
        assert_canonical(&["a\n", "b\n"], str::to_owned);
    }

    fn diag(start: usize, end: usize) -> Vec<Diagnostic> {
        vec![error_at(
            SYN,
            Span::from_range(start, end),
            "f",
            String::new(),
        )]
    }

    fn panic_text(r: std::thread::Result<()>) -> String {
        let payload = r.unwrap_err();
        payload
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| payload.downcast_ref::<&str>().map(|s| (*s).to_owned()))
            .unwrap()
    }

    #[test]
    fn check_spans_accepts_inside_and_refuses_outside() {
        check_spans(&diag(1, 3), "f", 3, &["TST0001"]);
        for (d, len, want) in [
            (diag(1, 4), 3, "span past the end"),
            (diag(3, 1), 9, "start after end"),
            (Vec::new(), 9, "without a diagnostic"),
        ] {
            let msg = panic_text(std::panic::catch_unwind(|| {
                check_spans(&d, "f", len, &["TST0001"]);
            }));
            assert!(msg.contains(want), "{msg}");
        }
        let r = std::panic::catch_unwind(|| check_spans(&diag(0, 1), "other", 3, &["TST0001"]));
        assert!(r.is_err());
        // A diagnostic of another code is a verifier's and may point at another file.
        check_spans(&diag(0, 99), "other", 3, &["TST0002"]);
    }

    #[test]
    fn check_spans_wants_a_location_from_reader_codes_only() {
        let bare = vec![Diagnostic::new(SYN, "no place")];
        let msg = panic_text(std::panic::catch_unwind(|| {
            check_spans(&bare, "f", 3, &["TST0001"]);
        }));
        assert!(msg.contains("no location"), "{msg}");
        // A code that is not the reader's may have none.
        check_spans(&bare, "f", 3, &["TST0002"]);
    }

    #[test]
    fn runner_is_deterministic() {
        let draw = |seed| {
            let out = std::cell::RefCell::new(Vec::new());
            runner(4, seed)
                .run(&(0u32..1000), |v| {
                    out.borrow_mut().push(v);
                    Ok(())
                })
                .unwrap();
            out.into_inner()
        };
        assert_eq!(draw(7), draw(7));
        assert_ne!(draw(7), draw(8));
    }
}
