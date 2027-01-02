//! Reads of a combinational procedure in front of its assignment of the same bits (`RTL0285`),
//! on the recorded case `comb_read_order`: which variables are warned of, by which code, for which
//! bits, and the source text of the read and of the assignment.

#![allow(clippy::unwrap_used, reason = "test code")]

use craft_api::diag::{Diagnostic, Location};
use craft_frontend::lower::{LowerOptions, lower};

use crate::lower::{dir, recorded};

/// The warnings of the recorded case with `code`.
fn warnings(code: &str) -> Vec<Diagnostic> {
    let l = lower(
        &recorded("comb_read_order"),
        &LowerOptions::defaults(),
        None,
    )
    .unwrap_or_else(|d| panic!("{d:#?}"));
    l.diags
        .into_iter()
        .filter(|d| d.code().as_str() == code)
        .collect()
}

/// The source text at each location of `d`.
fn texts(d: &Diagnostic) -> Vec<String> {
    let src = std::fs::read_to_string(dir().join("rtl/comb_read_order.sv")).unwrap();
    d.locations
        .iter()
        .map(|l| match l {
            Location::Span { start, end, .. } => {
                let at = |n: &u64| usize::try_from(*n).unwrap();
                src[at(start)..at(end)].to_owned()
            }
            other @ Location::Object { .. } => panic!("{other:?}"),
        })
        .collect()
}

/// The variable without the scope of its block.
fn name(d: &Diagnostic) -> &str {
    let name = d.payload["variable"].as_str().unwrap();
    name.rsplit('.').next().unwrap()
}

/// The ranges of the payload as `[hi:lo]`.
fn bits(d: &Diagnostic) -> String {
    let ranges: Vec<String> = d.payload["ranges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| format!("[{}:{}]", r[1].as_u64().unwrap() - 1, r[0]))
        .collect();
    ranges.join(", ")
}

/// The variables that the warnings with `code` name, with their bits.
fn variables(code: &str) -> Vec<String> {
    warnings(code)
        .iter()
        .map(|d| format!("{} {}", name(d), bits(d)))
        .collect()
}

#[test]
fn each_read_before_the_assignment_is_one_warning_with_its_bits_and_places() {
    let got: Vec<String> = warnings("RTL0285")
        .iter()
        .map(|d| {
            let at = texts(d);
            assert_eq!(at.len(), 2, "{d:#?}");
            format!("{} {}: {} | {}", name(d), bits(d), at[0], at[1])
        })
        .collect();
    assert_eq!(
        got,
        [
            "early_comb [3:0]: early_comb | early_comb = a + b",
            "early_star [3:0]: early_star | early_star = a",
            "early_listed [3:0]: early_listed | early_listed = a",
            "early_unlisted [3:0]: early_unlisted | early_unlisted = a",
            "early_latch [3:0]: early_latch | early_latch = a",
            "early_member [3:2]: early_member.hi | early_member.hi = b[1:0]",
            "early_path [3:0]: early_path | early_path = b",
            "early_loop [3:2]: early_loop[3-k] | early_loop[k] = a[k]",
            "early_select [3:2]: early_select | early_select[3:2] = b[1:0]",
            "early_at [1:0]: early_at | early_at = i",
            "early_field [3:2], [7:6], [11:10], [15:14]: early_field | early_field[k].hi = b[1:0]",
            "early_element [7:6]: early_element[1] | early_element[i].hi = a[1:0]",
            "early_first [3:0]: early_first.lo | early_first.lo = b[1:0]",
            "early_bit [2:2]: early_bit[2] | early_bit[i] = c",
            "early_group [5:4]: early_group[7:4] | early_group[4*i+:2] = a[1:0]",
            "early_folded [3:0]: early_folded[0] | early_folded[i&2'd0] = a",
            "early_partly [1:0]: early_partly | early_partly[1:0] = a[1:0]",
            "early_function [3:0]: early_function | early_function = a",
            "early_output [3:0]: early_output | copy(a, early_output)",
            "early_inner [3:0]: early_inner | early_inner = a",
            "early_block [3:0]: early_block | early_block = a",
            "early_held [3:0]: early_held | early_held = a",
            "early_nb [3:0]: early_nb | early_nb <= a",
            "early_nb_below [3:0]: early_nb_below | early_nb_below <= a",
            "early_nb_function [3:0]: early_nb_function | early_nb_function <= a",
        ]
    );
}

#[test]
fn the_message_says_what_simulation_and_the_logic_do_and_what_to_change() {
    let d = warnings("RTL0285").remove(0);
    let Location::Span { start: r, .. } = d.locations[0] else {
        panic!("{d:#?}")
    };
    let Location::Span { start: w, .. } = d.locations[1] else {
        panic!("{d:#?}")
    };
    assert_eq!(
        d.message,
        format!(
            "this combinational procedure reads bits [3:0] of `early_comb` before it assigns them, the first at comb_read_order.sv:{r}..{} with the assignment at comb_read_order.sv:{w}..{}; simulation reads the value of the previous run of the procedure (IEEE 1800-2023 10.4.1), the logic has the value assigned later; move the assignment in front of the read",
            r + 10,
            w + 18,
        )
    );
}

/// The reads that another rule names keep that warning alone. Of the variables with `RTL0285` only
/// those that are a latch as well, which a move of the assignment does not repair, have both.
#[test]
fn the_other_warnings_name_their_own_faults() {
    assert_eq!(
        variables("RTL0204"),
        [
            "early_element [3:2], [7:6], [11:10], [15:14]",
            "early_bit [0:0], [1:1], [2:2], [3:3]",
            "early_group [1:0], [5:4], [9:8], [13:12]",
            "early_held [3:0]",
            "fine_hold [3:0]",
            "fine_again [3:0]",
            "fine_branch [3:0]",
            "fine_not [3:0]",
            "fine_return [3:0]",
            "fine_case [3:0]",
            "fine_else [3:0]",
            "fine_live [3:0]",
            "fine_and [3:0]",
        ]
    );
    let missing: Vec<String> = warnings("RTL0208")
        .iter()
        .map(|d| d.payload["missing"].to_string())
        .collect();
    assert_eq!(missing, [r#"["early_partly"]"#, r#"["fine_nb_unlisted"]"#]);
    assert_eq!(
        variables("RTL0235")
            .iter()
            .filter(|v| v.starts_with("fine"))
            .collect::<Vec<_>>(),
        ["fine_local [3:0]"]
    );
}
