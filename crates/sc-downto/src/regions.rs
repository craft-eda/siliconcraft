//! The regions that comment directives switch off, such as the text between
//! `-- synthesis translate_off` and `-- synthesis translate_on`.
//!
//! `downto` reads that text. [`skip`] puts spaces in its place before `downto` sees it, so every
//! byte offset and line number stays as it is.

use std::borrow::Cow;

use downto::{Kind, SourceId};

use crate::{Source, Unsupported};

/// The first word of a directive, and the second word that starts and that ends a region.
const DIRECTIVES: [[&str; 3]; 6] = [
    ["synthesis", "translate_off", "translate_on"],
    ["synthesis", "synthesis_off", "synthesis_on"],
    ["synopsys", "translate_off", "translate_on"],
    ["synopsys", "synthesis_off", "synthesis_on"],
    ["pragma", "translate_off", "translate_on"],
    ["pragma", "synthesis_off", "synthesis_on"],
];

/// A directive, with its row in [`DIRECTIVES`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Directive {
    /// The start of a region.
    Off(usize),
    /// The end of a region.
    On(usize),
}

/// The directive in the text of a comment: its first two words, in any case.
fn directive(comment: &str) -> Option<Directive> {
    let mut words = comment
        .get(2..)?
        .split_whitespace()
        .map(|w| w.trim_end_matches("*/").to_lowercase());
    let (first, second) = (words.next()?, words.next()?);
    DIRECTIVES
        .iter()
        .enumerate()
        .filter(|(_, [common, ..])| first == *common)
        .find_map(|(row, [_, off, on])| match &*second {
            word if word == *off => Some(Directive::Off(row)),
            word if word == *on => Some(Directive::On(row)),
            _ => None,
        })
}

/// The comments that switch the text after them off. `downto` reads that text, so what it declares
/// and drives would be in the design.
pub(crate) fn unskipped(source: &Source<'_>) -> Vec<Unsupported> {
    let mut found = Vec::new();
    let lexed = downto::lex(downto::Source {
        id: SourceId(0),
        text: source.text,
    });
    for token in lexed.tokens {
        let range = token.span.range;
        let text = source.text.get(range.clone()).unwrap_or_default();
        if token.kind == Kind::Comment && matches!(directive(text), Some(Directive::Off(_))) {
            found.push(Unsupported {
                construct: "translate_off directive: not in downto".to_owned(),
                path: source.path.into(),
                range: range.start..range.start + text.trim_end().len(),
            });
        }
    }
    found
}

/// The text of `source` with a space for each byte of a region, its two directives included. Line
/// ends stay. Only a `--` comment is a directive. A region ends at the first directive that ends
/// its own spelling, and any other directive in it is skipped text. The number is the regions.
///
/// # Errors
///
/// Every directive that has no other half.
pub(crate) fn skip<'a>(source: &Source<'a>) -> Result<(Cow<'a, str>, usize), Vec<Unsupported>> {
    let text = source.text;
    let unbalanced = |start: usize, construct: &str| {
        let line = text[start..].lines().next().unwrap_or_default();
        Unsupported {
            construct: construct.to_owned(),
            path: source.path.into(),
            range: start..start + line.trim_end().len(),
        }
    };
    let mut errors = Vec::new();
    let mut out = String::new();
    let (mut copied, mut regions) = (0, 0);
    let mut open = None;
    let lexed = downto::lex(downto::Source {
        id: SourceId(0),
        text,
    });
    for token in lexed.tokens {
        let range = token.span.range;
        let comment = &text[range.clone()];
        if token.kind != Kind::Comment || !comment.starts_with("--") {
            continue;
        }
        match (directive(comment), open) {
            (Some(Directive::Off(row)), None) => open = Some((row, range.start)),
            (Some(Directive::On(row)), Some((start_row, start))) if row == start_row => {
                out.push_str(&text[copied..start]);
                out.extend(text[start..range.end].bytes().map(|b| match b {
                    b'\n' | b'\r' => char::from(b),
                    _ => ' ',
                }));
                copied = range.end;
                regions += 1;
                open = None;
            }
            (Some(Directive::On(_)), None) => errors.push(unbalanced(
                range.start,
                "translate_on directive without a translate_off before it",
            )),
            _ => {}
        }
    }
    if let Some((_, start)) = open {
        errors.push(unbalanced(
            start,
            "translate_off directive without a translate_on after it",
        ));
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    if copied == 0 {
        return Ok((Cow::Borrowed(text), 0));
    }
    out.push_str(&text[copied..]);
    Ok((Cow::Owned(out), regions))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "test code")]

    use super::*;

    fn run(text: &str) -> Result<Cow<'_, str>, Vec<Unsupported>> {
        let source = Source {
            library: "work",
            path: "top.vhd",
            text,
        };
        skip(&source).map(|(text, _)| text)
    }

    /// Checks that `text` is refused for the constructs `want`, each with the text at its place.
    #[track_caller]
    fn unbalanced(text: &str, want: &[(&str, &str)]) {
        let errors = run(text).unwrap_err();
        let got: Vec<_> = errors
            .iter()
            .map(|e| (&*e.construct, &text[e.range.clone()]))
            .collect();
        assert_eq!(got, want);
    }

    const NO_ON: &str = "translate_off directive without a translate_on after it";
    const NO_OFF: &str = "translate_on directive without a translate_off before it";

    #[test]
    fn a_region_is_blank_and_its_line_ends_and_length_stay() {
        let text = "a -- pragma translate_off\r\n\tb\u{e9}\n-- pragma translate_on\nc";
        let out = run(text).unwrap();
        let blank = |n| " ".repeat(n);
        // The tab and the two bytes of the letter are three spaces.
        let want = format!("a {}\r\n{}\n{}\nc", blank(23), blank(4), blank(22));
        assert_eq!(out, want);
        assert_eq!(out.len(), text.len());
    }

    #[test]
    fn every_spelling_is_known_in_any_case_and_several_regions_are_skipped() {
        for [common, off, on] in DIRECTIVES {
            let text =
                format!("a\n--{common} {off}\nb\n--  {common}\t{on} now\nc\n").to_uppercase();
            let twice = text.repeat(2);
            let out = run(&twice).unwrap();
            let words: Vec<_> = out.split_whitespace().collect();
            assert_eq!(words, ["A", "C", "A", "C"], "{common} {off}");
        }
    }

    #[test]
    fn a_region_ends_at_the_first_end_of_its_own_spelling() {
        let text = "-- pragma translate_off\na\n-- pragma translate_off\n\
                    -- synopsys translate_on\nb\n-- pragma synthesis_on\nc\n\
                    -- pragma translate_on\nd";
        assert_eq!(run(text).unwrap().trim(), "d");
    }

    #[test]
    fn a_directive_without_its_other_half_is_an_error_at_its_place() {
        let (off, on) = ("-- pragma translate_off", "-- pragma translate_on");
        unbalanced(&format!("a {off} \nb"), &[(NO_ON, off)]);
        unbalanced(&format!("a\n{on}\r\nb"), &[(NO_OFF, on)]);
        unbalanced(
            &format!("{on}\n{off}\n{on}\n{on}\n{off}\n-- synopsys translate_on"),
            &[(NO_OFF, on), (NO_OFF, on), (NO_ON, off)],
        );
    }

    #[test]
    fn the_words_in_a_literal_or_a_block_comment_are_no_directive() {
        for text in [
            "s := \"-- pragma translate_off\";",
            "s := \"a\"\"-- pragma translate_off\";",
            "s := \\-- pragma translate_off\\;",
            "/* pragma translate_off */",
            "/* a\n-- pragma translate_off\n*/",
            "-- see pragma translate_off",
            "-- pragma translate_offset",
        ] {
            assert!(
                matches!(run(text), Ok(Cow::Borrowed(t)) if t == text),
                "{text}"
            );
        }
        // Two dashes in a character or string literal do not hide the directive after it.
        for before in ["'-'", "\"--\"", "'\"'", "/* -- */", "x'('-')"] {
            let text = format!("{before} -- pragma translate_off");
            unbalanced(&text, &[(NO_ON, "-- pragma translate_off")]);
        }
    }
}
