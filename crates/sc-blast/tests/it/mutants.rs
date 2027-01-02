//! Each change in the list has to make the suite fail. A mutant is the source of `src/proved.rs` with
//! one piece of text replaced, built with the suite by `rustc`.

use crate::harness;

const SOURCE: &str = include_str!("../../src/proved.rs");

mutants! {
    clause_sign: "3 => Some(clause3(v, a, -b))" => "3 => Some(clause3(v, a, b))";
    clause_lost: "2 => Some(clause3(-v, b, c))" => "2 => None";
    unknown_literal: "((lit as u32) as usize) < self.gates.len()" => "((lit as u32) as usize) <= self.gates.len()";
    and_opposite: "a == FALSE || b == FALSE || a == -b" => "a == FALSE || b == FALSE || a == b";
    xor_constant: "} else if a == TRUE {\n            Ok(-b)" => "} else if a == TRUE {\n            Ok(b)";
    ite_arms: "self.or(-c, t)" => "self.or(c, t)";
    maj_equal: "} else if b == c {\n            Ok(b)" => "} else if b == c {\n            Ok(a)";
    add_carry_lost: "carry = self.maj(x[i], y[i], carry)?;" => "carry = self.and(x[i], y[i])?;";
    add_carry_in: "self.add_carry(x, y, FALSE)" => "self.add_carry(x, y, TRUE)";
    mul_shift: "self.row(x, y[i], i)?" => "self.row(x, y[i], i + 1)?";
    mul_swapped: "if i < shift {" => "if i <= shift {";
    bitwise_or: "Bitwise::Or => self.or(a, b)" => "Bitwise::Or => self.xor(a, b)";
    not_kept: "word.push(-x[i]);" => "word.push(x[i]);";
    sub_carry: "self.add_carry(x, &y, TRUE)" => "self.add_carry(x, &y, FALSE)";
    neg_swapped: "self.sub(&zero, x)" => "self.sub(x, &zero)";
    eq_last: "self.ite(differ, FALSE, equal)?" => "self.ite(differ, FALSE, TRUE)?";
    less_swapped: "self.maj(-x[i], y[i], less)?" => "self.maj(x[i], -y[i], less)?";
    ult_equal: "self.less(x, y, FALSE)" => "self.less(x, y, TRUE)";
    signs_ignored: "self.xor(signs, less)" => "self.and(TRUE, less)";
    stage_short: "if shift < x.len() - i {" => "if shift + 1 < x.len() - i {";
    stage_growth: "shift *= 2;" => "shift += 1;";
    shift_far: "far = self.or(far, y[i])?;" => "far = y[i];";
    shift_fill: "self.shift_right(x, y, top(x))" => "self.shift_right(x, y, FALSE)";
    shift_up: "Ok(reversed(&word))" => "Ok(word)";
    divide_carry: "self.adder(&low, not_y, TRUE)?" => "self.adder(&low, not_y, FALSE)?";
    divide_kept: "self.ite_word(fits, &less, &low)?" => "self.ite_word(fits, &low, &less)?";
    divide_order: "Ok((reversed(&quotient), rest))" => "Ok((quotient, rest))";
    zero_quotient: "self.ite_word(by_zero, quotient, &q)?" => "self.ite_word(FALSE, quotient, &q)?";
    zero_rest: "self.ite_word(by_zero, rest, &r)?" => "self.ite_word(by_zero, quotient, &r)?";
    concat_order: "let mut word = low.to_vec();\n    word.extend_from_slice(high);" => "let mut word = high.to_vec();\n    word.extend_from_slice(low);";
    extract_low: "x[low..low + width]" => "x[..width]";
    sign_lost: "extend(x, width, top(x))" => "extend(x, width, FALSE)";
    refusal_lost: "return Err(BlastError::Refused);" => "return Ok(());";
}

fn passes(name: &str, source: &str) -> bool {
    let error = include_str!("../../src/error.rs");
    let solver = include_str!("solver.rs");
    let suite = include_str!("suite.rs");
    let files = [
        ("error", error),
        ("proved", source),
        ("solver", solver),
        ("suite", suite),
    ];
    harness::passes(name, &files)
}

#[test]
fn the_source_passes() {
    assert!(passes("source", SOURCE));
}
