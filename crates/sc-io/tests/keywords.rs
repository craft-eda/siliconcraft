//! The inventories of the published references and the construct tables match both ways:
//! every inventory entry has a row in the same context, and every row has an inventory entry.
//! A row kept on purpose without a source is an entry with version `extra`.
#![allow(clippy::unwrap_used, reason = "test code")]

use sc_io::coverage::{Construct, EXTRA, parse_inventory, report};

fn check(name: &str, table: &[Construct], text: &str, min_entries: usize) {
    let items = parse_inventory(text).unwrap();
    assert!(
        items.len() >= min_entries,
        "{name} inventory is too short: {}",
        items.len()
    );
    let r = report(table, &items);
    assert_eq!(r.problems(), Vec::<String>::new(), "{name}");
}

#[test]
fn lef_inventory_and_table_match() {
    check("LEF", sc_io::lef::CONSTRUCTS, sc_io::lef::INVENTORY, 300);
}

#[test]
fn liberty_inventory_and_table_match() {
    check(
        "Liberty",
        sc_io::liberty::CONSTRUCTS,
        sc_io::liberty::INVENTORY,
        1000,
    );
}

#[test]
fn an_entry_without_a_row_is_reported() {
    let items =
        parse_inventory("VERSION\ttop\t5.7\tp1\t\nNOT_A_KEYWORD\ttop\t5.7\tp2\t\n").unwrap();
    let r = report(sc_io::lef::CONSTRUCTS, &items);
    assert_eq!(r.unclassified, ["top: NOT_A_KEYWORD"]);
}

#[test]
fn a_keyword_in_the_wrong_context_is_reported() {
    // `RECT` is a PORT clause, not a top level statement.
    let items = parse_inventory("RECT\ttop\t5.7\tp1\t\n").unwrap();
    let r = report(sc_io::lef::CONSTRUCTS, &items);
    assert_eq!(r.unclassified, ["top: RECT"]);
}

#[test]
fn a_row_without_an_entry_is_reported() {
    let items = parse_inventory("VERSION\ttop\t5.7\tp1\t\n").unwrap();
    let r = report(sc_io::lef::CONSTRUCTS, &items);
    assert!(r.stray.contains(&"top: BUSBITCHARS".to_owned()));
}

#[test]
fn extra_rows_carry_a_reason() {
    let formats = [
        (sc_io::lef::INVENTORY, ["5.7", "5.8", "6.0"].as_slice()),
        (sc_io::liberty::INVENTORY, ["2017.06"].as_slice()),
    ];
    for (text, versions) in formats {
        let items = parse_inventory(text).unwrap();
        let mut extras = 0;
        for item in items {
            if item.version != EXTRA {
                assert!(versions.contains(&item.version), "{item:?}");
                continue;
            }
            extras += 1;
            let reason = item.reference.trim();
            assert!(
                reason.split_whitespace().count() >= 3
                    && !reason.contains(item.name)
                    && !reason.eq_ignore_ascii_case(item.context),
                "extra row needs a reason: {item:?}"
            );
        }
        assert!(extras > 0);
    }
}
