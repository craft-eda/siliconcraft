//! The checks of instances cost the size of the text, not the size of the text times the number
//! of ports of the callee. A counting allocator records the bytes the checks request, on a tree
//! that is already parsed.

use std::fmt::Write as _;

use sc_alloc_probe::Counting;
use sc_equiv_word::parse::{check_tree, parse_unchecked};

#[global_allocator]
static ALLOC: Counting = Counting::new();

/// A library cell with `ports` inputs and one output, and `instances` instances of it, each
/// with the matching arguments (all the one input `%0`).
fn text(ports: usize, instances: usize) -> String {
    let mut t = String::from("sc.word 1\nlibrary \"wide\" {\n");
    for i in 0..ports {
        let _ = writeln!(t, "  %{i} = input \"p{i}\" : i1");
    }
    let _ = writeln!(t, "  %{ports} = output \"y\" : i1");
    t.push_str("}\nmodule \"top\" {\n  %0 = input \"x\" : i1\n");
    let args = vec!["%0"; ports].join(", ");
    for i in 1..=instances {
        let _ = writeln!(t, "  %{i}x = inst \"wide\" \"u{i}\" ({args}) : i1");
    }
    t.push_str("}\n");
    t
}

/// The bytes requested by the checks of the text, and the number of arguments.
fn check_bytes(ports: usize, instances: usize) -> usize {
    let ast = parse_unchecked(&text(ports, instances)).unwrap_or_else(|d| panic!("{d:?}"));
    ALLOC.reset();
    let found = check_tree(&ast);
    let bytes = ALLOC.total();
    assert!(found.is_empty(), "{found:?}");
    bytes
}

/// One test function, so that no other thread allocates while the checks are measured.
#[test]
fn checks_of_wide_cells_allocate_linearly() {
    let ports = 1000;
    let small = check_bytes(ports, 100);
    let large = check_bytes(ports, 400);
    let args_large = ports * 400;
    // Per argument, the checks keep one width (8 bytes) for the line. Copying the port lists
    // of the callee for each instance would add 12 bytes per argument, and a message built for
    // each argument more.
    assert!(
        large <= 10 * args_large,
        "{large} bytes for {args_large} arguments"
    );
    // Four times the instances, at most about four times the bytes.
    assert!(
        large <= 5 * small,
        "{small} bytes for 100 instances, {large} for 400"
    );
}
