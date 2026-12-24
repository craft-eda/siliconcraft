//! The extension of an operand (IEEE 1800-2023 11.8.2, 11.8.3 and 6.24.1) on the recorded
//! exchanges of the worker.
//!
//! Each `dut_*` output of the fixtures `sign_ext_*` writes an operand that is extended by the
//! rules of the standard, and its `ref_*` output writes the same function with the extension
//! spelled out as a concatenation, so that no operand of it is extended. The lowered Word IR is
//! evaluated for every value of the inputs.

use super::eval::{Dc, eval};
use super::stream_tests::built;

/// The outputs of `case` whose two forms differ, each with the number of input values that show
/// it. `pairs` is the number of outputs with two forms.
fn differing(case: &str, pairs: usize) -> Vec<(String, u32)> {
    let b = built(case);
    let mut wrong: Vec<(String, u32)> = Vec::new();
    for v in 0..256u128 {
        // No output has a don't care, because no divisor is 0.
        let o = eval(&b, &[("a", v >> 5), ("c", v & 0x1f)], Dc::Zero);
        let names: Vec<&str> = o.keys().filter_map(|n| n.strip_prefix("dut_")).collect();
        assert_eq!(names.len(), pairs, "{case}: the outputs with two forms");
        for n in names {
            if o[&format!("dut_{n}")] != o[&format!("ref_{n}")] {
                match wrong.iter_mut().find(|(k, _)| k == n) {
                    Some((_, count)) => *count += 1,
                    None => wrong.push((n.to_owned(), 1)),
                }
            }
        }
    }
    wrong
}

#[test]
fn an_operand_of_an_expression_is_extended_by_the_sign_of_the_expression() {
    assert_eq!(differing("sign_ext_expr", 53), []);
    assert_eq!(differing("sign_ext_power", 2), []);
}

#[test]
fn an_operand_in_a_statement_or_a_subroutine_is_extended_by_its_context() {
    assert_eq!(differing("sign_ext_proc", 32), []);
}

#[test]
fn a_value_at_a_port_or_a_parameter_is_extended_by_its_own_sign() {
    assert_eq!(differing("sign_ext_hier", 10), []);
}
