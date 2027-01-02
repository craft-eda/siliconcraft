//! The inventories of the published references and the construct tables match both ways: every
//! inventory entry has a row in the same context, and every row has an inventory entry. A row
//! kept on purpose without a source is an entry with version `extra`.
#![allow(clippy::unwrap_used, reason = "test code")]

use craft_format::coverage::{Construct, EXTRA, parse_inventory, report};

/// A format with a reader: its name, construct table, inventory, the least number of inventory
/// entries and the versions that entries may cite.
struct Format {
    name: &'static str,
    table: &'static [Construct],
    inventory: &'static str,
    min_entries: usize,
    versions: &'static [&'static str],
}

const FORMATS: &[Format] = &[
    Format {
        name: "Route guides",
        table: sc_routefmt::guides::CONSTRUCTS,
        inventory: sc_routefmt::guides::INVENTORY,
        min_entries: 5,
        versions: sc_routefmt::guides::VERSIONS,
    },
    Format {
        name: "ISPD 2008 global routing",
        table: sc_routefmt::ispd08::CONSTRUCTS,
        inventory: sc_routefmt::ispd08::INVENTORY,
        min_entries: 15,
        versions: sc_routefmt::ispd08::VERSIONS,
    },
    Format {
        name: "ISPD 2024 global routing",
        table: sc_routefmt::ispd24::CONSTRUCTS,
        inventory: sc_routefmt::ispd24::INVENTORY,
        min_entries: 17,
        versions: sc_routefmt::ispd24::VERSIONS,
    },
];

#[test]
fn inventories_and_tables_match() {
    for f in FORMATS {
        let items = parse_inventory(f.inventory).unwrap();
        assert!(
            items.len() >= f.min_entries,
            "{} inventory is too short: {}",
            f.name,
            items.len()
        );
        let r = report(f.table, &items);
        assert_eq!(r.problems(), Vec::<String>::new(), "{}", f.name);
    }
}

#[test]
fn an_entry_without_a_row_is_reported() {
    let items = parse_inventory("NOT_A_KEYWORD\ttop\tISPD2008\tp1\t\n").unwrap();
    let r = report(sc_routefmt::ispd08::CONSTRUCTS, &items);
    assert!(r.unclassified.contains(&"top: NOT_A_KEYWORD".to_owned()));
}

#[test]
fn extra_rows_carry_a_reason() {
    for f in FORMATS {
        for item in parse_inventory(f.inventory).unwrap() {
            if item.version != EXTRA {
                assert!(f.versions.contains(&item.version), "{item:?}");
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
}
