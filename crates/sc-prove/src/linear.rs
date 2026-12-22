//! Integers modulo `2^w` and linear forms over them: what a proof about the sum of a word counts
//! with.

use std::collections::BTreeMap;

/// The words of a coefficient.
const LIMBS: usize = 4;

/// A coefficient: an unsigned integer of `64 * LIMBS` bits, little endian, with the wrapping
/// operations of the machine integers. A caller that counts modulo `2^w` masks the result.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Coef([u64; LIMBS]);

#[allow(
    clippy::cast_possible_truncation,
    clippy::needless_range_loop,
    reason = "limb arithmetic: the casts take the low word of a wider product, the loops index two arrays"
)]
impl Coef {
    /// The width in bits.
    pub const BITS: u32 = 64 * LIMBS as u32;
    /// The number 0.
    pub const ZERO: Coef = Coef([0; LIMBS]);
    /// The number 1.
    pub const ONE: Coef = Coef([1, 0, 0, 0]);
    /// The number 2.
    pub const TWO: Coef = Coef([2, 0, 0, 0]);
    /// Every bit set: -1.
    pub const MAX: Coef = Coef([u64::MAX; LIMBS]);

    /// The two's complement of `x`, sign extended over every word.
    #[must_use]
    pub fn from_i128(x: i128) -> Coef {
        let u = x.cast_unsigned();
        let fill = if x < 0 { u64::MAX } else { 0 };
        let mut w = [fill; LIMBS];
        w[0] = u as u64;
        w[1] = (u >> 64) as u64;
        Coef(w)
    }

    /// The `w` low bits set (all of them at `w` of `64 * LIMBS` or more).
    #[must_use]
    pub fn low_bits(w: u32) -> Coef {
        let mut out = [0u64; LIMBS];
        for (i, o) in out.iter_mut().enumerate() {
            let lo = 64 * i as u32;
            *o = if w >= lo + 64 {
                u64::MAX
            } else if w > lo {
                (1u64 << (w - lo)) - 1
            } else {
                0
            };
        }
        Coef(out)
    }

    /// The sum.
    #[must_use]
    pub fn wrapping_add(self, o: Coef) -> Coef {
        let (mut out, mut carry) = ([0u64; LIMBS], false);
        for i in 0..LIMBS {
            let (s, c1) = self.0[i].overflowing_add(o.0[i]);
            let (s, c2) = s.overflowing_add(u64::from(carry));
            out[i] = s;
            carry = c1 || c2;
        }
        Coef(out)
    }

    /// The difference.
    #[must_use]
    pub fn wrapping_sub(self, o: Coef) -> Coef {
        self.wrapping_add(o.wrapping_neg())
    }

    /// Whether bit 0 is set.
    #[must_use]
    pub fn is_odd(self) -> bool {
        self.0[0] & 1 == 1
    }

    /// The words of 64 bits, the lowest first.
    #[must_use]
    pub fn words(self) -> [u64; 4] {
        self.0
    }

    /// The number of zero bits below the lowest bit that is set, [`Coef::BITS`] for 0.
    #[must_use]
    pub fn trailing_zeros(self) -> u32 {
        (0..)
            .zip(self.0)
            .find(|(_, x)| *x != 0)
            .map_or(Coef::BITS, |(i, x)| 64 * i + x.trailing_zeros())
    }

    /// The value shifted right by one bit.
    #[must_use]
    pub fn shr1(self) -> Coef {
        let mut out = self.0;
        for i in 0..LIMBS {
            out[i] >>= 1;
            if i + 1 < LIMBS {
                out[i] |= self.0[i + 1] << 63;
            }
        }
        Coef(out)
    }

    /// The negation.
    #[must_use]
    pub fn wrapping_neg(self) -> Coef {
        let mut inv = self;
        for x in &mut inv.0 {
            *x = !*x;
        }
        inv.wrapping_add(Coef::ONE)
    }

    /// The value times `2^k`.
    #[must_use]
    pub fn wrapping_shl(self, k: u32) -> Coef {
        let k = k as usize;
        if k >= 64 * LIMBS {
            return Coef::ZERO;
        }
        let (words, bits) = (k / 64, k % 64);
        let mut out = [0u64; LIMBS];
        for i in words..LIMBS {
            out[i] = self.0[i - words] << bits;
            if bits > 0 && i > words {
                out[i] |= self.0[i - words - 1] >> (64 - bits);
            }
        }
        Coef(out)
    }

    /// The product.
    #[must_use]
    pub fn wrapping_mul(self, o: Coef) -> Coef {
        let mut out = [0u64; LIMBS];
        for i in 0..LIMBS {
            let mut carry = 0u128;
            for j in 0..LIMBS - i {
                let cur =
                    u128::from(out[i + j]) + u128::from(self.0[i]) * u128::from(o.0[j]) + carry;
                out[i + j] = cur as u64;
                carry = cur >> 64;
            }
        }
        Coef(out)
    }
}

impl std::ops::BitAnd for Coef {
    type Output = Coef;

    fn bitand(self, o: Coef) -> Coef {
        let mut out = self.0;
        for (x, y) in out.iter_mut().zip(o.0) {
            *x &= y;
        }
        Coef(out)
    }
}

/// A linear form over variables `K` and a constant, modulo `2^w`. A variable with the coefficient
/// 0 is not in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Form<K: Ord> {
    mask: Coef,
    constant: Coef,
    terms: BTreeMap<K, Coef>,
}

impl<K: Ord> Form<K> {
    /// The form 0 modulo `2^w`, `w` at most [`Coef::BITS`].
    #[must_use]
    pub fn new(w: u32) -> Form<K> {
        debug_assert!(w <= Coef::BITS);
        Form {
            mask: Coef::low_bits(w),
            constant: Coef::ZERO,
            terms: BTreeMap::new(),
        }
    }

    /// Adds `c`.
    pub fn add_constant(&mut self, c: Coef) {
        self.constant = self.constant.wrapping_add(c) & self.mask;
    }

    /// Adds `c` times `k`.
    pub fn add(&mut self, k: K, c: Coef) {
        match self.terms.entry(k) {
            std::collections::btree_map::Entry::Vacant(e) => {
                if c & self.mask != Coef::ZERO {
                    e.insert(c & self.mask);
                }
            }
            std::collections::btree_map::Entry::Occupied(mut e) => {
                let sum = e.get().wrapping_add(c) & self.mask;
                if sum == Coef::ZERO {
                    e.remove();
                } else {
                    e.insert(sum);
                }
            }
        }
    }

    /// Adds `c` times the bit `k`, or `c * (1 - k)` when it is complemented.
    pub fn add_bit(&mut self, k: K, compl: bool, c: Coef) {
        if compl {
            self.add_constant(c);
            self.add(k, c.wrapping_neg());
        } else {
            self.add(k, c);
        }
    }

    /// Removes `k` and gives its coefficient.
    pub fn take(&mut self, k: &K) -> Coef {
        self.terms.remove(k).unwrap_or(Coef::ZERO)
    }

    /// Removes the bit `k` and gives the coefficient of its value, or of `1 - k` when it is
    /// complemented; the constant is changed for that.
    pub fn take_bit(&mut self, k: &K, compl: bool) -> Coef {
        let c = self.take(k);
        if compl {
            self.add_constant(c);
            c.wrapping_neg() & self.mask
        } else {
            c
        }
    }

    /// Removes the last variable and gives it with its coefficient.
    pub fn pop_last(&mut self) -> Option<(K, Coef)> {
        self.terms.pop_last()
    }

    /// `c` modulo `2^w`.
    #[must_use]
    pub fn reduce(&self, c: Coef) -> Coef {
        c & self.mask
    }

    /// The number of variables.
    #[must_use]
    pub fn len(&self) -> usize {
        self.terms.len()
    }

    /// Whether the form has no variable.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.terms.is_empty()
    }

    /// The greatest `k` for which the form is 0 modulo `2^k`, [`Coef::BITS`] for the form 0.
    #[must_use]
    pub fn trailing_zeros(&self) -> u32 {
        let all = self.terms.values().chain([&self.constant]);
        all.map(|c| c.trailing_zeros()).min().unwrap_or(Coef::BITS)
    }

    /// The coefficient of `k`.
    #[must_use]
    pub fn coefficient(&self, k: &K) -> Coef {
        self.terms.get(k).copied().unwrap_or(Coef::ZERO)
    }

    /// The constant.
    #[must_use]
    pub fn constant(&self) -> Coef {
        self.constant
    }

    /// The variables with their coefficients, in order.
    pub fn terms(&self) -> impl DoubleEndedIterator<Item = (&K, Coef)> {
        self.terms.iter().map(|(k, c)| (k, *c))
    }

    /// Whether the form is 0.
    #[must_use]
    pub fn is_zero(&self) -> bool {
        self.terms.is_empty() && self.constant == Coef::ZERO
    }
}

#[cfg(test)]
#[allow(
    clippy::cast_possible_truncation,
    reason = "the tests split a u128 into its two low words"
)]
mod tests {
    use super::{Coef, Form};

    fn co(x: u128) -> Coef {
        Coef([x as u64, (x >> 64) as u64, 0, 0])
    }

    fn val(c: Coef) -> u128 {
        assert_eq!((c.0[2], c.0[3]), (0, 0), "{c:?}");
        u128::from(c.0[0]) | (u128::from(c.0[1]) << 64)
    }

    const XS: [u128; 8] = [
        0,
        1,
        u128::MAX,
        u128::MAX / 3,
        0x8000_0000_0000_0000,
        0xffff_ffff_ffff_ffff,
        0x1_0000_0000_0000_0001,
        0x0123_4567_89ab_cdef_fedc_ba98_7654_3210,
    ];

    #[test]
    fn add_sub_neg_mul_agree_with_u128_below_2_to_128() {
        for &a in &XS {
            for &b in &XS {
                // Sums and products that carry out of 128 bits are not compared: the top words
                // hold them, so the low 128 bits are.
                let (sum, diff, prod) = (
                    co(a).wrapping_add(co(b)),
                    co(a).wrapping_sub(co(b)),
                    co(a).wrapping_mul(co(b)),
                );
                assert_eq!(sum.0[0], a.wrapping_add(b) as u64);
                assert_eq!(sum.0[1], (a.wrapping_add(b) >> 64) as u64);
                assert_eq!(diff.0[0], a.wrapping_sub(b) as u64);
                assert_eq!(diff.0[1], (a.wrapping_sub(b) >> 64) as u64);
                assert_eq!(prod.0[0], a.wrapping_mul(b) as u64, "{a:x} * {b:x}");
                assert_eq!(prod.0[1], (a.wrapping_mul(b) >> 64) as u64, "{a:x} * {b:x}");
                // The carry of the sum above bit 127 is in the third word.
                assert_eq!(sum.0[2], u64::from(a.checked_add(b).is_none()));
            }
            let n = co(a).wrapping_neg();
            assert_eq!(n.wrapping_add(co(a)), Coef::ZERO);
            assert_eq!(val(co(a).wrapping_add(n)), 0);
            // A negation of a small value fills the top words with ones.
            assert_eq!(n.0[3], if a == 0 { 0 } else { u64::MAX });
        }
    }

    #[test]
    fn mul_carries_across_words() {
        // (2^64 - 1)^2 = 2^128 - 2^65 + 1: the carry of the low product lands in word 1 and 2.
        let a = Coef([u64::MAX, 0, 0, 0]);
        assert_eq!(a.wrapping_mul(a).0, [1, u64::MAX - 1, 0, 0]);
        // 2^64 * 2^64 = 2^128: word 2.
        let b = Coef([0, 1, 0, 0]);
        assert_eq!(b.wrapping_mul(b).0, [0, 0, 1, 0]);
        // (2^128 - 1) * (2^128 - 1) mod 2^256 = 2^256 - 2^129 + 1.
        let m = Coef([u64::MAX, u64::MAX, 0, 0]);
        assert_eq!(m.wrapping_mul(m).0, [1, 0, u64::MAX - 1, u64::MAX]);
        // The product wraps at 256 bits.
        let top = Coef([0, 0, 0, 1 << 63]);
        assert_eq!(top.wrapping_mul(Coef::TWO), Coef::ZERO);
    }

    #[test]
    fn shl_moves_bits_across_words() {
        let x = 0x0123_4567_89ab_cdef_fedc_ba98_7654_3211u128;
        for k in [
            0u32, 1, 63, 64, 65, 127, 128, 129, 191, 192, 193, 255, 256, 300,
        ] {
            let got = co(x).wrapping_shl(k);
            // The expected words: bit i of the value moves to bit i + k, below 256.
            let mut want = [0u64; 4];
            for i in 0..128u32 {
                if (x >> i) & 1 == 1 && i + k < 256 {
                    want[((i + k) / 64) as usize] |= 1 << ((i + k) % 64);
                }
            }
            assert_eq!(got.0, want, "shl {k}");
            if k < 128 {
                assert_eq!(
                    (got.0[0], got.0[1]),
                    (x.wrapping_shl(k) as u64, (x.wrapping_shl(k) >> 64) as u64),
                    "shl {k} against u128"
                );
            }
        }
    }

    #[test]
    fn low_bits_shr_and_sign_extension() {
        assert_eq!(Coef::low_bits(0), Coef::ZERO);
        assert_eq!(Coef::low_bits(1).0, [1, 0, 0, 0]);
        assert_eq!(Coef::low_bits(65).0, [u64::MAX, 1, 0, 0]);
        assert_eq!(Coef::low_bits(256), Coef::MAX);
        assert_eq!(Coef([2, 1, 0, 0]).shr1().0, [1 | (1 << 63), 0, 0, 0]);
        assert!(Coef([3, 0, 0, 0]).is_odd() && !Coef([2, 0, 0, 0]).is_odd());
        assert_eq!(Coef::from_i128(-1), Coef::MAX);
        assert_eq!(
            Coef::from_i128(-2).0,
            [u64::MAX - 1, u64::MAX, u64::MAX, u64::MAX]
        );
        assert_eq!(Coef::from_i128(5).0, [5, 0, 0, 0]);
    }

    #[test]
    fn the_lowest_bit_that_is_set() {
        assert_eq!(Coef::ZERO.trailing_zeros(), 256);
        for k in [0, 1, 63, 64, 130, 255] {
            assert_eq!(Coef::MAX.wrapping_shl(k).trailing_zeros(), k);
        }
    }

    #[test]
    fn a_form_counts_modulo_its_width() {
        let mut f = Form::new(3);
        f.add(7, co(5));
        f.add_bit(7, true, co(2));
        // 5 x + 2 (1 - x) = 3 x + 2.
        assert_eq!((f.coefficient(&7), f.constant()), (co(3), co(2)));
        f.add(9, co(8));
        f.add(7, co(5));
        assert_eq!(f.terms().count(), 0, "8 is 0 modulo 8");
        assert!(!f.is_zero());
        f.add_constant(co(6));
        assert!(f.is_zero());
        f.add(1, co(3));
        // 3 x = 3 - 3 (1 - x), and -3 is 5.
        assert_eq!((f.take_bit(&1, true), f.constant()), (co(5), co(3)));
        assert_eq!(f.terms().count(), 0);
    }
}
