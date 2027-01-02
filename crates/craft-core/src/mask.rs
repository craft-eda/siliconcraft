//! The masks of a layer that is made with several masks (LEF/DEF `MASK`).

use std::fmt;
use std::num::NonZeroU8;

/// The mask of a shape (`MASK maskNum`), counted from 1. `None` when the source gives no mask:
/// the shape has none, which is not mask 1.
pub type Mask = Option<NonZeroU8>;

/// The masks that a via gives its shapes on its three layers (`MASK viaMaskNum`): three
/// hexadecimal digits, for the top, the cut and the bottom layer. The digit 0 is no mask. The
/// default is a via without masks.
///
/// ```
/// use craft_core::mask::ViaMask;
/// let m = ViaMask::from_hex("13").unwrap();
/// assert_eq!(m.top(), None);
/// assert_eq!(m.cut().unwrap().get(), 1);
/// assert_eq!(m.bottom().unwrap().get(), 3);
/// assert_eq!(m.to_string(), "013");
/// ```
#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug, Default)]
pub struct ViaMask(u16);

impl ViaMask {
    /// No mask on any layer.
    pub const NONE: Self = Self(0);

    /// The masks as one number, `0x<top><cut><bottom>`; `None` for more than three digits.
    #[must_use]
    pub fn from_bits(bits: u32) -> Option<Self> {
        u16::try_from(bits).ok().filter(|&b| b < 0x1000).map(Self)
    }

    /// The masks as one number, `0x<top><cut><bottom>`.
    #[must_use]
    pub fn bits(self) -> u32 {
        u32::from(self.0)
    }

    /// The masks of the text of `viaMaskNum`: hexadecimal digits, where missing leading digits
    /// are 0. `None` for another text or a value of more than three digits.
    #[must_use]
    pub fn from_hex(text: &str) -> Option<Self> {
        // `from_str_radix` takes a sign.
        if !text.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        Self::from_bits(u32::from_str_radix(text, 16).ok()?)
    }

    /// True when no layer has a mask.
    #[must_use]
    pub fn is_none(self) -> bool {
        self.0 == 0
    }

    fn digit(self, shift: u32) -> Mask {
        // A digit has four bits.
        NonZeroU8::new(((self.0 >> shift) & 0xf).to_le_bytes()[0])
    }

    /// The mask on the top layer.
    #[must_use]
    pub fn top(self) -> Mask {
        self.digit(8)
    }

    /// The mask of the bottom-most and then left-most cut.
    #[must_use]
    pub fn cut(self) -> Mask {
        self.digit(4)
    }

    /// The mask on the bottom layer.
    #[must_use]
    pub fn bottom(self) -> Mask {
        self.digit(0)
    }
}

/// The three digits, as `viaMaskNum` is written.
impl fmt::Display for ViaMask {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:03X}", self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_digits_are_top_cut_and_bottom() {
        let m = ViaMask::from_hex("a2F").unwrap();
        let digits = [m.top(), m.cut(), m.bottom()].map(|d| d.map_or(0, NonZeroU8::get));
        assert_eq!(digits, [10, 2, 15]);
        assert_eq!((m.bits(), m.to_string().as_str()), (0xa2f, "A2F"));
        assert_eq!(ViaMask::from_bits(0xa2f), Some(m));
        assert!(!m.is_none());
    }

    #[test]
    fn zero_is_no_mask() {
        for t in ["0", "000", "00000"] {
            assert_eq!(ViaMask::from_hex(t), Some(ViaMask::NONE), "{t}");
        }
        assert!(ViaMask::default().is_none());
        assert_eq!(ViaMask::NONE.to_string(), "000");
        assert_eq!(ViaMask::NONE.top(), None);
    }

    #[test]
    fn other_texts_are_refused() {
        for t in ["", "1000", "g", "+1", "-1", "0x1", "99999999999"] {
            assert_eq!(ViaMask::from_hex(t), None, "{t}");
        }
        assert_eq!(ViaMask::from_bits(0x1000), None);
    }
}
