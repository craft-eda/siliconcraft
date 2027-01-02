//! The type of a value: an integer of a width, or an array of equal integer elements.

use crate::ids::MAX_WIDTH;

/// The type of a value of the Word IR.
///
/// An array `!array<N x iW>` holds `N` elements of `W` bits, element 0 in the lowest bits. It
/// is stored as `N * W` bits with the element width `W` beside them, so every pass that reads
/// only the width sees the bits of the array.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Ty {
    /// An integer of this many bits.
    Int(u32),
    /// An array.
    Array {
        /// The number of elements, at least 1.
        len: u32,
        /// The width of an element in bits, at least 1.
        elem: u32,
    },
}

impl Ty {
    /// The type from its stored pair: the total width and the element width (0 for an integer).
    /// `None` when the pair is not a type: a zero or too large width, or an element width that
    /// does not divide the width.
    #[must_use]
    pub fn from_stored(width: u32, elem: u32) -> Option<Ty> {
        if !(1..=MAX_WIDTH).contains(&width) {
            return None;
        }
        if elem == 0 {
            return Some(Ty::Int(width));
        }
        width.is_multiple_of(elem).then(|| Ty::Array {
            len: width / elem,
            elem,
        })
    }

    /// An array type, or `None` when `len` or `elem` is zero or the array has more than
    /// [`MAX_WIDTH`] bits.
    #[must_use]
    pub fn array(len: u32, elem: u32) -> Option<Ty> {
        let bits = u64::from(len) * u64::from(elem);
        (len >= 1 && elem >= 1 && bits <= u64::from(MAX_WIDTH)).then_some(Ty::Array { len, elem })
    }

    /// The stored pair: the total width and the element width (0 for an integer).
    #[must_use]
    pub fn stored(self) -> (u32, u32) {
        match self {
            Ty::Int(w) => (w, 0),
            // A value built by hand with sizes whose product overflows has a width that the
            // verifier refuses.
            Ty::Array { len, elem } => (len.saturating_mul(elem), elem),
        }
    }

    /// The total number of bits.
    #[must_use]
    pub fn bits(self) -> u32 {
        self.stored().0
    }

    /// Whether this is an array.
    #[must_use]
    pub fn is_array(self) -> bool {
        matches!(self, Ty::Array { .. })
    }
}

impl std::fmt::Display for Ty {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Ty::Int(w) => write!(f, "i{w}"),
            Ty::Array { len, elem } => write!(f, "!array<{len} x i{elem}>"),
        }
    }
}
