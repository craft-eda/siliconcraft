//! Concrete bit-vector values of any width.

use num_bigint::BigUint;

/// A value of `width` bits in limbs of 64 bits, lowest first. The bits above the width are 0.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Bv {
    width: u32,
    limbs: Vec<u64>,
}

/// The number of limbs of a width.
#[must_use]
pub fn limbs_of(width: u32) -> usize {
    width.div_ceil(64) as usize
}

impl Bv {
    /// The value 0.
    #[must_use]
    pub fn zero(width: u32) -> Self {
        Self {
            width,
            limbs: vec![0; limbs_of(width)],
        }
    }

    /// The value with every bit 1.
    #[must_use]
    pub fn ones(width: u32) -> Self {
        Self::from_limbs(width, vec![u64::MAX; limbs_of(width)])
    }

    /// `v` modulo `2^width`.
    #[must_use]
    pub fn from_u64(width: u32, v: u64) -> Self {
        let mut r = Self::zero(width);
        r.limbs[0] = v;
        r.trim();
        r
    }

    /// The value of a truth value, 1 bit wide.
    #[must_use]
    pub fn bit1(b: bool) -> Self {
        Self::from_u64(1, u64::from(b))
    }

    /// The value with only bit `i` set.
    #[must_use]
    pub fn one_hot(width: u32, i: u32) -> Self {
        let mut r = Self::zero(width);
        r.set(i);
        r
    }

    /// A value from limbs; missing limbs are 0 and bits above the width are dropped.
    #[must_use]
    pub fn from_limbs(width: u32, mut limbs: Vec<u64>) -> Self {
        limbs.resize(limbs_of(width), 0);
        let mut r = Self { width, limbs };
        r.trim();
        r
    }

    fn from_big(width: u32, v: &BigUint) -> Self {
        Self::from_limbs(width, v.to_u64_digits())
    }

    fn big(&self) -> BigUint {
        let digits = self
            .limbs
            .iter()
            .flat_map(|&l| [l as u32, (l >> 32) as u32])
            .collect();
        BigUint::new(digits)
    }

    /// Reads digits of a radix (2, 10 or 16). `None` for a bad digit.
    #[must_use]
    pub fn parse(width: u32, digits: &str, radix: u32) -> Option<Self> {
        // The parser of `BigUint` also takes a sign and underscores.
        if !digits.chars().all(|c| c.is_digit(radix)) {
            return None;
        }
        BigUint::parse_bytes(digits.as_bytes(), radix).map(|v| Self::from_big(width, &v))
    }

    fn trim(&mut self) {
        let r = self.width % 64;
        if r != 0
            && let Some(l) = self.limbs.last_mut()
        {
            *l &= (1 << r) - 1;
        }
    }

    /// The width in bits.
    #[must_use]
    pub fn width(&self) -> u32 {
        self.width
    }

    /// The limbs, lowest first.
    #[must_use]
    pub fn limbs(&self) -> &[u64] {
        &self.limbs
    }

    /// Bit `i`.
    #[must_use]
    pub fn bit(&self, i: u32) -> bool {
        self.limbs[(i / 64) as usize] >> (i % 64) & 1 == 1
    }

    /// Sets bit `i`.
    pub fn set(&mut self, i: u32) {
        self.limbs[(i / 64) as usize] |= 1 << (i % 64);
    }

    /// The highest bit.
    #[must_use]
    pub fn msb(&self) -> bool {
        self.bit(self.width - 1)
    }

    /// True for 0.
    #[must_use]
    pub fn is_zero(&self) -> bool {
        self.limbs.iter().all(|&l| l == 0)
    }

    /// True for 1.
    #[must_use]
    pub fn is_one(&self) -> bool {
        self.limbs[0] == 1 && self.limbs[1..].iter().all(|&l| l == 0)
    }

    /// True when every bit is 1.
    #[must_use]
    pub fn is_ones(&self) -> bool {
        self.count_ones() == self.width
    }

    /// The number of bits that are 1.
    #[must_use]
    pub fn count_ones(&self) -> u32 {
        self.limbs.iter().map(|l| l.count_ones()).sum()
    }

    /// The number of 0 bits below the lowest 1 (the width for 0).
    #[must_use]
    pub fn trailing_zeros(&self) -> u32 {
        (0..self.width).find(|&i| self.bit(i)).unwrap_or(self.width)
    }

    /// The number of 0 bits above the highest 1 (the width for 0).
    #[must_use]
    pub fn leading_zeros(&self) -> u32 {
        (0..self.width)
            .rev()
            .position(|i| self.bit(i))
            .map_or(self.width, |p| p as u32)
    }

    /// The exponent of a power of 2.
    #[must_use]
    pub fn log2(&self) -> Option<u32> {
        (self.count_ones() == 1).then(|| self.trailing_zeros())
    }

    fn zip(&self, o: &Self, f: impl Fn(u64, u64) -> u64) -> Self {
        let limbs = self
            .limbs
            .iter()
            .zip(&o.limbs)
            .map(|(&a, &b)| f(a, b))
            .collect();
        Self::from_limbs(self.width, limbs)
    }

    /// Bitwise complement.
    #[must_use]
    pub fn not(&self) -> Self {
        Self::from_limbs(self.width, self.limbs.iter().map(|l| !l).collect())
    }

    /// Bitwise and.
    #[must_use]
    pub fn and(&self, o: &Self) -> Self {
        self.zip(o, |a, b| a & b)
    }

    /// Bitwise or.
    #[must_use]
    pub fn or(&self, o: &Self) -> Self {
        self.zip(o, |a, b| a | b)
    }

    /// Bitwise exclusive or.
    #[must_use]
    pub fn xor(&self, o: &Self) -> Self {
        self.zip(o, |a, b| a ^ b)
    }

    /// The sum modulo `2^width`.
    #[must_use]
    pub fn add(&self, o: &Self) -> Self {
        let mut carry = false;
        let limbs = self
            .limbs
            .iter()
            .zip(&o.limbs)
            .map(|(&a, &b)| {
                let (s, c0) = a.overflowing_add(b);
                let (s, c1) = s.overflowing_add(u64::from(carry));
                carry = c0 | c1;
                s
            })
            .collect();
        Self::from_limbs(self.width, limbs)
    }

    /// The negation modulo `2^width`.
    #[must_use]
    pub fn neg(&self) -> Self {
        self.not().add(&Self::from_u64(self.width, 1))
    }

    /// The difference modulo `2^width`.
    #[must_use]
    pub fn sub(&self, o: &Self) -> Self {
        self.add(&o.neg())
    }

    /// The product modulo `2^width`.
    #[must_use]
    pub fn mul(&self, o: &Self) -> Self {
        let n = self.limbs.len();
        let mut r = vec![0u64; n];
        for (i, &a) in self.limbs.iter().enumerate() {
            let mut carry = 0u128;
            for j in 0..n - i {
                let t = u128::from(a) * u128::from(o.limbs[j]) + u128::from(r[i + j]) + carry;
                r[i + j] = t as u64;
                carry = t >> 64;
            }
        }
        Self::from_limbs(self.width, r)
    }

    /// The unsigned quotient; all ones for a divisor of 0.
    #[must_use]
    pub fn udiv(&self, o: &Self) -> Self {
        if o.is_zero() {
            return Self::ones(self.width);
        }
        if self.limbs.len() == 1 {
            return Self::from_u64(self.width, self.limbs[0] / o.limbs[0]);
        }
        Self::from_big(self.width, &(self.big() / o.big()))
    }

    /// The unsigned remainder; the dividend for a divisor of 0.
    #[must_use]
    pub fn urem(&self, o: &Self) -> Self {
        if o.is_zero() {
            return self.clone();
        }
        if self.limbs.len() == 1 {
            return Self::from_u64(self.width, self.limbs[0] % o.limbs[0]);
        }
        Self::from_big(self.width, &(self.big() % o.big()))
    }

    /// The signed quotient, truncated, as SMT-LIB defines it from `bvudiv`.
    #[must_use]
    pub fn sdiv(&self, o: &Self) -> Self {
        let q = self.abs().udiv(&o.abs());
        if self.msb() == o.msb() { q } else { q.neg() }
    }

    /// The signed remainder with the sign of the dividend.
    #[must_use]
    pub fn srem(&self, o: &Self) -> Self {
        let r = self.abs().urem(&o.abs());
        if self.msb() { r.neg() } else { r }
    }

    /// The signed remainder with the sign of the divisor.
    #[must_use]
    pub fn smod(&self, o: &Self) -> Self {
        let u = self.abs().urem(&o.abs());
        match (self.msb(), o.msb()) {
            _ if u.is_zero() => u,
            (false, false) => u,
            (true, false) => u.neg().add(o),
            (false, true) => u.add(o),
            (true, true) => u.neg(),
        }
    }

    fn abs(&self) -> Self {
        if self.msb() { self.neg() } else { self.clone() }
    }

    /// The shift amount, or `None` when it is the width or more.
    fn amount(&self, by: &Self) -> Option<u32> {
        let high = by.limbs[1..].iter().any(|&l| l != 0);
        (!high && by.limbs[0] < u64::from(self.width)).then(|| by.limbs[0] as u32)
    }

    /// Shift left by a number.
    #[must_use]
    pub fn shl_by(&self, n: u32) -> Self {
        let (k, s) = ((n / 64) as usize, n % 64);
        let at = |i: Option<usize>| i.and_then(|i| self.limbs.get(i)).copied().unwrap_or(0);
        let limbs = (0..self.limbs.len())
            .map(|i| {
                let hi = at(i.checked_sub(k)) << s;
                if s == 0 {
                    hi
                } else {
                    hi | at(i.checked_sub(k + 1)) >> (64 - s)
                }
            })
            .collect();
        Self::from_limbs(self.width, limbs)
    }

    /// Logical shift right by a number.
    #[must_use]
    pub fn lshr_by(&self, n: u32) -> Self {
        let (k, s) = ((n / 64) as usize, n % 64);
        let at = |i: usize| self.limbs.get(i).copied().unwrap_or(0);
        let limbs = (0..self.limbs.len())
            .map(|i| {
                let lo = at(i + k) >> s;
                if s == 0 {
                    lo
                } else {
                    lo | at(i + k + 1) << (64 - s)
                }
            })
            .collect();
        Self::from_limbs(self.width, limbs)
    }

    /// Shift left.
    #[must_use]
    pub fn shl(&self, o: &Self) -> Self {
        self.amount(o)
            .map_or_else(|| Self::zero(self.width), |n| self.shl_by(n))
    }

    /// Logical shift right.
    #[must_use]
    pub fn lshr(&self, o: &Self) -> Self {
        self.amount(o)
            .map_or_else(|| Self::zero(self.width), |n| self.lshr_by(n))
    }

    /// Arithmetic shift right.
    #[must_use]
    pub fn ashr(&self, o: &Self) -> Self {
        if self.msb() {
            self.not().lshr(o).not()
        } else {
            self.lshr(o)
        }
    }

    /// Unsigned less than.
    #[must_use]
    pub fn ult(&self, o: &Self) -> bool {
        self.limbs.iter().rev().lt(o.limbs.iter().rev())
    }

    /// Signed less than.
    #[must_use]
    pub fn slt(&self, o: &Self) -> bool {
        if self.msb() == o.msb() {
            self.ult(o)
        } else {
            self.msb()
        }
    }

    /// `self` above `o`.
    #[must_use]
    pub fn concat(&self, o: &Self) -> Self {
        let w = self.width + o.width;
        self.resize(w).shl_by(o.width).or(&o.resize(w))
    }

    /// The bits `lo + width - 1` down to `lo`.
    #[must_use]
    pub fn extract(&self, lo: u32, width: u32) -> Self {
        self.lshr_by(lo).resize(width)
    }

    /// Zero extension or truncation.
    #[must_use]
    pub fn resize(&self, width: u32) -> Self {
        let mut l = self.limbs.clone();
        l.truncate(limbs_of(width));
        Self::from_limbs(width, l)
    }

    /// Sign extension.
    #[must_use]
    pub fn sext(&self, width: u32) -> Self {
        if self.msb() {
            self.not().resize(width).not()
        } else {
            self.resize(width)
        }
    }
}

impl std::fmt::Display for Bv {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "#b")?;
        (0..self.width)
            .rev()
            .try_for_each(|i| write!(f, "{}", u8::from(self.bit(i))))
    }
}
