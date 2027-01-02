//! The Verilog inventory and the construct table match both ways: every inventory entry has a
//! row in the same context, and every row has an inventory entry. A row kept on purpose
//! without a source is an entry with version `extra`. The citations name a clause and a
//! printed page of IEEE Std 1800-2023.
#![allow(clippy::unwrap_used, reason = "test code")]

use craft_format::coverage::{EXTRA, parse_inventory, report};

#[test]
fn the_inventory_and_the_table_match() {
    let items = parse_inventory(craft_verilog::INVENTORY).unwrap();
    assert!(
        items.len() >= 300,
        "inventory is too short: {}",
        items.len()
    );
    let r = report(craft_verilog::CONSTRUCTS, &items);
    assert_eq!(r.problems(), Vec::<String>::new());
}

#[test]
fn extra_rows_carry_a_reason() {
    for item in parse_inventory(craft_verilog::INVENTORY).unwrap() {
        if item.version != EXTRA {
            assert!(craft_verilog::VERSIONS.contains(&item.version), "{item:?}");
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
fn verilog_entries_cite_a_clause_and_a_page() {
    let items = parse_inventory(craft_verilog::INVENTORY).unwrap();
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
