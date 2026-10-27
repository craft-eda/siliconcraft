//! Generated query sets for measuring conflict budgets and for tests.
//!
//! Nothing here reads a file: every instance is a pure function of its parameters, so the
//! set is the same on every machine. The set mixes the query shapes a sweeping pass sends
//! (equivalence checks between two circuits, one assumption per output) with three families
//! from the SAT literature that bracket easy to hard:
//!
//! - ripple-carry against prefix adders, equal (UNSAT) and with one wrong gate (SAT): short
//!   structural queries, like most sweeping candidates;
//! - array multipliers with swapped operands (UNSAT): hard for resolution, the standard
//!   example of a query that needs more than a small budget;
//! - random 3-SAT at 4.26 clauses per variable (Mitchell, Selman and Levesque, "Hard and
//!   easy distributions of SAT problems", AAAI 1992), where about half of the instances are
//!   satisfiable;
//! - pigeonhole formulas, which need exponentially long resolution proofs (Haken, "The
//!   intractability of resolution", Theoretical Computer Science 39, 1985).

#![allow(
    clippy::many_single_char_names,
    reason = "circuit code names signals a, b, c, g, p, s as the adder literature does"
)]

use crate::solver::SatSolver;
use crate::types::{Lit, Var};

/// One formula with the assumption sets that are solved on it in order, on one solver.
#[derive(Clone, Debug)]
pub struct Instance {
    /// A short stable name.
    pub name: String,
    /// The number of variables.
    pub num_vars: u32,
    /// The clauses.
    pub clauses: Vec<Vec<Lit>>,
    /// The queries, each a list of assumptions (maybe empty), in solving order.
    pub queries: Vec<Vec<Lit>>,
}

impl Instance {
    /// Loads the clauses into `solver`, which must be empty.
    pub fn load(&self, solver: &mut impl SatSolver) {
        for _ in 0..self.num_vars {
            solver.new_var();
        }
        for c in &self.clauses {
            solver.add_clause(c);
        }
    }
}

/// The step of the splitmix64 generator (Steele, Lea and Flood, OOPSLA 2014).
fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Builds a gate-level circuit as clauses (the Tseitin encoding, Tseitin 1968).
#[derive(Default)]
struct Circuit {
    vars: u32,
    clauses: Vec<Vec<Lit>>,
}

impl Circuit {
    fn var(&mut self) -> Lit {
        let v = Var(self.vars);
        self.vars += 1;
        Lit::pos(v)
    }

    fn and(&mut self, a: Lit, b: Lit) -> Lit {
        let o = self.var();
        self.clauses.push(vec![!o, a]);
        self.clauses.push(vec![!o, b]);
        self.clauses.push(vec![o, !a, !b]);
        o
    }

    fn or(&mut self, a: Lit, b: Lit) -> Lit {
        !self.and(!a, !b)
    }

    fn xor(&mut self, a: Lit, b: Lit) -> Lit {
        let o = self.var();
        self.clauses.push(vec![!o, a, b]);
        self.clauses.push(vec![!o, !a, !b]);
        self.clauses.push(vec![o, !a, b]);
        self.clauses.push(vec![o, a, !b]);
        o
    }

    /// A full adder: the sum and the carry.
    fn full_add(&mut self, a: Lit, b: Lit, c: Lit) -> (Lit, Lit) {
        let t = self.xor(a, b);
        let s = self.xor(t, c);
        let g = self.and(a, b);
        let p = self.and(t, c);
        (s, self.or(g, p))
    }

    /// A ripple-carry adder; `bad` replaces the sum xor of that bit by an or.
    fn ripple(&mut self, a: &[Lit], b: &[Lit], bad: Option<usize>) -> Vec<Lit> {
        let mut carry: Option<Lit> = None;
        let mut sum = Vec::new();
        for i in 0..a.len() {
            let t = if bad == Some(i) {
                self.or(a[i], b[i])
            } else {
                self.xor(a[i], b[i])
            };
            let g = self.and(a[i], b[i]);
            match carry {
                None => {
                    sum.push(t);
                    carry = Some(g);
                }
                Some(c) => {
                    sum.push(self.xor(t, c));
                    let p = self.and(t, c);
                    carry = Some(self.or(g, p));
                }
            }
        }
        sum.extend(carry);
        sum
    }

    /// A parallel-prefix adder (Sklansky, "Conditional-sum addition logic", IRE Trans.
    /// Electronic Computers, 1960).
    fn prefix(&mut self, a: &[Lit], b: &[Lit]) -> Vec<Lit> {
        let n = a.len();
        let mut g: Vec<Lit> = Vec::new();
        let mut p: Vec<Lit> = Vec::new();
        for i in 0..n {
            g.push(self.and(a[i], b[i]));
            p.push(self.xor(a[i], b[i]));
        }
        let half_sum = p.clone();
        let mut d = 1;
        while d < n {
            let (gs, ps) = (g.clone(), p.clone());
            for i in 0..n {
                if (i / d) % 2 == 1 {
                    let j = (i / d) * d - 1;
                    let t = self.and(ps[i], gs[j]);
                    g[i] = self.or(gs[i], t);
                    p[i] = self.and(ps[i], ps[j]);
                }
            }
            d *= 2;
        }
        let mut sum = vec![half_sum[0]];
        for i in 1..n {
            sum.push(self.xor(half_sum[i], g[i - 1]));
        }
        sum.push(g[n - 1]);
        sum
    }

    /// An array multiplier of the full product width.
    fn multiply(&mut self, a: &[Lit], b: &[Lit]) -> Vec<Lit> {
        let n = a.len();
        let mut acc: Vec<Option<Lit>> = vec![None; 2 * n];
        for (j, &bj) in b.iter().enumerate() {
            let mut carry: Option<Lit> = None;
            for (i, &ai) in a.iter().enumerate() {
                let pp = self.and(ai, bj);
                let (s, c) = match (acc[i + j], carry) {
                    (None, None) => (pp, None),
                    (Some(x), None) => {
                        let s = self.xor(x, pp);
                        (s, Some(self.and(x, pp)))
                    }
                    (None, Some(c)) => {
                        let s = self.xor(c, pp);
                        (s, Some(self.and(c, pp)))
                    }
                    (Some(x), Some(c)) => {
                        let (s, c2) = self.full_add(x, pp, c);
                        (s, Some(c2))
                    }
                };
                acc[i + j] = Some(s);
                carry = c;
            }
            if let Some(c) = carry {
                acc[n + j] = Some(match acc[n + j] {
                    None => c,
                    Some(x) => self.xor(x, c),
                });
            }
        }
        acc.into_iter().flatten().collect()
    }

    /// The miter of two equal-length outputs: one assumption set per output bit, low to high.
    fn miter(&mut self, x: &[Lit], y: &[Lit]) -> Vec<Vec<Lit>> {
        (0..x.len().min(y.len()))
            .map(|i| vec![self.xor(x[i], y[i])])
            .collect()
    }

    fn finish(self, name: String, queries: Vec<Vec<Lit>>) -> Instance {
        Instance {
            name,
            num_vars: self.vars,
            clauses: self.clauses,
            queries,
        }
    }
}

fn inputs(c: &mut Circuit, n: usize) -> (Vec<Lit>, Vec<Lit>) {
    let a = (0..n).map(|_| c.var()).collect();
    let b = (0..n).map(|_| c.var()).collect();
    (a, b)
}

/// Ripple-carry against prefix adder; one query per output bit.
#[must_use]
pub fn adders(width: usize) -> Instance {
    let mut c = Circuit::default();
    let (a, b) = inputs(&mut c, width);
    let x = c.ripple(&a, &b, None);
    let y = c.prefix(&a, &b);
    let q = c.miter(&x, &y);
    c.finish(format!("adder-eq-{width}"), q)
}

/// Ripple-carry against a ripple-carry with one wrong sum gate in the middle.
#[must_use]
pub fn adders_wrong(width: usize) -> Instance {
    let mut c = Circuit::default();
    let (a, b) = inputs(&mut c, width);
    let x = c.ripple(&a, &b, None);
    let y = c.ripple(&a, &b, Some(width / 2));
    let q = c.miter(&x, &y);
    c.finish(format!("adder-neq-{width}"), q)
}

/// `a * b` against `b * a`; one query per product bit.
#[must_use]
pub fn multipliers(width: usize) -> Instance {
    let mut c = Circuit::default();
    let (a, b) = inputs(&mut c, width);
    let x = c.multiply(&a, &b);
    let y = c.multiply(&b, &a);
    let q = c.miter(&x, &y);
    c.finish(format!("mult-comm-{width}"), q)
}

/// A random 3-SAT formula with `n` variables and `4.26 n` clauses of three distinct
/// variables, from `seed`. One query without assumptions.
#[must_use]
pub fn random_3sat(n: u32, seed: u64) -> Instance {
    let mut st = seed;
    let m = n * 426 / 100;
    let mut clauses = Vec::new();
    for _ in 0..m {
        let mut vars = [0u32; 3];
        for k in 0..3 {
            loop {
                let v = u32::try_from(splitmix64(&mut st) % u64::from(n)).unwrap_or(0);
                if !vars[..k].contains(&v) {
                    vars[k] = v;
                    break;
                }
            }
        }
        let neg = splitmix64(&mut st);
        clauses.push(
            vars.iter()
                .enumerate()
                .map(|(k, &v)| Lit::new(Var(v), (neg >> k) & 1 == 1))
                .collect(),
        );
    }
    Instance {
        name: format!("3sat-{n}-{seed}"),
        num_vars: n,
        clauses,
        queries: vec![Vec::new()],
    }
}

/// `n + 1` pigeons into `n` holes (unsatisfiable). One query without assumptions.
#[must_use]
pub fn pigeonhole(n: u32) -> Instance {
    let p = |i: u32, j: u32| Var(i * n + j);
    let mut clauses = Vec::new();
    for i in 0..=n {
        clauses.push((0..n).map(|j| Lit::pos(p(i, j))).collect());
    }
    for j in 0..n {
        for i in 0..=n {
            for k in i + 1..=n {
                clauses.push(vec![Lit::neg(p(i, j)), Lit::neg(p(k, j))]);
            }
        }
    }
    Instance {
        name: format!("php-{n}"),
        num_vars: (n + 1) * n,
        clauses,
        queries: vec![Vec::new()],
    }
}

/// The set the budget default is measured on.
///
/// Sizes are small on purpose: the whole set runs in seconds, so a test can generate it.
#[must_use]
pub fn budget_set() -> Vec<Instance> {
    let mut v = Vec::new();
    for w in [4, 8, 16, 32] {
        v.push(adders(w));
        v.push(adders_wrong(w));
    }
    for w in [3, 4, 5, 6, 7, 8] {
        v.push(multipliers(w));
    }
    for n in [50, 75, 100, 125, 150, 175] {
        for s in 0..6 {
            v.push(random_3sat(n, 20_261_025 + u64::from(n) * 100 + s));
        }
    }
    for n in [5, 6, 7, 8] {
        v.push(pigeonhole(n));
    }
    v
}
