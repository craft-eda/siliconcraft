//! The format page of the text form (`formats/word-text.md`) is normative, so its examples must
//! be real: every ` ```sc.word ` block parses and prints back byte-identical, and a block is
//! followed by an ` ```expect ` block that states its result.

#![allow(clippy::unwrap_used, reason = "a test panics on failure")]

use std::path::Path;

use sc_db::Db;
use sc_word::{parse, print};

const PAGE: &str = "../../docs/site/src/content/docs/formats/word-text.md";

/// The fenced blocks of the page: language word, first line number (1-based), body.
fn blocks(page: &str) -> Vec<(String, usize, String)> {
    let mut out = Vec::new();
    let mut open: Option<(String, usize, String)> = None;
    for (i, line) in page.lines().enumerate() {
        match (&mut open, line.strip_prefix("```")) {
            (None, Some(lang)) => open = Some((lang.trim().to_owned(), i + 2, String::new())),
            (Some(_), Some("")) => out.extend(open.take()),
            (Some((_, _, body)), _) => {
                body.push_str(line);
                body.push('\n');
            }
            (None, None) => {}
        }
    }
    assert!(open.is_none(), "a code block of the page is not closed");
    out
}

fn page() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(PAGE);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

#[test]
fn every_page_block_parses() {
    let page = page();
    let all = blocks(&page);
    let words: Vec<_> = all.iter().filter(|b| b.0 == "sc.word").collect();
    assert!(
        words.len() >= 20,
        "the page has {} sc.word blocks",
        words.len()
    );
    for (_, line, text) in words {
        let mut db = Db::new();
        let mut txn = db.begin();
        let (ir, _) = parse(text, "page", &mut txn)
            .unwrap_or_else(|d| panic!("the block at line {line} does not parse: {d:#?}"));
        let _ = txn.commit("parse");
        let printed = print(&ir, &db.snapshot().design);
        assert_eq!(&printed, text, "the block at line {line} is not canonical");
    }
}

#[test]
fn every_page_example_has_a_stated_result() {
    let page = page();
    let all = blocks(&page);
    for (i, (lang, line, _)) in all.iter().enumerate() {
        if lang == "sc.word" {
            let next = all.get(i + 1).map(|b| b.0.as_str());
            assert_eq!(
                next,
                Some("expect"),
                "the block at line {line} has no expect block"
            );
        }
        if lang == "expect" {
            let prev = i.checked_sub(1).map(|j| all[j].0.as_str());
            assert_eq!(
                prev,
                Some("sc.word"),
                "the expect block at line {line} follows no example"
            );
        }
    }
}
