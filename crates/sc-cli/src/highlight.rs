//! Syntax colours for the source text of SystemVerilog snippets, from the tree-sitter grammar
//! of Verilog and its highlighter. No terminal code here.
//!
//! A file is parsed once, whole, so a block comment or a string that starts above a shown line
//! is right; the result is the list of coloured byte ranges. A file above
//! [`MAX_FILE_BYTES`], a parse that takes longer than [`PARSE_BUDGET`] and any error leave the
//! file without colours. Only the 16 basic ANSI colours are used, so the theme of the terminal
//! applies.

use std::ops::Range;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use tree_sitter_highlight::{Highlight, HighlightConfiguration, HighlightEvent, Highlighter};

/// The largest file that is parsed, in bytes. A larger file gets no colours: its parse would
/// cost more than a snippet is worth.
pub const MAX_FILE_BYTES: usize = 1 << 20;

/// The most time the parse of one file may take. A file that needs more gets no colours.
pub const PARSE_BUDGET: Duration = Duration::from_millis(500);

/// A class of source text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    /// A reserved word.
    Keyword,
    /// A number: plain, based, real, unbased and unsized, or a time literal.
    Number,
    /// A string literal.
    String,
    /// A comment.
    Comment,
    /// A system task or function (`$display`).
    SystemTask,
    /// A compiler directive (`` `define ``) or a macro use.
    Directive,
}

impl Class {
    /// The SGR parameters of the class: bold magenta, cyan, green, dim, yellow and blue.
    #[must_use]
    pub fn sgr(self) -> &'static str {
        match self {
            Class::Keyword => "1;35",
            Class::Number => "36",
            Class::String => "32",
            Class::Comment => "2",
            Class::SystemTask => "33",
            Class::Directive => "34",
        }
    }
}

/// The capture names of the query, in the order of [`Class`] as the highlighter numbers them.
const NAMES: [(&str, Class); 6] = [
    ("keyword", Class::Keyword),
    ("number", Class::Number),
    ("string", Class::String),
    ("comment", Class::Comment),
    ("function.builtin", Class::SystemTask),
    ("preprocessor", Class::Directive),
];

/// Tokens of the grammar that are no reserved words: the units of a time literal and a few
/// names that the grammar lists as tokens.
const NOT_KEYWORDS: [&str; 10] = [
    "s",
    "ms",
    "us",
    "ns",
    "ps",
    "fs",
    "std",
    "option",
    "type_option",
    "none",
];

/// The query: the reserved words are the word-like anonymous tokens of the grammar (so the set
/// is that of the grammar), the rest are named nodes.
fn query() -> String {
    let types: Vec<serde_json::Value> =
        serde_json::from_str(tree_sitter_verilog::NODE_TYPES).unwrap_or_default();
    let word = |t: &str| {
        t.chars().next().is_some_and(|c| c.is_ascii_lowercase())
            && t.chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    };
    let mut keywords = Vec::new();
    let mut directives = Vec::new();
    for t in &types {
        if t["named"].as_bool() != Some(false) {
            continue;
        }
        let Some(ty) = t["type"].as_str() else {
            continue;
        };
        if !word(ty) || NOT_KEYWORDS.contains(&ty) {
            continue;
        }
        if ty.starts_with("directive_") {
            directives.push(ty);
        } else {
            keywords.push(ty);
        }
    }
    keywords.sort_unstable();
    keywords.dedup();
    directives.sort_unstable();
    directives.dedup();
    let list = |v: &[&str]| {
        v.iter()
            .map(|k| format!("\"{k}\""))
            .collect::<Vec<_>>()
            .join(" ")
    };
    format!(
        "[{}] @keyword\n[{}] @preprocessor\n(text_macro_usage) @preprocessor\n\
         [(integral_number) (real_number) (unbased_unsized_literal) (time_literal)] @number\n\
         [(string_literal) (double_quoted_string)] @string\n\
         (comment) @comment\n\
         (system_tf_identifier) @function.builtin\n",
        list(&keywords),
        list(&directives)
    )
}

fn config() -> Option<&'static HighlightConfiguration> {
    static CONFIG: OnceLock<Option<HighlightConfiguration>> = OnceLock::new();
    CONFIG
        .get_or_init(|| {
            let mut c = HighlightConfiguration::new(
                tree_sitter_verilog::LANGUAGE.into(),
                "verilog",
                &query(),
                "",
                "",
            )
            .ok()?;
            c.configure(&NAMES.map(|(n, _)| n));
            Some(c)
        })
        .as_ref()
}

/// Whether `file` names RTL source: `.sv`, `.svh`, `.v` or `.vh`.
#[must_use]
pub fn is_rtl(file: &str) -> bool {
    file.rsplit_once('.')
        .is_some_and(|(_, ext)| ["sv", "svh", "v", "vh"].contains(&ext))
}

/// The coloured byte ranges of `text`, in order and not overlapping, or `None` when the file is
/// too large, the parse is over its budget or anything fails.
#[must_use]
pub fn classes(text: &str) -> Option<Vec<(Range<usize>, Class)>> {
    if text.len() > MAX_FILE_BYTES {
        return None;
    }
    let config = config()?;
    let cancel = AtomicUsize::new(0);
    let (done, wait) = mpsc::channel::<()>();
    std::thread::scope(|scope| {
        // The watchdog cancels the parse when the budget is over; the main thread ends it by
        // dropping `done`.
        let flag = &cancel;
        scope.spawn(move || {
            if wait.recv_timeout(PARSE_BUDGET) == Err(mpsc::RecvTimeoutError::Timeout) {
                flag.store(1, Ordering::Relaxed);
            }
        });
        let result = run(config, text, &cancel);
        drop(done);
        result
    })
}

fn run(
    config: &HighlightConfiguration,
    text: &str,
    cancel: &AtomicUsize,
) -> Option<Vec<(Range<usize>, Class)>> {
    let mut highlighter = Highlighter::new();
    let events = highlighter
        .highlight(config, text.as_bytes(), None, Some(cancel), |_| None)
        .ok()?;
    let mut out: Vec<(Range<usize>, Class)> = Vec::new();
    let mut stack: Vec<Highlight> = Vec::new();
    for event in events {
        match event.ok()? {
            HighlightEvent::HighlightStart(h) => stack.push(h),
            HighlightEvent::HighlightEnd => {
                stack.pop();
            }
            HighlightEvent::Source { start, end } => {
                if let Some(h) = stack.last()
                    && let Some((_, class)) = NAMES.get(h.0)
                    && start < end
                    && end <= text.len()
                {
                    match out.last_mut() {
                        Some((range, last)) if *last == *class && range.end == start => {
                            range.end = end;
                        }
                        _ => out.push((start..end, *class)),
                    }
                }
            }
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The classes of the pieces of `text` as `(piece, class)`.
    fn pieces(text: &str) -> Vec<(&str, Class)> {
        classes(text)
            .expect("the file is coloured")
            .into_iter()
            .map(|(r, c)| (&text[r], c))
            .collect()
    }

    #[test]
    fn each_class_has_its_token() {
        let src = "`define W 8\nmodule m;\n  // note\n  wire [7:0] s = \"str\"; initial $display(\"x\", 8'hFF, '0, 1.5);\nendmodule\n";
        let got = pieces(src);
        let has =
            |piece: &str, class: Class| assert!(got.contains(&(piece, class)), "{piece}: {got:?}");
        has("`define", Class::Directive);
        has("module", Class::Keyword);
        has("endmodule", Class::Keyword);
        has("wire", Class::Keyword);
        has("// note", Class::Comment);
        has("\"str\"", Class::String);
        has("$display", Class::SystemTask);
        has("8'hFF", Class::Number);
        has("'0", Class::Number);
        has("1.5", Class::Number);
        // names stay uncoloured
        assert!(!got.iter().any(|(p, _)| *p == "m" || *p == "s"), "{got:?}");
    }

    #[test]
    fn a_line_of_the_cva6_stub() {
        let line =
            "parameter int unsigned AddrWidth = (NumWords > 32'd1) ? $clog2(NumWords) : 32'd1,";
        let src = format!("module m #(\n  {line}\n  parameter X = 1\n);\nendmodule\n");
        let got = pieces(&src);
        let at = |piece: &str, class: Class, n: usize| {
            assert_eq!(
                got.iter().filter(|g| **g == (piece, class)).count(),
                n,
                "{piece}: {got:?}"
            );
        };
        at("parameter", Class::Keyword, 2);
        at("int", Class::Keyword, 1);
        at("unsigned", Class::Keyword, 1);
        at("32'd1", Class::Number, 2);
        at("$clog2", Class::SystemTask, 1);
    }

    #[test]
    fn a_block_comment_from_above_colours_the_shown_line() {
        let src = "module m;\n/* a comment\n   that goes on\n   and ends */ wire w;\nendmodule\n";
        let got = pieces(src);
        assert!(
            got.contains(&(
                "/* a comment\n   that goes on\n   and ends */",
                Class::Comment
            )),
            "{got:?}"
        );
        // the third line starts inside the comment
        let base = src.find("   and ends").unwrap();
        let line = &src[base..src[base..].find('\n').map_or(src.len(), |i| base + i)];
        let classes = classes(src).unwrap();
        let out = crate::snippet::colour_line_for_test(line, base, &classes);
        assert_eq!(
            out, "\x1b[2m   and ends */\x1b[0m \x1b[1;35mwire\x1b[0m w;",
            "{out:?}"
        );
    }

    #[test]
    fn rtl_files_are_found_by_extension() {
        for f in ["a.sv", "b.svh", "c.v", "d.vh", "CC/src/x.sv"] {
            assert!(is_rtl(f), "{f}");
        }
        for f in ["a.lib", "b.sdc", "sv", "c.svx"] {
            assert!(!is_rtl(f), "{f}");
        }
    }

    #[test]
    fn a_large_file_gets_no_colours() {
        let big = format!("module m;\n{}endmodule\n", " ".repeat(MAX_FILE_BYTES));
        assert!(classes(&big).is_none());
        assert!(classes("module m;\nendmodule\n").is_some());
    }

    #[test]
    fn bad_input_never_panics() {
        for src in [
            "",
            "\u{0}\u{1}",
            "`",
            "module \"unterminated",
            "/* open",
            "\u{e9}\u{e9}\u{e9} ;;; (((",
        ] {
            let _ = classes(src);
        }
    }
}
