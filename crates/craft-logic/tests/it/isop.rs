//! ISOP: prime and irredundant against a brute-force enumeration, and the values of ABC.

use craft_logic::Tt;
use craft_logic::isop::{Cube, cover_function, isop, isop_between, neg_bit, pos_bit};

fn xorshift(s: &mut u64) -> u64 {
    *s ^= *s << 13;
    *s ^= *s >> 7;
    *s ^= *s << 17;
    *s
}

/// All cubes over `n` variables (3^n).
fn all_cubes(n: u8) -> Vec<Cube> {
    let mut v = vec![0u32];
    for var in 0..n {
        let mut next = Vec::new();
        for c in &v {
            next.push(*c);
            next.push(c | neg_bit(var));
            next.push(c | pos_bit(var));
        }
        v = next;
    }
    v
}

fn implicant(c: Cube, f: &Tt) -> bool {
    (&cover_function(&[c], f.num_vars()) & &!f.clone()).is_zero()
}

/// Whether `c` is a prime implicant of `f`: no literal can be dropped.
fn prime(c: Cube, f: &Tt) -> bool {
    implicant(c, f)
        && (0..f.num_vars()).all(|v| {
            [neg_bit(v), pos_bit(v)]
                .iter()
                .all(|&b| c & b == 0 || !implicant(c & !b, f))
        })
}

/// The cover is the function, every cube is prime, no cube is redundant.
fn check_prime_irredundant(f: &Tt, cubes: &[Cube]) {
    let n = f.num_vars();
    assert_eq!(&cover_function(cubes, n), f, "the cover is the function");
    for &c in cubes {
        assert!(prime(c, f), "cube {c:#x} is not prime");
    }
    for i in 0..cubes.len() {
        let rest: Vec<Cube> = cubes
            .iter()
            .enumerate()
            .filter(|(k, _)| *k != i)
            .map(|(_, c)| *c)
            .collect();
        assert_ne!(&cover_function(&rest, n), f, "cube {i} is redundant");
    }
}

#[test]
fn every_function_of_up_to_four_variables_gets_a_prime_irredundant_cover() {
    for n in 1..=4u8 {
        for bits in 0..(1u64 << (1u32 << n)) {
            let f = Tt::from_u64(n, bits);
            let r = isop(&f, false).unwrap();
            assert!(!r.complemented);
            check_prime_irredundant(&f, &r.cubes);
        }
    }
}

#[test]
fn random_functions_of_five_to_eight_variables_get_a_prime_irredundant_cover() {
    let mut s = 0x1234_5678_9ABC_DEF1u64;
    for n in 5..=8u8 {
        for _ in 0..40 {
            let mut f = Tt::zero(n);
            for r in 0..(1usize << n) {
                f.set(r, xorshift(&mut s).is_multiple_of(3));
            }
            let r = isop(&f, false).unwrap();
            check_prime_irredundant(&f, &r.cubes);
        }
    }
}

#[test]
fn the_cubes_are_among_the_brute_force_prime_implicants() {
    let f = Tt::from_u64(4, 0b0110_1001_1111_0000);
    let primes: Vec<Cube> = all_cubes(4).into_iter().filter(|&c| prime(c, &f)).collect();
    assert_ne!(primes.len(), 0);
    for c in isop(&f, false).unwrap().cubes {
        assert!(primes.contains(&c));
    }
}

#[test]
fn constants_and_literals_have_the_covers_of_abc() {
    assert_eq!(isop(&Tt::zero(3), true).unwrap().cubes, Vec::<Cube>::new());
    let one = isop(&Tt::one(3), true).unwrap();
    assert_eq!(one.cubes, vec![0]);
    assert!(!one.complemented);
    assert_eq!(isop(&Tt::var(3, 1), false).unwrap().cubes, vec![pos_bit(1)]);
    assert_eq!(
        isop(&!Tt::var(3, 1), false).unwrap().cubes,
        vec![neg_bit(1)]
    );
}

#[test]
fn cube_order_follows_the_recursion() {
    // f = x0 x1 + !x0 x2, split on x2 first: the cofactor 0 cubes (with x2 negative), the
    // cofactor 1 cubes (x2 positive), then the cubes that do not read x2
    let (a, b, c) = (Tt::var(3, 0), Tt::var(3, 1), Tt::var(3, 2));
    let f = &(&a & &b) | &(&!a.clone() & &c);
    let r = isop(&f, false).unwrap();
    assert_eq!(cover_function(&r.cubes, 3), f);
    assert_eq!(
        r.cubes,
        vec![neg_bit(0) | pos_bit(2), pos_bit(0) | pos_bit(1),]
    );
}

#[test]
fn the_complement_is_taken_only_when_strictly_smaller() {
    let mut f = Tt::one(8);
    for v in 0..8 {
        f = &f & &Tt::var(8, v);
    }
    let r = isop(&f, true).unwrap();
    assert!(!r.complemented);
    assert_eq!(r.cubes.len(), 1);
    let r = isop(&!f.clone(), true).unwrap();
    assert!(r.complemented);
    assert_eq!(r.cubes, vec![(0..8).fold(0, |c, v| c | pos_bit(v))]);
    let r = isop(&!f, false).unwrap();
    assert!(!r.complemented);
    assert_eq!(r.cubes.len(), 8);
}

#[test]
fn a_ten_input_parity_has_512_cubes() {
    let mut f = Tt::zero(10);
    for v in 0..10 {
        f = &f ^ &Tt::var(10, v);
    }
    let r = isop(&f, true).unwrap();
    assert_eq!(r.cubes.len(), 512);
    let g = if r.complemented { !f } else { f };
    assert_eq!(cover_function(&r.cubes, 10), g);
}

#[test]
fn dont_cares_widen_the_cover() {
    let (a, b) = (Tt::var(2, 0), Tt::var(2, 1));
    let r = isop_between(&(&a & &b), &a).unwrap();
    assert_eq!(r.cubes, vec![pos_bit(0)]);
    assert_eq!(r.func, a);
}

#[test]
#[should_panic(expected = "on-set outside")]
fn an_on_set_outside_the_care_set_is_refused() {
    let (a, b) = (Tt::var(2, 0), Tt::var(2, 1));
    let _ = isop_between(&a, &b);
}

#[test]
fn functions_of_ten_variables_that_read_a_few_of_them_get_a_prime_irredundant_cover() {
    // The wide recursion skips the variables a table does not read and hands one word on below
    // variable 6: functions of 3 to 5 chosen variables of 10 reach every such path.
    let mut s = 0x00DD_BA11_u64;
    for k in 3..=5usize {
        for _ in 0..30 {
            let vars: Vec<u8> = (0..k)
                .map(|_| u8::try_from(xorshift(&mut s) % 10).unwrap_or(0))
                .collect();
            let table: Vec<bool> = (0..1usize << k)
                .map(|_| xorshift(&mut s).is_multiple_of(2))
                .collect();
            let mut f = Tt::zero(10);
            for r in 0..1usize << 10 {
                let idx = vars
                    .iter()
                    .enumerate()
                    .fold(0usize, |a, (i, &v)| a | (((r >> v) & 1) << i));
                f.set(r, table[idx]);
            }
            let r = isop(&f, false).unwrap();
            check_prime_irredundant(&f, &r.cubes);
        }
    }
}
