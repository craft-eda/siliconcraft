//! CPML (`craft_logic::cpml`) against a brute force over all subsets, with explicit weights.

use craft_logic::cpml::{Prime, cpml, literals, phase1, points};

/// A prime over the listed points (one word of 64).
fn prime(lits: u32, pts: &[usize]) -> Prime {
    let mut w = 0u64;
    for &p in pts {
        w |= 1 << p;
    }
    Prime { lits, pts: vec![w] }
}

/// The least literals of a subset whose union has at least `min` points.
fn brute(primes: &[Prime], min: u32) -> Option<u32> {
    let mut best: Option<u32> = None;
    for set in 0u32..(1 << primes.len()) {
        let sel: Vec<usize> = (0..primes.len()).filter(|i| set >> i & 1 == 1).collect();
        let l = literals(primes, &sel);
        if points(primes, &sel) >= min && best.is_none_or(|b| l < b) {
            best = Some(l);
        }
    }
    best
}

fn rng(s: &mut u64) -> u64 {
    *s = s
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(1_442_695_040_888_963_407);
    *s >> 33
}

#[test]
fn example_6_of_the_paper() {
    // Primes a'b', a'c', bc', ab over a, b, c, d with equiprobable minterms (p. 635).
    let minterms = |f: &dyn Fn(u32) -> bool| -> Vec<usize> {
        (0..16usize)
            .filter(|&m| f(u32::try_from(m).unwrap()))
            .collect()
    };
    let bit = |m: u32, v: u32| m >> v & 1;
    let primes = vec![
        prime(2, &minterms(&|m| bit(m, 0) == 0 && bit(m, 1) == 0)),
        prime(2, &minterms(&|m| bit(m, 0) == 0 && bit(m, 2) == 0)),
        prime(2, &minterms(&|m| bit(m, 1) == 1 && bit(m, 2) == 0)),
        prime(2, &minterms(&|m| bit(m, 0) == 1 && bit(m, 1) == 1)),
    ];
    let (sel, capped) = cpml(&primes, 8, 4096);
    assert!(!capped);
    assert!(points(&primes, &sel) >= 8);
    // Two disjoint primes reach 8 points; a'b' with a'c' overlap and reach 6 only.
    assert_eq!(literals(&primes, &sel), 4);
    assert_eq!(Some(4), brute(&primes, 8));
}

#[test]
fn the_search_is_the_brute_force_optimum_and_phase_1_alone_is_not() {
    let mut s = 7u64;
    let mut phase1_loses = 0;
    for _ in 0..400 {
        let n = 3 + usize::try_from(rng(&mut s) % 6).unwrap();
        let primes: Vec<Prime> = (0..n)
            .map(|_| {
                let mut w = rng(&mut s) & 0xFFFF;
                w &= rng(&mut s) | rng(&mut s);
                Prime {
                    lits: 1 + u32::try_from(rng(&mut s) % 6).unwrap(),
                    pts: vec![w],
                }
            })
            .collect();
        let all: Vec<usize> = (0..n).collect();
        let total = points(&primes, &all);
        if total == 0 {
            continue;
        }
        for i in 1..=4 {
            let min = (i * total).div_ceil(4);
            let (sel, capped) = cpml(&primes, min, 1_000_000);
            assert!(!capped);
            let opt = brute(&primes, min).unwrap();
            assert!(points(&primes, &sel) >= min);
            assert_eq!(literals(&primes, &sel), opt, "primes {primes:?} min {min}");
            if literals(&primes, &phase1(&primes, min)) > opt {
                phase1_loses += 1;
            }
        }
    }
    assert!(phase1_loses > 0, "phase 2 must find what phase 1 misses");
}

#[test]
fn a_step_cap_ends_the_search_with_a_feasible_answer() {
    let primes: Vec<Prime> = (0..10usize)
        .map(|i| prime(1 + u32::try_from(i % 3).unwrap(), &[i]))
        .collect();
    let (sel, capped) = cpml(&primes, 5, 1);
    assert!(capped);
    assert!(points(&primes, &sel) >= 5);
}

#[test]
fn an_unreachable_constraint_ends_phase_1() {
    // MinProb above the union of all primes: the loop ends when no prime adds a point.
    let primes = vec![prime(1, &[0, 1]), prime(2, &[1, 2])];
    assert_eq!(phase1(&primes, 10).len(), 2);
    let (sel, capped) = cpml(&primes, 10, 100);
    assert!(!capped);
    assert_eq!(sel.len(), 2);
    assert!(points(&primes, &sel) < 10);
}
