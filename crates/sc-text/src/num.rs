//! Numbers that keep their source lexeme, so unit scaling is exact.

/// A number with the text it was read from.
#[derive(Clone, Debug, PartialEq)]
pub struct Num {
    /// The value. Always finite; zero is never negative.
    pub value: f64,
    /// The source lexeme.
    pub text: Box<str>,
}

/// True when `b` is a plain decimal number: optional sign, digits with an optional point, and
/// an optional exponent.
#[must_use]
pub fn is_lexeme(b: &[u8]) -> bool {
    let mut i = usize::from(matches!(b.first(), Some(b'+' | b'-')));
    let int = digits(b, &mut i);
    let mut frac = 0;
    if b.get(i) == Some(&b'.') {
        i += 1;
        frac = digits(b, &mut i);
    }
    if int + frac == 0 {
        return false;
    }
    if matches!(b.get(i), Some(b'e' | b'E')) {
        i += 1;
        if matches!(b.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        if digits(b, &mut i) == 0 {
            return false;
        }
    }
    i == b.len()
}

fn digits(b: &[u8], i: &mut usize) -> usize {
    let start = *i;
    while b.get(*i).is_some_and(u8::is_ascii_digit) {
        *i += 1;
    }
    *i - start
}

/// Parses a lexeme to `f64`, mapping `-0.0` to `0.0`. `None` for a bad lexeme or an
/// out-of-range value (infinite).
#[doc(hidden)]
#[must_use]
pub fn parse_f64(text: &str) -> Option<f64> {
    if !is_lexeme(text.as_bytes()) {
        return None;
    }
    let v: f64 = text.parse().ok()?;
    v.is_finite().then_some(if v == 0.0 { 0.0 } else { v })
}

impl Num {
    /// Parses a decimal lexeme. `None` when the text is not a plain number or the value is
    /// not finite.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Some(Self {
            value: parse_f64(text)?,
            text: text.into(),
        })
    }

    /// The value times `10^exp10`, computed from the lexeme: the exponent is added to the
    /// decimal exponent and the result parsed once, so there is no multiplication rounding.
    /// Zero is returned as `0.0`. The result is infinite only when `exp10` leaves the `f64`
    /// range; callers check it.
    #[must_use]
    pub fn scaled(&self, exp10: i32) -> f64 {
        let (mantissa, exp) = match self.text.find(['e', 'E']) {
            Some(i) => (&self.text[..i], parse_exp(&self.text[i + 1..])),
            None => (&*self.text, 0),
        };
        let exp = exp.saturating_add(i64::from(exp10));
        let v: f64 = format!("{mantissa}e{exp}").parse().unwrap_or(self.value);
        if v == 0.0 { 0.0 } else { v }
    }
}

/// Parses an exponent, saturating instead of overflowing.
fn parse_exp(s: &str) -> i64 {
    let (neg, digits) = match s.as_bytes().first() {
        Some(b'-') => (true, &s[1..]),
        Some(b'+') => (false, &s[1..]),
        _ => (false, s),
    };
    let mut v: i64 = 0;
    for d in digits.bytes() {
        v = v.saturating_mul(10).saturating_add(i64::from(d - b'0'));
    }
    if neg { -v } else { v }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::float_cmp)]
    fn scaled_is_exact() {
        let s = |t: &str, e: i32| Num::parse(t).unwrap().scaled(e);
        assert_eq!(s("0.002302", 3), 2.302);
        assert_eq!(s("40.697E-6", 3), 40.697e-3);
        assert_eq!(s("1.5", 0), 1.5);
        assert_eq!(s("5.", 3), 5000.0);
        assert_eq!(s(".5e1", 0), 5.0);
        assert_eq!(s("+2", 1), 20.0);
        let z = s("-0.0000", 3);
        assert_eq!(z, 0.0);
        assert!(z.is_sign_positive());
    }

    #[test]
    fn parse_rejects_non_numbers() {
        for t in [
            "", "nan", "inf", "1e999", "1e", ".", "+", "1.5x", "0x10", "1 2",
        ] {
            assert!(Num::parse(t).is_none(), "{t}");
        }
        for t in ["0", "-1", "+1.5", ".5", "5.", "1e3", "1.5E-3"] {
            assert!(Num::parse(t).is_some(), "{t}");
        }
    }

    #[test]
    fn huge_exponent_does_not_panic() {
        let n = Num {
            value: 1.0,
            text: "1e99999999999999999999".into(),
        };
        assert!(n.scaled(3).is_infinite());
        let n = Num {
            value: 1.0,
            text: "1e-99999999999999999999".into(),
        };
        assert!(n.scaled(3).abs() < f64::MIN_POSITIVE);
    }
}
