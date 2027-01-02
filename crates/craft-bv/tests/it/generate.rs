//! The random formulas are the same for the same seed.

use craft_bv::TermId;
use craft_bv::generate::random;

/// FNV-1a over 64-bit words.
struct Fnv(u64);

impl Fnv {
    fn put(&mut self, x: u64) {
        for b in x.to_le_bytes() {
            self.0 = (self.0 ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
        }
    }
}

/// The hash of the rows, the constants, the variables and the assertions of the formulas of
/// many seeds, widths and sizes. It pins the formula of each seed, so a change of the order in
/// which the generator draws its numbers shows.
fn digest() -> u64 {
    let mut h = Fnv(0xcbf2_9ce4_8422_2325);
    for &(width, vars, terms) in &[
        (1, 2, 12),
        (2, 2, 20),
        (3, 3, 30),
        (5, 2, 40),
        (8, 3, 60),
        (64, 3, 40),
        (65, 2, 30),
        (130, 3, 50),
    ] {
        for seed in 0..400 {
            let f = random(seed, width, vars, terms);
            h.put(f.arena.len() as u64);
            for i in 0..f.arena.len() {
                let t = TermId(i as u32);
                let n = f.arena.node(t);
                h.put(n.op as u64);
                h.put(u64::from(n.width));
                if let Some(v) = f.arena.value(t) {
                    v.limbs().iter().for_each(|&l| h.put(l));
                } else {
                    n.args.iter().for_each(|&a| h.put(u64::from(a)));
                }
            }
            h.put(f.assertions.len() as u64);
            f.assertions.iter().for_each(|t| h.put(u64::from(t.0)));
        }
    }
    h.0
}

#[test]
fn the_formulas_of_the_seeds_do_not_change() {
    assert_eq!(digest(), 15_551_315_776_891_447_640);
}
