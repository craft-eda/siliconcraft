//! Syntax colours for the source text of `SystemVerilog` snippets. No terminal code here.
//!
//! With the cargo feature `highlight` (not a default feature) a file is parsed once, whole, with
//! the tree-sitter grammar of `SystemVerilog` and the highlight query that the grammar crate
//! ships, so a block comment or a string that starts above a shown line is right. The result is
//! the list of coloured byte ranges. A file above `MAX_FILE_BYTES`, a parse that takes longer
//! than `MAX_PARSE_STEPS` calls of the progress callback of the parser (work, not time, so
//! the result does not depend on the machine; the parser stops there) and any error leave the
//! file without colours. Without the feature no file gets colours and no tree-sitter crate is
//! built. Only the 16 basic ANSI colours are used, so the theme of the terminal applies.

/// The coloured byte ranges of a file, in order and not overlapping.
pub type Classes = Vec<(std::ops::Range<usize>, Class)>;

/// A class of source text.
#[cfg_attr(
    not(feature = "highlight"),
    allow(dead_code, reason = "only the parser of the feature makes classes")
)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    /// A reserved word.
    Keyword,
    /// A number.
    Number,
    /// A string literal.
    String,
    /// A comment.
    Comment,
    /// A system task or function (`$display`).
    SystemTask,
    /// A compiler directive (`` `define ``) or the name of a macro use.
    Directive,
    /// A built-in data type or net type (`logic`, `int`, `wire`, `unsigned`).
    Type,
}

impl Class {
    /// The SGR parameters of the class: bold magenta, cyan, green, dim, yellow, blue and bold
    /// blue.
    #[must_use]
    pub fn sgr(self) -> &'static str {
        match self {
            Class::Keyword => "1;35",
            Class::Number => "36",
            Class::String => "32",
            Class::Comment => "2",
            Class::SystemTask => "33",
            Class::Directive => "34",
            Class::Type => "1;34",
        }
    }
}

/// Whether `file` names RTL source: `.sv`, `.svh`, `.v` or `.vh`.
#[must_use]
pub fn is_rtl(file: &str) -> bool {
    file.rsplit_once('.')
        .is_some_and(|(_, ext)| ["sv", "svh", "v", "vh"].contains(&ext))
}

/// The coloured byte ranges of `text`, in order and not overlapping, or `None` when the file
/// gets no colours.
#[cfg(not(feature = "highlight"))]
#[must_use]
pub fn classes(_text: &str) -> Option<Classes> {
    None
}

#[cfg(feature = "highlight")]
pub use parse::classes;

#[cfg(feature = "highlight")]
mod parse {
    use std::ops::ControlFlow;
    use std::sync::OnceLock;

    use streaming_iterator::StreamingIterator;
    use tree_sitter::{ParseOptions, Parser, Query, QueryCursor};

    use super::{Class, Classes};

    /// The largest file that is parsed, in bytes. A larger file gets no colours: its parse
    /// would cost more than a snippet is worth.
    pub const MAX_FILE_BYTES: usize = 1 << 20;

    /// The most calls of the progress callback of the parser for one file; the parser stops at
    /// the next call after it and the file gets no colours. It counts work, not time, so the
    /// colours do not depend on the speed of the machine.
    pub const MAX_PARSE_STEPS: usize = 1_000_000;

    /// The highlight query of the grammar crate (a copy, see its header) and our captures.
    const QUERY: &str = concat!(
        include_str!("highlight/highlights.scm"),
        "\n",
        include_str!("highlight/highlights-sc.scm")
    );

    /// The class of each capture name of the query; any other name stays uncoloured.
    fn class_of(name: &str) -> Option<Class> {
        match name {
            "keyword" => Some(Class::Keyword),
            "number" => Some(Class::Number),
            "string" => Some(Class::String),
            "comment" => Some(Class::Comment),
            "function.builtin" => Some(Class::SystemTask),
            "string.special" => Some(Class::Directive),
            "type" => Some(Class::Type),
            _ => None,
        }
    }

    fn query() -> Option<&'static Query> {
        static QUERY_CELL: OnceLock<Option<Query>> = OnceLock::new();
        QUERY_CELL
            .get_or_init(|| Query::new(&tree_sitter_systemverilog::LANGUAGE.into(), QUERY).ok())
            .as_ref()
    }

    /// The coloured byte ranges of `text`, in order and not overlapping, or `None` when the
    /// file is too large, the parse is over its budget or anything fails.
    ///
    /// Where captures cover the same text the shorter one wins (the more specific), and of
    /// equal ones the later pattern of the query; a capture with no class clears.
    #[must_use]
    pub fn classes(text: &str) -> Option<Classes> {
        if text.len() > MAX_FILE_BYTES {
            return None;
        }
        let query = query()?;
        let mut parser = Parser::new();
        parser
            .set_language(&tree_sitter_systemverilog::LANGUAGE.into())
            .ok()?;
        let bytes = text.as_bytes();
        let mut steps = 0usize;
        let mut progress = |_: &tree_sitter::ParseState| {
            steps += 1;
            if steps > MAX_PARSE_STEPS {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        };
        let tree = parser.parse_with_options(
            &mut |i, _| {
                if i < bytes.len() {
                    &bytes[i..]
                } else {
                    &[][..]
                }
            },
            None,
            Some(ParseOptions::new().progress_callback(&mut progress)),
        )?;
        let names = query.capture_names();
        let mut found: Vec<(usize, usize, usize, Option<Class>)> = Vec::new();
        let mut cursor = QueryCursor::new();
        let mut captures = cursor.captures(query, tree.root_node(), bytes);
        while let Some((m, i)) = captures.next() {
            let c = m.captures()[*i];
            let range = c.node.byte_range();
            found.push((
                range.start,
                range.end,
                m.pattern_index,
                names.get(c.index as usize).and_then(|n| class_of(n)),
            ));
        }
        // Longest first, so a shorter capture paints over it; of equal length the later
        // pattern paints last.
        found.sort_by_key(|(s, e, p, _)| (std::cmp::Reverse(e - s), *p));
        let mut paint = vec![0u8; text.len()];
        let code = |c: Option<Class>| match c {
            None => 0,
            Some(Class::Keyword) => 1,
            Some(Class::Number) => 2,
            Some(Class::String) => 3,
            Some(Class::Comment) => 4,
            Some(Class::SystemTask) => 5,
            Some(Class::Directive) => 6,
            Some(Class::Type) => 7,
        };
        for (s, e, _, c) in found {
            if s <= e && e <= paint.len() {
                paint[s..e].fill(code(c));
            }
        }
        let class = |b: u8| match b {
            1 => Some(Class::Keyword),
            2 => Some(Class::Number),
            3 => Some(Class::String),
            4 => Some(Class::Comment),
            5 => Some(Class::SystemTask),
            6 => Some(Class::Directive),
            7 => Some(Class::Type),
            _ => None,
        };
        let mut out: Classes = Vec::new();
        let mut i = 0;
        while i < paint.len() {
            let b = paint[i];
            let mut j = i + 1;
            while j < paint.len() && paint[j] == b {
                j += 1;
            }
            if let Some(c) = class(b) {
                out.push((i..j, c));
            }
            i = j;
        }
        Some(out)
    }
}

#[cfg(all(test, feature = "highlight"))]
#[allow(clippy::unwrap_used, reason = "test code")]
mod tests {
    use super::*;

    /// The classes of the pieces of `text` as `(piece, class)`.
    fn pieces(text: &str) -> Vec<(&str, Class)> {
        classes(text)
            .unwrap()
            .into_iter()
            .map(|(r, c)| (&text[r], c))
            .collect()
    }

    #[test]
    fn each_class_has_its_token() {
        let src = "`define W 8\nmodule m;\n  // note\n  wire [7:0] s = \"str\"; initial $display(\"x\", 8'hFF);\nendmodule\n";
        let got = pieces(src);
        let has =
            |piece: &str, class: Class| assert!(got.contains(&(piece, class)), "{piece}: {got:?}");
        has("`define", Class::Directive);
        has("module", Class::Keyword);
        has("endmodule", Class::Keyword);
        has("initial", Class::Keyword);
        has("// note", Class::Comment);
        has("\"str\"", Class::String);
        has("$display", Class::SystemTask);
        // the whole based number, and the types
        has("8'hFF", Class::Number);
        has("wire", Class::Type);
        // names have no colour
        assert!(!got.iter().any(|(p, _)| matches!(*p, "m" | "s")), "{got:?}");
    }

    #[test]
    fn a_macro_use_is_a_directive() {
        let got = pieces("module m;\n  `ifdef FOO\n  wire a;\n  `endif\nendmodule\n");
        assert!(got.contains(&("`ifdef", Class::Directive)), "{got:?}");
        assert!(got.contains(&("`endif", Class::Directive)), "{got:?}");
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
        at("32'd1", Class::Number, 2);
        at("$clog2", Class::SystemTask, 1);
        at("int", Class::Type, 1);
        at("unsigned", Class::Type, 1);
    }

    #[test]
    fn a_logic_declaration_with_a_based_number() {
        let got = pieces(
            "module m;\n  logic [7:0] x = 8'hFF;\n  int y = 'd5;\n  bit z = '0;\nendmodule\n",
        );
        let has =
            |piece: &str, class: Class| assert!(got.contains(&(piece, class)), "{piece}: {got:?}");
        has("logic", Class::Type);
        has("int", Class::Type);
        has("bit", Class::Type);
        has("8'hFF", Class::Number);
        has("'d5", Class::Number);
        has("'0", Class::Number);
        assert!(
            !got.iter().any(|(p, _)| matches!(*p, "x" | "y" | "z")),
            "{got:?}"
        );
    }

    /// The copy of the query is the file of the crate version in `Cargo.lock`: a bump of the
    /// crate fails here until the copy is renewed. It reads the cargo registry; without the
    /// source there it says so and passes.
    #[test]
    fn the_copied_query_is_the_file_of_the_locked_crate() {
        let dir = std::env::var("CARGO_MANIFEST_DIR")
            .expect("CARGO_MANIFEST_DIR is not set: run the tests with cargo test or nextest");
        let root = std::path::Path::new(&dir).join("../..");
        let lock = std::fs::read_to_string(root.join("Cargo.lock")).unwrap();
        let version = lock
            .split("[[package]]")
            .find(|p| p.contains("name = \"tree-sitter-systemverilog\""))
            .and_then(|p| p.lines().find_map(|l| l.strip_prefix("version = \"")))
            .and_then(|v| v.strip_suffix('"'))
            .unwrap()
            .to_owned();
        let home = std::env::var_os("CARGO_HOME")
            .map(std::path::PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| std::path::Path::new(&h).join(".cargo")))
            .unwrap();
        let found = std::fs::read_dir(home.join("registry/src"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|d| {
                d.path().join(format!(
                    "tree-sitter-systemverilog-{version}/queries/highlights.scm"
                ))
            })
            .find(|p| p.exists());
        let Some(path) = found else {
            eprintln!(
                "skipped: the source of tree-sitter-systemverilog {version} is not in the cargo registry"
            );
            return;
        };
        let theirs = std::fs::read_to_string(path).unwrap();
        let copy = include_str!("highlight/highlights.scm");
        let (header, body) = copy.split_once(";; ---- end of header ----\n").unwrap();
        assert!(
            header.contains(&format!("tree-sitter-systemverilog {version}")),
            "{header}"
        );
        assert_eq!(
            body, theirs,
            "renew highlights.scm from the crate {version}"
        );
    }

    #[test]
    fn a_block_comment_from_above_colours_the_shown_line() {
        let src =
            "module m;\n/* a comment\n   that goes on\n   and ends */ assign w = 1;\nendmodule\n";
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
        assert!(
            out.starts_with("\x1b[2m   and ends */\x1b[0m \x1b[1;35massign\x1b[0m w = "),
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
        let big = format!(
            "module m;\n{}endmodule\n",
            " ".repeat(super::parse::MAX_FILE_BYTES)
        );
        assert!(classes(&big).is_none());
        assert!(classes("module m;\nendmodule\n").is_some());
    }

    #[test]
    fn the_steps_of_the_largest_file_fit_the_bound() {
        // a file of the size limit, made of lines like the cva6 stub, parses within the steps
        let line =
            "  parameter int unsigned AddrWidth = (NumWords > 32'd1) ? $clog2(NumWords) : 32'd1,\n";
        let mut src = String::from("module m #(\n");
        while src.len() + line.len() < super::parse::MAX_FILE_BYTES - 64 {
            src.push_str(line);
        }
        src.push_str("  parameter X = 1\n);\nendmodule\n");
        assert!(src.len() <= super::parse::MAX_FILE_BYTES);
        assert!(classes(&src).is_some(), "the largest file is coloured");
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
