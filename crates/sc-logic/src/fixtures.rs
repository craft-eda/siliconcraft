//! The inputs of the recorded reference rows: AIGs made without any hashing builder, so they
//! hold what a hashing pass has to remove. Fixed (seeded); the rows of `tests/data` are made
//! from them by [`crate::parity::regenerate`].

#![allow(
    clippy::expect_used,
    clippy::cast_possible_truncation,
    reason = "a fixed generator of test inputs: the sizes are small and known"
)]

use sc_aiger::{Aig, AigAnd};

struct Raw {
    n: u32,
    ands: Vec<AigAnd>,
}
impl Raw {
    fn new(n: u32) -> Raw {
        Raw { n, ands: vec![] }
    }
    fn input(i: u32) -> u32 {
        2 * (1 + i)
    }
    fn and(&mut self, a: u32, b: u32) -> u32 {
        let lhs = 2 * (1 + self.n + u32::try_from(self.ands.len()).expect("small"));
        self.ands.push(AigAnd {
            lhs,
            rhs0: a.max(b),
            rhs1: a.min(b),
        });
        lhs
    }
    fn or(&mut self, a: u32, b: u32) -> u32 {
        self.and(a ^ 1, b ^ 1) ^ 1
    }
    fn xor(&mut self, a: u32, b: u32) -> u32 {
        let p = self.and(a, b ^ 1);
        let q = self.and(a ^ 1, b);
        self.or(p, q)
    }
    fn finish(self, outputs: Vec<u32>) -> Aig {
        Aig {
            max_var: self.n + u32::try_from(self.ands.len()).expect("small"),
            inputs: (1..=self.n).map(|i| 2 * i).collect(),
            outputs,
            ands: self.ands,
            ..Aig::default()
        }
    }
}

/// The same gates again and again, constants, equal and opposite operands, a dead gate.
fn dup_and() -> (String, Aig) {
    let mut r = Raw::new(4);
    let (a, b, c) = (Raw::input(0), Raw::input(1), Raw::input(2));
    let g1 = r.and(a, b);
    let g2 = r.and(b, a);
    let g3 = r.and(g1, c);
    let g4 = r.and(g2, c);
    let k0 = r.and(a, a ^ 1);
    let k1 = r.and(g3, 1);
    let k2 = r.and(a, a);
    let _dead = r.and(g3, Raw::input(3));
    let o = r.or(k0, k1);
    ("dup_and".to_owned(), r.finish(vec![g3, g4 ^ 1, o, k2, k0]))
}

/// A 4-bit ripple adder with its carries built twice.
fn adder4() -> (String, Aig) {
    let mut r = Raw::new(8);
    let mut sums = Vec::new();
    let mut carry = 0u32;
    for i in 0..4 {
        let (x, y) = (Raw::input(i), Raw::input(4 + i));
        let t = r.xor(x, y);
        sums.push(r.xor(t, carry));
        let g = r.and(x, y);
        let p = r.and(t, carry);
        carry = r.or(g, p);
        // The carry again, with the operands the other way round.
        let g_again = r.and(y, x);
        let p_again = r.and(carry, t);
        let _ = (g_again, p_again);
    }
    sums.push(carry);
    ("adder4".to_owned(), r.finish(sums))
}

/// A 3x3 array multiplier with the partial products made once for each use.
fn mult3() -> (String, Aig) {
    let mut r = Raw::new(6);
    let mut cols: Vec<Vec<u32>> = vec![vec![]; 6];
    for i in 0..3 {
        for j in 0..3 {
            let (x, y) = (Raw::input(i), Raw::input(3 + j));
            let pp = r.and(x, y);
            cols[(i + j) as usize].push(pp);
        }
    }
    let mut outs = Vec::new();
    let mut carry_in: Vec<u32> = Vec::new();
    for col in cols.iter().take(6) {
        let mut bits = col.clone();
        bits.append(&mut carry_in);
        let mut next = Vec::new();
        while bits.len() > 1 {
            let (p, q) = (bits.remove(0), bits.remove(0));
            let s = r.xor(p, q);
            let c = r.and(p, q);
            bits.push(s);
            next.push(c);
        }
        outs.push(bits.first().copied().unwrap_or(0));
        carry_in = next;
    }
    ("mult3".to_owned(), r.finish(outs))
}

/// Parity of eight inputs, built as two trees over the same inputs.
fn parity8() -> (String, Aig) {
    let mut r = Raw::new(8);
    let inputs: Vec<u32> = (0..8).map(Raw::input).collect();
    let mut t1 = inputs[0];
    for &x in &inputs[1..] {
        t1 = r.xor(t1, x);
    }
    let mut level = inputs.clone();
    while level.len() > 1 {
        let mut next = Vec::new();
        for p in level.chunks(2) {
            next.push(r.xor(p[0], p[1]));
        }
        level = next;
    }
    (
        "parity8".to_owned(),
        r.finish(vec![t1, level[0], t1 ^ level[0]]),
    )
}

/// A seeded random AIG with copies of earlier gates.
fn random(name: &str, seed: u64, n: u32, ng: u32) -> (String, Aig) {
    let mut s = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut next = move || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        s
    };
    let mut r = Raw::new(n);
    let mut pool: Vec<u32> = (0..n).map(Raw::input).collect();
    for _ in 0..ng {
        let pick = |next: &mut dyn FnMut() -> u64, pool: &[u32]| {
            let l = pool[(next() % pool.len() as u64) as usize];
            l ^ u32::from(next().is_multiple_of(2))
        };
        let g = if next() % 5 == 0 && r.ands.len() > 1 {
            // A copy of an earlier gate with its operands the other way round.
            let k = (next() % r.ands.len() as u64) as usize;
            let (x, y) = (r.ands[k].rhs0, r.ands[k].rhs1);
            r.and(y, x)
        } else {
            let (x, y) = (pick(&mut next, &pool), pick(&mut next, &pool));
            r.and(x, y)
        };
        pool.push(g);
    }
    let outs: Vec<u32> = (0..8)
        .map(|_| {
            let l = pool[pool.len() - 1 - (next() % 40) as usize % pool.len()];
            l ^ u32::from(next().is_multiple_of(2))
        })
        .collect();
    (name.to_owned(), r.finish(outs))
}

/// The inputs of the recorded rows of the structural hashing.
#[must_use]
pub fn raw_inputs() -> Vec<(String, Aig)> {
    vec![
        dup_and(),
        adder4(),
        mult3(),
        parity8(),
        random("rand_a", 1, 10, 150),
        random("rand_b", 2, 14, 300),
    ]
}
