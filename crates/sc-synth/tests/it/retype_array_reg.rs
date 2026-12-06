//! The faults of `retype_array_reg` that give a wrong result, each on the case that carries its
//! `MUTATE:` line: the run must fail by a check of the result (the self-check of the pass, which
//! pairs the registers under their new names, or the single-use check of `undef`), never by a
//! `CHECK` line or a type error of the edit.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use sc_synth::host::{Mutation, WordText, run_word};

/// The text of a case without its directive lines.
fn text(case: &str) -> String {
    let dir = format!("{}/tests/passes/retype_array_reg", crate::manifest_dir());
    std::fs::read_to_string(format!("{dir}/{case}.sw"))
        .unwrap()
        .lines()
        .take_while(|l| l.starts_with("# ") || !l.starts_with("# CHECK"))
        .filter(|l| !l.starts_with("# "))
        .collect::<Vec<_>>()
        .join("\n")
        + "\n"
}

/// The code and message of the failure of the case under the fault.
fn fails(case: &str, fault: &str) -> (String, String) {
    let mut t = WordText::read(&text(case), case).unwrap();
    let m = Mutation::parse(&format!("retype_array_reg.{fault}")).unwrap();
    let d = run_word(&mut t, "word(retype_array_reg)", Some(m)).unwrap_err();
    (d.code().as_str().to_owned(), d.message)
}

#[test]
fn a_case_runs_clean_without_its_fault() {
    for case in [
        "a_packed_fifo_register_with_a_bitcast_write_is_an_array_register",
        "a_select_between_a_write_and_a_constant_is_a_select_of_arrays",
        "a_packed_array_read_by_a_computed_select_and_written_by_elements",
        "a_register_with_a_synchronous_reset_takes_the_reset_value_as_an_array",
        "a_data_op_that_an_output_also_reads_keeps_the_register_flat",
    ] {
        let mut t = WordText::read(&text(case), case).unwrap();
        run_word(&mut t, "word(retype_array_reg)", None).unwrap();
    }
}

#[test]
fn the_concat_order_is_caught_by_the_self_check() {
    let (c, m) = fails(
        "a_packed_array_read_by_a_computed_select_and_written_by_elements",
        "concat_order",
    );
    assert_eq!(c, "SYN0002");
    assert!(m.contains("changed next state of word.reg"), "{m}");
}

#[test]
fn the_mux_arm_order_is_caught_by_the_self_check() {
    let (c, m) = fails(
        "a_select_between_a_write_and_a_constant_is_a_select_of_arrays",
        "mux_arm_order",
    );
    assert_eq!(c, "SYN0002");
    assert!(m.contains("changed next state of word.reg"), "{m}");
}

#[test]
fn the_reset_value_is_caught_by_the_self_check() {
    let (c, m) = fails(
        "a_register_with_a_synchronous_reset_takes_the_reset_value_as_an_array",
        "reset_value",
    );
    assert_eq!(c, "SYN0002");
    assert!(m.contains("changed next state of word.reg"), "{m}");
}

#[test]
fn a_second_reader_of_an_undef_is_caught_by_the_single_use_check() {
    let (c, m) = fails(
        "a_data_op_that_an_output_also_reads_keeps_the_register_flat",
        "skip_single_reader",
    );
    // `check_undef_single_use`, run by the pass under `run.self_check`.
    assert_eq!(c, "WRD0141");
    assert!(m.contains("uses, not 1"), "{m}");
}

#[test]
fn a_wrong_name_is_caught_by_the_names_of_the_self_check() {
    let (c, m) = fails(
        "a_packed_fifo_register_with_a_bitcast_write_is_an_array_register",
        "wrong_name",
    );
    assert_eq!(c, "SYN0002");
    assert!(m.contains("is now") && m.contains("not Some("), "{m}");
}
