//! Bit vectors of any width as little-endian 64-bit limbs, for the masks of the analysis.
//!
//! A mask of width `w` has [`count`]`(w)` limbs and no bit set at or above `w`: every function
//! that makes a mask keeps that, so equal masks are equal limbs.

#![allow(
    clippy::cast_possible_truncation,
    reason = "a limb index times 64 is a bit index, which a width bounds"
)]

/// The number of limbs of a `w`-bit mask.
#[must_use]
pub fn count(w: u32) -> usize {
    (w as usize).div_ceil(64)
}

/// The mask of the bits of the last limb that a `w`-bit mask uses.
fn top(w: u32) -> u64 {
    if w.is_multiple_of(64) {
        u64::MAX
    } else {
        (1u64 << (w % 64)) - 1
    }
}

/// The mask with no bit set.
#[must_use]
pub fn zeros(w: u32) -> Vec<u64> {
    vec![0; count(w)]
}

/// The mask with the low `n` bits set (`n <= w`).
#[must_use]
pub fn low(w: u32, n: u32) -> Vec<u64> {
    let mut m = zeros(w);
    set_range(&mut m, 0, n.min(w));
    m
}

/// The mask with every bit of `w` set.
#[must_use]
pub fn ones(w: u32) -> Vec<u64> {
    low(w, w)
}

/// Clears the bits at or above `w`.
pub fn trim(m: &mut [u64], w: u32) {
    if let Some(l) = m.last_mut() {
        *l &= top(w);
    }
}

/// Bit `i`.
#[must_use]
pub fn bit(m: &[u64], i: u32) -> bool {
    m.get((i / 64) as usize)
        .is_some_and(|l| l >> (i % 64) & 1 == 1)
}

/// Sets bit `i` to `v`.
pub fn put(m: &mut [u64], i: u32, v: bool) {
    if let Some(l) = m.get_mut((i / 64) as usize) {
        if v {
            *l |= 1 << (i % 64);
        } else {
            *l &= !(1 << (i % 64));
        }
    }
}

/// Sets the bits `lo..lo + n`.
pub fn set_range(m: &mut [u64], lo: u32, n: u32) {
    for i in lo..lo + n {
        put(m, i, true);
    }
}

/// The `n` bits of `src` from `lo` as a mask of width `n` (bits past the end read 0).
#[must_use]
pub fn extract(src: &[u64], lo: u32, n: u32) -> Vec<u64> {
    let mut out = zeros(n);
    let (sh, base) = (lo % 64, (lo / 64) as usize);
    for (k, o) in out.iter_mut().enumerate() {
        let a = src.get(base + k).copied().unwrap_or(0);
        let b = src.get(base + k + 1).copied().unwrap_or(0);
        *o = if sh == 0 { a } else { a >> sh | b << (64 - sh) };
    }
    trim(&mut out, n);
    out
}

/// Writes the `n` low bits of `src` at bit `at` of `dst`.
pub fn insert(dst: &mut [u64], at: u32, src: &[u64], n: u32) {
    for i in 0..n {
        put(dst, at + i, bit(src, i));
    }
}

/// `a & b`.
#[must_use]
pub fn and(a: &[u64], b: &[u64]) -> Vec<u64> {
    a.iter().zip(b).map(|(x, y)| x & y).collect()
}

/// `a | b`.
#[must_use]
pub fn or(a: &[u64], b: &[u64]) -> Vec<u64> {
    a.iter().zip(b).map(|(x, y)| x | y).collect()
}

/// `a ^ b`.
#[must_use]
pub fn xor(a: &[u64], b: &[u64]) -> Vec<u64> {
    a.iter().zip(b).map(|(x, y)| x ^ y).collect()
}

/// `!a` in `w` bits.
#[must_use]
pub fn not(a: &[u64], w: u32) -> Vec<u64> {
    let mut v: Vec<u64> = a.iter().map(|x| !x).collect();
    trim(&mut v, w);
    v
}

/// `a & !b`.
#[must_use]
pub fn and_not(a: &[u64], b: &[u64]) -> Vec<u64> {
    a.iter().zip(b).map(|(x, y)| x & !y).collect()
}

/// Whether no bit is set.
#[must_use]
pub fn is_zero(a: &[u64]) -> bool {
    a.iter().all(|x| *x == 0)
}

/// Whether every bit of `w` is set.
#[must_use]
pub fn is_ones(a: &[u64], w: u32) -> bool {
    a == ones(w).as_slice()
}

/// The index of the highest set bit.
#[must_use]
pub fn highest(a: &[u64]) -> Option<u32> {
    a.iter()
        .enumerate()
        .rev()
        .find(|(_, l)| **l != 0)
        .map(|(i, l)| i as u32 * 64 + 63 - l.leading_zeros())
}

/// The index of the lowest set bit.
#[must_use]
pub fn lowest(a: &[u64]) -> Option<u32> {
    a.iter()
        .enumerate()
        .find(|(_, l)| **l != 0)
        .map(|(i, l)| i as u32 * 64 + l.trailing_zeros())
}

/// The number of bits set.
#[must_use]
pub fn popcount(a: &[u64]) -> u32 {
    a.iter().map(|l| l.count_ones()).sum()
}

/// `a << c` in `w` bits.
#[must_use]
pub fn shl(a: &[u64], w: u32, c: u32) -> Vec<u64> {
    let mut out = zeros(w);
    if c < w {
        let part = extract(a, 0, w - c);
        insert(&mut out, c, &part, w - c);
    }
    out
}

/// `a >> c` in `w` bits (logical).
#[must_use]
pub fn shr(a: &[u64], w: u32, c: u32) -> Vec<u64> {
    if c >= w {
        return zeros(w);
    }
    extract(a, c, w - c)
        .into_iter()
        .chain(std::iter::repeat(0))
        .take(count(w))
        .collect()
}

/// `a + b + carry` in `w` bits.
#[must_use]
pub fn add(a: &[u64], b: &[u64], w: u32, carry: bool) -> Vec<u64> {
    let mut out = Vec::with_capacity(a.len());
    let mut c = u64::from(carry);
    for (x, y) in a.iter().zip(b) {
        let (s1, o1) = x.overflowing_add(*y);
        let (s2, o2) = s1.overflowing_add(c);
        out.push(s2);
        c = u64::from(o1) + u64::from(o2);
    }
    trim(&mut out, w);
    out
}

/// The low limb of a mask of at most 64 bits.
#[must_use]
pub fn word(a: &[u64]) -> u64 {
    a.first().copied().unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_and_insert_cross_limbs() {
        let mut m = zeros(130);
        set_range(&mut m, 60, 10);
        assert_eq!(highest(&m), Some(69));
        assert_eq!(lowest(&m), Some(60));
        let e = extract(&m, 62, 8);
        assert_eq!(e, vec![0xff]);
        let mut d = zeros(130);
        insert(&mut d, 120, &e, 8);
        assert_eq!(lowest(&d), Some(120));
        assert_eq!(popcount(&d), 8);
    }

    #[test]
    fn shifts_and_add_carry_across_limbs() {
        let a = low(100, 70);
        assert_eq!(popcount(&shl(&a, 100, 10)), 70);
        assert_eq!(popcount(&shl(&a, 100, 40)), 60);
        assert_eq!(popcount(&shr(&a, 100, 10)), 60);
        assert!(is_zero(&shr(&a, 100, 100)));
        let s = add(&low(100, 64), &low(100, 1), 100, false);
        assert_eq!(s, vec![0, 1]);
        let t = add(&ones(100), &zeros(100), 100, true);
        assert!(is_zero(&t));
    }
}
