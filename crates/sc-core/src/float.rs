//! The one text of a float in a written file.

/// The shortest decimal text that reads back to the bits of `v` (Rust's `Display`, never an
/// exponent), with one zero: `-0.0` is written `0`. `NaN` and the infinities are the caller's
/// to refuse before.
#[must_use]
pub fn fmt_f64(v: f64) -> String {
    format!("{}", if v == 0.0 { 0.0 } else { v })
}

#[cfg(test)]
mod tests {
    use super::fmt_f64;

    #[test]
    fn the_text_reads_back_to_the_value_and_has_one_zero() {
        let table: [(f64, &str); 8] = [
            (0.0, "0"),
            (-0.0, "0"),
            (1.0, "1"),
            (-2.5, "-2.5"),
            (0.1, "0.1"),
            (1e-7, "0.0000001"),
            (1e21, "1000000000000000000000"),
            (f64::MIN_POSITIVE, &format!("{}", f64::MIN_POSITIVE)),
        ];
        for (v, want) in table {
            assert_eq!(fmt_f64(v), want, "{v:e}");
            assert_eq!(fmt_f64(v).parse::<f64>().unwrap(), v, "{v:e}");
        }
        assert_eq!(fmt_f64(-0.0).parse::<f64>().unwrap().to_bits(), 0);
    }
}
