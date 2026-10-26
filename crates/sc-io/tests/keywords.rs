//! The inventories of the published references and the construct tables match both ways:
//! every inventory entry has a row in the same context, and every row has an inventory entry.
//! A row kept on purpose without a source is an entry with version `extra`.
#![allow(clippy::unwrap_used, reason = "test code")]

use sc_io::coverage::{Construct, EXTRA, parse_inventory, report};

/// A format with a reader: its name, construct table, inventory, the least number of inventory
/// entries and the versions that entries may cite. A new reader adds one entry here.
struct Format {
    name: &'static str,
    table: &'static [Construct],
    inventory: &'static str,
    min_entries: usize,
    versions: &'static [&'static str],
}

const FORMATS: &[Format] = &[
    Format {
        name: "Liberty",
        table: sc_io::liberty::CONSTRUCTS,
        inventory: sc_io::liberty::INVENTORY,
        min_entries: 1100,
        versions: sc_io::liberty::VERSIONS,
    },
    Format {
        name: "LEF",
        table: sc_io::lef::CONSTRUCTS,
        inventory: sc_io::lef::INVENTORY,
        min_entries: 300,
        versions: sc_io::lef::VERSIONS,
    },
    Format {
        name: "Bookshelf",
        table: sc_io::bookshelf::CONSTRUCTS,
        inventory: sc_io::bookshelf::INVENTORY,
        min_entries: 60,
        versions: sc_io::bookshelf::VERSIONS,
    },
    Format {
        name: "Verilog",
        table: sc_io::verilog::CONSTRUCTS,
        inventory: sc_io::verilog::INVENTORY,
        min_entries: 300,
        versions: sc_io::verilog::VERSIONS,
    },
    Format {
        name: "DEF",
        table: sc_io::def::CONSTRUCTS,
        inventory: sc_io::def::INVENTORY,
        min_entries: 350,
        versions: sc_io::def::VERSIONS,
    },
    Format {
        name: "SDC",
        table: sc_io::sdc::CONSTRUCTS,
        inventory: sc_io::sdc::INVENTORY,
        min_entries: 450,
        versions: sc_io::sdc::VERSIONS,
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
    for item in parse_inventory(sc_io::bookshelf::INVENTORY).unwrap() {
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

/// The keys of the Liberty inventory before the move to suite R-2020.09: a library written
/// against that suite reads as before while the new inventory has all of them.
const LIBERTY_PREVIOUS_KEYS: &str = include_str!("data/liberty-previous-keys.tsv");

#[test]
fn the_inventory_keeps_every_key_of_the_previous_one() {
    let now: std::collections::HashSet<(&str, &str)> = parse_inventory(sc_io::liberty::INVENTORY)
        .unwrap()
        .iter()
        .map(|i| (i.context, i.name))
        .collect();
    let mut checked = 0;
    for line in LIBERTY_PREVIOUS_KEYS
        .lines()
        .filter(|l| !l.starts_with('#'))
    {
        let (context, name) = line.split_once('\t').unwrap();
        assert!(now.contains(&(context, name)), "dropped: {context} {name}");
        checked += 1;
    }
    assert_eq!(checked, 995);
}

/// True if `s` is `prefix`, a page number `p<digits>` and `, ` followed by a title.
fn cites_page(s: &str, prefix: &str) -> bool {
    let Some(rest) = s.strip_prefix(prefix) else {
        return false;
    };
    let Some(rest) = rest.strip_prefix('p') else {
        return false;
    };
    let digits = rest.chars().take_while(char::is_ascii_digit).count();
    digits > 0 && rest[digits..].starts_with(", ") && rest.len() > digits + 2
}

#[test]
fn liberty_entries_cite_a_printed_page_of_the_reference_manual_or_user_guide() {
    let mut cited = 0;
    for item in parse_inventory(sc_io::liberty::INVENTORY).unwrap() {
        if item.version == EXTRA {
            continue;
        }
        for part in item.reference.split("; ") {
            assert!(
                cites_page(part, "RM ") || cites_page(part, "UG1 "),
                "no page in {item:?}"
            );
        }
        assert_eq!(item.version, "2020.09", "{item:?}");
        cited += 1;
    }
    assert!(cited >= 1100, "{cited}");
}

#[test]
fn verilog_entries_cite_a_clause_and_a_page() {
    let items = parse_inventory(sc_io::verilog::INVENTORY).unwrap();
    for item in &items {
        for part in item.reference.split("; ") {
            let rest = part
                .strip_prefix("cl. ")
                .unwrap_or_else(|| panic!("no clause in {item:?}"));
            let (num, rest) = rest.split_once(' ').unwrap();
            let first = num.chars().next().unwrap();
            assert!(
                (first.is_ascii_digit() || first == 'A')
                    && num.split('.').all(|p| !p.is_empty())
                    && cites_page(rest, ""),
                "bad clause or page in {item:?}"
            );
        }
        assert_eq!(item.version, "1800-2023", "{item:?}");
    }
    // Annex B, Table B.1 lists 248 reserved keywords; clause 22 has 22 compiler directives
    // in the table (`celldefine and `endcelldefine share a clause).
    let count = |ctx: &str| items.iter().filter(|i| i.context == ctx).count();
    assert_eq!(count("keyword"), 248);
    assert_eq!(count("directive"), 22);
    for item in items.iter().filter(|i| i.context == "directive") {
        assert!(item.reference.starts_with("cl. 22."), "{item:?}");
    }
}
