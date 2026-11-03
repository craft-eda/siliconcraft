//! A minimal test runner for test binaries with `harness = false`.
//!
//! A process-wide measurement window must not see the allocations of the libtest main thread
//! (it allocates when it blocks waiting for a running test). A binary that uses this runner has
//! no such thread. It speaks the part of the libtest protocol that nextest uses: `--list`
//! (with `--ignored` it lists nothing) and `--exact` with test names; plain arguments are
//! substring filters. Tests run one after the other on the main thread.

/// Runs the tests that match the command line and returns the process exit code.
#[must_use]
pub fn run(tests: &[(&str, fn())]) -> i32 {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--list") {
        if !args.iter().any(|arg| arg == "--ignored") {
            for (name, _) in tests {
                println!("{name}: test");
            }
        }
        return 0;
    }
    let exact = args.iter().any(|arg| arg == "--exact");
    let filters: Vec<&String> = args.iter().filter(|arg| !arg.starts_with("--")).collect();
    let mut failed = 0;
    for (name, test) in tests {
        let wanted = filters.is_empty()
            || filters.iter().any(|filter| {
                if exact {
                    name == filter
                } else {
                    name.contains(filter.as_str())
                }
            });
        if !wanted {
            continue;
        }
        if std::panic::catch_unwind(test).is_ok() {
            println!("test {name} ... ok");
        } else {
            println!("test {name} ... FAILED");
            failed += 1;
        }
    }
    i32::from(failed != 0)
}
