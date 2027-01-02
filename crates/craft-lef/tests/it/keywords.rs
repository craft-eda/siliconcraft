//! The LEF inventory and the construct table match both ways: every inventory entry has a row in
//! the same context, and every row has an inventory entry. The version ranges in `INTRODUCED`
//! match the `new in 5.8`, `new in 6.0` and `removed in 6.0` notes.
#![allow(clippy::unwrap_used, reason = "test code")]

use craft_format::coverage::{EXTRA, parse_inventory, report};
use craft_format::lefdef::{Version, range};

#[test]
fn the_inventory_and_the_table_match() {
    let items = parse_inventory(craft_lef::INVENTORY).unwrap();
    assert!(
        items.len() >= 300,
        "inventory is too short: {}",
        items.len()
    );
    let r = report(craft_lef::CONSTRUCTS, &items);
    assert_eq!(r.problems(), Vec::<String>::new());
}

#[test]
fn an_entry_without_a_row_is_reported() {
    let items =
        parse_inventory("VERSION\ttop\t5.7\tp1\t\nNOT_A_KEYWORD\ttop\t5.7\tp2\t\n").unwrap();
    let r = report(craft_lef::CONSTRUCTS, &items);
    assert_eq!(r.unclassified, ["top: NOT_A_KEYWORD"]);
}

#[test]
fn a_keyword_in_the_wrong_context_is_reported() {
    let items = parse_inventory("RECT\ttop\t5.7\tp1\t\n").unwrap();
    let r = report(craft_lef::CONSTRUCTS, &items);
    assert_eq!(r.unclassified, ["top: RECT"]);
}

#[test]
fn a_row_without_an_entry_is_reported() {
    let items = parse_inventory("VERSION\ttop\t5.7\tp1\t\n").unwrap();
    let r = report(craft_lef::CONSTRUCTS, &items);
    assert!(r.stray.contains(&"top: BUSBITCHARS".to_owned()));
}

#[test]
fn extra_rows_carry_a_reason() {
    for item in parse_inventory(craft_lef::INVENTORY).unwrap() {
        if item.version != EXTRA {
            assert!(craft_lef::VERSIONS.contains(&item.version), "{item:?}");
            continue;
        }
        let reason = item.reference.trim();
        assert!(
            reason.split_whitespace().count() >= 3
                && !reason.contains(item.name)
                && !reason.eq_ignore_ascii_case(item.context),
            "extra row needs a reason: {item:?}"
        );
    }
}

#[test]
fn version_ranges_match_the_inventory_notes() {
    use Version::{V5_7, V5_8, V6_0};
    let items = parse_inventory(craft_lef::INVENTORY).unwrap();
    for item in &items {
        let want = if item.note.contains("new in 5.8") {
            Some((V5_8, None))
        } else if item.note.contains("new in 6.0") {
            Some((V6_0, None))
        } else if item.note.contains("removed in 6.0") {
            Some((V5_7, Some(V6_0)))
        } else {
            None
        };
        let got = range(craft_lef::INTRODUCED, item.context, item.name);
        assert_eq!(got, want, "{item:?}");
    }
    for (context, name, _, _) in craft_lef::INTRODUCED {
        assert!(
            items
                .iter()
                .any(|i| i.context == *context && i.name == *name),
            "LEF: {context} {name} has a version range but no inventory entry"
        );
    }
}
