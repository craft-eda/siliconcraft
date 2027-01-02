//! The SDC inventory and the construct table match both ways: every inventory entry has a row in
//! the same context, and every row has an inventory entry.
#![allow(clippy::unwrap_used, reason = "test code")]

use craft_format::coverage::{EXTRA, parse_inventory, report};

#[test]
fn the_inventory_and_the_table_match() {
    let items = parse_inventory(sc_sdc::INVENTORY).unwrap();
    assert!(
        items.len() >= 450,
        "inventory is too short: {}",
        items.len()
    );
    let r = report(sc_sdc::CONSTRUCTS, &items);
    assert_eq!(r.problems(), Vec::<String>::new());
}

#[test]
fn extra_rows_carry_a_reason() {
    for item in parse_inventory(sc_sdc::INVENTORY).unwrap() {
        if item.version != EXTRA {
            assert!(sc_sdc::VERSIONS.contains(&item.version), "{item:?}");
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
