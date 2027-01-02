//! The inputs of the recorded reference rows: AIGs made without any hashing builder, so they
//! hold what a hashing pass has to remove. Fixed (seeded); the rows of `tests/data` are made
//! from them by [`crate::parity::regenerate`].

#![allow(
    clippy::expect_used,
    clippy::cast_possible_truncation,
    reason = "a fixed generator of test inputs: the sizes are small and known"
)]

use craft_aiger::{Aig, AigAnd};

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
    adder("adder4", 4)
}

/// An `n`-bit ripple adder with its carries built twice.
fn adder(name: &str, n: u32) -> (String, Aig) {
    let mut r = Raw::new(2 * n);
    let mut sums = Vec::new();
    let mut carry = 0u32;
    for i in 0..n {
        let (x, y) = (Raw::input(i), Raw::input(n + i));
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
    (name.to_owned(), r.finish(sums))
}

/// A 3x3 array multiplier with the partial products made once for each use.
fn mult3() -> (String, Aig) {
    mult("mult3", 3)
}

/// An `n` by `n` array multiplier with the partial products made once for each use.
fn mult(name: &str, n: u32) -> (String, Aig) {
    let mut r = Raw::new(2 * n);
    let mut cols: Vec<Vec<u32>> = vec![vec![]; (2 * n) as usize];
    for i in 0..n {
        for j in 0..n {
            let (x, y) = (Raw::input(i), Raw::input(n + j));
            let pp = r.and(x, y);
            cols[(i + j) as usize].push(pp);
        }
    }
    let mut outs = Vec::new();
    let mut carry_in: Vec<u32> = Vec::new();
    for col in &cols {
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
    (name.to_owned(), r.finish(outs))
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

/// A chain of 16 ANDs over 16 inputs.
fn and_chain() -> (String, Aig) {
    let mut r = Raw::new(16);
    let mut acc = Raw::input(0);
    for i in 1..16 {
        acc = r.and(acc, Raw::input(i));
    }
    ("and_chain".to_owned(), r.finish(vec![acc]))
}

/// A chain that holds a leaf in both polarities, one in one polarity twice, and a chain whose
/// inner gate has a second reader.
fn and_special() -> (String, Aig) {
    let mut r = Raw::new(8);
    let x = Raw::input;
    let c0 = r.and(x(0), x(1));
    let c1 = r.and(c0, x(2));
    let conflict = r.and(c1, x(0) ^ 1);
    let dup = r.and(c1, x(1));
    let mut shared = x(3);
    let mut inner = 0;
    for i in 4..8 {
        shared = r.and(shared, x(i));
        if i == 5 {
            inner = shared;
        }
    }
    let other = r.and(inner, x(0));
    let or_chain = {
        let a = r.or(x(0), x(1));
        let b = r.or(a, x(2));
        r.or(b, x(3))
    };
    (
        "and_special".to_owned(),
        r.finish(vec![conflict, dup, shared, other, or_chain]),
    )
}

/// A seeded random AIG that mostly joins plain literals, so AND supergates and shared gates
/// are common.
fn and_heavy(name: &str, seed: u64, n: u32, ng: u32) -> (String, Aig) {
    let mut s = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut next = move || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        s
    };
    let mut r = Raw::new(n);
    let mut pool: Vec<u32> = (0..n).map(Raw::input).collect();
    // Gates nobody reads yet: taken first, so most gates have one reader.
    let mut open: Vec<u32> = Vec::new();
    for _ in 0..ng {
        let mut pick = || {
            let c = u32::from(next() % 8 == 0);
            if !open.is_empty() && next() % 4 != 0 {
                let k = (next() % open.len().min(4) as u64) as usize;
                open.remove(open.len() - 1 - k) ^ c
            } else {
                pool[(next() % pool.len() as u64) as usize] ^ c
            }
        };
        let (a, b) = (pick(), pick());
        let g = r.and(a, b);
        pool.push(g);
        open.push(g);
    }
    let outs: Vec<u32> = (0..6usize).map(|k| pool[pool.len() - 1 - 3 * k]).collect();
    (name.to_owned(), r.finish(outs))
}

/// A seeded sum of products over `n` inputs: `cubes` cubes of `lits` literals, each built from
/// its own gates in a chain, joined by a chain of ORs, the cubes of two outputs sharing nothing.
fn two_level(name: &str, seed: u64, n: u32, cubes: u32, lits: u32) -> (String, Aig) {
    let mut s = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut next = move || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        s
    };
    let mut r = Raw::new(n);
    let mut outs = Vec::new();
    for _ in 0..2 {
        let mut sum = 1u32;
        for _ in 0..cubes {
            let mut acc = 0u32;
            for k in 0..lits {
                let l = Raw::input((next() % u64::from(n)) as u32) ^ u32::from(next() % 2 == 0);
                acc = if k == 0 { l } else { r.and(acc, l) };
            }
            sum = if sum == 1 { acc } else { r.or(sum, acc) };
        }
        outs.push(sum);
    }
    (name.to_owned(), r.finish(outs))
}

/// The inputs of the recorded rows of refactoring: those of the rewriting, sums of products
/// and wider random networks.
#[must_use]
pub fn refactor_inputs() -> Vec<(String, Aig)> {
    let mut v = rewrite_inputs();
    v.push(two_level("sop_a", 11, 6, 8, 3));
    v.push(two_level("sop_b", 12, 8, 14, 4));
    v.push(two_level("sop_c", 13, 10, 24, 5));
    v.push(two_level("sop_d", 14, 12, 40, 4));
    v.push(random("rand_f", 6, 40, 3000));
    v.push(random("rand_g", 7, 24, 1500));
    v
}

/// The inputs of the recorded rows of `&dc2`: those of the refactoring and larger random networks
/// with many inputs, where the pass replaces nodes under the level rule and balances supergates.
#[must_use]
pub fn dc2_inputs() -> Vec<(String, Aig)> {
    let mut v = refactor_inputs();
    v.push(random("rand_h", 103, 21, 2300));
    v.push(random("rand_i", 125, 12, 2700));
    v.push(random("rand_j", 174, 24, 2700));
    v.push(random("rand_k", 206, 15, 1500));
    v.push(random("rand_l", 251, 15, 2700));
    v.push(random("rand_m", 1965, 6, 160));
    v.push(random("rand_n", 131, 15, 2300));
    v.push(random("rand_o", 152, 18, 2300));
    v.push(random("rand_p", 172, 18, 1900));
    v.push(random("rand_q", 223, 21, 2700));
    v.push(random("rand_r", 229, 24, 2300));
    v.push(random("rand_s", 237, 18, 2700));
    v
}

/// The inputs of the recorded rows of balancing: those of the structural hashing and the
/// chains and AND-heavy networks that balancing changes.
#[must_use]
pub fn balance_inputs() -> Vec<(String, Aig)> {
    let mut v = raw_inputs();
    v.push(and_chain());
    v.push(and_special());
    v.push(and_heavy("and_heavy_a", 3, 12, 160));
    v.push(and_heavy("and_heavy_b", 4, 20, 400));
    v.push(and_heavy("and_heavy_c", 5, 9, 120));
    v
}

/// The inputs of the recorded rows of the rewriting: those of the hashing, larger arithmetic
/// and larger random networks.
#[must_use]
pub fn rewrite_inputs() -> Vec<(String, Aig)> {
    let mut v = raw_inputs();
    v.push(adder("adder8", 8));
    v.push(mult("mult4", 4));
    v.push(mult("mult6", 6));
    v.push(random("rand_c", 3, 16, 800));
    v.push(random("rand_d", 4, 12, 500));
    v.push(random("rand_e", 5, 24, 2000));
    v
}

/// A 6-bit adder twice in one network, once as a ripple chain and once with every carry as a
/// flat sum of products of generates and propagates: equal functions, different structure.
fn adder_pair() -> (String, Aig) {
    const BITS: usize = 6;
    let mut r = Raw::new(2 * BITS as u32);
    let x: Vec<u32> = (0..BITS as u32).map(Raw::input).collect();
    let y: Vec<u32> = (0..BITS as u32)
        .map(|i| Raw::input(BITS as u32 + i))
        .collect();
    let mut outs = Vec::new();
    let mut carry = 0u32;
    let mut g = Vec::new();
    let mut p = Vec::new();
    for i in 0..BITS {
        let t = r.xor(x[i], y[i]);
        p.push(t);
        g.push(r.and(x[i], y[i]));
        outs.push(r.xor(t, carry));
        let pc = r.and(t, carry);
        carry = r.or(g[i], pc);
    }
    outs.push(carry);
    // Flat carries: c(i+1) = OR over j <= i of g[j] & p[j+1] & ... & p[i].
    let mut flat: Vec<u32> = vec![0];
    for i in 0..BITS {
        let mut terms = Vec::new();
        for j in 0..=i {
            let mut t = g[j];
            for &pk in &p[j + 1..=i] {
                t = r.and(t, pk);
            }
            terms.push(t);
        }
        let mut c = terms[0];
        for &t in &terms[1..] {
            c = r.or(c, t);
        }
        flat.push(c);
    }
    for i in 0..BITS {
        outs.push(r.xor(p[i], flat[i]));
    }
    outs.push(flat[BITS]);
    ("adder_pair".to_owned(), r.finish(outs))
}

/// A 3x3 multiplier twice: the bits of a column are added first to last, and last to first.
fn mult_pair() -> (String, Aig) {
    let mut r = Raw::new(6);
    let mut outs = Vec::new();
    for reverse in [false, true] {
        let mut cols: Vec<Vec<u32>> = vec![vec![]; 6];
        for i in 0..3 {
            for j in 0..3 {
                let pp = r.and(Raw::input(i), Raw::input(3 + j));
                cols[(i + j) as usize].push(pp);
            }
        }
        let mut carry_in: Vec<u32> = Vec::new();
        for col in &cols {
            let mut bits = col.clone();
            bits.append(&mut carry_in);
            let mut next = Vec::new();
            while bits.len() > 1 {
                let (p, q) = if reverse {
                    (bits.pop().unwrap_or(0), bits.pop().unwrap_or(0))
                } else {
                    (bits.remove(0), bits.remove(0))
                };
                let s = r.xor(p, q);
                let c = r.and(p, q);
                if reverse {
                    bits.insert(0, s);
                } else {
                    bits.push(s);
                }
                next.push(c);
            }
            outs.push(bits.first().copied().unwrap_or(0));
            carry_in = next;
        }
    }
    ("mult_pair".to_owned(), r.finish(outs))
}

/// An AND of eight inputs written in two association orders, and a constant 0 hidden in the
/// product of two cones.
fn assoc_pair() -> (String, Aig) {
    let mut r = Raw::new(8);
    let v: Vec<u32> = (0..8).map(Raw::input).collect();
    let mut left = v[0];
    for &x in &v[1..] {
        left = r.and(left, x);
    }
    let mut right = v[7];
    for &x in v[..7].iter().rev() {
        right = r.and(x, right);
    }
    let a = r.and(v[0], v[1]);
    let b = r.and(v[0], v[1] ^ 1);
    let zero = r.and(a, b);
    let xo = r.or(left, zero);
    (
        "assoc_pair".to_owned(),
        r.finish(vec![left, right, xo, zero]),
    )
}

/// The inputs of the recorded rows of the SAT sweeping: the rows of the hashing and networks
/// that hold equal functions in different structures.
#[must_use]
pub fn sweep_inputs() -> Vec<(String, Aig)> {
    let mut v = raw_inputs();
    v.push(adder_pair());
    v.push(mult_pair());
    v.push(assoc_pair());
    v
}
