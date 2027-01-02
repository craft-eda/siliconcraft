//! The inventory of the layer map reader and its construct table match both ways: every
//! inventory entry has a row in the same context, and every row has an inventory entry. A row
//! kept on purpose without a source is an entry with version `extra`.
#![allow(clippy::unwrap_used, reason = "test code")]

use craft_format::coverage::{EXTRA, parse_inventory, report};

#[test]
fn the_inventory_and_the_table_match() {
    let items = parse_inventory(sc_gds::INVENTORY).unwrap();
    assert!(items.len() >= 70, "inventory is too short: {}", items.len());
    let r = report(sc_gds::CONSTRUCTS, &items);
    assert_eq!(r.problems(), Vec::<String>::new());
}

#[test]
fn extra_rows_carry_a_reason() {
    for item in parse_inventory(sc_gds::INVENTORY).unwrap() {
        if item.version != EXTRA {
            assert!(sc_gds::VERSIONS.contains(&item.version), "{item:?}");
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
fn an_entry_without_a_row_is_reported() {
    let items = parse_inventory("NOT_AN_ELEMENT\ttop\tORFS\tp1\t\n").unwrap();
    let r = report(sc_gds::CONSTRUCTS, &items);
    assert!(r.unclassified.contains(&"top: NOT_AN_ELEMENT".to_owned()));
}
