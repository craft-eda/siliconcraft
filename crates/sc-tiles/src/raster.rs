//! A coverage raster held at 4 bits per sample, as the tile encoding stores it.

use crate::RASTER_LEN;

/// Bytes of a [`Raster`]: two samples per byte.
pub const RASTER_BYTES: usize = RASTER_LEN / 2;

/// Coverage to 4 bits: `round(v * 15 / 255)`, at least 1 where anything covers.
#[must_use]
#[allow(clippy::cast_possible_truncation, reason = "the level is at most 15")]
pub(crate) fn quant4(v: u8) -> u8 {
    if v == 0 {
        return 0;
    }
    (((u32::from(v) * 15 + 127) / 255) as u8).max(1)
}

/// A coverage raster of [`RASTER_LEN`] samples (row 0 is the lowest y) as 4-bit levels, two per
/// byte, the high nibble first: the bytes of a raster block of the encoding. A level `q` reads
/// back as the coverage `q * 17`, so 15 is 255.
#[derive(Clone, PartialEq, Eq)]
pub struct Raster(Box<[u8; RASTER_BYTES]>);

impl std::fmt::Debug for Raster {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let set = self.0.iter().filter(|b| **b != 0).count();
        write!(f, "Raster({set} of {RASTER_BYTES} bytes set)")
    }
}

impl Raster {
    /// The raster of the coverage `c` (covered fraction times 255), each sample rounded to its
    /// 4-bit level.
    #[must_use]
    pub fn from_coverage(c: &[u8; RASTER_LEN]) -> Raster {
        let mut out = Self::zeroed();
        for (o, [a, b]) in out.0.iter_mut().zip(c.as_chunks::<2>().0) {
            *o = quant4(*a) << 4 | quant4(*b);
        }
        out
    }

    /// The raster of the packed bytes of a raster block; `None` unless there are exactly
    /// [`RASTER_BYTES`].
    #[must_use]
    pub fn from_packed(bytes: &[u8]) -> Option<Raster> {
        let a: &[u8; RASTER_BYTES] = bytes.try_into().ok()?;
        let mut out = Self::zeroed();
        out.0.copy_from_slice(a);
        Some(out)
    }

    fn zeroed() -> Raster {
        match vec![0u8; RASTER_BYTES].into_boxed_slice().try_into() {
            Ok(b) => Raster(b),
            Err(_) => unreachable!("the length is RASTER_BYTES"),
        }
    }

    /// The packed bytes, two samples per byte, the high nibble first.
    #[must_use]
    pub fn packed(&self) -> &[u8; RASTER_BYTES] {
        &self.0
    }

    /// The 4-bit level of sample `i` (row-major, row 0 the lowest y).
    #[must_use]
    pub fn level(&self, i: usize) -> u8 {
        let b = self.0[i / 2];
        if i.is_multiple_of(2) { b >> 4 } else { b & 15 }
    }

    /// The coverage of sample `i`: its level times 17.
    #[must_use]
    pub fn sample(&self, i: usize) -> u8 {
        self.level(i) * 17
    }

    /// Every sample as coverage, one byte each.
    #[must_use]
    #[doc(hidden)]
    pub fn to_coverage(&self) -> Box<[u8; RASTER_LEN]> {
        let mut data = crate::zeroed_raster();
        for (pair, b) in data.as_chunks_mut::<2>().0.iter_mut().zip(self.0.iter()) {
            pair[0] = (b >> 4) * 17;
            pair[1] = (b & 15) * 17;
        }
        data
    }

    /// Each sample becomes the larger of itself and the same sample of `other`.
    pub fn max_assign(&mut self, other: &Raster) {
        for (a, b) in self.0.iter_mut().zip(other.0.iter()) {
            let hi = (*a >> 4).max(*b >> 4);
            let lo = (*a & 15).max(*b & 15);
            *a = hi << 4 | lo;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packs_two_levels_a_byte_high_nibble_first() {
        let mut c = crate::zeroed_raster();
        c[0] = 255;
        c[1] = 17;
        c[2] = 1;
        c[5] = 128;
        let r = Raster::from_coverage(&c);
        assert_eq!(r.packed()[0], 0xf1);
        assert_eq!(r.packed()[1], 0x10);
        assert_eq!(r.packed()[2], 0x08);
        assert_eq!(
            [r.sample(0), r.sample(1), r.sample(2), r.sample(5)],
            [255, 17, 17, 136]
        );
        let back = r.to_coverage();
        assert_eq!(back[..6], [255, 17, 17, 0, 0, 136]);
        assert_eq!(Raster::from_coverage(&back), r);
        assert!(Raster::from_packed(&[0; 3]).is_none());
        assert_eq!(Raster::from_packed(r.packed()), Some(r));
    }

    #[test]
    fn max_is_per_sample() {
        let mut a = crate::zeroed_raster();
        let mut b = crate::zeroed_raster();
        (a[0], a[1], b[0], b[1]) = (255, 17, 34, 102);
        let mut ra = Raster::from_coverage(&a);
        ra.max_assign(&Raster::from_coverage(&b));
        assert_eq!([ra.sample(0), ra.sample(1)], [255, 102]);
    }
}
