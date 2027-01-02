//! Fuzz entry point of the Word IR text reader.
//!
//! The entry point reads bytes as text, asserts that every span of a diagnostic is inside
//! the input, and for a text that parses asserts that printing it again is stable. The
//! reader never panics otherwise. The `fuzz/` crate (cargo-fuzz) and the bounded proptest
//! runs of the text module both call it.
//!
//! The seeds are the `sc.word` examples of the format page. [`constructs`] holds one check
//! per row of the construct table of the page, and a test requires that the seeds cover every
//! row, so the corpus of the long run (`cargo xtask fuzz word-text`) and the mutations of the
//! CI run start from texts that hold every construct.

use std::collections::BTreeSet;

use craft_db::Db;
use craft_irtext::harness::check_spans;

use crate::text::{parse, print};

const FILE: &str = "fuzz.wir";

/// The codes of the text reader; each has a span.
const READER_CODES: &[&str] = &[
    "WRD0201", "WRD0202", "WRD0203", "WRD0204", "WRD0205", "WRD0206", "WRD0207", "WRD0208",
    "WRD0115",
];

/// Parses `data` as text of the Word IR.
///
/// # Panics
/// Panics when a span lies outside the input, or when a parsed value does not print to a
/// text that parses to the same text again.
pub fn text(data: &[u8]) {
    let src = String::from_utf8_lossy(data);
    let mut db = Db::new();
    let mut t = db.begin();
    match parse(&src, FILE, &mut t) {
        Err(diags) => check_spans(&diags, FILE, src.len(), READER_CODES),
        Ok((ir, _)) => {
            let _ = t.commit("fuzz");
            let first = print(&ir, &db.snapshot().design);
            let mut t = db.begin();
            let again = match parse(&first, FILE, &mut t) {
                Ok((ir, _)) => ir,
                Err(d) => panic!("printed text does not parse: {d:?}\n{first}"),
            };
            let _ = t.commit("fuzz");
            assert_eq!(print(&again, &db.snapshot().design), first);
        }
    }
}

/// The page of the text form: the source of the seeds.
const PAGE: &str = include_str!("../../../docs/site/src/content/docs/formats/word-text.md");

/// The ` ```sc.word ` blocks of `page`, in order.
#[must_use]
pub fn blocks_of(page: &'static str) -> Vec<&'static str> {
    let mut out = Vec::new();
    let mut start = None;
    let mut at = 0;
    for line in page.split_inclusive('\n') {
        match (start, line.trim_end()) {
            (None, "```sc.word") => start = Some(at + line.len()),
            (Some(from), "```") => {
                out.push(&page[from..at]);
                start = None;
            }
            _ => {}
        }
        at += line.len();
    }
    out
}

/// The examples of the format page: valid texts that together hold every construct of the
/// construct table (see [`constructs`]).
#[must_use]
pub fn seeds() -> &'static [&'static str] {
    static SEEDS: std::sync::OnceLock<Vec<&'static str>> = std::sync::OnceLock::new();
    SEEDS.get_or_init(|| blocks_of(PAGE))
}

/// The construct rows that no example can show because the text is refused: they have a
/// negative test instead.
pub const REFUSED: &[&str] = &["hdr.version"];

/// The strings of a text, each with the word before its opening quote. The string is kept as
/// written, escapes included.
fn strings(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(off) = text[i..].find('"') {
        let open = i + off;
        let word = text[..open]
            .trim_end()
            .rsplit(char::is_whitespace)
            .next()
            .unwrap_or("")
            .to_owned();
        let mut raw = String::new();
        let mut chars = text[open + 1..].char_indices();
        let mut end = text.len();
        while let Some((k, c)) = chars.next() {
            if c == '"' {
                end = open + 1 + k;
                break;
            }
            raw.push(c);
            if c == '\\'
                && let Some((_, n)) = chars.next()
            {
                raw.push(n);
            }
        }
        out.push((word, raw));
        i = end + 1;
        if i >= text.len() {
            break;
        }
    }
    out
}

/// The name that a string of the text form holds: `\\` is one backslash, `\"` a quote.
/// Other escapes do not matter to the register grammar and give one character.
fn decode(raw: &str) -> String {
    let mut out = String::new();
    let mut it = raw.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('n') => out.push('\n'),
            Some('x') => {
                it.next();
                it.next();
                out.push('\u{1}');
            }
            Some(o) => out.push(o),
            None => out.push('\\'),
        }
    }
    out
}

/// The decoded names of the registers, latches and clock gates of the texts.
fn state_names(texts: &[&str]) -> Vec<String> {
    texts
        .iter()
        .flat_map(|t| strings(t))
        .filter(|(w, _)| matches!(w.as_str(), "reg" | "latch" | "clock_gate"))
        .map(|(_, raw)| decode(&raw))
        .collect()
}

/// Whether a line of a text is the op `word`, with results or without.
fn has_op(texts: &[&str], word: &str) -> bool {
    let with = format!(" = {word} ");
    let bare = format!("{word} ");
    texts.iter().any(|t| {
        t.lines()
            .any(|l| l.contains(&with) || l.trim_start().starts_with(&bare) || l.trim() == word)
    })
}

/// Whether a line of the op `word` (with results) holds all of `has` and none of `lacks`.
fn state_form(texts: &[&str], word: &str, has: &[&str], lacks: &[&str]) -> bool {
    let key = format!(" = {word} ");
    texts.iter().flat_map(|t| t.lines()).any(|l| {
        l.contains(&key)
            && has.iter().all(|h| l.contains(h))
            && !lacks.iter().any(|h| l.contains(h))
    })
}

fn any_text(texts: &[&str], f: impl Fn(&str) -> bool) -> bool {
    texts.iter().any(|t| f(t))
}

/// The selectors of a decoded name: the text between brackets that are not quoted. A quote
/// character is the backslash that the decoded name still holds.
fn selectors(name: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut open: Option<String> = None;
    let mut quoted = false;
    for c in name.chars() {
        if quoted {
            quoted = false;
        } else if c == '\\' {
            quoted = true;
        } else if c == '[' {
            open = Some(String::new());
        } else if c == ']' {
            out.extend(open.take());
        } else if let Some(o) = &mut open {
            o.push(c);
        }
    }
    out
}

/// Whether `name` holds the unquoted character `want` outside the brackets.
fn has_unquoted(name: &str, want: char) -> bool {
    let mut quoted = false;
    let mut inside = false;
    for c in name.chars() {
        if quoted {
            quoted = false;
        } else if c == '\\' {
            quoted = true;
        } else if c == '[' {
            inside = true;
        } else if c == ']' {
            inside = false;
        } else if c == want && !inside {
            return true;
        }
    }
    false
}

/// The callee of an `inst` line, if the line is one.
fn callee(line: &str) -> Option<&str> {
    line.split("inst \"").nth(1)?.split('"').next()
}

/// Whether a module of the text has state outside the single clock rule: a latch that no
/// clock gate of the module owns, or registers on two different clocks.
fn multi_clock(text: &str) -> bool {
    text.split("\nmodule \"").any(|m| {
        let gates = m.contains(" = clock_gate \"");
        let clocks: BTreeSet<&str> = m
            .lines()
            .filter(|l| l.contains(" = reg \""))
            .filter_map(|l| l.split("\" ").nth(1)?.split(',').next())
            .collect();
        !gates && (m.contains(" = latch \"") || clocks.len() > 1)
    })
}

type Check = Box<dyn Fn(&[&str]) -> bool>;

/// One check per row of the construct table of the format page: whether the texts hold the
/// construct. The id is the id of the row. The rows of [`REFUSED`] are not here.
#[must_use]
#[allow(clippy::too_many_lines, reason = "one check per row of the table")]
pub fn constructs() -> Vec<(String, Check)> {
    let mut v: Vec<(String, Check)> = Vec::new();
    let mut add = |id: &str, f: Check| v.push((id.to_owned(), f));
    add(
        "hdr",
        Box::new(|t| any_text(t, |x| x.starts_with("sc.word 1\n"))),
    );
    add(
        "lex.string",
        Box::new(|t| {
            let raws: Vec<String> = t.iter().flat_map(|x| strings(x)).map(|s| s.1).collect();
            ["\\\"", "\\\\", "\\n", "\\x"]
                .iter()
                .all(|e| raws.iter().any(|r| r.contains(e)))
                && raws.iter().any(|r| !r.is_ascii())
        }),
    );
    add("lex.hex", Box::new(|t| has_op(t, "const")));
    add(
        "lex.dec",
        Box::new(|t| has_op(t, "extract") && has_op(t, "replicate")),
    );
    add("lex.value", Box::new(|t| any_text(t, |x| x.contains(" %"))));
    add(
        "layout",
        Box::new(|t| any_text(t, |x| x.contains("{\n  %") && x.ends_with("}\n"))),
    );
    add(
        "region",
        Box::new(|t| {
            any_text(t, |x| {
                x.contains("dp_region #")
                    && x.lines()
                        .any(|l| l.starts_with("  ") && l.contains(" : i") && l.contains(" #"))
            })
        }),
    );
    add(
        "anchor",
        Box::new(|t| {
            any_text(t, |x| {
                x.contains(" anchor ") && x.contains(" high") && x.contains(" pad ")
            })
        }),
    );
    add("loc", Box::new(|t| any_text(t, |x| x.contains(" loc \""))));
    add(
        "module",
        Box::new(|t| any_text(t, |x| x.contains("\nmodule \""))),
    );
    add(
        "library",
        Box::new(|t| any_text(t, |x| x.contains("\nlibrary \""))),
    );
    add("type", Box::new(|t| any_text(t, |x| x.contains(" : i"))));
    add(
        "type.array",
        Box::new(|t| any_text(t, |x| x.contains(" : !array<"))),
    );
    add(
        "op.const.array",
        Box::new(|t| {
            any_text(t, |x| {
                x.lines()
                    .any(|l| l.contains(" = const 0x") && l.contains(" : !array<"))
            })
        }),
    );
    add("op.input", Box::new(|t| has_op(t, "input")));
    add(
        "op.output",
        Box::new(|t| any_text(t, |x| x.lines().any(|l| l.starts_with("  output \"")))),
    );
    add(
        "op.output.lib",
        Box::new(|t| any_text(t, |x| x.contains(" = output \""))),
    );
    for op in [
        "const",
        "undef",
        "add",
        "sub",
        "mul",
        "neg",
        "divu",
        "modu",
        "divs",
        "mods",
        "and",
        "or",
        "xor",
        "not",
        "and_r",
        "or_r",
        "xor_r",
        "shl",
        "shru",
        "shrs",
        "extract",
        "shiftx",
        "macc",
        "concat",
        "replicate",
        "zext",
        "sext",
        "mux",
        "onehot_mux",
        "tristate",
        "freeze",
        "array_create",
        "array_get",
        "array_inject",
        "bitcast",
        "memory",
        "read_port",
        "write_port",
    ] {
        let o = op.to_owned();
        add(&format!("op.{op}"), Box::new(move |t| has_op(t, &o)));
    }
    for p in [
        "eq", "ne", "ult", "ule", "ugt", "uge", "slt", "sle", "sgt", "sge",
    ] {
        let key = format!(" = icmp {p} ");
        add(
            &format!("op.icmp.{p}"),
            Box::new(move |t| any_text(t, |x| x.contains(&key))),
        );
    }
    let regs: [(&str, &[&str], &[&str]); 7] = [
        ("plain", &[], &[" en %", " rst "]),
        ("en", &[" en %"], &[" rst "]),
        ("sync", &[" rst sync "], &[" en %"]),
        ("async", &[" rst async "], &[" en %"]),
        ("en.sync", &[" en %", " rst sync "], &[]),
        ("en.async", &[" en %", " rst async "], &[]),
        ("en.sync_en", &[" en %", " rst sync_en "], &[]),
    ];
    for (id, has, lacks) in regs {
        add(
            &format!("reg.{id}"),
            Box::new(move |t| state_form(t, "reg", has, lacks)),
        );
    }
    add("latch", Box::new(|t| has_op(t, "latch")));
    add("clock_gate", Box::new(|t| has_op(t, "clock_gate")));
    add("clock.multi", Box::new(|t| any_text(t, multi_clock)));
    for (id, kind) in [("inst.module", "module"), ("inst.library", "library")] {
        add(
            id,
            Box::new(move |t| {
                any_text(t, |x| {
                    x.lines().filter_map(callee).any(|c| {
                        x.contains(&format!("\n{kind} \"{c}\" {{"))
                            || x.starts_with(&format!("{kind} \"{c}\" {{"))
                    })
                })
            }),
        );
    }
    add("name.item", Box::new(|t| !state_names(t).is_empty()));
    add(
        "name.list",
        Box::new(|t| state_names(t).iter().any(|n| has_unquoted(n, ','))),
    );
    add(
        "name.path",
        Box::new(|t| state_names(t).iter().any(|n| has_unquoted(n, '.'))),
    );
    add(
        "name.index",
        Box::new(|t| {
            state_names(t)
                .iter()
                .any(|n| selectors(n).iter().any(|s| !s.contains(':')))
        }),
    );
    add(
        "name.range",
        Box::new(|t| {
            let ends: Vec<(i64, i64)> = state_names(t)
                .iter()
                .flat_map(|n| selectors(n))
                .filter_map(|s| {
                    let (a, b) = s.split_once(':')?;
                    Some((a.parse().ok()?, b.parse().ok()?))
                })
                .collect();
            ends.iter().any(|(a, b)| a > b) && ends.iter().any(|(a, b)| a < b)
        }),
    );
    add(
        "name.dims",
        Box::new(|t| state_names(t).iter().any(|n| n.contains("]["))),
    );
    add(
        "name.escape",
        Box::new(|t| state_names(t).iter().any(|n| n.contains('\\'))),
    );
    add(
        "name.genblk",
        Box::new(|t| state_names(t).iter().any(|n| n.contains("genblk"))),
    );
    v
}

/// The ids of the rows that the texts do not hold, in table order.
#[must_use]
pub fn uncovered(texts: &[&str]) -> Vec<String> {
    constructs()
        .into_iter()
        .filter(|(_, f)| !f(texts))
        .map(|(id, _)| id)
        .collect()
}
