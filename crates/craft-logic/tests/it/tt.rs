//! Multi-word truth tables against the definition by rows.

use craft_logic::Tt;
use craft_logic::npn::{apply, canonical, mask};

fn xorshift(s: &mut u64) -> u64 {
    *s ^= *s << 13;
    *s ^= *s >> 7;
    *s ^= *s << 17;
    *s
}

fn random(n: u8, s: &mut u64) -> Tt {
    let mut t = Tt::zero(n);
    for r in 0..(1usize << n) {
        t.set(r, xorshift(s) & 1 == 1);
    }
    t
}

#[test]
fn variables_have_the_rows_of_their_bit() {
    for n in 1..=9u8 {
        for i in 0..n {
            let t = Tt::var(n, i);
            for r in 0..(1usize << n) {
                assert_eq!(t.get(r), (r >> i) & 1 == 1, "n {n} var {i} row {r}");
            }
            assert_eq!(t.count_ones(), 1 << (n - 1));
        }
    }
}

#[test]
fn flip_and_cofactor_equal_the_definition() {
    let mut s = 0xDEAD_BEEF_1234_5678u64;
    for n in 1..=9u8 {
        let t = random(n, &mut s);
        for i in 0..n {
            let f = t.flip(i);
            let c0 = t.cofactor(i, false);
            let c1 = t.cofactor(i, true);
            for r in 0..(1usize << n) {
                assert_eq!(f.get(r), t.get(r ^ (1 << i)), "flip n {n} var {i} row {r}");
                assert_eq!(c0.get(r), t.get(r & !(1 << i)), "cofactor 0");
                assert_eq!(c1.get(r), t.get(r | (1 << i)), "cofactor 1");
            }
            let dep = (0..(1usize << n)).any(|r| t.get(r) != t.get(r ^ (1 << i)));
            assert_eq!(t.depends_on(i), dep);
        }
    }
}

#[test]
fn operators_are_rowwise_and_the_complement_stays_in_range() {
    let mut s = 7u64;
    for n in [2u8, 5, 6, 7, 8] {
        let (a, b) = (random(n, &mut s), random(n, &mut s));
        let (and, or, xor, not) = (&a & &b, &a | &b, &a ^ &b, !a.clone());
        for r in 0..(1usize << n) {
            assert_eq!(and.get(r), a.get(r) & b.get(r));
            assert_eq!(or.get(r), a.get(r) | b.get(r));
            assert_eq!(xor.get(r), a.get(r) ^ b.get(r));
            assert_eq!(not.get(r), !a.get(r));
        }
        assert_eq!(not.count_ones() + a.count_ones(), 1 << n);
    }
}

#[test]
fn the_word_form_is_the_npn_form() {
    let mut s = 99u64;
    for n in 1..=6u8 {
        let f = xorshift(&mut s) & mask(n);
        let t = Tt::from_u64(n, f);
        assert_eq!(t.to_u64(), Some(f));
        let (c, tr) = canonical(f, n);
        assert_eq!(apply(f, n, &tr), c);
        assert_eq!(Tt::from_u64(n, c).to_u64(), Some(c));
    }
    assert_eq!(Tt::zero(7).to_u64(), None);
}

#[test]
fn npn_classes_of_three_variables_number_fourteen() {
    // The 256 functions of 3 variables fall in 14 classes (Burch and Long).
    let mut classes = std::collections::BTreeSet::new();
    for f in 0..256u64 {
        classes.insert(canonical(f, 3).0);
    }
    assert_eq!(classes.len(), 14);
    // And 4 variables in 222: sample all 65536.
    let mut c4 = std::collections::BTreeSet::new();
    for f in 0..65536u64 {
        c4.insert(canonical(f, 4).0);
    }
    assert_eq!(c4.len(), 222);
}
