//! Tests of the circuit builder: every result against brute force over all assignments of the
//! leaves, one case per fold rule, the sharing of gates, the cell function encoders and the
//! clause stream against the rules of the scorr encoder it replaces.

#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    clippy::many_single_char_names,
    clippy::too_many_lines,
    reason = "test data is tiny; operands read best as a, b, c"
)]

use sc_kernel::{Job, Rng, TaskKey};
use sc_sat::{
    BadNode, BatSolver, Budget, Circuit, Lit, SatResult, SatSolver, SatStats, Var, Wide, gates,
};

fn solve(c: &mut Circuit, assume: &[Lit]) -> bool {
    match c
        .solver_mut()
        .solve(assume, Budget::UNLIMITED, &Job::default())
        .unwrap()
    {
        SatResult::Sat(_) => true,
        SatResult::Unsat(_) => false,
        SatResult::Exhausted => panic!("exhausted"),
    }
}

/// `lit` has the value `f(a)` under every assignment `a` of `leaves` (bit `j` of `a` is leaf
/// `j`): the wrong value is unsatisfiable and the right one is satisfiable.
fn verify(c: &mut Circuit, leaves: &[Lit], lit: Lit, f: impl Fn(usize) -> bool, what: &str) {
    for a in 0..1usize << leaves.len() {
        let mut at: Vec<Lit> = leaves
            .iter()
            .enumerate()
            .map(|(j, &l)| if a >> j & 1 == 1 { l } else { !l })
            .collect();
        let right = if f(a) { lit } else { !lit };
        at.push(!right);
        assert!(!solve(c, &at), "{what}: wrong value possible at {a}");
        at.pop();
        at.push(right);
        assert!(solve(c, &at), "{what}: right value impossible at {a}");
    }
}

fn leaves(c: &mut Circuit, n: usize) -> Vec<Lit> {
    (0..n).map(|_| c.fresh()).collect()
}

/// A literal with its value at every assignment.
type Item = (Lit, Vec<bool>);

fn not(x: &Item) -> Item {
    (!x.0, x.1.iter().map(|b| !b).collect())
}

fn zip(x: &Item, y: &Item, f: impl Fn(bool, bool) -> bool) -> Vec<bool> {
    x.1.iter().zip(&y.1).map(|(&p, &q)| f(p, q)).collect()
}

struct Gen {
    rng: Rng,
    pool: Vec<Item>,
    last: Option<Item>,
}

impl Gen {
    /// An operand: a pool entry, complemented or not, sometimes the one drawn before.
    fn pick(&mut self) -> Item {
        if let Some(l) = &self.last
            && self.rng.below(4) == 0
        {
            return l.clone();
        }
        let i = self.rng.below(self.pool.len() as u64) as usize;
        let x = self.pool[i].clone();
        let x = if self.rng.below(2) == 0 { x } else { not(&x) };
        self.last = Some(x.clone());
        x
    }

    fn push(&mut self, c: &mut Circuit, leaves: &[Lit], x: Item, what: &str) {
        let t = x.1.clone();
        verify(c, leaves, x.0, |a| t[a], what);
        self.pool.push(x);
    }
}

fn property(seed: u64, n: usize, steps: usize) {
    let mut c = Circuit::new(BatSolver::new());
    let ls = leaves(&mut c, n);
    let rows = 1usize << n;
    let mut g = Gen {
        rng: Rng::new(seed, "circuit", TaskKey(n as u64)),
        pool: vec![(c.tru(), vec![true; rows]), (c.fals(), vec![false; rows])],
        last: None,
    };
    for (j, &l) in ls.iter().enumerate() {
        g.pool
            .push((l, (0..rows).map(|a| a >> j & 1 == 1).collect()));
    }
    for step in 0..steps {
        let what = format!("seed {seed} step {step}");
        match g.rng.below(11) {
            0 => {
                let (x, y) = (g.pick(), g.pick());
                let r = (c.and(x.0, y.0), zip(&x, &y, |p, q| p & q));
                g.push(&mut c, &ls, r, &format!("{what} and"));
            }
            1 => {
                let (x, y) = (g.pick(), g.pick());
                let r = (c.or(x.0, y.0), zip(&x, &y, |p, q| p | q));
                g.push(&mut c, &ls, r, &format!("{what} or"));
            }
            2 => {
                let (x, y) = (g.pick(), g.pick());
                let r = (c.xor(x.0, y.0), zip(&x, &y, |p, q| p ^ q));
                g.push(&mut c, &ls, r, &format!("{what} xor"));
            }
            3 => {
                let (x, y) = (g.pick(), g.pick());
                let r = (!c.xor(x.0, y.0), zip(&x, &y, |p, q| p == q));
                g.push(&mut c, &ls, r, &format!("{what} eq"));
            }
            4 => {
                let (s, x, y) = (g.pick(), g.pick(), g.pick());
                let t = (0..rows)
                    .map(|a| if s.1[a] { x.1[a] } else { y.1[a] })
                    .collect();
                let r = (c.mux(s.0, x.0, y.0), t);
                g.push(&mut c, &ls, r, &format!("{what} mux"));
            }
            5 | 6 => {
                let k = g.rng.below(5) as usize;
                let xs: Vec<Item> = (0..k).map(|_| g.pick()).collect();
                let lits: Vec<Lit> = xs.iter().map(|x| x.0).collect();
                let and = g.rng.below(2) == 0;
                let t = (0..rows)
                    .map(|a| {
                        if and {
                            xs.iter().all(|x| x.1[a])
                        } else {
                            xs.iter().any(|x| x.1[a])
                        }
                    })
                    .collect();
                let l = if and {
                    c.and_many(&lits)
                } else {
                    c.or_many(&lits)
                };
                g.push(&mut c, &ls, (l, t), &format!("{what} many {and} {k}"));
            }
            7 => {
                let (x, y, z) = (g.pick(), g.pick(), g.pick());
                let t = (0..rows)
                    .map(|a| u8::from(x.1[a]) + u8::from(y.1[a]) + u8::from(z.1[a]) >= 2)
                    .collect();
                let r = (c.maj(x.0, y.0, z.0), t);
                g.push(&mut c, &ls, r, &format!("{what} maj"));
            }
            8 => {
                let (x, y, z) = (g.pick(), g.pick(), g.pick());
                let (s, k) = c.full_add(x.0, y.0, z.0);
                let sum = (0..rows).map(|a| x.1[a] ^ y.1[a] ^ z.1[a]).collect();
                let carry = (0..rows)
                    .map(|a| u8::from(x.1[a]) + u8::from(y.1[a]) + u8::from(z.1[a]) >= 2)
                    .collect();
                g.push(&mut c, &ls, (s, sum), &format!("{what} sum"));
                g.push(&mut c, &ls, (k, carry), &format!("{what} carry"));
            }
            9 => {
                let w = 1 + g.rng.below(3) as usize;
                let a: Vec<Item> = (0..w).map(|_| g.pick()).collect();
                let b: Vec<Item> = (0..w).map(|_| g.pick()).collect();
                let cin = g.pick();
                let la: Vec<Lit> = a.iter().map(|x| x.0).collect();
                let lb: Vec<Lit> = b.iter().map(|x| x.0).collect();
                let out = c.add(&la, &lb, cin.0);
                for (i, &o) in out.iter().enumerate() {
                    let t: Vec<bool> = (0..rows)
                        .map(|r| {
                            let val = |v: &[Item]| {
                                (0..w).fold(0u32, |s, j| s | u32::from(v[j].1[r]) << j)
                            };
                            let sum = val(&a) + val(&b) + u32::from(cin.1[r]);
                            sum >> i & 1 == 1
                        })
                        .collect();
                    verify(&mut c, &ls, o, |r| t[r], &format!("{what} add bit {i}"));
                }
            }
            _ => {
                let k = g.rng.below(5) as usize;
                let xs: Vec<Item> = (0..k).map(|_| g.pick()).collect();
                let bits = g.rng.next_u64();
                let lits: Vec<Lit> = xs.iter().map(|x| x.0).collect();
                let t = (0..rows)
                    .map(|a| {
                        let row = (0..k).fold(0, |s, j| s | usize::from(xs[j].1[a]) << j);
                        bits >> row & 1 == 1
                    })
                    .collect();
                let l = c.table(&lits, bits).unwrap();
                g.push(&mut c, &ls, (l, t), &format!("{what} table {k}"));
            }
        }
    }
}

#[test]
fn random_gates_agree_with_brute_force() {
    for seed in 0..24 {
        property(seed, 3 + (seed % 3) as usize, 60);
    }
}

#[test]
fn eight_leaves_agree_with_brute_force() {
    property(100, 8, 25);
}

fn new() -> (Circuit, Vec<Lit>) {
    let mut c = Circuit::new(BatSolver::new());
    let l = leaves(&mut c, 3);
    (c, l)
}

/// The call gives `want` and makes no variable.
fn free(c: &mut Circuit, want: Lit, got: impl FnOnce(&mut Circuit) -> Lit, what: &str) {
    let n = c.solver_mut().num_vars();
    assert_eq!(got(c), want, "{what}");
    assert_eq!(c.solver_mut().num_vars(), n, "{what}: made a variable");
}

#[test]
fn and_folds() {
    let (mut c, l) = new();
    let (a, b, t, f) = (l[0], l[1], c.tru(), c.fals());
    free(&mut c, f, |c| c.and(f, b), "F & b");
    free(&mut c, f, |c| c.and(a, f), "a & F");
    free(&mut c, f, |c| c.and(a, !a), "a & !a");
    free(&mut c, b, |c| c.and(t, b), "T & b");
    free(&mut c, a, |c| c.and(a, t), "a & T");
    free(&mut c, a, |c| c.and(a, a), "a & a");
    free(&mut c, !a, |c| c.or(!a, f), "!a | F");
    free(&mut c, t, |c| c.or(a, !a), "a | !a");
}

#[test]
fn xor_folds() {
    let (mut c, l) = new();
    let (a, b, t, f) = (l[0], l[1], c.tru(), c.fals());
    free(&mut c, b, |c| c.xor(f, b), "F ^ b");
    free(&mut c, a, |c| c.xor(a, f), "a ^ F");
    free(&mut c, !b, |c| c.xor(t, b), "T ^ b");
    free(&mut c, !a, |c| c.xor(a, t), "a ^ T");
    free(&mut c, f, |c| c.xor(a, a), "a ^ a");
    free(&mut c, t, |c| c.xor(a, !a), "a ^ !a");
    free(&mut c, f, |c| c.xor(!a, !a), "!a ^ !a");
    free(&mut c, t, |c| !c.xor(a, a), "a == a");
}

#[test]
fn mux_folds() {
    let (mut c, l) = new();
    let (s, a, b, t, f) = (l[0], l[1], l[2], c.tru(), c.fals());
    free(&mut c, a, |c| c.mux(t, a, b), "T ? a : b");
    free(&mut c, b, |c| c.mux(f, a, b), "F ? a : b");
    free(&mut c, a, |c| c.mux(s, a, a), "s ? a : a");
    free(&mut c, !a, |c| c.mux(f, b, !a), "ite F");
    let x = c.xor(s, !a);
    free(&mut c, x, |c| c.mux(s, a, !a), "s ? a : !a is s ^ !a");
    let x = c.xor(s, b);
    free(&mut c, x, |c| c.mux(s, !b, b), "s ? !b : b is s ^ b");
    // A constant arm is an and or an or of the select: one gate, no 4-clause variable.
    let want = {
        let n = c.and(!s, !b);
        !n
    };
    free(&mut c, want, |c| c.mux(s, t, b), "s ? T : b");
    let want = c.and(!s, b);
    free(&mut c, want, |c| c.mux(s, f, b), "s ? F : b");
    let want = {
        let n = c.and(s, !a);
        !n
    };
    free(&mut c, want, |c| c.mux(s, a, t), "s ? a : T");
    let want = c.and(s, a);
    free(&mut c, want, |c| c.mux(s, a, f), "s ? a : F");
    // A general mux is a fresh variable that is not shared.
    let m = c.mux(s, a, b);
    assert_ne!(m, c.mux(s, a, b));
}

#[test]
fn many_folds() {
    let (mut c, l) = new();
    let (a, b, t, f) = (l[0], l[1], c.tru(), c.fals());
    free(&mut c, t, |c| c.and_many(&[]), "empty and");
    free(&mut c, f, |c| c.or_many(&[]), "empty or");
    free(&mut c, a, |c| c.and_many(&[a]), "one");
    free(&mut c, a, |c| c.and_many(&[t, a, t]), "constants dropped");
    free(&mut c, a, |c| c.and_many(&[a, a, t]), "repeats dropped");
    free(&mut c, f, |c| c.and_many(&[a, b, f]), "F");
    free(&mut c, f, |c| c.and_many(&[a, b, !a]), "complement pair");
    free(
        &mut c,
        t,
        |c| c.or_many(&[a, b, !b]),
        "or of a complement pair",
    );
    let g = c.and_many(&[a, b, !l[2]]);
    verify(
        &mut c,
        &l,
        g,
        |r| r & 1 == 1 && r & 2 == 2 && r & 4 == 0,
        "three",
    );
}

#[test]
fn maj_folds() {
    let (mut c, l) = new();
    let (a, b, d, t, f) = (l[0], l[1], l[2], c.tru(), c.fals());
    free(&mut c, a, |c| c.maj(a, a, b), "pair at 0 and 1");
    free(&mut c, a, |c| c.maj(b, a, a), "pair at 1 and 2");
    free(&mut c, b, |c| c.maj(b, a, b), "pair at 0 and 2");
    free(&mut c, d, |c| c.maj(a, !a, d), "complements at 0 and 1");
    free(&mut c, b, |c| c.maj(a, b, !a), "complements at 0 and 2");
    free(&mut c, a, |c| c.maj(!b, a, b), "complements at 1 and 2");
    let o = c.or(a, b);
    free(&mut c, o, |c| c.maj(t, a, b), "T leaves or");
    free(&mut c, o, |c| c.maj(a, t, b), "T in the middle");
    let n = c.and(a, d);
    free(&mut c, n, |c| c.maj(a, d, f), "F leaves and");
    free(&mut c, n, |c| c.maj(f, a, d), "F first");
}

#[test]
fn gates_are_shared() {
    let (mut c, l) = new();
    let (a, b) = (l[0], l[1]);
    let x = c.and(a, b);
    let n = c.solver_mut().num_vars();
    assert_eq!(c.and(b, a), x);
    assert_eq!(c.and(a, b), x);
    assert_eq!(c.solver_mut().num_vars(), n);
    let y = c.xor(a, b);
    let n = c.solver_mut().num_vars();
    assert_eq!(c.xor(!a, b), !y);
    assert_eq!(c.xor(a, !b), !y);
    assert_eq!(c.xor(!a, !b), y);
    assert_eq!(c.xor(b, a), y);
    assert_eq!(c.solver_mut().num_vars(), n);
    // An and and an xor of the same pair are two gates.
    assert_ne!(x, y);
}

#[test]
fn without_hash_the_folds_stay_and_the_gates_are_not_shared() {
    let (mut c, l) = new();
    c.hash = false;
    let (a, b) = (l[0], l[1]);
    let n = c.solver_mut().num_vars();
    assert_eq!(c.and(a, a), a);
    assert_eq!(c.xor(a, a), c.fals());
    assert_eq!(c.solver_mut().num_vars(), n);
    let x = c.and(a, b);
    assert_ne!(c.and(a, b), x);
    let y = c.xor(a, b);
    assert_ne!(c.xor(a, b), y);
    verify(&mut c, &l, x, |r| r & 3 == 3, "and");
    verify(&mut c, &l, y, |r| (r & 1) ^ (r >> 1 & 1) == 1, "xor");
}

#[test]
fn differ_forces_a_difference_and_any_differs_needs_one() {
    let (mut c, l) = new();
    let (a, b) = (l[0], l[1]);
    let d = c.differ(a, b);
    // d with equal inputs is impossible; with different inputs it is possible.
    assert!(!solve(&mut c, &[d, a, b]));
    assert!(!solve(&mut c, &[d, !a, !b]));
    assert!(solve(&mut c, &[d, a, !b]));
    assert!(solve(&mut c, &[d, !a, b]));
    // d false says nothing.
    assert!(solve(&mut c, &[!d, a, !b]));
    let (mut c, l) = new();
    c.any_differs(&[l[0], l[1]], &[l[2], l[1]]);
    // Position 1 compares l1 with itself: never differs. So position 0 must differ.
    assert!(!solve(&mut c, &[l[0], l[2]]));
    assert!(!solve(&mut c, &[!l[0], !l[2]]));
    assert!(solve(&mut c, &[l[0], !l[2]]));
    // The empty case is unsatisfiable.
    let (mut c, _) = new();
    c.any_differs(&[], &[]);
    assert!(!solve(&mut c, &[]));
}

/// The value of a table over `ins` at the assignment `a` of 6 leaves, 2 of which are given.
fn eval_table(bits: u64, ins: &[usize], a: usize) -> bool {
    let row = ins
        .iter()
        .enumerate()
        .fold(0, |s, (i, &j)| s | (a >> j & 1) << i);
    bits >> row & 1 == 1
}

#[test]
fn every_table_of_three_inputs_is_right() {
    for bits in 0..256u64 {
        let (mut c, l) = new();
        let o = c.table(&l, bits).unwrap();
        verify(&mut c, &l, o, |a| eval_table(bits, &[0, 1, 2], a), "table");
    }
}

#[test]
fn a_table_with_constants_and_repeats_is_reduced_first() {
    let (mut c, l) = new();
    let (a, b, t, f) = (l[0], l[1], c.tru(), c.fals());
    // xor with both inputs equal is F, xnor is T, and a constant input selects a projection.
    free(&mut c, f, |c| c.table(&[a, a], 0b0110).unwrap(), "a ^ a");
    free(&mut c, t, |c| c.table(&[a, a], 0b1001).unwrap(), "a == a");
    free(&mut c, !a, |c| c.table(&[a, t], 0b0110).unwrap(), "a ^ T");
    free(&mut c, a, |c| c.table(&[f, a], 0b0110).unwrap(), "F ^ a");
    free(
        &mut c,
        b,
        |c| c.table(&[a, b], 0b1100).unwrap(),
        "projection of the second",
    );
    free(
        &mut c,
        !a,
        |c| c.table(&[a, b], 0b0101).unwrap(),
        "complement of the first",
    );
    free(&mut c, t, |c| c.table(&[], 1).unwrap(), "no input, T");
    free(&mut c, f, |c| c.table(&[a, b], 0).unwrap(), "zero");
    // `a` and `!a` are two inputs here: the table is still right.
    let o = c.table(&[a, !a], 0b0110).unwrap();
    verify(&mut c, &l, o, |_| true, "a ^ !a");
    // A table that stays a function makes one variable and 2^k clauses.
    let n = c.solver_mut().num_vars();
    let o = c.table(&[a, b, t], 0b1000_0000).unwrap();
    assert_eq!(c.solver_mut().num_vars(), n + 1);
    verify(&mut c, &l, o, |r| r & 3 == 3, "and through a constant");
}

#[test]
fn a_wide_table_is_an_error_and_makes_nothing() {
    let (mut c, _) = new();
    let ins: Vec<Lit> = (0..7).map(|_| c.fresh()).collect();
    let n = c.solver_mut().num_vars();
    assert_eq!(c.table(&ins, 1), Err(Wide { inputs: 7 }));
    assert_eq!(c.solver_mut().num_vars(), n);
    // Six inputs are fine.
    let o = c.table(&ins[..6], 0x8000_0000_0000_0000).unwrap();
    let all: Vec<Lit> = ins[..6].to_vec();
    verify(&mut c, &all, o, |a| a == 63, "and of six");
}

/// An AIG as plain data: node 0 false, `nv` inputs, then the ands.
fn eval_aig(nv: usize, ands: &[[u32; 2]], output: u32, a: usize) -> bool {
    let mut v = vec![false];
    v.extend((0..nv).map(|j| a >> j & 1 == 1));
    let at = |v: &[bool], l: u32| v[(l >> 1) as usize] ^ (l & 1 == 1);
    for &[x, y] in ands {
        let r = at(&v, x) & at(&v, y);
        v.push(r);
    }
    at(&v, output)
}

#[test]
fn random_aigs_agree_with_their_truth_table() {
    let mut rng = Rng::new(7, "circuit-aig", TaskKey(0));
    for _ in 0..40 {
        let nv = 1 + rng.below(4) as usize;
        let k = rng.below(7) as usize;
        let mut ands = Vec::new();
        for i in 0..k {
            let top = (1 + nv + i) as u64;
            let x = (rng.below(top) * 2 + rng.below(2)) as u32;
            let y = (rng.below(top) * 2 + rng.below(2)) as u32;
            ands.push([x, y]);
        }
        let top = (1 + nv + k) as u64;
        let out = (rng.below(top) * 2 + rng.below(2)) as u32;
        let mut c = Circuit::new(BatSolver::new());
        let l = leaves(&mut c, nv);
        let o = c.aig(&l, &ands, out).unwrap();
        verify(&mut c, &l, o, |a| eval_aig(nv, &ands, out, a), "aig");
    }
}

#[test]
fn an_aig_names_only_nodes_that_exist() {
    let (mut c, l) = new();
    let v = &l[..2];
    // Node 0 is false: literal 0 is F, literal 1 is T.
    assert_eq!(c.aig(v, &[], 0), Ok(c.fals()));
    assert_eq!(c.aig(v, &[], 1), Ok(c.tru()));
    assert_eq!(c.aig(v, &[], 5), Ok(!l[1]));
    // Nodes: 0, two inputs (1, 2), then the first and is node 3.
    assert_eq!(c.aig(v, &[], 6), Err(BadNode { lit: 6 }));
    assert_eq!(c.aig(v, &[], 7), Err(BadNode { lit: 7 }));
    assert_eq!(c.aig(v, &[[2, 3]], 7), Ok(!c.and(l[0], !l[0])));
    // An and may not name itself or a later node.
    assert_eq!(c.aig(v, &[[2, 6]], 6), Err(BadNode { lit: 6 }));
    assert_eq!(c.aig(v, &[[8, 2]], 6), Err(BadNode { lit: 8 }));
    assert_eq!(c.aig(v, &[[2, 4], [2, 9]], 6), Err(BadNode { lit: 9 }));
}

/// A solver that keeps its clauses, to compare clause streams.
#[derive(Default)]
struct Recorder {
    vars: u32,
    clauses: Vec<Vec<Lit>>,
}

impl SatSolver for Recorder {
    fn name(&self) -> &'static str {
        "recorder"
    }
    fn new_var(&mut self) -> Var {
        self.vars += 1;
        Var(self.vars - 1)
    }
    fn num_vars(&self) -> u32 {
        self.vars
    }
    fn add_clause(&mut self, lits: &[Lit]) {
        self.clauses.push(lits.to_vec());
    }
    fn solve(
        &mut self,
        _: &[Lit],
        _: Budget,
        _: &Job,
    ) -> Result<SatResult, sc_api::diag::Diagnostic> {
        unreachable!("a recorder does not solve")
    }
    fn reset(&mut self) {}
    fn stats(&self) -> SatStats {
        SatStats::default()
    }
}

/// The and, xor and mux rules of the scorr encoder (`SatCkt`, `sc-synth` `scorr/model.rs`),
/// copied as they are, over a recorder.
struct RefCkt {
    s: Recorder,
    tru: Lit,
    and_map: std::collections::BTreeMap<(Lit, Lit), Lit>,
    xor_map: std::collections::BTreeMap<(Lit, Lit), Lit>,
}

impl RefCkt {
    fn new() -> Self {
        let mut s = Recorder::default();
        let v = s.new_var();
        let tru = Lit::pos(v);
        s.add_clause(&[tru]);
        Self {
            s,
            tru,
            and_map: std::collections::BTreeMap::new(),
            xor_map: std::collections::BTreeMap::new(),
        }
    }
    fn fresh(&mut self) -> Lit {
        Lit::pos(self.s.new_var())
    }
    fn and(&mut self, a: Lit, b: Lit) -> Lit {
        if a == !self.tru || b == !self.tru || a == !b {
            return !self.tru;
        }
        if a == self.tru || a == b {
            return b;
        }
        if b == self.tru {
            return a;
        }
        let key = if a <= b { (a, b) } else { (b, a) };
        if let Some(&v) = self.and_map.get(&key) {
            return v;
        }
        let v = self.fresh();
        gates::add_and(&mut self.s, v, key.0, key.1);
        self.and_map.insert(key, v);
        v
    }
    fn xor(&mut self, a: Lit, b: Lit) -> Lit {
        if a == !self.tru {
            return b;
        }
        if b == !self.tru {
            return a;
        }
        if a == self.tru {
            return !b;
        }
        if b == self.tru {
            return !a;
        }
        if a == b {
            return !self.tru;
        }
        if a == !b {
            return self.tru;
        }
        let inv = a.is_neg() ^ b.is_neg();
        let (pa, pb) = (Lit::pos(a.var()), Lit::pos(b.var()));
        let key = if pa <= pb { (pa, pb) } else { (pb, pa) };
        let v = if let Some(&v) = self.xor_map.get(&key) {
            v
        } else {
            let v = self.fresh();
            gates::add_xor(&mut self.s, v, key.0, key.1);
            self.xor_map.insert(key, v);
            v
        };
        if inv { !v } else { v }
    }
    fn mux(&mut self, c: Lit, a: Lit, b: Lit) -> Lit {
        if c == self.tru || a == b {
            return a;
        }
        if c == !self.tru {
            return b;
        }
        if a == !b {
            return self.xor(c, b);
        }
        if a == self.tru {
            return !self.and(!c, !b);
        }
        if a == !self.tru {
            return self.and(!c, b);
        }
        if b == self.tru {
            return !self.and(c, !a);
        }
        if b == !self.tru {
            return self.and(c, a);
        }
        let v = self.fresh();
        self.s.add_clause(&[!c, !a, v]);
        self.s.add_clause(&[!c, a, !v]);
        self.s.add_clause(&[c, !b, v]);
        self.s.add_clause(&[c, b, !v]);
        v
    }
}

#[test]
fn the_clause_stream_is_that_of_the_scorr_encoder() {
    for seed in 0..20 {
        let mut rng = Rng::new(seed, "circuit-stream", TaskKey(0));
        let mut c = Circuit::new(Recorder::default());
        let mut r = RefCkt::new();
        // Both hand out the same literals, so one pool serves both.
        let mut pool = vec![c.tru(), c.fals()];
        for _ in 0..6 {
            let (x, y) = (c.fresh(), r.fresh());
            assert_eq!(x, y);
            pool.push(x);
        }
        for _ in 0..300 {
            let mut pick = || {
                let l = pool[rng.below(pool.len() as u64) as usize];
                if rng.below(2) == 0 { l } else { !l }
            };
            let (a, b, d) = (pick(), pick(), pick());
            let (x, y) = match rng.below(3) {
                0 => (c.and(a, b), r.and(a, b)),
                1 => (c.xor(a, b), r.xor(a, b)),
                _ => (c.mux(a, b, d), r.mux(a, b, d)),
            };
            assert_eq!(x, y, "seed {seed}");
            pool.push(x);
        }
        let ours = c.solver_mut();
        assert_eq!(ours.vars, r.s.vars, "seed {seed}: variables");
        assert_eq!(ours.clauses, r.s.clauses, "seed {seed}: clauses");
    }
}
