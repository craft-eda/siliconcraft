//! Physical units and micron to DBU conversion.

use crate::geom::Dbu;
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
    #[allow(clippy::cast_possible_truncation)] // range is checked just before the cast
    pub fn to_dbu(self, microns: f64) -> Result<Dbu, UnitError> {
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

    /// The smallest scale above this one that converts `microns` exactly: a multiple of this
    /// scale, at most `max`, tested with [`DbuPerMicron::to_dbu`]. `None` when no such scale
    /// exists.
    #[must_use]
    pub fn exact_scale(self, microns: f64, max: u32) -> Option<u32> {
        (2..)
            .map_while(|d| self.0.checked_mul(d).filter(|s| *s <= max))
            .find(|s| Self(*s).to_dbu(microns).is_ok())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_scale_is_found_by_the_real_check() {
        let one = DbuPerMicron::new(1).unwrap();
        assert_eq!(one.exact_scale(0.5, 1_000_000), Some(2));
        assert_eq!(one.exact_scale(0.125, 1_000_000), Some(8));
        // 0.3333333 is a multiple of 1e-7 only, far above the maximum.
        assert_eq!(one.exact_scale(0.333_333_3, 1_000_000), None);
        // The limit is part of the answer.
        assert_eq!(one.exact_scale(0.125, 4), None);
        assert_eq!(
            DbuPerMicron::new(3).unwrap().exact_scale(0.5, 1_000_000),
            Some(6)
        );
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
