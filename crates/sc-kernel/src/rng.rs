//! Counter-based random numbers.
//!
//! A stream is a pure function of the seed, the step name and the task key, so it does
//! not depend on thread count or on the order tasks run in.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "words are split on purpose, and the 53 bit value converts exactly"
)]

use crate::TaskKey;

const M0: u32 = 0xD251_1F53;
const M1: u32 = 0xCD9E_8D57;
const W0: u32 = 0x9E37_79B9;
const W1: u32 = 0xBB67_AE85;

/// Philox4x32-10: ten rounds of the counter-based generator of Salmon et al.,
/// "Parallel random numbers: as easy as 1, 2, 3", SC 2011. The tests check the known
/// answers from `tests/kat_vectors` of Random123 release v1.14.0
/// (<https://github.com/DEShawResearch/random123>).
#[must_use]
pub fn philox4x32_10(ctr: [u32; 4], key: [u32; 2]) -> [u32; 4] {
    let mut c = ctr;
    let mut k = key;
    for round in 0..10 {
        if round > 0 {
            k[0] = k[0].wrapping_add(W0);
            k[1] = k[1].wrapping_add(W1);
        }
        let p0 = u64::from(M0) * u64::from(c[0]);
        let p1 = u64::from(M1) * u64::from(c[2]);
        c = [
            (p1 >> 32) as u32 ^ c[1] ^ k[0],
            p1 as u32,
            (p0 >> 32) as u32 ^ c[3] ^ k[1],
            p0 as u32,
        ];
    }
    c
}

/// The splitmix64 step and finaliser (Steele et al., OOPSLA 2014).
fn splitmix64(x: u64) -> u64 {
    let mut z = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// FNV-1a, 64 bit.
fn fnv1a64(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    h
}

/// A random stream for one task of one step.
///
/// The key is the seed. The counter holds a block number and a stream ID that is a hash
/// of the step name and the task key. Each block gives four `u32` values.
#[derive(Debug, Clone)]
pub struct Rng {
    key: [u32; 2],
    stream: u64,
    block: u64,
    buf: [u32; 4],
    used: usize,
}

impl Rng {
    /// Starts the stream of `task` in `step` for `seed`.
    #[must_use]
    pub fn new(seed: u64, step: &str, task: TaskKey) -> Rng {
        Rng {
            key: [seed as u32, (seed >> 32) as u32],
            stream: splitmix64(fnv1a64(step) ^ splitmix64(task.0)),
            block: 0,
            buf: [0; 4],
            used: 4,
        }
    }

    /// The next 32 random bits.
    pub fn next_u32(&mut self) -> u32 {
        if self.used == 4 {
            let ctr = [
                self.block as u32,
                (self.block >> 32) as u32,
                self.stream as u32,
                (self.stream >> 32) as u32,
            ];
            self.buf = philox4x32_10(ctr, self.key);
            self.block = self.block.wrapping_add(1);
            self.used = 0;
        }
        let v = self.buf[self.used];
        self.used += 1;
        v
    }

    /// The next 64 random bits: the first value is the low word.
    pub fn next_u64(&mut self) -> u64 {
        let lo = u64::from(self.next_u32());
        let hi = u64::from(self.next_u32());
        lo | (hi << 32)
    }

    /// A uniform value in `[0, 1)` with 53 bits of resolution.
    pub fn next_f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 * (1.0 / 9_007_199_254_740_992.0)
    }

    /// A uniform value in `[0, n)` without modulo bias, by the method of Lemire, "Fast
    /// random integer generation in an interval", ACM TOMACS 2019. Returns 0 when `n` is 0.
    pub fn below(&mut self, n: u64) -> u64 {
        if n == 0 {
            return 0;
        }
        let mut m = u128::from(self.next_u64()) * u128::from(n);
        if (m as u64) < n {
            let threshold = n.wrapping_neg() % n;
            while (m as u64) < threshold {
                m = u128::from(self.next_u64()) * u128::from(n);
            }
        }
        (m >> 64) as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn philox_known_answers() {
        // Random123 v1.14.0, `tests/kat_vectors`, lines `philox4x32 10`.
        assert_eq!(
            philox4x32_10([0; 4], [0; 2]),
            [0x6627_e8d5, 0xe169_c58d, 0xbc57_ac4c, 0x9b00_dbd8]
        );
        assert_eq!(
            philox4x32_10([u32::MAX; 4], [u32::MAX; 2]),
            [0x408f_276d, 0x41c8_3b0e, 0xa20b_c7c6, 0x6d54_51fd]
        );
        assert_eq!(
            philox4x32_10(
                [0x243f_6a88, 0x85a3_08d3, 0x1319_8a2e, 0x0370_7344],
                [0xa409_3822, 0x299f_31d0]
            ),
            [0xd16c_fe09, 0x94fd_cceb, 0x5001_e420, 0x2412_6ea1]
        );
    }

    fn first(seed: u64, step: &str, task: u64) -> Vec<u64> {
        let mut r = Rng::new(seed, step, TaskKey(task));
        (0..8).map(|_| r.next_u64()).collect()
    }

    #[test]
    fn streams_differ() {
        assert_ne!(first(1, "a", 1)[0], first(1, "a", 2)[0]);
        assert_ne!(first(1, "a", 1)[0], first(1, "b", 1)[0]);
        assert_ne!(first(1, "a", 1)[0], first(2, "a", 1)[0]);
        assert_eq!(first(1, "a", 1), first(1, "a", 1));
    }

    #[test]
    fn below_in_range() {
        let mut r = Rng::new(5, "below", TaskKey(0));
        let mut seen = [false; 7];
        for _ in 0..10_000 {
            let v = r.below(7);
            assert!(v < 7);
            seen[usize::try_from(v).unwrap()] = true;
        }
        assert!(seen.iter().all(|&s| s));
        assert_eq!(r.below(0), 0);
        assert_eq!(r.below(1), 0);
    }

    #[test]
    fn next_f64_range() {
        let mut r = Rng::new(5, "f64", TaskKey(0));
        let mut sum = 0.0;
        for _ in 0..10_000 {
            let v = r.next_f64();
            assert!((0.0..1.0).contains(&v));
            sum += v;
        }
        assert!((sum / 10_000.0 - 0.5).abs() < 0.02);
    }
}
