//! Constant values of any width.

use craft_api::diag::Diagnostic;

use crate::codes::WRD0115;

/// A constant of `width` bits: little-endian 32-bit words with the unused high bits zero.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Bits {
    width: u32,
    words: Vec<u32>,
}

/// The number of 32-bit words that hold `width` bits.
fn word_count(width: u32) -> usize {
    (width as usize).div_ceil(32)
}

fn overflow(what: &str, width: u32) -> Diagnostic {
    Diagnostic::new(
        WRD0115,
        format!("constant {what} does not fit its width of {width} bits"),
    )
}

impl Bits {
    /// The value 0 of `width` bits.
    #[must_use]
    pub fn zero(width: u32) -> Bits {
        Bits {
            width,
            words: vec![0; word_count(width)],
        }
    }

    /// The value `v` of `width` bits.
    ///
    /// # Errors
    /// `WRD0115` when `v` has a bit set at or above `width`.
    pub fn from_u64(width: u32, v: u64) -> Result<Bits, Diagnostic> {
        if width < 64 && v >> width != 0 {
            return Err(overflow(&format!("{v:#x}"), width));
        }
        let words = (0..word_count(width))
            .map(|i| {
                if i < 2 {
                    u32::try_from((v >> (32 * i)) & u64::from(u32::MAX)).unwrap_or(0)
                } else {
                    0
                }
            })
            .collect();
        Ok(Bits { width, words })
    }

    /// The value of little-endian `words` in `width` bits. Missing high words are zero.
    ///
    /// # Errors
    /// `WRD0115` when a bit at or above `width` is set.
    pub fn from_words(width: u32, words: &[u32]) -> Result<Bits, Diagnostic> {
        let n = word_count(width);
        let rem = width % 32;
        let mut out = Vec::with_capacity(n);
        for (i, w) in words.iter().enumerate() {
            let too_high = if i >= n {
                *w != 0
            } else {
                rem != 0 && i == n - 1 && *w >> rem != 0
            };
            if too_high {
                return Err(overflow(&format!("word {i} = {w:#x}"), width));
            }
            if i < n {
                out.push(*w);
            }
        }
        out.resize(n, 0);
        Ok(Bits { width, words: out })
    }

    /// The value of `words` as stored: the caller has checked the count and the high bits.
    pub(crate) fn from_raw(width: u32, words: Vec<u32>) -> Bits {
        Bits { width, words }
    }

    /// The width in bits.
    #[must_use]
    pub fn width(&self) -> u32 {
        self.width
    }

    /// The little-endian 32-bit words.
    #[must_use]
    pub fn words(&self) -> &[u32] {
        &self.words
    }

    /// Bit `i`; false at or above the width.
    #[must_use]
    pub fn bit(&self, i: u32) -> bool {
        i < self.width && self.words[(i / 32) as usize] >> (i % 32) & 1 == 1
    }
}

#[cfg(test)]
mod tests {
    use crate::Bits;

    #[test]
    fn bits_from_u64() {
        let b = Bits::from_u64(8, 0x2a).unwrap();
        assert_eq!(b.words(), [0x2a]);
        assert_eq!(b.width(), 8);
        assert!(b.bit(1) && !b.bit(0) && !b.bit(8));
        let d = Bits::from_u64(4, 0x1f).unwrap_err();
        assert_eq!(d.code().as_str(), "WRD0115");
        let w = Bits::from_u64(70, u64::MAX).unwrap();
        assert_eq!(w.words(), [u32::MAX, u32::MAX, 0]);
        assert_eq!(Bits::from_u64(64, u64::MAX).unwrap().words().len(), 2);
        assert!(Bits::from_u64(1, 2).is_err());
        assert_eq!(Bits::zero(33).words(), [0, 0]);
    }

    #[test]
    fn bits_from_words() {
        let ok = Bits::from_words(70, &[1, 0, 0x3f]).unwrap();
        assert_eq!(ok.words(), [1, 0, 0x3f]);
        assert!(ok.bit(0) && ok.bit(64) && ok.bit(69) && !ok.bit(70));
        let d = Bits::from_words(70, &[1, 0, 0x40]).unwrap_err();
        assert_eq!(d.code().as_str(), "WRD0115");
        // A word past the width must be zero, and a short list is zero-extended.
        assert!(Bits::from_words(8, &[1, 1]).is_err());
        assert_eq!(Bits::from_words(8, &[1, 0]).unwrap().words(), [1]);
        assert_eq!(Bits::from_words(40, &[7]).unwrap().words(), [7, 0]);
    }
}
