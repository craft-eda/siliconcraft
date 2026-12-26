//! Tests of the moments of networks with loops, against a dense solve and hand values.
#![allow(
    clippy::many_single_char_names,
    clippy::needless_range_loop,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "test code: the matrix notation of the dense solve, and small random numbers"
)]

use super::{Factor, LoopError};
use crate::wire::elmore::{RcTree, elmore};
use crate::wire::pi::moments;

type Res = Vec<(u32, u32, f64)>;

/// `v` with `G v = rhs`, `G` the conductance matrix of the nodes other than `root`, by Gaussian
/// elimination with partial pivoting on a dense matrix.
fn dense(n: usize, res: &Res, root: u32, rhs: &[f64]) -> Vec<f64> {
    let root = root as usize;
    let at = |i: usize| i - usize::from(i > root);
    let m = n - 1;
    let mut a = vec![vec![0.0_f64; m + 1]; m];
    for &(x, y, r) in res {
        let (x, y) = (x as usize, y as usize);
        let g = 1.0 / r;
        for (p, q) in [(x, y), (y, x)] {
            if p == root {
                continue;
            }
            a[at(p)][at(p)] += g;
            if q != root {
                a[at(p)][at(q)] -= g;
            }
        }
    }
    for i in 0..n {
        if i != root {
            a[at(i)][m] = rhs[i];
        }
    }
    for col in 0..m {
        let piv = (col..m)
            .max_by(|&p, &q| a[p][col].abs().total_cmp(&a[q][col].abs()))
            .unwrap();
        a.swap(col, piv);
        for row in 0..m {
            if row != col {
                let f = a[row][col] / a[col][col];
                for k in col..=m {
                    let t = a[col][k];
                    a[row][k] -= f * t;
                }
            }
        }
    }
    let mut v = vec![0.0; n];
    for i in 0..n {
        if i != root {
            v[i] = a[at(i)][m] / a[at(i)][at(i)];
        }
    }
    v
}

/// The three coefficients by the dense solve.
fn dense_moments(n: usize, res: &Res, root: u32, c: &[f64]) -> ([f64; 3], Vec<f64>) {
    let m1 = dense(n, res, root, c);
    let c2: Vec<f64> = c.iter().zip(&m1).map(|(c, m)| c * m).collect();
    let m2 = dense(n, res, root, &c2);
    let y = [
        c.iter().sum(),
        -c.iter().zip(&m1).map(|(c, m)| c * m).sum::<f64>(),
        c.iter().zip(&m2).map(|(c, m)| c * m).sum::<f64>(),
    ];
    (y, m1)
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-9 * (1.0 + a.abs().max(b.abs()))
}

fn check(n: usize, res: &Res, c: &[f64]) {
    let f = Factor::new(n, res, 0).unwrap();
    let got = f.moments(c).unwrap();
    let (y, m1) = dense_moments(n, res, 0, c);
    for i in 0..n {
        assert!(
            close(got.elmore[i], m1[i]),
            "node {i}: {} {}",
            got.elmore[i],
            m1[i]
        );
    }
    for k in 0..3 {
        assert!(close(got.y[k], y[k]), "y{}: {} {}", k + 1, got.y[k], y[k]);
    }
}

/// Parallel resistors of 2 kOhm make 1 kOhm: the delay is 1 * 3, not 2 * 3.
#[test]
fn parallel_resistors_between_two_nodes() {
    let res = vec![(0, 1, 2.0), (1, 0, 2.0)];
    let f = Factor::new(2, &res, 0).unwrap();
    let m = f.moments(&[0.0, 3.0]).unwrap();
    assert!((m.elmore[1] - 3.0).abs() < 1e-12, "{}", m.elmore[1]);
    check(2, &res, &[0.5, 3.0]);
}

/// A triangle at the driver: with 1 fF at node 1 only, the delay is 2/3 at node 1 and 1/3 at
/// node 2 (the tree without the resistor 1-2 gives 1 and 0).
#[test]
fn loop_at_the_driver() {
    let res = vec![(0, 1, 1.0), (0, 2, 1.0), (1, 2, 1.0)];
    let f = Factor::new(3, &res, 0).unwrap();
    let m = f.moments(&[0.0, 1.0, 0.0]).unwrap();
    assert!((m.elmore[1] - 2.0 / 3.0).abs() < 1e-12, "{:?}", m.elmore);
    assert!((m.elmore[2] - 1.0 / 3.0).abs() < 1e-12, "{:?}", m.elmore);
    check(3, &res, &[1.0, 1.0, 0.5]);
}

/// A rectangle loop with a stub behind it.
#[test]
fn rectangle_loop() {
    let res = vec![
        (0, 1, 0.3),
        (1, 2, 0.5),
        (2, 3, 0.3),
        (3, 1, 0.7),
        (3, 4, 0.2),
    ];
    check(5, &res, &[0.0, 1.0, 2.0, 1.5, 3.0]);
    let f = Factor::new(5, &res, 0).unwrap();
    let m = f.moments(&[0.0, 1.0, 2.0, 1.5, 3.0]).unwrap();
    // The branch point 1 sees all 7.5 fF behind 0.3 kOhm at least.
    assert!(m.elmore[1] >= 0.3 * 7.5 - 1e-12);
}

/// Two loops that share an edge.
#[test]
fn two_loops_sharing_an_edge() {
    let res = vec![
        (0, 1, 0.4),
        (1, 2, 0.6),
        (2, 3, 0.5),
        (1, 3, 0.9),
        (0, 2, 0.8),
        (3, 4, 0.1),
    ];
    check(5, &res, &[0.2, 1.0, 0.5, 2.0, 1.0]);
}

/// A tree gives the delays and the moments of the tree sweeps.
#[test]
fn a_tree_gives_the_tree_values() {
    // 0 - 1 - 2, 1 - 3.
    let t = RcTree {
        parent: vec![0, 0, 1, 1],
        r: vec![0.0, 0.2, 0.3, 0.4],
        c: vec![0.5, 1.0, 2.0, 3.0],
        edge_c: vec![0.0; 4],
        pin_c: vec![0.5, 1.0, 2.0, 3.0],
        node: vec![0, 1, 2, 3],
    };
    let res = vec![(0, 1, 0.2), (1, 2, 0.3), (1, 3, 0.4)];
    let f = Factor::new(4, &res, 0).unwrap();
    let m = f.moments(&t.c).unwrap();
    let e = elmore(&t);
    for i in 0..4 {
        assert!(close(m.elmore[i], e[i]), "{i}");
    }
    let y = moments(&t);
    for k in 0..3 {
        assert!(close(m.y[k], y[k]), "y{}", k + 1);
    }
}

/// A resistor of 0 joins its nodes, also at the driver.
#[test]
fn a_resistor_of_zero_joins_its_nodes() {
    let res = vec![(0, 1, 0.0), (1, 2, 1.0), (0, 2, 1.0), (2, 3, 0.5)];
    let f = Factor::new(4, &res, 0).unwrap();
    let m = f.moments(&[1.0, 1.0, 1.0, 2.0]).unwrap();
    assert_eq!(m.elmore[1], 0.0);
    // Two parallel kOhm to node 2, then 0.5 kOhm to node 3 with 2 fF.
    assert!(close(m.elmore[2], 0.5 * 3.0), "{:?}", m.elmore);
    assert!(close(m.elmore[3], 0.5 * 3.0 + 0.5 * 2.0), "{:?}", m.elmore);
}

/// A node the driver does not reach and values that are no numbers are errors, not a panic.
#[test]
fn bad_networks_are_errors() {
    assert_eq!(
        Factor::new(3, &[(0, 1, 1.0), (0, 1, 1.0)], 0).unwrap_err(),
        LoopError::Disconnected
    );
    assert_eq!(
        Factor::new(2, &[(0, 1, f64::NAN)], 0).unwrap_err(),
        LoopError::Numeric
    );
    assert_eq!(
        Factor::new(2, &[(0, 5, 1.0)], 0).unwrap_err(),
        LoopError::Numeric
    );
    assert_eq!(
        Factor::new(2, &[(0, 1, 1.0)], 7).unwrap_err(),
        LoopError::Numeric
    );
    let f = Factor::new(2, &[(0, 1, 1.0)], 0).unwrap();
    assert_eq!(f.moments(&[1.0]).unwrap_err(), LoopError::Numeric);
    assert_eq!(
        f.moments(&[1.0, f64::INFINITY]).unwrap_err(),
        LoopError::Numeric
    );
}

/// Random networks of a spanning tree and extra resistors, against the dense solve.
#[test]
fn random_networks_match_the_dense_solve() {
    let mut s = 0x9E37_79B9_7F4A_7C15_u64;
    let mut next = move || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        s
    };
    for round in 0..60 {
        let n = 2 + (next() % 24) as usize;
        let mut res: Res = Vec::new();
        for i in 1..n {
            let p = (next() % i as u64) as u32;
            res.push((p, i as u32, 0.05 + (next() % 1000) as f64 / 400.0));
        }
        for _ in 0..(next() % 8) {
            let (a, b) = ((next() % n as u64) as u32, (next() % n as u64) as u32);
            if a != b {
                res.push((a, b, 0.05 + (next() % 1000) as f64 / 400.0));
            }
        }
        let c: Vec<f64> = (0..n).map(|_| (next() % 100) as f64 / 20.0).collect();
        let f = Factor::new(n, &res, 0).unwrap_or_else(|e| panic!("round {round}: {e:?}"));
        let got = f.moments(&c).unwrap();
        let (y, m1) = dense_moments(n, &res, 0, &c);
        for i in 0..n {
            assert!(close(got.elmore[i], m1[i]), "round {round} node {i}");
        }
        for k in 0..3 {
            assert!(close(got.y[k], y[k]), "round {round} y{}", k + 1);
        }
        // The same twice: the order is fixed.
        let again = Factor::new(n, &res, 0).unwrap().moments(&c).unwrap();
        assert_eq!(again, got);
    }
}
