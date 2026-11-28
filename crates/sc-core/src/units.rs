//! Physical units and micron to DBU conversion.

use crate::geom::Dbu;
use crate::work::Probe;
use core::fmt;
use core::ops::{Add, Sub};

macro_rules! quantity {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Copy, Clone, PartialEq, PartialOrd, Debug)]
        pub struct $name(pub f64);

        impl Add for $name {
            type Output = $name;
            fn add(self, rhs: $name) -> $name {
                $name(self.0 + rhs.0)
            }
        }

        impl Sub for $name {
            type Output = $name;
            fn sub(self, rhs: $name) -> $name {
                $name(self.0 - rhs.0)
            }
        }
    };
}

quantity!(
    /// Time in picoseconds.
    Ps
);
quantity!(
    /// Capacitance in femtofarads.
    Ff
);
quantity!(
    /// Resistance in kilo-ohms.
    Kohm
);

/// A failed unit conversion.
#[derive(Copy, Clone, PartialEq, Debug)]
pub enum UnitError {
    /// DBU per micron was zero.
    Zero,
    /// The micron value is not an exact multiple of 1 / DBU-per-micron.
    NotExact {
        /// The offending value in microns.
        microns: f64,
    },
    /// The result does not fit in a DBU coordinate.
    Overflow {
        /// The offending value in microns.
        microns: f64,
    },
}

impl fmt::Display for UnitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UnitError::Zero => write!(f, "database units per micron must not be zero"),
            UnitError::NotExact { microns } => {
                write!(
                    f,
                    "{microns} um is not an exact multiple of the database unit"
                )
            }
            UnitError::Overflow { microns } => {
                write!(f, "{microns} um does not fit in a 32-bit coordinate")
            }
        }
    }
}

impl std::error::Error for UnitError {}

/// The number of database units per micron. Never zero.
#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug)]
pub struct DbuPerMicron(u32);

/// The largest database-units-per-Bookshelf-unit scale: the upper bound of the knob
/// `lib.synthetic.scale` and of the search in [`DbuPerMicron::exact_scale`].
pub const MAX_SCALE: u32 = 1_000_000;

impl DbuPerMicron {
    /// Wraps a non-zero count.
    ///
    /// # Errors
    /// Returns [`UnitError::Zero`] when `dbu` is 0.
    pub fn new(dbu: u32) -> Result<Self, UnitError> {
        if dbu == 0 {
            Err(UnitError::Zero)
        } else {
            Ok(Self(dbu))
        }
    }

    /// The count of DBU per micron.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }

    /// Converts microns to DBU. The value must be an exact multiple of one DBU, up to a
    /// tolerance of `1e-9 * dbu_per_micron` DBU that absorbs floating-point error.
    ///
    /// # Errors
    /// Returns [`UnitError::Overflow`] when the result does not fit in `i32`, and
    /// [`UnitError::NotExact`] when the value is not a whole number of DBU.
    pub fn to_dbu(self, microns: f64) -> Result<Dbu, UnitError> {
        self.to_dbu_counted(microns, &Probe::off())
    }

    /// [`DbuPerMicron::to_dbu`], counting its step into `probe`.
    ///
    /// # Errors
    /// As [`DbuPerMicron::to_dbu`].
    #[allow(clippy::cast_possible_truncation)] // range is checked just before the cast
    pub fn to_dbu_counted(self, microns: f64, probe: &Probe) -> Result<Dbu, UnitError> {
        probe.add(1);
        let scale = f64::from(self.0);
        let product = microns * scale;
        let rounded = product.round_ties_even();
        if !(rounded >= f64::from(Dbu::MIN) && rounded <= f64::from(Dbu::MAX)) {
            return Err(UnitError::Overflow { microns });
        }
        if (product - rounded).abs() > 1e-9 * scale {
            return Err(UnitError::NotExact { microns });
        }
        Ok(rounded as Dbu)
    }

    /// Converts microns to DBU, rounded up, so the result is never below the request. A
    /// product within `1e-9 * dbu_per_micron` of a whole number counts as that number, the
    /// tolerance of [`DbuPerMicron::to_dbu`].
    ///
    /// # Errors
    /// Returns [`UnitError::Overflow`] when the value is not finite or the result does not fit
    /// in `i32`.
    #[allow(clippy::cast_possible_truncation)] // range is checked just before the cast
    pub fn to_dbu_ceil(self, microns: f64) -> Result<Dbu, UnitError> {
        self.to_dbu_ceil_counted(microns, &Probe::off())
    }

    /// [`DbuPerMicron::to_dbu_ceil`], counting its step into `probe`.
    ///
    /// # Errors
    /// As [`DbuPerMicron::to_dbu_ceil`].
    #[allow(clippy::cast_possible_truncation)] // range is checked just before the cast
    pub fn to_dbu_ceil_counted(self, microns: f64, probe: &Probe) -> Result<Dbu, UnitError> {
        probe.add(1);
        let scale = f64::from(self.0);
        let product = microns * scale;
        let near = product.round_ties_even();
        let v = if (product - near).abs() <= 1e-9 * scale {
            near
        } else {
            product.ceil()
        };
        if !(v >= f64::from(Dbu::MIN) && v <= f64::from(Dbu::MAX)) {
            return Err(UnitError::Overflow { microns });
        }
        Ok(v as Dbu)
    }

    /// The smallest scale that is a multiple of this one and converts `microns` exactly, or
    /// `None` for a value that is not finite.
    ///
    /// The shortest decimal text of the value is `n / 10^k`. In lowest terms the denominator
    /// is the least exact multiplier, and the answer is the least common multiple of it and
    /// this scale. The work is linear in the number of digits.
    #[must_use]
    pub fn exact_scale_needed(self, microns: f64) -> Option<u64> {
        self.exact_scale_needed_counted(microns, &Probe::off())
    }

    /// [`DbuPerMicron::exact_scale_needed`], counting its steps into `probe`: the call and each
    /// turn of the loop that takes the common multiple.
    #[must_use]
    pub fn exact_scale_needed_counted(self, microns: f64, probe: &Probe) -> Option<u64> {
        probe.add(1);
        if !microns.is_finite() {
            return None;
        }
        // `{:e}` prints the shortest digits that read back as the same f64: `d.ddde<exp>`.
        let text = format!("{:e}", microns.abs());
        let (mantissa, exp) = text.split_once('e')?;
        let exp: i64 = exp.parse().ok()?;
        let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
        let n: u64 = digits.parse().ok()?;
        // value = n * 10^(exp - (len - 1)); only a negative power gives a denominator.
        let k = (i64::try_from(digits.len()).ok()? - 1 - exp).max(0);
        let k = u32::try_from(k).ok()?;
        let (twos, fives) = (n.trailing_zeros(), factors_of_five(n));
        let den2 = k.saturating_sub(if n == 0 { k } else { twos });
        let den5 = k.saturating_sub(if n == 0 { k } else { fives });
        let den = 2_u128
            .checked_pow(den2)?
            .checked_mul(5_u128.checked_pow(den5)?)?;
        let scale = u128::from(self.0);
        let lcm = scale / gcd(scale, den, probe) * den;
        u64::try_from(lcm).ok()
    }

    /// [`DbuPerMicron::exact_scale_needed`] when it is at most `max`.
    #[must_use]
    pub fn exact_scale(self, microns: f64, max: u32) -> Option<u32> {
        self.exact_scale_counted(microns, max, &Probe::off())
    }

    /// [`DbuPerMicron::exact_scale`], counting its steps into `probe`.
    #[must_use]
    pub fn exact_scale_counted(self, microns: f64, max: u32, probe: &Probe) -> Option<u32> {
        self.exact_scale_needed_counted(microns, probe)
            .and_then(|s| u32::try_from(s).ok())
            .filter(|s| *s <= max)
    }
}

/// How many times 5 divides `n` (for `n` above zero).
fn factors_of_five(mut n: u64) -> u32 {
    let mut c = 0;
    while n != 0 && n.is_multiple_of(5) {
        n /= 5;
        c += 1;
    }
    c
}

fn gcd(mut a: u128, mut b: u128, probe: &Probe) -> u128 {
    while b != 0 {
        probe.add(1);
        (a, b) = (b, a % b);
    }
    a
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_scale_is_the_reduced_denominator() {
        let u = |n| DbuPerMicron::new(n).unwrap();
        let needed = |s, v| u(s).exact_scale_needed(v);
        assert_eq!(needed(1, 0.5), Some(2));
        assert_eq!(needed(2, 0.25), Some(4));
        assert_eq!(needed(1, 1e-3), Some(1000));
        assert_eq!(needed(1, 0.125), Some(8));
        assert_eq!(needed(1, 0.333_333_3), Some(10_000_000));
        assert_eq!(needed(3, 0.5), Some(6));
        assert_eq!(needed(1, -0.5), Some(2));
        assert_eq!(needed(1, 3.0), Some(1));
        assert_eq!(needed(4, 0.0), Some(4));
        assert_eq!(needed(1, 1.5e-7), Some(20_000_000));
        assert_eq!(needed(1, f64::NAN), None);
        assert_eq!(needed(1, f64::INFINITY), None);
        // The limit is part of the answer.
        assert_eq!(u(1).exact_scale(0.125, 1_000_000), Some(8));
        assert_eq!(u(1).exact_scale(0.125, 4), None);
        assert_eq!(u(1).exact_scale(0.333_333_3, MAX_SCALE), None);
    }

    #[test]
    fn exact_scale_agrees_with_to_dbu() {
        let one = DbuPerMicron::new(1).unwrap();
        for v in [0.5, 0.25, 0.125, 0.001, 0.75, 12.34, 0.04, 1e-5, 2.5e-3] {
            let s = one.exact_scale_needed(v).unwrap();
            let at = DbuPerMicron::new(u32::try_from(s).unwrap()).unwrap();
            assert!(at.to_dbu(v).is_ok(), "{v} at {s}");
            // Half the scale does not work, when it is a smaller multiple.
            if s.is_multiple_of(2) {
                let half = DbuPerMicron::new(u32::try_from(s / 2).unwrap()).unwrap();
                assert!(half.to_dbu(v).is_err(), "{v} at {}", s / 2);
            }
        }
    }

    #[test]
    fn to_dbu_exact() {
        let u = DbuPerMicron::new(2000).unwrap();
        assert_eq!(u.to_dbu(0.1), Ok(200));
    }

    #[test]
    fn to_dbu_not_exact() {
        let u = DbuPerMicron::new(2000).unwrap();
        assert!(matches!(u.to_dbu(0.00001), Err(UnitError::NotExact { .. })));
    }

    #[test]
    fn to_dbu_overflow() {
        let u = DbuPerMicron::new(2000).unwrap();
        assert!(matches!(u.to_dbu(2.0e6), Err(UnitError::Overflow { .. })));
    }

    #[test]
    fn to_dbu_negative() {
        let u = DbuPerMicron::new(2000).unwrap();
        assert_eq!(u.to_dbu(-0.1), Ok(-200));
        // -1.1 * 100 is -110.00000000000001, which must round to -110, not floor to -111.
        let c = DbuPerMicron::new(100).unwrap();
        assert_eq!(c.to_dbu(-1.1), Ok(-110));
        assert!(matches!(
            u.to_dbu(-0.00001),
            Err(UnitError::NotExact { .. })
        ));
        assert!(matches!(u.to_dbu(-2.0e6), Err(UnitError::Overflow { .. })));
    }

    #[test]
    fn to_dbu_negative_range_edge() {
        let u = DbuPerMicron::new(1).unwrap();
        assert_eq!(u.to_dbu(-2_147_483_648.0), Ok(Dbu::MIN));
        assert!(matches!(
            u.to_dbu(-2_147_483_649.0),
            Err(UnitError::Overflow { .. })
        ));
    }

    #[test]
    fn to_dbu_ceil_rounds_up_within_the_tolerance() {
        let u = DbuPerMicron::new(1000).unwrap();
        // 0.0105 um is 10.5 DBU: up to 11 (half to even would give 10).
        assert_eq!(u.to_dbu_ceil(0.0105), Ok(11));
        // 0.015 * 1000 is 15.000000000000002, within the tolerance of 15.
        assert_eq!(u.to_dbu_ceil(0.015), Ok(15));
        assert_eq!(u.to_dbu_ceil(-0.0105), Ok(-10));
        let one = DbuPerMicron::new(1).unwrap();
        assert_eq!(one.to_dbu_ceil(2_147_483_647.0), Ok(Dbu::MAX));
        for v in [2_147_483_648.0, f64::NAN, f64::INFINITY] {
            assert!(
                matches!(one.to_dbu_ceil(v), Err(UnitError::Overflow { .. })),
                "{v}"
            );
        }
    }

    #[test]
    fn zero_is_an_error() {
        assert_eq!(DbuPerMicron::new(0), Err(UnitError::Zero));
    }

    #[test]
    fn quantities_add_and_sub() {
        assert_eq!(Ps(1.5) + Ps(2.0), Ps(3.5));
        assert_eq!(Ff(3.0) - Ff(1.0), Ff(2.0));
        assert_eq!(Kohm(1.0) + Kohm(1.0), Kohm(2.0));
    }

    #[test]
    fn errors_display() {
        assert!(UnitError::Zero.to_string().contains("zero"));
        assert!(
            UnitError::NotExact { microns: 0.5 }
                .to_string()
                .contains("0.5")
        );
    }
}
