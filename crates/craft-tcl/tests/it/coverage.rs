//! The coverage table is the command table of the interpreter, and every command of the Tcl
//! 8.6 list has a row.

use std::collections::BTreeSet;

use craft_api::coverage::Support;
use craft_format::coverage::{parse_inventory, report};
use craft_tcl::{CONSTRUCTS, OURS, refused, row};
use molt_forked::{CommandSet, InterpBuilder, StandardLibrary};

/// The commands of the interpreter with the profile flow scripts use.
fn interpreter_commands() -> BTreeSet<String> {
    let interp = InterpBuilder::new((), CommandSet::<()>::standard())
        .standard_library(StandardLibrary::Full)
        .build();
    interp
        .command_names()
        .iter()
        .map(|v| v.as_str().to_owned())
        .collect()
}

#[test]
fn the_table_is_the_command_table_of_the_interpreter() {
    let molt = interpreter_commands();
    assert!(molt.contains("try") && molt.contains("lrange"), "{molt:?}");
    // Every command of the interpreter has a row.
    for c in &molt {
        assert!(row(c).is_some(), "the interpreter command `{c}` has no row");
    }
    // A supported row is a command of the interpreter or one of ours.
    for r in CONSTRUCTS {
        if r.support == Support::Supported {
            assert!(
                molt.contains(r.name) || OURS.contains(&r.name),
                "`{}` is supported but neither the interpreter nor flow scripts have it",
                r.name
            );
        }
        assert!(
            matches!(r.support, Support::Supported | Support::Error),
            "{}",
            r.name
        );
    }
    for c in OURS {
        assert_eq!(row(c).unwrap().support, Support::Supported, "{c}");
    }
    assert!(refused("time") && refused("open") && refused("tcl::mathfunc::abs"));
    assert!(!refused("try") && !refused("puts"));
}

#[test]
fn every_command_of_the_tcl_8_6_list_has_a_row() {
    let items = parse_inventory(craft_tcl::INVENTORY).unwrap();
    let r = report(CONSTRUCTS, &items);
    assert_eq!(r.problems(), Vec::<String>::new());
    assert_eq!(items.len(), 132);
    for i in &items {
        assert!(i.version == "8.6" || i.version == "extra", "{}", i.name);
    }
}
