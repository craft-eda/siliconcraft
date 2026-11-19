//! The Bookshelf inventory and the construct table match both ways: every inventory entry has a
//! row in the same context, and every row has an inventory entry. A row kept on purpose without
//! a source is an entry with version `extra`.
#![allow(clippy::unwrap_used, reason = "test code")]

use sc_format::coverage::{EXTRA, parse_inventory, report};

#[test]
fn the_inventory_and_the_table_match() {
    let items = parse_inventory(sc_bookshelf::INVENTORY).unwrap();
    assert!(
        items.len() >= 60,
        "inventory is too short: {}",
        items.len()
    );
    let r = report(sc_bookshelf::CONSTRUCTS, &items);
    assert_eq!(r.problems(), Vec::<String>::new());
}

#[test]
fn extra_rows_carry_a_reason() {
    for item in parse_inventory(sc_bookshelf::INVENTORY).unwrap() {
        if item.version != EXTRA {
            assert!(sc_bookshelf::VERSIONS.contains(&item.version), "{item:?}");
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
fn bookshelf_versions_follow_the_source() {
    // Only the route information fields are cited to DAC 2012; Limbo is the source of the rest.
    const ROUTE_INFO: [&str; 9] = [
        "Grid",
        "VerticalCapacity",
        "HorizontalCapacity",
        "MinWireWidth",
        "MinWireSpacing",
        "ViaSpacing",
        "GridOrigin",
        "TileSize",
        "BlockagePorosity",
    ];
    for item in parse_inventory(sc_bookshelf::INVENTORY).unwrap() {
        let want = if item.version == EXTRA {
            EXTRA
        } else if item.context == "route" && ROUTE_INFO.contains(&item.name) {
            "DAC2012"
        } else {
            "Limbo"
        };
        assert_eq!(item.version, want, "{item:?}");
    }
}
