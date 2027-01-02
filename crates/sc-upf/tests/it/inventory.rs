//! The inventory and the construct table match both ways, and the table is the truth about
//! the commands the reader registers.

use std::collections::BTreeSet;

use craft_api::coverage::Support;
use craft_format::coverage::{EXTRA, parse_inventory, report};
use sc_upf::{CONSTRUCTS, INVENTORY, VERSIONS, command_names};

use crate::{codes, run};

#[test]
fn every_inventory_row_is_a_construct_and_back() {
    let items = parse_inventory(INVENTORY).unwrap();
    assert!(
        items.len() >= 441,
        "inventory is too short: {}",
        items.len()
    );
    let r = report(CONSTRUCTS, &items);
    assert_eq!(r.problems(), Vec::<String>::new());
    // 68 commands of the standard and 4 of earlier versions.
    let commands = items.iter().filter(|i| i.context == "command").count();
    assert_eq!(commands, 72);
    assert_eq!(items.iter().filter(|i| i.version == EXTRA).count(), 4);
}

#[test]
fn rows_cite_the_reference_and_extra_rows_carry_a_reason() {
    for item in parse_inventory(INVENTORY).unwrap() {
        if item.version == EXTRA {
            let reason = item.reference.trim();
            assert!(
                reason.split_whitespace().count() >= 3 && !reason.contains(item.name),
                "extra row needs a reason: {item:?}"
            );
        } else {
            assert!(VERSIONS.contains(&item.version), "{item:?}");
            // `<clause>, p. <page>` and, for a legacy or deprecated construct, Annex D too.
            let first = item.reference.split("; ").next().unwrap();
            let (clause, page) = first
                .split_once(", p. ")
                .unwrap_or_else(|| panic!("{item:?}"));
            assert!(clause.chars().next().unwrap().is_ascii_digit(), "{item:?}");
            assert!(page.parse::<u32>().is_ok(), "{item:?}");
            if let Some(annex) = item.reference.split("; ").nth(1) {
                assert!(annex.starts_with("D.2."), "{item:?}");
            }
        }
    }
}

#[test]
fn every_command_row_is_a_registered_command_and_back() {
    let registered: BTreeSet<&str> = command_names().collect();
    let rows: BTreeSet<&str> = CONSTRUCTS
        .iter()
        .filter(|c| c.context == "command")
        .map(|c| c.name)
        .collect();
    assert_eq!(registered, rows);
    assert_eq!(registered.len(), 72);
}

#[test]
fn a_command_runs_as_its_row_says() {
    for c in CONSTRUCTS.iter().filter(|c| c.context == "command") {
        let r = run(&format!("{}\n", c.name));
        match c.support {
            Support::Error if c.note.contains("UPF0002") => {
                assert_eq!(codes(r.errs()), ["UPF0002"], "{}", c.name);
            }
            Support::Error => assert_eq!(codes(r.errs()), ["UPF0009"], "{}", c.name),
            // An ignored command is read with one note and no error.
            Support::Ignored => {
                let (_, notes) = r.ok();
                let want = if c.name == "save_upf" {
                    "UPF0140"
                } else {
                    "UPF0139"
                };
                assert_eq!(codes(notes), [want], "{}", c.name);
                assert!(notes[0].message.contains(c.name), "{}", c.name);
            }
            // A supported command is read; with no argument it may be a usage error, never
            // unknown or not read yet.
            Support::Supported => {
                if let Err(d) = &r.result {
                    // A usage error, or a required option that is missing (UPF0035, UPF0112,
                    // UPF0114, UPF0119, UPF0137).
                    assert!(
                        codes(d).iter().all(|c| [
                            "UPF0010", "UPF0035", "UPF0112", "UPF0114", "UPF0119", "UPF0137"
                        ]
                        .contains(c)),
                        "{}: {d:?}",
                        c.name
                    );
                }
            }
            other @ Support::Warned => panic!("{}: {other:?} is not a class of this table", c.name),
        }
    }
    // Every row of an option of a supported command is an option the command takes: the
    // parser accepts it (a usage error for a missing value is fine, an unknown option is not).
    for c in CONSTRUCTS.iter().filter(|c| {
        c.support == Support::Supported && c.context != "command" && !c.note.starts_with("inside ")
    }) {
        let r = run(&format!("{} f.upf {} v\n", c.context, c.name));
        if let Err(d) = &r.result {
            assert!(
                !codes(d).contains(&"UPF0011"),
                "{} {}: {d:?}",
                c.context,
                c.name
            );
        }
    }
}

#[test]
fn written_commands_are_supported_rows_the_writer_emits() {
    let source = include_str!("../../src/write.rs");
    let mut seen = BTreeSet::new();
    for &(ctx, name) in sc_upf::WRITES {
        let row = CONSTRUCTS
            .iter()
            .find(|c| c.context == ctx && c.name == name)
            .unwrap_or_else(|| panic!("no row for {ctx}: {name}"));
        assert_eq!(row.support, Support::Supported, "{name}");
        assert!(seen.insert(name), "{name} is listed twice");
        // The writer builds the text of the command from its name.
        assert!(
            source.contains(&format!("\"{name}")),
            "{name} is not in write.rs"
        );
    }
}
