//! Every command of the interpreter is classified, so a new one cannot become a host service.

use std::collections::BTreeSet;

use craft_api::coverage::Support;
use craft_tclcore::{
    CommandSet, HOST_FILES, HOST_OUTPUT, Interp, LOOPS, TCL_COMMANDS, is_host_service, row,
};

#[test]
fn every_command_of_the_interpreter_is_classified() {
    let interp: Interp<()> = molt_forked::InterpBuilder::new((), CommandSet::<()>::standard())
        .standard_library(molt_forked::StandardLibrary::Full)
        .build();
    let molt: BTreeSet<String> = interp
        .command_names()
        .iter()
        .map(|v| v.as_str().to_owned())
        .collect();
    assert!(molt.contains("try") && molt.contains("lrange"));
    for c in &molt {
        assert!(
            row(c).is_some() || HOST_OUTPUT.contains(&c.as_str()) || LOOPS.contains(&c.as_str()),
            "the interpreter command `{c}` is not classified: it would run in the sandbox"
        );
    }
    for r in TCL_COMMANDS {
        assert!(
            matches!(r.support, Support::Supported | Support::Error),
            "{}",
            r.name
        );
        if r.support == Support::Supported {
            assert!(
                molt.contains(r.name),
                "`{}` is supported but not there",
                r.name
            );
        }
    }
    for c in HOST_OUTPUT {
        assert!(is_host_service(c), "{c}");
    }
    for c in LOOPS {
        assert!(!is_host_service(c), "{c}");
    }
    // A file command a caller provides is no command of the interpreter (a pin that adds one
    // must classify it) and has no row here, and the plain sandbox refuses it.
    for c in HOST_FILES {
        assert!(
            !molt.contains(*c),
            "`{c}` is now a command of the interpreter"
        );
        assert!(row(c).is_none(), "{c}");
        assert!(is_host_service(c), "{c}");
    }
    assert!(is_host_service("tcl::mathfunc::abs") && is_host_service("exec"));
    assert!(!is_host_service("try"));
}
