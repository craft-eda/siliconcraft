//! Property tests of the lexer, the parser, the completer, the highlighter and the hint.
//! They run with the fixed seed of `cargo xtask ci` (`PROPTEST_RNG_SEED`).

use std::sync::LazyLock;

use proptest::prelude::*;

use super::catalog::Catalog;
use super::complete::{complete, highlight, hint};
use super::lex::{lex, quote};
use super::line::{Line, parse};

static CATALOG: LazyLock<Catalog> = LazyLock::new(super::line::tests::catalog);

/// Lines with the characters that matter: quotes, backslashes, dashes, dots, equals signs,
/// white space, and some multi-byte characters.
fn line() -> impl Strategy<Value = String> {
    "[a-z0-9_.=\\-'\"\\\\ \t\u{e9}\u{fc}\u{1F600}/]{0,40}"
}

/// Lines built from words of the real vocabulary, so the parser and the completer reach
/// the option and value paths.
fn vocab_line() -> impl Strategy<Value = String> {
    let word = prop_oneof![
        Just("db.stats".to_owned()),
        Just("db".to_owned()),
        Just("io.read_bookshelf".to_owned()),
        Just("io.write_def".to_owned()),
        Just("--nodes".to_owned()),
        Just("--def-version".to_owned()),
        Just("--set".to_owned()),
        Just("--help".to_owned()),
        Just("6.0".to_owned()),
        Just("set".to_owned()),
        Just("run.seed=3".to_owned()),
        Just("save".to_owned()),
        Just("undo".to_owned()),
        Just("\"a b".to_owned()),
        Just("'x'".to_owned()),
        "[a-z\\-]{0,6}",
    ];
    prop::collection::vec(word, 0..6).prop_map(|w| w.join(" "))
}

proptest! {
    #[test]
    fn lex_spans_are_ordered_and_on_char_boundaries(s in line()) {
        let l = lex(&s);
        let mut at = 0;
        for w in &l.words {
            prop_assert!(w.start >= at, "overlap in {s:?}");
            prop_assert!(w.start <= w.end && w.end <= s.len());
            prop_assert!(s.is_char_boundary(w.start) && s.is_char_boundary(w.end));
            at = w.end;
        }
    }

    #[test]
    fn quote_and_lex_round_trip(text in "\\PC{0,20}") {
        let l = lex(&quote(&text));
        prop_assert!(!l.open);
        prop_assert_eq!(l.words.len(), 1);
        prop_assert_eq!(&l.words[0].text, &text);
        // Several words keep their order and their text.
        let joined = format!("{} {}", quote(&text), quote("z z"));
        let l = lex(&joined);
        prop_assert_eq!(l.words.len(), 2);
        prop_assert_eq!(&l.words[0].text, &text);
        prop_assert_eq!(l.words[1].text.as_str(), "z z");
    }

    #[test]
    fn parse_never_panics(s in prop_oneof![line(), vocab_line()]) {
        match parse(&CATALOG, &s) {
            Ok(Line::Run { id, .. }) => prop_assert!(CATALOG.cmds().any(|c| c.id == id)),
            Ok(_) => {}
            Err(e) => prop_assert!(!e.0.is_empty()),
        }
    }

    #[test]
    fn complete_never_panics_and_replaces_inside_the_line(
        s in prop_oneof![line(), vocab_line()],
        pos in 0_usize..60,
    ) {
        for c in complete(&CATALOG, &s, pos) {
            prop_assert!(c.start <= s.len(), "{c:?} in {s:?}");
            prop_assert!(s.is_char_boundary(c.start), "{c:?} in {s:?}");
            prop_assert!(!c.value.is_empty());
        }
    }

    #[test]
    fn highlight_covers_the_line_exactly(s in prop_oneof![line(), vocab_line()]) {
        let joined: String = highlight(&CATALOG, &s).into_iter().map(|(_, t)| t).collect();
        prop_assert_eq!(joined, s.clone());
        let _ = hint(&CATALOG, &s);
    }
}
