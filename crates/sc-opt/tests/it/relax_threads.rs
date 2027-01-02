//! The output of `relax_area` is the same at any thread count: a design whose gate passes (its
//! adder regions end and the script runs again) gives the same Bit IR and the same notes at one,
//! eight and sixteen threads.
#![allow(clippy::unwrap_used, reason = "tests")]

use std::path::Path;

use crate::case_checks::lib_set;
use crate::relax_host::run_relax;
use sc_synth::host::WordText;

fn printed_at(threads: usize, case: &str) -> String {
    let root = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let dir = Path::new(&root).join("tests/passes/relax_area");
    let text = std::fs::read_to_string(dir.join(case)).unwrap();
    let run = text
        .lines()
        .next()
        .unwrap()
        .strip_prefix("# RUN: ")
        .unwrap()
        .to_owned();
    let mut input = String::new();
    for l in text.lines().filter(|l| !l.starts_with("# ")) {
        input.push_str(l);
        input.push('\n');
    }
    let sdc = std::fs::read_to_string(dir.join("loose.sdc")).unwrap();
    craft_kernel::run_at(threads, || {
        let word = WordText::read(&input, case).unwrap();
        run_relax(&word, &run, Some((&sdc, "loose.sdc")), lib_set())
            .unwrap()
            .print()
    })
    .unwrap()
}

#[test]
fn the_area_forms_give_the_same_bit_ir_at_one_eight_and_sixteen_threads() {
    let case = "a_design_met_by_the_margin_ends_its_adders_and_runs_the_script_again.sw";
    let one = printed_at(1, case);
    // The gate passed and something changed, so the runs have something to differ in.
    assert!(
        one.contains("// gate Met, 2 regions ended, 6 steps, AND rows 76 -> 57"),
        "{one}"
    );
    assert_eq!(one, printed_at(8, case));
    assert_eq!(one, printed_at(16, case));
}
