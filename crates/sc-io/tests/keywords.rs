//! Every keyword of the published references is classified by the construct tables.
#![allow(clippy::unwrap_used, reason = "test code")]

use sc_io::coverage::{Construct, lookup};

fn keywords(text: &str) -> Vec<&str> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect()
}

/// The names in `list` that no row of `table` matches, in any context.
fn unclassified<'a>(table: &[Construct], list: &'a [&'a str]) -> Vec<&'a str> {
    let mut contexts: Vec<&str> = table.iter().map(|c| c.context).collect();
    contexts.sort_unstable();
    contexts.dedup();
    list.iter()
        .copied()
        .filter(|name| !contexts.iter().any(|c| lookup(table, c, name).is_some()))
        .collect()
}

#[test]
fn every_lef_keyword_is_classified() {
    let text = include_str!("data/lef-keywords.txt");
    let list = keywords(text);
    assert!(
        list.len() > 200,
        "keyword list is too short: {}",
        list.len()
    );
    assert_eq!(
        unclassified(sc_io::lef::CONSTRUCTS, &list),
        Vec::<&str>::new()
    );
}

#[test]
fn every_liberty_keyword_is_classified() {
    let text = include_str!("data/liberty-keywords.txt");
    let list = keywords(text);
    assert!(
        list.len() > 500,
        "keyword list is too short: {}",
        list.len()
    );
    assert_eq!(
        unclassified(sc_io::liberty::CONSTRUCTS, &list),
        Vec::<&str>::new()
    );
}

#[test]
fn a_missing_keyword_is_reported() {
    let list = ["VERSION", "NOT_A_LEF_KEYWORD"];
    assert_eq!(
        unclassified(sc_io::lef::CONSTRUCTS, &list),
        ["NOT_A_LEF_KEYWORD"]
    );
}
