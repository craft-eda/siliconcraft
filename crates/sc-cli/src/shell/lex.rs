//! Splits a line into words. No terminal code here.
//!
//! Words are separated by white space. Single quotes keep everything; inside double quotes a
//! backslash escapes only `"` and `\` (any other backslash is kept, so `"\d+"` is `\d+`);
//! outside quotes a backslash escapes the next character.
//! There is no variable, no comment and no other expansion: the shell has no scripting.

/// One word of a line, with the byte range it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Word {
    /// The text with quotes and escapes removed.
    pub text: String,
    /// First byte of the word in the line, including an opening quote.
    pub start: usize,
    /// One past the last byte of the word in the line.
    pub end: usize,
}

/// The words of a line, and whether the last one is still open (an unclosed quote or a
/// trailing backslash).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Lexed {
    pub words: Vec<Word>,
    pub open: bool,
}

/// Splits `line` into words.
pub(crate) fn lex(line: &str) -> Lexed {
    let mut words = Vec::new();
    let mut cur: Option<Word> = None;
    let mut quote: Option<char> = None;
    let mut escape = false;
    let mut dq_escape = false;
    for (i, c) in line.char_indices() {
        let next = i + c.len_utf8();
        if dq_escape {
            dq_escape = false;
            if let Some(w) = cur.as_mut() {
                // Inside double quotes only `"` and `\` are escaped; any other backslash stays.
                if c != '"' && c != '\\' {
                    w.text.push('\\');
                }
                w.text.push(c);
                w.end = next;
            }
            continue;
        }
        if escape {
            escape = false;
            if let Some(w) = cur.as_mut() {
                w.text.push(c);
                w.end = next;
            }
            continue;
        }
        match (quote, c) {
            (Some(q), _) if c == q => {
                quote = None;
                if let Some(w) = cur.as_mut() {
                    w.end = next;
                }
            }
            (Some('"'), '\\') => {
                dq_escape = true;
                if let Some(w) = cur.as_mut() {
                    w.end = next;
                }
            }
            (Some(_), _) => {
                if let Some(w) = cur.as_mut() {
                    w.text.push(c);
                    w.end = next;
                }
            }
            (None, c) if c.is_whitespace() => {
                words.extend(cur.take());
            }
            (None, c) => {
                let w = cur.get_or_insert_with(|| Word {
                    text: String::new(),
                    start: i,
                    end: i,
                });
                w.end = next;
                match c {
                    '\'' | '"' => quote = Some(c),
                    '\\' => escape = true,
                    _ => w.text.push(c),
                }
            }
        }
    }
    let open = quote.is_some() || escape || dq_escape;
    words.extend(cur);
    Lexed { words, open }
}

/// Writes `s` so that [`lex`] reads it back as one word.
pub(crate) fn quote(s: &str) -> String {
    let plain = !s.is_empty()
        && s.chars()
            .all(|c| !c.is_whitespace() && !matches!(c, '\'' | '"' | '\\'));
    if plain {
        s.to_owned()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(line: &str) -> Vec<String> {
        lex(line).words.into_iter().map(|w| w.text).collect()
    }

    #[test]
    fn splits_on_white_space() {
        assert_eq!(texts("  a  b\tc "), ["a", "b", "c"]);
        assert_eq!(texts("   ").len(), 0);
    }

    #[test]
    fn quotes_and_escapes() {
        assert_eq!(texts(r#"a "b c" 'd e' f\ g"#), ["a", "b c", "d e", "f g"]);
        assert_eq!(texts(r#""a\"b\\c""#), [r#"a"b\c"#]);
        assert_eq!(texts("'a\\b'"), ["a\\b"]);
        // In double quotes a backslash escapes only `"` and `\`; otherwise it is kept.
        assert_eq!(texts(r#""\d+""#), [r"\d+"]);
        assert_eq!(texts(r#""a\ b""#), [r"a\ b"]);
        assert_eq!(texts(r#""x\\y""#), [r"x\y"]);
        assert_eq!(texts(r#""q\"r""#), [r#"q"r"#]);
        assert_eq!(texts("x\"y z\"w"), ["xy zw"]);
    }

    #[test]
    fn open_quote_is_reported_not_dropped() {
        let l = lex("a \"b c");
        assert!(l.open);
        assert_eq!(l.words.last().unwrap().text, "b c");
        assert!(lex("a\\").open);
        assert!(!lex("a 'b'").open);
    }

    #[test]
    fn spans_cover_the_source() {
        let line = "ab \"c d\" e";
        let l = lex(line);
        let spans: Vec<&str> = l.words.iter().map(|w| &line[w.start..w.end]).collect();
        assert_eq!(spans, ["ab", "\"c d\"", "e"]);
    }

    #[test]
    fn quote_round_trips() {
        for s in ["plain", "a b", "it's", "q\"x", "back\\slash", "", "-x"] {
            assert_eq!(texts(&quote(s)), [s.to_owned()], "{s:?}");
        }
    }

    #[test]
    fn multibyte_text_is_kept() {
        assert_eq!(texts("é \"ü ö\""), ["é", "ü ö"]);
    }
}
