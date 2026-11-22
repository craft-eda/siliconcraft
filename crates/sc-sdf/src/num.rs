//! Decimal text of a number in another unit, exact.

/// Moves the decimal point of `text` by `shift` places (`shift` > 0 multiplies by `10^shift`).
/// `text` is a plain decimal: an optional `-`, digits, an optional `.` and digits, no exponent.
/// The result has no leading zero but one before the point, no trailing zero after the point,
/// no `+`, and zero is `0` for both signs. It is exact: no float is involved.
pub(crate) fn shift_decimal(text: &str, shift: i32) -> String {
    let (neg, body) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let (int, frac) = body.split_once('.').unwrap_or((body, ""));
    let digits: String = format!("{int}{frac}");
    let point = i64::try_from(int.len()).unwrap_or(0) + i64::from(shift);
    let len = i64::try_from(digits.len()).unwrap_or(0);
    let (mut int_part, mut frac_part) = if point <= 0 {
        (
            String::new(),
            format!(
                "{}{digits}",
                "0".repeat(usize::try_from(-point).unwrap_or(0))
            ),
        )
    } else if point >= len {
        (
            format!(
                "{digits}{}",
                "0".repeat(usize::try_from(point - len).unwrap_or(0))
            ),
            String::new(),
        )
    } else {
        let at = usize::try_from(point).unwrap_or(0);
        (digits[..at].to_string(), digits[at..].to_string())
    };
    int_part = int_part.trim_start_matches('0').to_string();
    frac_part = frac_part.trim_end_matches('0').to_string();
    if int_part.is_empty() {
        int_part.push('0');
    }
    let zero = int_part == "0" && frac_part.is_empty();
    let mut out = String::new();
    if neg && !zero {
        out.push('-');
    }
    out.push_str(&int_part);
    if !frac_part.is_empty() {
        out.push('.');
        out.push_str(&frac_part);
    }
    out
}

/// The text of `v` in a unit `10^unit_exp` times the unit of `v`'s own: the digits of the
/// shortest text that reads back as `v`, moved by `-unit_exp` places. `-0.0` is `0`. `v` is
/// finite.
pub(crate) fn text_in_unit(v: f64, unit_exp: i32) -> String {
    shift_decimal(&format!("{v}"), -unit_exp)
}
